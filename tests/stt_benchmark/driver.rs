//! Real CPAL -> queue -> STT -> final callback -> TTS -> private CPAL output.
use anyhow::{Context, ensure};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct Clip {
	id: String,
	path: PathBuf,
	seconds: f64,
}
#[derive(Deserialize)]
struct Job {
	root: PathBuf,
	clips: Vec<Clip>,
	speech: PathBuf,
	voice: PathBuf,
	espeak: PathBuf,
	provider: String,
	output: PathBuf,
	repeats: usize,
	#[serde(default)]
	warmup: bool,
}
#[derive(Serialize)]
struct Row {
	id: String,
	repeat: usize,
	seconds: f64,
	result: bench_metrics::Result,
}
struct Route {
	stopped: Option<mpsc::Receiver<()>>,
	modules: Vec<String>,
	source: String,
	playback: String,
}
fn pactl(args: &[&str]) -> anyhow::Result<String> {
	let out = std::process::Command::new("pactl").args(args).output()?;
	ensure!(
		out.status.success(),
		"pactl: {}",
		String::from_utf8_lossy(&out.stderr)
	);
	Ok(String::from_utf8(out.stdout)?.trim().into())
}
impl Route {
	fn new(suffix: &str) -> anyhow::Result<Self> {
		let node = format!("poibox_bench_{}_{}", std::process::id(), suffix);
		let mut route = Self {
			stopped: None,
			modules: Vec::new(),
			source: format!("{node}_input"),
			playback: format!("poibox benchmark {suffix} {}", std::process::id()),
		};
		route.modules.push(pactl(&[
			"load-module",
			"module-null-sink",
			&format!("sink_name={node}"),
			&format!(
				"sink_properties='device.description=\"{}\" priority.session=0 node.rate=1/48000'",
				route.playback
			),
			"rate=48000",
			"channels=1",
			"channel_map=mono",
		])?);
		route.modules.push(pactl(&[
			"load-module",
			"module-remap-source",
			&format!("master={node}.monitor"),
			&format!("source_name={}", route.source),
			&format!(
				"source_properties='device.description=\"{}\" priority.session=0 node.rate=1/48000'",
				route.source
			),
			"rate=48000",
			"channels=1",
			"channel_map=mono",
		])?);
		Ok(route)
	}
}
impl Drop for Route {
	fn drop(&mut self) {
		// Close the actual output stream before unloading its private sink.
		if let Some(stopped) = self.stopped.take() {
			let _ = stopped.recv();
		}
		for id in self.modules.iter().rev() {
			let _ = pactl(&["unload-module", id]);
		}
	}
}
#[cfg(feature = "old")]
type Playback = poibox_tts::Speaker;
#[cfg(not(feature = "old"))]
type Playback = poibox_tts::Playback;
struct VoiceGuard {
	voice: Option<Playback>,
	stopped: mpsc::Sender<()>,
}
impl VoiceGuard {
	fn say(&self, text: &str) {
		self.voice.as_ref().unwrap().say(text);
	}
}
impl Drop for VoiceGuard {
	fn drop(&mut self) {
		drop(self.voice.take());
		let _ = self.stopped.send(());
	}
}
#[derive(Default)]
struct Feed {
	samples: Vec<f32>,
	cursor: usize,
	start: Option<Instant>,
}

fn main() -> anyhow::Result<()> {
	let job: Job = serde_json::from_slice(&std::fs::read(
		std::env::args().nth(1).context("job JSON required")?,
	)?)?;
	#[cfg(feature = "old")]
	ensure!(job.provider == "cpu", "Historical engine supports CPU only");
	// Highest built-in priority is normal (nice 0), never realtime or negative nice.
	#[cfg(not(feature = "old"))]
	ensure!(
		unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 0) } == 0,
		"Run the benchmark from a normal-priority shell, without nice"
	);
	#[cfg(feature = "gpu")]
	{
		use std::ffi::c_char;
		unsafe extern "C" {
			fn PoiboxInitWebGpu() -> *const c_char;
		}
		let error = unsafe { PoiboxInitWebGpu() };
		ensure!(
			error.is_null(),
			"WebGPU initialization failed: {:?}",
			unsafe { std::ffi::CStr::from_ptr(error) }
		);
	}
	let before = (
		pactl(&["get-default-source"])?,
		pactl(&["get-default-sink"])?,
	);
	let input = Route::new("input")?;
	let mut output = Route::new("synthesis")?;
	let host = cpal::default_host();
	ensure!(
		host.id() == cpal::HostId::PipeWire,
		"This whole-system driver requires native PipeWire"
	);
	let deadline = Instant::now() + Duration::from_secs(5);
	let device = loop {
		let ready = poibox_stt::input_devices().contains(&input.source);
		let playback = host
			.output_devices()?
			.find(|d| d.description().is_ok_and(|n| n.name() == input.playback));
		if ready
			&& poibox_tts::output_devices().contains(&output.playback)
			&& let Some(device) = playback
		{
			break device;
		}
		ensure!(
			Instant::now() < deadline,
			"Private PipeWire devices did not appear"
		);
		std::thread::sleep(Duration::from_millis(50));
	};
	let config = device.default_output_config()?;
	ensure!(
		config.sample_format() == cpal::SampleFormat::F32
			&& config.sample_rate() == 48000
			&& config.channels() == 1,
		"Expected private mono 48kHz f32 output, got {config:?}"
	);
	let feed = Arc::new(Mutex::new(Feed::default()));
	let callback = feed.clone();
	let errors = Arc::new(Mutex::new(Vec::<String>::new()));
	let report_error = errors.clone();
	let stream = device.build_output_stream(
		config.config(),
		move |out: &mut [f32], info| {
			let mut f = callback.lock().unwrap();
			out.fill(0.);
			if f.cursor >= f.samples.len() {
				return;
			}
			if f.start.is_none() {
				let timestamp = info.timestamp();
				let delay = timestamp.playback.duration_since(timestamp.callback);
				let at = Instant::now() + delay;
				f.start = Some(at);
				bench_metrics::start(at);
			}
			let n = out.len().min(f.samples.len() - f.cursor);
			out[..n].copy_from_slice(&f.samples[f.cursor..f.cursor + n]);
			f.cursor += n;
		},
		move |e| report_error.lock().unwrap().push(e.to_string()),
		None,
	)?;
	stream.play()?;
	#[cfg(not(feature = "old"))]
	if job.provider.starts_with("webgpu")
		&& !job.speech.join("tokens.txt").is_file()
		&& let Err(error) = poibox_setup::prepare_fourier_gpu_cache(&job.speech)
	{
		eprintln!("GPU cache preparation unavailable; using original decoder: {error:#}");
	}
	bench_metrics::reset();
	#[cfg(feature = "old")]
	let voice = poibox_tts::Speaker::start(&job.voice, &job.espeak, &output.playback)?;
	#[cfg(not(feature = "old"))]
	let voice = poibox_tts::Playback::start(
		&job.voice,
		&job.espeak,
		&output.playback,
		None,
		&job.provider,
		poibox_tts::DEFAULT_VOICE,
		|_| {},
	)?;
	let (stopped, received) = mpsc::channel();
	output.stopped = Some(received);
	let voice = VoiceGuard {
		voice: Some(voice),
		stopped,
	};
	let on_text = move |text: String, final_text: bool| {
		bench_metrics::text(&text, final_text);
		if final_text {
			voice.say(&text);
		}
	};
	#[cfg(feature = "old")]
	let listener = poibox_stt::start(&input.source, &job.speech, || true, on_text)?;
	#[cfg(not(feature = "old"))]
	let listener = poibox_stt::start(
		&input.source,
		&job.speech,
		&job.provider,
		0.0,
		|| true,
		|| false,
		on_text,
		|_| {},
	)?;
	let initialization = bench_metrics::finish().0;
	job.output
		.parent()
		.map(std::fs::create_dir_all)
		.transpose()?;
	std::fs::write(
		job.output.with_extension("initialization.json"),
		serde_json::to_vec_pretty(&initialization)?,
	)?;
	let mut results = Vec::new();
	let mut schedule: Vec<(&Clip, usize)> = Vec::new();
	if job.warmup {
		schedule.push((&job.clips[0], 0));
	}
	for repeat in 1..=job.repeats {
		for clip in &job.clips {
			schedule.push((clip, repeat));
		}
	}
	for (clip, repeat) in schedule {
		eprintln!("{} repeat {repeat}", clip.id);
		let wave = sherpa_onnx::Wave::read(
			job.root
				.join(&clip.path)
				.to_str()
				.context("non-UTF8 path")?,
		)
		.context("could not read sample WAV")?;
		ensure!(wave.sample_rate() == 48000, "Input dataset must be 48kHz");
		let mut samples = wave.samples().to_vec();
		samples.resize(samples.len() + 3 * 48000, 0.);
		bench_metrics::reset();
		{
			let mut f = feed.lock().unwrap();
			*f = Feed {
				samples,
				..Feed::default()
			};
		}
		let deadline = Instant::now() + Duration::from_secs_f64(clip.seconds + 120.);
		loop {
			ensure!(Instant::now() < deadline, "Timeout for {}", clip.id);
			ensure!(
				listener.error().is_none(),
				"STT stream error: {:?}",
				listener.error()
			);
			ensure!(
				errors.lock().unwrap().is_empty(),
				"Dataset stream failed: {:?}",
				errors.lock().unwrap()
			);
			let done = {
				let f = feed.lock().unwrap();
				f.start
					.is_some_and(|at| at.elapsed().as_secs_f64() >= clip.seconds + 5.)
					&& f.cursor == f.samples.len()
			};
			if done && bench_metrics::settled() {
				break;
			}
			std::thread::sleep(Duration::from_millis(10));
		}
		let (result, audio) = bench_metrics::finish();
		let captured = bench_metrics::take_capture();
		ensure!(
			result.input_rate == 48000 && result.input_channels == 1,
			"Unexpected capture format: {} / {}",
			result.input_rate,
			result.input_channels
		);
		if repeat > 0 {
			let audio_dir = job.output.with_extension("audio");
			std::fs::create_dir_all(&audio_dir)?;
			ensure!(
				sherpa_onnx::write(
					audio_dir
						.join(format!("{}-{repeat}-captured.wav", clip.id))
						.to_str()
						.unwrap(),
					&captured,
					48000
				),
				"Cannot save captured WAV"
			);
			if !audio.is_empty() {
				ensure!(
					sherpa_onnx::write(
						audio_dir
							.join(format!("{}-{repeat}.wav", clip.id))
							.to_str()
							.unwrap(),
						&audio,
						48000
					),
					"Cannot save synthesized WAV"
				);
			}
			results.push(Row {
				id: clip.id.clone(),
				repeat,
				seconds: clip.seconds,
				result,
			});
			std::fs::write(&job.output, serde_json::to_vec_pretty(&results)?)?;
		}
	}
	drop((listener, stream, input, output));
	ensure!(
		before
			== (
				pactl(&["get-default-source"])?,
				pactl(&["get-default-sink"])?
			),
		"System audio defaults changed during benchmark"
	);
	Ok(())
}
