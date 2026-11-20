//! Speaks text with Kokoro (sherpa-onnx), pitched up, on a chosen output device.

mod espeak;
mod vrchat;

pub use vrchat::VrchatOutput;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use sherpa_onnx::{
	GenerationConfig, LinearResampler, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
	OfflineTtsModelConfig,
};

/// `af_bella` in kokoro-multi-lang-v1_0.
const VOICE: i32 = 2;

/// Pitch factor: speech is generated this much slower, then played this much
/// faster, so it keeps its pace but sounds higher (1.25 is about 4 semitones).
const PITCH: f32 = 1.25;

/// Pronunciations missing from Kokoro's US English lexicon.
const EXTRA_LEXICON: [(&str, &str); 2] = [("hoppou", "hˈɑpO"), ("hoppous", "hˈɑpOz")];

pub fn output_devices() -> Vec<String> {
	let host = cpal::default_host();
	let default = host
		.default_output_device()
		.and_then(|d| d.description().ok())
		.map(|d| d.name().to_owned());
	let Ok(devices) = host.output_devices() else {
		return Vec::new();
	};
	let mut names: Vec<_> = devices
		.filter_map(|d| d.description().ok())
		.map(|d| d.name().to_owned())
		.collect();
	names.sort_by_key(|name| Some(name) != default.as_ref());
	names
}

/// Speaks queued text until dropped.
pub struct Playback {
	_streams: Vec<cpal::Stream>,
	tx: mpsc::Sender<String>,
}

impl Playback {
	/// Loads Kokoro and eSpeak NG (system package on Linux, `espeak_dir` on
	/// Windows) and opens the output device; call it off the UI thread.
	/// An optional monitor plays the same synthesis, resampled for its own device.
	/// `on_stage` reports loading and synthesis; `None` means no TTS work is running.
	pub fn start(
		model_dir: &Path,
		espeak_dir: &Path,
		device_name: &str,
		monitor_device: Option<&str>,
		provider: &str,
		on_stage: impl Fn(Option<&'static str>) + Send + 'static,
	) -> anyhow::Result<Self> {
		on_stage(Some("Loading speech synthesis model"));
		let voice = Voice::load(model_dir, espeak_dir, provider)?;
		on_stage(Some("Initializing playback devices"));
		let host = cpal::default_host();
		let mut streams = Vec::new();
		let mut outputs = Vec::new();
		for name in std::iter::once(device_name).chain(monitor_device.filter(|n| *n != device_name))
		{
			let device = host
				.output_devices()?
				.find(|d| d.description().is_ok_and(|n| n.name() == name))
				.with_context(|| format!("Playback device {name:?} was not found."))?;
			let supported = device.default_output_config()?;
			let config = supported.config();
			// Resampling from a rate PITCH times higher than generated plays it back faster.
			let resampler = LinearResampler::create(
				(voice.tts.sample_rate() as f32 * PITCH).round() as i32,
				config.sample_rate as i32,
			)
			.context("failed to create resampler")?;
			let queue = Arc::new(Mutex::new(VecDeque::new()));
			let stream = match supported.sample_format() {
				SampleFormat::F32 => build::<f32>(&device, &config, queue.clone())?,
				SampleFormat::I16 => build::<i16>(&device, &config, queue.clone())?,
				SampleFormat::U16 => build::<u16>(&device, &config, queue.clone())?,
				other => return Err(anyhow!("unsupported sample format {other}")),
			};
			stream.play()?;
			streams.push(stream);
			outputs.push((resampler, queue));
		}

		let (tx, rx) = mpsc::channel::<String>();
		on_stage(None);
		// Ends once the Playback is dropped and the channel closes.
		std::thread::spawn(move || {
			for text in rx {
				on_stage(Some("Synthesizing speech"));
				if let Some(audio) = voice.generate(&text, 1.0 / PITCH) {
					for (resampler, queue) in &outputs {
						let samples = resampler.resample(audio.samples(), true);
						queue.lock().unwrap().extend(samples);
					}
				}
				on_stage(None);
			}
		});
		Ok(Self {
			_streams: streams,
			tx,
		})
	}

	/// Queues `text` to be spoken after anything already queued.
	pub fn say(&self, text: &str) {
		let _ = self.tx.send(text.to_owned());
	}
}

/// Kokoro plus the pronunciations fed to it, so no word gets skipped.
struct Voice {
	tts: OfflineTts,
	/// Lowercase word to Kokoro phonemes.
	lexicon: HashMap<String, String>,
	/// Characters the model has tokens for.
	tokens: HashSet<char>,
}

impl Voice {
	fn load(model_dir: &Path, espeak_dir: &Path, provider: &str) -> anyhow::Result<Self> {
		let file = |name: &str| {
			let path = model_dir.join(name);
			path.exists()
				.then(|| path.to_string_lossy().into_owned())
				.with_context(|| format!("{} not found", path.display()))
		};
		espeak::check(espeak_dir)?;
		let lexicon_path = file("lexicon-us-en.txt")?;
		let tokens_path = file("tokens.txt")?;
		let model = if provider.starts_with("cpu") {
			file("model.int8.onnx").or_else(|_| file("model.onnx"))?
		} else {
			file("model.q8.onnx")?
		};
		let config = OfflineTtsConfig {
			model: OfflineTtsModelConfig {
				kokoro: OfflineTtsKokoroModelConfig {
					model: Some(model),
					voices: Some(file("voices.bin")?),
					tokens: Some(tokens_path.clone()),
					lexicon: Some(lexicon_path.clone()),
					..OfflineTtsKokoroModelConfig::default()
				},
				num_threads: 2,
				provider: Some(provider.into()),
				..OfflineTtsModelConfig::default()
			},
			max_num_sentences: 1,
			..OfflineTtsConfig::default()
		};
		let tts =
			OfflineTts::create(&config).context("failed to load Kokoro text-to-speech model")?;

		let mut lexicon = HashMap::new();
		for line in std::fs::read_to_string(&lexicon_path)?.lines() {
			if let Some((word, phonemes)) = line.split_once(' ') {
				lexicon
					.entry(word.to_owned())
					.or_insert_with(|| phonemes.replace(' ', ""));
			}
		}
		lexicon.extend(EXTRA_LEXICON.map(|(w, p)| (w.to_owned(), p.to_owned())));
		// Each line is "<symbol> <id>"; the space token's line starts with a space.
		let tokens = std::fs::read_to_string(&tokens_path)?
			.lines()
			.filter_map(|line| line.chars().next())
			.collect();
		Ok(Self {
			tts,
			lexicon,
			tokens,
		})
	}

	fn generate(&self, text: &str, speed: f32) -> Option<sherpa_onnx::GeneratedAudio> {
		let sentences = self.phonemize(text);
		if sentences.is_empty() {
			return None;
		}
		let config = GenerationConfig {
			sid: VOICE,
			speed,
			phoneme_codepoints: Some(sentences),
			..GenerationConfig::default()
		};
		let audio = self
			.tts
			.generate_with_config("", &config, None::<fn(&[f32], f32) -> bool>);
		if audio.is_none() {
			tracing::warn!("text-to-speech failed for {text:?}");
		}
		audio
	}

	/// Kokoro phonemes per sentence, as codepoints: lexicon words first, eSpeak NG for the rest.
	fn phonemize(&self, text: &str) -> Vec<Vec<i32>> {
		let is_punct = |c: char| !c.is_alphanumeric() && self.tokens.contains(&c);
		let mut sentences = Vec::new();
		let mut sentence = String::new();
		for item in text.split_whitespace() {
			let core = item.trim_start_matches(is_punct);
			let lead = &item[..item.len() - core.len()];
			let core = core.trim_end_matches(is_punct);
			let trail = &item[lead.len() + core.len()..];
			if !sentence.is_empty() {
				sentence.push(' ');
			}
			sentence.push_str(lead);
			if !core.is_empty() {
				match self.lexicon.get(&core.to_lowercase()) {
					Some(phonemes) => sentence.push_str(phonemes),
					None => match espeak::phonemes(core) {
						Some(phonemes) => sentence.extend(
							phonemes
								.chars()
								.filter(|c| *c == ' ' || self.tokens.contains(c)),
						),
						None => tracing::debug!("no pronunciation for {core:?}"),
					},
				}
			}
			sentence.push_str(trail);
			if trail.contains(['.', '!', '?']) {
				sentences.push(sentence.chars().map(|c| c as i32).collect());
				sentence.clear();
			}
		}
		if !sentence.trim().is_empty() {
			sentences.push(sentence.chars().map(|c| c as i32).collect());
		}
		sentences
	}
}

fn build<T>(
	device: &cpal::Device,
	config: &cpal::StreamConfig,
	queue: Arc<Mutex<VecDeque<f32>>>,
) -> anyhow::Result<cpal::Stream>
where
	T: SizedSample + FromSample<f32>,
{
	let channels = config.channels as usize;
	Ok(device.build_output_stream::<T, _, _>(
		*config,
		move |data: &mut [T], _| {
			let mut queue = queue.lock().unwrap();
			for frame in data.chunks_mut(channels) {
				let s = queue.pop_front().unwrap_or(0.0).to_sample::<T>();
				frame.fill(s);
			}
		},
		|e| tracing::error!("playback stream error: {e}"),
		None,
	)?)
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs a running PipeWire session and output device"]
fn plays_silence_through_pipewire_default() {
	let host = cpal::default_host();
	assert_eq!(host.id(), cpal::HostId::PipeWire);
	let device = host.default_output_device().unwrap();
	assert_eq!(output_devices()[0], device.description().unwrap().name());
	let config = device.default_output_config().unwrap().config();
	let queue = Arc::new(Mutex::new(VecDeque::from(vec![0.0; 4096])));
	let stream = build::<f32>(&device, &config, queue.clone()).unwrap();
	stream.play().unwrap();
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
	while !queue.lock().unwrap().is_empty() {
		assert!(
			std::time::Instant::now() < deadline,
			"playback did not consume audio"
		);
		std::thread::sleep(std::time::Duration::from_millis(10));
	}
}

#[test]
#[ignore = "needs Kokoro and eSpeak NG downloaded by poibox's setup window"]
fn speaks_every_word() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let voice = Voice::load(&paths.voice(), &paths.espeak(), &provider).unwrap();
	let text = "Hello from Hoppou, and other hoppous. I've got 20 cats at 3:30, okay? \
		VRChat is gonna be cool, lol. Dr. Smith said it's 50% off.";
	let phonemes: String = voice
		.phonemize(text)
		.concat()
		.into_iter()
		.filter_map(|c| char::from_u32(c as u32))
		.collect();
	println!("{phonemes}");
	assert!(phonemes.contains("hˈɑpO,"));
	// "20" must come from eSpeak as "twenty", not be dropped.
	assert!(phonemes.contains("twˈɛn"));
	// Words only eSpeak knows, including Parakeet's curly apostrophe.
	for text in [
		"Toilets, toilets, toilets.",
		"That's, that's, that's.",
		"That’s it.",
	] {
		let phonemes: String = voice
			.phonemize(text)
			.concat()
			.into_iter()
			.filter_map(|c| char::from_u32(c as u32))
			.collect();
		println!("{text} -> {phonemes}");
		assert!(
			phonemes.chars().filter(|c| c.is_alphabetic()).count() > 4,
			"{text}"
		);
		assert!(voice.generate(text, 1.0).is_some(), "{text}");
	}
	let audio = voice.generate(text, 1.0).unwrap();
	assert!(audio.samples().len() > audio.sample_rate() as usize * 3);
	let wav = std::env::temp_dir().join("kokoro.wav");
	assert!(audio.save(&wav.to_string_lossy()));
}

#[test]
#[ignore = "needs the WebGPU build, a GPU, and downloaded GPU Kokoro models"]
fn gpu_speech_matches_cpu_levels() {
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = true;
	let cpu = Voice::load(&paths.voice(), &paths.espeak(), "cpu").unwrap();
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "webgpu".into());
	let gpu = Voice::load(&paths.voice(), &paths.espeak(), &provider).unwrap();
	for text in [
		"Hello from Hoppou.",
		"The quick brown fox jumps over the lazy dog.",
	] {
		let reference = cpu.generate(text, 1.0 / PITCH).unwrap();
		let actual = gpu.generate(text, 1.0 / PITCH).unwrap();
		let rms = |samples: &[f32]| {
			(samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64)
				.sqrt()
		};
		let peak = actual
			.samples()
			.iter()
			.copied()
			.map(f32::abs)
			.fold(0.0, f32::max);
		let level_ratio = rms(actual.samples()) / rms(reference.samples());
		println!("{text}: peak={peak}, GPU/CPU RMS={level_ratio}");
		let temp = std::env::temp_dir();
		assert!(reference.save(&temp.join("poibox-cpu-speech.wav").to_string_lossy()));
		assert!(actual.save(&temp.join("poibox-gpu-speech.wav").to_string_lossy()));
		assert!(actual.samples().iter().all(|s| s.is_finite()), "{text}");
		assert!(peak < 1.0, "clipped GPU speech: {peak}, {text}");
		assert!(
			(0.8..1.25).contains(&level_ratio),
			"GPU/CPU RMS={level_ratio}, {text}"
		);
	}
}
