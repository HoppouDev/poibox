//! Chatbox text that follows synthesized speech, sentence by sentence.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use poibox_fancify::Font;

use crate::session::Session;

/// Live chatbox state that sentence captions read when each one is due.
pub struct Captions {
	pub session: Arc<Session>,
	pub spoken: Arc<Mutex<Spoken>>,
	pub chatbox: Arc<poibox_osc::Chatbox>,
	pub send: Arc<AtomicBool>,
	pub font: Arc<Mutex<Font>>,
	pub join: Arc<AtomicU32>,
}

impl Captions {
	/// Sends each sentence's joined text when its audio starts; `shown` runs once,
	/// when the first caption is due. It must not hold the chatbox strongly.
	pub fn on_sentence(self, shown: impl FnOnce() + Send + 'static) -> poibox_tts::OnSentence {
		let mut shown = Some(shown);
		let mut continues = false;
		Box::new(move |sentence: &str, delay, length| {
			if !self.session.active() {
				return;
			}
			let join = f32::from_bits(self.join.load(Ordering::Relaxed));
			// Hand-edited configs may hold inf/NaN, which Duration rejects with a panic.
			let join = if join.is_finite() {
				join.clamp(0.0, 10.0)
			} else {
				3.0
			};
			let text = self.spoken.lock().unwrap().add(
				sentence,
				Instant::now() + delay,
				length,
				Duration::from_secs_f32(join),
				continues,
			);
			continues = true;
			let message = self.font.lock().unwrap().apply(&text);
			let (session, send, shown) = (self.session.clone(), self.send.clone(), shown.take());
			self.chatbox.set_after(
				delay,
				Box::new(move || {
					if !session.active() {
						return None;
					}
					if let Some(shown) = shown {
						shown();
					}
					send.load(Ordering::Relaxed).then_some(message)
				}),
			);
		})
	}
}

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
		let joined = format!("{} {sentence}", self.text);
		// A sentence that overflows the page starts a new one; the sender pages long sentences.
		self.text = if joins
			&& !self.text.is_empty()
			&& joined.encode_utf16().count() <= poibox_osc::MAX_CHARS
		{
			joined
		} else {
			sentence.to_owned()
		};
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
fn starts_a_new_page_when_a_sentence_would_overflow() {
	let (now, second) = (Instant::now(), Duration::from_secs(1));
	let mut spoken = Spoken::default();
	let long = "x".repeat(140);
	assert_eq!(spoken.add(&long, now, second, second, false), long);
	assert_eq!(spoken.add("end.", now, second, second, true), "end.");
	assert_eq!(spoken.add("more.", now, second, second, true), "end. more.");
}
