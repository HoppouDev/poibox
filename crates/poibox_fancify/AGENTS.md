# poibox_fancify

`Font::apply(text)` selects Default (unchanged input) or Magic. The enum
serializes as snake_case names. Its initial selection is Magic to preserve
existing configs and behavior; `Font::Default` is the unformatted option.
Removed styles (`bold`, `italic`, `script`, `monospace`) deserialize as Magic
so older saved selections don't invalidate the rest of the settings. Those
styles lacked glyph coverage in the installed VRChat client.

`magic(text)` maps ASCII letters (case-insensitive) to fancify-text's "magic"
font (`MAGIC` table). Fancy Unicode input such as `𝐛𝐨𝐥𝐝` is first turned back
into plain text with `unicode_font::try_as_plain`.
