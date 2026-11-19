//! Settings saved between runs, as TOML in the user's config directory.

use std::path::PathBuf;

use poibox_fancify::Font;
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
	/// Microphone name; empty or missing picks the first available one.
	pub device: String,
	/// Send recognised text to the VRChat chatbox.
	pub chatbox: bool,
	/// Wait for a finished utterance before updating the chatbox and preview.
	pub wait_for_sentence: bool,
	/// Unicode font used for chatbox text and the transcript preview.
	pub font: Font,
	/// Only listen while the chosen hand is next to the head.
	pub hand_to_talk: bool,
	/// Use the left hand for hand-to-talk instead of the right.
	pub left_hand: bool,
	/// How close (cm) the chosen hand must be to the headset.
	pub hand_distance_cm: f32,
	/// Speak finished sentences aloud.
	pub speak: bool,
	/// Speaker name; empty or missing picks the first available one.
	pub output_device: String,
}

impl Default for Config {
	fn default() -> Self {
		Self {
			device: String::new(),
			chatbox: true,
			wait_for_sentence: true,
			font: Font::default(),
			hand_to_talk: true,
			left_hand: false,
			hand_distance_cm: 20.0,
			speak: false,
			output_device: String::new(),
		}
	}
}

impl Config {
	/// Loads saved settings, falling back to defaults if there are none or they don't parse.
	pub fn load() -> Self {
		let Some(path) = path() else {
			return Self::default();
		};
		match std::fs::read_to_string(&path) {
			Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
				tracing::warn!("ignoring unreadable config {}: {e}", path.display());
				Self::default()
			}),
			Err(_) => Self::default(),
		}
	}

	pub fn save(&self) {
		let Some(path) = path() else {
			return tracing::warn!("no config directory; settings not saved");
		};
		let result = toml::to_string(self)
			.map_err(|e| e.to_string())
			.and_then(|text| {
				std::fs::create_dir_all(path.parent().unwrap_or(&path))
					.map_err(|e| e.to_string())?;
				std::fs::write(&path, text).map_err(|e| e.to_string())
			});
		if let Err(e) = result {
			tracing::warn!("failed to save config {}: {e}", path.display());
		}
	}
}

fn path() -> Option<PathBuf> {
	Some(dirs::config_dir()?.join("poibox").join("config.toml"))
}

#[test]
fn round_trips_every_option_and_fills_missing_fields() {
	// Every field differs from its default, so a field that isn't saved fails.
	let config = Config {
		device: "Mic".into(),
		chatbox: false,
		wait_for_sentence: false,
		font: Font::Default,
		hand_to_talk: false,
		left_hand: true,
		hand_distance_cm: 30.0,
		speak: true,
		output_device: "Speaker".into(),
	};
	let text = toml::to_string(&config).unwrap();
	assert!(toml::from_str::<Config>(&text).unwrap() == config);
	assert!(text.lines().count() == 9, "{text}");
	let partial: Config = toml::from_str("hand_to_talk = false").unwrap();
	assert!(!partial.hand_to_talk);
	assert_eq!(partial.hand_distance_cm, 20.0);
	assert_eq!(partial.font, Font::Magic);
	assert!(partial.wait_for_sentence);
	let old: Config = toml::from_str(&text.replace("wait_for_sentence = false\n", "")).unwrap();
	assert!(
		old == Config {
			wait_for_sentence: true,
			..config.clone()
		}
	);
	for font in Font::ALL {
		let config = Config {
			font,
			..config.clone()
		};
		let text = toml::to_string(&config).unwrap();
		assert_eq!(toml::from_str::<Config>(&text).unwrap().font, font);
	}
	for removed in ["bold", "italic", "script", "monospace"] {
		let old = text.replace("font = \"default\"", &format!("font = \"{removed}\""));
		let restored: Config = toml::from_str(&old).unwrap();
		let expected = Config {
			font: Font::Magic,
			..config.clone()
		};
		assert!(restored == expected, "{removed}");
	}
}
