"""A reproducible, licensed LibriSpeech subset and explicitly synthetic degradations."""

import hashlib
import json
import math
import random
import subprocess
import tarfile
import tempfile
import urllib.request
import wave
from array import array
from pathlib import Path
from typing import TypedDict

from loguru import logger

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "tests/dataset"
ARCHIVES = {
    "test-clean": "32fa31d27d2e1cad72775fee3f4849a9",
    "test-other": "fb5a50374b501bb3bac4815ee91d3135",
}


class Clip(TypedDict):
    id: str
    source_id: str
    quality: str
    transcript: str
    path: str
    seconds: float
    sha256: str


def sha256(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def pcm(path: Path) -> list[float]:
    with wave.open(str(path), "rb") as audio:
        if (audio.getnchannels(), audio.getsampwidth(), audio.getframerate()) != (
            1,
            2,
            48000,
        ):
            raise ValueError(f"Expected mono 48 kHz PCM16: {path}")
        values = array("h", audio.readframes(audio.getnframes()))
    return [v / 32768 for v in values]


def write_pcm(path: Path, values: list[float]) -> None:
    encoded = array("h", (round(max(-1.0, min(1.0, v)) * 32767) for v in values))
    with wave.open(str(path), "wb") as audio:
        audio.setparams((1, 2, 48000, 0, "NONE", "not compressed"))
        audio.writeframes(encoded.tobytes())


def degraded(values: list[float], kind: str) -> list[float]:
    if kind == "quiet":
        return [v * 0.08 for v in values]
    if kind == "noise-15db":
        rng = random.Random(20261121)
        rms = math.sqrt(sum(v * v for v in values) / len(values))
        amplitude = rms / 10 ** (15 / 20) * math.sqrt(3)
        return [
            max(-1.0, min(1.0, v + rng.uniform(-amplitude, amplitude))) for v in values
        ]
    raise ValueError(kind)


def download() -> None:
    DATA.mkdir(parents=True, exist_ok=True)
    cache = DATA / ".cache"
    cache.mkdir(exist_ok=True)
    for split, digest in ARCHIVES.items():
        archive = cache / f"{split}.tar.gz"
        if not archive.exists():
            logger.info("Downloading LibriSpeech {}", split)
            partial = archive.with_suffix(".partial")
            with (
                urllib.request.urlopen(
                    f"https://www.openslr.org/resources/12/{archive.name}", timeout=60
                ) as response,
                partial.open("wb") as output,
            ):
                while block := response.read(1024 * 1024):
                    output.write(block)
            partial.replace(archive)
        with archive.open("rb") as source:
            if hashlib.file_digest(source, "md5").hexdigest() != digest:
                raise ValueError(
                    f"Archive checksum mismatch: {archive}; remove and retry"
                )
        destination = DATA / "original"
        if not (destination / "LibriSpeech" / split).exists():
            destination.mkdir(exist_ok=True)
            with tempfile.TemporaryDirectory(dir=destination) as temporary:
                with tarfile.open(archive) as source:
                    source.extractall(temporary, filter="data")
                target = destination / "LibriSpeech" / split
                target.parent.mkdir(exist_ok=True)
                (Path(temporary) / "LibriSpeech" / split).replace(target)


def prepare(per_split: int = 4) -> list[Clip]:
    """Pick the first short clip from distinct speakers, without looking at ASR output."""
    download()
    clips: list[Clip] = []
    output = DATA / "audio"
    output.mkdir(exist_ok=True)
    for split in ARCHIVES:
        selected: set[str] = set()
        transcripts = sorted(
            (DATA / "original/LibriSpeech" / split).rglob("*.trans.txt")
        )
        for transcript_file in transcripts:
            speaker = transcript_file.parent.parent.name
            if speaker in selected:
                continue
            for line in transcript_file.read_text().splitlines():
                identity, text = line.split(" ", 1)
                flac = transcript_file.parent / f"{identity}.flac"
                # FLAC STREAMINFO duration via ffprobe; do not trim words to fit the subset.
                duration = float(
                    subprocess.check_output(
                        [
                            "ffprobe",
                            "-v",
                            "error",
                            "-show_entries",
                            "format=duration",
                            "-of",
                            "default=nw=1:nk=1",
                            str(flac),
                        ],
                        text=True,
                    )
                )
                if not 2.5 <= duration <= 6:
                    continue
                target = output / f"{identity}.wav"
                subprocess.run(
                    [
                        "ffmpeg",
                        "-v",
                        "error",
                        "-y",
                        "-i",
                        str(flac),
                        "-ar",
                        "48000",
                        "-ac",
                        "1",
                        str(target),
                    ],
                    check=True,
                )
                values = pcm(target)
                for quality in (split, "quiet", "noise-15db"):
                    path = target
                    if quality != split:
                        path = output / f"{identity}-{quality}.wav"
                        write_pcm(path, degraded(values, quality))
                    clips.append(
                        Clip(
                            id=f"{identity}-{quality}",
                            source_id=identity,
                            quality=f"{split}/{quality}" if quality != split else split,
                            transcript=text,
                            path=str(path.relative_to(ROOT)),
                            seconds=len(values) / 48000,
                            sha256=sha256(path),
                        )
                    )
                selected.add(speaker)
                break
            if len(selected) == per_split:
                break
        if len(selected) != per_split:
            raise ValueError(f"Not enough short recordings in {split}")
    (DATA / "manifest.json").write_text(json.dumps(clips, indent=2) + "\n")
    return clips
