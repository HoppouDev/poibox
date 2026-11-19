use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Font {
	Default,
	#[default]
	#[serde(
		alias = "bold",
		alias = "italic",
		alias = "script",
		alias = "monospace"
	)]
	Magic,
	Lookalike,
}

impl Font {
	pub const ALL: [Self; 3] = [Self::Default, Self::Magic, Self::Lookalike];

	pub fn name(self) -> &'static str {
		match self {
			Self::Default => "Default (no formatting)",
			Self::Magic => "Magic",
			Self::Lookalike => "Look-alike",
		}
	}

	pub fn apply(self, input: &str) -> String {
		match self {
			Self::Default => input.to_owned(),
			Self::Magic => magic(input),
			Self::Lookalike => input
				.chars()
				.map(|c| {
					let index = match c {
						'A'..='Z' => c as usize - 'A' as usize,
						'a'..='z' => 26 + c as usize - 'a' as usize,
						_ => return c,
					};
					LOOKALIKE.chars().nth(index).unwrap()
				})
				.collect(),
		}
	}
}

// Matches NotoSans-Regular outlines and advances in VRChat's bundled font.
const LOOKALIKE: &str = concat!("АВСDЕFGНІЈΚLМΝОРԚRЅТUVԜХҮΖ", "аbсԁеfɡһℹϳklmnорԛrѕtuvԝхуᴢ",);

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

#[test]
fn applies_each_font_and_preserves_unsupported_characters() {
	for (font, expected) in [
		(Font::Default, "Hi a! 12"),
		(Font::Magic, "ԋι α! 12"),
		(Font::Lookalike, "Нℹ а! 12"),
	] {
		assert_eq!(font.apply("Hi a! 12"), expected, "{font:?}");
		assert!(font.apply("café 👋\n").ends_with("é 👋\n"), "{font:?}");
		assert_eq!(font.apply("!?.,:; — 👋\n"), "!?.,:; — 👋\n", "{font:?}");
		assert_eq!(font.apply(""), "");
	}
	assert_eq!(Font::Default.apply("Hi 𝐚! café 👋"), "Hi 𝐚! café 👋");
}

#[test]
fn lookalike_replaces_35_letters_without_changing_case_or_length() {
	let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
	let output = Font::Lookalike.apply(alphabet);
	assert_eq!(
		output,
		"АВСDЕFGНІЈΚLМΝОРԚRЅТUVԜХҮΖаbсԁеfɡһℹϳklmnорԛrѕtuvԝхуᴢ"
	);
	assert_eq!(output.chars().count(), alphabet.len());
	let mut replaced = 0;
	for (original, mapped) in alphabet.chars().zip(output.chars()) {
		assert_eq!(original.is_uppercase(), mapped.is_uppercase());
		assert_eq!(original.is_lowercase(), mapped.is_lowercase());
		replaced += usize::from(original != mapped);
	}
	assert_eq!(replaced, 35);
	assert_eq!(Font::Lookalike.apply(&output), output);
}
