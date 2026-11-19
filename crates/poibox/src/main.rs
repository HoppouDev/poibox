// Release builds are GUI apps, so Windows opens no console window; debug builds keep it for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

mod config;
mod preview;
mod theme;

use eframe::egui::{self, Color32, RichText};
use egui_lucide::Lucide;
use poibox_fancify::Font;
use poibox_setup::{Installer, Part, Paths, State};
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

use config::Config;
use theme::{CRUST, GREEN, MAUVE, OVERLAY0, PEACH, RED};

struct App {
	devices: Vec<String>,
	outputs: Vec<String>,
	config: Config,
	/// What is on disk, to save only when something changed.
	saved: Config,
	chatbox: Arc<poibox_osc::Chatbox>,
	listener: Option<poibox_stt::Listener>,
	/// A listener being started on a worker thread, since loading the models takes seconds.
	starting: Option<mpsc::Receiver<Result<poibox_stt::Listener, String>>>,
	heard: Arc<Mutex<String>>,
	error: String,
	hand: Arc<poibox_vr::HandNearHead>,
	/// Live copies of settings the listener thread reads while running.
	hand_to_talk: Arc<AtomicBool>,
	send_chatbox: Arc<AtomicBool>,
	wait_for_sentence: Arc<AtomicBool>,
	font: Arc<Mutex<Font>>,
	paths: Paths,
	installer: Installer,
	/// The downloads window is showing.
	setup_open: bool,
}

impl Default for App {
	fn default() -> Self {
		let saved = Config::load();
		let config = saved.clone();
		// shortcut: without a local data folder (never on Windows), use the working directory.
		let paths = Paths::new(poibox_setup::data_dir().unwrap_or_else(|| "poibox-data".into()));
		let installer = Installer::new(&paths);
		let mut app = Self {
			devices: poibox_stt::input_devices(),
			outputs: poibox_tts::output_devices(),
			hand: poibox_vr::HandNearHead::spawn(config.hand_distance_cm / 100.0, config.left_hand),
			hand_to_talk: Arc::new(AtomicBool::new(config.hand_to_talk)),
			send_chatbox: Arc::new(AtomicBool::new(config.chatbox)),
			wait_for_sentence: Arc::new(AtomicBool::new(config.wait_for_sentence)),
			font: Arc::new(Mutex::new(config.font)),
			config,
			saved,
			chatbox: Arc::default(),
			listener: None,
			starting: None,
			heard: Arc::default(),
			error: String::new(),
			paths,
			installer,
			setup_open: false,
		};
		app.setup_open = !app.ready();
		// Remember the devices shown on first run. A saved device that is
		// unplugged stays saved, so it is picked again once it's back.
		if app.config.device.is_empty() {
			app.config.device = app.device().to_owned();
		}
		if app.config.output_device.is_empty() {
			app.config.output_device = app.output().to_owned();
		}
		app
	}
}

impl App {
	fn device(&self) -> &str {
		pick(&self.devices, &self.config.device)
	}

	fn output(&self) -> &str {
		pick(&self.outputs, &self.config.output_device)
	}

	fn running(&self) -> bool {
		self.listener.is_some() || self.starting.is_some()
	}

	/// Picks up a finished start or a dead microphone.
	fn poll(&mut self) {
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
	}

	fn start(&mut self, ctx: &egui::Context) {
		let (chatbox, send_chatbox) = (self.chatbox.clone(), self.send_chatbox.clone());
		let wait_for_sentence = self.wait_for_sentence.clone();
		let font = self.font.clone();
		let (heard, ctx) = (self.heard.clone(), ctx.clone());
		let (hand, hand_to_talk) = (self.hand.clone(), self.hand_to_talk.clone());
		let (device, model_dir) = (self.device().to_owned(), self.paths.speech());
		let (speak, output) = (self.config.speak, self.output().to_owned());
		let (tts_dir, espeak_dir) = (self.paths.voice(), self.paths.espeak());
		let (tx, rx) = mpsc::channel();
		self.starting = Some(rx);
		self.error.clear();
		self.heard.lock().unwrap().clear();
		std::thread::spawn(move || {
			let repaint = ctx.clone();
			let started = speak
				.then(|| poibox_tts::Speaker::start(&tts_dir, &espeak_dir, &output))
				.transpose()
				.and_then(|speaker| {
					poibox_stt::start(
						&device,
						&model_dir,
						move || !hand_to_talk.load(Ordering::Relaxed) || hand.near(),
						move |text, is_final| {
							if wait_for_sentence.load(Ordering::Relaxed) && !is_final {
								return;
							}
							if send_chatbox.load(Ordering::Relaxed) {
								let font = *font.lock().unwrap();
								chatbox.set(&font.apply(&text));
							}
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
	}

	fn header(&mut self, ui: &mut egui::Ui) {
		ui.horizontal(|ui| {
			ui.add(Lucide::AudioLines.size(22.0));
			ui.heading(RichText::new("poibox").strong());
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				let downloads = egui::Button::image(
					Lucide::Download
						.size(16.0)
						.color(ui.visuals().text_color())
						.image(),
				);
				if ui.add(downloads).on_hover_text("Downloads").clicked() {
					self.setup_open = true;
				}
				ui.add_space(6.0);
				let (color, text) = if self.hand.connected() {
					(GREEN, "SteamVR connected")
				} else {
					(OVERLAY0, "SteamVR not running")
				};
				ui.label(RichText::new(text).small().color(color));
				ui.add(Lucide::RectangleGoggles.size(16.0).color(color));
			});
		});
	}

	fn power_button(&mut self, ui: &mut egui::Ui) {
		if !self.running() && !self.ready() {
			let button = egui::Button::image_and_text(
				Lucide::Download.size(20.0).color(CRUST).image(),
				RichText::new("Download what's needed")
					.size(17.0)
					.strong()
					.color(CRUST),
			)
			.fill(MAUVE)
			.corner_radius(10)
			.min_size(egui::vec2(ui.available_width(), 46.0));
			if ui.add(button).clicked() {
				self.setup_open = true;
			}
			return;
		}
		let (icon, label, fill) = match (self.starting.is_some(), self.listener.is_some()) {
			(true, _) => (
				Lucide::LoaderCircle,
				"Loading speech models…  (click to cancel)",
				PEACH,
			),
			(false, true) => (Lucide::Square, "Stop listening", RED),
			(false, false) => (Lucide::Mic, "Start listening", MAUVE),
		};
		let button = egui::Button::image_and_text(
			icon.size(20.0).color(CRUST).image(),
			RichText::new(label).size(17.0).strong().color(CRUST),
		)
		.fill(fill)
		.corner_radius(10)
		.min_size(egui::vec2(ui.available_width(), 46.0));
		if ui.add(button).clicked() {
			if self.running() {
				(self.listener, self.starting) = (None, None);
			} else {
				// Files may have been deleted since launch.
				self.installer.refresh(&self.paths);
				match self.ready() {
					true => self.start(ui.ctx()),
					false => self.setup_open = true,
				}
			}
		}
	}

	fn transcript(&self, ui: &mut egui::Ui, locked: bool) {
		egui::Frame::new().inner_margin(12).show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.set_min_height(64.0);
			if self.listener.is_some() {
				let (icon, color, text) = self.mic_state();
				status(ui, icon, color, RichText::new(text).small());
				ui.add_space(2.0);
			}
			let heard = self.heard.lock().unwrap();
			if heard.is_empty() {
				let hint = match (self.starting.is_some(), self.listener.is_some()) {
					(true, _) => "Getting ready…",
					(false, true) => "Say something.",
					(false, false) => "Press Start Listening, then Talk.",
				};
				preview::show(ui, &self.config.font.apply(hint));
			} else {
				preview::show(ui, &self.config.font.apply(&heard));
			}
		});
		if !self.error.is_empty() {
			ui.add_space(6.0);
			egui::Frame::new()
				.fill(ui.visuals().error_fg_color.gamma_multiply(0.15))
				.corner_radius(8)
				.inner_margin(8)
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					let color = ui.visuals().error_fg_color;
					status(ui, Lucide::CircleAlert, color, RichText::new(&self.error));
				});
		}
		if locked {
			ui.add_space(4.0);
			ui.label(
				RichText::new("Stop listening to change devices, models or speaking.")
					.small()
					.weak(),
			);
		}
	}

	/// Whether the mic is open right now, for status lines.
	fn mic_state(&self) -> (Lucide, Color32, &'static str) {
		if !self.config.hand_to_talk {
			return (Lucide::Mic, GREEN, "Mic open");
		}
		match (self.hand.connected(), self.hand.near()) {
			(false, _) => (
				Lucide::TriangleAlert,
				PEACH,
				"Start SteamVR. The mic stays muted until then.",
			),
			(true, true) => (Lucide::Mic, GREEN, "Hand next to head, mic open"),
			(true, false) => (Lucide::MicOff, OVERLAY0, "Hand away, mic muted"),
		}
	}

	fn microphone_section(&mut self, ui: &mut egui::Ui, locked: bool) {
		let shown = self.device().to_owned();
		section(ui, Lucide::Mic, "Microphone", |ui| {
			ui.add_enabled_ui(!locked, |ui| {
				// Refresh button first from the right, so the list takes exactly what's left.
				let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
				let layout = egui::Layout::right_to_left(egui::Align::Center);
				ui.allocate_ui_with_layout(row, layout, |ui| {
					let refresh = egui::Button::image(
						Lucide::RefreshCw
							.size(14.0)
							.color(ui.visuals().text_color())
							.image(),
					);
					if ui.add(refresh).on_hover_text("Refresh devices").clicked() {
						self.devices = poibox_stt::input_devices();
						self.outputs = poibox_tts::output_devices();
					}
					combo(ui, "mic", &self.devices, &mut self.config.device, &shown);
				});
			});
		});
	}

	fn push_to_talk_section(&mut self, ui: &mut egui::Ui) {
		section(ui, Lucide::Hand, "Push to talk", |ui| {
			ui.checkbox(
				&mut self.config.hand_to_talk,
				"Only listen while a hand is next to my head",
			);
			if !self.config.hand_to_talk {
				return;
			}
			form(ui, "push to talk", |ui| {
				ui.label("Hand");
				ui.horizontal(|ui| {
					ui.selectable_value(&mut self.config.left_hand, true, "Left");
					ui.selectable_value(&mut self.config.left_hand, false, "Right");
				});
				ui.end_row();
				ui.label("Distance");
				// Value box first from the right, so the slider takes exactly what's left.
				ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
					let range = 5.0..=50.0;
					let distance = &mut self.config.hand_distance_cm;
					ui.add(
						egui::DragValue::new(distance)
							.range(range.clone())
							.suffix(" cm"),
					);
					ui.spacing_mut().slider_width = ui.available_width();
					ui.add(egui::Slider::new(distance, range).show_value(false));
				});
				ui.end_row();
			});
			let (icon, color, text) = self.mic_state();
			status(ui, icon, color, RichText::new(text));
		});
	}

	fn output_section(&mut self, ui: &mut egui::Ui, locked: bool) {
		let shown = self.output().to_owned();
		section(ui, Lucide::MessageSquareText, "Output", |ui| {
			ui.checkbox(&mut self.config.chatbox, "Send text to the VRChat chatbox");
			ui.checkbox(
				&mut self.config.wait_for_sentence,
				"Wait for a finished sentence",
			)
			.on_hover_text(
				"Update the chatbox and preview after a pause ends your utterance. Turn off for live text that may be revised as you speak.",
			);
			form(ui, "chatbox font", |ui| {
				ui.label("Chatbox font");
				egui::ComboBox::from_id_salt("chatbox font")
					.selected_text(self.config.font.name())
					.width(ui.available_width())
					.truncate()
					.show_ui(ui, |ui| {
						for font in Font::ALL {
							ui.selectable_value(&mut self.config.font, font, font.name());
						}
					});
				ui.end_row();
			});
			ui.add_enabled_ui(!locked, |ui| {
				ui.checkbox(&mut self.config.speak, "Speak sentences aloud");
				if self.config.speak {
					form(ui, "output", |ui| {
						ui.label("Speaker");
						combo(
							ui,
							"speaker",
							&self.outputs,
							&mut self.config.output_device,
							&shown,
						);
						ui.end_row();
					});
				}
			});
			if !self.config.chatbox && !self.config.speak {
				status(
					ui,
					Lucide::TriangleAlert,
					PEACH,
					RichText::new("Nothing will be sent: turn on the chatbox or speaking.").small(),
				);
			}
		});
	}

	/// Whether everything needed for the current settings is downloaded.
	fn ready(&self) -> bool {
		Part::ALL
			.into_iter()
			.filter(|p| p.for_listening() || self.config.speak)
			.all(|p| self.installer.state(p) == State::Installed)
	}

	/// The downloads window, a separate native window while open.
	fn setup_window(&mut self, ctx: &egui::Context) {
		if !self.setup_open {
			return;
		}
		if !self.installer.busy() {
			self.installer.refresh(&self.paths);
		}
		ctx.show_viewport_immediate(
			egui::ViewportId::from_hash_of("downloads"),
			egui::ViewportBuilder::default()
				.with_title("poibox downloads")
				.with_inner_size([400.0, 520.0])
				.with_min_inner_size([340.0, 420.0]),
			|ui, _| {
				egui::Panel::bottom("download button")
					.frame(
						egui::Frame::new()
							.fill(ui.visuals().panel_fill)
							.inner_margin(12),
					)
					.show(ui, |ui| self.download_button(ui));
				egui::CentralPanel::default().show(ui, |ui| {
					egui::ScrollArea::vertical().show(ui, |ui| self.setup_ui(ui));
				});
				if ui.ctx().input(|i| i.viewport().close_requested()) {
					self.setup_open = false;
				}
			},
		);
	}

	fn setup_ui(&mut self, ui: &mut egui::Ui) {
		ui.horizontal(|ui| {
			ui.add(Lucide::Download.size(22.0));
			ui.heading(RichText::new("Downloads").strong());
		});
		ui.add_space(4.0);
		ui.label("poibox needs these once. They're saved in:");
		ui.horizontal(|ui| {
			let open = egui::Button::image(
				Lucide::FolderOpen
					.size(14.0)
					.color(ui.visuals().text_color())
					.image(),
			);
			if ui.add(open).on_hover_text("Open folder").clicked() {
				let _ = std::fs::create_dir_all(&self.paths.data);
				let opener = if cfg!(target_os = "linux") {
					"xdg-open"
				} else {
					"explorer"
				};
				let _ = std::process::Command::new(opener)
					.arg(&self.paths.data)
					.spawn();
			}
			let path = RichText::new(self.paths.data.display().to_string())
				.monospace()
				.small();
			ui.add(egui::Label::new(path).truncate());
		});
		ui.add_space(8.0);

		for (part, state) in self.installer.states() {
			let icon = match part {
				Part::Speech => Lucide::AudioLines,
				Part::Vad => Lucide::Activity,
				Part::Voice => Lucide::Volume2,
				Part::Espeak => Lucide::Languages,
			};
			egui::Frame::group(ui.style())
				.corner_radius(10)
				.inner_margin(10)
				.show(ui, |ui| {
					ui.set_width(ui.available_width());
					ui.horizontal(|ui| {
						ui.add(icon.size(16.0));
						ui.label(RichText::new(part.name()).strong());
						ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
							let (icon, color, text) = match &state {
								State::Installed => {
									(Lucide::CircleCheck, GREEN, "Installed".to_owned())
								}
								State::Queued => (Lucide::Download, OVERLAY0, "Waiting".to_owned()),
								State::Downloading(_) => {
									(Lucide::LoaderCircle, MAUVE, "Downloading".to_owned())
								}
								State::Failed(_) => (Lucide::CircleAlert, RED, "Failed".to_owned()),
								State::Missing => {
									let label = if part.size_mb() == 0 {
										"System package".to_owned()
									} else {
										format!("{} MB", part.size_mb())
									};
									(Lucide::Download, OVERLAY0, label)
								}
							};
							ui.label(RichText::new(text).small().color(color));
							ui.add(icon.size(14.0).color(color));
						});
					});
					let mut about = part.description().to_owned();
					if !part.for_listening() {
						about.push_str(". Only for speaking aloud.");
					}
					ui.label(RichText::new(about).small().weak());
					match &state {
						State::Downloading(f) => {
							ui.add(egui::ProgressBar::new(*f).show_percentage().fill(MAUVE));
						}
						State::Failed(e) => {
							status(ui, Lucide::CircleAlert, RED, RichText::new(e).small())
						}
						_ => {}
					}
				});
			ui.add_space(6.0);
		}
	}

	fn download_button(&mut self, ui: &mut egui::Ui) {
		let missing: Vec<_> = self
			.installer
			.states()
			.iter()
			.filter(|(_, s)| *s != State::Installed)
			.map(|(p, _)| *p)
			.collect();
		let size: u32 = missing.iter().map(|p| p.size_mb()).sum();
		let busy = self.installer.busy();
		let (icon, label) = match (busy, missing.is_empty(), size) {
			(true, _, _) => (Lucide::LoaderCircle, "Downloading…".to_owned()),
			(false, true, _) => (Lucide::CircleCheck, "All set, close".to_owned()),
			(false, false, 0) => (Lucide::RefreshCw, "Check again".to_owned()),
			(false, false, mb) => (Lucide::Download, format!("Download all ({mb} MB)")),
		};
		let button = egui::Button::image_and_text(
			icon.size(18.0).color(CRUST).image(),
			RichText::new(label).size(16.0).strong().color(CRUST),
		)
		.fill(MAUVE)
		.corner_radius(10)
		.min_size(egui::vec2(ui.available_width(), 42.0));
		if ui.add_enabled(!busy, button).clicked() {
			if missing.is_empty() {
				self.setup_open = false;
			} else {
				let ctx = ui.ctx().clone();
				self.installer
					.install_missing(&self.paths, move || ctx.request_repaint());
			}
		}
	}

	/// Pushes UI settings to the background threads that read them live.
	fn sync(&self) {
		let relaxed = Ordering::Relaxed;
		self.hand_to_talk.store(self.config.hand_to_talk, relaxed);
		self.send_chatbox.store(self.config.chatbox, relaxed);
		self.wait_for_sentence
			.store(self.config.wait_for_sentence, relaxed);
		*self.font.lock().unwrap() = self.config.font;
		self.hand.set_distance(self.config.hand_distance_cm / 100.0);
		self.hand.set_left(self.config.left_hand);
	}
}

/// A titled card grouping related settings.
fn section(ui: &mut egui::Ui, icon: Lucide, title: &str, add: impl FnOnce(&mut egui::Ui)) {
	egui::Frame::group(ui.style())
		.corner_radius(10)
		.inner_margin(10)
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.horizontal(|ui| {
				ui.add(icon.size(16.0));
				ui.label(RichText::new(title).strong());
			});
			ui.add_space(2.0);
			add(ui);
		});
	ui.add_space(8.0);
}

/// An icon and text in one colour, for status lines.
fn status(ui: &mut egui::Ui, icon: Lucide, color: Color32, text: RichText) {
	ui.horizontal_top(|ui| {
		ui.add(icon.size(16.0).color(color));
		// Wrap long messages such as errors instead of widening the window.
		ui.add(egui::Label::new(text.color(color)).wrap());
	});
}

/// Label/control rows with the labels lined up.
fn form(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
	egui::Grid::new(id)
		.num_columns(2)
		.spacing([12.0, 8.0])
		.min_col_width(60.0)
		.show(ui, add);
}

fn combo(ui: &mut egui::Ui, id: &str, options: &[String], value: &mut String, shown: &str) {
	egui::ComboBox::from_id_salt(id)
		.selected_text(if shown.is_empty() {
			"None found"
		} else {
			shown
		})
		.width(ui.available_width())
		.truncate()
		.show_ui(ui, |ui| {
			for option in options {
				ui.selectable_value(value, option.clone(), option);
			}
		});
}

/// The saved device if present, else the first one. Only an empty saved name
/// is replaced (on first run), so an unplugged device stays remembered.
fn pick<'a>(devices: &'a [String], saved: &str) -> &'a str {
	match devices.iter().find(|d| *d == saved) {
		Some(d) => d,
		None => devices.first().map_or("", String::as_str),
	}
}

impl Drop for App {
	/// Catches a change made in the last frame, such as closing mid-drag.
	fn drop(&mut self) {
		if self.config != self.saved {
			self.config.save();
		}
	}
}

impl eframe::App for App {
	fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
		self.poll();
		let locked = self.running();
		egui::CentralPanel::default().show(ui, |ui| {
			egui::ScrollArea::vertical().show(ui, |ui| {
				self.header(ui);
				ui.add_space(8.0);
				self.power_button(ui);
				ui.add_space(8.0);
				self.transcript(ui, locked);
				ui.add_space(12.0);
				self.microphone_section(ui, locked);
				self.push_to_talk_section(ui);
				self.output_section(ui, locked);
			});
		});
		self.setup_window(&ui.ctx().clone());
		self.sync();
		// Keep the hand status current; fast only while it gates speech.
		let refresh = if locked { 100 } else { 1000 };
		ui.ctx()
			.request_repaint_after(Duration::from_millis(refresh));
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

	let options = eframe::NativeOptions {
		viewport: egui::ViewportBuilder::default()
			.with_inner_size([420.0, 640.0])
			.with_min_inner_size([340.0, 420.0]),
		..Default::default()
	};
	eframe::run_native(
		"poibox",
		options,
		Box::new(|cc| {
			egui_extras::install_image_loaders(&cc.egui_ctx);
			theme::apply(&cc.egui_ctx);
			cc.egui_ctx.all_styles_mut(|style| {
				style.spacing.item_spacing = egui::vec2(8.0, 7.0);
				style.spacing.button_padding = egui::vec2(10.0, 5.0);
			});
			Ok(Box::new(App::default()))
		}),
	)
}
