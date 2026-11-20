"""Offline Windows toolchain and installer payload checks."""

from pathlib import Path
from unittest.mock import patch

import pytest

from poibox_build import installer, windows_cross
from poibox_build.common import root


def test_environment_is_data_not_shell() -> None:
    output = (
        'export CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc="/cache with spaces/toolchain.cmake";\n'
        'export PATH="/toolchain/bin:$PATH";\n'
        'export CFLAGS="/DVALUE=hello /imsvc \\"/sdk path\\"";\n'
    )
    with patch.object(windows_cross.subprocess, "check_output", return_value=output):
        env = windows_cross.xwin_environment(Path("."))
    assert (
        env["CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc"]
        == "/cache with spaces/toolchain.cmake"
    )
    assert env["PATH"] == "/toolchain/bin:$PATH"
    assert env["CFLAGS"] == '/DVALUE=hello /imsvc "/sdk path"'
    with (
        patch.object(
            windows_cross.subprocess, "check_output", return_value="echo unexpected\n"
        ),
        pytest.raises(SystemExit),
    ):
        windows_cross.xwin_environment(Path("."))


def test_toolchain_cache_invalidation(tmp_path: Path) -> None:
    (tmp_path / "scripts").mkdir()
    wrapper = tmp_path / "scripts/windows-toolchain.cmake"
    wrapper.write_text("wrapper")
    original = tmp_path / "xwin.cmake"
    original.write_text("sdk toolchain")
    values = {
        "CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc": str(original),
        "LIB": str(tmp_path),
    }
    (tmp_path / "Pathcch.lib").write_text("SDK import library")
    with (
        patch.object(windows_cross, "xwin_environment", return_value=values),
        patch.object(windows_cross.subprocess, "run") as run,
    ):
        env: dict[str, str] = {}
        windows_cross.configure_windows(tmp_path, env)
        windows_cross.configure_windows(tmp_path, env)
        assert run.call_count == 1
        assert (tmp_path / "target/windows-cross/lib/PathCch.lib").is_file()
        assert env["CMAKE_TOOLCHAIN_FILE_x86_64-pc-windows-msvc"] == str(wrapper)
        wrapper.write_text("corrected wrapper")
        windows_cross.configure_windows(tmp_path, env)
        assert run.call_count == 2


def test_payload_excludes_previous_installers(tmp_path: Path) -> None:
    source = tmp_path / "shipping"
    source.mkdir()
    for name in ["poibox.exe", "old-setup.exe", "poibox.pdb", "library.lib"]:
        (source / name).write_text(name)
    destination = tmp_path / "payload"
    installer.prepare_payload(root, source, destination)
    assert {file.name for file in destination.iterdir()} == {"poibox.exe", "licenses"}
    assert (destination / "licenses/poibox-MIT.txt").read_bytes() == (
        root / "LICENSE.md"
    ).read_bytes()


def test_gpu_runtime_required_and_copied(tmp_path: Path) -> None:
    source = tmp_path / "shipping"
    source.mkdir()
    for name in ["poibox.exe", "onnxruntime_providers_webgpu.dll", "WebGPU-LICENSE"]:
        (source / name).write_text(name)
    crt = tmp_path / "crt"
    crt.mkdir()
    with pytest.raises(SystemExit):
        installer.prepare_payload(root, source, tmp_path / "incomplete", crt)
    for name in installer.RUNTIME_DLLS:
        (crt / name).write_text(name)
    destination = tmp_path / "payload"
    installer.prepare_payload(root, source, destination, crt)
    for name in [
        *installer.RUNTIME_DLLS,
        "onnxruntime_providers_webgpu.dll",
        "WebGPU-LICENSE",
    ]:
        assert (destination / name).read_text() == name
