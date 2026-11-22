//! Chatbox text that follows synthesized speech, sentence by sentence.

use std::time::{Duration, Instant};

/// Sentences shown so far, joined across utterances that play back to back.
#[derive(Default)]
pub struct Spoken {
	text: String,
	/// When the latest queued audio finishes playing.
	ends: Option<Instant>,
}

impl Spoken {
	/// Adds a sentence that starts playing at `start` for `length` and returns the
	/// chatbox text. It joins the current text if it `continues` the same utterance,
	/// or starts before the previous audio ends plus `join_within`; otherwise it replaces it.
	pub fn add(
		&mut self,
		sentence: &str,
		start: Instant,
		length: Duration,
		join_within: Duration,
		continues: bool,
	) -> String {
		let joins = continues || self.ends.is_some_and(|end| start <= end + join_within);
		if !joins {
			self.text.clear();
		} else if !self.text.is_empty() {
			self.text.push(' ');
		}
		self.text.push_str(sentence);
		// Older text could never be shown again; keep the string bounded.
		self.text = poibox_osc::fit(&self.text);
		let end = start + length;
		self.ends = Some(self.ends.filter(|_| joins).map_or(end, |old| old.max(end)));
		self.text.clone()
	}
}

#[test]
fn joins_overlapping_or_close_utterances_and_replaces_after_a_gap() {
	let (now, second) = (Instant::now(), Duration::from_secs(1));
	let join = 3 * second;
	let mut spoken = Spoken::default();
	assert_eq!(spoken.add("One.", now, 2 * second, join, false), "One.");
	assert_eq!(
		spoken.add("Two.", now + 2 * second, second, join, true),
		"One. Two."
	);
	// A new utterance while the previous one is still playing.
	assert_eq!(
		spoken.add("Three.", now + second, second, join, false),
		"One. Two. Three."
	);
	// Within the gap after playback ends (at 3 s).
	assert_eq!(
		spoken.add("Four.", now + 5 * second, second, join, false),
		"One. Two. Three. Four."
	);
	// Ended at 6 s; 9.5 s is past the gap.
	assert_eq!(
		spoken.add("Five.", now + 9 * second + second / 2, second, join, false),
		"Five."
	);
	assert_eq!(
		spoken.add("Six.", now + 20 * second, second, Duration::ZERO, false),
		"Six."
	);
}

#[test]
fn keeps_only_text_the_chatbox_can_show() {
	let (now, second) = (Instant::now(), Duration::from_secs(1));
	let mut spoken = Spoken::default();
	let sentence = "x".repeat(200);
	spoken.add(&sentence, now, second, second, false);
	let text = spoken.add("end.", now, second, second, true);
	assert_eq!(text.len(), poibox_osc::MAX_CHARS);
	assert!(text.ends_with(" end."));
}
