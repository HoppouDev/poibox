"""Offline checks for installer payloads and pinned tool downloads."""

import hashlib
import tempfile
import unittest
from pathlib import Path

import build

ROOT = Path(__file__).resolve().parents[2]


class InstallerTests(unittest.TestCase):
    def test_payload_excludes_old_installers_and_build_files(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            source = work / "shipping"
            source.mkdir()
            for name in ["poibox.exe", "old-setup.exe", "poibox.pdb", "library.lib"]:
                (source / name).write_text(name)
            destination = work / "payload"
            build.prepare_payload(ROOT, source, destination)
            self.assertEqual(
                {file.name for file in destination.iterdir()},
                {"poibox.exe", "licenses"},
            )
            self.assertEqual(
                (destination / "licenses/poibox-MIT.txt").read_bytes(),
                (ROOT / "LICENSE.md").read_bytes(),
            )

    def test_gpu_runtime_is_required_and_copied_locally(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            source = work / "shipping"
            source.mkdir()
            for name in [
                "poibox.exe",
                "onnxruntime_providers_webgpu.dll",
                "WebGPU-LICENSE",
            ]:
                (source / name).write_text(name)
            crt = work / "crt"
            crt.mkdir()
            with self.assertRaises(SystemExit):
                build.prepare_payload(ROOT, source, work / "incomplete", crt)
            for name in build.RUNTIME_DLLS:
                (crt / name).write_text(name)
            destination = work / "payload"
            build.prepare_payload(ROOT, source, destination, crt)
            for name in [
                *build.RUNTIME_DLLS,
                "onnxruntime_providers_webgpu.dll",
                "WebGPU-LICENSE",
            ]:
                self.assertEqual((destination / name).read_text(), name)

    def test_cached_tools_must_still_match_the_pinned_hash(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "tool.exe"
            path.write_bytes(b"verified tool")
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            build.download("https://unused.invalid", digest, path)
            path.write_bytes(b"changed tool")
            with self.assertRaises(SystemExit):
                build.download("https://unused.invalid", digest, path)


if __name__ == "__main__":
    unittest.main()
