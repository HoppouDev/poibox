#!/usr/bin/env python3
"""Package dist/windows as a per-user Inno Setup installer (Python 3.12+)."""

import hashlib
import os
import shutil
import subprocess
import tempfile
import tomllib
import urllib.request
from pathlib import Path

INNO_URL = "https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe"
INNO_SHA256 = "8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0"
RUNTIME_URL = (
    "https://download.visualstudio.microsoft.com/download/pr/"
    "78d061c5-9ef3-42ab-98ed-3309d1095dc4/"
    "9C02C9ED120F671B900E6B9471D890E3B2414117A7E53F4AE2E855466FA2B7C9/VC_redist.x64.exe"
)
RUNTIME_SHA256 = "9c02c9ed120f671b900e6b9471d890e3b2414117a7e53f4ae2e855466fa2b7c9"
RUNTIME_DLLS = (
    "msvcp140.dll",
    "msvcp140_atomic_wait.dll",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
)


def download(url, digest, destination):
    if not destination.exists():
        partial = destination.with_suffix(".partial")
        with (
            urllib.request.urlopen(url, timeout=30) as source,
            partial.open("wb") as output,
        ):
            shutil.copyfileobj(source, output)
        with partial.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() != digest:
                partial.unlink()
                raise SystemExit(f"Download checksum mismatch: {url}")
        partial.replace(destination)
    with destination.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != digest:
            raise SystemExit(f"Cached download changed; remove {destination} and retry")


def windows_path(path, env):
    if os.name == "nt":
        return str(path)
    return subprocess.check_output(
        ["winepath", "-w", str(path)], env=env, text=True
    ).strip()


def compiler(work, env):
    if os.name == "nt":
        candidates = [shutil.which("ISCC")]
        for variable in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]:
            base = Path(env.get(variable, "."))
            if variable == "LOCALAPPDATA":
                base /= "Programs"
            candidates.append(base / "Inno Setup 7/ISCC.exe")
        for candidate in candidates:
            if candidate and Path(candidate).is_file():
                return [str(candidate)]
        raise SystemExit("Install Inno Setup 7, or put ISCC.exe on PATH")
    for tool in ["wine", "winepath"]:
        if not shutil.which(tool):
            raise SystemExit(f"Install {tool} to build the Windows installer on Linux")
    installer = work / "innosetup-7.1.1-x64.exe"
    download(INNO_URL, INNO_SHA256, installer)
    executable = work / "inno/ISCC.exe"
    if not executable.is_file():
        subprocess.run(
            [
                "wine",
                str(installer),
                "/CURRENTUSER",
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NOICONS",
                f"/DIR={windows_path(executable.parent, env)}",
            ],
            env=env,
            check=True,
        )
    return ["wine", str(executable)]


def runtime(work):
    if os.name == "nt":
        root = Path(os.environ.get("VCToolsRedistDir", "."))
        for folder in sorted(root.glob("x64/Microsoft.VC*.CRT"), reverse=True):
            if all((folder / name).is_file() for name in RUNTIME_DLLS):
                return folder
        raise SystemExit(
            "Use a Visual Studio developer terminal with VCToolsRedistDir set"
        )
    if not shutil.which("cabextract"):
        raise SystemExit(
            "Install cabextract to bundle the GPU runtime without admin prerequisites"
        )
    archive = work / "vc_redist.x64.exe"
    download(RUNTIME_URL, RUNTIME_SHA256, archive)
    extracted = work / "runtime-unpack"
    extracted.mkdir(exist_ok=True)
    subprocess.run(["cabextract", "-q", "-d", str(extracted), str(archive)], check=True)
    # The pinned 14.52.37029 package stores the x64 minimum CRT in cabinet a4.
    subprocess.run(
        ["cabextract", "-q", "-d", str(extracted), str(extracted / "a4")],
        check=True,
    )
    output = work / "runtime"
    output.mkdir(exist_ok=True)
    for file in extracted.glob("*.dll_amd64"):
        shutil.copy2(file, output / file.name.removesuffix("_amd64"))
    if not all((output / name).is_file() for name in RUNTIME_DLLS):
        raise SystemExit("The pinned runtime is missing required x64 DLLs")
    return output


def prepare_payload(root, source, destination, crt=None):
    if not (source / "poibox.exe").is_file():
        raise SystemExit("Build dist/windows/poibox.exe before creating the installer")
    destination.mkdir()
    shutil.copy2(source / "poibox.exe", destination / "poibox.exe")
    for pattern in ["*.dll", "WebGPU-*"]:
        for file in source.glob(pattern):
            if file.is_file():
                shutil.copy2(file, destination / file.name)
    licenses = destination / "licenses"
    licenses.mkdir()
    shutil.copy2(root / "LICENSE.md", licenses / "poibox-MIT.txt")
    for name in ["OFL.txt", "NotoSans-OFL.txt"]:
        shutil.copy2(root / "crates/poibox/assets/fonts" / name, licenses / name)
    if crt is not None:
        for name in RUNTIME_DLLS:
            if not (crt / name).is_file():
                raise SystemExit(f"Required x64 runtime DLL missing: {crt / name}")
        for file in crt.glob("*.dll"):
            shutil.copy2(file, destination / file.name)
        (licenses / "Microsoft-VC-Runtime-source.txt").write_text(
            "Microsoft Visual C++ Runtime (app-local deployment)\n"
            "https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files\n",
            encoding="utf-8",
        )


def main():
    root = Path(__file__).resolve().parents[2]
    work = root / "target/windows-installer"
    work.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    if os.name != "nt":
        priority = os.getpriority(os.PRIO_PROCESS, 0)
        if priority < 10:
            os.nice(10 - priority)
        env.update(
            WINEPREFIX=str(work / "wineprefix"),
            WINEDEBUG="-all",
            WINEDLLOVERRIDES="winemenubuilder.exe=d",
        )
    source = root / "dist/windows"
    if not (source / "poibox.exe").is_file():
        raise SystemExit("Build dist/windows/poibox.exe before creating the installer")
    command = compiler(work, env)
    crt = (
        runtime(work)
        if (source / "onnxruntime_providers_webgpu.dll").is_file()
        else None
    )
    version = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["package"][
        "version"
    ]
    with tempfile.TemporaryDirectory(prefix="poibox setup ", dir=work) as directory:
        payload = Path(directory) / "payload"
        prepare_payload(root, source, payload, crt)
        subprocess.run(
            command
            + [
                f"/DAppVersion={version}",
                f"/DPayloadDir={windows_path(payload, env)}",
                f"/DOutputDir={windows_path(source, env)}",
                windows_path(root / "packaging/windows/poibox.iss", env),
            ],
            env=env,
            check=True,
        )
    print(f"Installer ready: {source / f'poibox-{version}-windows-x64-setup.exe'}")


if __name__ == "__main__":
    main()
