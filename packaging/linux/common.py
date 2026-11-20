"""Stage the current Linux build and its audio/runtime dependencies."""

import hashlib
import platform
import re
import shutil
import subprocess
import tomllib
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ASSETS = Path(__file__).resolve().parent
APP_ID = "io.github.HoppouDev.poibox"
BASE_LIBS = {
    "libc.so.6",
    "libm.so.6",
    "libdl.so.2",
    "librt.so.1",
    "libpthread.so.0",
    "ld-linux-x86-64.so.2",
}


def version():
    return tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"][
        "version"
    ]


def download(url, digest, path):
    if not path.exists():
        partial = path.with_suffix(".partial")
        with (
            urllib.request.urlopen(url, timeout=30) as source,
            partial.open("wb") as output,
        ):
            shutil.copyfileobj(source, output)
        with partial.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() != digest:
                partial.unlink()
                raise SystemExit(f"Download checksum mismatch: {url}")
        partial.replace(path)
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != digest:
            raise SystemExit(f"Cached download changed; remove {path} and retry")
    path.chmod(0o755)


def dependencies(file):
    output = subprocess.check_output(
        ["ldd", str(file)], text=True, stderr=subprocess.STDOUT
    )
    if "=> not found" in output:
        raise SystemExit(f"Unresolved dependency in {file}:\n{output}")
    paths = []
    for line in output.splitlines():
        match = re.match(r"\s*(?:\S+\s+=>\s+)?(/.+?)\s+\(0x", line)
        if match:
            paths.append(Path(match[1]))
    return paths


def stage(prefix, *, bundle_glibc):
    if platform.system() != "Linux" or platform.machine().lower() != "x86_64":
        raise SystemExit("Linux packages currently require an x86_64 Linux build host")
    source = ROOT / "dist/linux"
    if not (source / "poibox").is_file():
        raise SystemExit("Build dist/linux/poibox first (python3 scripts/build-gpu.py)")
    for directory in [
        "bin",
        "libexec",
        "lib",
        "share/applications",
        "share/metainfo",
        "share/icons/hicolor/scalable/apps",
        "share/licenses/poibox",
    ]:
        (prefix / directory).mkdir(parents=True, exist_ok=True)
    shutil.copy2(source / "poibox", prefix / "libexec/poibox")
    for name in ["poibox", "pactl"]:
        shutil.copy2(ASSETS / name, prefix / "bin" / name)
        (prefix / "bin" / name).chmod(0o755)
    pactl = shutil.which("pactl")
    if not pactl:
        raise SystemExit(
            "Install pactl (pipewire-pulse / pulseaudio-utils) before packaging"
        )
    shutil.copy2(pactl, prefix / "libexec/pactl")
    cache = subprocess.check_output(["ldconfig", "-p"], text=True)
    espeak = re.search(r"libespeak-ng\.so\.1\s+\([^\n]*x86-64[^\n]*\) => (.+)", cache)
    if not espeak:
        raise SystemExit("Install the x86_64 espeak-ng library before packaging")
    seeds = [source / "poibox", Path(pactl), Path(espeak[1])]
    seeds.extend(source.glob("*.so*"))
    module_root = next(
        (
            p
            for p in [
                Path("/usr/lib"),
                Path("/usr/lib/x86_64-linux-gnu"),
                Path("/usr/lib64"),
            ]
            if (p / "pipewire-0.3").is_dir()
        ),
        None,
    )
    if module_root is None:
        raise SystemExit("Install PipeWire client modules before packaging")
    config_root = Path("/usr/share/pipewire")
    config = (config_root / "client.conf").read_text()
    for name in set(re.findall(r"name\s*=\s*(libpipewire-module-[\w-]+)", config)):
        file = module_root / "pipewire-0.3" / f"{name}.so"
        destination = prefix / "lib/pipewire-0.3" / file.name
        destination.parent.mkdir(exist_ok=True)
        shutil.copy2(file, destination)
        seeds.append(file)
    for directory in ["support", "audioconvert"]:
        folder = module_root / "spa-0.2" / directory
        shutil.copytree(folder, prefix / "lib/spa-0.2" / directory)
        seeds.extend(folder.glob("*.so"))
    (prefix / "share/pipewire").mkdir()
    shutil.copy2(config_root / "client.conf", prefix / "share/pipewire/client.conf")
    shutil.copytree("/usr/share/espeak-ng-data", prefix / "share/espeak-ng-data")
    libraries = {p.name: p for p in [Path(espeak[1]), *source.glob("*.so*")]}
    for seed in seeds:
        for file in dependencies(seed):
            if bundle_glibc or file.name not in BASE_LIBS:
                existing = libraries.get(file.name)
                if existing and existing.resolve() != file.resolve():
                    raise SystemExit(
                        f"Conflicting library {file.name}: {existing} / {file}"
                    )
                libraries[file.name] = file
    for name, file in libraries.items():
        shutil.copy2(file, prefix / "lib" / name)
    licenses = prefix / "share/licenses/poibox"
    shutil.copy2(ROOT / "LICENSE.md", licenses / "MIT.txt")
    for file in (ROOT / "crates/poibox/assets/fonts").glob("*.txt"):
        shutil.copy2(file, licenses / file.name)
    for file in source.glob("WebGPU-*"):
        shutil.copy2(file, licenses / file.name)
    for name in ["pipewire", "espeak-ng", "glibc", "libpulse", "alsa-lib", "gcc-libs"]:
        directory = Path("/usr/share/licenses") / name
        if directory.is_dir():
            shutil.copytree(directory, licenses / name)
    for name, fallback in [
        ("GPL-3.0-or-later.txt", "GPL-3"),
        ("LGPL-2.1-or-later.txt", "LGPL-2.1"),
    ]:
        candidates = [
            Path("/usr/share/licenses/spdx") / name,
            Path("/usr/share/common-licenses") / fallback,
        ]
        for file in candidates:
            if file.is_file():
                shutil.copy2(file, licenses / name)
                break
    for suffix, folder in [
        ("desktop", "share/applications"),
        ("svg", "share/icons/hicolor/scalable/apps"),
        ("metainfo.xml", "share/metainfo"),
    ]:
        shutil.copy2(
            ASSETS / f"{APP_ID}.{suffix}", prefix / folder / f"{APP_ID}.{suffix}"
        )
