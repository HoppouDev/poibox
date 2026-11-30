# poibox (app)

The egui window and the glue between the other crates. Binary: `poibox`.

- `main.rs`: `App` owns settings, audio/model workers and live state.
  `ui.rs` renders Live, Recording, Output, Compute and Downloads views.
  `start()` loads the models on a worker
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
- `tts_voice` saves a stable Kokoro preset code, defaulting to `af_bella` for
  existing configs. Output's Voice selector uses `poibox_tts::VOICES` and works
  while running: `sync()` passes it to the session's `Speaker::set_voice`. Poi
  sounds also stay live. Speech on/off, destination, monitoring and playback
  device stay locked: they reopen streams or reload models. The same synthesis
  feeds the primary and monitor output.
- The indicator above the preview reports Waiting (stopped, silence or the
  push-to-talk gate), Listening (VAD-detected speech), or Processing with the
  active loading/transcription/synthesis stages. STT and TTS status are tracked
  separately because their workers overlap. Each start replaces their shared
  state, so a cancelled worker cannot overwrite a later run's indicator.
- Settings the listener thread reads while running (push to talk, chatbox on,
  wait for sentence, hand, distance) are mirrored into atomics by `sync()` every
  frame. Wait for sentence skips interim recognition before inference, and its
  live toggle resumes partials without restarting. Devices, models and speaking
  are locked while running. VAD stays on CPU even when recognition and synthesis
  use the selected GPU.
- `poi.rs`: `pieces()` splits a final at every "poi" word (case/punctuation
  ignored). Each one plays its own random supported file from
  `poi_sound_folder` through `Playback::play_sound`, queued in order between
  `say_then` calls for the surrounding words; finals without one are spoken
  whole. All pieces share one sentence callback, so captions join with
  punctuation intact and typing ends once. The folder is mirrored live; the rfd
  folder dialog runs on its own thread and `poll()` collects the result.
  Chatbox text is unchanged.
- `chatbox_per_sentence` (on by default, live): while speaking, skip interim
  chatbox text and, after each sentence's playback delay (`Chatbox::set_after`,
  holding only a `Weak` chatbox), send the text built by `spoken::Spoken`. It
  joins sentences of one utterance, and a new utterance that starts before the
  previous audio ends plus `chatbox_join_seconds` (default 3 s); otherwise it
  starts over. A sentence that would overflow 144 units starts a new page; the
  OSC pager scrolls one long sentence. Rate limiting can merge short sentences.
  `spoken::Captions::on_sentence` builds these callbacks for spoken finals and
  Live's Read aloud, which also sets the preview text and otherwise sends
  the whole text at once. Its `shown` hook ends typing for speech only.
- Each listening run owns cancellation and pending-caption state. Stop cancels
  STT, Jarvis and delayed caption callbacks, clears delayed OSC work, and never
  resets a counter still captured by an earlier run.
- `speech_model` defaults to Fourier and saves `fourier` or `parakeet_ultra`.
  Recording and Downloads share its selector, locked while starting, listening
  or installing. `sync()` updates `Paths::speech_model` and recreates the
  Installer immediately, so readiness, sizes and downloads follow the selection.
  Startup passes the selected model directory to STT; both support CPU/GPU.
  GPU Fourier startup prepares a versioned full-cache decoder locally. It shares
  existing weights and keeps decoder state on GPU. Preparation failures retain
  the original GPU decoder, including with read-only model folders.
- Recording's manual `input_gain_db` slider defaults to 0 dB and is saved.
  It remains adjustable while running; `sync()` calls the listener's atomic
  setter, and startup receives the saved value. Automatic gain is not restored.
- Input level shows capture peaks after manual gain and before gating, with a
  -60..0 dBFS bar and warnings at -6/-1 dBFS. `poll()` consumes the listener's
  atomic peak at most every 100 ms using the existing active repaint schedule.
  The capture meter remains live during recognition; stopping clears it.
- Compute replaces the CPU/GPU toggle with `compute_device` (CPU or a WebGPU
  adapter index). The previous `gpu_acceleration` boolean deserializes through
  a field alias; GPU true becomes adapter 0. Keep selections on CPU-only builds
  so an unavailable saved GPU remains visible and can be changed explicitly.
  New configs on GPU builds default to adapter 0 (high-performance order);
  if discovery finds no hardware adapter while idle, `poll()` switches to CPU.
- `inference.rs` discovers named adapters off the UI thread on startup and
  refresh. `gpu_names.rs` queries Vulkan names on Linux, using Dawn's stable
  high-performance ordering; Windows uses DXGI high-performance preference
  order with the same older-factory fallback as Dawn. Preserve backend indices
  when excluding software adapters. Duplicate model names receive a suffix.
- Provider profiles explicitly select Vulkan or D3D12 so discovery and model
  execution use the same backend. Keep discovery ordering in sync with the
  pinned WebGPU/Dawn runtime when upgrading it. Never label runtime slots using
  ONNX Runtime's unrelated PCI/card enumeration order. Missing saved devices
  are shown as unavailable, with no silent change to a different selection.
- Each model run owns a temporary provider config until all models are loaded.
  It disables intra/inter-op spinning on CPU and GPU. GPU configs set the adapter
  and batch size 1/4/16 on context zero. Other context IDs require a custom
  Dawn device and are not valid for automatic device creation.
  Never overwrite configs while cancelled startup workers could still read them.
- `scheduling.rs` applies CPU niceness 19 by default to every Linux task before
  spawning app workers; new threads inherit it. Windows uses idle process and
  GPU priority by default. Priority errors remain visible in Compute. CPU
  priority changes require restart; unprivileged Linux cannot undo a lowered
  priority. Windows GPU scheduling changes also require restart.
- Linux WebGPU has no public queue-priority control. The Linux GPU setting
  controls submission batch size, not OS GPU priority. Keep that distinction
  explicit in the UI. Smaller batches improve scheduling opportunities but do
  not guarantee VRChat frame timing. Both speech models and Kokoro stay accelerated;
  VAD runs on CPU.
- `Paths::gpu` follows the compute device. Switching CPU/GPU recreates the
  Installer, preserving both voice model sets and sharing the Fourier source
  download. Device selection stays locked while
  listening or downloading; batch mode stays locked while listening. After the
  first GPU model startup,
  changing GPU adapter/batch settings requires restart because the plugin keeps
  context zero alive. Block model loading until restarted; CPU remains usable.
- `wait_for_sentence` defaults to true, including for older configs. It skips
  partial inference; the STT callback also discards any partial already in flight
  when enabled. Disabling it restores live updates. Finality comes from VAD
  rather than punctuation.
  After 15 s VAD prefers a quicker endpoint; this is not a hard segment cap.
  TTS always receives only finals.
- STT and TTS each retain one loaded model while stopped for quick restarts.
  Model files and provider contents invalidate reuse; device and voice changes
  recreate streams/reapply presets. Rapid starts wait off the UI thread for
  old inference to finish rather than allocating duplicate models. Stopped
  sessions release audio queues/callbacks but keep model RAM/VRAM until replaced
  or the process exits.
- The chatbox font is saved as `Config::font` and mirrored into a mutex by
  `sync()` so it can change while listening. The transcript uses the same
  `Font::apply` conversion; TTS continues to receive the original text.
- `config.rs`: `Config` saved as TOML in `dirs::config_dir()/poibox`.
  `#[serde(default)]`, so new fields need a default, not a migration. Saved
  only when changed and no pointer button is down (slider drags), through a
  temp file and rename. An unparseable file is moved to
  `config.toml.unreadable` before defaults load, so saving never overwrites it.
- Downloads is integrated into the main window and selected on launch when
  required parts are missing. The header action stays visible on every page;
  missing models/devices/outputs lead to their settings instead of starting.
  Required downloads follow enabled outputs; voice files stay optional for
  text-only use. Per-component failures can be retried independently. Preparing
  is distinct from Downloading. Page switches never cancel installation.
  Compute selection lives in its own tab and stays locked while
  listening/installing.
- `pick()` falls back to the first device; only an empty saved name (first
  run) is replaced, so an unplugged device stays remembered.
- Installer states are rechecked on entering Downloads, on explicit refresh,
  and when Start is pressed; do not poll the filesystem on each UI frame.
- Desktop views use two columns above 740 points; compact views stack cards.
  Slider/value rows use a fixed-height right-to-left allocation so the slider
  gets the remaining width without consuming the card's remaining height.
- The preview stays on the main background, preserving its own VRChat bubble.
  Input/download tracks share a 6-point rounded outline with a clipped fill:
  the moving edge stays flat and zero draws no colored cap. No animations or
  additional meter polling threads are used. Footer/navigation stay fixed.
- Page tabs are painted in `tabs()`: the selected tab is filled with the page's
  `BASE`, with top corners rounded and inverted bottom corners (a `BASE` square
  carved by a `MANTLE` circle), so it joins the page. The navigation panel has
  no separator line or bottom margin for that join. One header row holds the
  logo and name, the tabs and the primary action (icon-only under 620 px, where
  the name hides). Tabs show icon and label, then labels alone, then icons with
  hover labels, depending on whether the widest label fits. `card()` lays
  content out top-down because `columns` justify their layout, which also
  justified wrapped text.
- `power_button()` paints the primary action in an explicit rect with
  `BUTTON_GAP` (8 px) above, below and right. The header has no vertical margin
  and `TAB_HEIGHT` equals the button plus both gaps, so logo, tab labels and
  button share one centre line. States: Start (filled accent), Setup (outlined
  with a chevron; navigates to Downloads, Output or Recording), Starting
  (spinner; hover shows Cancel) and Listening (red tint and a live dot whose
  halo follows the input level and brightens on speech; hover shows a solid
  "Stop listening"). The icon sits at the left inset and the label centres on
  the whole button, which is sized from `WIDEST_ACTION` so labels never overlap
  the icon. `brand()` centres the logo on the lowercase letters, not the text
  box.
- `footer()` is a slim status bar of `chip()`s (icon and small text in the
  status colour) that open the page controlling them: compute device (warning when
  the selected adapter is missing), recording activation/SteamVR state and
  installation progress. SteamVR panel actions sit on the right.
- Jarvis (the `jarvis` and `jarvis_panel` git dependencies): the Jarvis tab is
  `jarvis_panel::JarvisPanel` (chat, actions, settings page, `jarvis.toml`),
  drawn outside the page scroll area under a strip with poibox's own two
  settings: `jarvis` (answer spoken questions) and `jarvis_voice`.
  Before loading the panel (and before saving Config), legacy Jarvis preferences
  are migrated to a new `jarvis.toml` without overwriting an existing panel file.
  Failed migration preserves the old config and blocks panel startup.
  The host saves changed panel keys through `jarvis::save_key`, apart from Config,
  and shows failures with a retry button; credentials are never logged.
  `attach_jarvis` makes the panel with the window's context (`Desktop::new`),
  or, in WayVR panel mode, a context whose repaint requests wake the panel loop.
  The listener's final-text callback hands `Asker::question(text)` (wake word
  "Jarvis" or "Hey Jarvis" removed, or the whole sentence when it replies to a
  question Jarvis asked; Jarvis owns that window) to the panel's `Asker`, which
  asks the panel's own Jarvis from that thread and shows it in the chat whether
  or not the window is drawn (it may be minimized in VR). `JarvisOsc` hands
  Jarvis the app's `Chatbox` as its `Osc`. `sync_jarvis_layer` installs the
  `jarvis_vr_capture` layer through `vr_view::apply` while the panel's
  screenshot tool is on (also once at start, refreshing the copy VR apps load)
  and removes it when off; the library is found beside the executable or in
  `../lib` (AppImage).
  Known size-command mishearings are corrected in the final text before it
  reaches preview, chatbox or speech output; partials and ordinary text stay intact.
  Answers go to the session's `Speaker` (`say_as` with `jarvis_voice`, empty
  for the speech voice). `Asker::ask_with_speech` queues committed final-answer
  sentences as they stream; ordinary tool prefaces stay silent. The final
  callback speaks a complete reply only when no sentence was queued, preserving
  plain-text provider compatibility. Speakers are captured per question, so
  stopped playback cannot feed a later session. With sentence sync and voice
  output, cumulative reply captions are queued from each sentence's first
  playback callback after earlier speech updates. Joined speech text resets at
  those boundaries. Without sentence sync or voice output, the complete reply
  is sent immediately on completion. With chatbox output on, answers go to the
  chatbox as "Jarvis: …" (also shown in the preview, as are errors, which the
  panel's chat shows too). Six tabs are why `WINDOW_SIZE` is 1080 px wide:
  narrower drops the tab icons.
- `wayvr.rs` (Linux only): `available()` looks for `wayvrctl` on PATH;
  `inside()` checks WayVR's `WAYVR_DISPLAY_AUTH`. The footer's Open in WayVR
  saves the config, runs `wayvrctl process-launch <POIBOX_LAUNCHER or exe>
  WINDOW_SIZE floating <icon> --name poibox`; the icon is the embedded app SVG
  written to `<data dir>/poibox.svg`, since AppImage files vanish with the
  launching copy, and closes this window on success. `wayvrctl` exits 0 even
  when launching fails; only a printed process handle (`{"user":…}`) counts as
  success. Inside WayVR a close request is cancelled and turned into a minimize,
  so the panel persists; the footer's Quit poibox sets `quit_requested`, which
  is not intercepted. WayVR's nested display cannot see the desktop clipboard.
  Read aloud's Paste first reads WayVR's own clipboard (text copied in VR); when
  that is empty or unavailable it reads `wayvr.pid` from `XDG_RUNTIME_DIR`,
  takes WayVR's own `WAYLAND_DISPLAY` and runs `poibox --print-clipboard`
  (handled before any GUI start) there.
- Logging: `tracing` at INFO; `vrchat_osc::mdns::utils` is silenced because it
  warns about every odd mDNS record on the network.
  Source-tree statistics are debug-only; shipped packages never scan the
  development checkout path baked in at compile time.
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
  It shows `poibox_osc::pages`' first page (what VRChat shows first, so long
  text keeps its beginning) and a page count; layout clips at nine wrapped
  rows without an ellipsis. egui approximates TMP wrapping and corner rendering;
  user opacity/size settings, perspective and fade timing aren't simulated.
- Icons are Lucide SVGs via `egui-lucide`; they need
  `egui_extras::install_image_loaders` (done in `main`).
- `ui()` repaints every 100 ms while running or installing, else every 1 s.
  Download progress repaint requests are coalesced to the same cadence.
- UI terminology uses Recording device and Playback device. The Linux virtual
  input is named `poibox Recording Device`; its underlying node name is unchanged.
  Saved setting keys remain unchanged when labels or prompts are revised.
- `dashboard.rs` renders shared views in a separate egui context on a dedicated
  worker into a fixed 1024×864 WGPU texture. `Desktop` shares `App` behind a
  mutex; UI and config mutations stay serialized. Desktop vsync and minimized
  window throttling do not pace the panel. Its worker wakes from OpenVR’s
  `WaitFrameSync` signal, with coalesced frame requests and no fixed fps cap.
  Hidden panels do not render. Readback is asynchronous with one reusable
  buffer and one pending frame. VR input allows 24 points of click movement
  to tolerate trigger-induced laser jitter; desktop mouse tolerances stay
  unchanged. Pointer cancellation on hiding releases drags
  without clicking controls. Desktop updates remain at 100 ms while selected.
  `Desktop::drop` stops and joins rendering before shared `App` teardown.
- Visible dashboard passes follow controller input, egui repaint deadlines and
  state polling (100 ms active, 1 s idle). Desktop/Jarvis immediate repaints
  propagate to the panel. Unchanged shapes/scale without texture updates skip
  GPU painting and readback; animations and input retain compositor pacing.
  `static_dashboard_skips_gpu_readback_and_changed_text_repaints` verifies real
  headless rendering without SteamVR (ignored, needs a WGPU adapter).
- `steamvr_panel` defaults to true. The Recording dashboard card controls
  registration; footer controls open the panel or exit the app. Settings save
  waits for both desktop and controller drags. `App::drop` stops and joins the
  OpenVR worker before dropping the renderer. The panel uses the same workers,
  settings and preview; changing pages in either view changes both.
- SteamVR’s manifest passes `--steamvr` (`poibox_vr::STARTUP_ARGUMENT`). That
  branch runs `dashboard::run_panel_only` without eframe/winit or an OS window.
  It lazily creates the WGPU adapter/device when the panel is first visible;
  hidden mode keeps polling speech/downloads and saves settings after drags.
  The panel is enabled at runtime without changing the saved desktop choice.
  Its only view cannot disable itself; Close poibox exits, as does SteamVR Quit.
- The Recording dashboard card registers/unregisters the current executable
  through `HandNearHead::startup`. The manifest lives beside `config.toml` as
  `steamvr.vrmanifest`; registration state comes from SteamVR, not settings.
  Startup registration uses an absolute executable path and must be refreshed
  after moving it. Desktop UI remains the default when no flag is passed.
- Linux package launchers can set `POIBOX_LAUNCHER` to a persistent host-visible
  path for SteamVR startup. AppImage uses the outer image (or its extracted
  launcher), since `current_exe()` otherwise points into the temporary image
  or to its bundled loader. Native launches keep `current_exe()` as the fallback.
- Headless clipboard output uses arboard, retained after copying to preserve
  clipboard ownership. Its errors are logged; no window is created for it.
- `diagnostics.rs` enables timestamped file logging only when
  `POIBOX_DIAGNOSTICS=1`. Each process creates a new data-folder
  `logs/diagnostics-<epoch>-<pid>.log`; existing logs are never truncated.
  Console logging stays available. Release Windows has no console, so use this
  file to diagnose remote latency. Startup records selected compute priorities.
