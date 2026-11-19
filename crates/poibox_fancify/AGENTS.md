# poibox_fancify

`Font::apply(text)` selects Default (unchanged input), Magic or Look-alike.
The enum serializes as snake_case names. Its initial selection is Magic to preserve
existing configs and behavior; `Font::Default` is the unformatted option.
Removed styles (`bold`, `italic`, `script`, `monospace`) deserialize as Magic
so older saved selections don't invalidate the rest of the settings. Those
styles lacked glyph coverage in the installed VRChat client.

Look-alike maps ASCII A-Z/a-z through `LOOKALIKE`, preserving case. Its 35
substitutions have identical decomposed outlines and advance widths to the
original letters in the installed client's `NotoSans-Regular` (Steam build
26715337), with identical rasterized pixels at 13, 18, 24 and 36 px. The `i`/`j`
alternatives are `ℹ`/`ϳ`; the Cyrillic versions differ when rasterized.
Other letters, digits, punctuation and non-ASCII input stay unchanged.
The unchanged letters are `DFGLRUV` and `bfklmnrtuv`; no exact match was found
for those in that font. Live rendering and other font/fallback choices may differ.

`magic(text)` maps ASCII letters (case-insensitive) to fancify-text's "magic"
font (`MAGIC` table). Fancy Unicode input such as `𝐛𝐨𝐥𝐝` is first turned back
into plain text with `unicode_font::try_as_plain`.
