"""Build real historical/current engine sources with timing-only instrumentation."""

import shutil
import subprocess
from pathlib import Path

from .dataset import ROOT

OLD = "8eee5da10c195cdeef6b039305d254f0855595d6"
HERE = Path(__file__).parent
BUILD = ROOT / "target/stt-benchmark"


def speech_directory(*, old: bool = False, gpu: bool = False) -> str:
    if old:
        return "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8"
    return "oruk-fourier-2b-sherpa-int8"


def replace(source: str, before: str, after: str) -> str:
    if source.count(before) != 1:
        raise ValueError(f"Engine instrumentation anchor changed: {before!r}")
    return source.replace(before, after)


def scoped(source: str, signature: str, stage: str) -> str:
    start = source.index(signature)
    body = source.index("{", start) + 1
    return (
        source[:body]
        + f'\n\tlet _timing = bench_metrics::span("{stage}");'
        + source[body:]
    )


def instrument_stt(source: str, old: bool) -> str:
    if old:
        source = replace(
            source,
            "let text = decode(recognizer, samples);",
            'let text = bench_metrics::measure(if is_final { "decode_final" } else { "decode_partial" }, || decode(recognizer, samples));',
        )
        source = replace(
            source,
            "let mut emit = |samples: &[f32], is_final: bool| {",
            "let mut emit = |samples: &[f32], is_final: bool| {\n\t\tbench_metrics::decoded_samples(samples.len(), is_final);",
        )
    else:
        label = 'match kind { Kind::Partial => "decode_partial", Kind::Early(_) => "decode_early", Kind::Final(_) => "decode_final" }'
        source = replace(source, "#[cfg(test)]\nfn transcribe(", "fn transcribe(")
        source = replace(
            source,
            "decode(&recognizer, &job.samples)",
            "{ bench_metrics::decoded_samples(job.samples.len(), job.is_final()); let kind = job.kind; bench_metrics::measure("
            + label
            + ", || decode(&recognizer, &job.samples)) }",
        )
        source = replace(
            source,
            "decode(recognizer, samples)",
            f"bench_metrics::measure({label}, || decode(recognizer, samples))",
        )
        source = replace(
            source,
            "let mut emit = |samples: &[f32], kind: Kind| {",
            "let mut emit = |samples: &[f32], kind: Kind| {\n\t\tbench_metrics::decoded_samples(samples.len(), kind != Kind::Partial);",
        )
    for signature, stage in [
        ("fn recognizer(", "load_stt"),
        ("fn vad(", "load_vad"),
        ("fn fix_words(", "text_cleanup"),
    ]:
        source = scoped(source, signature, stage)
    source = replace(
        source,
        "vad.accept_waveform(&chunk);",
        'bench_metrics::measure("vad", || vad.accept_waveform(&chunk));',
    )
    source = replace(
        source, "vad.flush();", 'bench_metrics::measure("vad_flush", || vad.flush());'
    )
    source = replace(
        source,
        "let supported = device.default_input_config()?;",
        "let supported = device.default_input_config()?;\n\tbench_metrics::input_config(supported.sample_rate(), supported.channels());",
    )
    source = replace(
        source,
        "Some(r) => r.resample(&c, false),",
        'Some(r) => bench_metrics::measure("resample_input", || r.resample(&c, false)),',
    )
    source = replace(
        source,
        "while let Some(segment) = vad.front() {",
        "while let Some(segment) = vad.front() {\n\t\t\tbench_metrics::segment(segment.start(), segment.samples().len());",
    )
    if old:
        source = replace(
            source,
            "speech.extend_from_slice(&chunk);",
            'bench_metrics::measure("speech_history", || speech.extend_from_slice(&chunk));',
        )
        source = replace(
            source,
            "let chunks = rx.into_iter().map(|mut c| {",
            "let chunks = rx.into_iter().map(|mut c| {\n\t\t\tbench_metrics::received();",
        )
        source = replace(
            source,
            "let mono = data",
            'let _capture_timing = bench_metrics::span("capture_downmix_gate");\n\t\t\tlet mono: Vec<f32> = data',
        )
        source = replace(
            source,
            "let _ = tx.send(mono);",
            "drop(_capture_timing);\n\t\t\tbench_metrics::captured(&mono);\n\t\t\tbench_metrics::sent();\n\t\t\tlet _ = tx.send(mono);",
        )
    else:
        source = replace(
            source,
            ".map(|(mut c, active)| {",
            ".map(|(mut c, active)| {\n\t\t\tbench_metrics::received();",
        )
        source = scoped(source, "fn capture<T>(", "capture_downmix_gate")
        source = replace(
            source,
            "let _ = tx.try_send(capture(data, channels, &open, &input_peak, gain));",
            "let captured = capture(data, channels, &open, &input_peak, gain);\n\t\t\tbench_metrics::captured(&captured.0);\n\t\t\tbench_metrics::sent();\n\t\t\tlet _ = tx.try_send(captured);",
        )
        for expression in ("audio.push(&chunk)", "audio.prune(speech_start)"):
            source = replace(
                source,
                expression + ";",
                f'bench_metrics::measure("speech_history", || {expression});',
            )
        for expression in ("audio.interim(start)", "audio.finish(start, len)"):
            source = replace(
                source,
                expression,
                f'bench_metrics::measure("speech_history", || {expression})',
            )
    return source


def instrument_tts(source: str) -> str:
    source = scoped(source, "fn load(", "load_tts")
    source = scoped(source, "fn phonemize(", "phonemize")
    source = scoped(source, "fn generate(", "synthesize_total")
    loop = (
        "for text in rx {" if "for text in rx {" in source else "for utterance in rx {"
    )
    send = (
        "let _ = self.tx.send(text.to_owned());"
        if "for text in rx {" in source
        else "let _ = self.tx.send(utterance);"
    )
    source = replace(source, loop, loop + "\n\t\t\t\tbench_metrics::tts_received();")
    source = replace(source, send, "bench_metrics::tts_sent();\n\t\t" + send)
    if "Some(callback)" not in source:
        # Historical engine: the complete waveform is queued at once.
        source = replace(
            source,
            'let audio = self\n\t\t\t.tts\n\t\t\t.generate_with_config("", &config, None::<fn(&[f32], f32) -> bool>);',
            'let audio = bench_metrics::measure("kokoro", || self.tts.generate_with_config("", &config, None::<fn(&[f32], f32) -> bool>));',
        )
        source = replace(
            source,
            "let samples = resampler.resample(audio.samples(), true);",
            'let samples = bench_metrics::measure("resample_output", || resampler.resample(audio.samples(), true));\n\t\t\t\tbench_metrics::audio(&samples);',
        )
        enqueue = (
            "queue.lock().unwrap().extend(samples);"
            if "queue.lock().unwrap().extend(samples);" in source
            else "output.extend(samples);"
        )
        return replace(
            source, enqueue, enqueue + "\n\t\t\t\tbench_metrics::ready(&text);"
        )
    # Streaming engine: synthesis is ready when its first sentence is queued.
    source = replace(
        source,
        'let audio = self.tts.generate_with_config("", &config, Some(callback));',
        'let audio = bench_metrics::measure("kokoro", || self.tts.generate_with_config("", &config, Some(callback)));',
    )
    source = replace(
        source,
        "let samples = resampler.resample(chunk, true);",
        'let samples = bench_metrics::measure("resample_output", || resampler.resample(chunk, true));\n\t\t\t\t\t\tbench_metrics::audio(&samples);',
    )
    source = replace(
        source,
        "output.extend(samples);",
        "output.extend(samples);\n\t\t\t\t\t\tif first {\n\t\t\t\t\t\t\tbench_metrics::first_audio();\n\t\t\t\t\t\t}",
    )
    ending = (
        "first = false;\n\t\t\t\t\ttrue\n\t\t\t\t});"
        if "first = false;\n\t\t\t\t\ttrue" in source
        else "first = false;\n\t\t\t\t});"
    )
    source = replace(source, ending, ending + "\n\t\t\t\tbench_metrics::finished();")
    return source


def generate(old: bool, destination: Path | None = None) -> Path:
    variant = "old" if old else "current"
    destination = destination or BUILD / variant
    destination.mkdir(parents=True, exist_ok=True)
    manifest = (ROOT / "Cargo.toml").read_text()
    dependencies = manifest.split("[workspace.dependencies]", 1)[1].split(
        "# Keep useful", 1
    )[0]
    dependencies = dependencies.replace('path = "crates/', f'path = "{ROOT}/crates/')
    (destination / "Cargo.toml").write_text(
        '[workspace]\nresolver = "3"\nmembers = ["stt", "tts", "metrics", "driver"]\n\n'
        + '[workspace.package]\nversion = "0.1.0"\nedition = "2024"\nrust-version = "1.98"\nlicense-file = "LICENSE.md"\n\n[workspace.dependencies]'
        + dependencies
        + '\n[profile.release]\ndebug = "line-tables-only"\n'
    )
    shutil.copy(ROOT / "LICENSE.md", destination / "LICENSE.md")
    shutil.copy(ROOT / "Cargo.lock", destination / "Cargo.lock")
    for name in ("stt", "tts"):
        crate = destination / name
        (crate / "src").mkdir(parents=True, exist_ok=True)
        relative = f"crates/poibox_{name}"
        files = (
            subprocess.check_output(
                ["git", "ls-tree", "-r", "--name-only", OLD, relative],
                cwd=ROOT,
                text=True,
            ).splitlines()
            if old
            else [
                str(p.relative_to(ROOT))
                for p in (ROOT / relative).rglob("*")
                if p.is_file()
            ]
        )
        for file in files:
            if not (file.endswith(".rs") or file.endswith("Cargo.toml")):
                continue
            target = crate / Path(file).relative_to(relative)
            target.parent.mkdir(parents=True, exist_ok=True)
            contents = (
                subprocess.check_output(
                    ["git", "show", f"{OLD}:{file}"], cwd=ROOT, text=True
                )
                if old
                else (ROOT / file).read_text()
            )
            if file.endswith("Cargo.toml"):
                # Distinct package IDs prevent cross-revision Cargo artifact collisions.
                contents = replace(
                    contents,
                    f'name = "poibox_{name}"',
                    f'name = "benchmark_{variant}_{name}"',
                )
                contents = contents.replace(
                    "[dependencies]",
                    '[dependencies]\nbench_metrics = {path = "../metrics"}',
                )
            elif file.endswith("src/lib.rs"):
                contents = (
                    instrument_stt(contents, old)
                    if name == "stt"
                    else instrument_tts(contents)
                )
            target.write_text(contents)
    for name in ("metrics", "driver"):
        (destination / name / "src").mkdir(parents=True, exist_ok=True)
        shutil.copy(
            HERE / f"{name}.rs",
            destination / name / "src" / ("lib.rs" if name == "metrics" else "main.rs"),
        )
    (destination / "metrics/Cargo.toml").write_text(
        '[package]\nname = "bench_metrics"\nversion = "0.1.0"\nedition = "2024"\n[dependencies]\nserde.workspace = true\nserde_json.workspace = true\n'
    )
    (destination / "driver/Cargo.toml").write_text(
        '[package]\nname = "stt_benchmark"\nversion = "0.1.0"\nedition = "2024"\n[features]\ngpu = ["sherpa-onnx/shared"]\nold = []\n[dependencies]\nanyhow.workspace = true\ncpal.workspace = true\nsherpa-onnx.workspace = true\nserde.workspace = true\nserde_json.workspace = true\nlibc.workspace = true\npoibox_setup.workspace = true\nbench_metrics = {path = "../metrics"}\npoibox_stt = {path = "../stt"}\npoibox_tts = {path = "../tts"}\n'.replace(
            "poibox_stt = {path",
            f'poibox_stt = {{package = "benchmark_{variant}_stt", path',
        ).replace(
            "poibox_tts = {path",
            f'poibox_tts = {{package = "benchmark_{variant}_tts", path',
        )
    )
    return destination
