//! Settings saved between runs, as TOML in the user's config directory.

use std::path::{Path, PathBuf};

use crate::{
	inference::{Device, deserialize_device},
	scheduling::GpuPriority,
};
use poibox_fancify::Font;
use poibox_setup::SpeechModel;
use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
	/// Recording device name; empty or missing picks the first available one.
	pub device: String,
	/// Speech recognizer; each model keeps its downloaded files.
	pub speech_model: SpeechModel,
	/// Manual recording gain in dB, reflected in the input meter.
	#[serde(deserialize_with = "deserialize_input_gain")]
	pub input_gain_db: f32,
	/// Send recognised text to the VRChat chatbox.
	pub chatbox: bool,
	/// Wait for a finished utterance before updating the chatbox and preview.
	pub wait_for_sentence: bool,
	/// With speech synthesis on, show each sentence in the chatbox as it starts playing.
	pub chatbox_per_sentence: bool,
	/// Seconds after spoken text ends within which the next utterance is appended.
	pub chatbox_join_seconds: f32,
	/// Compute adapter shared by recognition, VAD and synthesis.
	#[serde(alias = "gpu_acceleration", deserialize_with = "deserialize_device")]
	pub compute_device: Device,
	/// Linux CPU niceness; Windows maps 0, 1..14 and 15..19 to normal, below-normal and idle.
	pub cpu_niceness: i32,
	/// GPU scheduling class on Windows, submission batch size on every platform.
	pub gpu_priority: GpuPriority,
	/// Offer poibox as an interactive SteamVR dashboard tab when SteamVR is running.
	pub steamvr_panel: bool,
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
	/// Stable Kokoro voice code, shared by CPU and GPU synthesis.
	pub tts_voice: String,
	/// Route speech into a virtual recording device for VRChat.
	pub voice_to_vrchat: bool,
	/// Monitor VRChat speech through the selected playback device.
	pub monitor_voice: bool,
	/// Playback device name; empty or missing picks the first available one.
	pub output_device: String,
	/// Folder of "poi" samples played instead of speaking a lone "poi"; empty disables it.
	pub poi_sound_folder: String,
	/// Answer spoken sentences starting with "Jarvis" or "Hey Jarvis". Jarvis's own
	/// settings live in `jarvis.toml`, on its panel's settings page.
	pub jarvis: bool,
	/// Kokoro voice for Jarvis's answers; empty uses the speech voice.
	pub jarvis_voice: String,
}

impl Default for Config {
	fn default() -> Self {
		Self {
			device: String::new(),
			speech_model: SpeechModel::default(),
			input_gain_db: 0.0,
			chatbox: true,
			wait_for_sentence: true,
			chatbox_per_sentence: true,
			chatbox_join_seconds: 3.0,
			// GPU builds start on the high-performance adapter; `App::poll` falls back to CPU without one.
			compute_device: if crate::inference::GPU_SUPPORTED {
				Device::Gpu(0)
			} else {
				Device::Cpu
			},
			cpu_niceness: 19,
			gpu_priority: GpuPriority::Low,
			steamvr_panel: true,
			font: Font::default(),
			hand_to_talk: true,
			left_hand: false,
			hand_distance_cm: 20.0,
			speak: false,
			tts_voice: poibox_tts::DEFAULT_VOICE.into(),
			voice_to_vrchat: false,
			monitor_voice: false,
			output_device: String::new(),
			poi_sound_folder: String::new(),
			jarvis: false,
			jarvis_voice: "af_jessica".into(),
		}
	}
}

impl Config {
	/// Loads saved settings, falling back to defaults if there are none or they don't parse.
	pub fn load() -> Self {
		path().map_or_else(Self::default, |path| Self::load_at(&path))
	}

	fn load_at(path: &Path) -> Self {
		let Ok(text) = std::fs::read_to_string(path) else {
			return Self::default();
		};
		toml::from_str(&text).unwrap_or_else(|e| {
			// Kept aside, so the next save neither overwrites nor is blocked by it.
			let kept = path.with_added_extension("unreadable");
			match std::fs::rename(path, &kept) {
				Ok(()) => tracing::warn!(
					"unreadable config {} moved to {}: {e}",
					path.display(),
					kept.display()
				),
				Err(error) => {
					tracing::warn!(
						"ignoring unreadable config {}: {e}; {error}",
						path.display()
					)
				}
			}
			Self::default()
		})
	}

	pub fn save(&self) {
		let Some(path) = path() else {
			return tracing::warn!("no config directory; settings not saved");
		};
		self.save_at(&path);
	}

	fn save_at(&self, path: &Path) {
		if let Err(error) = migrate_jarvis_at(path) {
			return tracing::warn!("preserving legacy Jarvis settings: {error:#}");
		}
		let result = (|| -> anyhow::Result<()> {
			let text = toml::to_string(self)?;
			let dir = path.parent().unwrap_or(path);
			std::fs::create_dir_all(dir)?;
			// Written beside and renamed, so an interrupted save never truncates settings.
			let mut file = tempfile::Builder::new()
				.prefix(".config-")
				.tempfile_in(dir)?;
			std::io::Write::write_all(&mut file, text.as_bytes())?;
			file.as_file().sync_all()?;
			file.persist(path)?;
			Ok(())
		})();
		if let Err(e) = result {
			tracing::warn!("failed to save config {}: {e:#}", path.display());
		}
	}
}

/// Move the old host settings before the panel loads or the host overwrites its config.
pub(super) fn migrate_jarvis() -> anyhow::Result<()> {
	let path = path().ok_or_else(|| anyhow::anyhow!("No configuration folder available"))?;
	migrate_jarvis_at(&path)
}

fn migrate_jarvis_at(config: &Path) -> anyhow::Result<()> {
	let target = config.with_file_name("jarvis.toml");
	if target.try_exists()? {
		return Ok(());
	}
	let text = match std::fs::read_to_string(config) {
		Ok(text) => text,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
		Err(error) => return Err(error.into()),
	};
	let legacy: toml::Table = toml::from_str(&text)?;
	let mut migrated = toml::Table::new();
	for (old, new) in [
		("jarvis_base_url", "base_url"),
		("jarvis_model", "model"),
		("jarvis_nitro", "nitro"),
		("jarvis_web_search", "web_search"),
		("jarvis_fetch_pages", "fetch_pages"),
		("jarvis_osc_tools", "osc_tools"),
		("jarvis_memory", "memory"),
		("jarvis_vr_view", "screenshot"),
	] {
		if let Some(value) = legacy.get(old) {
			migrated.insert(new.into(), value.clone());
		}
	}
	if migrated.is_empty() {
		return Ok(());
	}
	// Older poibox enabled memory by default, including for partial configs.
	migrated
		.entry("memory")
		.or_insert(toml::Value::Boolean(true));
	let settings: jarvis::Settings = toml::Value::Table(migrated).try_into()?;
	let partial = tempfile::NamedTempFile::new_in(config.parent().unwrap())?;
	std::fs::write(partial.path(), toml::to_string(&settings)?)?;
	match partial.persist_noclobber(target) {
		Ok(_) => Ok(()),
		Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
		Err(error) => Err(error.error.into()),
	}
}

#[test]
fn migrates_legacy_jarvis_preferences_without_replacing_panel_settings() {
	let dir = tempfile::tempdir().unwrap();
	let config = dir.path().join("config.toml");
	let original = "device = 'Saved device'\njarvis_base_url = 'http://localhost:8080/v1'\njarvis_model = 'local'\njarvis_nitro = false\njarvis_web_search = false\njarvis_fetch_pages = false\njarvis_osc_tools = false\njarvis_memory = false\njarvis_vr_view = true\n";
	std::fs::write(&config, original).unwrap();
	migrate_jarvis_at(&config).unwrap();
	let target = dir.path().join("jarvis.toml");
	let text = std::fs::read_to_string(&target).unwrap();
	let settings: jarvis::Settings = toml::from_str(&text).unwrap();
	assert_eq!(settings.base_url, "http://localhost:8080/v1");
	assert_eq!(settings.model, "local");
	assert!(!settings.nitro && !settings.web_search && !settings.fetch_pages);
	assert!(!settings.osc_tools && !settings.memory);
	assert!(settings.screenshot);
	assert!(!text.contains("key"));
	assert_eq!(std::fs::read_to_string(&config).unwrap(), original);
	std::fs::write(&target, "model = 'already selected'\n").unwrap();
	migrate_jarvis_at(&config).unwrap();
	assert_eq!(
		std::fs::read_to_string(&target).unwrap(),
		"model = 'already selected'\n"
	);
}

#[test]
fn jarvis_migration_leaves_new_installs_and_failed_migrations_untouched() {
	let dir = tempfile::tempdir().unwrap();
	let config = dir.path().join("config.toml");
	let target = dir.path().join("jarvis.toml");
	migrate_jarvis_at(&config).unwrap();
	assert!(!target.exists());
	std::fs::write(&config, "device = 'Saved device'").unwrap();
	migrate_jarvis_at(&config).unwrap();
	assert!(!target.exists());
	std::fs::write(&config, "jarvis_memory = 'invalid'").unwrap();
	assert!(migrate_jarvis_at(&config).is_err());
	assert!(!target.exists());
	assert_eq!(
		std::fs::read_to_string(&config).unwrap(),
		"jarvis_memory = 'invalid'"
	);
	std::fs::write(&config, "jarvis_model = 'local'").unwrap();
	migrate_jarvis_at(&config).unwrap();
	let settings: jarvis::Settings =
		toml::from_str(&std::fs::read_to_string(target).unwrap()).unwrap();
	assert!(settings.memory);
}

fn path() -> Option<PathBuf> {
	Some(dirs::config_dir()?.join("poibox").join("config.toml"))
}

fn deserialize_input_gain<'de, D: serde::Deserializer<'de>>(
	deserializer: D,
) -> Result<f32, D::Error> {
	let db = f32::deserialize(deserializer)?;
	Ok(if db.is_finite() {
		db.clamp(poibox_stt::MIN_INPUT_GAIN_DB, poibox_stt::MAX_INPUT_GAIN_DB)
	} else {
		0.0
	})
}

#[test]
fn saved_gain_is_finite_and_bounded_without_resetting_other_settings() {
	for (value, expected) in [
		("nan", 0.0),
		("inf", 0.0),
		("-100.0", -20.0),
		("100.0", 30.0),
	] {
		let config: Config =
			toml::from_str(&format!("device = 'Saved device'\ninput_gain_db = {value}")).unwrap();
		assert_eq!(config.device, "Saved device");
		assert_eq!(config.input_gain_db, expected);
	}
}

#[test]
fn legacy_manual_gain_is_preserved_and_automatic_gain_is_ignored() {
	let config: Config = toml::from_str("device = 'Saved recording device'\nchatbox = false\ninput_gain_db = 12.0\nauto_input_gain = true\n").unwrap();
	assert_eq!(config.device, "Saved recording device");
	assert!(!config.chatbox);
	assert_eq!(config.input_gain_db, 12.0);
	let saved = toml::to_string(&config).unwrap();
	assert!(!saved.contains("auto_input_gain"));
}

#[test]
fn round_trips_every_option_and_fills_missing_fields() {
	// Every field differs from its default, so a field that isn't saved fails.
	let config = Config {
		device: "Recording device".into(),
		speech_model: SpeechModel::ParakeetUltra,
		input_gain_db: 12.0,
		chatbox: false,
		wait_for_sentence: false,
		chatbox_per_sentence: false,
		chatbox_join_seconds: 5.0,
		compute_device: Device::Gpu(1),
		cpu_niceness: 0,
		gpu_priority: GpuPriority::Normal,
		steamvr_panel: false,
		font: Font::Default,
		hand_to_talk: false,
		left_hand: true,
		hand_distance_cm: 30.0,
		speak: true,
		tts_voice: "am_adam".into(),
		voice_to_vrchat: true,
		monitor_voice: true,
		output_device: "Playback device".into(),
		poi_sound_folder: "/poi sounds".into(),
		jarvis: true,
		jarvis_voice: "bm_lewis".into(),
	};
	let text = toml::to_string(&config).unwrap();
	assert!(toml::from_str::<Config>(&text).unwrap() == config);
	let partial: Config = toml::from_str("hand_to_talk = false").unwrap();
	assert!(!partial.hand_to_talk);
	assert_eq!(partial.speech_model, SpeechModel::Fourier);
	assert_eq!(partial.input_gain_db, 0.0);
	assert_eq!(partial.hand_distance_cm, 20.0);
	assert_eq!(partial.font, Font::Magic);
	assert!(partial.wait_for_sentence);
	assert_eq!(
		partial.compute_device.is_gpu(),
		crate::inference::GPU_SUPPORTED
	);
	assert_eq!(partial.cpu_niceness, 19);
	assert_eq!(partial.gpu_priority, GpuPriority::Low);
	assert!(partial.steamvr_panel);
	assert!(!partial.voice_to_vrchat);
	assert!(!partial.monitor_voice);
	assert_eq!(partial.tts_voice, poibox_tts::DEFAULT_VOICE);
	let old: Config = toml::from_str(&text.replace("wait_for_sentence = false\n", "")).unwrap();
	assert!(
		old == Config {
			wait_for_sentence: true,
			..config.clone()
		}
	);
	for speech_model in SpeechModel::ALL {
		let selected = Config {
			speech_model,
			..config.clone()
		};
		let saved = toml::to_string(&selected).unwrap();
		assert_eq!(
			toml::from_str::<Config>(&saved).unwrap().speech_model,
			speech_model
		);
	}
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

#[test]
fn preserves_legacy_compute_selection() {
	for enabled in [false, true] {
		let config: Config = toml::from_str(&format!("gpu_acceleration = {enabled}")).unwrap();
		assert_eq!(
			config.compute_device,
			if enabled { Device::Gpu(0) } else { Device::Cpu }
		);
		let saved = toml::to_string(&config).unwrap();
		assert!(!saved.contains("gpu_acceleration"));
		assert_eq!(
			toml::from_str::<Config>(&saved).unwrap().compute_device,
			config.compute_device
		);
	}
}

#[test]
fn unreadable_configs_are_kept_aside_and_saves_replace_the_file_whole() {
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().join("config.toml");
	let saved = Config {
		device: "Saved device".into(),
		..Config::default()
	};
	saved.save_at(&path);
	assert!(Config::load_at(&path) == saved);
	for broken in ["hand_distance_cm = 'twenty'\n", "device = \n"] {
		std::fs::write(&path, broken).unwrap();
		assert!(Config::load_at(&path) == Config::default());
		let kept = path.with_added_extension("unreadable");
		assert_eq!(std::fs::read_to_string(&kept).unwrap(), broken);
		saved.save_at(&path);
		assert!(Config::load_at(&path) == saved);
		std::fs::remove_file(kept).unwrap();
	}
	let names: Vec<_> = std::fs::read_dir(dir.path())
		.unwrap()
		.map(|entry| entry.unwrap().file_name())
		.collect();
	assert_eq!(names, ["config.toml"]);
}
