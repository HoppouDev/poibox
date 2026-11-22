//! Timing-only probes shared by the unmodified engine algorithms and the driver.
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[derive(Clone, Default, Serialize)]
pub struct Stage {
	pub calls: u64,
	pub total_ms: f64,
}
#[derive(Clone, Serialize)]
pub struct Text {
	pub text: String,
	pub final_text: bool,
	pub at_ms: f64,
}
#[derive(Clone, Default, Serialize)]
pub struct Result {
	pub stages: BTreeMap<String, Stage>,
	pub texts: Vec<Text>,
	pub synthesis_ready_ms: Vec<f64>,
	pub input_rate: u32,
	pub input_channels: u16,
	pub generated_samples: usize,
	pub vad_segments: Vec<(i64, usize)>,
	pub decoded_lengths: Vec<(bool, usize)>,
}
#[derive(Default)]
struct State {
	epoch: u64,
	enabled: bool,
	start: Option<Instant>,
	result: Result,
	sent: VecDeque<Instant>,
	tts_sent: VecDeque<Instant>,
	audio: Vec<f32>,
	captured: Vec<f32>,
	pending: usize,
	last_event: Option<Instant>,
}
fn state() -> &'static Mutex<State> {
	static STATE: OnceLock<Mutex<State>> = OnceLock::new();
	STATE.get_or_init(|| Mutex::new(State::default()))
}
pub fn reset() {
	let mut s = state().lock().unwrap();
	s.epoch += 1;
	s.enabled = true;
	s.start = None;
	let (input_rate, input_channels) = (s.result.input_rate, s.result.input_channels);
	s.result = Result {
		input_rate,
		input_channels,
		..Result::default()
	};
	s.audio.clear();
	s.captured.clear();
	s.pending = 0;
	s.last_event = None;
}
pub fn start(at: Instant) {
	state().lock().unwrap().start = Some(at);
}
pub struct Span {
	name: &'static str,
	at: Instant,
	epoch: u64,
	enabled: bool,
}
pub fn span(name: &'static str) -> Span {
	let s = state().lock().unwrap();
	Span {
		name,
		at: Instant::now(),
		epoch: s.epoch,
		enabled: s.enabled,
	}
}
fn add(s: &mut State, name: &str, ms: f64) {
	let stage = s.result.stages.entry(name.into()).or_default();
	stage.calls += 1;
	stage.total_ms += ms;
}
impl Drop for Span {
	fn drop(&mut self) {
		if !self.enabled {
			return;
		}
		let ms = self.at.elapsed().as_secs_f64() * 1000.;
		let mut s = state().lock().unwrap();
		if s.enabled && s.epoch == self.epoch {
			add(&mut s, self.name, ms);
		}
	}
}
pub fn measure<T>(name: &'static str, work: impl FnOnce() -> T) -> T {
	let _span = span(name);
	work()
}
pub fn input_config(rate: u32, channels: u16) {
	let mut s = state().lock().unwrap();
	s.result.input_rate = rate;
	s.result.input_channels = channels;
}
pub fn sent() {
	state().lock().unwrap().sent.push_back(Instant::now());
}
pub fn received() {
	let mut s = state().lock().unwrap();
	if let Some(at) = s.sent.pop_front()
		&& s.enabled
	{
		add(
			&mut s,
			"input_queue_wait",
			at.elapsed().as_secs_f64() * 1000.,
		);
	}
}
pub fn text(text: &str, final_text: bool) {
	let mut s = state().lock().unwrap();
	if !s.enabled {
		return;
	}
	if let Some(start) = s.start {
		s.result.texts.push(Text {
			text: text.into(),
			final_text,
			at_ms: start.elapsed().as_secs_f64() * 1000.,
		});
		if final_text {
			s.pending += 1;
		}
		s.last_event = Some(Instant::now());
	}
}
pub fn audio(samples: &[f32]) {
	let mut s = state().lock().unwrap();
	if s.enabled {
		s.audio.extend_from_slice(samples);
		s.result.generated_samples += samples.len();
	}
}
pub fn ready(_text: &str) {
	let mut s = state().lock().unwrap();
	if s.enabled
		&& let Some(start) = s.start
	{
		s.result
			.synthesis_ready_ms
			.push(start.elapsed().as_secs_f64() * 1000.);
		s.pending = s.pending.saturating_sub(1);
		s.last_event = Some(Instant::now());
	}
}
/// The first sentence of a streamed utterance is queued for playback.
pub fn first_audio() {
	let mut s = state().lock().unwrap();
	if s.enabled
		&& let Some(start) = s.start
	{
		s.result
			.synthesis_ready_ms
			.push(start.elapsed().as_secs_f64() * 1000.);
		s.last_event = Some(Instant::now());
	}
}
/// A streamed utterance has queued all of its sentences.
pub fn finished() {
	let mut s = state().lock().unwrap();
	if s.enabled && s.start.is_some() {
		s.pending = s.pending.saturating_sub(1);
		s.last_event = Some(Instant::now());
	}
}
pub fn settled() -> bool {
	let s = state().lock().unwrap();
	s.pending == 0
		&& s.sent.len() < 4
		&& s.last_event.is_none_or(|t| t.elapsed().as_secs_f64() >= 2.)
}
pub fn finish() -> (Result, Vec<f32>) {
	let mut s = state().lock().unwrap();
	s.enabled = false;
	(s.result.clone(), std::mem::take(&mut s.audio))
}

pub fn tts_sent() {
	state().lock().unwrap().tts_sent.push_back(Instant::now());
}
pub fn tts_received() {
	let mut s = state().lock().unwrap();
	if let Some(at) = s.tts_sent.pop_front()
		&& s.enabled
	{
		add(
			&mut s,
			"synthesis_queue_wait",
			at.elapsed().as_secs_f64() * 1000.,
		);
	}
}

pub fn captured(samples: &[f32]) {
	let mut s = state().lock().unwrap();
	if s.enabled {
		s.captured.extend_from_slice(samples);
	}
}
pub fn take_capture() -> Vec<f32> {
	std::mem::take(&mut state().lock().unwrap().captured)
}
pub fn segment(start: i64, samples: usize) {
	let mut s = state().lock().unwrap();
	if s.enabled {
		s.result.vad_segments.push((start, samples));
	}
}
pub fn decoded_samples(samples: usize, final_text: bool) {
	let mut s = state().lock().unwrap();
	if s.enabled {
		s.result.decoded_lengths.push((final_text, samples));
	}
}
#[test]
fn epochs_and_missing_finals_do_not_leak_between_samples() {
	reset();
	let old = span("old");
	reset();
	start(Instant::now());
	drop(old);
	text("partial", false);
	text("final", true);
	audio(&[0.1, 0.2]);
	ready("final");
	let (result, generated) = finish();
	assert!(!result.stages.contains_key("old"));
	assert_eq!(result.texts.len(), 2);
	assert_eq!(result.synthesis_ready_ms.len(), 1);
	assert_eq!(generated, [0.1, 0.2]);
	reset();
	let (result, generated) = finish();
	assert!(
		result.texts.is_empty() && result.synthesis_ready_ms.is_empty() && generated.is_empty()
	);
}
