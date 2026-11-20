"""Build Windows x64 on Linux using cargo-xwin, optionally with WebGPU support."""

import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

from loguru import logger

from .common import lower_priority, root
from .distribution import package
from .windows_cross import configure_windows


def build(gpu: bool = False, jobs: int = 2) -> None:
    if platform.system() != "Linux":
        raise SystemExit(
            "This helper runs on Linux; use the normal build commands on Windows"
        )
    if jobs < 1:
        raise SystemExit("--jobs must be positive")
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
        raise SystemExit(
            "Missing build tools: " + ", ".join(missing) + ". See README.md for setup."
        )
    lower_priority()
    if gpu:
        subprocess.run(
            [
                sys.executable,
                "-m",
                "poibox_build",
                "gpu",
                "--target",
                "x86_64-pc-windows-msvc",
                "--jobs",
                str(jobs),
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
                str(jobs),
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
        logger.info(f"Windows build ready: {executable}")
