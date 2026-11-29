// Release builds are GUI apps, so Windows opens no console window; debug builds keep it for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

mod config;
mod dashboard;
mod diagnostics;
#[cfg(feature = "gpu")]
mod gpu_names;
mod inference;
mod poi;
mod preview;
mod scheduling;
mod session;
mod spoken;
mod theme;
mod ui;
#[cfg(target_os = "linux")]
mod vr_view;
#[cfg(target_os = "linux")]
mod wayvr;

use eframe::egui;
use poibox_fancify::Font;
use poibox_setup::{Installer, Part, Paths, State};
use poibox_stt::Activity;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

use config::Config;

/// Default window size, also used for the WayVR panel. Wide enough for the header
/// tabs to show both icons and labels beside the logo and primary button.
const WINDOW_SIZE: [f32; 2] = [1080.0, 780.0];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
	Live,
	Recording,
	Output,
	Jarvis,
	Downloads,
	Compute,
}

struct App {
	devices: Vec<String>,
	outputs: Vec<String>,
	compute_devices: Vec<inference::DeviceInfo>,
	compute_scan: Option<mpsc::Receiver<anyhow::Result<Vec<inference::DeviceInfo>>>>,
	/// An open native folder dialog for poi samples.
	poi_picker: Option<mpsc::Receiver<Option<std::path::PathBuf>>>,
	/// Speech output of the current listening session, for reading pasted text aloud.
	speaker: Arc<Mutex<Option<poibox_tts::Speaker>>>,
	/// Text pasted into the Read aloud box.
	read_aloud: String,
	compute_error: String,
	priority_error: String,
	applied_priority: (i32, scheduling::GpuPriority),
	/// Dawn keeps context zero alive across model reloads.
	gpu_profile: Option<(inference::Device, scheduling::GpuPriority)>,
	config: Config,
	/// What is on disk, to save only when something changed.
	saved: Config,
	chatbox: Arc<poibox_osc::Chatbox>,
	listener: Option<poibox_stt::Listener>,
	/// A listener being started on a worker thread, since loading the models takes seconds.
	starting: Option<mpsc::Receiver<Result<poibox_stt::Listener, String>>>,
	heard: Arc<Mutex<String>>,
	activity: Arc<Mutex<Activity>>,
	voice_stage: Arc<Mutex<Option<&'static str>>>,
	vrchat_output: Arc<Mutex<Option<poibox_tts::VrchatOutput>>>,
	error: String,
	hand: Arc<poibox_vr::HandNearHead>,
	/// Live copies of settings the listener thread reads while running.
	hand_to_talk: Arc<AtomicBool>,
	send_chatbox: Arc<AtomicBool>,
	wait_for_sentence: Arc<AtomicBool>,
	chatbox_per_sentence: Arc<AtomicBool>,
	/// `chatbox_join_seconds` as `f32` bits.
	chatbox_join: Arc<AtomicU32>,
	/// Chatbox text following synthesized speech, kept across utterances.
	spoken: Arc<Mutex<spoken::Spoken>>,
	/// Finished utterances whose first sentence is not in the chatbox yet; keeps typing shown.
	session: Arc<session::Session>,
	font: Arc<Mutex<Font>>,
	poi_folder: Arc<Mutex<String>>,
	/// The Jarvis tab: the chat, its actions and Jarvis's own settings. Made with
	/// the window's egui context (`attach_jarvis`); `None` before that.
	jarvis_panel: Option<jarvis_panel::JarvisPanel>,
	/// Asks spoken questions through the panel's Jarvis, from the listener thread.
	jarvis: Option<jarvis_panel::Asker>,
	/// Whether the screenshot layer was last installed (`Some(true)`) or removed.
	jarvis_layer: Option<bool>,
	jarvis_enabled: Arc<AtomicBool>,
	/// Mirrored from the config by `sync()`; empty speaks with the speech voice.
	jarvis_voice: Arc<Mutex<String>>,
	/// Why the screenshot layer couldn't be installed, shown on the Jarvis tab.
	jarvis_status: String,
	/// Last API key observed from the panel; credentials stay outside Config.
	jarvis_key: String,
	jarvis_key_error: Option<String>,
	input_level_db: f32,
	level_updated: Instant,
	paths: Paths,
	installer: Installer,
	page: Page,
	panel_renderer: Option<dashboard::Renderer>,
	quit_requested: bool,
	panel_only: bool,
}

impl Default for App {
	fn default() -> Self {
		let saved = Config::load();
		let config = saved.clone();
		let priority_error = scheduling::apply(config.cpu_niceness, config.gpu_priority)
			.err()
			.map(|error| error.to_string())
			.unwrap_or_default();
		let applied_priority = (config.cpu_niceness, config.gpu_priority);
		tracing::info!(cpu_niceness = config.cpu_niceness, gpu_priority = ?config.gpu_priority,
            device = ?config.compute_device, priority_error, "compute scheduling configured");
		// shortcut: without a local data folder (never on Windows), use the working directory.
		let mut paths =
			Paths::new(poibox_setup::data_dir().unwrap_or_else(|| "poibox-data".into()));
		paths.gpu = config.compute_device.is_gpu();
		paths.speech_model = config.speech_model;
		let installer = Installer::new(&paths);
		// One OSC connection, shared by the chatbox and Jarvis's avatar tools.
		let chatbox = Arc::new(poibox_osc::Chatbox::new());
		let mut app = Self {
			devices: poibox_stt::input_devices(),
			outputs: poibox_tts::output_devices(),
			compute_devices: vec![inference::DeviceInfo::cpu()],
			compute_scan: None,
			poi_picker: None,
			speaker: Arc::default(),
			read_aloud: String::new(),
			compute_error: String::new(),
			priority_error,
			applied_priority,
			gpu_profile: None,
			hand: poibox_vr::HandNearHead::spawn(config.hand_distance_cm / 100.0, config.left_hand),
			hand_to_talk: Arc::new(AtomicBool::new(config.hand_to_talk)),
			send_chatbox: Arc::new(AtomicBool::new(config.chatbox)),
			wait_for_sentence: Arc::new(AtomicBool::new(config.wait_for_sentence)),
			chatbox_per_sentence: Arc::new(AtomicBool::new(config.chatbox_per_sentence)),
			chatbox_join: Arc::new(AtomicU32::new(config.chatbox_join_seconds.to_bits())),
			spoken: Arc::default(),
			session: Arc::default(),
			font: Arc::new(Mutex::new(config.font)),
			poi_folder: Arc::new(Mutex::new(config.poi_sound_folder.clone())),
			jarvis_panel: None,
			jarvis: None,
			jarvis_layer: None,
			jarvis_enabled: Arc::new(AtomicBool::new(config.jarvis)),
			jarvis_voice: Arc::new(Mutex::new(config.jarvis_voice.clone())),
			jarvis_status: String::new(),
			jarvis_key: jarvis::load_key(),
			jarvis_key_error: None,
			input_level_db: f32::NEG_INFINITY,
			level_updated: Instant::now(),
			config,
			saved,
			chatbox,
			listener: None,
			starting: None,
			heard: Arc::default(),
			activity: Arc::new(Mutex::new(Activity::Waiting)),
			voice_stage: Arc::default(),
			vrchat_output: Arc::default(),
			error: String::new(),
			paths,
			installer,
			page: Page::Live,
			panel_renderer: None,
			quit_requested: false,
			panel_only: false,
		};
		app.hand.panel().set_enabled(app.config.steamvr_panel);
		if !app.ready() {
			app.page = Page::Downloads;
		}
		// Remember the devices shown on first run. A saved device that is
		// unplugged stays saved, so it is picked again once it's back.
		if app.config.device.is_empty() {
			app.config.device = app.device().to_owned();
		}
		if app.config.output_device.is_empty() {
			app.config.output_device = app.output().to_owned();
		}
		app.scan_compute_devices();
		app
	}
}

impl App {
	fn compute_label(&self) -> &str {
		self.compute_devices
			.iter()
			.find(|info| info.device == self.config.compute_device)
			.map(|info| info.name.as_str())
			.unwrap_or(if self.compute_scan.is_some() {
				"Discovering GPU…"
			} else {
				"Selected GPU unavailable"
			})
	}

	fn gpu_restart_needed(&self) -> bool {
		inference::restart_needed(
			self.gpu_profile,
			self.config.compute_device,
			self.config.gpu_priority,
		)
	}

	fn scan_compute_devices(&mut self) {
		if self.compute_scan.is_some() {
			return;
		}
		let (tx, rx) = mpsc::channel();
		self.compute_scan = Some(rx);
		std::thread::spawn(move || {
			let _ = tx.send(inference::devices());
		});
	}

	fn device(&self) -> &str {
		pick(&self.devices, &self.config.device)
	}

	fn output(&self) -> &str {
		pick(&self.outputs, &self.config.output_device)
	}

	/// Makes the Jarvis panel; its images and repaints use `ctx`.
	fn attach_jarvis(&mut self, ctx: &egui::Context) {
		if let Err(error) = config::migrate_jarvis() {
			self.jarvis_status = format!("Could not migrate Jarvis settings: {error:#}");
			return;
		}
		let osc: Arc<dyn jarvis::Osc> = Arc::new(JarvisOsc(self.chatbox.clone()));
		let panel = jarvis_panel::JarvisPanel::new(ctx, Some(osc));
		self.jarvis = Some(panel.asker(ctx));
		self.jarvis_panel = Some(panel);
	}

	fn save_jarvis_key(&mut self) {
		self.jarvis_key_error = jarvis::save_key(&self.jarvis_key)
			.err()
			.map(|error| format!("Could not save the API key: {error:#}"));
	}

	/// Installs the screenshot layer while the panel's screenshot tool is on (at
	/// start too, refreshing the copy VR apps load), and removes it when off.
	fn sync_jarvis_layer(&mut self) {
		let Some(jarvis) = &self.jarvis else { return };
		let wanted = cfg!(target_os = "linux") && jarvis.settings().screenshot;
		if self.jarvis_layer == Some(wanted) {
			return;
		}
		self.jarvis_layer = Some(wanted);
		#[cfg(target_os = "linux")]
		{
			self.jarvis_status = match vr_view::apply(wanted) {
				Ok(()) => String::new(),
				Err(why) => why,
			};
		}
	}

	fn running(&self) -> bool {
		self.listener.is_some() || self.starting.is_some()
	}

	/// Collects initialization results and recording device errors.
	fn poll(&mut self) {
		if let Some(picked) = self.poi_picker.as_ref().and_then(|rx| rx.try_recv().ok()) {
			self.poi_picker = None;
			if let Some(folder) = picked {
				self.config.poi_sound_folder = folder.to_string_lossy().into_owned();
			}
		}
		if let Some(scan) = &self.compute_scan {
			match scan.try_recv() {
				Ok(result) => {
					self.compute_scan = None;
					match result {
						Ok(devices) => {
							// Nothing to accelerate with; CPU-only builds keep saved GPU choices visible.
							if inference::GPU_SUPPORTED
								&& self.config.compute_device.is_gpu()
								&& !devices.iter().any(|info| info.device.is_gpu())
								&& !self.running()
							{
								self.config.compute_device = inference::Device::Cpu;
								self.sync();
							}
							self.compute_devices = devices;
							self.compute_error.clear();
						}
						Err(error) => self.compute_error = error.to_string(),
					}
				}
				Err(mpsc::TryRecvError::Disconnected) => {
					self.compute_scan = None;
					self.compute_error = "Compute device discovery stopped unexpectedly".into();
				}
				Err(mpsc::TryRecvError::Empty) => {}
			}
		}
		if let Some(rx) = &self.starting {
			match rx.try_recv() {
				Err(mpsc::TryRecvError::Empty) => {}
				result => {
					self.starting = None;
					match result {
						Ok(Ok(l)) => {
							l.set_input_gain(self.config.input_gain_db);
							self.listener = Some(l);
						}
						Ok(Err(e)) => {
							self.stop();
							self.error = e;
						}
						Err(_) => {
							self.stop();
							self.error = "Unable to initialize speech recognition.".into();
						}
					}
				}
			}
		}
		if let Some(e) = self.listener.as_ref().and_then(poibox_stt::Listener::error) {
			self.stop();
			self.error = e;
		}
		if let Some(listener) = &self.listener {
			let now = Instant::now();
			if now.duration_since(self.level_updated) >= Duration::from_millis(100) {
				let peak = listener.take_input_level();
				self.input_level_db = if peak > 0.0 {
					20.0 * peak.log10()
				} else {
					f32::NEG_INFINITY
				};
				self.level_updated = now;
			}
		} else {
			self.input_level_db = f32::NEG_INFINITY;
		}
	}

	fn stop(&mut self) {
		self.session.cancel();
		self.chatbox.cancel_delayed();
		(self.listener, self.starting) = (None, None);
		*self.speaker.lock().unwrap() = None;
		self.chatbox.set_typing(false);
	}

	fn start(&mut self, ctx: &egui::Context) {
		if self.gpu_restart_needed() {
			self.error = "Restart poibox to apply the selected GPU adapter or batch size.".into();
			return;
		}
		if self.config.compute_device.is_gpu() {
			self.gpu_profile = Some((self.config.compute_device, self.config.gpu_priority));
		}
		let (chatbox, send_chatbox) = (self.chatbox.clone(), self.send_chatbox.clone());
		let (typing_chatbox, typing_enabled) = (chatbox.clone(), send_chatbox.clone());
		self.stop();
		self.session = Arc::default();
		self.speaker = Arc::default();
		self.spoken = Arc::default();
		let session = self.session.clone();
		let typing_session = session.clone();
		let awaiting_text = session.awaiting.clone();
		let typing_awaiting = awaiting_text.clone();
		let hearing = Arc::new(AtomicBool::new(false));
		let typing_hearing = hearing.clone();
		let wait_for_sentence = self.wait_for_sentence.clone();
		let chatbox_per_sentence = self.chatbox_per_sentence.clone();
		let (chatbox_join, spoken) = (self.chatbox_join.clone(), self.spoken.clone());
		let font = self.font.clone();
		let poi_folder = self.poi_folder.clone();
		let speaker = self.speaker.clone();
		let (jarvis, jarvis_enabled) = (self.jarvis.clone(), self.jarvis_enabled.clone());
		let jarvis_voice = self.jarvis_voice.clone();
		let jarvis_per_sentence = chatbox_per_sentence.clone();
		let jarvis_spoken = spoken.clone();
		let (jarvis_chatbox, jarvis_send, jarvis_font) =
			(chatbox.clone(), send_chatbox.clone(), font.clone());
		let (heard, ctx) = (self.heard.clone(), ctx.clone());
		let jarvis_heard = heard.clone();
		let (hand, hand_to_talk) = (self.hand.clone(), self.hand_to_talk.clone());
		let (device, model_dir) = (self.device().to_owned(), self.paths.speech());
		let input_gain_db = self.config.input_gain_db;
		let (speak, output) = (self.config.speak, self.output().to_owned());
		let tts_voice = self.config.tts_voice.clone();
		let direct_voice = self.config.voice_to_vrchat && speak;
		let monitor = (direct_voice && self.config.monitor_voice).then(|| output.clone());
		let vrchat_output = self.vrchat_output.clone();
		let compute_device = self.config.compute_device;
		let gpu_priority = self.config.gpu_priority;
		// Each run owns its status so cancelled workers cannot update a later run.
		self.activity = Arc::new(Mutex::new(Activity::Processing(
			if compute_device.is_gpu() {
				"Initializing GPU"
			} else {
				"Preparing audio"
			},
		)));
		self.voice_stage = Arc::default();
		let activity = self.activity.clone();
		let voice_stage = self.voice_stage.clone();
		let (tts_dir, espeak_dir) = (self.paths.voice(), self.paths.espeak());
		let (tx, rx) = mpsc::channel();
		self.starting = Some(rx);
		self.error.clear();
		self.heard.lock().unwrap().clear();
		std::thread::spawn(move || {
			let repaint = ctx.clone();
			let started = (|| {
				let profile = inference::provider(compute_device, gpu_priority)?;
				let provider = profile.name.as_str();
				let output = if direct_voice {
					*activity.lock().unwrap() =
						Activity::Processing("Initializing VRChat recording device");
					ctx.request_repaint();
					let mut route = vrchat_output.lock().unwrap();
					if route.is_none() {
						*route = Some(poibox_tts::VrchatOutput::new()?);
					}
					route.as_ref().unwrap().output_name().to_owned()
				} else {
					output
				};
				*activity.lock().unwrap() = Activity::Waiting;
				tracing::info!(provider, "loading models");
				if compute_device.is_gpu()
					&& !model_dir.join("tokens.txt").is_file()
					&& let Err(error) = poibox_setup::prepare_fourier_gpu_cache(&model_dir)
				{
					tracing::warn!(
						"GPU cache preparation unavailable; using original decoder: {error:#}"
					);
				}
				let voice_ctx = ctx.clone();
				let playback = speak
					.then(|| {
						poibox_tts::Playback::start(
							&tts_dir,
							&espeak_dir,
							&output,
							monitor.as_deref(),
							provider,
							&tts_voice,
							move |stage| {
								*voice_stage.lock().unwrap() = stage;
								voice_ctx.request_repaint();
							},
						)
					})
					.transpose()?;
				*speaker.lock().unwrap() = playback.as_ref().map(poibox_tts::Playback::speaker);
				let activity_ctx = ctx.clone();
				let interim_enabled = wait_for_sentence.clone();
				poibox_stt::start(
					&device,
					&model_dir,
					provider,
					input_gain_db,
					move || !hand_to_talk.load(Ordering::Relaxed) || hand.near(),
					move || !interim_enabled.load(Ordering::Relaxed),
					move |mut text, is_final| {
						if !session.active() {
							return;
						}
						if wait_for_sentence.load(Ordering::Relaxed) && !is_final {
							return;
						}
						if is_final
							&& jarvis_enabled.load(Ordering::Relaxed)
							&& let Some(corrected) = jarvis::correct_command(&text)
						{
							text = corrected;
						}
						*heard.lock().unwrap() = text.clone();
						// Sentences follow the voice; interim text would run ahead of it, so it is skipped.
						let per_sentence =
							playback.is_some() && chatbox_per_sentence.load(Ordering::Relaxed);
						if send_chatbox.load(Ordering::Relaxed) && !per_sentence {
							chatbox.set(&font.lock().unwrap().apply(&text));
						}
						if let Some(playback) = playback.as_ref().filter(|_| is_final) {
							let on_sentence = per_sentence.then(|| {
								let (chatbox, send_chatbox, font) =
									(chatbox.clone(), send_chatbox.clone(), font.clone());
								let (chatbox_join, spoken) = (chatbox_join.clone(), spoken.clone());
								let (awaiting_text, hearing) =
									(awaiting_text.clone(), hearing.clone());
								awaiting_text.fetch_add(1, Ordering::Relaxed);
								let session = session.clone();
								let mut continues = false;
								Box::new(move |sentence: &str, delay, length| {
									if !session.active() {
										return;
									}
									let join = f32::from_bits(chatbox_join.load(Ordering::Relaxed));
									// Hand-edited configs may hold inf/NaN, which Duration rejects with a panic.
									let join = if join.is_finite() {
										join.clamp(0.0, 10.0)
									} else {
										3.0
									};
									let text = spoken.lock().unwrap().add(
										sentence,
										Instant::now() + delay,
										length,
										Duration::from_secs_f32(join),
										continues,
									);
									let continues_before = continues;
									continues = true;
									let message = font.lock().unwrap().apply(&text);
									let send_chatbox = send_chatbox.clone();
									// Weak: a strong handle queued inside the chatbox would keep it alive.
									let weak = Arc::downgrade(&chatbox);
									let (awaiting_text, hearing) =
										(awaiting_text.clone(), hearing.clone());
									let first = !continues_before;
									let session = session.clone();
									chatbox.set_after(
										delay,
										Box::new(move || {
											if !session.active() {
												return None;
											}
											// The text typing announced is visible now.
											if first
												&& awaiting_text.fetch_sub(1, Ordering::Relaxed)
													== 1 && !hearing.load(Ordering::Relaxed)
												&& let Some(chatbox) = weak.upgrade()
											{
												chatbox.set_typing(false);
											}
											send_chatbox.load(Ordering::Relaxed).then_some(message)
										}),
									);
								}) as poibox_tts::OnSentence
							});
							let folder = poi_folder.lock().unwrap().clone();
							let pieces = if folder.is_empty() {
								Vec::new()
							} else {
								poi::pieces(&text, folder.as_ref())
							};
							if !pieces.iter().any(|p| matches!(p, poi::Piece::Sound(..))) {
								playback.say_then(&text, on_sentence);
							} else {
								// One callback for all pieces: captions join, and typing ends once.
								let shared = on_sentence.map(|f| Arc::new(Mutex::new(f)));
								for piece in pieces {
									let part = shared.clone().map(|f| {
										Box::new(move |s: &str, delay, length| {
											(f.lock().unwrap())(s, delay, length);
										}) as poibox_tts::OnSentence
									});
									match piece {
										poi::Piece::Speech(speech) => {
											playback.say_then(&speech, part)
										}
										poi::Piece::Sound(sound, word) => {
											playback.play_sound(&sound, &word, part);
										}
									}
								}
							}
						}
						if is_final
							&& jarvis_enabled.load(Ordering::Relaxed)
							&& let Some(jarvis) = &jarvis
							&& let Some(question) = jarvis::question(&text)
						{
							let heard = jarvis_heard.clone();
							let voice = jarvis_voice.lock().unwrap().clone();
							let (per_sentence, spoken) =
								(jarvis_per_sentence.clone(), jarvis_spoken.clone());
							let speaker = playback.as_ref().map(poibox_tts::Playback::speaker);
							let (chatbox, send, font, ctx) = (
								jarvis_chatbox.clone(),
								jarvis_send.clone(),
								jarvis_font.clone(),
								ctx.clone(),
							);
							let session = session.clone();
							let queued = Arc::new(AtomicBool::new(false));
							let queue = {
								let speaker = speaker.clone();
								let (chatbox, send, font, spoken, per_sentence, queued, heard, ctx) = (
									chatbox.clone(),
									send.clone(),
									font.clone(),
									spoken.clone(),
									per_sentence.clone(),
									queued.clone(),
									heard.clone(),
									ctx.clone(),
								);
								let session = session.clone();
								let prefix = Mutex::new(String::new());
								Arc::new(move |sentence: &str| {
									if !session.active() {
										return;
									}
									let Some(speaker) = &speaker else {
										return;
									};
									let mut text = prefix.lock().unwrap();
									if !text.is_empty() {
										text.push(' ');
									}
									text.push_str(sentence);
									let message = format!("Jarvis: {text}");
									drop(text);
									*heard.lock().unwrap() = message.clone();
									let on_sentence =
										per_sentence.load(Ordering::Relaxed).then(|| {
											let (chatbox, send, font, spoken) = (
												chatbox.clone(),
												send.clone(),
												font.clone(),
												spoken.clone(),
											);
											let session = session.clone();
											let mut message = Some(message);
											Box::new(move |_: &str, delay, _| {
												if !session.active() {
													return;
												}
												if let Some(message) = message.take() {
													*spoken.lock().unwrap() =
														spoken::Spoken::default();
													let (send, font) = (send.clone(), font.clone());
													let session = session.clone();
													chatbox.set_after(
														delay,
														Box::new(move || {
															(session.active()
																&& send.load(Ordering::Relaxed))
															.then(|| {
																font.lock().unwrap().apply(&message)
															})
														}),
													);
												}
											}) as poibox_tts::OnSentence
										});
									speaker.say_as(sentence, &voice, on_sentence);
									queued.store(true, Ordering::Relaxed);
									ctx.request_repaint();
								})
							};
							let streaming = queue.clone();
							jarvis.ask_with_speech(
								question,
								Box::new(move |sentence| streaming(sentence)),
								Box::new(move |answer| {
									if !session.active() {
										return;
									}
									match answer {
										Ok(answer) => {
											if !queued.load(Ordering::Relaxed) {
												queue(&answer);
											}
											*heard.lock().unwrap() = format!("Jarvis: {answer}");
											let synced = speaker.is_some()
												&& per_sentence.load(Ordering::Relaxed);
											if !synced && send.load(Ordering::Relaxed) {
												*spoken.lock().unwrap() = spoken::Spoken::default();
												let font = *font.lock().unwrap();
												chatbox
													.set(&font.apply(&format!("Jarvis: {answer}")));
											}
										}
										Err(error) => {
											tracing::warn!("Jarvis: {error}");
											*heard.lock().unwrap() =
												format!("Jarvis couldn't answer: {error}");
										}
									}
									ctx.request_repaint();
								}),
							);
						}
						ctx.request_repaint();
					},
					move |next| {
						if !typing_session.active() {
							return;
						}
						// Typing from hearing speech until its text appears in the chatbox.
						typing_hearing.store(next.is_speech(), Ordering::Relaxed);
						if next.is_speech() {
							typing_chatbox.set_typing(typing_enabled.load(Ordering::Relaxed));
						} else if typing_awaiting.load(Ordering::Relaxed) == 0 {
							typing_chatbox.set_typing(false);
						}
						let mut current = activity.lock().unwrap();
						if *current != next {
							*current = next;
							drop(current);
							activity_ctx.request_repaint();
						}
					},
				)
			})();
			// If the user cancelled meanwhile, the listener is dropped here.
			let _ = tx.send(started.map_err(|e| format!("{e:#}")));
			repaint.request_repaint();
		});
	}

	fn required_parts(&self) -> Vec<Part> {
		Part::ALL
			.into_iter()
			.filter(|p| p.for_listening() || self.config.speak)
			.collect()
	}

	/// Whether everything needed for the current settings is downloaded.
	fn ready(&self) -> bool {
		self.required_parts()
			.into_iter()
			.all(|p| self.installer.state(p) == State::Installed)
	}

	/// Pushes UI settings to the background threads that read them live.
	fn sync(&mut self) {
		self.hand
			.panel()
			.set_enabled(self.panel_only || self.config.steamvr_panel);
		if !self.config.speak || !self.config.voice_to_vrchat {
			self.vrchat_output.lock().unwrap().take();
		}
		if self.paths.gpu != self.config.compute_device.is_gpu()
			|| self.paths.speech_model != self.config.speech_model
		{
			self.paths.gpu = self.config.compute_device.is_gpu();
			self.paths.speech_model = self.config.speech_model;
			self.installer = Installer::new(&self.paths);
		}
		let relaxed = Ordering::Relaxed;
		self.hand_to_talk.store(self.config.hand_to_talk, relaxed);
		self.send_chatbox.store(self.config.chatbox, relaxed);
		if !self.config.chatbox || !self.running() {
			self.chatbox.set_typing(false);
		}
		self.wait_for_sentence
			.store(self.config.wait_for_sentence, relaxed);
		self.chatbox_per_sentence
			.store(self.config.chatbox_per_sentence, relaxed);
		self.chatbox_join
			.store(self.config.chatbox_join_seconds.to_bits(), relaxed);
		*self.font.lock().unwrap() = self.config.font;
		self.poi_folder
			.lock()
			.unwrap()
			.clone_from(&self.config.poi_sound_folder);
		self.jarvis_enabled.store(self.config.jarvis, relaxed);
		self.jarvis_voice
			.lock()
			.unwrap()
			.clone_from(&self.config.jarvis_voice);
		self.sync_jarvis_layer();
		if let Some(speaker) = self.speaker.lock().unwrap().as_ref() {
			speaker.set_voice(&self.config.tts_voice);
		}
		if let Some(listener) = &self.listener {
			listener.set_input_gain(self.config.input_gain_db);
		}
		self.hand.set_distance(self.config.hand_distance_cm / 100.0);
		self.hand.set_left(self.config.left_hand);
	}
}

impl App {
	fn save_when_idle(&mut self, desktop_pointer_down: bool) {
		if self.config != self.saved
			&& !desktop_pointer_down
			&& !self
				.panel_renderer
				.as_ref()
				.is_some_and(dashboard::Renderer::pointer_down)
		{
			self.config.save();
			self.saved = self.config.clone();
		}
	}

	fn set_startup(&mut self, enabled: bool) {
		let result = (|| -> anyhow::Result<()> {
			let manifest = dirs::config_dir()
				.ok_or_else(|| anyhow::anyhow!("No configuration directory available"))?
				.join("poibox")
				.join("steamvr.vrmanifest");
			self.hand.startup().set_enabled(
				enabled,
				manifest,
				std::env::var_os("POIBOX_LAUNCHER")
					.map(std::path::PathBuf::from)
					.map(Ok)
					.unwrap_or_else(std::env::current_exe)?,
			);
			Ok(())
		})();
		if let Err(error) = result {
			self.error = format!("SteamVR startup: {error:#}");
		}
	}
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
		self.session.cancel();
		self.hand.stop();
		if self.config != self.saved {
			self.config.save();
		}
	}
}

impl eframe::App for App {
	fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
		self.poll();
		self.render(ui);
		self.sync();
		if self.quit_requested {
			ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
		}
		// WayVR's close button would end the panel; keep it in WayVR's window list instead.
		#[cfg(target_os = "linux")]
		if wayvr::inside()
			&& !self.quit_requested
			&& ui.input(|input| input.viewport().close_requested())
		{
			ui.ctx()
				.send_viewport_cmd(egui::ViewportCommand::CancelClose);
			ui.ctx()
				.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
		}
		if self.hand.panel().visible() {
			ui.ctx()
				.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
		}
		// Keep the hand status current; fast only while it gates speech.
		let refresh = if self.running() || self.installer.busy() || self.hand.panel().visible() {
			Duration::from_millis(100)
		} else {
			Duration::from_secs(1)
		};
		ui.ctx().request_repaint_after(refresh);
		self.save_when_idle(ui.input(|i| i.pointer.any_down()));
	}
}

/// Jarvis's handle on the app's one VRChat OSC connection.
struct JarvisOsc(Arc<poibox_osc::Chatbox>);

impl jarvis::Osc for JarvisOsc {
	fn query<'a>(&'a self, path: &'a str) -> jarvis::BoxFuture<'a, Result<String, String>> {
		Box::pin(self.0.query(path))
	}

	fn send<'a>(
		&'a self,
		address: &'a str,
		value: jarvis::OscValue,
	) -> jarvis::BoxFuture<'a, Result<(), String>> {
		use poibox_osc::Value;
		let value = match value {
			jarvis::OscValue::Bool(b) => Value::Bool(b),
			jarvis::OscValue::Int(i) => Value::Int(i),
			jarvis::OscValue::Float(f) => Value::Float(f),
			jarvis::OscValue::Text(s) => Value::Text(s),
		};
		Box::pin(self.0.send(address, value))
	}
}

fn main() -> eframe::Result {
	#[cfg(target_os = "linux")]
	if std::env::args_os().any(|argument| argument == wayvr::PRINT_CLIPBOARD) {
		return wayvr::print_clipboard().map_err(|error| eframe::Error::AppCreation(error.into()));
	}
	tracing_subscriber::registry()
		.with(tracing_subscriber::fmt::layer().compact().without_time())
		.with(diagnostics::writer().map(|writer| {
			tracing_subscriber::fmt::layer()
				.compact()
				.with_ansi(false)
				.with_writer(writer)
		}))
		.with(
			Targets::new()
				.with_default(LevelFilter::INFO)
				// Warns about every odd mDNS record from other devices on the network.
				.with_target("vrchat_osc::mdns::utils", LevelFilter::OFF),
		)
		.init();
	tracing::info!(
		version = env!("CARGO_PKG_VERSION"),
		platform = std::env::consts::OS,
		"poibox started"
	);

	if std::env::args_os().any(|argument| argument == poibox_vr::STARTUP_ARGUMENT) {
		return dashboard::run_panel_only()
			.map_err(|error| eframe::Error::AppCreation(error.into()));
	}

	#[cfg(debug_assertions)]
	{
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
	}

	let options = eframe::NativeOptions {
		viewport: egui::ViewportBuilder::default()
			.with_inner_size(WINDOW_SIZE)
			.with_min_inner_size([400.0, 540.0]),
		..Default::default()
	};
	eframe::run_native(
		"poibox",
		options,
		Box::new(|cc| {
			egui_extras::install_image_loaders(&cc.egui_ctx);
			theme::apply(&cc.egui_ctx);
			Ok(Box::new(dashboard::Desktop::new(App::default(), cc)))
		}),
	)
}

#[test]
fn app_state_can_be_shared_with_the_dashboard_worker() {
	fn assert_send<T: Send>() {}
	assert_send::<App>();
}
