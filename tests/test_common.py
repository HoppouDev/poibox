"""Pinned downloads reject corrupt new and cached payloads."""

import hashlib
from pathlib import Path

import pytest

from poibox_build.common import download


def test_download_and_cache_integrity(tmp_path: Path) -> None:
    source = tmp_path / "original"
    source.write_bytes(b"verified tool")
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    destination = tmp_path / "tool"
    download(source.as_uri(), digest, destination)
    assert destination.read_bytes() == source.read_bytes()
    # Cached copies do not need network access, but must still pass the hash.
    download("https://unused.invalid", digest, destination)
    destination.write_bytes(b"changed tool")
    with pytest.raises(SystemExit, match="Cached download changed"):
        download("https://unused.invalid", digest, destination)
    destination.unlink()
    with pytest.raises(SystemExit, match="checksum mismatch"):
        download(source.as_uri(), "0" * 64, destination)
    assert not destination.exists()
    assert not destination.with_suffix(".partial").exists()
