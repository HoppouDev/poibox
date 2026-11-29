"""Offline WER and stage timings through the actual current STT pipeline."""

import json
import os
import shutil
import subprocess
from pathlib import Path
from typing import Annotated, TypedDict, cast

import typer

from .__main__ import build
from .dataset import DATA, ROOT, Clip, sha256
from .instrument import BUILD, generate, replace, speech_directory
from .report import Result, Stage, edits, words

app = typer.Typer(add_completion=False)


class Row(TypedDict):
    id: str
    repeat: int
    elapsed_ms: float
    text: str
    result: Result


def score(rows: list[Row], references: dict[str, Clip]) -> tuple[int, int, int, int]:
    errors = count = skipped = false_positives = 0
    for row in rows:
        reference = words(references[row["id"]]["transcript"])
        hypothesis = words(row["text"])
        if reference:
            errors += sum(edits(reference, hypothesis))
            count += len(reference)
            skipped += not hypothesis
        else:
            false_positives += bool(hypothesis)
    return errors, count, skipped, false_positives


def report(output: Path, clips: list[Clip]) -> None:
    rows = cast(list[Row], json.loads((output / "replay.results.json").read_text()))
    references = {c["id"]: c for c in clips}
    errors, count, skipped, false_positives = score(rows, references)
    speech = [r for r in rows if references[r["id"]]["transcript"]]
    lines = [
        "# Offline STT replay",
        "",
        f"{len(speech)} speech trials; {errors}/{count} word errors; "
        + (f"WER {errors / count:.2%}" if count else "no reference words")
        + f"; skipped {skipped}; noise-only false positives {false_positives}.",
        "",
        "Actual capture/downmix with neutral manual gain → streaming resampler → Silero VAD → partial/final speech decoding and cleanup. VAD resets per clip; one second of silence precedes each recording and three seconds follow it. No forced EOF flush. No audio devices, synthesis, GUI or OSC. Timings are accelerated processing times, not live latency; nested stages overlap. CPU nice 0; GPU Normal (16 dispatches).",
        "",
        "| Stage | Calls | Mean ms/call | Mean ms/trial |",
        "|---|---:|---:|---:|",
    ]
    stages: dict[str, Stage] = {}
    for row in rows:
        for name, value in row["result"]["stages"].items():
            stage = stages.setdefault(name, {"calls": 0, "total_ms": 0.0})
            stage["calls"] += value["calls"]
            stage["total_ms"] += value["total_ms"]
    for name, stage in sorted(stages.items()):
        lines.append(
            f"| {name} | {stage['calls']} | {stage['total_ms'] / stage['calls']:.4f} | {stage['total_ms'] / len(rows):.4f} |"
        )
    initialization = cast(
        Result,
        json.loads((output / "replay.results.initialization.json").read_text()),
    )
    lines.extend(
        [
            "",
            "## Model initialization (excluded above)",
            "",
            "| Stage | Calls | Mean ms/call |",
            "|---|---:|---:|",
        ]
    )
    for name, stage in initialization["stages"].items():
        lines.append(
            f"| {name} | {stage['calls']} | {stage['total_ms'] / stage['calls']:.4f} |"
        )
    (output / "report.md").write_text("\n".join(lines) + "\n")


def model_files(model: Path, gpu: bool) -> list[Path]:
    variant = "q8" if gpu else "int8"
    files = [model.parent / "silero_vad.onnx"]
    if (model / "tokens.txt").is_file():
        files += [model / "tokens.txt"]
        files += [
            model / f"{part}.{variant}.onnx"
            for part in ("encoder", "decoder", "joiner")
        ]
    else:
        files += [model / "conv_frontend.onnx"]
        files += [
            model / f"{part}.{variant}.onnx{suffix}"
            for part in ("encoder", "decoder")
            for suffix in ("", ".data")
        ]
        files += sorted((model / "tokenizer").glob("*"))
        cached = model / "decoder.q8-cache-v2.onnx"
        if gpu and cached.is_file():
            files.append(cached)
        features = model / "encoder.q8-features-v1.onnx"
        if gpu and features.is_file():
            files.append(features)
    return files


def compile_replay(output: Path, gpu: bool) -> Path:
    workspace = BUILD / "replay"
    if workspace.exists():
        shutil.rmtree(workspace)
    generate(False, workspace)
    library = workspace / "stt"
    shutil.copy2(Path(__file__).with_suffix(".rs"), library / "src/replay.rs")
    lib = library / "src/lib.rs"
    lib.write_text(
        replace(
            lib.read_text(),
            'bench_metrics::measure("vad_flush", || vad.flush());',
            "// Dataset replay supplies trailing silence instead of forcing an endpoint.",
        )
        + "\npub mod replay;\n"
    )
    manifest = library / "Cargo.toml"
    manifest.write_text(
        manifest.read_text().replace(
            "[dependencies]",
            "[dependencies]\nserde.workspace = true\nserde_json.workspace = true",
        )
    )
    (workspace / "driver/src/main.rs").write_text("""fn main() -> anyhow::Result<()> {
        let mut args = std::env::args().skip(1);
        let first = args.next().expect("job JSON or --prepare DIR");
        if first == "--prepare" {
            // Same as the app's GPU start: a failure keeps the original decoder.
            let dir = args.next().expect("model directory");
            if let Err(error) = poibox_setup::prepare_fourier_gpu_cache(std::path::Path::new(&dir)) {
                eprintln!("GPU cache preparation unavailable; using original decoder: {error:#}");
            }
            return Ok(());
        }
        #[cfg(feature="gpu")] { unsafe extern "C" { fn PoiboxInitWebGpu() -> *const std::ffi::c_char; }
        let error = unsafe { PoiboxInitWebGpu() }; anyhow::ensure!(error.is_null(), "WebGPU init failed"); }
        poibox_stt::replay::run(std::path::Path::new(&first))
    }""")
    binary = build(False, gpu, workspace)
    saved = output / "stt-replay"
    shutil.copy2(binary, saved)
    shutil.copytree(workspace, output / "sources")
    return saved


def prepare_gpu_graphs(
    binary: Path, model: Path, gpu: bool, log: Path, environment: dict[str, str]
) -> None:
    """Derive Fourier's GPU cache/feature graphs as the app does before loading."""
    if not gpu or (model / "tokens.txt").is_file():
        return
    with log.open("w") as stream:
        subprocess.run(
            [str(binary), "--prepare", str(model)],
            env=environment,
            stdout=stream,
            stderr=stream,
            check=True,
        )


def provider_profile(gpu: bool, adapter: int) -> str:
    profile = "SessionConfig.session.intra_op.allow_spinning=0\nSessionConfig.session.inter_op.allow_spinning=0\n"
    if gpu:
        profile += f"SessionConfig.ep.webgpuexecutionprovider.dawnBackendType=Vulkan\nSessionConfig.ep.webgpuexecutionprovider.adapterIndex={adapter}\nSessionConfig.ep.webgpuexecutionprovider.maxNumPendingDispatches=16\n"
    return profile


@app.command()
def run(
    output: Path,
    gpu: bool = False,
    model: Path | None = None,
    manifest: Path = DATA / "manifest.json",
    repeats: Annotated[int, typer.Option(min=1)] = 2,
    adapter: Annotated[
        int, typer.Option(min=0, help="WebGPU adapter index, as in Compute")
    ] = 0,
) -> None:
    if os.getpriority(os.PRIO_PROCESS, 0) != 0:
        raise ValueError(
            "Launch from a normal-priority shell; compilation lowers its own priority"
        )
    clips = cast(list[Clip], json.loads(manifest.read_text()))
    if not clips or repeats < 1:
        raise ValueError("Choose a nonempty corpus and at least one repeat")
    for clip in clips:
        if sha256(ROOT / clip["path"]) != clip["sha256"]:
            raise ValueError(f"Dataset clip changed: {clip['id']}")
    model = model or (
        Path(os.environ.get("XDG_DATA_HOME", str(Path.home() / ".local/share")))
        / "poibox/models"
        / speech_directory(gpu=gpu)
    )
    if output.exists() and any(output.iterdir()):
        raise ValueError("Choose an empty result directory")
    output.mkdir(parents=True, exist_ok=True)
    output = output.resolve()
    (output / "manifest.json").write_text(json.dumps(clips, indent=2) + "\n")
    environment = os.environ.copy()
    if gpu:
        environment["LD_LIBRARY_PATH"] = str(
            ROOT / "target/gpu-native/webgpu-install/lib"
        )
    binary = compile_replay(output, gpu)
    prepare_gpu_graphs(binary, model, gpu, output / "prepare.log", environment)
    # Hashed after preparation so the prepared graphs actually used are recorded.
    hashes = {str(path): sha256(path) for path in model_files(model, gpu)}
    (output / "model-hashes.json").write_text(json.dumps(hashes, indent=2) + "\n")
    profile = output / "provider.txt"
    profile.write_text(provider_profile(gpu, adapter))
    job = {
        "clips": clips,
        "repeats": repeats,
        "model": str(model.resolve()),
        "provider": f"{'webgpu' if gpu else 'cpu'}:{profile}",
        "output": str(output / "replay.results.json"),
    }
    path = output / "job.json"
    path.write_text(json.dumps(job, indent=2) + "\n")
    with (output / "run.log").open("w") as log:
        subprocess.run(
            [str(binary), str(path)],
            cwd=ROOT,
            env=environment,
            stdout=log,
            stderr=log,
            check=True,
        )
    report(output, clips)


if __name__ == "__main__":
    app()
