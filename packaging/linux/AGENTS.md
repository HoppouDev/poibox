# Linux packages

- Build the shipping Linux executable first (`scripts/build-gpu.py`), then use
  `appimage/build.py` or `flatpak/build.py`. Both package `dist/linux` and write
  versioned shipping files there. All intermediate files stay in
  `target/linux-packaging`. Neither helper copies previous package artifacts.
- `common.py` stages the executable, its shared-library closure, eSpeak NG
  library/data, client-only PipeWire modules/SPA plugins and pactl. Include
  license files. Graphics drivers, Vulkan and the running audio server remain
  supplied by the host/runtime. Python and build tools are not runtime dependencies.
- AppImage bundles the build host's glibc and invokes its matching loader with
  `--library-path`; do not export this glibc through LD_LIBRARY_PATH to host
  child processes. The pactl wrapper uses that loader too. Tool and type-2
  runtime downloads are hash-pinned; packaging uses extract-and-run without FUSE.
- `poibox` preserves every argument and exports `POIBOX_LAUNCHER` for AppImage
  startup registration. It points at APPIMAGE or the persistent extracted
  launcher, never a transient `/tmp/.mount_*` path or the glibc loader.
- Flatpak targets Freedesktop 26.08 (glibc 2.44), with GPU, desktop sockets,
  PulseAudio, native PipeWire, OSC/download network access and RTKit. Build it
  with native flatpak export tools; no SDK or flatpak-builder is needed.
  Builds from a newer glibc must first update/validate the runtime target.
  Keep X11 exposed alongside Wayland: arboard needs X11 clipboard fallback on
  compositors without its supported Wayland data-control protocols.
- Native SteamVR 2.18.4 rejects the sandbox PID namespace (initialization error
  124, failing property-container creation). The Flatpak first-run launcher
  disables hand-to-talk and the VR panel so recording is usable; existing
  settings are never overwritten. It does not grant host filesystem or host
  execution access to work around SteamVR. Use AppImage/native for VR integration.
- `python3 -m unittest discover -s packaging/linux -p 'test_*.py'` checks
  dependency parsing and launchers, including spaced paths, arguments and
  preserving existing settings. Validate desktop/AppStream metadata as well.
- Test bundles using a private `FLATPAK_USER_DIR` under target; never overwrite
  the user's Flatpak apps. GPU initialization, eSpeak phonemization, device
  enumeration and pactl info require no recording, playback or OSC messages.
