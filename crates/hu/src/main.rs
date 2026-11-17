use eframe::egui;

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
    eframe::run_native(
        "hoppou_utils",
        eframe::NativeOptions::default(),
        Box::new(|_| Ok(Box::new(App::default()))),
    )
}
