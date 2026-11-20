#!/usr/bin/env python3
"""Build a Flatpak bundle from dist/linux using flatpak's native export tools."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common import APP_ID, ROOT, stage, version


def main():
    if not shutil.which("flatpak"):
        raise SystemExit("Install flatpak before building the bundle")
    priority = os.getpriority(os.PRIO_PROCESS, 0)
    if priority < 10:
        os.nice(10 - priority)
    work = ROOT / "target/linux-packaging/flatpak"
    work.mkdir(parents=True, exist_ok=True)
    build = work / "build"
    if build.exists():
        shutil.rmtree(build)
    stage(build / "files", bundle_glibc=False)
    shutil.copy2(Path(__file__).parent / "metadata", build / "metadata")
    subprocess.run(["flatpak", "build-finish", str(build)], check=True)
    subprocess.run(
        ["flatpak", "build-export", str(work / "repo"), str(build), "stable"],
        check=True,
    )
    output = ROOT / "dist/linux" / f"poibox-{version()}-x86_64.flatpak"
    subprocess.run(
        [
            "flatpak",
            "build-bundle",
            "--runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo",
            str(work / "repo"),
            str(output),
            APP_ID,
            "stable",
        ],
        check=True,
    )
    print(f"Flatpak ready: {output}")


if __name__ == "__main__":
    main()
