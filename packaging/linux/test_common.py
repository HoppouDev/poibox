"""Checks for relocatable launchers and dependency resolution."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import common


class LinuxPackagingTests(unittest.TestCase):
    def test_dependency_paths_with_spaces_and_missing_libraries(self):
        output = "liba.so.1 => /a path/liba.so.1 (0x123)\n /lib64/ld-linux-x86-64.so.2 (0x456)\n"
        with patch.object(common.subprocess, "check_output", return_value=output):
            self.assertEqual(
                common.dependencies(Path("app")),
                [Path("/a path/liba.so.1"), Path("/lib64/ld-linux-x86-64.so.2")],
            )
        with (
            patch.object(
                common.subprocess, "check_output", return_value="liba.so.1 => not found"
            ),
            self.assertRaises(SystemExit),
        ):
            common.dependencies(Path("app"))

    def test_launchers_keep_arguments_startup_paths_and_existing_settings(self):
        with tempfile.TemporaryDirectory(prefix="poibox packaging ") as directory:
            root = Path(directory)
            for folder in ["bin", "libexec", "lib", "data", "config"]:
                (root / folder).mkdir(parents=True)
            shutil.copy2(common.ASSETS / "poibox", root / "bin/poibox")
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
            self.assertEqual(
                output.splitlines(), [str(outer), "--steamvr", "two words"]
            )
            env.update(
                FLATPAK_ID=common.APP_ID,
                XDG_DATA_HOME=str(root / "data"),
                XDG_CONFIG_HOME=str(root / "config"),
                HOME=str(root),
            )
            subprocess.check_output(
                [str(root / "bin/poibox"), "--steamvr"], env=env, text=True
            )
            config = root / "config/poibox/config.toml"
            self.assertIn("hand_to_talk = false", config.read_text())
            self.assertIn("steamvr_panel = false", config.read_text())
            config.write_text("hand_to_talk = true\n")
            subprocess.check_output([str(root / "bin/poibox")], env=env)
            self.assertEqual(config.read_text(), "hand_to_talk = true\n")


if __name__ == "__main__":
    unittest.main()
