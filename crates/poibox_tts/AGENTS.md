# poibox_tts

Speaks text with Kokoro (sherpa-onnx), pitched up, on a chosen output device.

- `Speaker::start(model_dir, espeak_dir, device)` loads `kokoro-int8-multi-lang-v1_0`
  and opens the output stream; `say()` queues text for a worker thread.
  Dropping the `Speaker` ends both.
- Voice `VOICE = 2` is `af_bella`. Pitch: generate at `1 / PITCH` speed, then
  resample as if the rate were `PITCH` times higher, so pace stays normal and
  pitch rises (1.25 is about 4 semitones).
- sherpa-onnx 2.x dropped espeak-ng, so words missing from the lexicon are
  silently skipped. `Voice::phonemize` therefore builds phonemes itself:
  Kokoro's `lexicon-us-en.txt` plus `EXTRA_LEXICON` first, eSpeak NG for the
  rest, passed as `phoneme_codepoints`.
- `espeak.rs` loads `libespeak-ng.dll` from the given folder (the one
  `poibox_setup` unpacks) at runtime with `libloading`, so there is no link
  dependency. It is loaded once per process; `Speaker::start` fails if it is
  missing.
- The IPA-to-Kokoro mapping in `to_kokoro` is adapted from kokoroxide
  (MIT OR Apache-2.0). kokoroxide itself can't be used: its `ort` 1.16
  dependency is yanked.
- `speaks_every_word` is ignored; it needs Kokoro and eSpeak NG in the data
  folder.
