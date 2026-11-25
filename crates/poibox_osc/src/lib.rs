//! Rate-limited VRChat chatbox output, discovered through OSCQuery.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};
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
	tx: Arc<watch::Sender<String>>,
	typing: watch::Sender<bool>,
	delayed: mpsc::UnboundedSender<(Instant, Delayed)>,
}

/// Produces text at its due time, or `None` to send nothing.
pub type Delayed = Box<dyn FnOnce() -> Option<String> + Send>;

impl Chatbox {
	pub fn new() -> Self {
		let (tx, rx) = watch::channel(String::new());
		let tx = Arc::new(tx);
		let (typing, typing_rx) = watch::channel(false);
		let (delayed, delayed_rx) = mpsc::unbounded_channel();
		let text = tx.clone();
		std::thread::spawn(move || {
			let runtime = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build();
			match runtime {
				Ok(runtime) => runtime.block_on(run(rx, typing_rx, delayed_rx, text)),
				Err(e) => tracing::error!("failed to start OSC runtime: {e}"),
			}
		});
		Self {
			tx,
			typing,
			delayed,
		}
	}

	/// Sets the text `make` returns once `delay` has passed, in the order queued.
	pub fn set_after(&self, delay: Duration, make: Delayed) {
		let _ = self.delayed.send((Instant::now() + delay, make));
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
		publish(&self.tx, text.to_owned());
	}
}

impl Default for Chatbox {
	fn default() -> Self {
		Self::new()
	}
}

fn publish(tx: &watch::Sender<String>, text: String) {
	tx.send_if_modified(|current| {
		let changed = *current != text;
		if changed {
			*current = text;
		}
		changed
	});
}

async fn run(
	rx: watch::Receiver<String>,
	typing: watch::Receiver<bool>,
	delayed: mpsc::UnboundedReceiver<(Instant, Delayed)>,
	text: Arc<watch::Sender<String>>,
) {
	let osc = match VRChatOsc::new(None).await {
		Ok(osc) => osc,
		Err(e) => return tracing::error!("failed to start OSC: {e}"),
	};
	// Separate tasks, so the text rate limit never delays the indicator.
	tokio::join!(
		send_text(&osc, rx),
		send_typing(&osc, typing),
		send_delayed(delayed, &text)
	);
	osc.shutdown().await;
}

/// Ends when the `Chatbox` is dropped.
async fn send_delayed(
	mut rx: mpsc::UnboundedReceiver<(Instant, Delayed)>,
	tx: &watch::Sender<String>,
) {
	while let Some((at, make)) = rx.recv().await {
		tokio::time::sleep_until(at.into()).await;
		if let Some(text) = make() {
			publish(tx, text);
		}
	}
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

/// How long a page stays up before the next: about reading speed, never below the rate limit.
fn reading_time(page: &str) -> Duration {
	MIN_INTERVAL.max(Duration::from_millis(60) * page.encode_utf16().count() as u32)
}

async fn send_text(osc: &VRChatOsc, mut rx: watch::Receiver<String>) {
	// Resends of text that reached no client, so a sentence spoken before
	// discovery finishes isn't lost, without stale text appearing much later.
	let mut retries = 0;
	let mut pager = Pager::default();
	// Ends when the `Chatbox` is dropped.
	loop {
		if !pager.more() {
			if rx.changed().await.is_err() {
				return;
			}
			pager.update(&rx.borrow_and_update());
		}
		let Some(page) = pager.next_page() else {
			continue;
		};
		let message = OscMessage {
			addr: "/chatbox/input".into(),
			// Send immediately, without the notification sound.
			args: vec![
				OscType::String(page.clone()),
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
				pager.retry();
			}
			Ok(_) => retries = 0,
			Err(e) => tracing::warn!("chatbox send failed: {e}"),
		}
		tokio::time::sleep(MIN_INTERVAL).await;
		// Later pages wait until this one could be read, unless new text arrives first.
		if pager.more() {
			tokio::select! {
				() = tokio::time::sleep(reading_time(&page).saturating_sub(MIN_INTERVAL)) => {}
				changed = rx.changed() => {
					if changed.is_err() {
						return;
					}
					// changed() marks the value seen, so has_changed() below would miss it.
					pager.update(&rx.borrow_and_update());
				}
			}
		}
		if rx.has_changed().unwrap_or(false) {
			pager.update(&rx.borrow_and_update());
		}
	}
}

/// Splits text into chatbox-sized pages at spaces, keeping explicit line breaks.
pub fn pages(text: &str) -> Vec<String> {
	let text = text.replace("\r\n", "\n").replace('\r', "\n");
	let fits = |page: &str| {
		page.encode_utf16().count() <= MAX_CHARS && page.matches('\n').count() < MAX_LINES
	};
	let mut pages = Vec::new();
	let mut page = String::new();
	for word in text.split(' ').filter(|word| !word.is_empty()) {
		let joined = if page.is_empty() {
			word.to_owned()
		} else {
			format!("{page} {word}")
		};
		if fits(&joined) {
			page = joined;
			continue;
		}
		if !page.is_empty() {
			pages.push(std::mem::take(&mut page));
		}
		// A word too long for one page is split wherever the limits fall.
		for c in word.chars() {
			let mut grown = page.clone();
			grown.push(c);
			if !fits(&grown) {
				pages.push(std::mem::take(&mut page));
			}
			page.push(c);
		}
	}
	if !page.is_empty() {
		pages.push(page);
	}
	pages
}

/// Which page of the current text goes out next. Text that extends the previous
/// text continues where paging was; anything else starts over.
#[derive(Default)]
struct Pager {
	text: String,
	pages: Vec<String>,
	next: usize,
	sent: Option<String>,
}

impl Pager {
	fn update(&mut self, text: &str) {
		let extends = !self.text.is_empty() && text.starts_with(&self.text);
		self.pages = pages(text);
		if !extends {
			self.next = 0;
		} else if self.next > 0 && self.pages.get(self.next - 1) != self.sent.as_ref() {
			// The page last shown grew; show it again with its new words.
			self.next -= 1;
		}
		self.next = self.next.min(self.pages.len());
		text.clone_into(&mut self.text);
	}

	fn more(&self) -> bool {
		self.next < self.pages.len()
	}

	fn next_page(&mut self) -> Option<String> {
		let page = self.pages.get(self.next)?.clone();
		self.next += 1;
		self.sent = Some(page.clone());
		Some(page)
	}

	/// The last page reached no client; send it again.
	fn retry(&mut self) {
		self.next = self.next.saturating_sub(1);
	}
}

#[test]
fn pages_cover_every_word_within_limits() {
	let text = (1..=60)
		.map(|i| format!("word{i}"))
		.collect::<Vec<_>>()
		.join(" ");
	let split = pages(&text);
	assert!(split.len() > 1);
	assert!(split.iter().all(|p| p.encode_utf16().count() <= MAX_CHARS));
	assert_eq!(split.join(" "), text);
	assert_eq!(pages("short"), ["short"]);
	let long = "x".repeat(300);
	assert_eq!(pages(&long).concat(), long);
	assert!(pages(&long).iter().all(|p| p.len() <= MAX_CHARS));
	let lines = (0..12)
		.map(|i| i.to_string())
		.collect::<Vec<_>>()
		.join("\n");
	let paged = pages(&lines);
	assert_eq!(paged.len(), 2);
	assert!(paged.iter().all(|p| p.lines().count() <= MAX_LINES));
}

#[test]
fn pager_continues_extended_text_and_restarts_new_text() {
	let mut pager = Pager::default();
	let first = "a ".repeat(100);
	pager.update(&first);
	let shown = [pager.next_page().unwrap(), pager.next_page().unwrap()];
	assert!(!pager.more());
	// More words: the partly filled last page is shown again, grown.
	let longer = first.clone() + "b c";
	pager.update(&longer);
	assert_eq!(pager.next_page().unwrap(), shown[1].clone() + " b c");
	assert!(!pager.more());
	pager.update("different");
	assert_eq!(pager.next_page().unwrap(), "different");
	pager.retry();
	assert_eq!(pager.next_page().unwrap(), "different");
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
