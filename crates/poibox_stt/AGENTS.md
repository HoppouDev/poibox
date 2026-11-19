# poibox_stt

Microphone speech-to-text with sherpa-onnx.

- `start(device, model_dir, open, on_text)` returns a `Listener`; dropping it
  stops the stream and the worker thread. `on_text(text, is_final)` gets
  partials and finished sentences.
- Pipeline: cpal input, downmix to mono, `LinearResampler` to 16 kHz, Silero
  VAD, then Parakeet TDT 0.6B v2 (`nemo_transducer`, int8 preferred, greedy).
- CPAL uses native PipeWire on Linux when available, falling back to ALSA.
- Device lists put the system default first: PipeWire otherwise lists a
  speaker monitor before the microphone. `captures_from_pipewire_default` is
  an ignored live-audio test that needs no models.
  While speech is detected the buffer is re-decoded every 1.5 s for
  partials; a VAD segment end gives the final.
- `silero_vad.onnx` must sit next to the model directory.
- `open()` false replaces audio with silence (push to talk), which also ends
  the current sentence.
- `REPLACEMENTS` fixes mishearings of "Hoppou" (whole-word, ASCII
  case-insensitive). The base list comes from LolaBeta's
  `user_replacements.yaml` (MIT).
- Stream errors: `Xrun` (buffer under/overrun) is only logged; anything else
  is reported through `Listener::error()` and the app stops listening.
- `transcribes_test_wav` is ignored; it needs the zipformer test wav in
  `models/`.
