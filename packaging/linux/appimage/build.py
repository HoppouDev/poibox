#!/usr/bin/env python3
"""Build an x86_64 AppImage from dist/linux without needing FUSE to package it."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from common import APP_ID, ASSETS, ROOT, download, stage, version


def main():
    priority = os.getpriority(os.PRIO_PROCESS, 0)
    if priority < 10:
        os.nice(10 - priority)
    work = ROOT / "target/linux-packaging/appimage"
    work.mkdir(parents=True, exist_ok=True)
    tool = work / "appimagetool-x86_64.AppImage"
    runtime = work / "runtime-x86_64"
    download(
        "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage",
        "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
        tool,
    )
    download(
        "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64",
        "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
        runtime,
    )
    appdir = work / "poibox.AppDir"
    if appdir.exists():
        shutil.rmtree(appdir)
    stage(appdir / "usr", bundle_glibc=True)
    shutil.copy2(Path(__file__).parent / "AppRun", appdir / "AppRun")
    (appdir / "AppRun").chmod(0o755)
    for suffix in ["desktop", "svg"]:
        shutil.copy2(ASSETS / f"{APP_ID}.{suffix}", appdir / f"{APP_ID}.{suffix}")
    (appdir / ".DirIcon").symlink_to(f"{APP_ID}.svg")
    output = ROOT / "dist/linux" / f"poibox-{version()}-x86_64.AppImage"
    env = os.environ.copy()
    env["ARCH"] = "x86_64"
    subprocess.run(
        [
            str(tool),
            "--appimage-extract-and-run",
            "--runtime-file",
            str(runtime),
            "--mksquashfs-opt",
            "-processors",
            "--mksquashfs-opt",
            "2",
            str(appdir),
            str(output),
        ],
        env=env,
        check=True,
    )
    print(f"AppImage ready: {output}")


if __name__ == "__main__":
    main()
