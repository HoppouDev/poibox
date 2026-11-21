//! A stalled tracking worker must not leave audio capture enabled.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

// Hidden panels poll every 50 ms; frame sync may take another 100 ms.
const MAX_AGE: Duration = Duration::from_millis(250);

pub(super) struct Gate {
	origin: Instant,
	until_ms: AtomicU64,
}

impl Gate {
	pub fn new() -> Self {
		Self {
			origin: Instant::now(),
			until_ms: AtomicU64::new(0),
		}
	}

	fn millis(&self, now: Instant) -> u64 {
		now.saturating_duration_since(self.origin).as_millis() as u64
	}

	pub fn near(&self, now: Instant) -> bool {
		self.millis(now) < self.until_ms.load(Ordering::Acquire)
	}

	pub fn expired(&self, now: Instant) -> bool {
		let until = self.until_ms.load(Ordering::Acquire);
		until != 0 && self.millis(now) >= until
	}

	pub fn update(&self, sampled: Instant, near: bool) {
		let until = if near {
			self.millis(sampled) + MAX_AGE.as_millis() as u64
		} else {
			0
		};
		self.until_ms.store(until, Ordering::Release);
	}

	pub fn close(&self) {
		self.until_ms.store(0, Ordering::Release);
	}
}

#[test]
fn stale_tracking_closes_without_another_worker_update() {
	let gate = Gate::new();
	let now = gate.origin;
	assert!(!gate.near(now));
	gate.update(now, true);
	assert!(gate.near(now + Duration::from_millis(249)));
	assert!(!gate.near(now + MAX_AGE));
	assert!(gate.expired(now + MAX_AGE));
	gate.update(now + MAX_AGE, true);
	assert!(gate.near(now + MAX_AGE));
	gate.close();
	assert!(!gate.near(now + MAX_AGE));
}

#[test]
fn delayed_pose_reads_cannot_renew_an_old_sample() {
	let gate = Gate::new();
	let sampled = gate.origin;
	gate.update(sampled, true);
	// The pose call returned only after the freshness deadline had passed.
	assert!(!gate.near(sampled + Duration::from_secs(1)));
	gate.update(sampled + Duration::from_secs(1), false);
	assert!(!gate.near(sampled + Duration::from_secs(1)));
	assert!(!gate.expired(sampled + Duration::from_secs(1)));
}

#[test]
fn losing_tracking_closes_before_the_freshness_deadline() {
	let gate = Gate::new();
	let now = gate.origin;
	gate.update(now, true);
	gate.update(now + Duration::from_millis(1), false);
	assert!(!gate.near(now + Duration::from_millis(2)));
	gate.update(now + Duration::from_millis(3), true);
	assert!(gate.near(now + Duration::from_millis(4)));
}
