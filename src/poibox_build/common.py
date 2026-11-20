"""Shared repository paths, verified downloads and low-impact build setup."""

import ctypes
import hashlib
import os
import shutil
import tomllib
import urllib.request
from pathlib import Path

from loguru import logger

root = Path(__file__).resolve().parents[2]


def version() -> str:
    value: object = tomllib.loads((root / "Cargo.toml").read_text())["workspace"][
        "package"
    ]["version"]
    if not isinstance(value, str):
        raise SystemExit("Cargo workspace version must be a string")
    return value


def lower_priority() -> None:
    if os.name == "nt":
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


def download(url: str, digest: str, destination: Path) -> None:
    """Verify cached files too; never expose an incomplete download as usable."""
    if not destination.exists():
        logger.info("Downloading {}", url)
        partial = destination.with_suffix(".partial")
        with (
            urllib.request.urlopen(url, timeout=30) as source,
            partial.open("wb") as output,
        ):
            shutil.copyfileobj(source, output)
        with partial.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() != digest:
                partial.unlink()
                raise SystemExit(f"Download checksum mismatch: {url}")
        partial.replace(destination)
    with destination.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != digest:
            raise SystemExit(f"Cached download changed; remove {destination} and retry")
