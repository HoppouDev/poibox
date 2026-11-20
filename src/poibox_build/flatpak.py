"""Build a Flatpak bundle from dist/linux using flatpak's native export tools."""

import shutil
import subprocess

from loguru import logger

from .common import lower_priority, root, version
from .linux import APP_ID, ASSETS, stage


def build() -> None:
    if not shutil.which("flatpak"):
        raise SystemExit("Install flatpak before building the bundle")
    lower_priority()
    work = root / "target/linux-packaging/flatpak"
    work.mkdir(parents=True, exist_ok=True)
    build = work / "build"
    if build.exists():
        shutil.rmtree(build)
    stage(build / "files", bundle_glibc=False)
    shutil.copy2(ASSETS / "flatpak/metadata", build / "metadata")
    subprocess.run(["flatpak", "build-finish", str(build)], check=True)
    subprocess.run(
        ["flatpak", "build-export", str(work / "repo"), str(build), "stable"],
        check=True,
    )
    output = root / "dist/linux" / f"poibox-{version()}-x86_64.flatpak"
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
    logger.info(f"Flatpak ready: {output}")
