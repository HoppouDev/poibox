"""Build optional WebGPU acceleration (Python 3.12+, CMake and Git required)."""

import os
import platform
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path
from zipfile import ZipFile

from loguru import logger

from .common import download, lower_priority, root
from .distribution import copy_runtime, package
from .windows_cross import configure_windows


def unpack_source(archive: Path, source: Path) -> None:
    with tempfile.TemporaryDirectory(dir=source.parent) as staging:
        with tarfile.open(archive) as bundle:
            # Example-only symlinks include absolute paths and need Windows privileges.
            members = (entry for entry in bundle if entry.isfile() or entry.isdir())
            bundle.extractall(staging, members=members, filter="data")
        (Path(staging) / source.name).rename(source)


def build(jobs: int = 2, target: str | None = None) -> None:
    if platform.system() not in (
        "Linux",
        "Windows",
    ) or platform.machine().lower() not in ("x86_64", "amd64"):
        raise SystemExit("GPU builds currently support x64 Linux and Windows")
    cross_windows = target is not None
    if cross_windows and platform.system() != "Linux":
        raise SystemExit("--target is for Linux hosts; omit it for native builds")
    windows = os.name == "nt" or cross_windows
    lower_priority()

    work = root / "target" / "gpu-native"
    work.mkdir(parents=True, exist_ok=True)
    archive = work / "sherpa-onnx-v2.0.1.tar.gz"
    download(
        "https://github.com/k2-fsa/sherpa-onnx/archive/refs/tags/v2.0.1.tar.gz",
        "24ecc0fccf6344c2556e7c229c849e9f61bf9456b915615197d85f35e3f177e7",
        archive,
    )
    source = work / "sherpa-onnx-2.0.1"
    patch = root / "scripts/sherpa-onnx-gpu.patch"
    applied = (
        source.exists()
        and subprocess.run(
            ["git", "apply", "--unidiff-zero", "--reverse", "--check", str(patch)],
            check=False,
            cwd=source,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ).returncode
        == 0
    )
    if not applied:
        # Rebuild from pristine cached source when the local patch changes.
        if source.exists():
            shutil.rmtree(source)
        unpack_source(archive, source)
        subprocess.run(
            ["git", "apply", "--unidiff-zero", str(patch)], cwd=source, check=True
        )

    if windows:
        wheel_url = (
            "https://files.pythonhosted.org/packages/7e/36/"
            "9935a5b7851099da3da81d9e04f3021bcc61a5a1039e6c098cf08e5c6607/"
            "onnxruntime_ep_webgpu-0.5.0-py3-none-win_amd64.whl"
        )
        wheel_digest = (
            "713b94e7b4ce5979a356e19b926ecba2c0d4ba24f857ef4bbb11c75c37cc5b61"
        )
        gpu_libraries = ["onnxruntime_providers_webgpu.dll", "dxcompiler.dll"]
    else:
        wheel_url = (
            "https://files.pythonhosted.org/packages/e2/1d/"
            "ac0ccbe8bd6435b6e1946fea964790ffa3d73ee2513775e90958fd6b860e/"
            "onnxruntime_ep_webgpu-0.5.0-py3-none-manylinux_2_28_x86_64.whl"
        )
        wheel_digest = (
            "b6baa3e223d9a679023388b1179e5597b6bc0d282ba72f2afe38d46ef37deeb4"
        )
        gpu_libraries = ["libonnxruntime_providers_webgpu.so"]
    wheel = work / ("webgpu-0.5.0-win.whl" if windows else "webgpu-0.5.0.whl")
    download(wheel_url, wheel_digest, wheel)

    native = work / "windows-x86_64" if cross_windows else work
    build = native / "build-webgpu"
    install = native / "webgpu-install"
    env = os.environ.copy()
    # Use the pinned CPU runtime, independent of a system CUDA/ROCm installation.
    env.pop("SHERPA_ONNXRUNTIME_INCLUDE_DIR", None)
    env.pop("SHERPA_ONNXRUNTIME_LIB_DIR", None)
    toolchain = configure_windows(root, env) if cross_windows else None
    cross_flags = []
    if cross_windows:
        cross_flags = [
            "-G",
            "Ninja",
            f"-DCMAKE_TOOLCHAIN_FILE={toolchain}",
            "-DCMAKE_VS_PLATFORM_NAME=x64",
            "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded",
        ]

    subprocess.run(
        [
            "cmake",
            "-S",
            str(source),
            "-B",
            str(build),
            *(["-A", "x64"] if os.name == "nt" else []),
            *cross_flags,
            "-DCMAKE_BUILD_TYPE=Release",
            f"-DCMAKE_INSTALL_PREFIX={install}",
            "-DBUILD_SHARED_LIBS=ON",
            "-DSHERPA_ONNX_ENABLE_PORTAUDIO=OFF",
            "-DSHERPA_ONNX_ENABLE_WEBSOCKET=OFF",
            "-DSHERPA_ONNX_ENABLE_BINARY=OFF",
            "-DSHERPA_ONNX_BUILD_C_API_EXAMPLES=OFF",
            "-DSHERPA_ONNX_ENABLE_SPEAKER_DIARIZATION=OFF",
            "-DSHERPA_ONNX_USE_PRE_INSTALLED_ONNXRUNTIME_IF_AVAILABLE=OFF",
        ],
        env=env,
        check=True,
    )
    subprocess.run(
        [
            "cmake",
            "--build",
            str(build),
            "--config",
            "Release",
            "--parallel",
            str(jobs),
        ],
        env=env,
        check=True,
    )
    subprocess.run(
        ["cmake", "--install", str(build), "--config", "Release"],
        env=env,
        check=True,
    )
    lib = install / "lib"
    if windows:
        for dll in (install / "bin").glob("*.dll"):
            shutil.copy2(dll, lib / dll.name)
    with ZipFile(wheel) as contents:
        for library in gpu_libraries:
            (lib / library).write_bytes(
                contents.read(f"onnxruntime_ep_webgpu/{library}")
            )
        for name in ["LICENSE", "ThirdPartyNotices.txt"]:
            (lib / f"WebGPU-{name}").write_bytes(
                contents.read(f"onnxruntime_ep_webgpu-0.5.0.dist-info/licenses/{name}")
            )
    env["SHERPA_ONNX_LIB_DIR"] = str(lib)
    env["CARGO_BUILD_JOBS"] = str(jobs)
    target_dir = Path(env.get("CARGO_TARGET_DIR", root / "target"))
    if not target_dir.is_absolute():
        target_dir = root / target_dir
    profiles = target_dir / target if target is not None else target_dir
    # Cargo's loader paths otherwise prefer stale copies from a cached sys build.
    for profile in ("debug", "release"):
        copy_runtime(lib, profiles / profile)
    subprocess.run(
        [
            "cargo",
            *(["xwin"] if cross_windows else []),
            "build",
            "--release",
            "-p",
            "poibox",
            # Jarvis's VR view layer, shipped beside the app (Linux only).
            *([] if windows else ["-p", "jarvis_vr_capture"]),
            "--features",
            "poibox/gpu",
            *(["--target", target] if cross_windows else []),
        ],
        cwd=root,
        env=env,
        check=True,
    )
    cargo_output = (
        target_dir / target / "release"
        if target is not None
        else target_dir / "release"
    )
    executable = package(root, cargo_output, "windows" if windows else "linux", lib)
    logger.info(f"GPU build ready: {executable}")
    logger.info(f"Native libraries: {lib}")
