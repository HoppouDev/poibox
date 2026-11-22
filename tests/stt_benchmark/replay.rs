//! Dataset replay through the current STT algorithms, without physical devices.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::time::Instant;

#[derive(Deserialize)]
struct Clip { id: String, path: PathBuf }
#[derive(Deserialize)]
struct Job {
	clips: Vec<Clip>,
	model: PathBuf,
	provider: String,
	output: PathBuf,
	repeats: usize,
}
#[derive(Serialize)]
struct Row {
	id: String,
	repeat: usize,
	elapsed_ms: f64,
	text: String,
	result: bench_metrics::Result,
}

pub fn run(path: &Path) -> anyhow::Result<()> {
	let job: Job = serde_json::from_slice(&std::fs::read(path)?)?;
	bench_metrics::reset();
	let recognizer = super::recognizer(&job.model, &job.provider)?;
	let vad = super::vad(&job.model.parent().unwrap().join("silero_vad.onnx"), &job.provider)?;
	std::fs::write(job.output.with_extension("initialization.json"), serde_json::to_vec_pretty(&bench_metrics::finish().0)?)?;
	let mut rows = Vec::new();
	for repeat in 1..=job.repeats {
		for clip in &job.clips {
			let wave = sherpa_onnx::Wave::read(clip.path.to_str().unwrap())
				.ok_or_else(|| anyhow::anyhow!("Cannot read {}", clip.path.display()))?;
			anyhow::ensure!(wave.sample_rate() == 48000, "Expected 48 kHz mono WAV");
			let mut input = vec![0.0; 48000];
			input.extend_from_slice(wave.samples());
			input.resize(input.len() + 48000 * 3, 0.0);
			vad.reset();
			let resampler = sherpa_onnx::LinearResampler::create(48000, super::RATE).unwrap();
			let meter = AtomicU32::new(0);
			let mut finals = Vec::new();
			bench_metrics::reset();
			bench_metrics::start(Instant::now());
			let started = Instant::now();
			let chunks = input.chunks(256).map(|input| {
				let (mono, _) = super::capture(input, 1, || true, &meter, 1.0);
				bench_metrics::measure("resample_input", || resampler.resample(&mono, false))
			});
			super::transcribe(&recognizer, &vad, chunks, |text, final_text| {
				bench_metrics::text(&text, final_text);
				if final_text { finals.push(text); }
			}, |_| {});
			rows.push(Row { id: clip.id.clone(), repeat,
				elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
				text: finals.join(" "), result: bench_metrics::finish().0 });
			std::fs::write(&job.output, serde_json::to_vec_pretty(&rows)?)?;
		}
		eprintln!("Completed repeat {repeat}");
	}
	Ok(())
}
