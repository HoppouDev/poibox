"""Collect shipping files separately from Cargo and native build caches."""

import shutil
import tempfile
from pathlib import Path


def copy_runtime(libraries: Path, destination: Path) -> None:
    """Refresh shared libraries without truncating files mapped by running processes."""
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(
        prefix=".poibox-runtime-", dir=destination
    ) as temp:
        staging = Path(temp)
        for library in libraries.iterdir():
            if library.is_file() and (
                ".so" in library.name
                or library.suffix == ".dll"
                or library.name.startswith("WebGPU-")
            ):
                shutil.copy2(library, staging / library.name)
        for library in staging.iterdir():
            library.replace(destination / library.name)


def package(
    root: Path, build: Path, platform: str, libraries: Path | None = None
) -> Path:
    executable = "poibox.exe" if platform == "windows" else "poibox"
    dist = root / "dist"
    dist.mkdir(parents=True, exist_ok=True)
    output = dist / platform
    with tempfile.TemporaryDirectory(dir=dist) as temporary:
        staging = Path(temporary) / platform
        staging.mkdir()
        shutil.copy2(build / executable, staging / executable)
        layer = build / "libjarvis_vr_capture.so"
        if platform == "linux" and layer.is_file():
            shutil.copy2(layer, staging / layer.name)
        if libraries is not None:
            copy_runtime(libraries, staging)
        # Replace only after copying succeeds; CPU builds must clear old GPU files.
        if output.exists():
            shutil.rmtree(output)
        staging.rename(output)
    return output / executable
