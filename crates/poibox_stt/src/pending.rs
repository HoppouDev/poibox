//! One replaceable partial, with bounded finals served first.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

pub(super) struct Job {
	pub samples: Vec<f32>,
	pub is_final: bool,
	utterance: u64,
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
	pub fn submit(&self, samples: Vec<f32>, is_final: bool) {
		if samples.is_empty() {
			return;
		}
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
			is_final,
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
		!state.stopped && (job.is_final || job.utterance == state.utterance)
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
	pending.submit(vec![1.], false);
	let in_flight = pending.next().unwrap();
	let capture = pending.clone();
	// Simulate a blocked decoder: ingest still finishes several new jobs.
	std::thread::spawn(move || {
		capture.submit(vec![2.], false);
		capture.submit(vec![3.], true);
		capture.submit(vec![4.], false);
		capture.submit(vec![5.], false);
		capture.finish();
	})
	.join()
	.unwrap();
	assert!(!pending.current(&in_flight));
	let final_job = pending.next().unwrap();
	assert!(final_job.is_final);
	assert_eq!(final_job.samples, [3.]);
	assert_eq!(pending.next().unwrap().samples, [5.]);
	assert!(pending.next().is_none());
}

#[test]
fn stop_wakes_a_full_final_queue_and_discards_pending_work() {
	let pending = std::sync::Arc::new(Pending::default());
	for _ in 0..4 {
		pending.submit(vec![1.], true);
	}
	let producer = pending.clone();
	let worker = std::thread::spawn(move || producer.submit(vec![2.], true));
	pending.stop();
	worker.join().unwrap();
	assert!(pending.next().is_none());
}
