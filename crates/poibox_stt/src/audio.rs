//! Retain quiet speech around VAD boundaries without repeating previous segments.

use std::collections::VecDeque;

use super::RATE;

const BEFORE: usize = RATE as usize * 4 / 5;
const AFTER: usize = RATE as usize * 3 / 10;
const CAPACITY: usize = RATE as usize * 30;

#[derive(Default)]
pub(super) struct Audio {
	samples: VecDeque<f32>,
	offset: usize,
	consumed: usize,
}

impl Audio {
	pub fn push(&mut self, samples: &[f32]) {
		self.samples.extend(samples);
		let excess = self.samples.len().saturating_sub(CAPACITY);
		self.samples.drain(..excess);
		self.offset += excess;
	}

	pub fn onset(&self) -> usize {
		// VAD first confirms 250 ms of speech and retains two 512-sample windows.
		self.end()
			.saturating_sub(BEFORE + RATE as usize / 4 + 2 * 512)
	}

	pub fn interim(&self, start: usize) -> Vec<f32> {
		self.range(start, self.end())
	}

	pub fn finish(&mut self, start: usize, len: usize) -> Vec<f32> {
		let end = (start + len + AFTER).min(self.end()).max(self.consumed);
		let samples = self.range(start.saturating_sub(BEFORE), end);
		self.consumed = end;
		samples
	}

	fn end(&self) -> usize {
		self.offset + self.samples.len()
	}

	fn range(&self, start: usize, end: usize) -> Vec<f32> {
		let end = end.min(self.end()).max(self.offset);
		let start = start.max(self.offset).max(self.consumed).min(end);
		self.samples
			.range(start - self.offset..end - self.offset)
			.copied()
			.collect()
	}
}

#[test]
fn retains_context_without_repeating_previous_audio_or_reading_beyond_capture() {
	let mut audio = Audio::default();
	let rate = RATE as usize;
	let samples: Vec<_> = (0..rate * 4).map(|i| i as f32).collect();
	audio.push(&samples);
	let first = audio.finish(rate, rate / 2);
	assert_eq!(first, samples[rate - BEFORE..rate + rate / 2 + AFTER]);
	let next_start = rate + rate / 2 + AFTER;
	let second = audio.finish(rate * 2, rate / 2);
	assert_eq!(second, samples[next_start..rate * 2 + rate / 2 + AFTER]);
	let last = audio.finish(rate * 3, rate);
	assert_eq!(last.last(), samples.last());
	assert!(audio.interim(0).is_empty());
}

#[test]
fn keeps_interim_onsets_and_bounds_history_during_long_silence() {
	let mut audio = Audio::default();
	let samples: Vec<_> = (0..CAPACITY + 200).map(|i| i as f32).collect();
	for chunk in samples.chunks(85) {
		audio.push(chunk);
		assert!(audio.samples.len() <= CAPACITY);
	}
	assert_eq!(audio.interim(0), samples[200..]);
	assert_eq!(audio.interim(audio.onset()), samples[audio.onset()..]);
	assert_eq!(audio.finish(0, 100), samples[200..100 + AFTER]);
}
