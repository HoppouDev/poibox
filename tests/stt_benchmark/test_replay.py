"""WER must count empty output as failure while tracking noise hallucinations."""

from pathlib import Path
from typing import cast

from .dataset import Clip
from .replay import Row, model_files, prepare_gpu_graphs, provider_profile, score


def test_replay_scores_missed_speech_and_noise_separately() -> None:
    clips = {
        name: cast(Clip, {"transcript": text})
        for name, text in (("a", "hello world"), ("b", "hello world"), ("noise", ""))
    }
    rows = cast(
        list[Row],
        [
            {"id": "a", "text": "hello"},
            {"id": "b", "text": ""},
            {"id": "noise", "text": "hello"},
        ],
    )
    assert score(rows, clips) == (3, 4, 1, 1)


def test_model_hash_inputs_cover_both_recognizers_and_weight_sidecars(
    tmp_path: Path,
) -> None:
    model = tmp_path / "model"
    (model / "tokenizer").mkdir(parents=True)
    (model / "tokenizer/vocab.json").touch()
    for gpu, variant in [(False, "int8"), (True, "q8")]:
        files = model_files(model, gpu)
        assert model / "conv_frontend.onnx" in files
        assert model / f"decoder.{variant}.onnx.data" in files
        assert model / f"encoder.{variant}.onnx.data" in files
        assert model / "tokenizer/vocab.json" in files
        (model / "tokens.txt").touch()
        files = model_files(model, gpu)
        assert model / "tokens.txt" in files
        assert model / f"joiner.{variant}.onnx" in files
        assert not any(path.name.endswith(".data") for path in files)
        assert model / "conv_frontend.onnx" not in files
        (model / "tokens.txt").unlink()
    cached = model / "decoder.q8-cache-v2.onnx"
    cached.touch()
    assert cached in model_files(model, True)
    assert cached not in model_files(model, False)
    features = model / "encoder.q8-features-v1.onnx"
    features.touch()
    assert features in model_files(model, True)
    assert features not in model_files(model, False)


def test_only_gpu_fourier_replays_prepare_graphs_like_the_app(tmp_path: Path) -> None:
    calls = tmp_path / "calls"
    binary = tmp_path / "replay"
    binary.write_text(f'#!/bin/sh\necho "$@" >> {calls}\n')
    binary.chmod(0o755)
    model = tmp_path / "model"
    model.mkdir()
    log = tmp_path / "prepare.log"
    prepare_gpu_graphs(binary, model, False, log, {})
    assert not calls.exists()
    prepare_gpu_graphs(binary, model, True, log, {})
    assert calls.read_text() == f"--prepare {model}\n"
    (model / "tokens.txt").touch()
    prepare_gpu_graphs(binary, model, True, log, {})
    assert calls.read_text().count("--prepare") == 1


def test_gpu_profile_selects_the_requested_adapter_and_cpu_ignores_it() -> None:
    assert "webgpuexecutionprovider.adapterIndex=1\n" in provider_profile(True, 1)
    assert "webgpu" not in provider_profile(False, 1)
    assert "allow_spinning=0" in provider_profile(False, 0)
