use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;
use tracing::level_filters::LevelFilter;

const DEFAULT_MODEL: &str = "models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8";

struct App {
	input: String,
	devices: Vec<String>,
	device: String,
	model_dir: String,
	chatbox: Arc<hu_osc::Chatbox>,
	listener: Option<hu_stt::Listener>,
	heard: Arc<Mutex<String>>,
	error: String,
}

impl Default for App {
	fn default() -> Self {
		let devices = hu_stt::input_devices();
		Self {
			input: String::new(),
			device: devices.first().cloned().unwrap_or_default(),
			devices,
			model_dir: DEFAULT_MODEL.into(),
			chatbox: Arc::default(),
			listener: None,
			heard: Arc::default(),
			error: String::new(),
		}
	}
}

impl App {
	fn speech_ui(&mut self, ui: &mut egui::Ui) {
		let listening = self.listener.is_some();
		ui.add_enabled_ui(!listening, |ui| {
			egui::ComboBox::from_label("Microphone")
				.selected_text(&self.device)
				.show_ui(ui, |ui| {
					for d in &self.devices {
						ui.selectable_value(&mut self.device, d.clone(), d);
					}
				});
			ui.horizontal(|ui| {
				ui.label("Model");
				ui.text_edit_singleline(&mut self.model_dir);
			});
		});

		let mut on = listening;
		ui.checkbox(&mut on, "Speech to chatbox");
		if on && !listening {
			let (chatbox, heard, ctx) =
				(self.chatbox.clone(), self.heard.clone(), ui.ctx().clone());
			let started = hu_stt::start(
				&self.device,
				&PathBuf::from(&self.model_dir),
				move |text, _| {
					chatbox.set(&hu_fancify::magic(&text));
					*heard.lock().unwrap() = text;
					ctx.request_repaint();
				},
			);
			match started {
				Ok(l) => (self.listener, self.error) = (Some(l), String::new()),
				Err(e) => self.error = format!("{e:#}"),
			}
		} else if !on {
			self.listener = None;
		}

		ui.label(hu_fancify::magic(&self.heard.lock().unwrap()));
		if !self.error.is_empty() {
			ui.colored_label(ui.visuals().error_fg_color, &self.error);
		}
	}
}

impl eframe::App for App {
	fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
		egui::CentralPanel::default().show(ui, |ui| {
			ui.text_edit_multiline(&mut self.input);
			let out = hu_fancify::magic(&self.input);
			ui.label(&out);
			if ui.button("Copy").clicked() {
				ui.ctx().copy_text(out);
			}
			ui.separator();
			self.speech_ui(ui);
		});
	}
}

fn main() -> eframe::Result {
	tracing_subscriber::fmt()
		.with_max_level(LevelFilter::INFO)
		.compact()
		.without_time()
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
		"hoppou_utils",
		eframe::NativeOptions::default(),
		Box::new(|_| Ok(Box::new(App::default()))),
	)
}
