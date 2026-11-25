//! Catppuccin Mocha with a mauve accent. Written by hand because catppuccin-egui
//! only supports egui up to 0.33.

use std::sync::Arc;

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Stroke};

pub const MAUVE: Color32 = Color32::from_rgb(0xcb, 0xa6, 0xf7);
pub const GREEN: Color32 = Color32::from_rgb(0xa6, 0xe3, 0xa1);
pub const RED: Color32 = Color32::from_rgb(0xf3, 0x8b, 0xa8);
pub const PEACH: Color32 = Color32::from_rgb(0xfa, 0xb3, 0x87);
pub const TEXT: Color32 = Color32::from_rgb(0xcd, 0xd6, 0xf4);
pub const SUBTEXT: Color32 = Color32::from_rgb(0xa6, 0xad, 0xc8);
pub const OVERLAY0: Color32 = Color32::from_rgb(0x6c, 0x70, 0x86);
/// Text on accent-filled buttons.
pub const CRUST: Color32 = Color32::from_rgb(0x11, 0x11, 0x1b);
pub const CHATBOX_FONT: &str = "Noto Sans";
const OVERLAY1: Color32 = Color32::from_rgb(0x7f, 0x84, 0x9c);
const SURFACE2: Color32 = Color32::from_rgb(0x58, 0x5b, 0x70);
const SURFACE1: Color32 = Color32::from_rgb(0x45, 0x47, 0x5a);
pub const SURFACE0: Color32 = Color32::from_rgb(0x31, 0x32, 0x44);
pub const BASE: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x2e);
pub const MANTLE: Color32 = Color32::from_rgb(0x18, 0x18, 0x25);

pub fn apply(ctx: &egui::Context) {
	fonts(ctx);
	let mut v = egui::Visuals::dark();
	// Text colour comes from the widget strokes, so selected items can use dark text.
	v.slider_trailing_fill = true;
	v.hyperlink_color = MAUVE;
	v.panel_fill = BASE;
	v.window_fill = BASE;
	v.window_stroke = Stroke::new(1.0, SURFACE0);
	v.faint_bg_color = MANTLE;
	v.extreme_bg_color = MANTLE;
	v.code_bg_color = MANTLE;
	v.error_fg_color = RED;
	v.warn_fg_color = PEACH;
	v.selection.bg_fill = MAUVE;
	v.selection.stroke = Stroke::new(1.0, CRUST);

	let w = &mut v.widgets;
	w.noninteractive.bg_fill = BASE;
	w.noninteractive.weak_bg_fill = BASE;
	w.noninteractive.bg_stroke = Stroke::new(1.0, SURFACE0);
	w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
	for (state, fill) in [
		(&mut w.inactive, SURFACE0),
		(&mut w.hovered, SURFACE2),
		(&mut w.active, SURFACE1),
		(&mut w.open, SURFACE0),
	] {
		state.bg_fill = fill;
		state.weak_bg_fill = fill;
		state.fg_stroke = Stroke::new(1.0, TEXT);
	}
	w.hovered.bg_stroke = Stroke::new(1.0, OVERLAY1);
	w.active.bg_stroke = Stroke::new(1.0, MAUVE);

	ctx.set_theme(egui::ThemePreference::Dark);
	ctx.set_visuals_of(egui::Theme::Dark, v);
	ctx.all_styles_mut(|style| {
		style.spacing.item_spacing = egui::vec2(10.0, 9.0);
		style.spacing.button_padding = egui::vec2(12.0, 7.0);
		style.spacing.interact_size.y = 28.0;
		style
			.text_styles
			.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
		style
			.text_styles
			.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
		style
			.text_styles
			.insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
	});
}

/// Embedded IBM Plex for the UI and Noto Sans for the chatbox preview (SIL OFL,
/// see `assets/fonts`). egui's own fonts stay as fallbacks for missing glyphs.
fn fonts(ctx: &egui::Context) {
	let mut fonts = FontDefinitions::default();
	fonts.families.insert(
		FontFamily::Name(CHATBOX_FONT.into()),
		fonts.families[&FontFamily::Proportional].clone(),
	);
	for (name, family, bytes) in [
		(
			"IBM Plex Sans",
			FontFamily::Proportional,
			&include_bytes!("../assets/fonts/IBMPlexSans.ttf")[..],
		),
		(
			"IBM Plex Mono",
			FontFamily::Monospace,
			&include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf")[..],
		),
		(
			CHATBOX_FONT,
			FontFamily::Name(CHATBOX_FONT.into()),
			&include_bytes!("../assets/fonts/NotoSans-Regular.ttf")[..],
		),
	] {
		fonts
			.font_data
			.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
		fonts
			.families
			.entry(family)
			.or_default()
			.insert(0, name.to_owned());
	}
	ctx.set_fonts(fonts);
}
