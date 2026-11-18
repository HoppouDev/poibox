//! Downloads the models and eSpeak NG that poibox needs into its data directory.

use std::fs;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};

const ASR: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const TTS: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models";
const ESPEAK: &str =
	"https://github.com/espeak-ng/espeak-ng/releases/download/1.52.0/espeak-ng.msi";
const PARAKEET: &str = "sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8";
const KOKORO: &str = "kokoro-int8-multi-lang-v1_0";

/// Where poibox keeps its downloads, e.g. `%LOCALAPPDATA%\poibox`.
pub fn data_dir() -> Option<PathBuf> {
	Some(dirs::data_local_dir()?.join("poibox"))
}

/// Locations of the installed parts inside a data directory.
#[derive(Clone, Debug)]
pub struct Paths {
	pub data: PathBuf,
}

impl Paths {
	pub fn new(data: PathBuf) -> Self {
		Self { data }
	}

	/// Parakeet; `silero_vad.onnx` sits next to it, where `poibox_stt` looks.
	pub fn speech(&self) -> PathBuf {
		self.data.join("models").join(PARAKEET)
	}

	pub fn voice(&self) -> PathBuf {
		self.data.join("models").join(KOKORO)
	}

	/// The folder holding `libespeak-ng.dll` and `espeak-ng-data`.
	pub fn espeak(&self) -> PathBuf {
		self.data.join("espeak-ng").join("eSpeak NG")
	}
}

/// One downloadable piece.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
	Speech,
	Vad,
	Voice,
	Espeak,
}

impl Part {
	pub const ALL: [Part; 4] = [Part::Speech, Part::Vad, Part::Voice, Part::Espeak];

	pub fn name(self) -> &'static str {
		match self {
			Part::Speech => "Speech recognition",
			Part::Vad => "Voice detection",
			Part::Voice => "Voice",
			Part::Espeak => "Pronunciation",
		}
	}

	pub fn description(self) -> &'static str {
		match self {
			Part::Speech => "NVIDIA Parakeet TDT 0.6B v2, English",
			Part::Vad => "Silero VAD, finds where sentences start and end",
			Part::Voice => "Kokoro, reads sentences aloud",
			Part::Espeak => "eSpeak NG, says words the voice doesn't know",
		}
	}

	/// Download size in MB, for display before downloading.
	pub fn size_mb(self) -> u32 {
		match self {
			Part::Speech => 482,
			Part::Vad => 1,
			Part::Voice => 132,
			Part::Espeak => 13,
		}
	}

	/// Needed to listen at all; the rest only for speaking aloud.
	pub fn for_listening(self) -> bool {
		matches!(self, Part::Speech | Part::Vad)
	}

	pub fn installed(self, paths: &Paths) -> bool {
		match self {
			Part::Speech => paths.speech().join("tokens.txt").is_file(),
			Part::Vad => paths.data.join("models/silero_vad.onnx").is_file(),
			Part::Voice => paths.voice().join("voices.bin").is_file(),
			Part::Espeak => paths.espeak().join("libespeak-ng.dll").is_file(),
		}
	}

	fn install(self, paths: &Paths, progress: &dyn Fn(f32)) -> anyhow::Result<()> {
		let models = paths.data.join("models");
		match self {
			Part::Speech => unpack(
				&format!("{ASR}/{PARAKEET}.tar.bz2"),
				&models,
				PARAKEET,
				progress,
			),
			Part::Vad => {
				let mut file = Vec::new();
				download(&format!("{ASR}/silero_vad.onnx"), progress)?.read_to_end(&mut file)?;
				fs::create_dir_all(&models)?;
				Ok(fs::write(models.join("silero_vad.onnx"), file)?)
			}
			Part::Voice => unpack(
				&format!("{TTS}/{KOKORO}.tar.bz2"),
				&models,
				KOKORO,
				progress,
			),
			Part::Espeak => install_espeak(&paths.data, progress),
		}
	}
}

/// What a part is doing, for the UI.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
	Missing,
	Queued,
	/// Fraction downloaded, 0 to 1.
	Downloading(f32),
	Installed,
	Failed(String),
}

/// Installs parts one after another on a background thread.
pub struct Installer {
	states: Arc<Mutex<Vec<(Part, State)>>>,
}

impl Installer {
	pub fn new(paths: &Paths) -> Self {
		let states = Part::ALL
			.map(|part| match part.installed(paths) {
				true => (part, State::Installed),
				false => (part, State::Missing),
			})
			.to_vec();
		Self {
			states: Arc::new(Mutex::new(states)),
		}
	}

	pub fn states(&self) -> Vec<(Part, State)> {
		self.states.lock().unwrap().clone()
	}

	pub fn state(&self, part: Part) -> State {
		let states = self.states.lock().unwrap();
		states
			.iter()
			.find(|(p, _)| *p == part)
			.map(|(_, s)| s.clone())
			.unwrap_or(State::Missing)
	}

	pub fn busy(&self) -> bool {
		self.states
			.lock()
			.unwrap()
			.iter()
			.any(|(_, s)| matches!(s, State::Queued | State::Downloading(_)))
	}

	/// Downloads every part that isn't installed; `changed` is called on progress.
	pub fn install_missing(&self, paths: &Paths, changed: impl Fn() + Send + 'static) {
		let todo: Vec<Part> = {
			let mut states = self.states.lock().unwrap();
			states
				.iter_mut()
				.filter(|(_, s)| matches!(s, State::Missing | State::Failed(_)))
				.map(|(p, s)| {
					*s = State::Queued;
					*p
				})
				.collect()
		};
		let (states, paths) = (self.states.clone(), paths.clone());
		std::thread::spawn(move || {
			let set = |part: Part, state: State| {
				if let Some(entry) = states.lock().unwrap().iter_mut().find(|(p, _)| *p == part) {
					entry.1 = state;
				}
				changed();
			};
			for part in todo {
				set(part, State::Downloading(0.0));
				let result = part.install(&paths, &|f| set(part, State::Downloading(f)));
				set(
					part,
					match result {
						Ok(()) => State::Installed,
						Err(e) => {
							tracing::error!("installing {}: {e:#}", part.name());
							State::Failed(format!("{e:#}"))
						}
					},
				);
			}
		});
	}
}

/// Body of `url`, reporting the fraction read so far.
fn download<'a>(url: &str, progress: &'a dyn Fn(f32)) -> anyhow::Result<impl Read + 'a> {
	let response = ureq::get(url)
		.call()
		.with_context(|| format!("downloading {url}"))?;
	let total = response
		.header("Content-Length")
		.and_then(|n| n.parse::<u64>().ok())
		.unwrap_or(0);
	Ok(Counted {
		inner: response.into_reader(),
		read: 0,
		total,
		last: 0.0,
		progress,
	})
}

struct Counted<'a, R> {
	inner: R,
	read: u64,
	total: u64,
	last: f32,
	progress: &'a dyn Fn(f32),
}

impl<R: Read> Read for Counted<'_, R> {
	fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
		let n = self.inner.read(buf)?;
		self.read += n as u64;
		if self.total > 0 {
			let fraction = self.read as f32 / self.total as f32;
			// Report in 0.5% steps so the UI isn't flooded.
			if fraction - self.last >= 0.005 || n == 0 {
				self.last = fraction;
				(self.progress)(fraction);
			}
		}
		Ok(n)
	}
}

/// Streams a `.tar.bz2` holding `name/` into `dir/name`, via a temporary
/// folder so a cancelled download never looks installed.
fn unpack(url: &str, dir: &Path, name: &str, progress: &dyn Fn(f32)) -> anyhow::Result<()> {
	let tmp = dir.join(format!(".{name}.partial"));
	let _ = fs::remove_dir_all(&tmp);
	fs::create_dir_all(&tmp)?;
	let body = download(url, progress)?;
	tar::Archive::new(bzip2::read::BzDecoder::new(body))
		.unpack(&tmp)
		.context("unpacking")?;
	let target = dir.join(name);
	let _ = fs::remove_dir_all(&target);
	fs::rename(tmp.join(name), &target)?;
	Ok(fs::remove_dir_all(&tmp)?)
}

/// eSpeak NG only ships an MSI; an administrative install (`msiexec /a`)
/// unpacks it to a folder without admin rights or touching the system.
fn install_espeak(data: &Path, progress: &dyn Fn(f32)) -> anyhow::Result<()> {
	// Windows Installer failed to open (1619) an MSI saved in the data folder
	// in testing, while one in the temp folder works.
	let nanos = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.unwrap_or_default()
		.as_nanos();
	let msi = std::env::temp_dir().join(format!("poibox-espeak-ng-{nanos}.msi"));
	let mut bytes = Vec::new();
	download(ESPEAK, progress)?.read_to_end(&mut bytes)?;
	fs::create_dir_all(data)?;
	fs::write(&msi, bytes)?;
	let tmp = data.join(".espeak-ng.partial");
	let _ = fs::remove_dir_all(&tmp);
	let status = Command::new("msiexec")
		.arg("/a")
		.arg(&msi)
		.arg("/qn")
		// msiexec wants the quotes around the value only, which `arg` can't produce.
		.raw_arg(format!("TARGETDIR=\"{}\"", tmp.display()))
		.status()
		.context("running msiexec")?;
	let _ = fs::remove_file(&msi);
	if !status.success() {
		bail!("msiexec failed ({status})");
	}
	let target = data.join("espeak-ng");
	let _ = fs::remove_dir_all(&target);
	fs::rename(&tmp, &target)?;
	// The administrative install leaves a copy of the MSI behind.
	let _ = fs::remove_file(target.join("espeak-ng.msi"));
	Ok(())
}

#[test]
#[ignore = "downloads about 13 MB"]
fn installs_espeak() {
	let data = std::env::temp_dir().join("poibox-setup-test");
	let _ = fs::remove_dir_all(&data);
	let paths = Paths::new(data.clone());
	Part::Espeak.install(&paths, &|_| {}).unwrap();
	Part::Vad.install(&paths, &|_| {}).unwrap();
	assert!(Part::Espeak.installed(&paths));
	assert!(Part::Vad.installed(&paths));
	fs::remove_dir_all(data).unwrap();
}

#[test]
#[ignore = "downloads about 630 MB into the real data folder"]
fn installs_everything() {
	let paths = Paths::new(data_dir().unwrap());
	let installer = Installer::new(&paths);
	installer.install_missing(&paths, || {});
	while installer.busy() {
		std::thread::sleep(std::time::Duration::from_millis(500));
	}
	for (part, state) in installer.states() {
		assert_eq!(state, State::Installed, "{}", part.name());
		assert!(part.installed(&paths), "{}", part.name());
	}
}
