"""Build Linux and Windows x64 apps, AppImage, Flatpak and Inno Setup from Linux."""

import os
import platform
import subprocess
import sys
from pathlib import Path

from loguru import logger

from .common import lower_priority, root
from .distribution import package


def build(gpu: bool = False, jobs: int = 2) -> None:
    if platform.system() != "Linux" or platform.machine().lower() not in (
        "x86_64",
        "amd64",
    ):
        raise SystemExit("Build all platforms from an x64 Linux host")
    if jobs < 1:
        raise SystemExit("--jobs must be positive")
    lower_priority()
    env = os.environ.copy()
    env["CARGO_BUILD_JOBS"] = str(jobs)
    env.pop("CARGO_BUILD_TARGET", None)
    # Each helper selects its own native libraries; never inherit another platform's.
    env.pop("SHERPA_ONNX_LIB_DIR", None)

    def run(label: str, command: list[str]) -> None:
        logger.info(f"Building {label}...")
        try:
            subprocess.run(command, cwd=root, env=env, check=True)
        except (subprocess.CalledProcessError, OSError) as error:
            raise SystemExit(f"Build stopped at {label}: {error}") from error

    job_args = ["--jobs", str(jobs)]
    if gpu:
        run(
            "Linux app (GPU)",
            [sys.executable, "-m", "poibox_build", "gpu", *job_args],
        )
    else:
        run(
            "Linux app (CPU)",
            [
                "cargo",
                "build",
                "--locked",
                "--release",
                "-p",
                "poibox",
                # Jarvis's VR view layer, shipped beside the app (Linux only).
                "-p",
                "jarvis_vr_capture",
                *job_args,
            ],
        )
        target = Path(env.get("CARGO_TARGET_DIR", root / "target"))
        if not target.is_absolute():
            target = root / target
        package(root, target / "release", "linux")
    # Build and package one platform before another Cargo build can replace its files.
    run(
        "Linux AppImage",
        [sys.executable, "-m", "poibox_build", "appimage"],
    )
    run(
        "Linux Flatpak",
        [sys.executable, "-m", "poibox_build", "flatpak"],
    )
    run(
        "Windows app",
        [
            sys.executable,
            "-m",
            "poibox_build",
            "windows",
            *job_args,
            *(["--gpu"] if gpu else []),
        ],
    )
    run("Windows installer", [sys.executable, "-m", "poibox_build", "installer"])
    logger.info(f"All builds ready: {root / 'dist/linux'} and {root / 'dist/windows'}")
