"""Shipping updates preserve existing output on a failed copy and clear stale files."""

import os
from pathlib import Path

import pytest

from poibox_build.distribution import copy_runtime, package


@pytest.mark.skipif(os.name == "nt", reason="Windows locks mapped runtime files")
def test_runtime_refresh_preserves_open_old_libraries(tmp_path: Path) -> None:
    native, profile = tmp_path / "native", tmp_path / "debug"
    native.mkdir()
    profile.mkdir()
    (native / "runtime.so").write_bytes(b"new")
    old = profile / "runtime.so"
    old.write_bytes(b"old")
    (profile / "app").write_bytes(b"keep")
    with old.open("rb") as opened:
        copy_runtime(native, profile)
        assert opened.read() == b"old"
    assert old.read_bytes() == b"new"
    assert (profile / "app").read_bytes() == b"keep"


def test_shipping_replacement(tmp_path: Path) -> None:
    build = tmp_path / "target/release"
    build.mkdir(parents=True)
    libraries = tmp_path / "native"
    libraries.mkdir()
    for name in [
        "runtime.dll",
        "libruntime.so.1",
        "WebGPU-LICENSE",
        "runtime.lib",
        "runtime.pdb",
    ]:
        (libraries / name).write_text(name)
    (build / "libjarvis_vr_capture.so").write_text("layer")
    for platform, name in [("linux", "poibox"), ("windows", "poibox.exe")]:
        source = build / name
        source.write_text(platform)
        source.chmod(0o755)
        executable = package(tmp_path, build, platform, libraries)
        assert executable == tmp_path / "dist" / platform / name
        assert executable.read_text() == platform
        assert executable.stat().st_mode == source.stat().st_mode
        # The VR view layer ships only on Linux.
        assert {entry.name for entry in executable.parent.iterdir()} == {
            name,
            "runtime.dll",
            "libruntime.so.1",
            "WebGPU-LICENSE",
        } | ({"libjarvis_vr_capture.so"} if platform == "linux" else set())
    package(tmp_path, build, "windows")
    assert {entry.name for entry in (tmp_path / "dist/windows").iterdir()} == {
        "poibox.exe"
    }
    assert (tmp_path / "dist/linux/libruntime.so.1").exists()
    (build / "poibox.exe").unlink()
    with pytest.raises(FileNotFoundError):
        package(tmp_path, build, "windows")
    assert (tmp_path / "dist/windows/poibox.exe").read_text() == "windows"
