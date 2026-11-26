"""Build order, failure handling and the public CLI contract."""

import os
import subprocess
import sys
from unittest.mock import patch

import pytest
from typer.testing import CliRunner

from poibox_build import builds
from poibox_build.cli import app
from poibox_build.common import root


@pytest.mark.parametrize("gpu", [False, True])
def test_build_order_and_environment(gpu: bool) -> None:
    with (
        patch.object(builds.platform, "system", return_value="Linux"),
        patch.object(builds.platform, "machine", return_value="x86_64"),
        patch.object(builds, "lower_priority"),
        patch.object(builds.subprocess, "run") as run,
        patch.object(builds, "package") as package,
        patch.dict(
            os.environ,
            {
                "CARGO_TARGET_DIR": "target/custom",
                "SHERPA_ONNX_LIB_DIR": "/old/gpu",
                "CARGO_BUILD_TARGET": "old-target",
            },
        ),
    ):
        builds.build(gpu=gpu, jobs=3)
    commands = [call.args[0] for call in run.call_args_list]
    module = [sys.executable, "-m", "poibox_build"]
    assert commands == [
        [*module, "gpu", "--jobs", "3"]
        if gpu
        else [
            "cargo",
            "build",
            "--locked",
            "--release",
            "-p",
            "poibox",
            "-p",
            "poibox_vr_capture",
            "--jobs",
            "3",
        ],
        [*module, "appimage"],
        [*module, "flatpak"],
        [*module, "windows", "--jobs", "3", *(["--gpu"] if gpu else [])],
        [*module, "installer"],
    ]
    for call in run.call_args_list:
        assert call.kwargs["cwd"] == root
        assert call.kwargs["env"]["CARGO_BUILD_JOBS"] == "3"
        assert "SHERPA_ONNX_LIB_DIR" not in call.kwargs["env"]
        assert "CARGO_BUILD_TARGET" not in call.kwargs["env"]
        assert call.kwargs["check"] is True
    if gpu:
        package.assert_not_called()
    else:
        package.assert_called_once_with(root, root / "target/custom/release", "linux")


def test_failure_stops_later_stages() -> None:
    with (
        patch.object(builds.platform, "system", return_value="Linux"),
        patch.object(builds.platform, "machine", return_value="x86_64"),
        patch.object(builds, "lower_priority"),
        patch.object(
            builds.subprocess,
            "run",
            side_effect=[
                subprocess.CompletedProcess([], 0),
                subprocess.CalledProcessError(1, "appimage"),
            ],
        ) as run,
        patch.object(builds, "package"),
        pytest.raises(SystemExit, match="Linux AppImage"),
    ):
        builds.build()
    assert run.call_count == 2


@pytest.mark.parametrize("command", ["all", "windows", "gpu"])
def test_cli_rejects_nonpositive_jobs(command: str) -> None:
    with patch("poibox_build.cli.lower_priority"):
        result = CliRunner().invoke(app, [command, "--jobs", "0"])
    assert result.exit_code == 2


@pytest.mark.parametrize(
    "command", ["all", "windows", "gpu", "appimage", "flatpak", "installer"]
)
def test_cli_help(command: str) -> None:
    with patch("poibox_build.cli.lower_priority"):
        result = CliRunner().invoke(app, [command, "--help"])
    assert result.exit_code == 0


def test_cli_dispatches_options() -> None:
    with (
        patch("poibox_build.cli.lower_priority"),
        patch.object(builds, "build") as build,
    ):
        result = CliRunner().invoke(app, ["all", "--gpu", "--jobs", "3"])
    assert result.exit_code == 0, result.output
    build.assert_called_once_with(gpu=True, jobs=3)
