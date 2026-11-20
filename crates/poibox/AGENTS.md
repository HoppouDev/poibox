# poibox (app)

The egui window and the glue between the other crates. Binary: `poibox`.

- `main.rs`: `App` holds the UI state. `start()` loads the models on a worker
  thread (seconds) and hands back a `poibox_stt::Listener` over a channel;
  `poll()` picks it up each frame. Dropping the listener stops everything,
  including the `poibox_tts::Playback` moved into its callback.
- `voice_to_vrchat` defaults to false and is locked while running. With TTS
  enabled, it shows direct-routing instructions and an optional monitor.
  A cached `VrchatOutput` is created on the startup worker and kept between
  listening runs, preserving VRChat's selected virtual recording device.
  Disabling speaking/direct output or closing the app drops it. Manual output
  selection is preserved. This setting never changes the recording device.
- `monitor_voice` defaults to false. With direct voice enabled, it exposes
  the saved output-device picker as Playback device and sends that device as
  the second TTS output. With direct voice disabled, output stays single-device.
  It is saved and locked while running alongside the other output settings.
- The indicator above the preview reports Waiting (stopped, silence or the
  push-to-talk gate), Listening (VAD-detected speech), or Processing with the
  active loading/transcription/synthesis stages. STT and TTS status are tracked
  separately because their workers overlap. Each start replaces their shared
  state, so a cancelled worker cannot overwrite a later run's indicator.
- Settings the listener thread reads while running (push to talk, chatbox on,
  wait for sentence, hand, distance) are mirrored into atomics by `sync()` every
  frame. Devices, models and speaking are locked while running.
- Recording controls include `input_gain_db` (-20 to +30 dB, default 0) and
  `auto_input_gain` (default false). `sync()` mirrors both into one shared
  `InputGain` mutex, read on the recognition worker, so adjustments work live.
  Automatic mode replaces manual gain; the saved manual value is retained.
- Device input level shows raw capture peaks before gain/gating, with a
  -60..0 dBFS bar and warnings at -6/-1 dBFS. `poll()` consumes the listener's
  atomic peak at most every 100 ms using the existing active repaint schedule.
  The capture meter remains live during recognition; stopping clears it.
- `gpu_acceleration` defaults to false and is locked while listening. The
  `gpu` Cargo feature selects shared sherpa libraries; `inference.rs` initializes
  the WebGPU plugin and passes `webgpu` to STT, VAD and TTS. Initialization
  errors are reported instead of silently selecting CPU. CPU-only builds
  disable the checkbox (but let a saved true value be unchecked).
  See root notes for the native build helper.
- `Paths::gpu` follows that setting. Changing it recreates the Installer before
  showing Downloads, so model states refer to the selected CPU/GPU variant.
  The GPU checkbox is also locked during downloads.
- `wait_for_sentence` defaults to true, including for older configs. The STT
  callback ignores partials before updating either OSC or the preview; disabling
  it restores live updates. Finality comes from VAD (a pause or the 15 s segment
  cap), not punctuation. TTS always receives only finals.
- The chatbox font is saved as `Config::font` and mirrored into a mutex by
  `sync()` so it can change while listening. The transcript uses the same
  `Font::apply` conversion; TTS continues to receive the original text.
- `config.rs`: `Config` saved as TOML in `dirs::config_dir()/poibox`.
  `#[serde(default)]`, so new fields need a default, not a migration. Saved
  only when changed and no pointer button is down (slider drags).
- Downloads: `setup_window()` is a second native window (immediate viewport)
  driven by `poibox_setup::Installer`. It opens on launch when the parts the
  current settings need are missing; Start is replaced by a download button
  until they are.
- `pick()` falls back to the first device; only an empty saved name (first
  run) is replaced, so an unplugged device stays remembered.
- The Installer's states are rechecked against the disk while the downloads
  window is open and when Start is pressed.
- Rows with a control beside a full-width one (recording device and refresh,
  distance slider and value) use a right-to-left layout so the wide one takes exactly
  what's left. A guessed width that overflows widens every card after it.
- Logging: `tracing` at INFO; `vrchat_osc::mdns::utils` is silenced because it
  warns about every odd mDNS record on the network.
- `theme.rs`: Catppuccin Mocha with a mauve accent, set by hand because
  catppuccin-egui stops at egui 0.33. Use its colour constants, not new ones.
  It also embeds IBM Plex Sans and Mono from `assets/fonts` (SIL OFL; keep
  `OFL.txt` with them), with egui's fonts as fallbacks.
- The formatted chatbox preview uses the named `CHATBOX_FONT` family with
  embedded Noto Sans 2.000, matching the installed VRChat client's font.
  Keep `NotoSans-OFL.txt` with `NotoSans-Regular.ttf`. Other UI text uses Plex.
- `preview.rs` emulates the default ChatBubble prefab: centered white 18-point
  Noto Sans, a dark rounded background and a downward arrow. Extra horizontal
  padding makes the maximum width 312 points, with 16-point side margins and
  10-point vertical margins; the text still wraps at 280 points. It scales to
  narrow panels without reflowing text.
  `poibox_osc::fit` shares the outgoing text limits; layout clips at nine wrapped
  rows without an ellipsis. egui approximates TMP wrapping and corner rendering;
  user opacity/size settings, perspective and fade timing aren't simulated.
- Icons are Lucide SVGs via `egui-lucide`; they need
  `egui_extras::install_image_loaders` (done in `main`).
- `ui()` repaints every 100 ms while running (hand status), else every 1 s.
- UI terminology uses Recording device and Playback device. The Linux virtual
  input is named `poibox Recording Device`; its underlying node name is unchanged.
  Saved setting keys remain unchanged when labels or prompts are revised.
