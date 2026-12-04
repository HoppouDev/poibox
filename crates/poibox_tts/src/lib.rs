//! Speaks text with Kokoro (sherpa-onnx) on a chosen output device.

mod espeak;
mod voices;
mod vrchat;

pub use voices::{DEFAULT_VOICE, VOICES, VoicePreset, voice_preset};
pub use vrchat::VrchatOutput;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use anyhow::{Context, anyhow, ensure};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use sherpa_onnx::{
	GenerationConfig, LinearResampler, OfflineTts, OfflineTtsConfig, OfflineTtsKokoroModelConfig,
	OfflineTtsModelConfig,
};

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
	tx: mpsc::Sender<Utterance>,
	/// Voice code the worker switches to before its next utterance.
	voice: Arc<Mutex<String>>,
	running: Arc<AtomicBool>,
}

impl Drop for Playback {
	fn drop(&mut self) {
		self.running.store(false, Ordering::Relaxed);
		// Wake an idle worker even when Speaker clones still hold the sender.
		let _ = self.tx.send(Utterance::new(""));
	}
}

struct Utterance {
	id: u64,
	text: String,
	/// Plays this audio file instead of speaking `text`.
	sound: Option<std::path::PathBuf>,
	/// Told each sentence as it is queued, or the whole text if no audio comes.
	on_sentence: Option<OnSentence>,
	/// Speaks with this voice instead of the playback's current one.
	voice: Option<String>,
	queued: Instant,
}

/// Receives each sentence's text, how long until it starts playing, and how long it plays.
pub type OnSentence = Box<dyn FnMut(&str, std::time::Duration, std::time::Duration) + Send>;

impl Utterance {
	fn new(text: &str) -> Self {
		static NEXT_ID: AtomicU64 = AtomicU64::new(1);
		Self {
			id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
			text: text.to_owned(),
			sound: None,
			on_sentence: None,
			voice: None,
			queued: Instant::now(),
		}
	}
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
		voice_code: &str,
		on_stage: impl Fn(Option<&'static str>) + Send + 'static,
	) -> anyhow::Result<Self> {
		on_stage(Some("Loading speech synthesis model"));
		let preset = voice_preset(voice_code)
			.with_context(|| format!("Unknown Kokoro voice {voice_code:?}"))?;
		espeak::check(espeak_dir)?;
		if !provider.starts_with("cpu") {
			poibox_setup::prepare_kokoro_gpu_noise(model_dir)?;
		}
		static MODEL: poibox_setup::ModelCache<Voice> = poibox_setup::ModelCache::new();
		let mut voice = MODEL.get(model_dir, provider, || {
			Voice::load(model_dir, espeak_dir, provider, preset)
		})?;
		voice.set_preset(preset)?;
		let requested = Arc::new(Mutex::new(voice_code.to_owned()));
		let wanted = requested.clone();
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
			tracing::info!(
				output = outputs.len(),
				backend = ?host.id(),
				rate = config.sample_rate,
				channels = config.channels,
				format = ?supported.sample_format(),
				"speech output initialized"
			);
			let resampler =
				LinearResampler::create(voice.tts.sample_rate(), config.sample_rate as i32)
					.context("failed to create resampler")?;
			let queue = Arc::new(Mutex::new(VecDeque::new()));
			let failed = Arc::new(AtomicBool::new(false));
			let stream = match supported.sample_format() {
				SampleFormat::F32 => build::<f32>(&device, &config, queue.clone(), failed.clone())?,
				SampleFormat::I16 => build::<i16>(&device, &config, queue.clone(), failed.clone())?,
				SampleFormat::U16 => build::<u16>(&device, &config, queue.clone(), failed.clone())?,
				other => return Err(anyhow!("unsupported sample format {other}")),
			};
			stream.play()?;
			streams.push(stream);
			outputs.push((resampler, queue, config.sample_rate, failed));
		}

		let (tx, rx) = mpsc::channel::<Utterance>();
		let running = Arc::new(AtomicBool::new(true));
		let active = running.clone();
		on_stage(None);
		// Drop cancels queued work and wakes this thread, including with live Speaker clones.
		std::thread::spawn(move || {
			// The Kokoro callback must be 'static; it runs on this thread during generation.
			let outputs = std::rc::Rc::new(outputs);
			for utterance in rx {
				if !active.load(Ordering::Relaxed) || !primary_alive(&outputs) {
					break;
				}
				let Utterance {
					id,
					text,
					sound,
					mut on_sentence,
					voice: own_voice,
					queued,
				} = utterance;
				let code = own_voice.unwrap_or_else(|| wanted.lock().unwrap().clone());
				if code != voice.preset.code {
					match voice_preset(&code)
						.with_context(|| format!("Unknown Kokoro voice {code:?}"))
						.and_then(|preset| voice.set_preset(preset))
					{
						Ok(()) => tracing::info!(voice = code, "speech voice changed"),
						Err(error) => tracing::warn!("could not change voice: {error:#}"),
					}
				}
				if let Some(path) = sound {
					match decode(&path) {
						Ok((samples, rate)) => {
							let Some(delay) = queue_sound(&outputs, &samples, rate, &active) else {
								break;
							};
							tracing::info!(utterance = id, path = %path.display(), "sound queued for playback");
							if let Some(notify) = on_sentence.as_mut() {
								notify(
									&text,
									delay,
									std::time::Duration::from_secs_f64(
										samples.len() as f64 / f64::from(rate),
									),
								);
							}
						}
						Err(error) => {
							tracing::warn!(path = %path.display(), "could not play sound: {error:#}");
							// No audio comes: report the whole text, as for speech, so captions follow.
							if let Some(notify) = on_sentence.as_mut() {
								notify(&text, std::time::Duration::ZERO, std::time::Duration::ZERO);
							}
						}
					}
					continue;
				}
				let _span = tracing::info_span!("speech", utterance = id).entered();
				tracing::info!(
					utterance = id,
					queue_wait_ms = queued.elapsed().as_secs_f64() * 1000.,
					"speech synthesis started"
				);
				on_stage(Some("Synthesizing speech"));
				let generating_outputs = outputs.clone();
				let mut first = true;
				// Shared with the chunk callback, which must be 'static.
				let notify = std::rc::Rc::new(std::cell::RefCell::new(on_sentence.take()));
				let spoke = std::rc::Rc::new(std::cell::Cell::new(false));
				let (sentence_notify, sentence_spoke) = (notify.clone(), spoke.clone());
				// Each sentence plays as soon as it is generated, while later ones are synthesized.
				let kokoro_rate = voice.tts.sample_rate() as f64;
				let generating = active.clone();
				voice.generate(&text, move |chunk, sentence| {
					let outputs = generating_outputs.as_slice();
					if !wait_for_room(outputs, &generating) {
						return false;
					}
					let delay = buffered(outputs);
					let length =
						std::time::Duration::from_secs_f64(chunk.len() as f64 / kokoro_rate);
					for (output_index, (resampler, queue, rate, failed)) in
						outputs.iter().enumerate()
					{
						if failed.load(Ordering::Relaxed) {
							continue;
						}
						let resampling = Instant::now();
						let samples = resampler.resample(chunk, true);
						let resample_ms = resampling.elapsed().as_secs_f64() * 1000.;
						let mut output = queue.lock().unwrap();
						if failed.load(Ordering::Relaxed) {
							continue;
						}
						let buffered_ms = output.len() as f64 * 1000. / f64::from(*rate);
						output.extend(samples);
						drop(output);
						tracing::info!(
							utterance = id,
							output = output_index,
							first,
							resample_ms,
							buffered_ms,
							since_queued_ms = queued.elapsed().as_secs_f64() * 1000.,
							"speech ready for playback"
						);
					}
					sentence_spoke.set(true);
					if let Some(notify) = sentence_notify.borrow_mut().as_mut()
						&& !sentence.is_empty()
					{
						notify(sentence, delay, length);
					}
					first = false;
					true
				});
				if !spoke.get()
					&& active.load(Ordering::Relaxed)
					&& primary_alive(&outputs)
					&& let Some(notify) = notify.borrow_mut().as_mut()
				{
					notify(&text, std::time::Duration::ZERO, std::time::Duration::ZERO);
				}
				on_stage(None);
			}
		});
		Ok(Self {
			_streams: streams,
			tx,
			voice: requested,
			running,
		})
	}

	/// A handle that queues speech on this playback from anywhere, until it is dropped.
	pub fn speaker(&self) -> Speaker {
		Speaker(self.tx.clone(), self.voice.clone())
	}

	/// Queues `text` to be spoken after anything already queued.
	pub fn say(&self, text: &str) {
		let utterance = Utterance::new(text);
		tracing::info!(
			utterance = utterance.id,
			characters = text.chars().count(),
			"speech queued"
		);
		let _ = self.tx.send(utterance);
	}

	/// Like [`Self::say`], reporting each sentence to `on_sentence` as it is queued.
	pub fn say_then(&self, text: &str, on_sentence: Option<OnSentence>) {
		let _ = self.tx.send(Utterance {
			on_sentence,
			..Utterance::new(text)
		});
	}

	/// Queues an audio file (WAV, MP3, Ogg Vorbis or FLAC) after anything already
	/// queued; `on_sentence` receives `text` when the file is queued.
	pub fn play_sound(&self, path: &Path, text: &str, on_sentence: Option<OnSentence>) {
		let _ = self.tx.send(Utterance {
			sound: Some(path.to_owned()),
			on_sentence,
			..Utterance::new(text)
		});
	}
}

/// How much synthesized audio may wait for playback before synthesis pauses.
const MAX_AHEAD: std::time::Duration = std::time::Duration::from_secs(30);

/// Longest poi sound decoded; longer files are cut, bounding memory and worker time.
const MAX_SOUND_SECONDS: usize = 30;

/// A playback device's resampler from Kokoro's rate, sample queue and rate.
type Output = (
	LinearResampler,
	Arc<Mutex<VecDeque<f32>>>,
	u32,
	Arc<AtomicBool>,
);

fn primary_alive(outputs: &[Output]) -> bool {
	outputs.first().is_some_and(|(_, queue, _, failed)| {
		!failed.load(Ordering::Relaxed) && Arc::strong_count(queue) > 1
	})
}

/// Pace every live device, including a slower monitor; Stop interrupts the wait.
fn wait_for_room(outputs: &[Output], active: &AtomicBool) -> bool {
	while active.load(Ordering::Relaxed) && primary_alive(outputs) {
		let ahead = outputs.iter().any(|(_, queue, rate, failed)| {
			!failed.load(Ordering::Relaxed)
				&& Arc::strong_count(queue) > 1
				&& queue.lock().unwrap().len() as f64 / f64::from(*rate) > MAX_AHEAD.as_secs_f64()
		});
		if !ahead {
			return true;
		}
		std::thread::sleep(std::time::Duration::from_millis(50));
	}
	false
}

/// Sounds share speech backpressure; one decoded file is bounded to 30 seconds.
fn queue_sound(
	outputs: &[Output],
	samples: &[f32],
	rate: u32,
	active: &AtomicBool,
) -> Option<std::time::Duration> {
	if !wait_for_room(outputs, active) {
		return None;
	}
	let delay = buffered(outputs);
	for (_, queue, output_rate, failed) in outputs {
		if failed.load(Ordering::Relaxed) {
			continue;
		}
		let Some(resampler) = LinearResampler::create(rate as i32, *output_rate as i32) else {
			continue;
		};
		let samples = resampler.resample(samples, true);
		let mut queue = queue.lock().unwrap();
		if !failed.load(Ordering::Relaxed) {
			queue.extend(samples);
		}
	}
	Some(delay)
}

#[test]
fn repeated_sounds_wait_for_playback_and_stop_cancels_the_queue() {
	let queue = Arc::new(Mutex::new(VecDeque::new()));
	let stream = queue.clone();
	let outputs = vec![(
		LinearResampler::create(1000, 1000).unwrap(),
		queue.clone(),
		1000,
		Arc::new(AtomicBool::new(false)),
	)];
	let active = AtomicBool::new(true);
	let samples = vec![0.0; 16_000];
	assert_eq!(
		queue_sound(&outputs, &samples, 1000, &active),
		Some(std::time::Duration::ZERO)
	);
	queue_sound(&outputs, &samples, 1000, &active).unwrap();
	assert!(buffered(&outputs) > MAX_AHEAD);
	let consumer = std::thread::spawn(move || {
		std::thread::sleep(std::time::Duration::from_millis(20));
		stream.lock().unwrap().drain(..16_000);
	});
	let delay = queue_sound(&outputs, &samples, 1000, &active).unwrap();
	consumer.join().unwrap();
	assert!(delay <= MAX_AHEAD);
	assert!(
		buffered(&outputs) <= MAX_AHEAD + std::time::Duration::from_secs(MAX_SOUND_SECONDS as u64)
	);
	let before = queue.lock().unwrap().len();
	active.store(false, Ordering::Relaxed);
	assert!(queue_sound(&outputs, &samples, 1000, &active).is_none());
	assert_eq!(queue.lock().unwrap().len(), before);
}

/// Audio already waiting on the primary output: how long until new audio starts.
fn buffered(outputs: &[Output]) -> std::time::Duration {
	outputs
		.first()
		.map_or(std::time::Duration::ZERO, |(_, queue, rate, _)| {
			std::time::Duration::from_secs_f64(
				queue.lock().unwrap().len() as f64 / f64::from(*rate),
			)
		})
}

/// Decodes an audio file to mono samples at its own rate.
fn decode(path: &Path) -> anyhow::Result<(Vec<f32>, u32)> {
	use symphonia::core::{
		codecs::audio::AudioDecoderOptions,
		errors::Error,
		formats::{FormatOptions, TrackType, probe::Hint},
		io::MediaSourceStream,
		meta::MetadataOptions,
	};
	let file = std::fs::File::open(path)?;
	let mut hint = Hint::new();
	if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
		hint.with_extension(extension);
	}
	let mut format = symphonia::default::get_probe().probe(
		&hint,
		MediaSourceStream::new(Box::new(file), Default::default()),
		FormatOptions::default(),
		MetadataOptions::default(),
	)?;
	let track = format
		.default_track(TrackType::Audio)
		.context("no audio track")?;
	let track_id = track.id;
	let params = track
		.codec_params
		.as_ref()
		.and_then(|p| p.audio())
		.context("no audio parameters")?;
	let mut decoder = symphonia::default::get_codecs()
		.make_audio_decoder(params, &AudioDecoderOptions::default())?;
	let (mut mono, mut rate) = (Vec::new(), 0);
	let mut interleaved = Vec::new();
	while let Some(packet) = format.next_packet()? {
		if packet.track_id != track_id {
			continue;
		}
		let buffer = match decoder.decode(&packet) {
			Ok(buffer) => buffer,
			Err(Error::DecodeError(_)) => continue,
			Err(error) => return Err(error.into()),
		};
		rate = buffer.spec().rate();
		let channels = buffer.spec().channels().count().max(1);
		interleaved.resize(buffer.samples_interleaved(), 0.0f32);
		buffer.copy_to_slice_interleaved(&mut interleaved);
		mono.extend(
			interleaved
				.chunks(channels)
				.map(|frame| frame.iter().sum::<f32>() / channels as f32),
		);
		if mono.len() >= rate as usize * MAX_SOUND_SECONDS {
			mono.truncate(rate as usize * MAX_SOUND_SECONDS);
			break;
		}
	}
	ensure!(rate > 0 && !mono.is_empty(), "no audio decoded");
	Ok((mono, rate))
}

#[test]
fn decodes_stereo_wav_to_mono_at_its_rate() {
	let frames: [[i16; 2]; 3] = [[16384, 0], [-16384, -16384], [0, 32767]];
	let data: Vec<u8> = frames
		.iter()
		.flatten()
		.flat_map(|s| s.to_le_bytes())
		.collect();
	let mut wav = b"RIFF".to_vec();
	wav.extend((36 + data.len() as u32).to_le_bytes());
	wav.extend(b"WAVEfmt ");
	for field in [16u32, 1 | 2 << 16, 22050, 22050 * 4, 4 | 16 << 16] {
		wav.extend(field.to_le_bytes());
	}
	wav.extend(b"data");
	wav.extend((data.len() as u32).to_le_bytes());
	wav.extend(data);
	let path = std::env::temp_dir().join(format!("poibox-decode-{}.wav", std::process::id()));
	std::fs::write(&path, wav).unwrap();
	let (mono, rate) = decode(&path).unwrap();
	std::fs::remove_file(path).unwrap();
	assert_eq!(rate, 22050);
	assert_eq!(mono.len(), 3);
	for (actual, expected) in mono.iter().zip([0.25, -0.5, 0.5]) {
		assert!((actual - expected).abs() < 0.001, "{mono:?}");
	}
}

/// Queues speech on a [`Playback`]; does nothing once it has been dropped.
#[derive(Clone)]
pub struct Speaker(mpsc::Sender<Utterance>, Arc<Mutex<String>>);

impl Speaker {
	pub fn say(&self, text: &str) {
		let _ = self.0.send(Utterance::new(text));
	}

	/// Like [`Self::say`] in voice `code` (empty: the current voice), leaving the
	/// current voice for later speech. Reports sentences with their playback delay.
	pub fn say_as(&self, text: &str, code: &str, on_sentence: Option<OnSentence>) {
		let _ = self.0.send(Utterance {
			voice: (!code.is_empty()).then(|| code.to_owned()),
			on_sentence,
			..Utterance::new(text)
		});
	}

	/// Uses `code` from the next utterance on; queued speech keeps its order.
	pub fn set_voice(&self, code: &str) {
		let mut voice = self.1.lock().unwrap();
		if *voice != code {
			code.clone_into(&mut voice);
		}
	}
}

#[test]
fn dropping_playback_cancels_and_wakes_with_surviving_speakers() {
	let (tx, rx) = mpsc::channel();
	let running = Arc::new(AtomicBool::new(true));
	let playback = Playback {
		_streams: Vec::new(),
		tx,
		voice: Arc::new(Mutex::new(DEFAULT_VOICE.to_owned())),
		running: running.clone(),
	};
	let speaker = playback.speaker();
	drop(playback);
	assert!(!running.load(Ordering::Relaxed));
	assert!(rx.try_recv().unwrap().text.is_empty());
	// Speaker clones cannot keep an idle synthesis worker asleep while holding its model.
	assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
	drop(rx);
	speaker.say("No playback remains.");
}

#[test]
fn alternate_voice_keeps_sentence_notifications_in_playback_order() {
	let (tx, rx) = mpsc::channel();
	let speaker = Speaker(tx, Arc::new(Mutex::new(DEFAULT_VOICE.to_owned())));
	let (sent, received) = mpsc::channel();
	let notify = |label: &'static str| {
		let sent = sent.clone();
		Some(Box::new(move |_: &str, delay, length| {
			sent.send((label, delay, length)).unwrap();
		}) as OnSentence)
	};
	speaker.say_as("My question.", "", notify("user"));
	speaker.say_as("The answer.", "bm_lewis", notify("Jarvis"));
	assert!(
		received.try_recv().is_err(),
		"wait for synthesis, not enqueue"
	);
	for (code, delay) in [(None, 0), (Some("bm_lewis"), 2)] {
		let mut utterance = rx.recv().unwrap();
		assert_eq!(utterance.voice.as_deref(), code);
		utterance.on_sentence.as_mut().unwrap()(
			&utterance.text,
			std::time::Duration::from_secs(delay),
			std::time::Duration::from_secs(2),
		);
	}
	assert_eq!(
		received.try_iter().collect::<Vec<_>>(),
		vec![
			(
				"user",
				std::time::Duration::ZERO,
				std::time::Duration::from_secs(2)
			),
			(
				"Jarvis",
				std::time::Duration::from_secs(2),
				std::time::Duration::from_secs(2)
			),
		]
	);
	assert_eq!(*speaker.1.lock().unwrap(), DEFAULT_VOICE);
}

/// British voices use the UK lexicon (and British eSpeak); the rest use the US one.
fn lexicon_file(preset: &VoicePreset) -> &'static str {
	if preset.code.starts_with('b') {
		"lexicon-gb-en.txt"
	} else {
		"lexicon-us-en.txt"
	}
}

/// Lowercase word to Kokoro phonemes, plus poibox's own additions.
fn read_lexicon(path: &Path) -> anyhow::Result<HashMap<String, String>> {
	let mut lexicon = HashMap::new();
	for line in std::fs::read_to_string(path)?.lines() {
		if let Some((word, phonemes)) = line.split_once(' ') {
			lexicon
				.entry(word.to_owned())
				.or_insert_with(|| phonemes.replace(' ', ""));
		}
	}
	lexicon.extend(EXTRA_LEXICON.map(|(w, p)| (w.to_owned(), p.to_owned())));
	Ok(lexicon)
}

/// Kokoro plus the pronunciations fed to it, so no word gets skipped.
struct Voice {
	tts: OfflineTts,
	preset: VoicePreset,
	/// Holds the US and UK lexicons, reread when a voice changes accent.
	model_dir: std::path::PathBuf,
	/// Lowercase word to Kokoro phonemes.
	lexicon: HashMap<String, String>,
	/// Characters the model has tokens for.
	tokens: HashSet<char>,
}

impl Voice {
	fn load(
		model_dir: &Path,
		espeak_dir: &Path,
		provider: &str,
		preset: &VoicePreset,
	) -> anyhow::Result<Self> {
		let file = |name: &str| {
			let path = model_dir.join(name);
			path.exists()
				.then(|| path.to_string_lossy().into_owned())
				.with_context(|| format!("{} not found", path.display()))
		};
		espeak::check(espeak_dir)?;
		let lexicon_path = file(lexicon_file(preset))?;
		let tokens_path = file("tokens.txt")?;
		let model = if provider.starts_with("cpu") {
			file("model.int8.onnx").or_else(|_| file("model.onnx"))?
		} else {
			poibox_setup::prepare_kokoro_gpu_noise(model_dir)?;
			file("model.q8-noise-v1.onnx")?
		};
		tracing::info!(
			provider = provider.split(':').next().unwrap_or(provider),
			voice = preset.code,
			model = %Path::new(&model).file_name().unwrap_or_default().to_string_lossy(),
			threads = 2,
			"loading speech synthesis model"
		);
		let config = OfflineTtsConfig {
			model: OfflineTtsModelConfig {
				kokoro: OfflineTtsKokoroModelConfig {
					model: Some(model),
					voices: Some(file("voices.bin")?),
					tokens: Some(tokens_path.clone()),
					lexicon: Some(lexicon_path.clone()),
					..OfflineTtsKokoroModelConfig::default()
				},
				// Measured: 2→4 threads cut synthesis ~12%; more threads gave nothing.
				num_threads: 4,
				provider: Some(provider.into()),
				..OfflineTtsModelConfig::default()
			},
			max_num_sentences: 1,
			..OfflineTtsConfig::default()
		};
		let tts =
			OfflineTts::create(&config).context("failed to load Kokoro text-to-speech model")?;
		ensure!(
			preset.id >= 0 && preset.id < tts.num_speakers(),
			"Voice {} is unavailable in the installed Kokoro model",
			preset.code
		);

		let lexicon = read_lexicon(Path::new(&lexicon_path))?;
		// Each line is "<symbol> <id>"; the space token's line starts with a space.
		let tokens = std::fs::read_to_string(&tokens_path)?
			.lines()
			.filter_map(|line| line.chars().next())
			.collect();
		Ok(Self {
			tts,
			preset: *preset,
			model_dir: model_dir.to_owned(),
			lexicon,
			tokens,
		})
	}

	/// Switches speaker without reloading the model; the lexicon follows the accent.
	fn set_preset(&mut self, preset: &VoicePreset) -> anyhow::Result<()> {
		ensure!(
			preset.id >= 0 && preset.id < self.tts.num_speakers(),
			"Voice {} is unavailable in the installed Kokoro model",
			preset.code
		);
		if lexicon_file(preset) != lexicon_file(&self.preset) {
			self.lexicon = read_lexicon(&self.model_dir.join(lexicon_file(preset)))?;
		}
		self.preset = *preset;
		Ok(())
	}

	/// Synthesizes `text`, passing each sentence's samples and text to `on_chunk` as soon as it is ready.
	fn generate(
		&self,
		text: &str,
		on_chunk: impl FnMut(&[f32], &str) -> bool + 'static,
	) -> Option<usize> {
		let pronunciation = Instant::now();
		let sentences = self.phonemize(text);
		let phonemize_ms = pronunciation.elapsed().as_secs_f64() * 1000.;
		if sentences.is_empty() {
			return None;
		}
		let notify = std::rc::Rc::new(std::cell::RefCell::new(on_chunk));
		let inference = Instant::now();
		let mut generated_samples = 0;
		let failed = std::rc::Rc::new(std::cell::Cell::new(false));
		for (sentence, phonemes) in sentences {
			let config = GenerationConfig {
				sid: self.preset.id,
				speed: 1.0,
				phoneme_codepoints: Some(vec![phonemes]),
				..GenerationConfig::default()
			};
			let notify = notify.clone();
			let callback_failed = failed.clone();
			// sherpa's C++ callback cannot unwind into Rust.
			let callback = move |chunk: &[f32], _progress: f32| {
				let keep_going = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
					notify.borrow_mut()(chunk, &sentence)
				}))
				.inspect_err(|_| {
					tracing::error!("speech chunk handler panicked; stopping this utterance")
				})
				.unwrap_or(false);
				callback_failed.set(!keep_going);
				keep_going
			};
			let audio = self.tts.generate_with_config("", &config, Some(callback));
			let Some(audio) = audio else {
				tracing::error!("Speech synthesis failed; stopping this utterance");
				return None;
			};
			if failed.get() {
				return None;
			}
			generated_samples += audio.samples().len();
			// Drop each waveform here: sherpa otherwise retains the whole response.
		}
		let inference_ms = inference.elapsed().as_secs_f64() * 1000.;
		tracing::info!(
			phonemize_ms,
			inference_ms,
			generated_samples,
			"speech model finished"
		);
		Some(generated_samples)
	}

	/// Each sentence's text and Kokoro phonemes as codepoints: lexicon words first, eSpeak NG for the rest.
	fn phonemize(&self, text: &str) -> Vec<(String, Vec<i32>)> {
		let is_punct = |c: char| !c.is_alphanumeric() && self.tokens.contains(&c);
		let words = text.split_whitespace().map(|item| {
			let core = item.trim_start_matches(is_punct);
			let lead = &item[..item.len() - core.len()];
			let core = core.trim_end_matches(is_punct);
			let trail = &item[lead.len() + core.len()..];
			let mut phonemes = lead.to_owned();
			if !core.is_empty() {
				match self.lexicon.get(&core.to_lowercase()) {
					Some(known) => phonemes.push_str(known),
					None => match espeak::phonemes(core, self.preset.code.starts_with('b')) {
						Some(fallback) => phonemes.extend(
							fallback
								.chars()
								.filter(|c| *c == ' ' || self.tokens.contains(c)),
						),
						None => tracing::debug!("no pronunciation for {core:?}"),
					},
				}
			}
			phonemes.push_str(trail);
			(
				item,
				phonemes.chars().map(|c| c as i32).collect(),
				trail.contains(['.', '!', '?']),
			)
		});
		speech_chunks(words)
	}
}

// Bound vocoder activations even for unpunctuated speech and generated replies.
const MAX_PHONEMES: usize = 128;
/// Nothing plays until the first chunk is synthesized, so a long first sentence ends
/// its chunk after about this many phonemes (half at a clause break); Kokoro
/// generates the rest faster than the first chunk plays.
const FIRST_PHONEMES: usize = 40;

/// Whether the first chunk ends after `words[0]`, given its phonemes so far,
/// leaving enough of the sentence to sound like a phrase of its own.
fn ends_first_chunk(words: &[(&str, Vec<i32>, bool)], length: usize) -> bool {
	let (word, _, ends_sentence) = &words[0];
	let enough = if word.ends_with([',', ';', ':']) {
		FIRST_PHONEMES / 2
	} else {
		FIRST_PHONEMES
	};
	if *ends_sentence || length < enough {
		return false;
	}
	let mut rest = 0;
	for (_, codes, ends_sentence) in &words[1..] {
		rest += 1 + codes.len();
		if *ends_sentence || rest >= FIRST_PHONEMES / 2 {
			break;
		}
	}
	rest >= FIRST_PHONEMES / 2
}

fn speech_chunks<'a>(
	words: impl IntoIterator<Item = (&'a str, Vec<i32>, bool)>,
) -> Vec<(String, Vec<i32>)> {
	let words: Vec<_> = words.into_iter().collect();
	let mut chunks = Vec::new();
	let mut text = Vec::new();
	let mut phonemes = Vec::new();
	for (index, (word, codes, ends_sentence)) in words.iter().enumerate() {
		if !phonemes.is_empty() && phonemes.len() + 1 + codes.len() > MAX_PHONEMES {
			chunks.push((text.join(" "), std::mem::take(&mut phonemes)));
			text.clear();
		}
		if codes.len() > MAX_PHONEMES {
			// Keep an oversized word's caption once, without dropping any pronunciation.
			for (index, part) in codes.chunks(MAX_PHONEMES).enumerate() {
				chunks.push((
					if index == 0 {
						(*word).to_owned()
					} else {
						String::new()
					},
					part.to_vec(),
				));
			}
			continue;
		}
		if !phonemes.is_empty() {
			phonemes.push(' ' as i32);
		}
		phonemes.extend(codes);
		text.push(*word);
		if (*ends_sentence
			|| chunks.is_empty() && ends_first_chunk(&words[index..], phonemes.len()))
			&& !phonemes.is_empty()
		{
			chunks.push((text.join(" "), std::mem::take(&mut phonemes)));
			text.clear();
		}
	}
	if !phonemes.is_empty() {
		chunks.push((text.join(" "), phonemes));
	}
	chunks
}

#[test]
fn long_speech_keeps_all_text_and_phonemes_in_bounded_chunks() {
	let words = (0..2000).map(|_| ("word", vec!['w' as i32; 20], false));
	let chunks = speech_chunks(words);
	assert!(chunks.len() > 1);
	assert_eq!(
		chunks
			.iter()
			.map(|(text, _)| text.split_whitespace().count())
			.sum::<usize>(),
		2000
	);
	assert!(
		chunks
			.iter()
			.all(|(_, codes)| !codes.is_empty() && codes.len() <= MAX_PHONEMES)
	);
	assert_eq!(
		chunks
			.iter()
			.flat_map(|(_, codes)| codes)
			.filter(|&&c| c == 'w' as i32)
			.count(),
		40_000
	);
	let chunks = speech_chunks([("巨大", vec![42; MAX_PHONEMES * 3 + 1], true)]);
	assert_eq!(
		chunks.iter().map(|(_, codes)| codes.len()).sum::<usize>(),
		MAX_PHONEMES * 3 + 1
	);
	assert_eq!(chunks[0].0, "巨大");
	assert!(chunks[1..].iter().all(|(text, _)| text.is_empty()));
	assert!(chunks.iter().all(|(_, codes)| codes.len() <= MAX_PHONEMES));
}

#[test]
fn long_first_sentences_start_playing_after_a_short_chunk() {
	let sentence = |n: usize| -> Vec<(&str, Vec<i32>, bool)> {
		(0..n)
			.map(|i| ("word", vec!['w' as i32; 5], i + 1 == n))
			.collect()
	};
	let words = |chunk: &(String, Vec<i32>)| chunk.0.split_whitespace().count();
	let chunks = speech_chunks(sentence(30));
	assert_eq!(chunks.iter().map(words).collect::<Vec<_>>(), [7, 21, 2]);
	let mut clause = sentence(30);
	clause[3].0 = "word,";
	assert_eq!(
		words(&speech_chunks(clause)[0]),
		4,
		"clause breaks end it sooner"
	);
	// A short remainder stays with its sentence; later sentences keep full chunks.
	assert_eq!(speech_chunks(sentence(9)).len(), 1);
	let later = speech_chunks(sentence(3).into_iter().chain(sentence(30)));
	assert_eq!(later.iter().map(words).collect::<Vec<_>>(), [3, 21, 9]);
}

#[cfg(test)]
fn generated_audio(voice: &Voice, text: &str) -> Vec<f32> {
	let samples = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
	let collected = samples.clone();
	let count = voice
		.generate(text, move |chunk, _| {
			collected.borrow_mut().extend_from_slice(chunk);
			true
		})
		.unwrap();
	let samples = std::rc::Rc::try_unwrap(samples).unwrap().into_inner();
	assert_eq!(count, samples.len());
	samples
}

#[cfg(all(test, target_os = "linux"))]
fn gpu_memory_bytes() -> Option<u64> {
	let mut clients = HashMap::new();
	for entry in std::fs::read_dir("/proc/self/fdinfo").ok()?.flatten() {
		let Ok(info) = std::fs::read_to_string(entry.path()) else {
			continue;
		};
		let client = info
			.lines()
			.find_map(|line| line.strip_prefix("drm-client-id:"));
		let memory = info
			.lines()
			.find_map(|line| line.strip_prefix("drm-memory-vram:"));
		if let (Some(client), Some(memory)) = (client, memory) {
			let kib: u64 = memory.split_whitespace().next()?.parse().ok()?;
			clients.insert(client.trim().to_owned(), kib * 1024);
		}
	}
	(!clients.is_empty()).then(|| clients.values().sum())
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Kokoro and eSpeak; WebGPU checks VRAM through Linux DRM fdinfo; no audio devices"]
fn long_responses_stream_without_retaining_gpu_memory() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let voice = Voice::load(
		&paths.voice(),
		&paths.espeak(),
		&provider,
		voice_preset(DEFAULT_VOICE).unwrap(),
	)
	.unwrap();
	for _ in 0..3 {
		assert!(voice.generate("Hello.", |_, _| true).is_some());
	}
	let initial = gpu_memory_bytes();
	if paths.gpu {
		assert!(initial.is_some(), "GPU memory accounting unavailable");
	}
	let mut settled = Vec::new();
	for round in 0..4 {
		for words in [1, 8, 20, 50, 100, 200] {
			eprintln!(
				"round {round}: {words} words, VRAM {:?} MiB",
				gpu_memory_bytes().map(|n| n / 1024 / 1024)
			);
			let text = "water ".repeat(words);
			let chunks = voice.phonemize(&text);
			assert!(chunks.iter().all(|(_, codes)| codes.len() <= MAX_PHONEMES));
			assert_eq!(
				chunks
					.iter()
					.map(|(text, _)| text.split_whitespace().count())
					.sum::<usize>(),
				words
			);
			assert!(
				voice
					.generate(&text, |samples, _| {
						assert!(
							samples
								.iter()
								.all(|sample| sample.is_finite() && sample.abs() < 1.0)
						);
						true
					})
					.unwrap()
					> 0
			);
		}
		// Flush deferred releases with the same short shape between rounds.
		for _ in 0..3 {
			voice.generate("Hello.", |_, _| true).unwrap();
		}
		if let Some(memory) = gpu_memory_bytes() {
			eprintln!("round {round}: VRAM {} MiB", memory / 1024 / 1024);
			settled.push(memory);
		}
	}
	if let Some(&first) = settled.first() {
		assert!(
			settled
				.iter()
				.all(|&memory| memory <= first + 128 * 1024 * 1024),
			"VRAM keeps growing: {settled:?}"
		);
		assert!(
			*settled.last().unwrap() <= initial.unwrap() + 1024 * 1024 * 1024,
			"retained VRAM: {initial:?} -> {settled:?}"
		);
	}
	let text = "The water is clear and the weather is pleasant ".repeat(100);
	for _ in 0..2 {
		let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
		let captured = heard.clone();
		assert!(
			voice
				.generate(&text, move |samples, text| {
					assert!(!samples.is_empty());
					captured.borrow_mut().push(text.to_owned());
					true
				})
				.unwrap()
				> 0
		);
		assert_eq!(heard.borrow().join(" "), text.trim());
		for _ in 0..3 {
			voice.generate("Hello.", |_, _| true).unwrap();
		}
		if let Some(memory) = gpu_memory_bytes() {
			eprintln!("after long response: VRAM {} MiB", memory / 1024 / 1024);
			assert!(
				memory <= initial.unwrap() + 1024 * 1024 * 1024,
				"long response retained GPU memory: {memory}"
			);
		}
	}

	let callbacks = std::rc::Rc::new(std::cell::Cell::new(0));
	let called = callbacks.clone();
	assert!(
		voice
			.generate(&text, move |_, _| {
				called.set(called.get() + 1);
				false
			})
			.is_none()
	);
	assert_eq!(callbacks.get(), 1, "cancelled response kept generating");
	assert!(voice.generate("Hello.", |_, _| true).is_some());
}

fn output_error(kind: cpal::ErrorKind, queue: &Mutex<VecDeque<f32>>, failed: &AtomicBool) {
	if matches!(kind, cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged) {
		return;
	}
	// Serialize failure with enqueueing so no samples can follow the clear.
	let mut queue = queue.lock().unwrap();
	failed.store(true, Ordering::Relaxed);
	queue.clear();
	queue.shrink_to_fit();
}

#[test]
fn disconnected_monitor_releases_audio_and_primary_failure_cancels() {
	let primary = Arc::new(Mutex::new(VecDeque::new()));
	let primary_stream = primary.clone();
	let monitor = Arc::new(Mutex::new(VecDeque::from(vec![0.0; 31_000])));
	let monitor_stream = monitor.clone();
	let failed = Arc::new(AtomicBool::new(false));
	let outputs = vec![
		(
			LinearResampler::create(1000, 1000).unwrap(),
			primary,
			1000,
			Arc::new(AtomicBool::new(false)),
		),
		(
			LinearResampler::create(1000, 1000).unwrap(),
			monitor.clone(),
			1000,
			failed.clone(),
		),
	];
	let active = Arc::new(AtomicBool::new(true));
	let cancel = active.clone();
	let worker = std::thread::spawn(move || {
		std::thread::sleep(std::time::Duration::from_millis(20));
		cancel.store(false, Ordering::Relaxed);
	});
	assert!(!wait_for_room(&outputs, &active));
	worker.join().unwrap();
	output_error(cpal::ErrorKind::Xrun, &monitor, &failed);
	assert!(!failed.load(Ordering::Relaxed));
	assert_eq!(monitor.lock().unwrap().len(), 31_000);
	output_error(cpal::ErrorKind::DeviceChanged, &monitor, &failed);
	assert!(!failed.load(Ordering::Relaxed));
	output_error(cpal::ErrorKind::DeviceNotAvailable, &monitor, &failed);
	assert!(failed.load(Ordering::Relaxed));
	assert_eq!(monitor.lock().unwrap().capacity(), 0);
	assert!(wait_for_room(&outputs, &AtomicBool::new(true)));
	output_error(
		cpal::ErrorKind::DeviceNotAvailable,
		&primary_stream,
		&outputs[0].3,
	);
	assert!(!wait_for_room(&outputs, &AtomicBool::new(true)));
	drop((primary_stream, monitor_stream));
}

fn build<T>(
	device: &cpal::Device,
	config: &cpal::StreamConfig,
	queue: Arc<Mutex<VecDeque<f32>>>,
	failed: Arc<AtomicBool>,
) -> anyhow::Result<cpal::Stream>
where
	T: SizedSample + FromSample<f32>,
{
	let channels = config.channels as usize;
	let error_queue = queue.clone();
	Ok(device.build_output_stream::<T, _, _>(
		*config,
		move |data: &mut [T], _| {
			let mut queue = queue.lock().unwrap();
			for frame in data.chunks_mut(channels) {
				let s = queue.pop_front().unwrap_or(0.0).to_sample::<T>();
				frame.fill(s);
			}
		},
		move |e| {
			tracing::error!("playback stream error: {e}");
			output_error(e.kind(), &error_queue, &failed);
		},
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
	let stream = build::<f32>(
		&device,
		&config,
		queue.clone(),
		Arc::new(AtomicBool::new(false)),
	)
	.unwrap();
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
	let voice = Voice::load(
		&paths.voice(),
		&paths.espeak(),
		&provider,
		voice_preset(DEFAULT_VOICE).unwrap(),
	)
	.unwrap();
	let text = "Hello from Hoppou, and other hoppous. I've got 20 cats at 3:30, okay? \
		VRChat is gonna be cool, lol. Dr. Smith said it's 50% off.";
	let phonemes: String = voice
		.phonemize(text)
		.into_iter()
		.flat_map(|(_, phonemes)| phonemes)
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
			.into_iter()
			.flat_map(|(_, phonemes)| phonemes)
			.filter_map(|c| char::from_u32(c as u32))
			.collect();
		println!("{text} -> {phonemes}");
		assert!(
			phonemes.chars().filter(|c| c.is_alphabetic()).count() > 4,
			"{text}"
		);
		assert!(voice.generate(text, |_, _| true).is_some(), "{text}");
	}
	// Sentences stream separately and together form the complete waveform.
	let chunks = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
	let collected = chunks.clone();
	let audio = voice
		.generate(text, move |chunk, sentence| {
			collected
				.borrow_mut()
				.push((chunk.to_vec(), sentence.to_owned()));
			true
		})
		.unwrap();
	let chunks = chunks.borrow();
	assert!(chunks.len() > 1, "{chunks:?}");
	assert_eq!(
		chunks
			.iter()
			.map(|(samples, _)| samples.len())
			.sum::<usize>(),
		audio
	);
	// Each chunk carries its own sentence, in order, covering every word.
	let sentences: Vec<_> = chunks.iter().map(|(_, s)| s.as_str()).collect();
	assert_eq!(
		sentences.join(" "),
		text.split_whitespace().collect::<Vec<_>>().join(" ")
	);
	assert!(audio > voice.tts.sample_rate() as usize * 3);
	let samples: Vec<f32> = chunks
		.iter()
		.flat_map(|(samples, _)| samples.iter().copied())
		.collect();
	let wav = std::env::temp_dir().join("kokoro.wav");
	assert!(sherpa_onnx::write(
		&wav.to_string_lossy(),
		&samples,
		voice.tts.sample_rate()
	));
}

#[test]
#[ignore = "needs the WebGPU build, a GPU and downloaded Kokoro; no audio devices"]
fn gpu_sessions_survive_concurrent_inference_and_destruction() {
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = true;
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "webgpu".into());
	let ready = std::sync::Barrier::new(2);
	let load = || {
		Voice::load(
			&paths.voice(),
			&paths.espeak(),
			&provider,
			voice_preset(DEFAULT_VOICE).unwrap(),
		)
		.unwrap()
	};
	let synthesize = |voice: &Voice| {
		let audio = generated_audio(voice, "Hello from Hoppou.");
		assert!(!audio.as_slice().is_empty());
		assert!(
			audio
				.as_slice()
				.iter()
				.all(|s| s.is_finite() && s.abs() < 1.0)
		);
		assert!(audio.as_slice().iter().any(|s| s.abs() > 0.01));
	};
	std::thread::scope(|scope| {
		let inference = scope.spawn(|| {
			let voice = load();
			ready.wait();
			for _ in 0..32 {
				synthesize(&voice);
			}
		});
		let teardown = scope.spawn(|| {
			let voice = load();
			ready.wait();
			drop(voice);
			for _ in 0..8 {
				let voice = load();
				synthesize(&voice);
				drop(voice);
			}
		});
		inference.join().unwrap();
		teardown.join().unwrap();
	});
}

#[test]
#[ignore = "needs the WebGPU build, a GPU, and downloaded GPU Kokoro models"]
fn gpu_speech_matches_cpu_levels() {
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = true;
	let cpu = Voice::load(
		&paths.voice(),
		&paths.espeak(),
		"cpu",
		voice_preset(DEFAULT_VOICE).unwrap(),
	)
	.unwrap();
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "webgpu".into());
	let gpu = Voice::load(
		&paths.voice(),
		&paths.espeak(),
		&provider,
		voice_preset(DEFAULT_VOICE).unwrap(),
	)
	.unwrap();
	for text in [
		"Hello from Hoppou.",
		"The quick brown fox jumps over the lazy dog.",
	] {
		let reference = generated_audio(&cpu, text);
		let actual = generated_audio(&gpu, text);
		let rms = |samples: &[f32]| {
			(samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64)
				.sqrt()
		};
		let peak = actual
			.as_slice()
			.iter()
			.copied()
			.map(f32::abs)
			.fold(0.0, f32::max);
		let level_ratio = rms(actual.as_slice()) / rms(reference.as_slice());
		println!("{text}: peak={peak}, GPU/CPU RMS={level_ratio}");
		let temp = std::env::temp_dir();
		assert!(sherpa_onnx::write(
			&temp.join("poibox-cpu-speech.wav").to_string_lossy(),
			&reference,
			cpu.tts.sample_rate()
		));
		assert!(sherpa_onnx::write(
			&temp.join("poibox-gpu-speech.wav").to_string_lossy(),
			&actual,
			gpu.tts.sample_rate()
		));
		assert!(actual.as_slice().iter().all(|s| s.is_finite()), "{text}");
		assert!(peak < 1.0, "clipped GPU speech: {peak}, {text}");
		assert!(
			(0.8..1.25).contains(&level_ratio),
			"GPU/CPU RMS={level_ratio}, {text}"
		);
	}
}

#[test]
fn rejects_unknown_voices_before_loading_models_or_opening_audio() {
	let result = Playback::start(
		Path::new("missing"),
		Path::new("missing"),
		"unused",
		None,
		"cpu",
		"unknown",
		|_| {},
	);
	assert!(
		result
			.err()
			.unwrap()
			.to_string()
			.contains("Unknown Kokoro voice")
	);
}

#[test]
#[ignore = "needs downloaded Kokoro and eSpeak; generates selected voices without playback"]
fn synthesizes_selected_english_voices() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	for code in ["af_bella", "am_adam", "bf_emma", "bm_lewis"] {
		let preset = voice_preset(code).unwrap();
		let voice = Voice::load(&paths.voice(), &paths.espeak(), &provider, preset).unwrap();
		assert!(VOICES.iter().all(|v| v.id < voice.tts.num_speakers()));
		let audio = generated_audio(&voice, "Please leave the water in the car.");
		assert!(
			audio.as_slice().len() > voice.tts.sample_rate() as usize / 4,
			"{code}"
		);
		assert!(audio.as_slice().iter().all(|s| s.is_finite()), "{code}");
		assert!(audio.as_slice().iter().any(|s| s.abs() > 0.01), "{code}");
		eprintln!(
			"{code}: {} samples at {} Hz",
			audio.as_slice().len(),
			voice.tts.sample_rate()
		);
	}
}

#[test]
#[ignore = "needs downloaded Kokoro and eSpeak; generates audio without opening playback devices"]
fn times_short_synthesis() {
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let voice = Voice::load(
		&paths.voice(),
		&paths.espeak(),
		&provider,
		voice_preset(DEFAULT_VOICE).unwrap(),
	)
	.unwrap();
	for repeat in 1..=3 {
		let started = Instant::now();
		let audio = generated_audio(&voice, "Hello.");
		println!(
			"Hello repeat {repeat}: {:.1} ms, {} samples",
			started.elapsed().as_secs_f64() * 1000.,
			audio.as_slice().len()
		);
		assert!(!audio.as_slice().is_empty());
		assert!(audio.as_slice().iter().all(|sample| sample.is_finite()));
	}
}

#[test]
#[ignore = "needs downloaded Kokoro and eSpeak; switches voices without reloading the model"]
fn switches_voice_and_accent_without_reloading() {
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = false;
	let mut voice = Voice::load(
		&paths.voice(),
		&paths.espeak(),
		"cpu",
		voice_preset("af_bella").unwrap(),
	)
	.unwrap();
	// "tomato" differs between the US and UK lexicons.
	let american = voice.lexicon.get("tomato").cloned();
	voice.set_preset(voice_preset("bm_lewis").unwrap()).unwrap();
	assert_eq!(voice.preset.code, "bm_lewis");
	assert_ne!(voice.lexicon.get("tomato").cloned(), american);
	assert!(voice.generate("Hello there.", |_, _| true).is_some());
	voice.set_preset(voice_preset("am_adam").unwrap()).unwrap();
	assert_eq!(voice.lexicon.get("tomato").cloned(), american);
}
