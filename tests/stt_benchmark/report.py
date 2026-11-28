"""Paired accuracy and latency summaries; normalization does not erase word endings."""

import json
import re
from collections import defaultdict
from pathlib import Path
from statistics import mean
from typing import TypedDict, cast

from .dataset import Clip


class Stage(TypedDict):
    calls: int
    total_ms: float


class Text(TypedDict):
    text: str
    final_text: bool
    at_ms: float


class Result(TypedDict):
    stages: dict[str, Stage]
    texts: list[Text]
    synthesis_ready_ms: list[float]
    input_rate: int
    input_channels: int
    generated_samples: int


class Row(TypedDict):
    id: str
    repeat: int
    seconds: float
    result: Result


def words(text: str) -> list[str]:
    return re.findall(r"[a-z0-9]+(?:'[a-z0-9]+)*", text.lower().replace("’", "'"))


def edits(reference: list[str], hypothesis: list[str]) -> tuple[int, int, int]:
    """Return substitutions, deletions, insertions using minimum edit alignment."""
    previous = [(0, 0, i) for i in range(len(hypothesis) + 1)]
    for r in reference:
        current = [(0, previous[0][1] + 1, 0)]
        for j, h in enumerate(hypothesis):
            s, d, i = previous[j]
            diagonal = (s + int(r != h), d, i)
            s, d, i = previous[j + 1]
            deletion = (s, d + 1, i)
            s, d, i = current[j]
            insertion = (s, d, i + 1)
            current.append(min((diagonal, deletion, insertion), key=sum))
        previous = current
    return previous[-1]


def average(values: list[float]) -> str:
    return f"{mean(values):.1f}" if values else "—"


def report(directory: Path, clips: list[Clip]) -> Path:
    references = {clip["id"]: clip for clip in clips}
    lines = [
        "# Whole-system speech benchmark",
        "",
        "Input WAV → private 48 kHz PipeWire playback/capture → downmix/gain/gate/queue → resampling → Silero VAD (including endpoint wait) → speech recognition partial/final decode and cleanup → final callback → Kokoro phonemization/inference → resampling and private playback queue.",
        "",
        "Round trip starts at the first dataset frame's CPAL-predicted playback timestamp and ends when synthesized audio is first queued for playback: the first sentence for the current streaming engine, the complete waveform for the historical engine. It includes the recording's duration. It does **not** include listening to the generated speech through to its end. Models load before the clock; initialization is reported separately. Clock resolution/transport accuracy is limited by CPAL/PipeWire timestamps and buffer scheduling.",
        "",
        "Highest current built-in scheduling: CPU nice 0; GPU Normal (16 pending dispatches). Historical CPU keeps original scheduling/provider behavior. Manual input gain is 0 dB; the hand gate is held open. Synthesis is enabled for this test. No GUI, OSC network transmission, or physical headset is exercised. CPU uses the app's INT8 models; GPU uses its weight-only Q8 models, so backend differences include quantization.",
        "",
        "LibriSpeech is read English, not a representative conversational microphone corpus. `test-other` is naturally more challenging; quiet/noise variants are synthetic. Reported WER is case/punctuation normalized, retaining contractions. No corpus transcripts are given to the recognizer.",
        "",
        "## Accuracy and end-to-end latency",
        "",
    ]
    details: list[dict[str, object]] = []
    versions: dict[str, list[Row]] = {}
    for path in sorted(directory.glob("*.results.json")):
        version = path.name.removesuffix(".results.json")
        rows = cast(list[Row], json.loads(path.read_text()))
        versions[version] = rows
        lines.extend(
            [
                "",
                f"### {version}",
                "",
                "| Engine | Quality | N | WER | S/D/I | Exact | Skipped | Final text ms | Synth ready ms | Post-input ms |",
                "|---|---|---:|---:|---|---:|---:|---:|---:|---:|",
            ]
        )
        grouped: defaultdict[str, list[Row]] = defaultdict(list)
        for row in rows:
            grouped[references[row["id"]]["quality"]].append(row)
        grouped["ALL"] = rows
        for quality, group in grouped.items():
            totals = [0, 0, 0]
            count = exact = skipped = 0
            finals: list[float] = []
            ready: list[float] = []
            post: list[float] = []
            for row in group:
                reference = words(references[row["id"]]["transcript"])
                final_texts = [t for t in row["result"]["texts"] if t["final_text"]]
                text = " ".join(t["text"] for t in final_texts)
                hypothesis = words(text)
                errors = edits(reference, hypothesis)
                totals = [a + b for a, b in zip(totals, errors, strict=True)]
                count += len(reference)
                exact += reference == hypothesis
                skipped += not hypothesis
                if final_texts:
                    finals.append(final_texts[-1]["at_ms"])
                if row["result"]["synthesis_ready_ms"]:
                    end = row["result"]["synthesis_ready_ms"][-1]
                    ready.append(end)
                    post.append(end - row["seconds"] * 1000)
                if quality == "ALL":
                    details.append(
                        {
                            "engine": version,
                            "id": row["id"],
                            "repeat": row["repeat"],
                            "reference": references[row["id"]]["transcript"],
                            "hypothesis": text,
                            "sdi": errors,
                            "wer": sum(errors) / len(reference),
                            "cer": sum(
                                edits(
                                    list(" ".join(reference)),
                                    list(" ".join(hypothesis)),
                                )
                            )
                            / len(" ".join(reference)),
                            "opening_matches": bool(hypothesis)
                            and reference[0] == hypothesis[0],
                            "ending_matches": bool(hypothesis)
                            and reference[-1] == hypothesis[-1],
                        }
                    )
            lines.append(
                f"| {version} | {quality} | {len(group)} | {sum(totals) / count:.1%} | {'/'.join(map(str, totals))} | {exact} | {skipped} | {average(finals)} | {average(ready)} | {average(post)} |"
            )
        lines.extend(
            [
                "",
                f"## {version}: stage averages",
                "",
                "Nested/parallel stages overlap: do not sum them. Input-queue waiting is measured separately from compute. Models initialize once per process with ordinary OS caches; the first inference can include model/shader warm-up unless a warm-up was requested. `ms / sample` includes all calls, including repeated interim decoding.",
                "",
                "| Stage | Calls | Mean ms / call | Mean ms / sample |",
                "|---|---:|---:|---:|",
            ]
        )
        stages: defaultdict[str, list[Stage]] = defaultdict(list)
        for row in rows:
            for stage, timing in row["result"]["stages"].items():
                stages[stage].append(timing)
        for stage, values in sorted(stages.items()):
            calls = sum(v["calls"] for v in values)
            total = sum(v["total_ms"] for v in values)
            lines.append(
                f"| {stage} | {calls} | {total / calls:.3f} | {total / len(rows):.3f} |"
            )
        init_path = directory / f"{version}.results.initialization.json"
        if init_path.exists():
            init = cast(Result, json.loads(init_path.read_text()))
            lines.extend(
                [
                    "",
                    "Initialization (excluded from round trip): "
                    + "; ".join(
                        f"{k}: {v['total_ms']:.1f} ms"
                        for k, v in init["stages"].items()
                        if k.startswith("load_")
                    )
                    + ".",
                    "",
                ]
            )
    lines.extend(
        [
            "",
            "## Paired successful round trips",
            "",
            "Only identical sample/repeat pairs with synthesized output in every completed engine are included below. Skips remain errors in the accuracy table above.",
            "",
            "| Engine | Matched pairs | Mean final text ms | Mean synth ready ms |",
            "|---|---:|---:|---:|",
        ]
    )
    if len(versions) >= 2:
        indexed = {
            name: {(row["id"], row["repeat"]): row for row in rows}
            for name, rows in versions.items()
        }
        common = set(next(iter(indexed.values())))
        for rows in indexed.values():
            common.intersection_update(rows)
        common = {
            key
            for key in common
            if all(
                rows[key]["result"]["synthesis_ready_ms"] for rows in indexed.values()
            )
        }
        for name, rows in indexed.items():
            selected = [rows[key]["result"] for key in common]
            lines.append(
                f"| {name} | {len(selected)} | {average([max(t['at_ms'] for t in result['texts'] if t['final_text']) for result in selected])} | {average([result['synthesis_ready_ms'][-1] for result in selected])} |"
            )
    else:
        lines.append(
            "At least two completed engines are required for paired comparison."
        )
    lines.extend(["", "## Paired transcription differences", ""])
    by_case: defaultdict[tuple[str, int], dict[str, str]] = defaultdict(dict)
    for detail in details:
        key = (str(detail["id"]), int(str(detail["repeat"])))
        by_case[key][str(detail["engine"])] = str(detail["hypothesis"])
    changed = 0
    for (identity, repeat), outputs in by_case.items():
        if len({tuple(words(text)) for text in outputs.values()}) > 1:
            changed += 1
            lines.extend(
                [
                    f"### {identity}, repeat {repeat}",
                    "",
                    f"Reference: {references[identity]['transcript']}",
                    "",
                ]
            )
            lines.extend(
                f"- {version}: {text or '(no final transcription)'}"
                for version, text in outputs.items()
            )
            lines.append("")
    if not changed:
        lines.append("No normalized transcript differences between completed variants.")
    lines.extend(
        [
            "",
            "All per-utterance references, outputs, WER/CER and opening/ending checks are in `accuracy.json`. Raw events/timings and synthesized WAVs are saved beside this report. Missing synthesis is shown as — rather than a zero-latency success.",
            "",
        ]
    )
    (directory / "accuracy.json").write_text(json.dumps(details, indent=2) + "\n")
    target = directory / "report.md"
    target.write_text("\n".join(lines))
    return target
