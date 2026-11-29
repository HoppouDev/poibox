"""Run with uv run python -m tests.stt_benchmark --help."""

import json
import os
import shutil
import subprocess
from datetime import UTC, datetime
from pathlib import Path
from typing import Annotated, TypedDict, cast

import typer
from loguru import logger

from .dataset import DATA, ROOT, Clip, prepare, sha256
from .instrument import BUILD, OLD, generate, speech_directory
from .report import report

app = typer.Typer(no_args_is_help=True)


class Module(TypedDict):
    index: int
    name: str
    argument: str


def cleanup(pid: int) -> None:
    """Also clean up owned modules if the child is interrupted or crashes."""
    data = subprocess.check_output(
        ["pactl", "--format=json", "list", "modules"], text=True
    )
    modules = cast(list[Module], json.loads(data))
    for module in reversed(modules):
        if (
            module["name"] in ("module-null-sink", "module-remap-source")
            and f"poibox_bench_{pid}_" in module["argument"]
        ):
            subprocess.run(["pactl", "unload-module", str(module["index"])], check=True)


@app.command()
def dataset(per_split: Annotated[int, typer.Option(min=1)] = 4) -> None:
    """Download verified archives and select diverse-speaker short clips and variants."""
    clips = prepare(per_split)
    logger.info(
        "Prepared {} clips ({:.1f} seconds)",
        len(clips),
        sum(c["seconds"] for c in clips),
    )


def build(old: bool, gpu: bool, workspace: Path | None = None) -> Path:
    workspace = workspace or generate(old)
    environment = os.environ.copy()
    for key in (
        "SHERPA_ONNX_LIB_DIR",
        "CARGO_BUILD_TARGET",
        "CARGO_ENCODED_RUSTFLAGS",
        "RUSTFLAGS",
        "CARGO_TARGET_DIR",
    ):
        environment.pop(key, None)
    target = BUILD / ("gpu-build" if gpu else "cpu-build")
    environment["CARGO_TARGET_DIR"] = str(target)
    environment["CARGO_BUILD_JOBS"] = "2"
    if gpu:
        library = ROOT / "target/gpu-native/webgpu-install/lib"
        if not (library / "libonnxruntime_providers_webgpu.so").is_file():
            raise ValueError("Build the GPU runtime first: uv run poibox-build gpu")
        environment["SHERPA_ONNX_LIB_DIR"] = str(library)
    arguments = [
        "nice",
        "-n",
        "10",
        "cargo",
        "build",
        "--release",
        "--manifest-path",
        str(workspace / "Cargo.toml"),
        "-p",
        "stt_benchmark",
    ]
    if old or gpu:
        arguments.extend(["--features", "old" if old else "gpu"])
    subprocess.run(arguments, cwd=ROOT, env=environment, check=True)
    # CPU variants share the cargo cache but need distinct executables.
    binary = BUILD / ("old-cpu" if old else "current-gpu" if gpu else "current-cpu")
    shutil.copy2(target / "release/stt_benchmark", binary)
    return binary


@app.command()
def run(
    repeats: Annotated[int, typer.Option(min=1)] = 2,
    limit: Annotated[int, typer.Option(min=0)] = 0,
    warmup: bool = False,
    quality: str | None = None,
    output: Path | None = None,
) -> None:
    """Benchmark original CPU, current CPU and current GPU, sequentially on identical audio."""
    if os.getpriority(os.PRIO_PROCESS, 0) != 0:
        raise ValueError(
            "Launch tests from a normal-priority shell, without nice; builds lower their own priority"
        )
    if not (DATA / "manifest.json").exists():
        raise ValueError("First run: uv run python -m tests.stt_benchmark dataset")
    clips = cast(list[Clip], json.loads((DATA / "manifest.json").read_text()))
    if quality:
        clips = [c for c in clips if c["quality"] == quality]
    if limit:
        clips = clips[:limit]
    if not clips:
        raise ValueError("No clips selected")
    for clip in clips:
        if sha256(ROOT / clip["path"]) != clip["sha256"]:
            raise ValueError(f"Dataset clip changed: {clip['id']}")
    output = output or DATA / "results" / datetime.now(UTC).strftime("%Y%m%dT%H%M%SZ")
    if output.exists() and any(output.iterdir()):
        raise ValueError(f"Choose an empty result directory: {output}")
    output.mkdir(parents=True, exist_ok=True)
    models = (
        Path(os.environ.get("XDG_DATA_HOME", str(Path.home() / ".local/share")))
        / "poibox/models"
    )
    model_hashes = {
        str(p.relative_to(models)): sha256(p)
        for p in models.rglob("*")
        if p.is_file() and p.suffix in (".onnx", ".data", ".txt", ".bin")
    }
    metadata: dict[str, object] = {
        "old_revision": OLD,
        "dependency_policy": "Historical engine source with current locked dependency versions (sherpa-onnx 2.0.1 and CPAL 0.18.2 match the historical versions).",
        "gpu_device": "Dawn high-performance Vulkan adapter 0",
        "benchmark_sources": {
            p.name: sha256(p)
            for p in Path(__file__).parent.iterdir()
            if p.suffix in (".rs", ".py")
        },
        "gpu_runtime": {
            p.name: sha256(p)
            for p in (ROOT / "target/gpu-native/webgpu-install/lib").glob("*.so")
        },
        "current_revision": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True
        ).strip(),
        "working_tree_diff": subprocess.check_output(
            ["git", "diff", "HEAD", "--", "crates"], cwd=ROOT, text=True
        ),
        "repeats": repeats,
        "warmup": warmup,
        "dataset_sha256": sha256(DATA / "manifest.json"),
        "platform": subprocess.check_output(["uname", "-a"], text=True).strip(),
        "cpu": subprocess.check_output(["lscpu"], text=True),
        "priority": "current CPU nice=0 GPU Normal batch=16; historical unchanged",
        "inherited_niceness": os.getpriority(os.PRIO_PROCESS, 0),
        "scope": "Actual historical/current CPAL STT and TTS source; always-open hand gate, synthesis enabled; no GUI/OSC",
        "models": model_hashes,
    }
    (output / "manifest.json").write_text(json.dumps(clips, indent=2) + "\n")
    (output / "metadata.json").write_text(json.dumps(metadata, indent=2) + "\n")
    # Build at nice 10, launch benchmarks from this normal-priority process.
    binaries = [
        (name, build(old, gpu), old, gpu)
        for name, old, gpu in (
            ("old-cpu", True, False),
            ("current-cpu", False, False),
            ("current-gpu", False, True),
        )
    ]
    for name in ("old", "current"):
        shutil.copytree(BUILD / name, output / "sources" / name)
    for name, binary, old, gpu in binaries:
        profile = output / f"{name}.profile.txt"
        profile.write_text(
            "SessionConfig.session.intra_op.allow_spinning=0\nSessionConfig.session.inter_op.allow_spinning=0\n"
            + (
                "SessionConfig.ep.webgpuexecutionprovider.dawnBackendType=Vulkan\nSessionConfig.ep.webgpuexecutionprovider.adapterIndex=0\nSessionConfig.ep.webgpuexecutionprovider.maxNumPendingDispatches=16\n"
                if gpu
                else ""
            )
        )
        job = {
            "root": str(ROOT),
            "clips": clips,
            "speech": str(models / speech_directory(old=old, gpu=gpu)),
            "voice": str(
                models
                / ("kokoro-multi-lang-v1_0" if gpu else "kokoro-int8-multi-lang-v1_0")
            ),
            "espeak": str(models.parent / "espeak-ng"),
            "provider": "cpu"
            if old
            else f"{'webgpu' if gpu else 'cpu'}:{profile.resolve()}",
            "output": str(output.resolve() / f"{name}.results.json"),
            "repeats": repeats,
            "warmup": warmup,
        }
        path = output / f"{name}.job.json"
        path.write_text(json.dumps(job, indent=2) + "\n")
        environment = os.environ.copy()
        if gpu:
            environment["LD_LIBRARY_PATH"] = str(
                ROOT / "target/gpu-native/webgpu-install/lib"
            )
        logger.info("Running {}", name)
        with (output / f"{name}.log").open("w") as log:
            with subprocess.Popen(
                [str(binary), str(path.resolve())],
                cwd=ROOT,
                env=environment,
                stdout=log,
                stderr=log,
            ) as child:
                try:
                    status = child.wait(
                        timeout=180
                        + (repeats + int(warmup))
                        * sum(c["seconds"] + 120 for c in clips)
                    )
                    if status:
                        raise RuntimeError(
                            f"{name} failed ({status}); see {output / f'{name}.log'}"
                        )
                finally:
                    if child.poll() is None:
                        child.terminate()
                        try:
                            child.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            child.kill()
                            child.wait()
                    cleanup(child.pid)
        for name in ("decoder.q8-cache-v2.onnx", "encoder.q8-features-v1.onnx"):
            prepared = models / speech_directory(gpu=True) / name
            if prepared.is_file():
                model_hashes[str(prepared.relative_to(models))] = sha256(prepared)
        (output / "metadata.json").write_text(json.dumps(metadata, indent=2) + "\n")
        logger.info("Completed {}; report {}", name, report(output, clips))


if __name__ == "__main__":
    app()
