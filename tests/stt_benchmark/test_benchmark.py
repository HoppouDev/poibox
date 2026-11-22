"""Offline checks for scoring, deterministic fixtures and source instrumentation."""

from pathlib import Path

import pytest

from .dataset import degraded, pcm, write_pcm
from .instrument import (
    OLD,
    ROOT,
    instrument_stt,
    instrument_tts,
    replace,
    speech_directory,
)
from .report import edits, words


def test_alignment_counts_missing_opening_and_ending() -> None:
    assert words("That’s kinda crazy, DUDE!") == ["that's", "kinda", "crazy", "dude"]
    assert edits(words("that's kinda crazy dude"), words("kinda crazy")) == (0, 2, 0)
    assert edits(["blue", "book"], ["red", "book", "today"]) == (1, 0, 1)
    assert edits(["a", "b"], []) == (0, 2, 0)
    assert edits([], ["a"]) == (0, 0, 1)


def test_current_and_historical_models_remain_distinct() -> None:
    setup = (ROOT / "crates/poibox_setup/src/lib.rs").read_text()
    for gpu in (False, True):
        assert f'"{speech_directory(gpu=gpu)}"' in setup
    assert speech_directory(old=True).endswith("v2-int8")
    assert speech_directory(old=True) != speech_directory()


def test_degradations_preserve_duration_and_are_reproducible(tmp_path: Path) -> None:
    values = [0.2, -0.3, 0.4] * 100
    assert degraded(values, "quiet") == [v * 0.08 for v in values]
    noisy = degraded(values, "noise-15db")
    assert len(noisy) == len(values)
    assert noisy == degraded(values, "noise-15db")
    assert noisy != values
    path = tmp_path / "sample.wav"
    write_pcm(path, values)
    assert pcm(path) == pytest.approx(values, abs=4e-5)


def test_instrumentation_fails_closed_when_source_changes() -> None:
    with pytest.raises(ValueError, match="anchor changed"):
        replace("one", "two", "three")
    with pytest.raises(ValueError, match="anchor changed"):
        replace("one one", "one", "two")
    current = (ROOT / "crates/poibox_stt/src/lib.rs").read_text()
    measured = instrument_stt(current, False)
    assert "GainProcessor" not in measured
    assert "audio.finish(" in measured
    assert "model.num_threads = 4;" in measured
    assert "min_silence_duration: 0.5" in measured
    tts = instrument_tts((ROOT / "crates/poibox_tts/src/lib.rs").read_text())
    assert "bench_metrics::first_audio();" in tts
    assert "bench_metrics::finished();" in tts
    assert "speed: 1.0," in tts
    assert "voice.tts.sample_rate()," in tts
    assert len(OLD) == 40


def test_report_counts_empty_finals_as_deletions(tmp_path: Path) -> None:
    import json

    from .dataset import Clip
    from .report import report

    clip = Clip(
        id="a",
        source_id="a",
        quality="quiet",
        transcript="hello world",
        path="unused.wav",
        seconds=1.0,
        sha256="unused",
    )
    rows: list[dict[str, object]] = [
        {
            "id": "a",
            "repeat": 1,
            "seconds": 1,
            "result": {
                "texts": [{"text": "hello world", "final_text": False, "at_ms": 100}],
                "synthesis_ready_ms": [],
                "stages": {},
            },
        }
    ]
    (tmp_path / "old-cpu.results.json").write_text(json.dumps(rows))
    text = report(tmp_path, [clip]).read_text()
    assert "100.0% | 0/2/0 | 0 | 1 | — | — | —" in text
    assert '"hypothesis": ""' in (tmp_path / "accuracy.json").read_text()
    (tmp_path / "current-cpu.results.json").write_text(json.dumps(rows))
    text = report(tmp_path, [clip]).read_text()
    assert text.count("| Engine | Quality |") == 2


def test_crash_cleanup_only_unloads_owned_modules(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import json
    import subprocess

    from .__main__ import cleanup

    calls: list[list[str]] = []

    def output(args: list[str], *, text: bool) -> str:
        assert text
        assert args == ["pactl", "--format=json", "list", "modules"]
        return json.dumps(
            [
                {
                    "index": 1,
                    "name": "module-null-sink",
                    "argument": "sink_name=poibox_bench_123_input",
                },
                {
                    "index": 2,
                    "name": "module-remap-source",
                    "argument": "master=poibox_bench_123_input.monitor",
                },
                {
                    "index": 3,
                    "name": "module-null-sink",
                    "argument": "sink_name=poibox_bench_1234_input",
                },
                {
                    "index": 4,
                    "name": "module-null-sink",
                    "argument": "sink_name=other-app",
                },
            ]
        )

    def run(args: list[str], *, check: bool) -> None:
        assert check
        calls.append(args)

    monkeypatch.setattr(subprocess, "check_output", output)
    monkeypatch.setattr(subprocess, "run", run)
    cleanup(123)
    assert calls == [["pactl", "unload-module", "2"], ["pactl", "unload-module", "1"]]


def test_benchmark_rejects_inherited_background_priority(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    import os

    from .__main__ import run

    def priority(which: int, who: int) -> int:
        assert which == os.PRIO_PROCESS and who == 0
        return 10

    monkeypatch.setattr(os, "getpriority", priority)
    with pytest.raises(ValueError, match="normal-priority shell"):
        run()


def test_revisions_have_distinct_cargo_package_ids(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    import tomllib

    from . import instrument

    monkeypatch.setattr(instrument, "BUILD", tmp_path)
    for old in (True, False):
        workspace = instrument.generate(old)
        variant = "old" if old else "current"
        manifest = tomllib.loads((workspace / "stt/Cargo.toml").read_text())
        assert manifest["package"]["name"] == f"benchmark_{variant}_stt"
        driver = tomllib.loads((workspace / "driver/Cargo.toml").read_text())
        assert (
            driver["dependencies"]["poibox_stt"]["package"]
            == f"benchmark_{variant}_stt"
        )
