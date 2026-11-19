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
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    if platform.system() not in (
        "Linux",
        "Windows",
    ) or platform.machine().lower() not in ("x86_64", "amd64"):
        parser.error("GPU builds currently support x64 Linux and Windows")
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
            check=True,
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

    if os.name == "nt":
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
    wheel = work / ("webgpu-0.5.0-win.whl" if os.name == "nt" else "webgpu-0.5.0.whl")
    download(wheel_url, wheel_digest, wheel)

    build = work / "build-webgpu"
    install = work / "webgpu-install"
    env = os.environ.copy()
    # Use the pinned CPU runtime, independent of a system CUDA/ROCm installation.
    env.pop("SHERPA_ONNXRUNTIME_INCLUDE_DIR", None)
    env.pop("SHERPA_ONNXRUNTIME_LIB_DIR", None)
    subprocess.run(
        [
            "cmake",
            "-S",
            str(source),
            "-B",
            str(build),
            *(["-A", "x64"] if os.name == "nt" else []),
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
        check=True,
    )
    subprocess.run(
        ["cmake", "--install", str(build), "--config", "Release"], check=True
    )
    lib = install / "lib"
    if os.name == "nt":
        for dll in (install / "bin").glob("*.dll"):
            shutil.copy2(dll, lib / dll.name)
    with ZipFile(wheel) as package:
        for library in gpu_libraries:
            (lib / library).write_bytes(
                package.read(f"onnxruntime_ep_webgpu/{library}")
            )
        for name in ["LICENSE", "ThirdPartyNotices.txt"]:
            (lib / f"WebGPU-{name}").write_bytes(
                package.read(f"onnxruntime_ep_webgpu-0.5.0.dist-info/licenses/{name}")
            )
    env["SHERPA_ONNX_LIB_DIR"] = str(lib)
    env["CARGO_BUILD_JOBS"] = str(args.jobs)
    subprocess.run(
        ["cargo", "build", "--release", "-p", "poibox", "--features", "gpu"],
        cwd=root,
        env=env,
        check=True,
    )
    # Cargo doesn't notice changes to prebuilt native libraries at the same path.
    output = root / "target" / "release"
    for library in lib.iterdir():
        if library.is_file() and (
            ".so" in library.name
            or library.suffix == ".dll"
            or library.name.startswith("WebGPU-")
        ):
            shutil.copy2(library, output / library.name)
    print(
        f"GPU build ready: {output / ('poibox.exe' if os.name == 'nt' else 'poibox')}"
    )
    print(f"Native libraries: {lib}")


if __name__ == "__main__":
    main()
