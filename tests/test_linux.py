"""Linux library parsing and relocatable package launchers."""

import os
import shutil
import subprocess
from pathlib import Path
from unittest.mock import patch

import pytest

from poibox_build import linux


@pytest.mark.parametrize(
    "layout", ["usr/share", "usr/lib/x86_64-linux-gnu", "usr/lib64"]
)
def test_espeak_data_locations(
    tmp_path: Path, layout: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    shared = tmp_path / "usr/share/espeak-ng-data"
    lib64 = tmp_path / "usr/lib64/espeak-ng-data"
    monkeypatch.setattr(linux, "ESPEAK_DATA_DIRS", (shared, lib64))
    library = tmp_path / "usr/lib/x86_64-linux-gnu/libespeak-ng.so.1"
    data = tmp_path / layout / "espeak-ng-data"
    data.mkdir(parents=True)
    with pytest.raises(SystemExit, match="Install espeak-ng data"):
        linux.espeak_data(library)
    (data / "phontab").write_bytes(b"installed phoneme table")
    assert linux.espeak_data(library) == data


def test_dependencies() -> None:
    output = (
        "liba.so.1 => /a path/liba.so.1 (0x123)\n /lib64/ld-linux-x86-64.so.2 (0x456)\n"
    )
    with patch.object(linux.subprocess, "check_output", return_value=output):
        assert linux.dependencies(Path("app")) == [
            Path("/a path/liba.so.1"),
            Path("/lib64/ld-linux-x86-64.so.2"),
        ]
    with (
        patch.object(
            linux.subprocess, "check_output", return_value="liba.so.1 => not found"
        ),
        pytest.raises(SystemExit),
    ):
        linux.dependencies(Path("app"))


@pytest.mark.skipif(os.name == "nt", reason="Linux shell launcher")
def test_launchers_preserve_arguments_and_settings(tmp_path: Path) -> None:
    root = tmp_path / "package with spaces"
    for folder in ["bin", "libexec", "lib", "data", "config"]:
        (root / folder).mkdir(parents=True)
    shutil.copy2(linux.ASSETS / "poibox", root / "bin/poibox")
    (root / "bin/poibox").chmod(0o755)
    executable = root / "libexec/poibox"
    executable.write_text('#!/bin/sh\nprintf "%s\\n" "$POIBOX_LAUNCHER" "$@"\n')
    executable.chmod(0o755)
    outer = root / "poibox build.AppImage"
    env = os.environ.copy()
    env.pop("FLATPAK_ID", None)
    env.update(APPIMAGE=str(outer))
    output = subprocess.check_output(
        [str(root / "bin/poibox"), "--steamvr", "two words"], env=env, text=True
    )
    assert output.splitlines() == [str(outer), "--steamvr", "two words"]
    env.update(
        FLATPAK_ID=linux.APP_ID,
        XDG_DATA_HOME=str(root / "data"),
        XDG_CONFIG_HOME=str(root / "config"),
        HOME=str(root),
    )
    subprocess.check_output([str(root / "bin/poibox"), "--steamvr"], env=env, text=True)
    config = root / "config/poibox/config.toml"
    assert "hand_to_talk = false" in config.read_text()
    assert "steamvr_panel = false" in config.read_text()
    config.write_text("hand_to_talk = true\n")
    subprocess.check_output([str(root / "bin/poibox")], env=env)
    assert config.read_text() == "hand_to_talk = true\n"
