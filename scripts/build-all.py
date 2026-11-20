#!/usr/bin/env python3
"""Build Linux and Windows x64 apps, AppImage, Flatpak and Inno Setup from Linux."""

import argparse
import os
import platform
import subprocess
import sys
from pathlib import Path

from distribution import package


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--gpu", action="store_true", help="Include GPU acceleration on both platforms"
    )
    parser.add_argument(
        "--jobs", type=int, default=2, help="Compilation jobs (default: 2)"
    )
    args = parser.parse_args(argv)
    if platform.system() != "Linux" or platform.machine().lower() not in (
        "x86_64",
        "amd64",
    ):
        parser.error("Build all platforms from an x64 Linux host")
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    priority = os.getpriority(os.PRIO_PROCESS, 0)
    if priority < 10:
        os.nice(10 - priority)
    root = Path(__file__).resolve().parent.parent
    env = os.environ.copy()
    env["CARGO_BUILD_JOBS"] = str(args.jobs)
    env.pop("CARGO_BUILD_TARGET", None)
    # Each helper selects its own native libraries; never inherit another platform's.
    env.pop("SHERPA_ONNX_LIB_DIR", None)

    def run(label, command):
        print(f"Building {label}...", flush=True)
        try:
            subprocess.run(command, cwd=root, env=env, check=True)
        except (subprocess.CalledProcessError, OSError) as error:
            raise SystemExit(f"Build stopped at {label}: {error}") from error

    jobs = ["--jobs", str(args.jobs)]
    if args.gpu:
        run(
            "Linux app (GPU)",
            [sys.executable, str(root / "scripts/build-gpu.py"), *jobs],
        )
    else:
        run(
            "Linux app (CPU)",
            ["cargo", "build", "--locked", "--release", "-p", "poibox", *jobs],
        )
        target = Path(env.get("CARGO_TARGET_DIR", root / "target"))
        if not target.is_absolute():
            target = root / target
        package(root, target / "release", "linux")
    # Build and package one platform before another Cargo build can replace its files.
    run(
        "Linux AppImage",
        [sys.executable, str(root / "packaging/linux/appimage/build.py")],
    )
    run(
        "Linux Flatpak",
        [sys.executable, str(root / "packaging/linux/flatpak/build.py")],
    )
    run(
        "Windows app",
        [
            sys.executable,
            str(root / "scripts/build-windows.py"),
            *jobs,
            *(["--gpu"] if args.gpu else []),
        ],
    )
    run("Windows installer", [sys.executable, str(root / "packaging/windows/build.py")])
    print(f"All builds ready: {root / 'dist/linux'} and {root / 'dist/windows'}")


if __name__ == "__main__":
    main()
