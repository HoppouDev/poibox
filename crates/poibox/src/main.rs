use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

mod config;

use eframe::egui;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

use config::Config;

struct App {
	devices: Vec<String>,
	outputs: Vec<String>,
	config: Config,
	/// What is on disk, to save only when something changed.
	saved: Config,
	chatbox: Arc<poibox_osc::Chatbox>,
	listener: Option<poibox_stt::Listener>,
	/// A listener being started on a worker thread, since loading the model takes seconds.
	starting: Option<mpsc::Receiver<Result<poibox_stt::Listener, String>>>,
	heard: Arc<Mutex<String>>,
	error: String,
	hand: Arc<poibox_vr::HandNearHead>,
	/// Only listen while the right hand is next to the head.
	hand_to_talk: Arc<AtomicBool>,
}

impl Default for App {
	fn default() -> Self {
		let devices = poibox_stt::input_devices();
		let saved = Config::load();
		let config = saved.clone();
		Self {
			devices,
			outputs: poibox_tts::output_devices(),
			hand: poibox_vr::HandNearHead::spawn(config.hand_distance_cm / 100.0, false),
			hand_to_talk: Arc::new(AtomicBool::new(config.hand_to_talk)),
			config,
			saved,
			chatbox: Arc::default(),
			listener: None,
			starting: None,
			heard: Arc::default(),
			error: String::new(),
		}
	}
}

impl App {
	fn device(&self) -> &str {
		pick(&self.devices, &self.config.device)
	}

	fn output(&self) -> &str {
		pick(&self.outputs, &self.config.output_device)
	}

	fn speech_ui(&mut self, ui: &mut egui::Ui) {
		if let Some(rx) = &self.starting {
			match rx.try_recv() {
				Err(mpsc::TryRecvError::Empty) => {}
				result => {
					self.starting = None;
					match result {
						Ok(Ok(l)) => self.listener = Some(l),
						Ok(Err(e)) => self.error = e,
						Err(_) => self.error = "listener failed to start".into(),
					}
				}
			}
		}
		if let Some(e) = self.listener.as_ref().and_then(poibox_stt::Listener::error) {
			(self.listener, self.error) = (None, e);
		}
		let listening = self.listener.is_some() || self.starting.is_some();
		ui.add_enabled_ui(!listening, |ui| {
			egui::ComboBox::from_label("Microphone")
				.selected_text(self.device().to_owned())
				.show_ui(ui, |ui| {
					for d in &self.devices {
						ui.selectable_value(&mut self.config.device, d.clone(), d);
					}
				});
			ui.horizontal(|ui| {
				ui.label("Model");
				ui.text_edit_singleline(&mut self.config.model_dir);
			});
			ui.checkbox(&mut self.config.speak, "Speak finished sentences");
			egui::ComboBox::from_label("Speaker")
				.selected_text(self.output().to_owned())
				.show_ui(ui, |ui| {
					for d in &self.outputs {
						ui.selectable_value(&mut self.config.output_device, d.clone(), d);
					}
				});
			ui.horizontal(|ui| {
				ui.label("Voice model");
				ui.text_edit_singleline(&mut self.config.tts_model_dir);
			});
		});

		let mut on = listening;
		ui.horizontal(|ui| {
			ui.checkbox(&mut on, "Speech to chatbox");
			if self.starting.is_some() {
				ui.spinner();
				ui.label("Loading speech models…");
			}
		});
		ui.horizontal(|ui| {
			ui.checkbox(
				&mut self.config.hand_to_talk,
				"Only while right hand is next to head",
			);
			ui.label(match (self.hand.connected(), self.hand.near()) {
				(false, _) => "(SteamVR not running)",
				(true, true) => "(hand near head)",
				(true, false) => "(hand away)",
			});
		});
		ui.add(
			egui::Slider::new(&mut self.config.hand_distance_cm, 5.0..=50.0)
				.suffix(" cm")
				.text("Hand distance"),
		);
		self.hand_to_talk
			.store(self.config.hand_to_talk, Ordering::Relaxed);
		self.hand.set_distance(self.config.hand_distance_cm / 100.0);
		// Keep the hand status current; fast only while it gates speech.
		let refresh = if listening { 100 } else { 1000 };
		ui.ctx()
			.request_repaint_after(Duration::from_millis(refresh));
		if on && !listening {
			let (chatbox, heard, ctx) =
				(self.chatbox.clone(), self.heard.clone(), ui.ctx().clone());
			let (hand, hand_to_talk) = (self.hand.clone(), self.hand_to_talk.clone());
			let (device, model_dir) = (
				self.device().to_owned(),
				PathBuf::from(&self.config.model_dir),
			);
			let (speak, output, tts_dir) = (
				self.config.speak,
				self.output().to_owned(),
				PathBuf::from(&self.config.tts_model_dir),
			);
			let (tx, rx) = mpsc::channel();
			self.starting = Some(rx);
			self.error.clear();
			std::thread::spawn(move || {
				let repaint = ctx.clone();
				let started = speak
					.then(|| poibox_tts::Speaker::start(&tts_dir, &output))
					.transpose()
					.and_then(|speaker| {
						poibox_stt::start(
							&device,
							&model_dir,
							move || !hand_to_talk.load(Ordering::Relaxed) || hand.near(),
							move |text, is_final| {
								chatbox.set(&poibox_fancify::magic(&text));
								if let Some(speaker) = speaker.as_ref().filter(|_| is_final) {
									speaker.say(&text);
								}
								*heard.lock().unwrap() = text;
								ctx.request_repaint();
							},
						)
					});
				// If the user cancelled meanwhile, the listener is dropped here.
				let _ = tx.send(started.map_err(|e| format!("{e:#}")));
				repaint.request_repaint();
			});
		} else if !on {
			(self.listener, self.starting) = (None, None);
		}

		ui.label(poibox_fancify::magic(&self.heard.lock().unwrap()));
		if !self.error.is_empty() {
			ui.colored_label(ui.visuals().error_fg_color, &self.error);
		}
	}
}

/// The saved device if present, else the first one; never written back unless
/// the user picks, so an unplugged device stays remembered.
fn pick<'a>(devices: &'a [String], saved: &str) -> &'a str {
	match devices.iter().find(|d| *d == saved) {
		Some(d) => d,
		None => devices.first().map_or("", String::as_str),
	}
}

impl eframe::App for App {
	fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
		egui::CentralPanel::default().show(ui, |ui| {
			self.speech_ui(ui);
		});
		// Wait for drags to finish so a slider doesn't write the file every frame.
		if self.config != self.saved && !ui.input(|i| i.pointer.any_down()) {
			self.config.save();
			self.saved = self.config.clone();
		}
	}
}

fn main() -> eframe::Result {
	tracing_subscriber::registry()
		.with(tracing_subscriber::fmt::layer().compact().without_time())
		.with(
			Targets::new()
				.with_default(LevelFilter::INFO)
				// Warns about every odd mDNS record from other devices on the network.
				.with_target("vrchat_osc::mdns::utils", LevelFilter::OFF),
		)
		.init();

	// shortcut: counts the source tree baked in at compile time, so it reports 0 on machines without the repo.
	let mut languages = tokei::Languages::new();
	languages.get_statistics(
		&[concat!(env!("CARGO_MANIFEST_DIR"), "/../..")],
		&["target", "*.lock"],
		&tokei::Config::default(),
	);
	let total = languages.total();
	tracing::info!(
		code = total.code,
		comments = total.comments,
		blanks = total.blanks,
		"workspace lines"
	);

	eframe::run_native(
		"poibox",
		eframe::NativeOptions::default(),
		Box::new(|_| Ok(Box::new(App::default()))),
	)
}
