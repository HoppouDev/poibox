#!/usr/bin/env python3
"""Build Windows x64 on Linux using cargo-xwin, optionally with WebGPU support."""

import argparse
import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

from distribution import package
from windows_cross import configure_windows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--gpu", action="store_true", help="Include optional GPU acceleration"
    )
    parser.add_argument("--jobs", type=int, default=2)
    args = parser.parse_args()
    if platform.system() != "Linux":
        parser.error(
            "This helper runs on Linux; use the normal build commands on Windows"
        )
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    required = [
        "cargo-xwin",
        "clang-cl",
        "lld-link",
        "llvm-lib",
        "llvm-rc",
        "cmake",
        "ninja",
    ]
    missing = [name for name in required if shutil.which(name) is None]
    if missing:
        parser.error(
            "Missing build tools: " + ", ".join(missing) + ". See README.md for setup."
        )
    priority = os.getpriority(os.PRIO_PROCESS, 0)
    if priority < 10:
        os.nice(10 - priority)
    root = Path(__file__).resolve().parent.parent
    if args.gpu:
        subprocess.run(
            [
                sys.executable,
                str(root / "scripts" / "build-gpu.py"),
                "--target",
                "x86_64-pc-windows-msvc",
                "--jobs",
                str(args.jobs),
            ],
            cwd=root,
            check=True,
        )
    else:
        env = os.environ.copy()
        # Do not accidentally link a cached Linux GPU build into the Windows executable.
        env.pop("SHERPA_ONNX_LIB_DIR", None)
        configure_windows(root, env)
        subprocess.run(
            [
                "cargo",
                "xwin",
                "build",
                "--locked",
                "--release",
                "-p",
                "poibox",
                "--target",
                "x86_64-pc-windows-msvc",
                "--jobs",
                str(args.jobs),
            ],
            cwd=root,
            env=env,
            check=True,
        )
        target = Path(env.get("CARGO_TARGET_DIR", root / "target"))
        if not target.is_absolute():
            target = root / target
        executable = package(
            root, target / "x86_64-pc-windows-msvc" / "release", "windows"
        )
        print(f"Windows build ready: {executable}")


if __name__ == "__main__":
    main()
