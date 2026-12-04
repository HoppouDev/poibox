# Whole-system speech benchmark

Run from the repository root:

- `uv run python -m tests.stt_benchmark dataset --per-split 4`
- `uv run python -m tests.stt_benchmark run --repeats 2`
- `uv run pytest tests/stt_benchmark`

Requires Linux PipeWire/pipewire-pulse, pactl, ffmpeg/ffprobe, the downloaded app
CPU/GPU speech and voice models, and the built WebGPU runtime. Cargo compilation
runs at nice 10 with two jobs; the benchmarks themselves must run from a normal
priority shell, not under nice. Highest built-in current priority means nice 0
and GPU Normal (16 pending dispatches), not elevated/realtime scheduling.

The historical baseline is 8eee5da (November 19, Linux/PipeWire, after Downloads).
It has no GPU support. Compare its genuine CPU STT/TTS with current CPU and GPU;
do not present a newly ported historical GPU implementation as an old release.
The historical engine keeps Parakeet v2 INT8; current runs default to Fourier
CPU INT8 or GPU Q8. Model paths are selected in `instrument.speech_directory`.
Replay `--model PATH` also accepts Parakeet Ultra CPU/GPU directories; model
hashes follow the directory's transducer or Qwen3-ASR layout.

`instrument.py` exports historical/current source into target/stt-benchmark and
inserts exact-anchor timing probes. Never alter algorithms or production code to
make scores improve. It fails if anchors drift. The same source copies compile
against the workspace's pinned sherpa/CPAL dependencies. Each backend runs in a
separate process because WebGPU retains a process-wide Dawn context.

The driver calls actual STT start and TTS start/say with app-equivalent final-text
handoff. It creates private PipeWire sinks and remapped sources, replays dataset
WAVs in real time, captures through CPAL, and cleans up only its own modules.
No audio goes to system playback or VRChat and system defaults are checked.
Synthesis is explicitly enabled; the hand gate is held open so no headset is
required. Current runs disable partial decoding, matching the app's default
Wait for sentence setting; historical runs retain their original behavior.
VAD and model selection use engine defaults;
manual input gain is neutral (0 dB). Its cost is included in capture/downmix.
The GUI and OSC path are excluded; chatbox truncation is not ASR accuracy.
GPU Fourier startup prepares the full-cache decoder just like the app. Model
hashes include shared external weights and the prepared graph; replay also
records the prepared graph when present.

Round trip starts on the first dataset frame's CPAL-predicted playback
timestamp, including any silence in the original file. It ends when synthesized
PCM is first resampled and queued: the first sentence for the current streaming
engine (`first_audio`; `finished` ends the trial after the last sentence), the
whole waveform for the historical engine (`ready`). It measures readiness, not
the time to listen to the whole generated utterance. Startup/model loading is
measured separately. Nested stage timings overlap and must not be summed. Saves
all final/partial events, per-call counts/totals, paired accuracy differences
and synthesized WAVs. Missing speech is a failure/empty output, never a
zero-latency success. Model hashes and revision/settings are saved. These are
short read-speech diagnostics, not proof of conversational microphone accuracy;
expand the subset for release decisions.

For a focused diagnostic, use `run --quality test-other/quiet --repeats 2`.
Captured input WAVs and VAD segment/decode lengths distinguish transport loss,
no detected speech and an empty recognition result. Cleanup guards close output
streams before removing their private sinks; the parent also removes only that
child's owned modules on failure/interruption. Result folders preserve the
selected manifest and exact instrumented sources alongside the measurements.

## Offline WER checks

`uv run python -m tests.stt_benchmark.replay RESULT_DIR` replays the dataset
through the actual capture/downmix, streaming resampler, Silero VAD and Fourier
without audio devices or synthesis. `--gpu` selects Q8 recognition; VAD always
runs on CPU. GPU Fourier replays first run the binary's `--prepare DIR` mode
to derive the cache/feature graphs like the app, then hash the model files;
without them decoding falls back to plain Q8 and runs about 2.8× slower.
`--adapter N` picks the WebGPU adapter (default 0, the same index as Compute's
selection); it is saved in `provider.txt`.
Replay keeps partial decoding enabled to exercise that path;
`--model PATH` selects a reference model, and `--manifest PATH` selects a saved
subset. `--repeats N` defaults to two. One second of pre-roll and three seconds
of silence follow each recording; VAD resets per clip, with no forced EOF flush.

Current engines time pause-time early decodes as `decode_early`; a final that
reuses one records no `decode_final` call, so compare finals and WER, not only
`decode_final` means.

Each result folder preserves exact generated sources, executable, model/fixture
hashes, provider settings, jobs, transcripts and every stage's call count and
average. Accelerated processing times are not microphone-to-speech latency;
validate final changes with the full private PipeWire benchmark too. Run CPU/GPU
sequentially at normal CPU priority and GPU Normal (16 dispatches).
Offline replay decodes synchronously for deterministic scores; live capture
uses the engine's bounded, final-first recognition worker independently of VAD.

The GPU native patch pins ONNX Runtime 1.31.0 for concurrent STT/VAD/TTS sessions.
After runtime changes, run the full private PipeWire driver through final voice
synthesis and model teardown; STT-only offline replay does not cover those races.
