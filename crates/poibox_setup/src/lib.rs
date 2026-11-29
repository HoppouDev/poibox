//! Downloads the models and eSpeak NG that poibox needs into its data directory.

mod fourier;
mod gpu_cache;
mod gpu_features;
mod gpu_noise;
mod model_cache;
mod quantize;
mod ultra;

pub fn prepare_fourier_gpu_cache(dir: &Path) -> anyhow::Result<()> {
	gpu_cache::prepare(dir)?;
	gpu_features::prepare(dir)
}
pub use gpu_noise::prepare as prepare_kokoro_gpu_noise;
pub use model_cache::{CachedModel, ModelCache};

use std::collections::VecDeque;
use std::fs;
use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use sha2::{Digest, Sha256};

const ASR: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models";
const TTS: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models";
const ESPEAK: &str =
	"https://github.com/espeak-ng/espeak-ng/releases/download/1.52.0/espeak-ng.msi";
const PARAKEET: &str = "sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8";
const PARAKEET_GPU: &str = "sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra";
const FOURIER: &str = "oruk-fourier-2b-sherpa-int8";
const KOKORO: &str = "kokoro-int8-multi-lang-v1_0";
const KOKORO_GPU: &str = "kokoro-multi-lang-v1_0";

/// Downloads live under `%LOCALAPPDATA%\poibox` or `~/.local/share/poibox`.
pub fn data_dir() -> Option<PathBuf> {
	Some(dirs::data_local_dir()?.join("poibox"))
}

/// Speech recognizer selected independently of the compute device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeechModel {
	#[default]
	Fourier,
	ParakeetUltra,
}

impl SpeechModel {
	pub const ALL: [Self; 2] = [Self::Fourier, Self::ParakeetUltra];

	pub fn name(self) -> &'static str {
		match self {
			Self::Fourier => "Fourier 2B",
			Self::ParakeetUltra => "Parakeet Ultra 0.6B",
		}
	}

	pub fn description(self) -> &'static str {
		match self {
			Self::Fourier => "Oruk Fourier 2B, English, CC BY-NC 4.0",
			Self::ParakeetUltra => "Moondream Parakeet Ultra 0.6B, multilingual, CC BY 4.0",
		}
	}
}

/// Locations of the installed parts inside a data directory.
#[derive(Clone, Debug)]
pub struct Paths {
	pub data: PathBuf,
	pub gpu: bool,
	pub speech_model: SpeechModel,
}

impl Paths {
	pub fn new(data: PathBuf) -> Self {
		Self {
			data,
			gpu: false,
			speech_model: SpeechModel::default(),
		}
	}

	/// Selected speech model; `silero_vad.onnx` sits next to it, where `poibox_stt` looks.
	pub fn speech(&self) -> PathBuf {
		self.data.join("models").join(match self.speech_model {
			SpeechModel::Fourier => FOURIER,
			SpeechModel::ParakeetUltra if self.gpu => PARAKEET_GPU,
			SpeechModel::ParakeetUltra => PARAKEET,
		})
	}

	pub fn voice(&self) -> PathBuf {
		self.data
			.join("models")
			.join(if self.gpu { KOKORO_GPU } else { KOKORO })
	}

	/// The Windows eSpeak folder; Linux uses the system library and data instead.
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
			Part::Vad => "Voice activity detection",
			Part::Voice => "Speech synthesis",
			Part::Espeak => "Pronunciation",
		}
	}

	pub fn description(self, paths: &Paths) -> &'static str {
		match self {
			Part::Speech => paths.speech_model.description(),
			Part::Vad => "Silero VAD, detects speech boundaries",
			Part::Voice => "Kokoro, generates synthesized speech",
			Part::Espeak if cfg!(target_os = "linux") => {
				"eSpeak NG, provided by the espeak-ng system package"
			}
			Part::Espeak => "eSpeak NG, generates pronunciations for unlisted words",
		}
	}

	/// Download size in MB, for display before downloading.
	pub fn size_mb(self, paths: &Paths) -> u32 {
		match self {
			Part::Speech if paths.speech_model == SpeechModel::Fourier => fourier::size_mb(),
			Part::Speech if paths.gpu => ultra::size_mb(),
			Part::Speech => 488,
			Part::Voice if paths.gpu => 350,
			Part::Vad => 1,
			Part::Voice => 132,
			Part::Espeak if cfg!(target_os = "linux") => 0,
			Part::Espeak => 13,
		}
	}

	/// Needed to listen at all; the rest only for speaking aloud.
	pub fn for_listening(self) -> bool {
		matches!(self, Part::Speech | Part::Vad)
	}

	pub fn installed(self, paths: &Paths) -> bool {
		match self {
			Part::Speech if paths.speech_model == SpeechModel::Fourier => {
				fourier::installed(&paths.speech())
					&& (!paths.gpu
						|| self.gpu_sources(paths).iter().all(|(_, output)| {
							output.is_file() && output.with_added_extension("data").is_file()
						}))
			}
			Part::Speech => {
				paths.speech().join("tokens.txt").is_file()
					&& ["encoder", "decoder", "joiner"].iter().all(|name| {
						paths
							.speech()
							.join(format!(
								"{name}.{}.onnx",
								if paths.gpu { "q8" } else { "int8" }
							))
							.is_file()
					})
			}
			Part::Voice if paths.gpu => {
				paths.voice().join("model.q8.onnx").is_file()
					&& paths.voice().join("voices.bin").is_file()
			}
			Part::Vad => paths.data.join("models/silero_vad.onnx").is_file(),
			Part::Voice => paths.voice().join("voices.bin").is_file(),
			#[cfg(windows)]
			Part::Espeak => paths.espeak().join("libespeak-ng.dll").is_file(),
			#[cfg(target_os = "linux")]
			Part::Espeak => {
				// SAFETY: load the system eSpeak NG library without calling into it.
				unsafe { libloading::Library::new("libespeak-ng.so.1") }.is_ok()
			}
		}
	}

	fn url(self, paths: &Paths) -> String {
		match self {
			Part::Speech if paths.speech_model == SpeechModel::Fourier || paths.gpu => {
				unreachable!("speech model uses pinned individual files")
			}
			Part::Speech => format!("{ASR}/{PARAKEET}.tar.bz2"),
			Part::Voice if paths.gpu => format!("{TTS}/{KOKORO_GPU}.tar.bz2"),
			Part::Vad => format!("{ASR}/silero_vad.onnx"),
			Part::Voice => format!("{TTS}/{KOKORO}.tar.bz2"),
			Part::Espeak => ESPEAK.to_owned(),
		}
	}

	/// SHA-256 of the download, checked before anything from it is used.
	/// GitHub asset digests where available; eSpeak was hashed locally.
	fn sha256(self, paths: &Paths) -> &'static str {
		match self {
			Part::Speech if paths.speech_model == SpeechModel::Fourier || paths.gpu => {
				unreachable!("speech model verifies each file separately")
			}
			Part::Speech => "d216b71d7f628b3f2f2a20ee7ead39ff0b075984959eb4bf6ddf8dc8da737c09",
			Part::Voice if paths.gpu => {
				"60703707bc05ccd48d60e1eb723f38b07d6e474795a0b6a588d7220400e0f7a4"
			}
			Part::Vad => "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
			Part::Voice => "72c347230107ef8a31098ec4d468a605244beef5f1ed00db97efa13518800653",
			Part::Espeak => "7f673c709ea5dd579d3b5ebb98688cc575328a6ab7438d2bc405b88cedaeafb9",
		}
	}

	fn install(self, paths: &Paths, progress: &dyn Fn(State)) -> anyhow::Result<()> {
		#[cfg(target_os = "linux")]
		if self == Part::Espeak {
			if self.installed(paths) {
				return Ok(());
			}
			bail!("Install the espeak-ng package with your package manager, then try again");
		}
		if self == Part::Speech && paths.speech_model == SpeechModel::Fourier {
			if !fourier::installed(&paths.speech()) {
				fourier::install(&paths.speech(), progress)?;
			}
			if paths.gpu {
				progress(State::Preparing);
				self.prepare_gpu(paths)?;
			}
			return Ok(());
		}
		if self == Part::Speech && paths.gpu {
			if !paths.speech().join("tokens.txt").is_file()
				|| !paths.speech().join("encoder.weights").is_file()
				|| !self
					.gpu_sources(paths)
					.iter()
					.all(|(source, _)| source.is_file())
			{
				ultra::install(&paths.speech(), progress)?;
			}
			progress(State::Preparing);
			return self.prepare_gpu(paths);
		}
		// Reuse full-precision Kokoro downloads, including interrupted conversions.
		if self == Part::Voice
			&& paths.gpu
			&& paths.voice().join("voices.bin").is_file()
			&& self
				.gpu_sources(paths)
				.iter()
				.all(|(source, _)| source.is_file())
		{
			progress(State::Preparing);
			return self.prepare_gpu(paths);
		}
		let models = paths.data.join("models");
		let downloading = |f| {
			progress(if f >= 1.0 {
				State::Preparing
			} else {
				State::Downloading(f)
			})
		};
		let body = download(&self.url(paths), self.sha256(paths), &downloading)?;
		match self {
			Part::Voice if paths.gpu => {
				unpack(body, &models, KOKORO_GPU)?;
				progress(State::Preparing);
				self.prepare_gpu(paths)
			}
			Part::Speech => unpack(body, &models, PARAKEET),
			Part::Voice => unpack(body, &models, KOKORO),
			Part::Vad => {
				let bytes = body.into_bytes()?;
				fs::create_dir_all(&models)?;
				// Written beside and renamed, so a cut-off write never looks installed.
				let partial = models.join("silero_vad.onnx.partial");
				fs::write(&partial, bytes)?;
				Ok(fs::rename(partial, models.join("silero_vad.onnx"))?)
			}
			#[cfg(windows)]
			Part::Espeak => install_espeak(&paths.data, &body.into_bytes()?),
			#[cfg(target_os = "linux")]
			Part::Espeak => unreachable!("system eSpeak NG is checked before downloading"),
		}
	}

	fn gpu_sources(self, paths: &Paths) -> Vec<(PathBuf, PathBuf)> {
		match self {
			Part::Speech if paths.speech_model == SpeechModel::Fourier => ["encoder", "decoder"]
				.into_iter()
				.map(|name| {
					(
						paths.speech().join(format!("{name}.int8.onnx")),
						paths.speech().join(format!("{name}.q8.onnx")),
					)
				})
				.collect(),
			Part::Speech => ["encoder", "decoder", "joiner"]
				.into_iter()
				.map(|name| {
					(
						paths.speech().join(format!("{name}.onnx")),
						paths.speech().join(format!("{name}.q8.onnx")),
					)
				})
				.collect(),
			Part::Voice => vec![(
				paths.voice().join("model.onnx"),
				paths.voice().join("model.q8.onnx"),
			)],
			_ => Vec::new(),
		}
	}

	fn prepare_gpu(self, paths: &Paths) -> anyhow::Result<()> {
		let external = self == Part::Speech && paths.speech_model == SpeechModel::Fourier;
		for (source, output) in self.gpu_sources(paths) {
			if !output.is_file() || (external && !output.with_added_extension("data").is_file()) {
				quantize::write(&source, &output, external)?;
			}
		}
		if external {
			prepare_fourier_gpu_cache(&paths.speech())?;
		}
		if self == Part::Voice && paths.gpu {
			prepare_kokoro_gpu_noise(&paths.voice())?;
		}
		Ok(())
	}
}

/// What a part is doing, for the UI.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
	Missing,
	Queued,
	/// Fraction downloaded, 0 to 1.
	Downloading(f32),
	/// Verifying, installing or preparing GPU model weights.
	Preparing,
	Installed,
	Failed(String),
}

/// Installs up to two independent parts concurrently.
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

	/// Rechecks the disk for parts not being installed, so a deleted folder
	/// shows as missing again.
	pub fn refresh(&self, paths: &Paths) {
		for (part, state) in self.states.lock().unwrap().iter_mut() {
			if matches!(state, State::Installed | State::Missing | State::Failed(_)) {
				*state = match part.installed(paths) {
					true => State::Installed,
					false if matches!(state, State::Failed(_)) => continue,
					false => State::Missing,
				};
			}
		}
	}

	pub fn busy(&self) -> bool {
		self.states
			.lock()
			.unwrap()
			.iter()
			.any(|(_, s)| matches!(s, State::Queued | State::Downloading(_) | State::Preparing))
	}

	/// Downloads every part that isn't installed; `changed` is called on progress.
	pub fn install_missing(&self, paths: &Paths, changed: impl Fn() + Send + Sync + 'static) {
		self.install_parts(paths, &Part::ALL, changed);
	}

	/// Installs only the requested missing/failed parts. An active batch is never duplicated.
	pub fn install_parts(
		&self,
		paths: &Paths,
		parts: &[Part],
		changed: impl Fn() + Send + Sync + 'static,
	) {
		let paths = paths.clone();
		self.run(parts, changed, move |part, progress| {
			part.install(&paths, progress)
		});
	}

	fn run(
		&self,
		parts: &[Part],
		changed: impl Fn() + Send + Sync + 'static,
		install: impl Fn(Part, &dyn Fn(State)) -> anyhow::Result<()> + Send + Sync + 'static,
	) {
		let todo: Vec<Part> = {
			let mut states = self.states.lock().unwrap();
			if states
				.iter()
				.any(|(_, s)| matches!(s, State::Queued | State::Downloading(_) | State::Preparing))
			{
				return;
			}
			states
				.iter_mut()
				.filter(|(p, s)| {
					parts.contains(p) && matches!(s, State::Missing | State::Failed(_))
				})
				.map(|(p, s)| {
					*s = State::Queued;
					*p
				})
				.collect()
		};
		let workers = todo.len().min(2);
		let todo = Arc::new(Mutex::new(VecDeque::from(todo)));
		let changed = Arc::new(changed);
		let install = Arc::new(install);
		for _ in 0..workers {
			let (states, todo, changed, install) = (
				self.states.clone(),
				todo.clone(),
				changed.clone(),
				install.clone(),
			);
			std::thread::spawn(move || {
				let set = |part: Part, state: State| {
					if let Some(entry) = states.lock().unwrap().iter_mut().find(|(p, _)| *p == part)
					{
						entry.1 = state;
					}
					changed();
				};
				loop {
					let Some(part) = todo.lock().unwrap().pop_front() else {
						break;
					};
					set(part, State::Downloading(0.0));
					let result = install(part, &|state| set(part, state));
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
}

/// Body of `url`, reporting the fraction read so far; the bytes are checked
/// against `sha256` once read with [`Counted::into_bytes`] or [`Counted::verify`].
fn download<'a>(
	url: &str,
	sha256: &'static str,
	progress: &'a dyn Fn(f32),
) -> anyhow::Result<Counted<'a>> {
	// Without a read timeout a stalled connection would block the installer forever.
	let response = ureq::AgentBuilder::new()
		.timeout_connect(Duration::from_secs(15))
		.timeout_read(Duration::from_secs(30))
		.build()
		.get(url)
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
		hasher: Sha256::new(),
		sha256,
	})
}

struct Counted<'a> {
	inner: Box<dyn Read + Send + Sync>,
	read: u64,
	total: u64,
	last: f32,
	progress: &'a dyn Fn(f32),
	hasher: Sha256,
	sha256: &'static str,
}

impl Counted<'_> {
	/// Reads anything left and fails unless the whole download matches its hash.
	fn verify(mut self) -> anyhow::Result<()> {
		std::io::copy(&mut self, &mut std::io::sink())?;
		let hash: String = self
			.hasher
			.finalize()
			.iter()
			.map(|b| format!("{b:02x}"))
			.collect();
		if hash != self.sha256 {
			bail!("download is corrupt or changed (SHA-256 {hash}); try again");
		}
		Ok(())
	}

	fn into_bytes(mut self) -> anyhow::Result<Vec<u8>> {
		let mut bytes = Vec::new();
		self.read_to_end(&mut bytes)?;
		self.verify()?;
		Ok(bytes)
	}
}

impl Read for Counted<'_> {
	fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
		let n = self.inner.read(buf)?;
		self.hasher.update(&buf[..n]);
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
/// folder so a cancelled or corrupt download never looks installed.
fn unpack(body: Counted, dir: &Path, name: &str) -> anyhow::Result<()> {
	let tmp = dir.join(format!(".{name}.partial"));
	let _ = fs::remove_dir_all(&tmp);
	fs::create_dir_all(&tmp)?;
	let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(body));
	let unpacked = archive
		.unpack(&tmp)
		.context("unpacking")
		.and_then(|()| archive.into_inner().into_inner().verify());
	if let Err(error) = unpacked {
		// Unverified files must not linger in the data folder.
		let _ = fs::remove_dir_all(&tmp);
		return Err(error);
	}
	let target = dir.join(name);
	let _ = fs::remove_dir_all(&target);
	fs::rename(tmp.join(name), &target)?;
	Ok(fs::remove_dir_all(&tmp)?)
}

/// eSpeak NG only ships an MSI; an administrative install (`msiexec /a`)
/// unpacks it to a folder without admin rights or touching the system.
#[cfg(windows)]
fn install_espeak(data: &Path, msi_bytes: &[u8]) -> anyhow::Result<()> {
	// Windows Installer failed to open (1619) an MSI saved in the data folder
	// in testing, while one in the temp folder works.
	let nanos = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.unwrap_or_default()
		.as_nanos();
	let msi = std::env::temp_dir().join(format!("poibox-espeak-ng-{nanos}.msi"));
	fs::create_dir_all(data)?;
	fs::write(&msi, msi_bytes)?;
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
fn selected_install_keeps_optional_parts_missing_and_preparation_busy() {
	use std::sync::mpsc;
	let installer = Installer {
		states: Arc::new(Mutex::new(Part::ALL.map(|p| (p, State::Missing)).to_vec())),
	};
	let (started_tx, started_rx) = mpsc::channel();
	let (release_tx, release_rx) = mpsc::channel();
	let release_rx = Mutex::new(release_rx);
	let (changed_tx, changed_rx) = mpsc::channel();
	installer.run(
		&[Part::Speech, Part::Speech],
		move || {
			let _ = changed_tx.send(());
		},
		move |part, progress| {
			assert_eq!(part, Part::Speech);
			progress(State::Preparing);
			started_tx.send(()).unwrap();
			release_rx
				.lock()
				.unwrap()
				.recv_timeout(Duration::from_secs(3))
				.unwrap();
			Ok(())
		},
	);
	started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
	assert!(installer.busy());
	assert_eq!(installer.state(Part::Speech), State::Preparing);
	for part in [Part::Vad, Part::Voice, Part::Espeak] {
		assert_eq!(installer.state(part), State::Missing);
	}
	release_tx.send(()).unwrap();
	while installer.busy() {
		changed_rx.recv_timeout(Duration::from_secs(3)).unwrap();
	}
	assert_eq!(installer.state(Part::Speech), State::Installed);
	assert!(started_rx.try_recv().is_err());
}

#[test]
fn parallel_installs_are_bounded_isolate_failures_and_retry_selected_parts() {
	use std::sync::{
		atomic::{AtomicUsize, Ordering},
		mpsc,
	};
	let installer = Installer {
		states: Arc::new(Mutex::new(Part::ALL.map(|p| (p, State::Missing)).to_vec())),
	};
	let (started_tx, started_rx) = mpsc::channel();
	let (release_tx, release_rx) = mpsc::channel();
	let release_rx = Mutex::new(release_rx);
	let (changed_tx, changed_rx) = mpsc::channel();
	let active = Arc::new(AtomicUsize::new(0));
	let maximum = Arc::new(AtomicUsize::new(0));
	let (running, peak) = (active.clone(), maximum.clone());
	let notify = changed_tx.clone();
	installer.run(
		&Part::ALL,
		move || {
			let _ = notify.send(());
		},
		move |part, progress| {
			let count = running.fetch_add(1, Ordering::SeqCst) + 1;
			peak.fetch_max(count, Ordering::SeqCst);
			started_tx.send(part).unwrap();
			release_rx
				.lock()
				.unwrap()
				.recv_timeout(Duration::from_secs(3))
				.unwrap();
			progress(State::Preparing);
			running.fetch_sub(1, Ordering::SeqCst);
			if part == Part::Voice {
				bail!("test download failure")
			}
			Ok(())
		},
	);
	let first = started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
	let second = started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
	assert_ne!(first, second);
	assert_eq!(active.load(Ordering::SeqCst), 2);
	installer.run(
		&Part::ALL,
		|| {},
		|_, _| panic!("must not start a duplicate batch"),
	);
	for _ in 0..4 {
		release_tx.send(()).unwrap();
	}
	while installer.busy() {
		changed_rx.recv_timeout(Duration::from_secs(3)).unwrap();
	}
	assert_eq!(maximum.load(Ordering::SeqCst), 2);
	assert!(matches!(installer.state(Part::Voice), State::Failed(_)));
	for part in [Part::Speech, Part::Vad, Part::Espeak] {
		assert_eq!(installer.state(part), State::Installed);
	}
	installer.run(
		&[Part::Voice],
		move || {
			let _ = changed_tx.send(());
		},
		|part, _| {
			assert_eq!(part, Part::Voice);
			Ok(())
		},
	);
	while installer.busy() {
		changed_rx.recv_timeout(Duration::from_secs(3)).unwrap();
	}
	assert_eq!(installer.state(Part::Voice), State::Installed);
}

#[test]
#[ignore = "downloads the Fourier speech model into the data folder"]
fn installs_speech_model() {
	let mut paths = Paths::new(data_dir().unwrap());
	paths.gpu = std::env::var("POIBOX_TEST_GPU").as_deref() == Ok("1");
	Part::Speech
		.install(&paths, &|state| {
			if !matches!(state, State::Downloading(_)) {
				eprintln!("speech: {state:?}");
			}
		})
		.unwrap();
	assert!(Part::Speech.installed(&paths));
}

#[test]
#[ignore = "needs downloaded GPU models; prepares their weight-only INT8 variants"]
fn prepares_downloaded_gpu_models() {
	let mut paths = Paths::new(data_dir().unwrap());
	paths.gpu = true;
	for part in [Part::Speech, Part::Voice] {
		assert!(
			part.gpu_sources(&paths)
				.iter()
				.all(|(source, _)| source.is_file())
		);
		part.install(&paths, &|state| {
			assert!(
				matches!(state, State::Preparing),
				"existing GPU sources must not be downloaded again"
			)
		})
		.unwrap();
		assert!(part.installed(&paths));
	}
}

#[test]
fn switching_speech_models_refreshes_installation_and_preserves_downloads() {
	let mut paths = Paths::new(
		std::env::temp_dir().join(format!("poibox-switch-model-{}", std::process::id())),
	);
	let _ = fs::remove_dir_all(&paths.data);
	assert_eq!(paths.speech_model, SpeechModel::Fourier);
	let fourier = paths.speech();
	paths.speech_model = SpeechModel::ParakeetUltra;
	let cpu = paths.speech();
	assert_ne!(cpu, fourier);
	assert_eq!(Part::Speech.size_mb(&paths), 488);
	assert!(Part::Speech.url(&paths).contains("ultra-int8"));
	let installer = Installer::new(&paths);
	assert_eq!(installer.state(Part::Speech), State::Missing);
	fs::create_dir_all(&cpu).unwrap();
	fs::write(cpu.join("tokens.txt"), "").unwrap();
	assert!(!Part::Speech.installed(&paths));
	for name in ["encoder", "decoder", "joiner"] {
		fs::write(cpu.join(format!("{name}.int8.onnx")), "").unwrap();
	}
	installer.refresh(&paths);
	assert_eq!(installer.state(Part::Speech), State::Installed);
	paths.gpu = true;
	assert_ne!(paths.speech(), cpu);
	assert_eq!(Part::Speech.size_mb(&paths), ultra::size_mb());
	fs::create_dir_all(paths.speech()).unwrap();
	fs::write(paths.speech().join("tokens.txt"), "").unwrap();
	for (_, output) in Part::Speech.gpu_sources(&paths) {
		fs::write(output, "").unwrap();
	}
	assert!(Part::Speech.installed(&paths));
	paths.speech_model = SpeechModel::Fourier;
	assert_eq!(paths.speech(), fourier);
	installer.refresh(&paths);
	assert_eq!(installer.state(Part::Speech), State::Missing);
	paths.speech_model = SpeechModel::ParakeetUltra;
	installer.refresh(&paths);
	assert_eq!(installer.state(Part::Speech), State::Installed);
	paths.gpu = false;
	assert!(Part::Speech.installed(&paths));
	assert!(cpu.join("tokens.txt").is_file());
	fs::remove_dir_all(paths.data).unwrap();
}

#[test]
fn speech_is_shared_and_gpu_voice_models_are_separate() {
	let mut paths = Paths::new(
		std::env::temp_dir().join(format!("poibox-model-selection-{}", std::process::id())),
	);
	let _ = fs::remove_dir_all(&paths.data);
	for legacy in [
		"sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8",
		"sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8",
	] {
		let dir = paths.data.join("models").join(legacy);
		fs::create_dir_all(&dir).unwrap();
		fs::write(dir.join("tokens.txt"), "").unwrap();
	}
	assert!(!Part::Speech.installed(&paths));
	let speech = paths.speech();
	let cpu_voice = paths.voice();
	fs::create_dir_all(&cpu_voice).unwrap();
	fs::write(cpu_voice.join("voices.bin"), "").unwrap();
	assert!(Part::Voice.installed(&paths));
	paths.gpu = true;
	assert_eq!(paths.speech(), speech);
	assert_ne!(paths.voice(), cpu_voice);
	assert!(!Part::Voice.installed(&paths));
	assert!(paths.speech().ends_with(FOURIER));
	assert_eq!(Part::Voice.sha256(&paths).len(), 64);
	fs::create_dir_all(paths.voice()).unwrap();
	fs::write(paths.voice().join("voices.bin"), "").unwrap();
	assert!(!Part::Voice.installed(&paths));
	for (_, output) in Part::Voice.gpu_sources(&paths) {
		fs::write(output, "").unwrap();
	}
	assert!(Part::Voice.installed(&paths));
	paths.gpu = false;
	assert!(Part::Voice.installed(&paths));
	fs::remove_dir_all(paths.data).unwrap();
}

#[test]
#[cfg(windows)]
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
#[cfg(target_os = "linux")]
fn system_espeak_is_not_downloaded() {
	let paths = Paths::new(std::env::temp_dir().join("poibox-no-download"));
	let installed = Part::Espeak.installed(&paths);
	assert_eq!(Part::Espeak.size_mb(&paths), 0);
	let result = Part::Espeak.install(&paths, &|_| panic!("must not download eSpeak on Linux"));
	assert_eq!(result.is_ok(), installed);
	if let Err(error) = result {
		assert!(error.to_string().contains("espeak-ng package"));
	}
}

#[test]
#[ignore = "downloads about 2.6 GB into the real data folder"]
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
