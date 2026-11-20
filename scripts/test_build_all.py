"""The all-platform runner orders fresh builds before packaging and stops on error."""

import importlib.util
import os
import subprocess
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "build_all", Path(__file__).with_name("build-all.py")
)
build_all = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build_all)
ROOT = Path(__file__).resolve().parents[1]


class BuildAllTests(unittest.TestCase):
    def test_cpu_and_gpu_steps_share_jobs_and_stage_before_packaging(self):
        for gpu in [False, True]:
            with self.subTest(gpu=gpu):
                events = []

                def run(command, events=events, **kwargs):
                    events.append(command)
                    self.assertEqual(kwargs["cwd"], ROOT)
                    self.assertEqual(kwargs["env"]["CARGO_BUILD_JOBS"], "3")
                    self.assertNotIn("SHERPA_ONNX_LIB_DIR", kwargs["env"])
                    self.assertNotIn("CARGO_BUILD_TARGET", kwargs["env"])
                    self.assertTrue(kwargs["check"])

                with (
                    patch.object(build_all.platform, "system", return_value="Linux"),
                    patch.object(build_all.platform, "machine", return_value="x86_64"),
                    patch.object(build_all.os, "getpriority", return_value=10),
                    patch.object(build_all.subprocess, "run", side_effect=run),
                    patch.object(
                        build_all,
                        "package",
                        side_effect=lambda *args, events=events: events.append(args),
                    ) as package,
                    patch.dict(
                        os.environ,
                        {
                            "CARGO_TARGET_DIR": "target/custom",
                            "SHERPA_ONNX_LIB_DIR": "/old/gpu",
                            "CARGO_BUILD_TARGET": "old-target",
                        },
                    ),
                ):
                    build_all.main(["--jobs", "3", *(["--gpu"] if gpu else [])])
                if gpu:
                    self.assertEqual(
                        events[0],
                        [
                            sys.executable,
                            str(ROOT / "scripts/build-gpu.py"),
                            "--jobs",
                            "3",
                        ],
                    )
                    package.assert_not_called()
                else:
                    self.assertEqual(
                        events.pop(0),
                        [
                            "cargo",
                            "build",
                            "--locked",
                            "--release",
                            "-p",
                            "poibox",
                            "--jobs",
                            "3",
                        ],
                    )
                    self.assertEqual(
                        events[0], (ROOT, ROOT / "target/custom/release", "linux")
                    )
                self.assertEqual(
                    events[1:],
                    [
                        [
                            sys.executable,
                            str(ROOT / "packaging/linux/appimage/build.py"),
                        ],
                        [
                            sys.executable,
                            str(ROOT / "packaging/linux/flatpak/build.py"),
                        ],
                        [
                            sys.executable,
                            str(ROOT / "scripts/build-windows.py"),
                            "--jobs",
                            "3",
                            *(["--gpu"] if gpu else []),
                        ],
                        [sys.executable, str(ROOT / "packaging/windows/build.py")],
                    ],
                )

    def test_failure_does_not_run_later_platforms_or_packages(self):
        def run(command, **kwargs):
            if command[-1].endswith("appimage/build.py"):
                raise subprocess.CalledProcessError(1, command)

        with (
            patch.object(build_all.platform, "system", return_value="Linux"),
            patch.object(build_all.platform, "machine", return_value="x86_64"),
            patch.object(build_all.os, "getpriority", return_value=10),
            patch.object(build_all.subprocess, "run", side_effect=run) as execute,
            patch.object(build_all, "package"),
            self.assertRaisesRegex(SystemExit, "Linux AppImage"),
        ):
            build_all.main([])
        self.assertEqual(execute.call_count, 2)


if __name__ == "__main__":
    unittest.main()
