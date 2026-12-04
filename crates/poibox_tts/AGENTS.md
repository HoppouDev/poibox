# poibox_tts

Speaks text with Kokoro (sherpa-onnx) on a chosen output device.

- `Playback::speaker()` returns a cloneable `Speaker` (the queue sender) for
  Live's Read aloud box; it does nothing after the `Playback` is dropped.
- `say_then(text, on_sentence)` reports each sentence's original text with the
  delay until it starts playing (audio already queued on the primary output)
  and its playback length.
  `phonemize` returns sentence text beside phonemes; Kokoro's callbacks arrive
  one per sentence, in order. With no audio, the whole text is reported at once.
  Keep `first = false;` immediately before the chunk callback's successful
  return: benchmark anchors use it.
- Synthesis waits while more than `MAX_AHEAD` (30 s) is queued and the output
  streams are alive, bounding memory for long Read aloud text. Chunk handlers
  run inside a `catch_unwind`: sherpa's C++ callback cannot unwind, so a panic
  stops only that utterance. Poi sounds decode at most `MAX_SOUND_SECONDS` (30).
- Phoneme batches are capped at 128 codepoints, preferring word boundaries and
  keeping punctuation endpoints. Nothing plays until the first batch is
  synthesized, so an utterance's first batch ends after `FIRST_PHONEMES` (40),
  or half that at a `,;:` clause break, when at least 20 remain in its sentence.
  Kokoro (about 8 ms per phoneme on CPU) generates the rest while it plays;
  shorter sentences and later batches are unchanged. Oversized single words
  retain every phoneme; only their first batch carries caption text. Empty
  continuation captions are not sent. Each batch uses a separate native
  generation call and drops its waveform immediately, so a long reply does not
  retain all generated PCM.
  `generate` returns the total sample count; tests collect waveforms explicitly.
  Its chunk callback returns false to stop; closed playback outputs cancel before
  another chunk is queued. A callback panic also stops the remaining batches.
  `long_responses_stream_without_retaining_gpu_memory` (ignored, Linux) exercises
  varied lengths and a long unpunctuated reply without opening audio devices,
  checking settled VRAM through DRM fdinfo when using WebGPU.
- `play_sound(path, text, on_sentence)` queues an audio file on the same worker
  as speech, so it plays in order on every output. `decode()` uses symphonia
  (WAV/PCM, MP3, Ogg Vorbis, FLAC only), mixes to mono and resamples per output.
  Sounds use the same cancellable backlog wait as synthesis before enqueueing;
  the backlog can exceed `MAX_AHEAD` by at most one bounded file.
  A failed file is logged and skipped; its text is still reported with no
  delay, so caption and typing state follow as with silent speech.
- `Playback::start(model_dir, espeak_dir, device, monitor, provider, voice, on_stage)`
  loads Kokoro (dynamic INT8 on CPU, weight-only INT8 `model.q8.onnx` on GPU)
  and opens the output streams;
  `say()` queues text for a worker thread.
  Dropping the `Playback` ends both.
- One cached Kokoro model survives Start/Stop; streams, resamplers, callbacks
  and audio queues are recreated. Changed model files/provider settings evict
  the old model before loading another; the selected preset is reapplied on
  reuse. Playback drop cancels synthesis/queued work and wakes the worker even
  if Speaker clones survive, returning the exclusive model lease for restart.
- Terminal output errors mark that device failed and release its queued PCM;
  enqueueing checks the flag under the queue lock. Failed monitors are skipped,
  primary failure cancels generation, and healthy monitors share backlog pacing.
  Xruns and automatic route changes leave the stream usable.
- `monitor` optionally opens a second output. One model generates each sentence
  once; independent resamplers and queues feed both devices at their own rates.
- Kokoro runs one sentence per batch. `Voice::generate`'s callback resamples
  and queues each sentence as soon as it exists, so playback starts while later
  sentences are synthesized. The callback must be `'static`; outputs are in an
  `Rc` owned by the worker thread. `speaks_every_word` checks that several
  chunks add up to the returned waveform.
  Identical primary/monitor names open only one stream. The ignored
  `monitors_voice_while_sending_to_vrchat` test checks both destinations using
  a private virtual recording device and a private 44.1 kHz stereo monitor sink.
- `on_stage(Some(stage))` reports model loading, playback device initialization,
  and synthesis. `None` means no model work is running; queued audio may still play.
- Kokoro uses the selected inference provider; eSpeak and audio resampling
  remain on CPU. `POIBOX_TEST_PROVIDER` selects the provider for the ignored
  model test (default `cpu`), including an upstream profiling config path.
- `gpu_sessions_survive_concurrent_inference_and_destruction` repeatedly loads,
  runs and destroys GPU Kokoro sessions while another thread synthesizes.
  It opens no audio devices. GPU builds require the patched ONNX Runtime 1.31.0;
  1.28.2's serialized compatibility mode is unsafe for these shared sessions.
- The native WebGPU patch forces Kokoro's `/decoder/generator/ups.1/ConvTranspose`
  onto CPU: its stride-6 GPU kernel produces severely clipped noise on AMD.
  `gpu_speech_matches_cpu_levels` compares unclipped GPU and CPU output from
  the floating-point CPU reference and quantized GPU model; checking only audio
  length missed this bug.
  It also saves `poibox-{cpu,gpu}-speech.wav` in the temp directory for review.
  The patched C API catches synthesis exceptions and
  returns failure rather than unwinding into Rust and aborting the process.
- GPU voice loading uses the versioned noise graph prepared by setup. CPU
  templates built from shape dimensions replace full activation downloads
  before RandomNormalLike;
  random distribution attributes and the ConvTranspose CPU workaround stay intact.
- `voices.rs` lists 28 English presets with the upstream Kokoro v1.0 IDs.
  `DEFAULT_VOICE` is `af_bella` (2). `Playback::start` resolves the saved code
  and checks it against the loaded model's voice count before opening audio.
  `Speaker::set_voice` changes it live: before each utterance the worker calls
  `Voice::set_preset`, which keeps the model and rereads the lexicon only when
  the accent changes (`switches_voice_and_accent_without_reloading`, ignored).
  `Speaker::say_as(text, code, on_sentence)` speaks one utterance in another voice
  (Jarvis's) without changing the current one; the next utterance switches back.
  Its optional sentence callback uses the same playback timing as `say_then`.
  Generate at speed 1.0 and resample from the model's actual sample rate.
  British voices use `lexicon-gb-en.txt` and British eSpeak fallback; American
  voices use `lexicon-us-en.txt`. eSpeak's global voice changes stay under its
  mutex and American mode is restored when needed. Other languages are not
  exposed until their pronunciation frontends are supported.
  `synthesizes_selected_english_voices` tests female/male US/GB voices on either
  provider without opening playback devices (ignored, needs downloaded models).
- sherpa-onnx 2.x dropped espeak-ng, so words missing from the lexicon are
  silently skipped. `Voice::phonemize` therefore builds phonemes itself:
  Kokoro's `lexicon-us-en.txt` plus `EXTRA_LEXICON` first, eSpeak NG for the
  rest, passed as `phoneme_codepoints`.
- `espeak.rs` loads `libespeak-ng.dll` from the given folder on Windows, or
  the system `libespeak-ng.so.1` and default data location on Linux, using
  `libloading`. It is loaded once per process; `Playback::start` fails if it is
  missing. Initialization returns an error instead of exiting if data is absent.
- CPAL uses native PipeWire on Linux when available, falling back to ALSA.
- `VrchatOutput::new()` reuses or creates a Linux null sink `poibox_vrchat`
  and remapped `poibox_vrchat_mic` (`poibox Recording Device`) with `pactl`.
  Its `output_name()` selects the CPAL sink. Wine lists audio devices only when
  a game starts, so the device is persistent: names are fixed, nothing is
  unloaded on drop, and a `pipewire-pulse.conf.d/poibox.conf` fragment with the
  same `MODULES` arguments recreates it at login. `remove()` (choosing the
  Playback device destination) unloads it and deletes the fragment. Older
  per-process `poibox_vrchat_<pid>` modules are unloaded when their process is
  gone; `remove()` never touches them.
  System defaults and other applications' routing are not changed. Windows
  selects the installed `CABLE Input (VB-Audio Virtual Cable)` and reports a
  setup error if absent; no driver is installed by poibox.
  `creates_and_removes_virtual_recording_device` is an ignored PipeWire test.
  It routes a quiet tone into the recording device, verifies reuse adds no
  duplicate and defaults stay unchanged, and removes it only if it was not
  already set up.
- Device lists put the system default first. `plays_silence_through_pipewire_default`
  is an ignored live-audio test that needs no models.
- The IPA-to-Kokoro mapping in `to_kokoro` is adapted from kokoroxide
  (MIT OR Apache-2.0). kokoroxide itself can't be used: its `ort` 1.16
  dependency is yanked.
- `speaks_every_word` is ignored; it needs Kokoro and eSpeak NG in the data
  folder.
- Each queued utterance has a process-wide ID and enqueue timestamp. INFO
  diagnostics distinguish synthesis queue wait, phonemization, native Kokoro
  inference, output resampling and per-output buffered milliseconds. Span IDs
  correlate concurrent workers without logging speech text/audio. These measure
  waveform readiness/backlog, not WASAPI presentation or what VRChat hears.
  `times_short_synthesis` is ignored and generates three "Hello." waveforms
  without opening any playback device, using `POIBOX_TEST_PROVIDER`.
