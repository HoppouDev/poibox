"""Offline checks for the cross-compilation environment handoff."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import windows_cross


class XwinEnvironmentTests(unittest.TestCase):
    def test_preserves_quoted_paths_without_evaluating_shell(self):
        output = (
            'export CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc="/cache with spaces/toolchain.cmake";\n'
            'export PATH="/toolchain/bin:$PATH";\n'
            'export CFLAGS="/DVALUE=hello /imsvc \\"/sdk path\\"";\n'
        )
        with patch.object(
            windows_cross.subprocess, "check_output", return_value=output
        ):
            env = windows_cross.xwin_environment(Path("."))
        self.assertEqual(
            env["CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc"],
            "/cache with spaces/toolchain.cmake",
        )
        self.assertEqual(env["PATH"], "/toolchain/bin:$PATH")
        self.assertEqual(env["CFLAGS"], '/DVALUE=hello /imsvc "/sdk path"')

    def test_rejects_unexpected_output(self):
        with patch.object(
            windows_cross.subprocess, "check_output", return_value="echo unexpected\n"
        ):
            with self.assertRaises(SystemExit):
                windows_cross.xwin_environment(Path("."))

    def test_only_invalidates_openvr_when_toolchain_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "scripts").mkdir()
            wrapper = root / "scripts/windows-toolchain.cmake"
            wrapper.write_text("wrapper")
            original = root / "xwin.cmake"
            original.write_text("sdk toolchain")
            values = {
                "CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc": str(original),
                "LIB": str(root),
            }
            (root / "Pathcch.lib").write_text("SDK import library")
            with (
                patch.object(windows_cross, "xwin_environment", return_value=values),
                patch.object(windows_cross.subprocess, "run") as run,
            ):
                env = {}
                windows_cross.configure_windows(root, env)
                windows_cross.configure_windows(root, env)
                self.assertEqual(run.call_count, 1)
                self.assertTrue(
                    (root / "target/windows-cross/lib/PathCch.lib").is_file()
                )
                self.assertEqual(
                    env["CMAKE_TOOLCHAIN_FILE_x86_64-pc-windows-msvc"], str(wrapper)
                )
                wrapper.write_text("corrected wrapper")
                windows_cross.configure_windows(root, env)
                self.assertEqual(run.call_count, 2)


if __name__ == "__main__":
    unittest.main()
