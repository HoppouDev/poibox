//! Plays a random "poi" sample when that word is said on its own.

use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};

const EXTENSIONS: [&str; 5] = ["wav", "mp3", "ogg", "oga", "flac"];

/// Whether a finished utterance is just "poi", ignoring case and punctuation.
pub fn is_poi(text: &str) -> bool {
	text.trim_matches(|c: char| !c.is_alphanumeric())
		.eq_ignore_ascii_case("poi")
}

/// A random supported audio file directly inside `folder`, if any.
pub fn pick(folder: &Path) -> Option<PathBuf> {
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
fn recognizes_only_a_lone_poi() {
	for text in ["poi", "Poi.", " POI! ", "poi?"] {
		assert!(is_poi(text), "{text}");
	}
	for text in ["", "poi poi", "point", "say poi", "boy"] {
		assert!(!is_poi(text), "{text}");
	}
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
