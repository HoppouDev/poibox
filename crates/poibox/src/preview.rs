//! A local rendering of VRChat's default chat bubble.

use std::sync::Arc;

use eframe::egui::{
	self, Align, Color32, FontFamily, FontId, Rect, RichText, Sense, Shape, Stroke, pos2, vec2,
};
use egui::text::{Galley, LayoutJob, TextFormat};
use poibox_osc::{MAX_CHARS, MAX_LINES};

use crate::theme;

// Default 280-point text width, with a little extra horizontal padding.
const WIDTH: f32 = 312.0;
const PADDING: egui::Vec2 = vec2(16.0, 10.0);
const FONT_SIZE: f32 = 18.0;
const LINE_HEIGHT: f32 = FONT_SIZE * 1.362;
const BACKGROUND: Color32 = Color32::from_rgb(24, 27, 31);

fn layout(ctx: &egui::Context, text: String) -> Arc<Galley> {
	let mut job = LayoutJob::single_section(
		text,
		TextFormat {
			font_id: FontId::new(FONT_SIZE, FontFamily::Name(theme::CHATBOX_FONT.into())),
			color: Color32::WHITE,
			line_height: Some(LINE_HEIGHT),
			..Default::default()
		},
	);
	job.wrap.max_width = WIDTH - PADDING.x * 2.0;
	job.wrap.max_rows = MAX_LINES;
	job.wrap.overflow_character = None;
	job.halign = Align::Center;
	// shortcut: egui approximates TMP word breaks; use TMP-compatible layout if exact parity is needed.
	ctx.fonts_mut(|fonts| fonts.layout_job(job))
}

/// The page VRChat shows first: long text is paged from its beginning.
fn first_page(text: &str) -> (String, usize) {
	let pages = poibox_osc::pages(text);
	(pages.first().cloned().unwrap_or_default(), pages.len())
}

pub fn show(ui: &mut egui::Ui, text: &str) {
	let (page, count) = first_page(text);
	let units = page.encode_utf16().count();
	let galley = layout(ui.ctx(), page);
	let rows = galley.rows.len();
	let clipped = galley.elided;
	let bubble = Rect::from_center_size(
		pos2(0.0, galley.size().y / 2.0 + PADDING.y),
		galley.size() + PADDING * 2.0,
	);
	let scale = (ui.available_width() / WIDTH).clamp(0.0, 1.0);
	let (area, response) = ui.allocate_exact_size(
		vec2(ui.available_width(), (bubble.height() + 10.0) * scale),
		Sense::hover(),
	);
	response.widget_info(|| {
		egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text())
	});
	let transform = egui::emath::TSTransform::new(vec2(area.center().x, area.top()), scale);
	for mut shape in [
		Shape::rect_filled(bubble, 18, BACKGROUND),
		Shape::convex_polygon(
			vec![
				pos2(-6.25, bubble.bottom() - 1.0),
				pos2(0.0, bubble.bottom() + 10.0),
				pos2(6.25, bubble.bottom() - 1.0),
			],
			BACKGROUND,
			Stroke::NONE,
		),
		Shape::galley(pos2(0.0, PADDING.y), galley, Color32::WHITE),
	] {
		shape.transform(transform);
		ui.painter().add(shape);
	}
	ui.add_space(4.0);
	ui.label(
		RichText::new(if count > 1 {
			format!(
				"{units}/{MAX_CHARS} characters · {rows}/{MAX_LINES} lines · page 1 of {count}, the rest follow"
			)
		} else {
			format!("{units}/{MAX_CHARS} characters · {rows}/{MAX_LINES} lines")
		})
		.small()
		.weak(),
	);
	if clipped {
		ui.label(
			RichText::new("Text beyond the ninth wrapped line is hidden.")
				.small()
				.color(theme::PEACH),
		);
	}
}

#[test]
fn wraps_words_and_clips_at_nine_rows() {
	let ctx = egui::Context::default();
	theme::apply(&ctx);
	let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
		let short = layout(ui.ctx(), first_page("Hello, VRChat!").0);
		assert_eq!(short.rows.len(), 1);
		assert!(!short.elided);
		let sentence = layout(ui.ctx(), first_page(&"Hello VRChat. ".repeat(10)).0);
		assert!(sentence.rows.len() > 1);
		assert!(!sentence.elided);
		let explicit = layout(ui.ctx(), first_page("1\n2\n3\n4\n5\n6\n7\n8\n9\n10").0);
		assert_eq!(explicit.rows.len(), MAX_LINES);
		assert!(!explicit.elided);
		let long = layout(ui.ctx(), first_page(&("W".repeat(30) + "\n").repeat(5)).0);
		assert_eq!(long.rows.len(), MAX_LINES);
		assert!(long.elided);
		assert!(long.size().x <= WIDTH - PADDING.x * 2.0 + 1.0);
		assert!(
			long.size().y <= LINE_HEIGHT.ceil() * MAX_LINES as f32 + 1.0,
			"{:?}",
			long.size()
		);
		assert!(long.job.wrap.overflow_character.is_none());
		show(ui, "Hello, VRChat!");
		// Long text keeps its beginning, as VRChat shows it first.
		let (page, count) = first_page(&format!("Start {}end", "word ".repeat(60)));
		assert!(page.starts_with("Start word") && count > 1);
	});
	output.textures_delta.clear();
}
