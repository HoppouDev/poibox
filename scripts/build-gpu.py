#!/usr/bin/env python3
"""Build optional WebGPU acceleration (Python 3.12+, CMake and Git required)."""

import argparse
import hashlib
import os
import platform
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
from pathlib import Path
from zipfile import ZipFile

from distribution import package
from windows_cross import configure_windows


def download(url, digest, path):
    if not path.exists():
        partial = path.with_suffix(".partial")
        with (
            urllib.request.urlopen(url, timeout=30) as response,
            partial.open("wb") as output,
        ):
            shutil.copyfileobj(response, output)
        with partial.open("rb") as downloaded:
            if hashlib.file_digest(downloaded, "sha256").hexdigest() != digest:
                partial.unlink()
                raise SystemExit(f"Source checksum mismatch: {url}")
        partial.rename(path)
    with path.open("rb") as downloaded:
        if hashlib.file_digest(downloaded, "sha256").hexdigest() != digest:
            raise SystemExit(f"Source checksum mismatch; remove {path} and retry")


def unpack_source(archive, source):
    with tempfile.TemporaryDirectory(dir=source.parent) as staging:
        with tarfile.open(archive) as bundle:
            # Example-only symlinks include absolute paths and need Windows privileges.
            members = (entry for entry in bundle if entry.isfile() or entry.isdir())
            bundle.extractall(staging, members=members, filter="data")
        (Path(staging) / source.name).rename(source)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument(
        "--target",
        choices=["x86_64-pc-windows-msvc"],
        help="Cross-compile Windows from Linux",
    )
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    if platform.system() not in (
        "Linux",
        "Windows",
    ) or platform.machine().lower() not in ("x86_64", "amd64"):
        parser.error("GPU builds currently support x64 Linux and Windows")
    cross_windows = args.target is not None
    if cross_windows and platform.system() != "Linux":
        parser.error("--target is for Linux hosts; omit it for native builds")
    windows = os.name == "nt" or cross_windows
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes

        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.GetCurrentProcess.restype = wintypes.HANDLE
        kernel.SetPriorityClass.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        if not kernel.SetPriorityClass(kernel.GetCurrentProcess(), 0x4000):
            raise ctypes.WinError(ctypes.get_last_error())
    else:
        priority = os.getpriority(os.PRIO_PROCESS, 0)
        if priority < 10:
            os.nice(10 - priority)

    root = Path(__file__).resolve().parent.parent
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
            str(args.jobs),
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
    env["CARGO_BUILD_JOBS"] = str(args.jobs)
    subprocess.run(
        [
            "cargo",
            *(["xwin"] if cross_windows else []),
            "build",
            "--release",
            "-p",
            "poibox",
            "--features",
            "gpu",
            *(["--target", args.target] if cross_windows else []),
        ],
        cwd=root,
        env=env,
        check=True,
    )
    target_dir = Path(env.get("CARGO_TARGET_DIR", root / "target"))
    if not target_dir.is_absolute():
        target_dir = root / target_dir
    cargo_output = (
        target_dir / args.target / "release"
        if cross_windows
        else target_dir / "release"
    )
    executable = package(root, cargo_output, "windows" if windows else "linux", lib)
    print(f"GPU build ready: {executable}")
    print(f"Native libraries: {lib}")


if __name__ == "__main__":
    main()
