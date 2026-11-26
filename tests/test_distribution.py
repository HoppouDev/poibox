"""Shipping updates preserve existing output on a failed copy and clear stale files."""

from pathlib import Path

import pytest

from poibox_build.distribution import package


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
