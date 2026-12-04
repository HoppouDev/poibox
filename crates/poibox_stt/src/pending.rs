//! One replaceable partial or early decode, with bounded finals served first.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
	Partial,
	/// The final decoded at a pause, before VAD confirms the end; numbered per session.
	Early(u64),
	/// A VAD segment; `Some(n)` when early decode `n` heard it with only silence since.
	Final(Option<u64>),
}

pub(super) struct Job {
	pub samples: Vec<f32>,
	pub kind: Kind,
	utterance: u64,
}

impl Job {
	pub fn is_final(&self) -> bool {
		matches!(self.kind, Kind::Final(_))
	}
}

/// The stored early decode's text when it covers this final; any final consumes it.
pub(super) fn reuse(early: &mut Option<(u64, String)>, kind: Kind) -> Option<String> {
	let Kind::Final(covered) = kind else {
		return None;
	};
	early
		.take()
		.filter(|(n, _)| Some(*n) == covered)
		.map(|(_, text)| text)
}

#[derive(Default)]
struct State {
	finals: VecDeque<Job>,
	partial: Option<Job>,
	utterance: u64,
	finished: bool,
	stopped: bool,
}

#[derive(Default)]
pub(super) struct Pending {
	state: Mutex<State>,
	changed: Condvar,
}

impl Pending {
	pub fn submit(&self, samples: Vec<f32>, kind: Kind) {
		if samples.is_empty() {
			return;
		}
		let is_final = matches!(kind, Kind::Final(_));
		let mut state = self.state.lock().unwrap();
		// Backpressure only at a hopeless backlog; never block the audio callback.
		while is_final && state.finals.len() >= 4 && !state.stopped {
			state = self.changed.wait(state).unwrap();
		}
		if state.stopped || state.finished {
			return;
		}
		let job = Job {
			samples,
			kind,
			utterance: state.utterance,
		};
		if is_final {
			state.partial = None;
			state.utterance += 1;
			state.finals.push_back(job);
		} else {
			state.partial = Some(job);
		}
		self.changed.notify_all();
	}

	pub fn next(&self) -> Option<Job> {
		let mut state = self.state.lock().unwrap();
		loop {
			if state.stopped {
				return None;
			}
			if let Some(job) = state.finals.pop_front().or_else(|| state.partial.take()) {
				self.changed.notify_all();
				return Some(job);
			}
			if state.finished {
				return None;
			}
			state = self.changed.wait(state).unwrap();
		}
	}

	pub fn current(&self, job: &Job) -> bool {
		let state = self.state.lock().unwrap();
		!state.stopped && (job.is_final() || job.utterance == state.utterance)
	}

	pub fn finish(&self) {
		self.state.lock().unwrap().finished = true;
		self.changed.notify_all();
	}

	pub fn stop(&self) {
		let mut state = self.state.lock().unwrap();
		state.stopped = true;
		state.finals.clear();
		state.partial = None;
		self.changed.notify_all();
	}
}

#[test]
fn capture_advances_during_decode_and_finals_replace_stale_partials() {
	let pending = std::sync::Arc::new(Pending::default());
	pending.submit(vec![1.], Kind::Partial);
	let in_flight = pending.next().unwrap();
	let capture = pending.clone();
	// Simulate a blocked decoder: ingest still finishes several new jobs.
	std::thread::spawn(move || {
		capture.submit(vec![2.], Kind::Early(1));
		capture.submit(vec![3.], Kind::Final(Some(1)));
		capture.submit(vec![4.], Kind::Partial);
		capture.submit(vec![5.], Kind::Early(2));
		capture.finish();
	})
	.join()
	.unwrap();
	assert!(!pending.current(&in_flight));
	// The final dropped its queued early decode; the newer early replaced a partial.
	let final_job = pending.next().unwrap();
	assert!(final_job.is_final());
	assert_eq!(final_job.samples, [3.]);
	let early = pending.next().unwrap();
	assert_eq!((early.kind, early.samples), (Kind::Early(2), vec![5.]));
	assert!(pending.next().is_none());
}

#[test]
fn finals_reuse_only_the_early_decode_that_heard_them() {
	let mut early = Some((2, "hi".to_owned()));
	assert_eq!(reuse(&mut early, Kind::Partial), None);
	assert_eq!(reuse(&mut early, Kind::Early(3)), None);
	assert_eq!(
		reuse(&mut early, Kind::Final(Some(2))).as_deref(),
		Some("hi")
	);
	assert!(early.is_none());
	// Speech after the pause, or a dropped early job: decode the final instead.
	for covered in [None, Some(1)] {
		let mut early = Some((2, "stale".to_owned()));
		assert_eq!(reuse(&mut early, Kind::Final(covered)), None);
		assert!(early.is_none(), "finals consume older early text");
	}
}

#[test]
fn stop_wakes_a_full_final_queue_and_discards_pending_work() {
	let pending = std::sync::Arc::new(Pending::default());
	for _ in 0..4 {
		pending.submit(vec![1.], Kind::Final(None));
	}
	let producer = pending.clone();
	let worker = std::thread::spawn(move || producer.submit(vec![2.], Kind::Final(None)));
	pending.stop();
	worker.join().unwrap();
	assert!(pending.next().is_none());
}
