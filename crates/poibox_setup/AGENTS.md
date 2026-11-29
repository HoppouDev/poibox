# poibox_setup

Downloads what poibox needs into the data folder
(`dirs::data_local_dir()/poibox`, e.g. `%LOCALAPPDATA%\poibox` on Windows or
`~/.local/share/poibox` on Linux).

- `Part`: selectable Fourier/Parakeet Ultra, Silero VAD, Kokoro and eSpeak NG,
  each with its URL, display size, install check and installer. `Paths` gives
  where each lives;
  the app passes those to `poibox_stt` and `poibox_tts`.
- `Paths::gpu` defaults to false. Fourier speech uses the same official CPU
  INT8 source bundle in both modes; GPU mode also prepares separate Q8
  encoder/decoder files and selects full-precision Kokoro separately.
  Silero and eSpeak are also shared. Fourier's Hugging Face export is pinned by
  revision and per-file SHA-256 in `fourier.rs`, including external weights,
  tokenizer and attribution README. Downloads stream into a partial directory;
  only a fully verified bundle is published. Installation requires every file.
- `SpeechModel` is the shared serialized model choice, default Fourier.
  `Paths::speech_model` selects model directories independently of `gpu`.
  Parakeet Ultra reuses its original CPU INT8 and GPU directories. CPU uses
  the pinned release archive; GPU uses the revision/hash-pinned FP32 files
  in `ultra.rs` and converts encoder/decoder/joiner to embedded Q8 models.
  Switching preserves both downloads and shared VAD/voice components.
- `ModelCache` leases one warm model to an engine worker at a time. Start waits
  off the UI thread for the previous worker; a different model/profile drops
  the old allocation before loading. Keys include canonical model paths, file
  lengths/modified times and provider file contents, so new temporary profile
  filenames reuse a model but changed weights/settings reload it. Failed loads
  release waiters. Streams and session callbacks never live in this cache.
- GPU installation writes `*.q8.onnx` variants using `quantize.rs`:
  Fourier dynamic INT8 MatMul chains are replaced with weight-only INT8, removing
  activation quantization and repacking dequantized constant weights. Its GPU
  graphs keep large initializers in `.onnx.data` sidecars to stay under protobuf's
  2 GB limit. The original Gather embedding remains quantized. Full-precision
  Kokoro constant MatMul/Gemm weights become block-32 weight-only INT8 MatMulNBits;
  other operators retain their precision. Identity aliases are resolved and
  unreferenced floating-point weights are pruned. Metadata is preserved.
  External FP32 initializers are resolved with checked offsets/lengths from
  files beside the model; escaping paths are rejected.
  Existing source downloads are converted without downloading again. Original
  files stay available as references; GPU installation requires all Q8 outputs.
  `prepares_downloaded_gpu_models` exercises this offline upgrade (ignored).
- `prepare_fourier_gpu_cache` derives `decoder.q8-cache-v2.onnx` from the Q8
  decoder, sharing its existing weight sidecar. It adds fixed-size ScatterND
  cache outputs and marks them with `poibox_full_kv_cache=1`; the original graph
  stays available for older app versions. Files publish through an atomic temp
  file. GPU installation and app startup prepare missing variants locally.
  The native decoder binds these cache outputs to GPU memory and reuses them as
  the next iteration's inputs, rather than copying the entire cache each token.
  V2 slices the last hidden state before vocabulary projection, producing only
  one logits row during prefill. The native first-token sampler accepts that
  row while preserving sampling and first-EOS fallback behavior.
  It also prepares `encoder.q8-features-v1.onnx`, sharing encoder weights and
  adding a scalar valid-prefix reduction with the native trim's 1e-6 threshold.
  Embeddings remain on GPU, including trailing zeros; decoder placeholders
  gather only the valid prefix, preserving silence and context-limit behavior.
- `prepare_kokoro_gpu_noise` derives `model.q8-noise-v1.onnx`, keeping original
  weights and random-node attributes. Each CPU RandomNormalLike receives a CPU
  zero template from activation shape metadata; activation values never need
  downloading just to create noise. The native patch pins templates to CPU;
  only shape dimensions cross from GPU.
  Installation and voice startup prepare the versioned graph atomically.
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
  renamed once the hash matches; a failed unpack or hash removes it. Updating
  a URL means updating its hash.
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
  2.6 GB, real data folder) are ignored tests. `installs_speech_model` downloads
  only speech; set `XDG_DATA_HOME` on Linux to
  isolate validation downloads from the app's data.
