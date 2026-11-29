use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// State captured by callbacks from one listening run, including delayed captions.
#[derive(Default)]
pub struct Session {
	cancelled: AtomicBool,
	pub awaiting: Arc<AtomicUsize>,
}

impl Session {
	pub fn active(&self) -> bool {
		!self.cancelled.load(Ordering::Relaxed)
	}

	pub fn cancel(&self) {
		self.cancelled.store(true, Ordering::Relaxed);
	}
}

#[test]
fn cancelled_captions_cannot_touch_the_next_session() {
	let old = Arc::new(Session::default());
	old.awaiting.fetch_add(1, Ordering::Relaxed);
	let delayed = {
		let session = old.clone();
		move || {
			if !session.active() {
				return None;
			}
			session.awaiting.fetch_sub(1, Ordering::Relaxed);
			Some("old caption")
		}
	};
	old.cancel();
	let next = Session::default();
	next.awaiting.fetch_add(1, Ordering::Relaxed);
	assert_eq!(delayed(), None);
	assert_eq!(old.awaiting.load(Ordering::Relaxed), 1);
	assert_eq!(next.awaiting.load(Ordering::Relaxed), 1);
	assert!(next.active());
}
