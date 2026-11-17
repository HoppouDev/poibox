use eframe::egui;
use tracing::level_filters::LevelFilter;

#[derive(Default)]
struct App {
	input: String,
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
