# hoppou_utils

Tiny egui app: type text, get it in fancify-text's "magic" font, click **Copy**.
Fancy Unicode input (e.g. `𝐛𝐨𝐥𝐝`) is normalized to plain first via `unicode_font`.

- `crates/hu` — the egui app (`hoppou_utils` binary)
- `crates/hu_fancify` — text conversion

```text
cargo run --release
```
