"""One command line for native builds, cross-builds and shipping packages."""

import subprocess
import sys
from enum import StrEnum
from typing import Annotated

import typer
from loguru import logger

from . import appimage, builds, flatpak, gpu, installer, windows
from .common import lower_priority

app = typer.Typer(no_args_is_help=True, add_completion=False)
Jobs = Annotated[int, typer.Option(min=1, help="Maximum compilation jobs.")]
Gpu = Annotated[bool, typer.Option("--gpu", help="Include GPU acceleration.")]


class Target(StrEnum):
    WINDOWS = "x86_64-pc-windows-msvc"


@app.callback()
def setup() -> None:
    """Build poibox apps and packages from this checkout."""
    logger.remove()
    logger.add(sys.stderr, format="<level>{level}</level> | {message}")
    lower_priority()


@app.command("all")
def build_all(gpu: Gpu = False, jobs: Jobs = 2) -> None:
    """Build Linux and Windows apps and every shipping package from x64 Linux."""
    builds.build(gpu=gpu, jobs=jobs)


@app.command("gpu")
def build_gpu(
    jobs: Jobs = 2,
    target: Annotated[
        Target | None, typer.Option(help="Cross-compile from Linux.")
    ] = None,
) -> None:
    """Build the app with WebGPU acceleration, natively or for Windows."""
    gpu.build(jobs=jobs, target=target.value if target else None)


@app.command("windows")
def build_windows(gpu: Gpu = False, jobs: Jobs = 2) -> None:
    """Cross-compile Windows x64 from Linux."""
    windows.build(gpu=gpu, jobs=jobs)


@app.command("appimage")
def build_appimage() -> None:
    """Package dist/linux as an AppImage."""
    appimage.build()


@app.command("flatpak")
def build_flatpak() -> None:
    """Package dist/linux as a Flatpak bundle."""
    flatpak.build()


@app.command("installer")
def build_installer() -> None:
    """Package dist/windows as a per-user Windows installer."""
    installer.build()


def main() -> None:
    try:
        app()
    except (OSError, subprocess.CalledProcessError) as error:
        logger.error("Build failed: {}", error)
        raise SystemExit(1) from error
