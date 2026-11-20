//! Audio capture and speech recognition: Silero VAD splits speech into
//! utterances and NVIDIA Parakeet (via sherpa-onnx) transcribes them.

mod gain;
pub use gain::InputGain;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use sherpa_onnx::{
	LinearResampler, OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig,
	VadModelConfig, VoiceActivityDetector,
};

/// Sample rate both models expect.
const RATE: i32 = 16_000;

/// While speech continues, re-transcribe it this often (in samples) for live
/// text; matches the chatbox rate limit, so faster would only waste CPU.
const PARTIAL_EVERY: usize = RATE as usize * 3 / 2;

/// Current recording device/recognition activity, independent of whether text is emitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
	Waiting,
	Listening,
	Processing(&'static str),
}

/// Names of the available input devices.
pub fn input_devices() -> Vec<String> {
	let host = cpal::default_host();
	let default = host
		.default_input_device()
		.and_then(|d| d.description().ok())
		.map(|d| d.name().to_owned());
	let Ok(devices) = host.input_devices() else {
		return Vec::new();
	};
	let mut names: Vec<_> = devices
		.filter_map(|d| d.description().ok())
		.map(|d| d.name().to_owned())
		.collect();
	// PipeWire lists a playback monitor before the default recording device.
	names.sort_by_key(|name| Some(name) != default.as_ref());
	names
}

/// Keeps capture and recognition running; dropping it stops both.
pub struct Listener {
	_stream: cpal::Stream,
	running: Arc<AtomicBool>,
	error: Arc<Mutex<Option<String>>>,
	input_peak: Arc<AtomicU32>,
}

impl Listener {
	/// Device peak before gain/gating, in 0..=1, since the previous read.
	pub fn take_input_level(&self) -> f32 {
		f32::from_bits(self.input_peak.swap(0, Ordering::Relaxed))
	}

	/// The recording device stream's error, if it failed (e.g. the recording device was unplugged).
	pub fn error(&self) -> Option<String> {
		self.error.lock().unwrap().clone()
	}
}

impl Drop for Listener {
	fn drop(&mut self) {
		// Audio still buffered may finish decoding; its text must not go out.
		self.running.store(false, Ordering::Relaxed);
	}
}

/// Starts listening on the named device, calling `on_text(text, is_final)` as
/// speech is recognised. `model_dir` holds a NeMo transducer model such as
/// Parakeet TDT (encoder/decoder/joiner `.onnx` files and `tokens.txt`);
/// `silero_vad.onnx` must sit next to that directory. Audio is replaced by
/// silence while `open()` is false, which also ends the current sentence.
/// `on_activity` reports loading stages, detected speech and transcription,
/// including partials that the caller may choose not to display.
/// `gain()` supplies live manual/automatic gain settings, applied after resampling.
///
/// Loading the models takes seconds, so call this off the UI thread.
pub fn start(
	device_name: &str,
	model_dir: &Path,
	provider: &str,
	open: impl Fn() -> bool + Send + 'static,
	gain: impl Fn() -> InputGain + Send + 'static,
	mut on_text: impl FnMut(String, bool) + Send + 'static,
	on_activity: impl Fn(Activity) + Send + 'static,
) -> anyhow::Result<Listener> {
	on_activity(Activity::Processing("Loading speech recognition model"));
	let recognizer = recognizer(model_dir, provider)?;
	on_activity(Activity::Processing(
		"Loading voice activity detection model",
	));
	let vad = vad(
		&model_dir
			.parent()
			.unwrap_or(model_dir)
			.join("silero_vad.onnx"),
		provider,
	)?;
	on_activity(Activity::Processing("Initializing recording device"));
	let device = cpal::default_host()
		.input_devices()?
		.find(|d| d.description().is_ok_and(|n| n.name() == device_name))
		.with_context(|| format!("Recording device {device_name:?} was not found."))?;
	let supported = device.default_input_config()?;
	let config = supported.config();
	let resampler = match config.sample_rate as i32 {
		RATE => None,
		rate => Some(LinearResampler::create(rate, RATE).context("failed to create resampler")?),
	};
	let (tx, rx) = mpsc::channel::<Vec<f32>>();
	let error = Arc::new(Mutex::new(None));
	let input_peak = Arc::new(AtomicU32::new(0));

	let stream = match supported.sample_format() {
		SampleFormat::F32 => build::<f32>(&device, &config, tx, error.clone(), input_peak.clone())?,
		SampleFormat::I16 => build::<i16>(&device, &config, tx, error.clone(), input_peak.clone())?,
		SampleFormat::U16 => build::<u16>(&device, &config, tx, error.clone(), input_peak.clone())?,
		other => return Err(anyhow!("unsupported sample format {other}")),
	};
	stream.play()?;

	let running = Arc::new(AtomicBool::new(true));
	let still_running = running.clone();
	// The thread ends once the stream is dropped and the channel closes.
	std::thread::spawn(move || {
		let mut processor = gain::GainProcessor::default();
		let chunks = rx.into_iter().map(|mut c| {
			let active = open();
			if !active {
				c.fill(0.0);
			}
			let mut c = match &resampler {
				Some(r) => r.resample(&c, false),
				None => c,
			};
			if active {
				processor.process(&mut c, gain());
			} else {
				processor.pause();
			}
			c
		});
		transcribe(
			&recognizer,
			&vad,
			chunks,
			|text, is_final| {
				if still_running.load(Ordering::Relaxed) {
					on_text(text, is_final);
				}
			},
			on_activity,
		);
	});

	Ok(Listener {
		_stream: stream,
		running,
		error,
		input_peak,
	})
}

/// Feeds 16 kHz audio chunks through VAD and the recognizer until they run out.
fn transcribe(
	recognizer: &OfflineRecognizer,
	vad: &VoiceActivityDetector,
	chunks: impl IntoIterator<Item = Vec<f32>>,
	mut on_text: impl FnMut(String, bool),
	on_activity: impl Fn(Activity),
) {
	let mut emit = |samples: &[f32], is_final: bool| {
		on_activity(Activity::Processing(if is_final {
			"Generating final transcription"
		} else {
			"Generating interim transcription"
		}));
		let text = decode(recognizer, samples);
		if !text.is_empty() {
			on_text(text, is_final);
		}
	};
	on_activity(Activity::Waiting);
	// Speech heard so far in the current utterance, for live text.
	let mut speech = Vec::new();
	let mut since_partial = 0;
	let drain = |emit: &mut dyn FnMut(&[f32], bool), speech: &mut Vec<f32>| {
		while let Some(segment) = vad.front() {
			vad.pop();
			speech.clear();
			emit(segment.samples(), true);
		}
	};
	for chunk in chunks {
		vad.accept_waveform(&chunk);
		if vad.detected() {
			speech.extend_from_slice(&chunk);
			since_partial += chunk.len();
			if since_partial >= PARTIAL_EVERY {
				since_partial = 0;
				emit(&speech, false);
			}
		} else {
			// Detection ended; a blip too short for a segment must not leak into the next one.
			since_partial = 0;
			speech.clear();
		}
		drain(&mut emit, &mut speech);
		on_activity(if vad.detected() {
			Activity::Listening
		} else {
			Activity::Waiting
		});
	}
	vad.flush();
	drain(&mut emit, &mut speech);
	on_activity(Activity::Waiting);
}

fn decode(recognizer: &OfflineRecognizer, samples: &[f32]) -> String {
	let stream = recognizer.create_stream();
	stream.accept_waveform(RATE, samples);
	recognizer.decode(&stream);
	stream
		.get_result()
		.map(|r| fix_words(r.text.trim()))
		.unwrap_or_default()
}

/// Words speech recognition hears instead of "Hoppou". The first block is
/// from ameliend's LolaBeta `user_replacements.yaml` (MIT); the rest are
/// further near-sounding spellings. Common English words are left out.
const REPLACEMENTS: &[(&str, &str)] = &[
	("hopper", "Hoppou"),
	("habbo", "Hoppou"),
	("hapu", "Hoppou"),
	("hoppers", "Hoppous"),
	("hubble", "Hoppou"),
	("hop", "Hoppou"),
	("hippo", "Hoppou"),
	("harpers", "Hoppous"),
	// Correct capitalisation of the real word.
	("hoppou", "Hoppou"),
	("hoppous", "Hoppous"),
	// Singular.
	("hawper", "Hoppou"),
	("hoppo", "Hoppou"),
	("hopo", "Hoppou"),
	("hopou", "Hoppou"),
	("hoppu", "Hoppou"),
	("hoppa", "Hoppou"),
	("hopah", "Hoppou"),
	("happo", "Hoppou"),
	("hapo", "Hoppou"),
	("hapou", "Hoppou"),
	("hawpo", "Hoppou"),
	("hawpou", "Hoppou"),
	("habu", "Hoppou"),
	// Plural.
	("hawpers", "Hoppous"),
	("hoppos", "Hoppous"),
	("hopos", "Hoppous"),
	("hopous", "Hoppous"),
	("hoppus", "Hoppous"),
	("hoppas", "Hoppous"),
	("happos", "Hoppous"),
	("hapos", "Hoppous"),
	("hapous", "Hoppous"),
	("hapus", "Hoppous"),
	("hawpos", "Hoppous"),
	("hawpous", "Hoppous"),
	("habbos", "Hoppous"),
	("hippos", "Hoppous"),
];

/// Replaces whole words from [`REPLACEMENTS`], ignoring case.
fn fix_words(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut rest = text;
	while !rest.is_empty() {
		let word_len = rest
			.find(|c: char| !c.is_alphanumeric())
			.unwrap_or(rest.len());
		let (word, tail) = rest.split_at(word_len);
		match REPLACEMENTS
			.iter()
			.find(|(from, _)| from.eq_ignore_ascii_case(word))
		{
			Some((_, to)) => out.push_str(to),
			None => out.push_str(word),
		}
		let gap_len = tail.find(char::is_alphanumeric).unwrap_or(tail.len());
		out.push_str(&tail[..gap_len]);
		rest = &tail[gap_len..];
	}
	out
}

#[test]
fn fixes_hoppou() {
	assert_eq!(fix_words("Hopper, hi hoppers!"), "Hoppou, hi Hoppous!");
	assert_eq!(fix_words("shopper hop."), "shopper Hoppou.");
	assert_eq!(fix_words("the Hawpers"), "the Hoppous");
	for (from, _) in REPLACEMENTS {
		assert_eq!(*from, from.to_lowercase(), "keys must be lowercase");
	}
}

fn build<T>(
	device: &cpal::Device,
	config: &cpal::StreamConfig,
	tx: mpsc::Sender<Vec<f32>>,
	error: Arc<Mutex<Option<String>>>,
	input_peak: Arc<AtomicU32>,
) -> anyhow::Result<cpal::Stream>
where
	T: SizedSample,
	f32: FromSample<T>,
{
	let channels = config.channels as usize;
	Ok(device.build_input_stream::<T, _, _>(
		*config,
		move |data: &[T], _| {
			// Downmix to mono; resampling to 16 kHz happens on the transcription thread.
			let (mono, peak) = downmix(data, channels);
			// Positive float bits sort numerically. Publish once per buffer, without locks.
			input_peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
			let _ = tx.send(mono);
		},
		move |e| {
			// A dropped or late buffer under load is a glitch, not a dead stream.
			if e.kind() == cpal::ErrorKind::Xrun {
				return tracing::debug!("recording stream discontinuity: {e}");
			}
			tracing::error!("recording stream error: {e}");
			*error.lock().unwrap() = Some(format!("Audio recording stopped: {e}"));
		},
		None,
	)?)
}

fn downmix<T>(data: &[T], channels: usize) -> (Vec<f32>, f32)
where
	T: SizedSample,
	f32: FromSample<T>,
{
	let mut peak = 0.0_f32;
	let mono = data
		.chunks(channels)
		.map(|frame| {
			let sample = frame.iter().map(|&s| s.to_sample::<f32>()).sum::<f32>() / channels as f32;
			peak = peak.max(sample.abs());
			sample
		})
		.collect();
	(mono, peak.min(1.0))
}

#[test]
fn input_meter_preserves_audio_and_holds_peaks_between_reads() {
	let peak = AtomicU32::new(0);
	let (mono, level) = downmix(&[0.25_f32, 0.75, -1.0, -0.5], 2);
	assert_eq!(mono, [0.5, -0.75]);
	assert_eq!(level, 0.75);
	peak.fetch_max(level.to_bits(), Ordering::Relaxed);
	let (mono, level) = downmix(&[8192_i16, -8192], 1);
	assert_eq!(mono, [0.25, -0.25]);
	peak.fetch_max(level.to_bits(), Ordering::Relaxed);
	assert_eq!(f32::from_bits(peak.swap(0, Ordering::Relaxed)), 0.75);
	assert_eq!(f32::from_bits(peak.swap(0, Ordering::Relaxed)), 0.0);
	assert_eq!(downmix(&[f32::NAN, f32::INFINITY], 1).1, 1.0);
	assert_eq!(downmix(&[] as &[f32], 1).1, 0.0);
}

fn recognizer(dir: &Path, provider: &str) -> anyhow::Result<OfflineRecognizer> {
	let mut config = OfflineRecognizerConfig::default();
	let model = &mut config.model_config;
	let gpu = provider.split(':').next() != Some("cpu");
	model.transducer.encoder = Some(model_file(dir, "encoder", gpu)?);
	model.transducer.decoder = Some(model_file(dir, "decoder", gpu)?);
	model.transducer.joiner = Some(model_file(dir, "joiner", gpu)?);
	model.tokens = Some(dir.join("tokens.txt").to_string_lossy().into_owned());
	model.model_type = Some("nemo_transducer".into());
	model.num_threads = 2;
	model.provider = Some(provider.into());
	config.decoding_method = Some("greedy_search".into());
	OfflineRecognizer::create(&config).context("failed to load speech model")
}

fn vad(path: &Path, provider: &str) -> anyhow::Result<VoiceActivityDetector> {
	anyhow::ensure!(path.is_file(), "VAD model {} not found", path.display());
	let config = VadModelConfig {
		silero_vad: SileroVadModelConfig {
			model: Some(path.to_string_lossy().into_owned()),
			threshold: 0.5,
			min_silence_duration: 0.5,
			min_speech_duration: 0.25,
			window_size: 512,
			// Long enough for a full 144-character chatbox message.
			max_speech_duration: 15.0,
		},
		sample_rate: RATE,
		num_threads: 1,
		provider: Some(provider.into()),
		..Default::default()
	};
	VoiceActivityDetector::create(&config, 30.0).context("failed to load VAD model")
}

/// GPU requires weight-only INT8; CPU prefers the upstream dynamic INT8 export.
fn model_file(dir: &Path, prefix: &str, gpu: bool) -> anyhow::Result<String> {
	if gpu {
		let path = dir.join(format!("{prefix}.q8.onnx"));
		anyhow::ensure!(
			path.is_file(),
			"{} not found; prepare GPU models in Downloads",
			path.display()
		);
		return Ok(path.to_string_lossy().into_owned());
	}
	let mut files: Vec<_> = std::fs::read_dir(dir)
		.with_context(|| format!("model directory {} not readable", dir.display()))?
		.filter_map(|e| e.ok().map(|e| e.path()))
		.filter(|p| {
			p.file_name()
				.and_then(|n| n.to_str())
				.is_some_and(|n| n.starts_with(prefix) && n.ends_with(".onnx"))
		})
		.collect();
	files.sort_by_key(|p| !p.to_string_lossy().ends_with(".int8.onnx"));
	files
		.first()
		.map(|p| p.to_string_lossy().into_owned())
		.with_context(|| format!("no {prefix}*.onnx in {}", dir.display()))
}

#[test]
fn requires_weight_only_int8_for_gpu() {
	let dir = std::env::temp_dir().join(format!("poibox-stt-model-files-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	for name in ["encoder.fp16.onnx", "encoder.int8.onnx"] {
		std::fs::write(dir.join(name), "").unwrap();
	}
	assert!(model_file(&dir, "encoder", true).is_err());
	std::fs::write(dir.join("encoder.q8.onnx"), "").unwrap();
	assert!(
		model_file(&dir, "encoder", true)
			.unwrap()
			.ends_with("encoder.q8.onnx")
	);
	assert!(
		model_file(&dir, "encoder", false)
			.unwrap()
			.ends_with("encoder.int8.onnx")
	);
	std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs a running PipeWire session and recording device"]
fn captures_from_pipewire_default() {
	let host = cpal::default_host();
	assert_eq!(host.id(), cpal::HostId::PipeWire);
	let device = host.default_input_device().unwrap();
	assert_eq!(input_devices()[0], device.description().unwrap().name());
	let supported = device.default_input_config().unwrap();
	assert_eq!(supported.sample_format(), SampleFormat::F32);
	let (tx, rx) = mpsc::channel();
	let error = Arc::new(Mutex::new(None));
	let input_peak = Arc::new(AtomicU32::new(0));
	let stream = build::<f32>(
		&device,
		&supported.config(),
		tx,
		error.clone(),
		input_peak.clone(),
	)
	.unwrap();
	stream.play().unwrap();
	let captured = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
	assert!(!captured.is_empty());
	assert!(error.lock().unwrap().is_none());
	let level = f32::from_bits(input_peak.load(Ordering::Relaxed));
	let expected = captured
		.iter()
		.fold(0.0_f32, |peak, s| peak.max(s.abs()))
		.min(1.0);
	assert!((0.0..=1.0).contains(&level));
	assert!(level >= expected);
}

/// Needs the models and bundled Parakeet test wav in the data folder;
/// run with `cargo test -p poibox_stt -- --ignored`.
#[test]
#[ignore]
fn transcribes_test_wav() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let recognizer = recognizer(&paths.speech(), &provider).unwrap();
	let wav = paths.speech().join("test_wavs/0.wav");
	let wave = sherpa_onnx::Wave::read(wav.to_str().unwrap()).unwrap();
	assert_eq!(wave.sample_rate(), RATE);
	for settings in [
		InputGain::default(),
		InputGain {
			db: 20.0,
			automatic: false,
		},
		InputGain {
			automatic: true,
			..Default::default()
		},
	] {
		let vad = vad(&paths.data.join("models/silero_vad.onnx"), &provider).unwrap();
		// 100 ms chunks plus trailing silence, as a recording device would deliver.
		let chunk = RATE as usize / 10;
		let scale = if settings.automatic || settings.db != 0.0 {
			0.1
		} else {
			1.0
		};
		let mut processor = gain::GainProcessor::default();
		let mut chunks: Vec<Vec<f32>> = wave
			.samples()
			.chunks(chunk)
			.map(|samples| samples.iter().map(|s| s * scale).collect())
			.collect();
		chunks.extend(std::iter::repeat_n(vec![0.0; chunk], 20));
		for samples in &mut chunks {
			processor.process(samples, settings);
		}
		let mut heard = Vec::new();
		let activity = std::cell::RefCell::new(Vec::new());
		transcribe(
			&recognizer,
			&vad,
			chunks,
			|text, is_final| heard.push((text, is_final)),
			|next| activity.borrow_mut().push(next),
		);
		let activity = activity.into_inner();
		assert_eq!(activity.first(), Some(&Activity::Waiting));
		assert!(activity.contains(&Activity::Listening));
		assert!(activity.contains(&Activity::Processing("Generating interim transcription")));
		assert!(activity.contains(&Activity::Processing("Generating final transcription")));
		assert_eq!(activity.last(), Some(&Activity::Waiting));
		let (last, is_final) = heard.last().unwrap();
		assert!(
			*is_final && last.to_lowercase().contains("old portrait"),
			"gain {settings:?}: heard {heard:?}"
		);
		assert!(heard.iter().any(|(_, f)| !f), "no live text in {heard:?}");
	}
}
