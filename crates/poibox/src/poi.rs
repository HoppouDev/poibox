//! Plays a random "poi" sample wherever that word is said, between spoken words.

use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};

const EXTENSIONS: [&str; 5] = ["wav", "mp3", "ogg", "oga", "flac"];

/// One part of a final, in speaking order.
#[derive(Debug, PartialEq)]
pub enum Piece {
	Speech(String),
	/// A sample file and the word it replaces, punctuation included, for captions.
	Sound(PathBuf, String),
}

/// Splits `text` at each "poi" word (ignoring case and punctuation), giving every
/// one its own random sample from `folder`. Without samples it is all speech.
pub fn pieces(text: &str, folder: &Path) -> Vec<Piece> {
	let mut pieces = Vec::new();
	let mut speech = String::new();
	for word in text.split_whitespace() {
		if let Some(sound) = is_poi(word).then(|| pick(folder)).flatten() {
			if !speech.is_empty() {
				pieces.push(Piece::Speech(std::mem::take(&mut speech)));
			}
			pieces.push(Piece::Sound(sound, word.to_owned()));
		} else {
			if !speech.is_empty() {
				speech.push(' ');
			}
			speech.push_str(word);
		}
	}
	if !speech.is_empty() {
		pieces.push(Piece::Speech(speech));
	}
	pieces
}

fn is_poi(word: &str) -> bool {
	word.trim_matches(|c: char| !c.is_alphanumeric())
		.eq_ignore_ascii_case("poi")
}

/// A random supported audio file directly inside `folder`, if any.
fn pick(folder: &Path) -> Option<PathBuf> {
	let files: Vec<_> = std::fs::read_dir(folder)
		.ok()?
		.filter_map(|entry| Some(entry.ok()?.path()))
		.filter(|path| {
			path.is_file()
				&& path
					.extension()
					.and_then(|e| e.to_str())
					.is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
		})
		.collect();
	// RandomState is randomly seeded per instance; no RNG dependency needed.
	let random = std::collections::hash_map::RandomState::new()
		.build_hasher()
		.finish();
	files
		.get((random % files.len().max(1) as u64) as usize)
		.cloned()
}

#[test]
fn recognizes_poi_words_ignoring_case_and_punctuation() {
	for text in ["poi", "Poi.", "POI!", "poi?", "(poi),"] {
		assert!(is_poi(text), "{text}");
	}
	for text in ["", "point", "poi-poi", "boy"] {
		assert!(!is_poi(text), "{text}");
	}
}

#[test]
fn sounds_replace_poi_words_in_place() {
	let folder = tempfile::tempdir().unwrap();
	let speech = |text: &str| Piece::Speech(text.into());
	assert_eq!(
		pieces("Hello, poi, how are you?", folder.path()),
		[speech("Hello, poi, how are you?")],
		"no samples: everything is spoken"
	);
	let sound = folder.path().join("poi.OGG");
	std::fs::write(&sound, "").unwrap();
	let poi = |word: &str| Piece::Sound(sound.clone(), word.into());
	assert_eq!(
		pieces("Hello, Poi, how  are you? poi poi.", folder.path()),
		[
			speech("Hello,"),
			poi("Poi,"),
			speech("how are you?"),
			poi("poi"),
			poi("poi."),
		]
	);
	assert_eq!(pieces(" POI! ", folder.path()), [poi("POI!")]);
	assert_eq!(pieces("say point", folder.path()), [speech("say point")]);
	assert!(pieces("", folder.path()).is_empty());
}

#[test]
fn picks_only_supported_audio_files() {
	let folder = tempfile::tempdir().unwrap();
	assert_eq!(pick(folder.path()), None);
	std::fs::write(folder.path().join("notes.txt"), "").unwrap();
	std::fs::create_dir(folder.path().join("nested.wav")).unwrap();
	assert_eq!(pick(folder.path()), None);
	let sound = folder.path().join("poi.OGG");
	std::fs::write(&sound, "").unwrap();
	assert_eq!(pick(folder.path()), Some(sound));
	assert_eq!(pick(&folder.path().join("missing")), None);
}
