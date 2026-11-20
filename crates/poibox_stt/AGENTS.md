# poibox_stt

Audio capture and speech recognition with sherpa-onnx.

- `start(device, model_dir, provider, open, gain, on_text, on_activity)`
  returns a `Listener`;
  dropping it stops the stream and the worker thread. `on_text(text, is_final)`
  gets partials and finished sentences.
- `on_activity(Activity)` reports model loading, recording device initialization,
  waiting, detected speech, and partial/final transcription. It runs even when
  the app suppresses partial text. The bundled WAV test verifies those transitions.
- Pipeline: cpal input, downmix to mono, `LinearResampler` to 16 kHz, Silero
  VAD, then Parakeet TDT 0.6B v2 (`nemo_transducer`, greedy). CPU prefers INT8;
  GPU requires `encoder.q8.onnx`, `decoder.q8.onnx` and `joiner.q8.onnx`, prepared
  from the separate FP16 download. Matrix weights use WebGPU-compatible INT8;
  other operators retain their precision. There is no fallback to CPU INT8 files.
- The selected inference provider is passed to both Parakeet and Silero VAD.
  `POIBOX_TEST_PROVIDER` selects the provider for the ignored model test;
  it defaults to `cpu` and can include an upstream profiling config path.
- CPAL uses native PipeWire on Linux when available, falling back to ALSA.
- The capture downmix also measures the mono peak, before gain and gating,
  in the same sample pass. One relaxed atomic maximum per capture buffer
  publishes positive float bits. `Listener::take_input_level()` consumes the
  held peak with an atomic swap, preserving brief peaks between UI reads.
  There is no meter thread, extra audio allocation/pass, or capture mutex.
- Device lists put the system default first: PipeWire otherwise lists a
  playback monitor before the recording device.
  `captures_from_pipewire_default` is
  an ignored live-audio test that needs no models.
  While speech is detected the buffer is re-decoded every 1.5 s for
  partials; a VAD segment end gives the final.
- `silero_vad.onnx` must sit next to the model directory.
- `open()` false replaces audio with silence (push to talk), which also ends
  the current sentence.
- `gain()` supplies live `InputGain` settings. `gain.rs` runs after resampling,
  before VAD/recognition, on the worker rather than the capture callback. Manual
  gain is bounded to -20..+30 dB. Automatic gain targets -20 dBFS RMS with 10 ms
  windows, 30 ms reduction and 800 ms recovery, immediate peak protection and
  a -60 dBFS measurement floor. Near silence and a closed gate hold learned
  gain; mode changes reset it. It does not perform noise suppression.
  The bundled WAV test also checks quiet input with manual and automatic gain.
- `REPLACEMENTS` fixes mishearings of "Hoppou" (whole-word, ASCII
  case-insensitive). The base list comes from LolaBeta's
  `user_replacements.yaml` (MIT).
- Stream errors: `Xrun` (buffer under/overrun) is only logged; anything else
  is reported through `Listener::error()` and the app stops listening.
- `transcribes_test_wav` is ignored; it uses the model archive's bundled
  `test_wavs/0.wav` and checks the final "old portrait" transcript.
