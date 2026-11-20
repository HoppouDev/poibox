"""Shipping folders contain runtime files only and never stale GPU files."""

import tempfile
import unittest
from pathlib import Path

from distribution import package


class DistributionTests(unittest.TestCase):
    def test_packages_both_platforms_and_clears_gpu_files_for_cpu(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            build = root / "target/release"
            build.mkdir(parents=True)
            libraries = root / "native"
            libraries.mkdir()
            for name in [
                "runtime.dll",
                "libruntime.so.1",
                "WebGPU-LICENSE",
                "runtime.lib",
                "runtime.pdb",
            ]:
                (libraries / name).write_text(name)
            for platform, name in [("linux", "poibox"), ("windows", "poibox.exe")]:
                source = build / name
                source.write_text(platform)
                source.chmod(0o755)
                executable = package(root, build, platform, libraries)
                self.assertEqual(executable, root / "dist" / platform / name)
                self.assertEqual(executable.read_text(), platform)
                self.assertEqual(executable.stat().st_mode, source.stat().st_mode)
                self.assertEqual(
                    {entry.name for entry in executable.parent.iterdir()},
                    {name, "runtime.dll", "libruntime.so.1", "WebGPU-LICENSE"},
                )
            package(root, build, "windows")
            self.assertEqual(
                {entry.name for entry in (root / "dist/windows").iterdir()},
                {"poibox.exe"},
            )
            self.assertTrue((root / "dist/linux/libruntime.so.1").exists())
            (build / "poibox.exe").unlink()
            with self.assertRaises(FileNotFoundError):
                package(root, build, "windows")
            self.assertEqual((root / "dist/windows/poibox.exe").read_text(), "windows")


if __name__ == "__main__":
    unittest.main()
