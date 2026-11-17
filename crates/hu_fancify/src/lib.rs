// "magic" font table from fancify-text 1.0.0 (fontData.py); same glyphs for upper and lower case.
const MAGIC: &str = "αႦƈԃҽϝɠԋιʝƙʅɱɳσρϙɾʂƚυʋɯxყȥ";

/// Normalize fancy Unicode to plain via unicode_font, then map letters to the magic font.
pub fn magic(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            let p = *unicode_font::try_as_plain(&c).unwrap_or(&c);
            if p.is_ascii_alphabetic() {
                MAGIC
                    .chars()
                    .nth((p.to_ascii_lowercase() as u8 - b'a') as usize)
                    .unwrap()
            } else {
                c
            }
        })
        .collect()
}

#[test]
fn converts() {
    assert_eq!(magic("Hi 𝐚!"), "ԋι α!");
}
