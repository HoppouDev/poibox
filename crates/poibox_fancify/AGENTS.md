# poibox_fancify

`magic(text)` maps ASCII letters (case-insensitive) to fancify-text's "magic"
font (`MAGIC` table). Fancy Unicode input such as `𝐛𝐨𝐥𝐝` is first turned back
into plain text with `unicode_font::try_as_plain`.
