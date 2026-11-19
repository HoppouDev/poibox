# poibox: notes for agents

Rust 2024 workspace for a Windows/Linux egui app: microphone speech to the VRChat
chatbox (selectable Unicode fonts) and/or spoken aloud. `README.md` is for users
only; keep developer notes here and in each crate's `AGENTS.md`.

## Crates

Each crate has its own notes:

- [poibox](crates/poibox/AGENTS.md): the egui app, settings, wiring
- [poibox_stt](crates/poibox_stt/AGENTS.md): mic capture, VAD, Parakeet
- [poibox_tts](crates/poibox_tts/AGENTS.md): Kokoro voice, eSpeak NG fallback
- [poibox_osc](crates/poibox_osc/AGENTS.md): rate-limited chatbox sender
- [poibox_vr](crates/poibox_vr/AGENTS.md): SteamVR hand-next-to-head
- [poibox_fancify](crates/poibox_fancify/AGENTS.md): Unicode font conversion
- [poibox_setup](crates/poibox_setup/AGENTS.md): downloads models and eSpeak NG

## Build

- Needs CMake and Clang/libclang (OpenVR bindings); Windows needs MSVC build tools.
- Linux needs ALSA, PipeWire, Wayland/X11 and D-Bus development packages;
  eSpeak NG is a system package. See the README for distro install commands.
- CPAL's `pipewire` feature selects native PipeWire when available, then ALSA.
- `.cargo/config.toml` links with `rust-lld` and sets `+crt-static`:
  sherpa-onnx ships only static-CRT (`/MT`) libraries, so everything else must
  match.
- Run cargo at below-normal priority so VRChat doesn't lag:
  `cmd /c "start /belownormal /b /wait cargo build --release"` on Windows,
  `nice -n 10 cargo build --release` on Linux. Run `prek` at the same priority;
  hooks invoke cargo directly so they work on both systems.
- Models and eSpeak NG are downloaded at runtime into the data folder
  (`%LOCALAPPDATA%\poibox` or `$XDG_DATA_HOME/poibox`, defaulting to
  `~/.local/share/poibox`) by `poibox_setup`. Tests that need them are
  `#[ignore]`d: `cargo test --workspace -- --include-ignored`. The gitignored
  `models/` only holds the zipformer test wav for `poibox_stt`.

## Conventions

- Hard tabs (`rustfmt.toml`); dependencies only in `[workspace.dependencies]`.
- Conventional commits, checked by `cog verify`.
- prek hooks: whitespace, TOML, rumdl, rustfmt, Clippy `-D warnings`. Clippy
  may rewrite `Cargo.lock`; stage it again before retrying a commit.
