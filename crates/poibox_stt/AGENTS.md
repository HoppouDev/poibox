# poibox_stt

Audio capture and speech recognition with sherpa-onnx.

- `start(device, model_dir, provider, gain_db, open, interim, on_text, on_activity)`
  returns a `Listener`;
  dropping it stops the stream and the worker thread. `on_text(text, is_final)`
  gets partials and finished sentences.
- `on_activity(Activity)` reports model loading, recording device initialization,
  waiting, detected speech, and partial/final transcription. `interim()` is
  checked live before partial inference; false skips that work entirely.
  The ignored JFK WAV test verifies activity transitions. The ignored
  `interim_decoding_follows_live_setting_without_changing_finals` replays one
  recording with partials disabled, enabled, then disabled in the same session.
- Pipeline: cpal input, downmix to mono, `LinearResampler` to 16 kHz, Silero
  VAD, then Fourier 2B (`qwen3_asr`, 128-bin features) or Parakeet Ultra
  (`nemo_transducer`, 80-bin features), both greedy. The selected directory's
  `tokens.txt` identifies Parakeet; otherwise it must contain the Fourier export.
  Parakeet loads exact `encoder/decoder/joiner.int8.onnx` on CPU or `*.q8.onnx`
  on GPU, plus tokens. Its CPU and GPU downloads remain separate.
  Fourier's official INT8 encoder/decoder and GPU `*.q8.onnx` variants need their
  `.onnx.data` sidecars and matching tokenizer directory. GPU requires Q8 files;
  there is no fallback to CPU INT8. The stream language option forces English
  for Fourier to reduce silence hallucinations; Parakeet ignores that option.
  Fourier uses sherpa's 512-token context and 128-new-token defaults.
- Fourier GPU startup prepares a versioned full-cache graph beside Q8 weights.
  STT uses it when present; original Q8 models remain supported. Native metadata
  selects fixed-cache updates and GPU I/O binding, retaining cache tensors on
  the GPU between tokens. CPU models and Parakeet keep their existing layouts.
  V2 projects only the last hidden state into vocabulary logits during prefill;
  token sampling, EOS recovery and all KV cache updates remain unchanged.
  The prepared encoder reports only a valid-prefix scalar to CPU. Frontend and
  encoder embeddings stay on GPU and bind directly into the next session.
  Zero-tail trimming and context limits affect placeholder counts; unused GPU
  rows stay owned until decoding ends instead of being downloaded/copied.
- The native WebGPU patch keeps Fourier decoder `/Cast_2` (boolean token mask
  to integer indices) on CPU between CPU Equal and CumSum, avoiding a synchronous
  GPU readback per token. Other decoder operations retain their placement.
  `fourier_keeps_token_indices_on_cpu_and_decoder_cache_on_gpu` verifies actual
  placement, GPU cache updates and one-time cache uploads with an ORT profile
  (ignored, needs Q8 models and
  `POIBOX_TEST_WAV`). Rebuild native libraries after changing this policy.
- The selected inference provider is passed to the recognizer. Silero VAD
  always uses one CPU thread: its tiny windows run faster without GPU dispatch.
  `POIBOX_TEST_PROVIDER` selects the provider for the ignored model test;
  it defaults to `cpu` and can include an upstream profiling config path.
- CPAL uses native PipeWire on Linux when available, falling back to ALSA.
- Live resampling and VAD run independently of recognition. The decoder serves
  up to four queued finals before one replaceable partial or early decode;
  finalizing speech discards that pending job and suppresses any interim already
  in flight.
  Stop clears pending work and wakes blocked workers. Only a full final queue
  applies backpressure to VAD; capture remains nonblocking. Offline `transcribe`
  replays the same segmentation synchronously for deterministic accuracy tests.
  Activity combines capture state with the decoder's processing state.
- Start leases the recognizer from one process-wide model cache. Stop ends
  capture/queued decoding and returns the recognizer after in-flight inference;
  the next Start reuses it when model files and compute settings match. VAD and
  audio history are fresh per session. A restart cannot allocate a second STT
  model while the previous worker is still running.
- The capture downmix applies manual gain (-20..+30 dB, default 0) and measures
  the resulting mono peak before gating, in the same sample pass. Samples clip
  at ±1. `Listener::set_input_gain()` updates an atomic linear multiplier;
  capture loads it once per buffer, without locks or exponentiation. One
  relaxed atomic maximum per capture buffer
  publishes positive float bits. `Listener::take_input_level()` consumes the
  held peak with an atomic swap, preserving brief peaks between UI reads.
  There is no meter thread, extra audio allocation/pass, or capture mutex.
- Device lists put the system default first: PipeWire otherwise lists a
  playback monitor before the recording device.
  `captures_from_pipewire_default` is
  an ignored live-audio test that needs no models.
  While speech is detected the buffer is re-decoded every 1.5 s for
  partials; a VAD segment end gives the final. `Pause` defers a due partial
  while the last 250 ms is 20 dB below the utterance's loudest chunk (relative,
  so level/gain independent): VAD's trailing silence would otherwise run a
  ~100 ms partial just before the final. Replay: partials 232→184, WER same.
- Early finals: when `Pause` holds during detected speech, the segment so far
  (interim onset to now) is queued as `Kind::Early` in the replaceable slot,
  before VAD's 0.5 s silence wait ends the segment. The decoder keeps its text;
  VAD's final reuses it only if the segment ends at or before the early audio's
  end, i.e. VAD heard no later speech. Otherwise, or when the early job was
  dropped behind other work, the final decodes as before. Resumed speech allows
  a new early decode at the next pause; stale ones cost CPU but are never
  emitted. Early boundaries follow chunk/VAD-window alignment, so trailing
  silence can differ from the final's by tens of ms and occasionally moves
  punctuation. `transcribe` mirrors this, so replay WER covers reused text.
- `audio.rs` retains 30 seconds of idle history and all active speech, adding
  800 ms before and 300 ms after native VAD segments. Context stops at previously
  emitted audio so neighboring segments cannot repeat it. Interim decoding
  includes onset history too. Trailing context uses silence already observed
  by VAD, adding no endpoint delay. Prune only after draining finalized segments
  and updating the active onset: sherpa's duration setting encourages an earlier
  endpoint but does not force a cut. Tests cover long speech, idle bounds,
  overlaps and flushes.
- `silero_vad.onnx` must sit next to the model directory.
- `FORCE_FINAL_AFTER` (30 s) of continuous detection calls `vad.flush()`, so
  speech-like noise cannot grow one segment's buffer and re-decoding forever. A
  word at the forced boundary can be lost; real pauses end segments first.
- `min_silence_duration` stays 0.5 s; it is most of the end-of-speech wait.
  Offline replay (120 trials, 1,260 words) gave WER 2.86% at 0.5 s, 3.33% at
  0.4 s and 3.81% at 0.35/0.3 s, with 10/20/20 utterances split at pauses
  into separate finals (chatbox messages and voice lines).
- `open()` false replaces audio with silence (push to talk), which also ends
  the current sentence. The lock-free gate is sampled on the capture callback
  and queued with each buffer, so later hand movement cannot erase speech
  waiting behind model inference. The gain-adjusted input meter remains ungated.
  The capture queue is a `sync_channel(4096)` (about a minute of buffers) fed
  with `try_send`: the audio callback never blocks, and a hopelessly behind
  recognizer drops new buffers instead of growing memory.
- `REPLACEMENTS` fixes mishearings of "Hoppou" (whole-word, ASCII
  case-insensitive). The base list comes from LolaBeta's
  `user_replacements.yaml` (MIT).
- Stream errors: `Xrun` (buffer under/overrun) is only logged; anything else
  is reported through `Listener::error()` and the app stops listening.
- `transcribes_test_wav` is ignored; it requires `POIBOX_TEST_WAV` pointing
  to the public JFK WAV and checks the final "ask not" transcript.
- Ignored `preserves_recorded_sentence_openings` accepts `POIBOX_TEST_WAV`
  (a local mono 16 kHz WAV), `POIBOX_TEST_OPENING` (the repeated opening word)
  and the same provider selector. It compares opening
  word counts against direct decoding at small/large chunk sizes. Keep private
  recordings outside the repository.
