# poibox_setup

Downloads what poibox needs into the data folder
(`dirs::data_local_dir()/poibox`, e.g. `%LOCALAPPDATA%\poibox` on Windows or
`~/.local/share/poibox` on Linux).

- `Part`: Parakeet, Silero VAD, Kokoro and eSpeak NG, each with its URL,
  display size, install check and installer. `Paths` gives where each lives;
  the app passes those to `poibox_stt` and `poibox_tts`.
- `Paths::gpu` defaults to false. GPU mode selects separate FP16 Parakeet and
  full-precision Kokoro directories, URLs, hashes and displayed sizes; CPU
  models remain installed. Silero and eSpeak are shared between both modes.
  The FP16 archive has no GitHub digest; its SHA-256 was measured locally.
- GPU installation then writes atomic `*.q8.onnx` variants using `quantize.rs`:
  constant MatMul/Gemm weights become block-32 weight-only INT8 MatMulNBits;
  other operators retain their precision. Identity aliases are resolved and
  unreferenced floating-point weights are pruned. Metadata is preserved.
  Existing source downloads are converted without downloading again. Original
  files stay available as references; GPU installation requires all Q8 outputs.
  `prepares_downloaded_gpu_models` exercises this offline upgrade (ignored).
- `Installer::install_parts` queues a selected subset with two workers; the
  compatibility `install_missing` entry point requests all parts. A shared
  queue bounds active installations to two, deduplicates selected parts and
  rejects a second batch while one is active. Each failure is isolated.
  Callbacks are `Send + Sync`; worker locks cover state/queue updates only,
  never installation I/O.
  `Preparing` covers verification/install/conversion and counts as busy.
  Unit tests use barriers/channels to prove overlap, bounds, selection, failure
  isolation and retry without network downloads.
- Every download is checked against a pinned SHA-256 (`Part::sha256`) before
  it is used; the archive is unpacked to a `.partial` folder first and only
  renamed once the hash matches. Updating a URL means updating its hash.
- `ureq` has 15 s connect and 30 s read timeouts, so a stalled download fails
  instead of hanging.
- Archives (`.tar.bz2`) are streamed from `ureq` through `bzip2` into `tar`,
  unpacked into a `.partial` folder and renamed, so an interrupted download
  never looks installed.
- Windows eSpeak NG uses an MSI: `msiexec /a` (administrative install) unpacks it
  to a folder without admin rights. `TARGETDIR` is passed with `raw_arg`
  because msiexec wants the quotes around the value only.
- Linux uses the system `espeak-ng` package, checked by loading
  `libespeak-ng.so.1`. It has zero download size; attempting to install it
  reports the package requirement without downloading a Windows MSI.
- `installs_espeak` (13 MB, temp folder) and `installs_everything` (about
  630 MB, real data folder) are ignored tests.
