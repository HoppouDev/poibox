//! Audio capture and speech recognition: Silero VAD splits speech into
//! utterances and Fourier 2B or Parakeet Ultra (via sherpa-onnx) transcribes them.

mod audio;
mod pending;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use pending::Kind;
use sherpa_onnx::{
	LinearResampler, OfflineRecognizer, OfflineRecognizerConfig, SileroVadModelConfig,
	VadModelConfig, VoiceActivityDetector,
};

/// Sample rate both models expect.
const RATE: i32 = 16_000;

pub const MIN_INPUT_GAIN_DB: f32 = -20.0;
pub const MAX_INPUT_GAIN_DB: f32 = 30.0;

fn gain_multiplier(db: f32) -> f32 {
	let db = if db.is_finite() {
		db.clamp(MIN_INPUT_GAIN_DB, MAX_INPUT_GAIN_DB)
	} else {
		0.0
	};
	10.0_f32.powf(db / 20.0)
}

/// While speech continues, re-transcribe it this often (in samples) for live
/// text; matches the chatbox rate limit, so faster would only waste CPU.
const PARTIAL_EVERY: usize = RATE as usize * 3 / 2;

/// VAD's maximum speech duration only encourages a cut; continuous speech-like
/// noise could otherwise keep one segment, its buffer and re-decoding growing forever.
const FORCE_FINAL_AFTER: usize = RATE as usize * 30;

/// Detects the quiet tail VAD waits through before ending a segment, so an interim
/// decode there doesn't delay the final. Relative to the utterance's loudest
/// audio, so recording level and gain don't matter.
#[derive(Default)]
struct Pause {
	loudest: f32,
	quiet: usize,
}

impl Pause {
	/// Quiet this long (in samples) counts as a pause.
	const AFTER: usize = RATE as usize / 4;
	/// Mean square 20 dB below the loudest chunk.
	const RATIO: f32 = 0.01;

	/// Feeds one chunk and returns whether speech is currently paused.
	fn update(&mut self, chunk: &[f32]) -> bool {
		let power = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len().max(1) as f32;
		self.loudest = self.loudest.max(power);
		if power < self.loudest * Self::RATIO {
			self.quiet += chunk.len();
		} else {
			self.quiet = 0;
		}
		self.quiet >= Self::AFTER
	}
}

#[test]
fn pauses_follow_relative_quiet_not_absolute_level() {
	for level in [0.001, 0.5] {
		let mut pause = Pause::default();
		let chunk = RATE as usize / 100;
		for _ in 0..50 {
			assert!(!pause.update(&vec![level; chunk]));
		}
		// Background noise 26 dB below speech, for just under and then at the limit.
		for _ in 0..Pause::AFTER / chunk - 1 {
			assert!(!pause.update(&vec![level / 20.0; chunk]));
		}
		assert!(pause.update(&vec![level / 20.0; chunk]));
		assert!(!pause.update(&vec![level; chunk]), "speech resumed");
	}
}

/// Current recording device/recognition activity, independent of whether text is emitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
	Waiting,
	Listening,
	Processing(&'static str),
}

const FINAL: &str = "Generating final transcription";
const INTERIM: &str = "Generating interim transcription";

impl Activity {
	/// Speech is being heard or transcribed, as opposed to idle or starting up.
	pub fn is_speech(self) -> bool {
		matches!(self, Self::Listening | Self::Processing(FINAL | INTERIM))
	}
}

#[test]
fn only_hearing_and_transcribing_count_as_speech() {
	assert!(Activity::Listening.is_speech());
	assert!(Activity::Processing(FINAL).is_speech());
	assert!(Activity::Processing(INTERIM).is_speech());
	assert!(!Activity::Waiting.is_speech());
	assert!(!Activity::Processing("Loading speech recognition model").is_speech());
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
	pending: Arc<pending::Pending>,
	error: Arc<Mutex<Option<String>>>,
	input_peak: Arc<AtomicU32>,
	input_gain: Arc<AtomicU32>,
}

impl Listener {
	/// Input peak after manual gain and before gating, in 0..=1, since the previous read.
	pub fn take_input_level(&self) -> f32 {
		f32::from_bits(self.input_peak.swap(0, Ordering::Relaxed))
	}

	/// Changes manual gain for subsequent capture buffers, without restarting recording.
	pub fn set_input_gain(&self, db: f32) {
		self.input_gain
			.store(gain_multiplier(db).to_bits(), Ordering::Relaxed);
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
		self.pending.stop();
	}
}

/// Starts listening on the named device, calling `on_text(text, is_final)` as
/// speech is recognised. `model_dir` holds either the Fourier Qwen3-ASR export
/// or Parakeet Ultra's encoder/decoder/joiner and `tokens.txt`;
/// `silero_vad.onnx` must sit next to that directory. Audio is replaced by
/// silence while `open()` is false, which also ends the current sentence.
/// `on_activity` reports loading stages, detected speech and transcription,
/// and `interim()` controls whether partials are decoded, checked live before inference.
/// `gain_db` sets initial manual input gain; the input meter shows the adjusted signal.
///
/// Loading the models takes seconds, so call this off the UI thread.
#[expect(clippy::too_many_arguments)]
pub fn start(
	device_name: &str,
	model_dir: &Path,
	provider: &str,
	gain_db: f32,
	open: impl Fn() -> bool + Send + 'static,
	interim: impl Fn() -> bool + Send + 'static,
	mut on_text: impl FnMut(String, bool) + Send + 'static,
	on_activity: impl Fn(Activity) + Send + 'static,
) -> anyhow::Result<Listener> {
	on_activity(Activity::Processing("Loading speech recognition model"));
	static MODEL: poibox_setup::ModelCache<OfflineRecognizer> = poibox_setup::ModelCache::new();
	let recognizer = MODEL.get(model_dir, provider, || recognizer(model_dir, provider))?;
	on_activity(Activity::Processing(
		"Loading voice activity detection model",
	));
	let vad = vad(&model_dir
		.parent()
		.unwrap_or(model_dir)
		.join("silero_vad.onnx"))?;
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
	// About a minute of typical 10–20 ms buffers; beyond that recognition is hopelessly
	// behind, and newer audio is dropped instead of growing memory without bound.
	let (tx, rx) = mpsc::sync_channel::<(Vec<f32>, bool)>(4096);
	let error = Arc::new(Mutex::new(None));
	let input_peak = Arc::new(AtomicU32::new(0));
	let input_gain = Arc::new(AtomicU32::new(gain_multiplier(gain_db).to_bits()));

	let stream = match supported.sample_format() {
		SampleFormat::F32 => build::<f32>(
			&device,
			&config,
			tx,
			error.clone(),
			input_peak.clone(),
			input_gain.clone(),
			open,
		)?,
		SampleFormat::I16 => build::<i16>(
			&device,
			&config,
			tx,
			error.clone(),
			input_peak.clone(),
			input_gain.clone(),
			open,
		)?,
		SampleFormat::U16 => build::<u16>(
			&device,
			&config,
			tx,
			error.clone(),
			input_peak.clone(),
			input_gain.clone(),
			open,
		)?,
		other => return Err(anyhow!("unsupported sample format {other}")),
	};
	stream.play()?;

	let running = Arc::new(AtomicBool::new(true));
	let pending = Arc::new(pending::Pending::default());
	let activity = Arc::new(Mutex::new(Reporting {
		captured: Activity::Waiting,
		processing: None,
		callback: Box::new(on_activity),
	}));
	let interim = Arc::new(Mutex::new(interim));
	let (decoding, reporting, enabled) = (pending.clone(), activity.clone(), interim.clone());
	let still_running = running.clone();
	std::thread::spawn(move || {
		let mut early = None;
		while let Some(job) = decoding.next() {
			if job.kind == Kind::Partial && !(enabled.lock().unwrap())() {
				continue;
			}
			let text = match pending::reuse(&mut early, job.kind) {
				Some(text) => text,
				None => {
					reporting.lock().unwrap().processing = Some(if job.kind == Kind::Partial {
						INTERIM
					} else {
						FINAL
					});
					reporting.lock().unwrap().publish();
					decode(&recognizer, &job.samples)
				}
			};
			if let Kind::Early(n) = job.kind {
				early = Some((n, text));
			} else if still_running.load(Ordering::Relaxed)
				&& decoding.current(&job)
				&& (job.is_final() || (enabled.lock().unwrap())())
				&& !text.is_empty()
			{
				on_text(text, job.is_final());
			}
			let mut status = reporting.lock().unwrap();
			status.processing = None;
			status.publish();
		}
	});
	let (segmenting, still_running) = (pending.clone(), running.clone());
	// Resampling and VAD keep consuming capture while the recognizer runs.
	std::thread::spawn(move || {
		let chunks = rx
			.into_iter()
			.map(|(mut c, active)| {
				if !active {
					c.fill(0.0);
				}
				match &resampler {
					Some(r) => r.resample(&c, false),
					None => c,
				}
			})
			.take_while(|_| still_running.load(Ordering::Relaxed));
		segment(
			&vad,
			chunks,
			|| (interim.lock().unwrap())(),
			|samples, kind| segmenting.submit(samples, kind),
			|captured| {
				let mut status = activity.lock().unwrap();
				status.captured = captured;
				status.publish();
			},
		);
		segmenting.finish();
	});

	Ok(Listener {
		_stream: stream,
		running,
		pending,
		error,
		input_peak,
		input_gain,
	})
}

struct Reporting {
	captured: Activity,
	processing: Option<&'static str>,
	callback: Box<dyn Fn(Activity) + Send>,
}

impl Reporting {
	fn publish(&self) {
		(self.callback)(self.processing.map_or(self.captured, Activity::Processing));
	}
}

/// Synchronous replay uses the same segmentation as live capture.
#[cfg(test)]
fn transcribe(
	recognizer: &OfflineRecognizer,
	vad: &VoiceActivityDetector,
	chunks: impl IntoIterator<Item = Vec<f32>>,
	interim: impl Fn() -> bool,
	mut on_text: impl FnMut(String, bool),
	on_activity: impl Fn(Activity),
) {
	let mut early = None;
	let mut emit = |samples: &[f32], kind: Kind| {
		if samples.is_empty() {
			return;
		}
		let text = match pending::reuse(&mut early, kind) {
			Some(text) => text,
			None => {
				on_activity(Activity::Processing(if kind == Kind::Partial {
					INTERIM
				} else {
					FINAL
				}));
				decode(recognizer, samples)
			}
		};
		if let Kind::Early(n) = kind {
			early = Some((n, text));
		} else if !text.is_empty() {
			on_text(text, kind != Kind::Partial);
		}
	};
	segment(
		vad,
		chunks,
		interim,
		|samples, kind| emit(&samples, kind),
		&on_activity,
	);
}

/// Feeds 16 kHz audio to VAD without waiting for speech recognition.
fn segment(
	vad: &VoiceActivityDetector,
	chunks: impl IntoIterator<Item = Vec<f32>>,
	interim: impl Fn() -> bool,
	mut emit: impl FnMut(Vec<f32>, Kind),
	on_activity: impl Fn(Activity),
) {
	on_activity(Activity::Waiting);
	let mut audio = audio::Audio::default();
	let mut speech_start = None;
	let mut since_partial = 0;
	let mut active = 0;
	let mut pause = Pause::default();
	// The latest early decode's number and where its audio ended.
	let mut early = None;
	let mut earlies = 0;
	let drain = |emit: &mut dyn FnMut(Vec<f32>, Kind),
	             audio: &mut audio::Audio,
	             early: &mut Option<(u64, usize)>| {
		let mut finished = false;
		while let Some(segment) = vad.front() {
			vad.pop();
			let (start, len) = (segment.start().max(0) as usize, segment.samples().len());
			// Reusable only if VAD heard no speech after the early decode's audio ended.
			let covered = early.take().filter(|&(_, heard)| start + len <= heard);
			emit(
				audio.finish(start, len),
				Kind::Final(covered.map(|(n, _)| n)),
			);
			finished = true;
		}
		finished
	};
	for chunk in chunks {
		audio.push(&chunk);
		vad.accept_waveform(&chunk);
		if active >= FORCE_FINAL_AFTER {
			// Spelled out so the benchmark keeps one anchor at the end-of-stream flush.
			VoiceActivityDetector::flush(vad);
		}
		if drain(&mut emit, &mut audio, &mut early) {
			speech_start = None;
			since_partial = 0;
			active = 0;
			pause = Pause::default();
		}
		let paused = pause.update(&chunk);
		if vad.detected() {
			let start = *speech_start.get_or_insert_with(|| audio.onset());
			since_partial += chunk.len();
			active += chunk.len();
			if !paused {
				// Speech resumed; the next pause gets its own early decode.
				early = None;
			}
			// A pause is usually the end: decode it now instead of after VAD's silence wait.
			// Partials wait pauses out.
			let kind = if paused && early.is_none() {
				earlies += 1;
				early = Some((earlies, audio.end()));
				Some(Kind::Early(earlies))
			} else if since_partial >= PARTIAL_EVERY && !paused && interim() {
				since_partial = 0;
				Some(Kind::Partial)
			} else {
				None
			};
			if let Some(kind) = kind {
				emit(audio.interim(start), kind);
			}
		} else {
			// Detection ended; a blip too short for a segment must not leak into the next one.
			since_partial = 0;
			active = 0;
			speech_start = None;
			pause = Pause::default();
			early = None;
		}
		audio.prune(speech_start);
		on_activity(if vad.detected() {
			Activity::Listening
		} else {
			Activity::Waiting
		});
	}
	vad.flush();
	drain(&mut emit, &mut audio, &mut early);
	on_activity(Activity::Waiting);
}

fn decode(recognizer: &OfflineRecognizer, samples: &[f32]) -> String {
	let stream = recognizer.create_stream();
	stream.set_option("language", "English");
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
	tx: mpsc::SyncSender<(Vec<f32>, bool)>,
	error: Arc<Mutex<Option<String>>>,
	input_peak: Arc<AtomicU32>,
	input_gain: Arc<AtomicU32>,
	open: impl Fn() -> bool + Send + 'static,
) -> anyhow::Result<cpal::Stream>
where
	T: SizedSample,
	f32: FromSample<T>,
{
	let channels = config.channels as usize;
	Ok(device.build_input_stream::<T, _, _>(
		*config,
		move |data: &[T], _| {
			let gain = f32::from_bits(input_gain.load(Ordering::Relaxed));
			// Never block the audio callback; a full backlog drops this buffer.
			let _ = tx.try_send(capture(data, channels, &open, &input_peak, gain));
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

fn capture<T>(
	data: &[T],
	channels: usize,
	open: impl FnOnce() -> bool,
	peak: &AtomicU32,
	gain: f32,
) -> (Vec<f32>, bool)
where
	T: SizedSample,
	f32: FromSample<T>,
{
	// Gate state belongs to capture time, even when recognition is processing older audio.
	let active = open();
	let (mono, level) = downmix(data, channels, gain);
	peak.fetch_max(level.to_bits(), Ordering::Relaxed);
	(mono, active)
}

fn downmix<T>(data: &[T], channels: usize, gain: f32) -> (Vec<f32>, f32)
where
	T: SizedSample,
	f32: FromSample<T>,
{
	let mut peak = 0.0_f32;
	let mono = data
		.chunks(channels)
		.map(|frame| {
			let sample = frame.iter().map(|&s| s.to_sample::<f32>()).sum::<f32>() / channels as f32;
			if !sample.is_finite() {
				peak = peak.max(sample.abs());
				return 0.0;
			}
			let sample = (sample * gain).clamp(-1.0, 1.0);
			peak = peak.max(sample.abs());
			sample
		})
		.collect();
	(mono, peak.min(1.0))
}

#[test]
fn gate_state_is_kept_with_audio_while_recognition_is_busy() {
	let gate = AtomicBool::new(true);
	let peak = AtomicU32::new(0);
	let (tx, rx) = mpsc::channel();
	let open = || gate.load(Ordering::Relaxed);
	tx.send(capture(&[0.25_f32], 1, open, &peak, 1.0)).unwrap();
	gate.store(false, Ordering::Relaxed);
	tx.send(capture(&[0.5_f32], 1, open, &peak, 1.0)).unwrap();
	gate.store(true, Ordering::Relaxed);
	assert_eq!(rx.recv().unwrap(), (vec![0.25], true));
	assert_eq!(rx.recv().unwrap(), (vec![0.5], false));
	assert_eq!(f32::from_bits(peak.load(Ordering::Relaxed)), 0.5);
}

#[test]
fn manual_gain_changes_audio_and_meter_together_even_with_the_gate_closed() {
	let peak = AtomicU32::new(0);
	for db in [-20.0, 0.0, 6.0] {
		peak.store(0, Ordering::Relaxed);
		let (audio, active) = capture(&[0.25_f32, -0.125], 1, || false, &peak, gain_multiplier(db));
		let measured = f32::from_bits(peak.swap(0, Ordering::Relaxed));
		let expected = 0.25 * 10.0_f32.powf(db / 20.0);
		assert!(!active);
		assert!((measured - expected).abs() < 0.00001);
		assert_eq!(audio[0], measured);
		assert_eq!(audio[1], -measured / 2.0);
	}
	let (audio, _) = capture(&[0.5_f32, -0.5], 1, || true, &peak, gain_multiplier(30.0));
	assert_eq!(audio, [1.0, -1.0]);
	assert_eq!(f32::from_bits(peak.load(Ordering::Relaxed)), 1.0);
	for db in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
		assert_eq!(gain_multiplier(db), 1.0);
	}
	assert_eq!(gain_multiplier(100.0), gain_multiplier(MAX_INPUT_GAIN_DB));
	assert_eq!(gain_multiplier(-100.0), gain_multiplier(MIN_INPUT_GAIN_DB));
}

#[test]
fn input_meter_preserves_audio_and_holds_peaks_between_reads() {
	let peak = AtomicU32::new(0);
	let (mono, level) = downmix(&[0.25_f32, 0.75, -1.0, -0.5], 2, 1.0);
	assert_eq!(mono, [0.5, -0.75]);
	assert_eq!(level, 0.75);
	peak.fetch_max(level.to_bits(), Ordering::Relaxed);
	let (mono, level) = downmix(&[8192_i16, -8192], 1, 1.0);
	assert_eq!(mono, [0.25, -0.25]);
	peak.fetch_max(level.to_bits(), Ordering::Relaxed);
	assert_eq!(f32::from_bits(peak.swap(0, Ordering::Relaxed)), 0.75);
	assert_eq!(f32::from_bits(peak.swap(0, Ordering::Relaxed)), 0.0);
	assert_eq!(
		downmix(&[f32::NAN, f32::INFINITY], 1, 1.0),
		(vec![0.0, 0.0], 1.0)
	);
	assert_eq!(downmix(&[] as &[f32], 1, 1.0).1, 0.0);
}

fn recognizer(dir: &Path, provider: &str) -> anyhow::Result<OfflineRecognizer> {
	OfflineRecognizer::create(&recognizer_config(dir, provider)?)
		.context("failed to load speech model")
}

fn recognizer_config(dir: &Path, provider: &str) -> anyhow::Result<OfflineRecognizerConfig> {
	let mut config = OfflineRecognizerConfig::default();
	config.feat_config.sample_rate = RATE;
	config.decoding_method = Some("greedy_search".into());
	let model = &mut config.model_config;
	model.num_threads = 4;
	model.provider = Some(provider.into());
	let gpu = provider.split(':').next() != Some("cpu");
	let variant = if gpu { "q8" } else { "int8" };
	if dir.join("tokens.txt").is_file() {
		model.transducer.encoder = Some(model_file(dir, &format!("encoder.{variant}.onnx"))?);
		model.transducer.decoder = Some(model_file(dir, &format!("decoder.{variant}.onnx"))?);
		model.transducer.joiner = Some(model_file(dir, &format!("joiner.{variant}.onnx"))?);
		model.tokens = Some(model_file(dir, "tokens.txt")?);
		model.model_type = Some("nemo_transducer".into());
		return Ok(config);
	}
	config.feat_config.feature_dim = 128;
	model.qwen3_asr.conv_frontend = Some(model_file(dir, "conv_frontend.onnx")?);
	model.qwen3_asr.encoder = Some(model_file(dir, &format!("encoder.{variant}.onnx"))?);
	if gpu && dir.join("encoder.q8-features-v1.onnx").is_file() {
		model.qwen3_asr.encoder = Some(model_file(dir, "encoder.q8-features-v1.onnx")?);
	}
	model.qwen3_asr.decoder = Some(model_file(dir, &format!("decoder.{variant}.onnx"))?);
	if gpu && dir.join("decoder.q8-cache-v2.onnx").is_file() {
		model.qwen3_asr.decoder = Some(model_file(dir, "decoder.q8-cache-v2.onnx")?);
	}
	for name in ["encoder", "decoder"] {
		model_file(dir, &format!("{name}.{variant}.onnx.data"))?;
	}
	for name in [
		"tokenizer/vocab.json",
		"tokenizer/merges.txt",
		"tokenizer/tokenizer_config.json",
	] {
		model_file(dir, name)?;
	}
	model.qwen3_asr.tokenizer = Some(dir.join("tokenizer").to_string_lossy().into_owned());
	model.model_type = Some("qwen3_asr".into());
	Ok(config)
}

fn vad(path: &Path) -> anyhow::Result<VoiceActivityDetector> {
	anyhow::ensure!(path.is_file(), "VAD model {} not found", path.display());
	let config = VadModelConfig {
		silero_vad: SileroVadModelConfig {
			model: Some(path.to_string_lossy().into_owned()),
			threshold: 0.5,
			// Offline replay (120 trials): 0.4 s raised WER 2.86→3.33% and split 10 utterances.
			min_silence_duration: 0.5,
			min_speech_duration: 0.25,
			window_size: 512,
			// Prefer a quicker endpoint after 15 s; this does not force a segment boundary.
			max_speech_duration: 15.0,
		},
		sample_rate: RATE,
		num_threads: 1,
		// Tiny VAD windows cost more to dispatch to WebGPU than to run on CPU.
		provider: Some("cpu".into()),
		..Default::default()
	};
	VoiceActivityDetector::create(&config, 30.0).context("failed to load VAD model")
}

fn model_file(dir: &Path, name: &str) -> anyhow::Result<String> {
	let path = dir.join(name);
	anyhow::ensure!(
		path.is_file(),
		"{} not found; install the selected speech model in Downloads",
		path.display()
	);
	Ok(path.to_string_lossy().into_owned())
}

#[test]
fn parakeet_config_uses_transducer_and_requires_the_selected_variant() {
	let dir = std::env::temp_dir().join(format!("poibox-parakeet-files-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	std::fs::write(dir.join("tokens.txt"), "").unwrap();
	for (provider, variant) in [("cpu:/config", "int8"), ("webgpu:/config", "q8")] {
		assert!(recognizer_config(&dir, provider).is_err());
		for name in ["encoder", "decoder", "joiner"] {
			std::fs::write(dir.join(format!("{name}.{variant}.onnx")), "").unwrap();
		}
		let config = recognizer_config(&dir, provider).unwrap();
		assert_eq!(config.feat_config.feature_dim, 80);
		assert_eq!(
			config.model_config.model_type.as_deref(),
			Some("nemo_transducer")
		);
		assert_eq!(config.model_config.provider.as_deref(), Some(provider));
		assert!(
			config
				.model_config
				.transducer
				.encoder
				.unwrap()
				.ends_with(&format!("encoder.{variant}.onnx"))
		);
	}
	std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fourier_config_requires_matching_cpu_or_gpu_weights_and_sidecars() {
	let dir = std::env::temp_dir().join(format!("poibox-stt-model-files-{}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
	let files = [
		"conv_frontend.onnx",
		"encoder.int8.onnx",
		"decoder.int8.onnx",
		"encoder.int8.onnx.data",
		"decoder.int8.onnx.data",
		"tokenizer/vocab.json",
		"tokenizer/merges.txt",
		"tokenizer/tokenizer_config.json",
	];
	for name in files {
		std::fs::write(dir.join(name), "").unwrap();
	}
	for (provider, expected) in [("cpu", "cpu"), ("cpu:/config", "cpu:/config")] {
		let config = recognizer_config(&dir, provider).unwrap();
		assert_eq!(config.feat_config.feature_dim, 128);
		assert_eq!(config.model_config.provider.as_deref(), Some(expected));
		assert_eq!(config.model_config.model_type.as_deref(), Some("qwen3_asr"));
		assert!(
			config
				.model_config
				.qwen3_asr
				.encoder
				.unwrap()
				.ends_with("encoder.int8.onnx")
		);
		assert_eq!(config.model_config.qwen3_asr.max_new_tokens, 128);
	}
	assert!(recognizer_config(&dir, "webgpu:/config").is_err());
	for name in [
		"encoder.q8.onnx",
		"decoder.q8.onnx",
		"encoder.q8.onnx.data",
		"decoder.q8.onnx.data",
	] {
		std::fs::write(dir.join(name), "").unwrap();
	}
	let config = recognizer_config(&dir, "webgpu:/config").unwrap();
	assert_eq!(
		config.model_config.provider.as_deref(),
		Some("webgpu:/config")
	);
	assert!(
		config
			.model_config
			.qwen3_asr
			.encoder
			.unwrap()
			.ends_with("encoder.q8.onnx")
	);
	std::fs::remove_file(dir.join("decoder.q8.onnx.data")).unwrap();
	assert!(recognizer_config(&dir, "webgpu:/config").is_err());
	for name in files {
		std::fs::remove_file(dir.join(name)).unwrap();
		assert!(recognizer_config(&dir, "cpu").is_err(), "missing {name}");
		std::fs::write(dir.join(name), "").unwrap();
	}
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
	let (tx, rx) = mpsc::sync_channel(64);
	let error = Arc::new(Mutex::new(None));
	let input_peak = Arc::new(AtomicU32::new(0));
	let stream = build::<f32>(
		&device,
		&supported.config(),
		tx,
		error.clone(),
		input_peak.clone(),
		Arc::new(AtomicU32::new(1.0_f32.to_bits())),
		|| true,
	)
	.unwrap();
	stream.play().unwrap();
	let (captured, active) = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
	assert!(active);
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

#[test]
#[ignore = "needs WebGPU, Fourier Q8 models and POIBOX_TEST_WAV; checks native decoder placement"]
fn fourier_keeps_token_indices_on_cpu_and_decoder_cache_on_gpu() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "webgpu".into());
	assert_eq!(provider.split(':').next(), Some("webgpu"));
	let dir = std::env::temp_dir().join(format!("poibox-fourier-placement-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	let mut config = provider
		.split_once(':')
		.map_or_else(String::new, |(_, file)| {
			std::fs::read_to_string(file).unwrap()
		});
	config.push_str(&format!(
		"\nProfilingFilePrefix={}\n",
		dir.join("model").display()
	));
	let file = dir.join("provider.txt");
	std::fs::write(&file, config).unwrap();
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = true;
	poibox_setup::prepare_fourier_gpu_cache(&paths.speech()).unwrap();
	let recognizer = recognizer(&paths.speech(), &format!("webgpu:{}", file.display())).unwrap();
	let wave = sherpa_onnx::Wave::read(&std::env::var("POIBOX_TEST_WAV").unwrap()).unwrap();
	let samples = if wave.sample_rate() == RATE {
		wave.samples().to_vec()
	} else {
		LinearResampler::create(wave.sample_rate(), RATE)
			.unwrap()
			.resample(wave.samples(), true)
	};
	assert!(!decode(&recognizer, &samples).is_empty());
	drop(recognizer);
	let mut casts = 0;
	let mut updates = 0;
	let mut cache_uploads = 0;
	let mut projections = 0;
	let mut feature_lengths = 0;
	let mut feature_downloads = 0;
	for entry in std::fs::read_dir(&dir).unwrap().flatten() {
		if entry
			.path()
			.extension()
			.is_none_or(|extension| extension != "json")
		{
			continue;
		}
		let events: Vec<serde_json::Value> =
			serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
		for event in &events {
			if event["name"] == "poibox_features/valid_length_kernel_time" {
				assert_eq!(event["args"]["provider"], "WebGpuExecutionProvider");
				feature_lengths += 1;
			}
			if event["args"]["op_name"] == "MemcpyToHost"
				&& event["args"]["input_type_shape"]
					.as_array()
					.is_some_and(|types| {
						types.iter().any(|shape| {
							shape
								.get("float")
								.and_then(serde_json::Value::as_array)
								.is_some_and(|dims| {
									dims.len() == 3
										&& dims[1].as_u64().is_some_and(|n| n > 1)
										&& dims[2]
											.as_u64()
											.is_some_and(|n| (256..10_000).contains(&n))
								})
						})
					}) {
				feature_downloads += 1;
			}
		}
		if !events
			.iter()
			.any(|event| event["name"] == "/CumSum_kernel_time")
		{
			continue;
		}
		for event in events {
			if event["name"]
				.as_str()
				.is_some_and(|name| name.starts_with("/lm_head/"))
				&& event["args"]["op_name"] == "MatMulNBits"
			{
				let shapes = event["args"]["input_type_shape"].as_array().unwrap();
				let shape = shapes[0]
					.as_object()
					.unwrap()
					.values()
					.next()
					.unwrap()
					.as_array()
					.unwrap();
				assert_eq!(shape[1], 1, "projection includes unused prompt positions");
				projections += 1;
			}
			if event["name"] == "/Cast_2_kernel_time" {
				assert_eq!(event["args"]["provider"], "CPUExecutionProvider");
				casts += 1;
			}
			if event["args"]["op_name"] == "ScatterND"
				&& event["name"]
					.as_str()
					.is_some_and(|name| name.starts_with("poibox_kv/cache_"))
			{
				assert_eq!(event["args"]["provider"], "WebGpuExecutionProvider");
				updates += 1;
			}
			if event["args"]["op_name"] == "MemcpyFromHost"
				&& event["args"]["input_type_shape"]
					.as_array()
					.is_some_and(|types| {
						types
							.iter()
							.filter_map(serde_json::Value::as_object)
							.flat_map(|shape| shape.values())
							.filter_map(serde_json::Value::as_array)
							.any(|shape| shape.len() == 4 && shape[1].as_i64() == Some(512))
					}) {
				cache_uploads += 1;
			}
		}
	}
	assert!(casts > 1, "multiple decoder iterations required");
	assert!(updates > 0, "GPU cache updates absent from profile");
	assert!(projections > 1, "last-token projection missing");
	assert!(feature_lengths > 0, "GPU prefix reduction missing");
	assert_eq!(feature_downloads, 0, "audio embeddings downloaded to CPU");
	assert!(
		cache_uploads <= updates / casts,
		"cache uploaded on later tokens: {cache_uploads} uploads, {updates} updates, {casts} tokens"
	);
	std::fs::remove_dir_all(dir).unwrap();
}

/// Needs models and POIBOX_TEST_WAV pointing to the public JFK "ask not" WAV;
/// run with `cargo test -p poibox_stt transcribes_test_wav -- --ignored`.
#[test]
#[ignore = "needs models and POIBOX_TEST_WAV (JFK ask-not recording)"]
fn transcribes_test_wav() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let recognizer = recognizer(&paths.speech(), &provider).unwrap();
	let wav = std::path::PathBuf::from(std::env::var("POIBOX_TEST_WAV").unwrap());
	let wave = sherpa_onnx::Wave::read(wav.to_str().unwrap()).unwrap();
	let samples = if wave.sample_rate() == RATE {
		wave.samples().to_vec()
	} else {
		LinearResampler::create(wave.sample_rate(), RATE)
			.unwrap()
			.resample(wave.samples(), true)
	};
	let vad = vad(&paths.data.join("models/silero_vad.onnx")).unwrap();
	// 100 ms chunks plus trailing silence, as a recording device would deliver.
	let chunk = RATE as usize / 10;
	let chunks = samples
		.chunks(chunk)
		.map(<[f32]>::to_vec)
		.chain(std::iter::repeat_n(vec![0.0; chunk], 20));
	let mut heard = Vec::new();
	let activity = std::cell::RefCell::new(Vec::new());
	transcribe(
		&recognizer,
		&vad,
		chunks,
		|| true,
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
		*is_final && last.to_lowercase().contains("ask not"),
		"heard {heard:?}"
	);
	assert!(heard.iter().any(|(_, f)| !f), "no live text in {heard:?}");
}

#[test]
#[ignore = "needs models and POIBOX_TEST_WAV with more than 1.5 seconds of speech"]
fn interim_decoding_follows_live_setting_without_changing_finals() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let recognizer = recognizer(&paths.speech(), &provider).unwrap();
	let vad = vad(&paths.data.join("models/silero_vad.onnx")).unwrap();
	let wave = sherpa_onnx::Wave::read(&std::env::var("POIBOX_TEST_WAV").unwrap()).unwrap();
	let samples = if wave.sample_rate() == RATE {
		wave.samples().to_vec()
	} else {
		LinearResampler::create(wave.sample_rate(), RATE)
			.unwrap()
			.resample(wave.samples(), true)
	};
	let interim = AtomicBool::new(false);
	let chunk = RATE as usize / 100;
	let chunks = [false, true, false].into_iter().flat_map(|enabled| {
		let interim = &interim;
		samples
			.chunks(chunk)
			.map(<[f32]>::to_vec)
			.chain(std::iter::repeat_n(vec![0.0; chunk], 200))
			.inspect(move |_| {
				interim.store(enabled, Ordering::Relaxed);
			})
	});
	let mut finals = Vec::new();
	let partials = std::cell::Cell::new(0);
	transcribe(
		&recognizer,
		&vad,
		chunks,
		|| interim.load(Ordering::Relaxed),
		|text, is_final| {
			if is_final {
				finals.push(text);
			} else {
				assert!(interim.load(Ordering::Relaxed));
			}
		},
		|activity| {
			if activity == Activity::Processing(INTERIM) {
				assert!(
					interim.load(Ordering::Relaxed),
					"disabled partial reached inference"
				);
				partials.set(partials.get() + 1);
			}
		},
	);
	assert!(partials.get() > 0, "no interim inference after enabling");
	assert_eq!(finals.len(), 3, "expected one final per copy: {finals:?}");
	// Early decodes end at a pause, so each copy's VAD window alignment can shift
	// trailing silence by a few milliseconds and move a comma; words must not change.
	let words = |text: &String| {
		text.to_lowercase()
			.split(|c: char| !c.is_alphanumeric() && c != '\'')
			.filter(|word| !word.is_empty())
			.map(str::to_owned)
			.collect::<Vec<_>>()
	};
	assert!(
		finals.iter().all(|text| words(text) == words(&finals[0])),
		"{finals:?}"
	);
}

/// Compare VAD boundaries with the complete recording, without capture or output.
#[test]
#[ignore = "needs models, POIBOX_TEST_WAV and POIBOX_TEST_OPENING (the repeated opening word)"]
fn preserves_recorded_sentence_openings() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let recognizer = recognizer(&paths.speech(), &provider).unwrap();
	let wave = sherpa_onnx::Wave::read(&std::env::var("POIBOX_TEST_WAV").unwrap()).unwrap();
	assert_eq!(wave.sample_rate(), RATE);
	let reference = decode(&recognizer, wave.samples());
	let words = |text: &str| {
		text.split_whitespace()
			.map(|w| {
				// Count retained opening words, allowing decoder contraction changes.
				w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
					.split('\'')
					.next()
					.unwrap()
					.to_lowercase()
			})
			.collect::<Vec<_>>()
	};
	let opening = std::env::var("POIBOX_TEST_OPENING").unwrap();
	let opening = words(&opening);
	let first = opening.first().expect("specify the repeated opening word");
	let reference_words = words(&reference);
	let expected = reference_words.iter().filter(|word| *word == first).count();
	assert!(
		expected > 0,
		"opening word missing from full recording: {reference}"
	);
	for chunk in [85, RATE as usize / 10] {
		let vad = vad(&paths.data.join("models/silero_vad.onnx")).unwrap();
		let chunks = wave
			.samples()
			.chunks(chunk)
			.map(<[f32]>::to_vec)
			.chain(std::iter::repeat_n(
				vec![0.0; chunk],
				RATE as usize * 2 / chunk,
			));
		let mut heard = Vec::new();
		transcribe(
			&recognizer,
			&vad,
			chunks,
			|| true,
			|text, final_| {
				if final_ {
					heard.push(text);
				}
			},
			|_| {},
		);
		let text = heard.join(" ");
		println!("chunk={chunk}: {text}");
		assert!(
			words(&text).iter().filter(|word| *word == first).count() >= expected,
			"sentence openings missing: full={reference:?}, segmented={text:?}"
		);
	}
}
