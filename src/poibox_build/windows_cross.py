"""Shared cargo-xwin/CMake setup for Windows MSVC builds on Linux."""

import hashlib
import os
import shlex
import shutil
import subprocess
from pathlib import Path


def xwin_environment(root: Path) -> dict[str, str]:
    output = subprocess.check_output(
        ["cargo", "xwin", "env", "--target", "x86_64-pc-windows-msvc"],
        cwd=root,
        text=True,
    )
    env: dict[str, str] = {}
    for line in output.splitlines():
        if not line.strip():
            continue
        fields = shlex.split(line.removesuffix(";"))
        if len(fields) != 2 or fields[0] != "export" or "=" not in fields[1]:
            raise SystemExit(
                "Unrecognized cargo-xwin environment output; update cargo-xwin"
            )
        name, value = fields[1].split("=", 1)
        env[name] = value
    return env


def configure_windows(root: Path, env: dict[str, str]) -> str:
    values = xwin_environment(root)
    original = values.get("CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc")
    if not original:
        raise SystemExit(
            "cargo-xwin CMake support requires Ninja; install ninja and update cargo-xwin"
        )
    toolchain = root / "scripts" / "windows-toolchain.cmake"
    target = Path(env.get("CARGO_TARGET_DIR", root / "target"))
    if not target.is_absolute():
        target = root / target
    stamp = target / "windows-cross" / "openvr-toolchain.sha256"
    digest = hashlib.sha256(
        os.fsencode(toolchain)
        + toolchain.read_bytes()
        + os.fsencode(original)
        + Path(original).read_bytes()
    ).hexdigest()
    # cmake-rs does not track its toolchain file/environment changes in Cargo.
    if not stamp.exists() or stamp.read_text() != digest:
        subprocess.run(
            [
                "cargo",
                "clean",
                "-p",
                "openvr_sys",
                "--release",
                "--target",
                "x86_64-pc-windows-msvc",
            ],
            cwd=root,
            env=env,
            check=True,
        )
        stamp.parent.mkdir(parents=True, exist_ok=True)
        stamp.write_text(digest)
    # OpenVR's PathCch.lib pragma needs an exact-case alias on Linux.
    sdk_dirs = [Path(value) for value in values.get("LIB", "").split(";") if value]
    source = next(
        (
            entry
            for directory in sdk_dirs
            if directory.is_dir()
            for entry in directory.iterdir()
            if entry.name.lower() == "pathcch.lib"
        ),
        None,
    )
    if source is None:
        raise SystemExit(
            "The Windows SDK cache has no PathCch import library; refresh cargo-xwin's cache"
        )
    aliases = target / "windows-cross" / "lib"
    aliases.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, aliases / "PathCch.lib")
    env["LIB"] = str(aliases) + (";" + env["LIB"] if env.get("LIB") else "")
    env["POIBOX_XWIN_TOOLCHAIN"] = original
    # cmake-rs checks the hyphenated target before cargo-xwin's underscored default.
    env["CMAKE_TOOLCHAIN_FILE_x86_64-pc-windows-msvc"] = str(toolchain)
    return original
