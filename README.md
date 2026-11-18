# hoppou_utils

Tiny egui app: type text, get it in fancify-text's "magic" font, click **Copy**.
Fancy Unicode input (e.g. `𝐛𝐨𝐥𝐝`) is normalized to plain first via `unicode_font`.

It can also turn speech from a chosen microphone into magic-font text in the
VRChat chatbox: pick the mic, tick **Speech to chatbox**. VRChat is found via
OSCQuery (enable OSC in VRChat). Chatbox updates go out at most every 1.5 s,
latest text wins, trimmed to 144 characters.

With **Only while right hand is next to head** ticked (default), it only
listens while SteamVR tracks your right controller within the set distance of
the headset (20 cm by default), like push-to-talk.

With **Speak finished sentences** ticked, each finished sentence is also read
aloud on the chosen speaker with Kokoro's `af_bella` voice, pitched up. Pick a
virtual cable as the speaker to feed it into VRChat's mic.

Settings (mic, speaker, models, hand options) are saved to `config.toml` in the
platform config directory, e.g. `%APPDATA%\hoppou_utils` on Windows.

- `crates/hu` — the egui app (`hoppou_utils` binary)
- `crates/hu_fancify` — text conversion
- `crates/hu_stt` — mic capture, Silero VAD and Parakeet speech-to-text
  (sherpa-onnx)
- `crates/hu_tts` — Kokoro text-to-speech (sherpa-onnx, eSpeak NG fallback)
- `crates/hu_osc` — rate-limited VRChat chatbox sender
- `crates/hu_vr` — SteamVR hand-next-to-head detection (OpenVR)

Building needs CMake and the MSVC build tools (for OpenVR).

Speech needs NVIDIA Parakeet TDT 0.6B v2 (English) and Silero VAD in
`models/`:

```bash
base=https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models
model=sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8
mkdir -p models && curl -L "$base/$model.tar.bz2" | tar xj -C models
curl -L -o models/silero_vad.onnx "$base/silero_vad.onnx"
```

Speaking needs Kokoro in `models/`:

```bash
tts=https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models
curl -L "$tts/kokoro-int8-multi-lang-v1_0.tar.bz2" | tar xj -C models
```

Speaking also needs [eSpeak NG](https://github.com/espeak-ng/espeak-ng)
(`scoop install espeak-ng` or its MSI) to pronounce words missing from Kokoro's
dictionary, such as numbers, names and slang.

```bash
cargo run --release
```
