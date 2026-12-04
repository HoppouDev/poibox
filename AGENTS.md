# poibox: notes for agents

Rust 2024 workspace for a Windows/Linux egui app: speech recognition for the VRChat chatbox (selectable Unicode fonts) and optional speech synthesis.
`README.md` is for users only; keep developer notes here and in each crate's `AGENTS.md`.

## Crates

Each crate has its own notes:

- [poibox](crates/poibox/AGENTS.md): the egui app, settings, wiring
- [poibox_stt](crates/poibox_stt/AGENTS.md): audio capture, VAD, Parakeet
- [poibox_tts](crates/poibox_tts/AGENTS.md): Kokoro voice, eSpeak NG fallback
- [poibox_osc](crates/poibox_osc/AGENTS.md): rate-limited chatbox sender
- [poibox_vr](crates/poibox_vr/AGENTS.md): SteamVR tracking, dashboard and startup
- [poibox_fancify](crates/poibox_fancify/AGENTS.md): Unicode font conversion
- [poibox_setup](crates/poibox_setup/AGENTS.md): downloads models and eSpeak NG

Jarvis (the assistant and its `jarvis_vr_capture` OpenXR layer) lives in its own public repository, `HoppouDev/jarvis` (checked out at `../jarvis`), with its own notes. poibox depends on its `main` branch over HTTPS, pinned by `Cargo.lock`, so building needs no GitHub credentials.
After pushing Jarvis, run `cargo update -p jarvis` here.
To try unpushed Jarvis changes, add a `[patch."https://github.com/HoppouDev/jarvis.git"]` entry pointing at `../jarvis` locally, without committing it.

## Build

- Needs CMake and Clang/libclang (OpenVR bindings); Windows needs MSVC build tools.
- Linux needs ALSA, PipeWire, Wayland/X11 and D-Bus development packages; eSpeak NG is a system package.
  See the README for distro install commands.
- CPAL's `pipewire` feature selects native PipeWire when available, then ALSA.
- `.cargo/config.toml` links with `rust-lld` and sets `+crt-static`: sherpa-onnx ships only static-CRT (`/MT`) libraries, so everything else must match.
- Run cargo at below-normal priority so VRChat doesn't lag: `cmd /c "start /belownormal /b /wait cargo build --release"` on Windows, `nice -n 10 cargo build --release` on Linux.
  Run `prek` at the same priority; hooks invoke cargo directly so they work on both systems.
- Models and eSpeak NG are downloaded at runtime into the data folder (`%LOCALAPPDATA%\poibox` or `$XDG_DATA_HOME/poibox`, defaulting to `~/.local/share/poibox`) by `poibox_setup`.
  Tests that need them are `#[ignore]`d: `cargo test --workspace -- --include-ignored`.
- Build helpers package shipping files in gitignored `dist/linux` or `dist/windows` through `src/poibox_build/distribution.py`.
  Only that platform folder is replaced after copies succeed, clearing stale GPU files on CPU builds.
  Cargo and native build caches remain in `target` (or `CARGO_TARGET_DIR`).
- Windows installers are built by `uv run poibox-build installer`; packaging and per-user installation rules are in [its notes](packaging/windows/AGENTS.md).
- Linux packaging modules are in `src/poibox_build`; assets stay under `packaging/linux/appimage` and `packaging/linux/flatpak`.
  Read [their notes](packaging/linux/AGENTS.md).
- `uv run poibox-build all [--gpu] [--jobs N]` drives both x64 platforms from Linux: native app, AppImage, Flatpak, Windows cross-build, then Inno Setup.
  CPU is the default; GPU selects the existing shared-runtime helpers.
  Run stages sequentially to avoid Cargo/cache races and dist replacement after packaging.
  CPU staging honors `CARGO_TARGET_DIR`; inherited native-library and target overrides are cleared.
  Stop at the first failed step.
- Packaging host tools (x64 Linux): Python 3.12+ and uv.
  Windows cross-builds need clang, llvm, lld, cmake, ninja, `rustup target add x86_64-pc-windows-msvc` and `cargo install --locked cargo-xwin`, which caches the MSVC CRT/SDK on first run.
  The installer needs Wine and `cabextract` (`xvfb-run` when headless), or Inno Setup 7 in a Visual Studio developer terminal on Windows.
  AppImage needs `desktop-file-validate`; Flatpak needs only `flatpak`.

## Conventions

- Rust uses hard tabs (`rustfmt.toml`); Rust dependencies belong only in `[workspace.dependencies]`.
  Python dependencies belong in `pyproject.toml`.
- Conventional commits, checked by `cog verify`.
- Python tools live in `src/poibox_build`; packaging assets stay in `packaging`.
  Use `uv sync --locked` and `uv run poibox-build --help`.
  Dependencies are locked in `uv.lock`; no Python dependencies are shipped with the Rust app.
- `uv run pytest` runs the offline suite.
  Run `uv run ruff check .`, `uv run ruff format --check .` and `uv run basedpyright` before commits.
  Strict basedpyright includes source and tests; annotate function boundaries and fix errors instead of adding broad ignores or a baseline.
- prek hooks: whitespace, TOML, rumdl, Ruff lint/format, strict basedpyright, pytest, rustfmt, Clippy `-D warnings`.
  Clippy may rewrite `Cargo.lock`; stage it again before retrying a commit.

## Optional GPU build

- The default sherpa dependency has no explicit linking features; upstream selects its CPU static libraries.
  The crate stays pinned with `=` to the GPU helper's native source version: 2.0.3's Rust result type requires JSON fields that 2.0.1's native library doesn't write, so every GPU transcript parsed as empty.
  Bump both together.
  App feature `gpu` selects shared linking instead, so static/shared are never enabled together.
- `uv run poibox-build gpu` downloads hash-pinned sherpa-onnx 2.0.1 source and applies `scripts/sherpa-onnx-gpu.patch`.
  It adds the WebGPU provider and uses ONNX Runtime's public plugin API, without private provider ABI dependencies.
  The official WebGPU 0.5.0 binary and its licenses come from pinned wheel artifacts; no Python package is installed or needed at app runtime.
- The GPU helper pins CPU ONNX Runtime 1.31.0 in the native patch, disables system runtime discovery, and bundles the WebGPU plugin beside its libraries.
  Older 1.28.2 requires serialized WebGPU operations and is unsafe for concurrent STT/VAD/TTS session use and destruction.
  Keep a concurrency-capable runtime.
  Linux uses Vulkan; Windows uses Direct3D 12.
  CUDA and ROCm aren't needed.
- Compute profiles select an explicit WebGPU adapter and disable ORT worker spinning.
  The native shim exports adapter count; the plugin profile controls `adapterIndex`, context ID and submission batch size.
  Rebuild native libraries after changing its exports before compiling/testing the GPU app.
- Fourier's decoder keeps `/Cast_2` on CPU beside its CPU Equal/CumSum consumers, eliminating a GPU upload/readback in the token-index path.
  This policy is scoped to Qwen3-ASR decoder sessions; Kokoro and other models are unaffected.
  A versioned full-cache graph shares Q8 weights and uses GPU output bindings to retain KV tensors between tokens.
  Original CPU and Q8 graphs are preserved.
- WebGPU forces Kokoro's `/decoder/generator/ups.1/ConvTranspose` onto CPU; its stride-6 GPU kernel produces severely clipped audio on AMD.
  Other operations remain eligible for GPU.
  The ignored TTS comparison test checks raw sample levels against the floating-point reference on CPU, before WAV clipping.
- Kokoro inputs are bounded to 128 phoneme codepoints per native call to bound activation sizes even for unpunctuated replies.
  Each waveform is released after streaming.
  The native TTS entry point catches C++ exceptions and returns failure rather than unwinding across Rust's FFI boundary.
- GPU Downloads converts constant MatMul/Gemm weights to block-32 INT8 `com.microsoft::MatMulNBits` locally, without Python.
  Other operators retain their original precision/provider eligibility.
  CPU INT8 exports use dynamic quantization operators unsupported by WebGPU and must not be used for GPU mode.
- The helper lowers its own priority and uses two jobs by default.
  Sources and artifacts stay in gitignored `target/gpu-native`.
  For later GPU Cargo builds/tests, set `SHERPA_ONNX_LIB_DIR` to the absolute path of `target/gpu-native/webgpu-install/lib` and enable `poibox/gpu`.
- Cargo prepends its profile directories to `LD_LIBRARY_PATH` when running tests; stale sherpa/ORT copies there can mask rebuilt libraries.
  The GPU helper refreshes both Cargo profiles before building, replacing files without truncating existing process mappings.
  After manual native changes, compile GPU tests with `--no-run --message-format=json`, then execute the test artifacts directly with `LD_LIBRARY_PATH` set to the rebuilt native directory.
  Confirm loaded sherpa/ORT paths with `ldd` before attributing GPU results.
- The app's Linux GPU build adds `$ORIGIN` to its runtime search path.
  The helper packages rebuilt native libraries beside the shipping executable even when Cargo considers the dependency up to date.
  Keep licenses together too.

## Windows cross-builds

- `uv run poibox-build windows [--gpu]` targets `x86_64-pc-windows-msvc` from Linux using cargo-xwin.
  Both variants default to two jobs and nice 10.
  The CPU build clears inherited `SHERPA_ONNX_LIB_DIR` to avoid Linux libraries.
- `src/poibox_build/windows_cross.py` reads cargo-xwin’s exported environment as data, never shell code.
  `windows-toolchain.cmake` wraps its generated SDK toolchain and forces Release `/MT` for OpenVR’s legacy CMake runtime policy.
  The hyphenated `CMAKE_TOOLCHAIN_FILE_<target>` takes priority over cargo-xwin’s underscored setting in cmake-rs.
  A content stamp invalidates only the Windows OpenVR cache when toolchain files change, since cmake-rs does not track them.
- The helper provides a local `PathCch.lib` import-library alias under `target/windows-cross/lib`; OpenVR’s pragma casing differs from the SDK on Linux.
  It adds that directory to `LIB`, leaving the SDK cache untouched.
- GPU cross-builds reuse the pinned source/patch and Windows wheel from `uv run poibox-build gpu --target x86_64-pc-windows-msvc`.
  Native caches live in `target/gpu-native/windows-x86_64`, separate from Linux GPU caches.
  Final DLLs and WebGPU licenses are copied beside the Windows executable.
  The plugin’s MSVC runtime imports require the x64 Visual C++ Redistributable.
- `uv run pytest` checks environment decoding, toolchain-cache invalidation and shipping-folder replacement without downloading or compiling.

## Speech regression benchmarks

- `uv run python -m tests.stt_benchmark dataset` downloads transcript-paired LibriSpeech recordings into `tests/dataset` (bulk files are gitignored).
- `uv run python -m tests.stt_benchmark run` compares historical CPU with current CPU/GPU through real private PipeWire capture and final speech synthesis.
  See [benchmark notes](tests/stt_benchmark/AGENTS.md) for scope and timings.
