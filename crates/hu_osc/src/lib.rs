//! Rate-limited VRChat chatbox output, discovered through OSCQuery.

use std::time::Duration;

use tokio::sync::watch;
use vrchat_osc::VRChatOsc;
use vrchat_osc::rosc::{OscMessage, OscPacket, OscType};

/// VRChat shows at most 144 characters in the chatbox.
pub const MAX_CHARS: usize = 144;

/// VRChat publishes no number for its chatbox spam limiter; 1.5 s between
/// messages is what common chatbox tools use without triggering it.
pub const MIN_INTERVAL: Duration = Duration::from_millis(1500);

/// Sends chatbox text to VRChat. Only the latest text is kept, and messages
/// go out at most once per [`MIN_INTERVAL`]; text set in between replaces
/// anything not yet sent.
pub struct Chatbox {
	tx: watch::Sender<String>,
}

impl Chatbox {
	pub fn new() -> Self {
		let (tx, rx) = watch::channel(String::new());
		std::thread::spawn(move || {
			let runtime = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build();
			match runtime {
				Ok(runtime) => runtime.block_on(run(rx)),
				Err(e) => tracing::error!("failed to start OSC runtime: {e}"),
			}
		});
		Self { tx }
	}

	/// Queues new text. Unchanged text is not resent, so once speech stops the
	/// chatbox hides after VRChat's normal message timeout.
	pub fn set(&self, text: &str) {
		let text = fit(text);
		self.tx.send_if_modified(|current| {
			let changed = *current != text;
			if changed {
				*current = text;
			}
			changed
		});
	}
}

impl Default for Chatbox {
	fn default() -> Self {
		Self::new()
	}
}

async fn run(mut rx: watch::Receiver<String>) {
	let osc = match VRChatOsc::new(None).await {
		Ok(osc) => osc,
		Err(e) => return tracing::error!("failed to start OSC: {e}"),
	};
	// Resends of text that reached no client, so a sentence spoken before
	// discovery finishes isn't lost, without stale text appearing much later.
	let mut retries = 0;
	// Ends when the `Chatbox` is dropped.
	while rx.changed().await.is_ok() {
		let text = rx.borrow_and_update().clone();
		let message = OscMessage {
			addr: "/chatbox/input".into(),
			// Send immediately, without the notification sound.
			args: vec![
				OscType::String(text),
				OscType::Bool(true),
				OscType::Bool(false),
			],
		};
		match osc
			.send(OscPacket::Message(message), "VRChat-Client-*")
			.await
		{
			Ok(0) if retries < 5 => {
				tracing::debug!("no VRChat client found yet");
				retries += 1;
				rx.mark_changed();
			}
			Ok(0) => retries = 0,
			Ok(_) => retries = 0,
			Err(e) => tracing::warn!("chatbox send failed: {e}"),
		}
		tokio::time::sleep(MIN_INTERVAL).await;
	}
	osc.shutdown().await;
}

/// Keeps the most recent [`MAX_CHARS`] characters, so live speech stays visible.
fn fit(text: &str) -> String {
	let count = text.chars().count();
	text.chars().skip(count.saturating_sub(MAX_CHARS)).collect()
}

#[test]
fn fit_keeps_tail() {
	assert_eq!(fit("abc"), "abc");
	let long = "a".repeat(200) + "end";
	let out = fit(&long);
	assert_eq!(out.chars().count(), MAX_CHARS);
	assert!(out.ends_with("end"));
}
