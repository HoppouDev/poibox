//! Rate-limited VRChat chatbox output, discovered through OSCQuery.

use std::time::Duration;

use tokio::sync::watch;
use vrchat_osc::VRChatOsc;
use vrchat_osc::rosc::{OscMessage, OscPacket, OscType};

/// VRChat's chatbox text budget, counted in UTF-16 code units.
pub const MAX_CHARS: usize = 144;
pub const MAX_LINES: usize = 9;

/// VRChat publishes no number for its chatbox spam limiter; 1.5 s between
/// messages is what common chatbox tools use without triggering it.
pub const MIN_INTERVAL: Duration = Duration::from_millis(1500);

/// Sends chatbox text to VRChat. Only the latest text is kept, and messages
/// go out at most once per [`MIN_INTERVAL`]; text set in between replaces
/// anything not yet sent.
pub struct Chatbox {
	tx: watch::Sender<String>,
	typing: watch::Sender<bool>,
}

impl Chatbox {
	pub fn new() -> Self {
		let (tx, rx) = watch::channel(String::new());
		let (typing, typing_rx) = watch::channel(false);
		std::thread::spawn(move || {
			let runtime = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build();
			match runtime {
				Ok(runtime) => runtime.block_on(run(rx, typing_rx)),
				Err(e) => tracing::error!("failed to start OSC runtime: {e}"),
			}
		});
		Self { tx, typing }
	}

	/// Shows or hides VRChat's typing indicator; only changes are sent.
	pub fn set_typing(&self, typing: bool) {
		self.typing.send_if_modified(|current| {
			let changed = *current != typing;
			*current = typing;
			changed
		});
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

async fn run(rx: watch::Receiver<String>, typing: watch::Receiver<bool>) {
	let osc = match VRChatOsc::new(None).await {
		Ok(osc) => osc,
		Err(e) => return tracing::error!("failed to start OSC: {e}"),
	};
	// Separate tasks, so the text rate limit never delays the indicator.
	tokio::join!(send_text(&osc, rx), send_typing(&osc, typing));
	osc.shutdown().await;
}

/// Ends when the `Chatbox` is dropped.
async fn send_typing(osc: &VRChatOsc, mut rx: watch::Receiver<bool>) {
	// Like text, an indicator that reached no client yet is retried briefly.
	let mut retries = 0;
	while rx.changed().await.is_ok() {
		let message = OscMessage {
			addr: "/chatbox/typing".into(),
			args: vec![OscType::Bool(*rx.borrow_and_update())],
		};
		match osc
			.send(OscPacket::Message(message), "VRChat-Client-*")
			.await
		{
			Ok(0) if retries < 5 => {
				retries += 1;
				rx.mark_changed();
				tokio::time::sleep(Duration::from_millis(500)).await;
			}
			Ok(_) => retries = 0,
			Err(e) => tracing::warn!("typing indicator send failed: {e}"),
		}
	}
}

async fn send_text(osc: &VRChatOsc, mut rx: watch::Receiver<String>) {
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
}

/// Keeps the newest text within the character and explicit-line limits.
/// Shared with the preview so it displays the same text as the OSC sender.
pub fn fit(text: &str) -> String {
	let text = text.replace("\r\n", "\n").replace('\r', "\n");
	let (mut start, mut units, mut lines) = (text.len(), 0, 1);
	for (index, c) in text.char_indices().rev() {
		units += c.len_utf16();
		if c == '\n' {
			lines += 1;
		}
		if units > MAX_CHARS || lines > MAX_LINES {
			break;
		}
		start = index;
	}
	text[start..].to_owned()
}

#[test]
fn fit_keeps_tail() {
	assert_eq!(fit("abc"), "abc");
	let long = "a".repeat(200) + "end";
	let out = fit(&long);
	assert_eq!(out.chars().count(), MAX_CHARS);
	assert!(out.ends_with("end"));
	assert_eq!(fit(&"👋".repeat(80)), "👋".repeat(72));
	assert_eq!(fit(&("👋".repeat(72) + "z")), "👋".repeat(71) + "z");
	assert_eq!(fit("one\r\ntwo\rthree"), "one\ntwo\nthree");
	let lines = (0..12)
		.map(|i| i.to_string())
		.collect::<Vec<_>>()
		.join("\n");
	assert_eq!(fit(&lines), "3\n4\n5\n6\n7\n8\n9\n10\n11");
}
