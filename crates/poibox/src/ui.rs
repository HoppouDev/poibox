//! Application views. Model/audio ownership and live settings stay in `App`.

use eframe::egui::{self, Color32, RichText};
use egui_lucide::Lucide;
use poibox_fancify::Font;
use poibox_setup::{Part, State};
use poibox_stt::Activity;

use super::{App, Page, inference, preview};
use crate::theme::{
	BASE, CRUST, GREEN, MANTLE, MAUVE, OVERLAY0, PEACH, RED, SUBTEXT, SURFACE0, TEXT,
};

/// Logo and name, painted so the logo centres on the lowercase letters rather than
/// on the text box, which also holds room for descenders.
fn brand(ui: &mut egui::Ui, compact: bool) {
	const ICON: f32 = 22.0;
	const SIZE: f32 = 18.0;
	let galley = (!compact).then(|| {
		ui.painter()
			.layout_no_wrap("poibox".to_owned(), egui::FontId::proportional(SIZE), TEXT)
	});
	let width = ICON + galley.as_ref().map_or(0.0, |g| 8.0 + g.size().x);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(width, TAB_HEIGHT), egui::Sense::hover());
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "poibox"));
	let middle = rect.center().y;
	Lucide::AudioLines.size(ICON).color(MAUVE).image().paint_at(
		ui,
		egui::Rect::from_center_size(
			// 1 px lower sits optically level with the name.
			egui::pos2(rect.left() + ICON / 2.0, middle + 1.0),
			egui::vec2(ICON, ICON),
		),
	);
	if let Some(galley) = galley {
		let baseline = galley.rows.first().map_or(galley.size().y * 0.8, |row| {
			row.pos.y + row.glyphs.first().map_or(0.0, |glyph| glyph.pos.y)
		});
		// IBM Plex's lowercase letters are centred about 0.26 em above the baseline;
		// raised a further 1 px to sit optically level with the logo.
		let top = middle + 0.26 * SIZE - baseline - 1.0;
		ui.painter()
			.galley(egui::pos2(rect.left() + ICON + 8.0, top), galley, TEXT);
	}
}

/// Height of the header row: page tabs and the primary action. The header has no
/// vertical margin, so the logo, tab labels and button all centre on one line.
const TAB_HEIGHT: f32 = BUTTON_HEIGHT + 2.0 * BUTTON_GAP;
/// Height of the primary action button.
const BUTTON_HEIGHT: f32 = 32.0;
/// The longest primary action label, which sets the button's width.
const WIDEST_ACTION: &str = "Choose a microphone";
/// Space above, below and right of the primary action button.
const BUTTON_GAP: f32 = 8.0;

impl App {
	pub(super) fn render(&mut self, ui: &mut egui::Ui) {
		egui::Panel::top("navigation")
			// No separator or bottom margin: the selected tab joins the page below.
			.show_separator_line(false)
			.frame(egui::Frame::new().fill(MANTLE).inner_margin(egui::Margin {
				left: 18,
				right: BUTTON_GAP as i8,
				top: 0,
				bottom: 0,
			}))
			.show(ui, |ui| self.navigation(ui));
		egui::Panel::bottom("session footer")
			.frame(egui::Frame::new().fill(MANTLE).inner_margin(egui::Margin {
				left: 12,
				right: BUTTON_GAP as i8,
				top: 5,
				bottom: 5,
			}))
			.show(ui, |ui| self.footer(ui));
		egui::CentralPanel::default()
			.frame(egui::Frame::new().fill(BASE))
			.show(ui, |ui| {
				egui::ScrollArea::vertical()
					.id_salt(self.page as u8)
					.auto_shrink([false, false])
					.show(ui, |ui| {
						// The margin scrolls with the content, so nothing is clipped short of the edges.
						egui::Frame::new().inner_margin(20).show(ui, |ui| {
							if !self.error.is_empty() {
								card(ui, Lucide::CircleAlert, "Unable to continue", |ui| {
									ui.add(
										egui::Label::new(RichText::new(&self.error).color(RED))
											.wrap(),
									);
									if ui.small_button("Dismiss").clicked() {
										self.error.clear();
									}
								});
							}
							match self.page {
								Page::Live => self.live_view(ui),
								Page::Recording => self.recording_view(ui),
								Page::Output => self.output_view(ui),
								Page::Downloads => self.downloads_view(ui),
								Page::Compute => self.compute_view(ui),
								Page::Jarvis => self.jarvis_view(ui),
							}
						});
					});
			});
	}

	/// Status chips that open the page controlling them, and SteamVR panel actions.
	fn footer(&mut self, ui: &mut egui::Ui) {
		ui.horizontal(|ui| {
			ui.spacing_mut().item_spacing.x = 4.0;
			let gpu_missing = self.compute_scan.is_none()
				&& !self
					.compute_devices
					.iter()
					.any(|info| info.device == self.config.compute_device);
			let (icon, color) = if gpu_missing {
				(Lucide::TriangleAlert, PEACH)
			} else {
				(Lucide::Cpu, SUBTEXT)
			};
			let compute = self.compute_label().to_owned();
			if chip(ui, icon, &compute, color)
				.on_hover_text("Compute settings")
				.clicked()
			{
				self.navigate(Page::Compute);
			}
			let activation = if !self.config.hand_to_talk {
				chip(ui, Lucide::Mic, "Continuous recording", SUBTEXT)
			} else if self.hand.connected() {
				chip(ui, Lucide::Headset, "SteamVR connected", GREEN)
			} else {
				chip(ui, Lucide::Headset, "SteamVR offline", OVERLAY0)
			};
			if activation.on_hover_text("Recording activation").clicked() {
				self.navigate(Page::Recording);
			}
			if self.installer.busy()
				&& chip(ui, Lucide::Download, "Installing…", PEACH)
					.on_hover_text("Open Downloads")
					.clicked()
			{
				self.navigate(Page::Downloads);
			}
			ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
				#[cfg(target_os = "linux")]
				if crate::wayvr::inside() {
					if ui
						.small_button("Quit poibox")
						.on_hover_text("The panel's close button only hides poibox")
						.clicked()
					{
						self.quit_requested = true;
					}
					chip(ui, Lucide::Glasses, "WayVR panel", GREEN);
				} else if crate::wayvr::available()
					&& ui
						.small_button("Open in WayVR")
						.on_hover_text("Reopen poibox as a WayVR panel and close this window")
						.clicked()
				{
					// Settings first: the panel is a new process that reads them at startup.
					self.config.save();
					match crate::wayvr::launch() {
						Ok(()) => self.quit_requested = true,
						Err(error) => self.error = format!("{error:#}"),
					}
				}
				let panel = self.hand.panel();
				if panel.ready() {
					if panel.visible() {
						if ui.small_button("Close poibox").clicked() {
							self.quit_requested = true;
						}
						chip(ui, Lucide::Glasses, "Panel open", GREEN);
					} else if ui.small_button("Open in SteamVR").clicked() {
						panel.show();
					}
				} else if self.config.steamvr_panel
					&& self.hand.connected()
					&& ui.small_button("Panel settings").clicked()
				{
					self.navigate(Page::Recording);
				}
			});
		});
	}

	fn navigate(&mut self, page: Page) {
		if page == Page::Downloads && self.page != page && !self.installer.busy() {
			self.installer.refresh(&self.paths);
		}
		if page == Page::Compute
			&& self.page != page
			&& self.compute_scan.is_none()
			&& self.compute_devices.len() == 1
		{
			self.scan_compute_devices();
		}
		self.page = page;
	}

	fn navigation(&mut self, ui: &mut egui::Ui) {
		// Tabs and the primary action share one row; narrow windows get an icon button.
		let compact = ui.available_width() < 620.0;
		// Wide enough that the widest centred label clears the icon on both sides.
		let widest = ui
			.painter()
			.layout_no_wrap(
				WIDEST_ACTION.to_owned(),
				egui::FontId::proportional(14.0),
				TEXT,
			)
			.size()
			.x;
		let button = if compact {
			44.0
		} else {
			// Per side: the icon's inset, the icon and a gap before the text.
			widest + 2.0 * ((BUTTON_HEIGHT - 16.0) / 2.0 + 16.0 + 8.0)
		};
		ui.horizontal(|ui| {
			// The full row height up front, so the brand centres on the tabs added after it.
			ui.set_min_height(TAB_HEIGHT);
			ui.spacing_mut().item_spacing.x = 12.0;
			brand(ui, compact);
			self.tabs(ui, ui.available_width() - button - 12.0);
			let (row, _) =
				ui.allocate_exact_size(egui::vec2(button, TAB_HEIGHT), egui::Sense::hover());
			// Equal gaps above, below and right.
			let rect = row.shrink2(egui::vec2(0.0, BUTTON_GAP));
			self.power_button(ui, rect, compact);
		});
	}

	/// Page tabs; the selected one shares the page's fill and flows into it.
	fn tabs(&mut self, ui: &mut egui::Ui, width: f32) {
		const PAGES: [(Page, Lucide, &str); 6] = [
			(Page::Live, Lucide::Activity, "Live"),
			(Page::Recording, Lucide::Mic, "Recording"),
			(Page::Output, Lucide::MessageSquareText, "Output"),
			(Page::Jarvis, Lucide::Sparkles, "Jarvis"),
			(Page::Compute, Lucide::Cpu, "Compute"),
			(Page::Downloads, Lucide::Download, "Downloads"),
		];
		const HEIGHT: f32 = TAB_HEIGHT;
		const ROUND: f32 = 10.0;
		// Matches the primary button's size. Below ROUND·(1 − 1/√2) ≈ 2.9 the hover
		// fill would reach a neighbour's curve.
		const HOVER_INSET: f32 = BUTTON_GAP;
		let (strip, _) = ui.allocate_exact_size(egui::vec2(width, HEIGHT), egui::Sense::hover());
		// Leave room for the selected tab's outward curves at both ends.
		let width = ((strip.width() - 2.0 * ROUND) / PAGES.len() as f32).min(168.0);
		// Icon and label; then the label alone; icons only once no label fits.
		let widest = PAGES
			.iter()
			.map(|(_, _, label)| {
				ui.painter()
					.layout_no_wrap((*label).to_owned(), egui::FontId::proportional(14.0), TEXT)
					.size()
					.x
			})
			.fold(0.0, f32::max);
		let compact = width < widest + 24.0;
		let show_icons = compact || width >= widest + 16.0 + 8.0 + 24.0;
		let painter = ui.painter_at(strip.expand2(egui::vec2(ROUND, 0.0)));
		let tab_rect = |index: usize| {
			egui::Rect::from_min_size(
				strip.min + egui::vec2(ROUND + index as f32 * width, 0.0),
				egui::vec2(width, HEIGHT),
			)
		};
		// The selected tab first, so hover fills beside it are never painted over.
		if let Some(index) = PAGES.iter().position(|(page, _, _)| *page == self.page) {
			let rect = tab_rect(index);
			let bottom = rect.bottom();
			painter.rect_filled(
				rect,
				egui::CornerRadius {
					nw: ROUND as u8,
					ne: ROUND as u8,
					sw: 0,
					se: 0,
				},
				BASE,
			);
			// Inverted corners: fill a square beside the tab, then carve it with the strip colour.
			for (corner, centre) in [
				(rect.left() - ROUND, rect.left() - ROUND),
				(rect.right(), rect.right() + ROUND),
			] {
				let square = egui::Rect::from_min_size(
					egui::pos2(corner, bottom - ROUND),
					egui::vec2(ROUND, ROUND),
				);
				painter.rect_filled(square, 0.0, BASE);
				// Clipped to the square: the full circle would reach into the neighbour.
				painter.with_clip_rect(square).circle_filled(
					egui::pos2(centre, bottom - ROUND),
					ROUND,
					MANTLE,
				);
			}
		}
		let mut hovered = None;
		for (index, (page, icon, label)) in PAGES.into_iter().enumerate() {
			let rect = tab_rect(index);
			let selected = self.page == page;
			let mut response = ui
				.interact(
					rect,
					ui.scope_id().with(("tab", index)),
					egui::Sense::click(),
				)
				.on_hover_cursor(egui::CursorIcon::PointingHand);
			response
				.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
			if compact {
				response = response.on_hover_text(label);
			}
			if response.hovered() && !selected {
				hovered = Some(index);
				// An even inset stays inside a selected neighbour's carved-out curve.
				painter.rect_filled(rect.shrink(HOVER_INSET), 7.0, SURFACE0);
			}
			let color = if selected { TEXT } else { SUBTEXT };
			let icon_size = 16.0;
			let galley = (!compact).then(|| {
				ui.painter().layout_no_wrap(
					label.to_owned(),
					egui::FontId::proportional(14.0),
					color,
				)
			});
			let icon_width = if show_icons { icon_size } else { 0.0 };
			let gap = if show_icons && galley.is_some() {
				8.0
			} else {
				0.0
			};
			let content = icon_width + gap + galley.as_ref().map_or(0.0, |g| g.size().x);
			let mut x = rect.center().x - content / 2.0;
			if show_icons {
				icon.size(icon_size)
					.color(if selected { MAUVE } else { color })
					.image()
					.paint_at(
						ui,
						egui::Rect::from_center_size(
							egui::pos2(x + icon_size / 2.0, rect.center().y),
							egui::vec2(icon_size, icon_size),
						),
					);
			}
			x += icon_width + gap;
			if let Some(galley) = galley {
				let y = rect.center().y - galley.size().y / 2.0;
				painter.galley(egui::pos2(x, y), galley, color);
			}
			if response.clicked() {
				self.navigate(page);
			}
		}
		// Dividers only between two plain tabs.
		let plain = |index: usize| PAGES[index].0 != self.page && hovered != Some(index);
		for index in 1..PAGES.len() {
			if plain(index - 1) && plain(index) {
				let x = tab_rect(index).left();
				painter.vline(
					x,
					strip.center().y - 9.0..=strip.center().y + 9.0,
					egui::Stroke::new(1.0, SURFACE0),
				);
			}
		}
	}

	/// The primary action: start, a setup step, cancel startup, or stop listening.
	fn power_button(&mut self, ui: &mut egui::Ui, rect: egui::Rect, compact: bool) {
		enum State {
			Start,
			Setup(Lucide, &'static str, Page),
			Starting,
			Listening,
		}
		let state = if self.starting.is_some() {
			State::Starting
		} else if self.listener.is_some() {
			State::Listening
		} else if !self.ready() {
			State::Setup(Lucide::Download, "Set up components", Page::Downloads)
		} else if !self.config.chatbox && !self.config.speak {
			State::Setup(Lucide::MessageSquareText, "Choose an output", Page::Output)
		} else if self.device().is_empty() {
			State::Setup(Lucide::Mic, WIDEST_ACTION, Page::Recording)
		} else {
			State::Start
		};
		let response = ui
			.interact(
				rect,
				ui.scope_id().with("primary action"),
				egui::Sense::click(),
			)
			.on_hover_cursor(egui::CursorIcon::PointingHand);
		let hovered = response.hovered();
		// Icon, label, text/icon colour, fill and outline for the current state.
		let (icon, label, ink, fill, stroke) = match state {
			State::Start => (
				Lucide::Mic,
				"Start listening",
				CRUST,
				if hovered {
					MAUVE.gamma_multiply(0.85)
				} else {
					MAUVE
				},
				None,
			),
			State::Setup(icon, label, _) => (
				icon,
				label,
				MAUVE,
				if hovered {
					SURFACE0
				} else {
					Color32::TRANSPARENT
				},
				Some(MAUVE),
			),
			State::Starting if hovered => (Lucide::X, "Cancel", PEACH, SURFACE0, Some(PEACH)),
			State::Starting => (Lucide::LoaderCircle, "Starting…", TEXT, SURFACE0, None),
			State::Listening if hovered => (Lucide::Square, "Stop listening", CRUST, RED, None),
			State::Listening => (
				Lucide::Mic,
				"Listening",
				TEXT,
				RED.gamma_multiply(0.18),
				Some(RED.gamma_multiply(0.6)),
			),
		};
		response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
		let response = if compact {
			response.on_hover_text(label)
		} else {
			response
		};
		let painter = ui.painter();
		let round = 8.0;
		painter.rect_filled(rect, round, fill);
		if let Some(stroke) = stroke {
			painter.rect_stroke(
				rect.shrink(0.5),
				round,
				egui::Stroke::new(1.0, stroke),
				egui::StrokeKind::Inside,
			);
		}
		let galley = (!compact).then(|| {
			painter.layout_no_wrap(label.to_owned(), egui::FontId::proportional(14.0), ink)
		});
		let chevron = matches!(state, State::Setup(..)) && !compact;
		// The icon keeps the button's vertical inset from the left edge; the label centres
		// on the whole button; icon-only buttons centre the icon.
		let inset = (BUTTON_HEIGHT - 16.0) / 2.0;
		let icon_x = if compact {
			rect.center().x
		} else {
			rect.left() + inset + 8.0
		};
		let icon_rect = egui::Rect::from_center_size(
			egui::pos2(icon_x, rect.center().y),
			egui::vec2(16.0, 16.0),
		);
		match state {
			State::Starting if !hovered => {
				egui::Spinner::new()
					.size(16.0)
					.color(PEACH)
					.paint_at(ui, icon_rect);
			}
			State::Listening if !hovered => {
				// A live dot: its halo follows the input level and it brightens while speech is heard.
				let level = ((self.input_level_db + 60.0) / 60.0).clamp(0.0, 1.0);
				let speech = self.activity.lock().unwrap().is_speech();
				let centre = icon_rect.center();
				painter.circle_filled(
					centre,
					4.0 + 4.0 * level,
					RED.gamma_multiply(0.25 + 0.35 * level),
				);
				painter.circle_filled(
					centre,
					4.0,
					if speech { RED } else { RED.gamma_multiply(0.7) },
				);
			}
			_ => {
				icon.size(16.0).color(ink).image().paint_at(ui, icon_rect);
			}
		}
		if let Some(galley) = galley {
			let size = galley.size();
			painter.galley(rect.center() - size / 2.0, galley, ink);
		}
		if chevron {
			Lucide::ChevronRight.size(14.0).color(ink).image().paint_at(
				ui,
				egui::Rect::from_center_size(
					egui::pos2(rect.right() - inset - 7.0, rect.center().y),
					egui::vec2(14.0, 14.0),
				),
			);
		}
		if response.clicked() {
			match state {
				State::Starting | State::Listening => (self.listener, self.starting) = (None, None),
				State::Setup(_, _, page) => self.navigate(page),
				State::Start => {
					self.installer.refresh(&self.paths);
					if self.ready() {
						self.start(ui.ctx());
					} else {
						self.navigate(Page::Downloads);
					}
				}
			}
		}
	}

	fn live_view(&mut self, ui: &mut egui::Ui) {
		heading(
			ui,
			"Your conversation",
			"Speak naturally. Follow your transcription and recording level here.",
		);
		let (icon, color, text) = self.activity_state();
		status(ui, icon, color, &text);
		if !self.ready() {
			ui.add_space(8.0);
			ui.label("Install the required components before starting your first session.");
			if ui.button("Open setup →").clicked() {
				self.navigate(Page::Downloads);
			}
		} else if self.running() && self.config.hand_to_talk && !self.hand.connected() {
			ui.label(RichText::new("Controller activation is waiting for SteamVR.").color(PEACH));
			if ui.button("Change recording activation →").clicked() {
				self.navigate(Page::Recording);
			}
		}
		ui.add_space(18.0);
		if ui.available_width() >= 740.0 {
			ui.columns(2, |columns| {
				self.transcript(&mut columns[0]);
				self.session_card(&mut columns[1]);
			});
		} else {
			self.transcript(ui);
			self.session_card(ui);
		}
		ui.add_space(18.0);
		self.read_aloud_card(ui);
	}

	fn read_aloud_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::Volume2, "Read aloud", |ui| {
			ui.add(
				egui::TextEdit::multiline(&mut self.read_aloud)
					.hint_text("Paste text to speak with your voice…")
					.desired_rows(4)
					.desired_width(f32::INFINITY),
			);
			let speaker = self
				.speaker
				.lock()
				.unwrap()
				.clone()
				.filter(|_| self.listener.is_some());
			ui.horizontal(|ui| {
				if ui
					.add_enabled(
						speaker.is_some() && !self.read_aloud.trim().is_empty(),
						egui::Button::new("Read aloud"),
					)
					.clicked() && let Some(speaker) = &speaker
				{
					speaker.say(&self.read_aloud);
				}
				if ui.button("Paste").clicked() {
					#[cfg(target_os = "linux")]
					let own = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text());
					// Inside WayVR this is WayVR's own clipboard (text copied in VR); when it
					// holds nothing, use the desktop's.
					let pasted = match own {
						Ok(text) if !text.is_empty() || !crate::wayvr::inside() => Ok(text),
						_ if crate::wayvr::inside() => crate::wayvr::desktop_clipboard(),
						own => own.map_err(Into::into),
					};
					#[cfg(not(target_os = "linux"))]
					let pasted = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text());
					match pasted {
						Ok(text) => {
							// Continues on a new line after existing text.
							if !self.read_aloud.is_empty() && !self.read_aloud.ends_with('\n') {
								self.read_aloud.push('\n');
							}
							self.read_aloud.push_str(&text);
						}
						Err(error) => self.error = format!("Could not paste: {error:#}"),
					}
				}
				if ui
					.add_enabled(!self.read_aloud.is_empty(), egui::Button::new("Clear"))
					.clicked()
				{
					self.read_aloud.clear();
				}
			});
			if speaker.is_none() {
				ui.label(
					RichText::new(
						"Enable speech synthesis and start listening to read text aloud.",
					)
					.small()
					.weak(),
				);
			}
		});
	}

	fn transcript(&self, ui: &mut egui::Ui) {
		ui.label(RichText::new("CHATBOX PREVIEW").small().color(OVERLAY0));
		ui.add_space(16.0);
		let heard = self.heard.lock().unwrap().clone();
		let text = if heard.is_empty() {
			if self.starting.is_some() {
				"Initializing audio processing…"
			} else if self.listener.is_some() {
				"Ready for speech input."
			} else {
				"Select Start listening to begin."
			}
		} else {
			&heard
		};
		preview::show(ui, &self.config.font.apply(text));
		ui.horizontal(|ui| {
			if ui
				.add_enabled(!heard.is_empty(), egui::Button::new("Copy text"))
				.clicked()
			{
				ui.ctx().copy_text(heard);
			}
			if ui
				.add_enabled(
					!self.heard.lock().unwrap().is_empty(),
					egui::Button::new("Clear preview"),
				)
				.clicked()
			{
				self.heard.lock().unwrap().clear();
			}
		});
		ui.add_space(18.0);
	}

	fn session_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::Activity, "Session", |ui| {
			ui.label(RichText::new("Recording device").small().weak());
			ui.add(
				egui::Label::new(if self.device().is_empty() {
					"No recording device available"
				} else {
					self.device()
				})
				.truncate(),
			);
			self.input_meter(ui);
			ui.separator();
			ui.label(RichText::new("Output").small().weak());
			let text = match (self.config.chatbox, self.config.speak) {
				(true, true) => "VRChat chatbox + synthesized speech",
				(true, false) => "VRChat chatbox",
				(false, true) => "Synthesized speech",
				(false, false) => "No output selected",
			};
			ui.label(text);
			let (_, color, activation) = self.recording_state();
			ui.add(egui::Label::new(RichText::new(activation).small().color(color)).wrap());
			ui.horizontal_wrapped(|ui| {
				if ui.button("Recording settings").clicked() {
					self.navigate(Page::Recording);
				}
				if ui.button("Output settings").clicked() {
					self.navigate(Page::Output);
				}
			});
		});
	}

	fn input_meter(&self, ui: &mut egui::Ui) {
		let db = if self.listener.is_some() {
			self.input_level_db
		} else {
			f32::NEG_INFINITY
		};
		let label = if self.listener.is_none() {
			"Inactive".into()
		} else if db.is_finite() {
			format!("{db:.0} dBFS")
		} else {
			"Silence".into()
		};
		ui.horizontal(|ui| {
			ui.label(RichText::new("Input level").small());
			ui.weak(label);
		});
		let color = if db >= -1.0 {
			RED
		} else if db >= -6.0 {
			PEACH
		} else {
			GREEN
		};
		level_bar(
			ui,
			((db + 60.0) / 60.0).clamp(0.0, 1.0),
			color,
			"Input level",
		)
		.on_hover_text(
			"Input level after manual gain and before recording activation. 0 dBFS is the clipping limit.",
		);
	}

	fn recording_view(&mut self, ui: &mut egui::Ui) {
		heading(
			ui,
			"Recording",
			"Choose your input, balance its level, and decide when to listen.",
		);
		if self.running() {
			ui.label(
				RichText::new(
					"Stop listening to change devices. Input gain and recording activation can be adjusted while listening.",
				)
				.small()
				.color(PEACH),
			);
			ui.add_space(8.0);
		}
		if ui.available_width() >= 740.0 {
			ui.columns(2, |columns| {
				self.recording_card(&mut columns[0]);
				self.activation_card(&mut columns[1]);
			});
		} else {
			self.recording_card(ui);
			self.activation_card(ui);
		}
		self.panel_card(ui);
	}

	fn panel_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::RectangleGoggles, "SteamVR dashboard", |ui| {
			let mut enabled = self.panel_only || self.config.steamvr_panel;
			if ui
				.add_enabled(
					!self.panel_only,
					egui::Checkbox::new(&mut enabled, "Enable dashboard panel"),
				)
				.changed()
			{
				self.config.steamvr_panel = enabled;
			}
			ui.label(
				RichText::new(if self.panel_only {
					"Running in SteamVR without a desktop window."
				} else {
					"Use the same controls from the poibox tab in SteamVR. The desktop window can be minimized."
				})
				.small()
				.weak(),
			);
			if enabled {
				if let Some(error) = self.hand.panel().error() {
					ui.add(egui::Label::new(RichText::new(error).small().color(PEACH)).wrap());
				} else if self.hand.panel().ready() {
					if ui.button("Open in SteamVR").clicked() {
						self.hand.panel().show();
					}
				} else {
					ui.label(
						RichText::new(
							"Waiting for SteamVR. poibox does not start it automatically.",
						)
						.small()
						.weak(),
					);
				}
			}
			ui.separator();
			let startup = self.hand.startup().status();
			ui.label(if startup.enabled {
				"SteamVR startup is enabled."
			} else if startup.registered {
				"Registered; startup is disabled in SteamVR."
			} else {
				"Launch poibox automatically with SteamVR, without a desktop window."
			});
			ui.add_enabled_ui(startup.available && !startup.busy, |ui| {
				ui.horizontal_wrapped(|ui| {
					if ui
						.add_enabled(
							!startup.enabled,
							egui::Button::new("Register for SteamVR startup"),
						)
						.clicked()
					{
						self.set_startup(true);
					}
					if ui
						.add_enabled(
							startup.registered,
							egui::Button::new("Unregister startup app"),
						)
						.clicked()
					{
						self.set_startup(false);
					}
				});
			});
			if startup.busy {
				ui.small("Updating SteamVR startup registration…");
			} else if !startup.available {
				ui.small("Start SteamVR to manage startup registration.");
			}
			if let Some(error) = startup.error {
				ui.add(egui::Label::new(RichText::new(error).small().color(PEACH)).wrap());
			}

			if ui
				.small_button("Close poibox")
				.on_hover_text("Stop listening and close poibox, including its SteamVR panel.")
				.clicked()
			{
				self.quit_requested = true;
			}
		});
	}

	fn refresh_devices(&mut self) {
		self.devices = poibox_stt::input_devices();
		self.outputs = poibox_tts::output_devices();
	}

	fn recording_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::Mic, "Recording device", |ui| {
			let shown = self.device().to_owned();
			ui.add_enabled_ui(!self.running(), |ui| {
				device_picker(
					ui,
					"recording device",
					&self.devices,
					&mut self.config.device,
					&shown,
				);
				if ui.small_button("Refresh devices").clicked() {
					self.refresh_devices();
				}
			});
			if !self.config.device.is_empty() && !self.devices.contains(&self.config.device) {
				ui.add(
					egui::Label::new(
						RichText::new(
							"The saved recording device is unavailable. The available device shown above will be used.",
						)
						.small()
						.color(PEACH),
					)
					.wrap(),
				);
			}
			ui.add_space(8.0);
			self.input_meter(ui);
			ui.add_space(8.0);
			ui.label("Input gain");
			ui.allocate_ui_with_layout(
				egui::vec2(ui.available_width(), 28.0),
				egui::Layout::right_to_left(egui::Align::Center),
				|ui| {
					let range = poibox_stt::MIN_INPUT_GAIN_DB..=poibox_stt::MAX_INPUT_GAIN_DB;
					ui.add(
						egui::DragValue::new(&mut self.config.input_gain_db)
							.range(range.clone())
							.suffix(" dB")
							.speed(0.2),
					);
					ui.spacing_mut().slider_width = ui.available_width();
					ui.add(
						egui::Slider::new(&mut self.config.input_gain_db, range).show_value(false),
					);
				},
			);
			ui.label(RichText::new("Adjust the recording level while listening. The meter shows the adjusted signal; reduce gain if it turns red.").small().weak());
		});
	}

	fn activation_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::Hand, "Recording activation", |ui| {
			ui.radio_value(&mut self.config.hand_to_talk, false, "Continuous recording");
			ui.radio_value(
				&mut self.config.hand_to_talk,
				true,
				"Controller near headset",
			);
			if self.config.hand_to_talk {
				ui.add_space(6.0);
				ui.horizontal(|ui| {
					ui.label("Controller");
					ui.selectable_value(&mut self.config.left_hand, true, "Left");
					ui.selectable_value(&mut self.config.left_hand, false, "Right");
				});
				ui.label("Activation distance");
				ui.allocate_ui_with_layout(
					egui::vec2(ui.available_width(), 28.0),
					egui::Layout::right_to_left(egui::Align::Center),
					|ui| {
						ui.add(
							egui::DragValue::new(&mut self.config.hand_distance_cm)
								.range(5.0..=50.0)
								.suffix(" cm"),
						);
						ui.spacing_mut().slider_width = ui.available_width();
						ui.add(
							egui::Slider::new(&mut self.config.hand_distance_cm, 5.0..=50.0)
								.show_value(false),
						);
					},
				);
				ui.label(
					RichText::new(
						"Requires SteamVR. Move the selected controller near your headset to speak.",
					)
					.small()
					.weak(),
				);
			}
			let (icon, color, text) = self.recording_state();
			status(ui, icon, color, text);
		});
	}

	fn output_view(&mut self, ui: &mut egui::Ui) {
		heading(
			ui,
			"Output",
			"Send text, synthesize speech, or use both together.",
		);
		if self.running() {
			ui.label(
				RichText::new(
					"Text settings update live. Stop listening to change speech synthesis or routing.",
				)
				.small()
				.color(PEACH),
			);
			ui.add_space(8.0);
		}
		if ui.available_width() >= 740.0 {
			ui.columns(2, |columns| {
				self.chatbox_card(&mut columns[0]);
				self.voice_card(&mut columns[1]);
			});
		} else {
			self.chatbox_card(ui);
			self.voice_card(ui);
		}
		if !self.config.chatbox && !self.config.speak {
			status(
				ui,
				Lucide::TriangleAlert,
				PEACH,
				"Select at least one output to start listening.",
			);
		}
		ui.add_space(12.0);
		ui.label(RichText::new("FONT PREVIEW").small().color(OVERLAY0));
		let heard = self.heard.lock().unwrap().clone();
		preview::show(
			ui,
			&self.config.font.apply(if heard.is_empty() {
				"Hello, VRChat!"
			} else {
				&heard
			}),
		);
	}

	fn chatbox_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::MessageSquareText, "VRChat chatbox", |ui| {
			ui.checkbox(&mut self.config.chatbox, "Send text to the VRChat chatbox");
			ui.checkbox(
				&mut self.config.wait_for_sentence,
				"Wait for sentence completion",
			)
			.on_hover_text(
				"Update after a pause ends the utterance. Interim text can change as speech continues.",
			);
			ui.label(
				RichText::new("Sentence completion also applies to the live preview.")
					.small()
					.weak(),
			);
			ui.checkbox(
				&mut self.config.chatbox_per_sentence,
				"Show each sentence as it is spoken",
			)
			.on_hover_text(
				"With speech synthesis on, each sentence is added to the chatbox when its synthesized voice starts, and interim text is not sent. Long text keeps its newest part.",
			);
			if self.config.chatbox_per_sentence {
				ui.add(
					egui::Slider::new(&mut self.config.chatbox_join_seconds, 0.0..=10.0)
						.suffix(" s")
						.text("Join pause"),
				)
				.on_hover_text(
					"A new utterance is added to the shown text while the previous one is still playing, or starts within this long after it ends. Otherwise the chatbox starts over.",
				);
			}
			ui.add_space(6.0);
			ui.label("Chatbox font");
			egui::ComboBox::from_id_salt("chatbox font")
				.selected_text(self.config.font.name())
				.width(ui.available_width())
				.show_ui(ui, |ui| {
					for font in Font::ALL {
						ui.selectable_value(&mut self.config.font, font, font.name());
					}
				});
			ui.label(
				RichText::new(
					"Formatting changes the text only. Synthesized speech uses the original words.",
				)
				.small()
				.weak(),
			);
		});
	}

	/// Fetches the model list from the configured base URL in the background.
	fn scan_jarvis_models(&mut self, ctx: &egui::Context) {
		if self.jarvis_scan.is_some() {
			return;
		}
		let (tx, rx) = std::sync::mpsc::channel();
		self.jarvis_scan = Some(rx);
		let settings = poibox_jarvis::Settings {
			base_url: self.config.jarvis_base_url.clone(),
			key: self.jarvis_key.clone(),
			..Default::default()
		};
		let ctx = ctx.clone();
		std::thread::spawn(move || {
			let _ = tx.send(poibox_jarvis::models(&settings).map_err(|e| format!("{e:#}")));
			ctx.request_repaint();
		});
	}

	fn jarvis_view(&mut self, ui: &mut egui::Ui) {
		heading(
			ui,
			"Jarvis",
			"Ask a voice assistant by starting a sentence with \"Jarvis\".",
		);
		self.jarvis_card(ui);
	}

	fn jarvis_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::Sparkles, "Jarvis assistant", |ui| {
			ui.checkbox(
				&mut self.config.jarvis,
				"Answer sentences that start with \"Jarvis\"",
			);
			ui.label(
				RichText::new(
					"Say \"Jarvis, …\". The answer is spoken with your voice output and sent to the chatbox. Works with any OpenAI-compatible API.",
				)
				.small()
				.weak(),
			);
			if !self.config.jarvis {
				return;
			}
			ui.add_space(6.0);
			ui.label("Voice");
			egui::ComboBox::from_id_salt("jarvis voice")
				.selected_text(if self.config.jarvis_voice.is_empty() {
					"Same as speech voice"
				} else {
					poibox_tts::voice_preset(&self.config.jarvis_voice)
						.map_or("Unavailable voice — select another", |voice| voice.name)
				})
				.width(ui.available_width())
				.show_ui(ui, |ui| {
					ui.selectable_value(
						&mut self.config.jarvis_voice,
						String::new(),
						"Same as speech voice",
					);
					for voice in poibox_tts::VOICES {
						ui.selectable_value(
							&mut self.config.jarvis_voice,
							voice.code.to_owned(),
							voice.name,
						);
					}
				});
			ui.add_space(6.0);
			ui.label("API base URL");
			let url = ui.add(
				egui::TextEdit::singleline(&mut self.config.jarvis_base_url)
					.hint_text(poibox_jarvis::DEFAULT_BASE_URL)
					.desired_width(f32::INFINITY),
			);
			if url.lost_focus() && url.changed() {
				self.jarvis_models.clear();
			}
			ui.label("API key");
			let key = ui.add(
				egui::TextEdit::singleline(&mut self.jarvis_key)
					.password(true)
					.hint_text("Stored only on this computer")
					.desired_width(f32::INFINITY),
			);
			if key.lost_focus() {
				self.jarvis_key = self.jarvis_key.trim().to_owned();
				if let Err(error) = poibox_jarvis::save_key(&self.jarvis_key) {
					*self.jarvis_status.lock().unwrap() =
						format!("Could not save the key: {error:#}");
				}
			}
			ui.label("Model");
			if self.jarvis_models.is_empty() && self.jarvis_scan.is_none() {
				self.scan_jarvis_models(ui.ctx());
			}
			ui.horizontal(|ui| {
				let width = ui.available_width() - 90.0;
				egui::ComboBox::from_id_salt("jarvis model")
					.selected_text(&self.config.jarvis_model)
					.width(width)
					.truncate()
					.show_ui(ui, |ui| {
						ui.add(
							egui::TextEdit::singleline(&mut self.jarvis_search)
								.hint_text("Search models…")
								.desired_width(f32::INFINITY),
						)
						.request_focus();
						let search = self.jarvis_search.to_lowercase();
						egui::ScrollArea::vertical()
							.max_height(320.0)
							.show(ui, |ui| {
								for model in self
									.jarvis_models
									.iter()
									.filter(|model| model.id.to_lowercase().contains(&search))
								{
									ui.selectable_value(
										&mut self.config.jarvis_model,
										model.id.clone(),
										&model.id,
									);
								}
							});
						if self.jarvis_scan.is_some() {
							ui.label("Loading models…");
						}
					});
				if ui
					.add_enabled(self.jarvis_scan.is_none(), egui::Button::new("Refresh"))
					.clicked()
				{
					self.scan_jarvis_models(ui.ctx());
				}
			});
			if let Some(model) = self
				.jarvis_models
				.iter()
				.find(|model| model.id == self.config.jarvis_model)
			{
				let limit = |tokens: Option<u32>| {
					tokens.map_or("unknown".to_owned(), |t| format!("{t} tokens"))
				};
				ui.label(
					RichText::new(format!(
						"Context {} · output up to {}",
						limit(model.context),
						limit(model.max_output)
					))
					.small()
					.weak(),
				);
			}
			ui.checkbox(
				&mut self.config.jarvis_nitro,
				"Nitro routing (OpenRouter: fastest provider)",
			);
			let openrouter = poibox_jarvis::is_openrouter(&self.config.jarvis_base_url);
			ui.add_enabled(
				openrouter,
				egui::Checkbox::new(&mut self.config.jarvis_web_search, "Web search"),
			);
			ui.label(
				RichText::new(if openrouter {
					"Lets Jarvis look up current information. OpenRouter charges a small fee per search."
				} else {
					"Web search is available when the base URL is OpenRouter."
				})
				.small()
				.weak(),
			);
			ui.checkbox(&mut self.config.jarvis_fetch_pages, "Read web pages");
			ui.label(
				RichText::new(
					"Lets Jarvis open a public page when it needs the full text. Needs a model with tool calls; local and private network addresses are never read.",
				)
				.small()
				.weak(),
			);
			ui.checkbox(&mut self.config.jarvis_osc_tools, "Avatar and OSC control");
			ui.label(
				RichText::new(
					"Lets Jarvis read your avatar parameters over OSCQuery and change them or send other VRChat OSC messages when you ask, such as \"Jarvis, turn on my hat\".",
				)
				.small()
				.weak(),
			);
			#[cfg(target_os = "linux")]
			{
				if ui
					.checkbox(&mut self.config.jarvis_vr_view, "VR view")
					.changed()
				{
					*self.jarvis_status.lock().unwrap() =
						match crate::vr_view::apply(self.config.jarvis_vr_view) {
							Ok(()) if self.config.jarvis_vr_view => {
								"Restart VRChat so Jarvis can see.".to_owned()
							}
							Ok(()) => String::new(),
							Err(why) => why,
						};
				}
				ui.label(
					RichText::new(
						"Lets Jarvis look through your left eye when you ask, such as \"Jarvis, what am I looking at?\". Installs a small OpenXR layer; restart VRChat after turning it on. Each look sends an image to the API.",
					)
					.small()
					.weak(),
				);
			}
			ui.horizontal(|ui| {
				ui.checkbox(&mut self.config.jarvis_memory, "Remember conversations");
				if ui.button("Forget").clicked() {
					self.jarvis.forget();
				}
			});
			ui.label(
				RichText::new(
					"Keeps what you've told Jarvis between runs, saved on this computer. Older exchanges are summarized as it grows. Forget clears it.",
				)
				.small()
				.weak(),
			);
			let status = self.jarvis_status.lock().unwrap().clone();
			if !status.is_empty() {
				ui.label(RichText::new(status).small().color(PEACH));
			}
		});
	}

	fn voice_card(&mut self, ui: &mut egui::Ui) {
		card(ui, Lucide::Volume2, "Speech synthesis", |ui| {
			ui.scope(|ui| {
				// Voice and poi sounds change live; the rest reopens audio or reloads models.
				let running = self.running();
				ui.add_enabled(
					!running,
					egui::Checkbox::new(&mut self.config.speak, "Enable speech synthesis"),
				);
				if !self.config.speak {
					ui.label(
						RichText::new(
							"Speak completed sentences through a playback device or directly into VRChat.",
						)
						.small()
						.weak(),
					);
					return;
				}
				ui.label("Voice");
				egui::ComboBox::from_id_salt("speech voice")
					.selected_text(
						poibox_tts::voice_preset(&self.config.tts_voice)
							.map_or("Unavailable voice — select another", |voice| voice.name),
					)
					.width(ui.available_width())
					.show_ui(ui, |ui| {
						for voice in poibox_tts::VOICES {
							ui.selectable_value(
								&mut self.config.tts_voice,
								voice.code.to_owned(),
								voice.name,
							);
						}
					});
				ui.add_space(6.0);
				ui.label("Poi sounds");
				ui.horizontal(|ui| {
					if ui
						.add_enabled(self.poi_picker.is_none(), egui::Button::new("Choose folder…"))
						.clicked()
					{
						let (tx, rx) = std::sync::mpsc::channel();
						self.poi_picker = Some(rx);
						let ctx = ui.ctx().clone();
						std::thread::spawn(move || {
							let _ = tx.send(rfd::FileDialog::new().set_title("Poi sound folder").pick_folder());
							ctx.request_repaint();
						});
					}
					if !self.config.poi_sound_folder.is_empty() && ui.small_button("Clear").clicked() {
						self.config.poi_sound_folder.clear();
					}
				});
				ui.label(
					RichText::new(if self.config.poi_sound_folder.is_empty() {
						"Choose a folder of WAV, MP3, Ogg or FLAC files. Saying only \"poi\" then plays a random one instead of speaking it.".to_owned()
					} else {
						format!("Saying only \"poi\" plays a random sound from {}", self.config.poi_sound_folder)
					})
					.small()
					.weak(),
				);
				ui.add_space(6.0);
				ui.add_enabled_ui(!running, |ui| {
				ui.label("Destination");
				if ui
					.radio_value(&mut self.config.voice_to_vrchat, false, "Playback device")
					.changed()
				{
					self.vrchat_output.lock().unwrap().take();
					if let Err(e) = poibox_tts::VrchatOutput::remove() {
						self.error = format!("Could not remove the poibox recording device: {e:#}");
					}
				}
				ui.radio_value(
					&mut self.config.voice_to_vrchat,
					true,
					"VRChat recording device",
				);
				if self.config.voice_to_vrchat {
					ui.label(
						RichText::new(if cfg!(target_os = "linux") {
							"Start listening once, then select poibox Recording Device as the VRChat audio input. It stays available after poibox closes and after you log in again."
						} else {
							"Requires VB-CABLE. Select CABLE Output as the VRChat recording device."
						})
						.small()
						.weak(),
					);
					ui.checkbox(
						&mut self.config.monitor_voice,
						"Enable local audio monitoring",
					);
				}
				if !self.config.voice_to_vrchat || self.config.monitor_voice {
					ui.label("Playback device");
					let shown = self.output().to_owned();
					device_picker(
						ui,
						"playback device",
						&self.outputs,
						&mut self.config.output_device,
						&shown,
					);
					if ui.small_button("Refresh devices").clicked() {
						self.refresh_devices();
					}
					if !self.config.output_device.is_empty()
						&& !self.outputs.contains(&self.config.output_device)
					{
						ui.label(
							RichText::new(
								"The saved playback device is unavailable. The available device shown above will be used.",
							)
							.small()
							.color(PEACH),
						);
					}
				}
				});
				if running {
					ui.label(
						RichText::new("Stop listening to change the destination or playback device.")
							.small()
							.color(PEACH),
					);
				}
			});
			if self.config.speak && !self.ready() {
				ui.label(
					RichText::new("Speech synthesis needs additional components.").color(PEACH),
				);
				if ui.button("Open downloads →").clicked() {
					self.navigate(Page::Downloads);
				}
			}
		});
	}

	fn compute_view(&mut self, ui: &mut egui::Ui) {
		heading(
			ui,
			"Compute",
			"Choose where speech is processed and how much priority poibox receives.",
		);
		card(ui, Lucide::Cpu, "Compute device", |ui| {
			let previous = self.config.compute_device;
			ui.add_enabled_ui(!self.running() && !self.installer.busy(), |ui| {
				egui::ComboBox::from_id_salt("compute device")
					.selected_text(self.compute_label())
					.width(ui.available_width())
					.truncate()
					.show_ui(ui, |ui| {
						for device in &self.compute_devices {
							ui.selectable_value(
								&mut self.config.compute_device,
								device.device,
								&device.name,
							);
						}
					});
				if ui
					.add_enabled(
						self.compute_scan.is_none(),
						egui::Button::new("Refresh devices"),
					)
					.clicked()
				{
					self.scan_compute_devices();
				}
			});
			if self.compute_scan.is_some() {
				ui.label("Discovering compute adapters…");
			}
			if !self.compute_error.is_empty() {
				ui.colored_label(PEACH, &self.compute_error);
			}
			if !inference::GPU_SUPPORTED {
				ui.label(
					"This build supports CPU processing. Install a GPU-capable build to use graphics adapters.",
				);
			}
			if self.running() || self.installer.busy() {
				ui.colored_label(
					PEACH,
					"Stop listening and finish installation before changing devices.",
				);
			}
			ui.label("The selected device processes recognition, voice detection and speech synthesis. Device-specific models are managed in Downloads.");
			if previous != self.config.compute_device {
				self.sync();
			}
			if self.gpu_restart_needed() {
				ui.colored_label(
					PEACH,
					"Restart poibox to apply this GPU adapter or batch size.",
				);
			}
		});
		card(ui, Lucide::SlidersHorizontal, "Scheduling", |ui| {
			ui.label("CPU niceness");
			ui.add(egui::Slider::new(&mut self.config.cpu_niceness, 0..=19).text("niceness"));
			ui.label(RichText::new("19 gives other applications the most CPU priority; 0 uses normal priority. Changes apply after restarting poibox.").small().weak());
			#[cfg(windows)]
			ui.label(
				RichText::new(
					"Windows uses Normal for 0, Below normal for 1–14, and Idle for 15–19.",
				)
				.small()
				.weak(),
			);
			#[cfg(windows)]
			ui.label("GPU priority");
			#[cfg(not(windows))]
			ui.label("GPU submission batches");
			ui.add_enabled_ui(!self.running(), |ui| {
				egui::ComboBox::from_id_salt("gpu scheduling")
					.selected_text(gpu_scheduling_label(self.config.gpu_priority))
					.width(ui.available_width())
					.show_ui(ui, |ui| {
						for priority in crate::scheduling::GpuPriority::ALL {
							ui.selectable_value(
								&mut self.config.gpu_priority,
								priority,
								gpu_scheduling_label(priority),
							);
						}
					});
			});
			ui.label(RichText::new("Smaller batches leave more opportunities for VRChat to submit work. Driver scheduling still determines GPU contention; this cannot guarantee frame timing.").small().weak());
			#[cfg(not(windows))]
			ui.label(RichText::new("Linux WebGPU does not expose GPU queue priority. This setting controls batch size, not GPU niceness, and requires a restart after the GPU has been used.").small().weak());
			if self.applied_priority != (self.config.cpu_niceness, self.config.gpu_priority) {
				#[cfg(windows)]
				ui.colored_label(
					PEACH,
					"Restart poibox to apply process CPU/GPU priority changes.",
				);
				#[cfg(not(windows))]
				if self.applied_priority.0 != self.config.cpu_niceness {
					ui.colored_label(PEACH, "Restart poibox to apply CPU niceness.");
				}
			}
			if !self.priority_error.is_empty() {
				ui.colored_label(
					PEACH,
					format!(
						"Process priority could not be applied: {}",
						self.priority_error
					),
				);
			}
			if self.gpu_restart_needed() {
				ui.colored_label(PEACH, "Restart poibox before using this GPU configuration.");
			}
		});
	}

	fn downloads_view(&mut self, ui: &mut egui::Ui) {
		heading(
			ui,
			"Models & setup",
			"Install once. Downloads continue when you switch views.",
		);
		ui.horizontal_wrapped(|ui| {
			ui.label(format!("Compute device: {}", self.compute_label()));
			if ui.small_button("Compute settings →").clicked() {
				self.navigate(Page::Compute);
			}
		});

		let required = self.required_parts();
		let ready = required
			.iter()
			.filter(|p| self.installer.state(**p) == State::Installed)
			.count();
		ui.horizontal_wrapped(|ui| {
			ui.label(RichText::new("Required for your setup").size(18.0).strong());
			badge(
				ui,
				&format!("{ready}/{} ready", required.len()),
				if ready == required.len() {
					GREEN
				} else {
					PEACH
				},
			);
			if ui
				.add_enabled(!self.installer.busy(), egui::Button::new("Refresh status"))
				.clicked()
			{
				self.installer.refresh(&self.paths);
			}
		});
		self.install_button(ui, &required, "Install required components");
		ui.add_space(10.0);
		self.component_grid(ui, &required);
		if !self.config.speak {
			ui.add_space(8.0);
			ui.label(
				RichText::new("Optional · Speech synthesis")
					.size(18.0)
					.strong(),
			);
			ui.label(
				RichText::new(
					"Add voice output when you need it. These components are not required for text.",
				)
				.small()
				.weak(),
			);
			self.install_button(ui, &[Part::Voice, Part::Espeak], "Install voice components");
			self.component_grid(ui, &[Part::Voice, Part::Espeak]);
		}
		egui::CollapsingHeader::new("Storage location").show(ui, |ui| {
			ui.add(egui::Label::new(self.paths.data.display().to_string()).wrap());
			ui.horizontal(|ui| {
				if ui.button("Open data folder").clicked() {
					let result = std::fs::create_dir_all(&self.paths.data).and_then(|_| {
						std::process::Command::new(if cfg!(target_os = "linux") {
							"xdg-open"
						} else {
							"explorer"
						})
						.arg(&self.paths.data)
						.spawn()
					});
					if let Err(error) = result {
						self.error = format!("Unable to open data folder: {error}");
					}
				}
				if ui.button("Copy path").clicked() {
					ui.ctx().copy_text(self.paths.data.display().to_string());
				}
			});
		});
	}

	fn install_button(&mut self, ui: &mut egui::Ui, parts: &[Part], label: &str) {
		let missing: Vec<_> = parts
			.iter()
			.copied()
			.filter(|p| self.installer.state(*p) != State::Installed)
			.collect();
		if missing.is_empty() {
			return;
		}
		let downloadable: Vec<_> = missing
			.iter()
			.copied()
			.filter(|p| p.size_mb(&self.paths) > 0)
			.collect();
		let mb: u32 = downloadable.iter().map(|p| p.size_mb(&self.paths)).sum();
		let busy = self.installer.busy();
		let label = if busy {
			"Installation in progress…".into()
		} else if downloadable.is_empty() {
			"Refresh system components".into()
		} else {
			format!("{label} · up to {mb} MB")
		};
		let button = egui::Button::new(RichText::new(label).color(CRUST).strong())
			.fill(MAUVE)
			.corner_radius(8);
		if ui.add_enabled(!busy, button).clicked() {
			if downloadable.is_empty() {
				self.installer.refresh(&self.paths);
			} else {
				let ctx = ui.ctx().clone();
				self.installer
					.install_parts(&self.paths, &downloadable, move || {
						ctx.request_repaint_after(std::time::Duration::from_millis(100))
					});
			}
		}
	}

	fn component_grid(&mut self, ui: &mut egui::Ui, parts: &[Part]) {
		if ui.available_width() >= 740.0 {
			for row in parts.chunks(2) {
				ui.columns(2, |columns| {
					for (ui, part) in columns.iter_mut().zip(row) {
						self.component_card(ui, *part);
					}
				});
			}
		} else {
			for part in parts {
				self.component_card(ui, *part);
			}
		}
	}

	fn component_card(&mut self, ui: &mut egui::Ui, part: Part) {
		let state = self.installer.state(part);
		let (icon, color, label) = match &state {
			State::Installed => (Lucide::CircleCheck, GREEN, "Ready"),
			State::Queued => (Lucide::Clock, OVERLAY0, "Queued"),
			State::Downloading(_) => (Lucide::Download, MAUVE, "Downloading"),
			State::Preparing => (Lucide::Settings, MAUVE, "Preparing"),
			State::Failed(_) => (Lucide::CircleAlert, RED, "Needs attention"),
			State::Missing if part.size_mb(&self.paths) == 0 => {
				(Lucide::Languages, PEACH, "System package")
			}
			State::Missing => (Lucide::Download, OVERLAY0, "Not installed"),
		};
		ui.push_id(part.name(), |ui| {
			card(ui, icon, part.name(), |ui| {
				badge(ui, label, color);
				ui.label(RichText::new(part.description()).small().weak());
				match state {
					State::Downloading(f) => {
						ui.label(format!("{:.0}% downloaded", f * 100.0));
						level_bar(ui, f, MAUVE, "Download progress");
					}
					State::Preparing => {
						ui.label(
							RichText::new("Verifying files and preparing models…")
								.small()
								.color(MAUVE),
						);
					}
					State::Failed(ref error) => {
						ui.label(
							RichText::new(
								"Installation failed. Other components can still finish.",
							)
							.small()
							.color(RED),
						);
						egui::CollapsingHeader::new("Error details").show(ui, |ui| {
							ui.add(egui::Label::new(error).wrap());
						});
						if ui
							.add_enabled(
								!self.installer.busy(),
								egui::Button::new("Retry component"),
							)
							.clicked()
						{
							let ctx = ui.ctx().clone();
							self.installer.install_parts(&self.paths, &[part], move || {
								ctx.request_repaint_after(std::time::Duration::from_millis(100))
							});
						}
					}
					State::Missing if part.size_mb(&self.paths) == 0 => {
						ui.label(
							RichText::new(
								"Install the espeak-ng system package, then refresh status.",
							)
							.small()
							.color(PEACH),
						);
					}
					_ => {}
				}
			})
		});
	}
}

fn heading(ui: &mut egui::Ui, title: &str, subtitle: &str) {
	ui.label(RichText::new(title).size(25.0).strong());
	ui.add(egui::Label::new(RichText::new(subtitle).weak()).wrap());
	ui.add_space(14.0);
}

fn card(ui: &mut egui::Ui, icon: Lucide, title: &str, add: impl FnOnce(&mut egui::Ui)) {
	egui::Frame::new()
		.fill(MANTLE)
		.stroke(egui::Stroke::new(1.0, SURFACE0))
		.corner_radius(12)
		.inner_margin(16)
		.show(ui, |ui| {
			ui.set_width(ui.available_width());
			ui.horizontal(|ui| {
				ui.add(icon.size(18.0).color(MAUVE));
				ui.label(RichText::new(title).strong().size(16.0));
			});
			ui.add_space(8.0);
			// Columns justify their layout, which would also justify wrapped text.
			ui.with_layout(egui::Layout::top_down(egui::Align::Min), add);
		});
	ui.add_space(12.0);
}

fn status(ui: &mut egui::Ui, icon: Lucide, color: Color32, text: &str) {
	ui.horizontal_top(|ui| {
		ui.add(icon.size(16.0).color(color));
		ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
	});
}

/// A compact footer status: icon and small text in the status colour, highlighted
/// on hover because it opens the related page.
fn chip(ui: &mut egui::Ui, icon: Lucide, text: &str, color: Color32) -> egui::Response {
	let galley =
		ui.painter()
			.layout_no_wrap(text.to_owned(), egui::FontId::proportional(12.0), color);
	let size = egui::vec2(8.0 + 13.0 + 6.0 + galley.size().x + 8.0, 22.0);
	let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
	let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
	response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
	let painter = ui.painter();
	if response.hovered() {
		painter.rect_filled(rect, 6.0, SURFACE0);
	}
	let mut x = rect.left() + 8.0;
	icon.size(13.0).color(color).image().paint_at(
		ui,
		egui::Rect::from_min_size(egui::pos2(x, rect.center().y - 6.5), egui::vec2(13.0, 13.0)),
	);
	x += 13.0 + 6.0;
	let size = galley.size();
	painter.galley(egui::pos2(x, rect.center().y - size.y / 2.0), galley, color);
	response
}

fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
	ui.label(RichText::new(text).small().color(color));
}

fn device_picker(ui: &mut egui::Ui, id: &str, options: &[String], value: &mut String, shown: &str) {
	egui::ComboBox::from_id_salt(id)
		.selected_text(if shown.is_empty() {
			"No devices available"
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

fn level_bar(ui: &mut egui::Ui, progress: f32, color: Color32, label: &str) -> egui::Response {
	let progress = progress.clamp(0.0, 1.0);
	let (rect, response) =
		ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), egui::Sense::hover());
	response.widget_info(|| {
		let mut info =
			egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, ui.is_enabled(), label);
		info.value = Some(f64::from(progress) * 100.0);
		info
	});
	if ui.is_rect_visible(rect) {
		ui.painter().rect_filled(rect, 3, SURFACE0);
		if progress > 0.0 {
			let mut fill = rect;
			fill.max.x = rect.min.x + rect.width() * progress;
			ui.painter()
				.with_clip_rect(fill)
				.rect_filled(rect, 3, color);
		}
	}
	response
}

#[test]
fn tracks_keep_zero_empty_and_clip_the_moving_edge() {
	let ctx = egui::Context::default();
	crate::theme::apply(&ctx);
	for progress in [0.0, 0.5, 1.0] {
		let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
			assert_eq!(level_bar(ui, progress, GREEN, "Level").rect.height(), 6.0);
		});
		let fills: Vec<_> = output
			.shapes
			.iter()
			.filter_map(|shape| match &shape.shape {
				egui::Shape::Rect(rect) if rect.fill == GREEN => Some((rect, shape.clip_rect)),
				_ => None,
			})
			.collect();
		assert_eq!(fills.len(), usize::from(progress > 0.0));
		if let Some((rect, clip)) = fills.first() {
			assert_eq!(rect.corner_radius.nw, 3);
			assert!((clip.width() - rect.rect.width() * progress).abs() < 1.0);
		}
		output.textures_delta.clear();
	}
}

impl App {
	fn activity_state(&self) -> (Lucide, Color32, String) {
		if !self.running() {
			return (
				Lucide::Clock,
				OVERLAY0,
				"Waiting · Transcription inactive".into(),
			);
		}
		let activity = *self.activity.lock().unwrap();
		let voice = *self.voice_stage.lock().unwrap();
		let stage = match (activity, voice) {
			(Activity::Processing(stage), Some(voice)) => Some(format!("{stage} / {voice}")),
			(Activity::Processing(stage), None) | (_, Some(stage)) => Some(stage.into()),
			_ => None,
		};
		if let Some(stage) = stage {
			return (Lucide::LoaderCircle, PEACH, format!("Processing · {stage}"));
		}
		if self.starting.is_some() {
			return (
				Lucide::LoaderCircle,
				PEACH,
				"Processing · Initializing audio".into(),
			);
		}
		if self.config.hand_to_talk {
			if !self.hand.connected() {
				return (Lucide::Clock, PEACH, "Waiting · SteamVR connection".into());
			}
			if !self.hand.near() {
				return (
					Lucide::MicOff,
					OVERLAY0,
					"Waiting · Controller near headset".into(),
				);
			}
		}
		match activity {
			Activity::Listening => (
				Lucide::AudioLines,
				GREEN,
				"Listening · Speech detected".into(),
			),
			_ => (Lucide::Clock, OVERLAY0, "Waiting · For speech".into()),
		}
	}

	/// Recording device status for the activation controls.
	fn recording_state(&self) -> (Lucide, Color32, &'static str) {
		if !self.running() {
			return (
				Lucide::Mic,
				OVERLAY0,
				if self.config.hand_to_talk {
					"Controller activation selected · requires SteamVR"
				} else {
					"Continuous recording selected"
				},
			);
		}
		if !self.config.hand_to_talk {
			return (Lucide::Mic, GREEN, "Recording device active");
		}
		match (self.hand.connected(), self.hand.near()) {
			(false, _) => (
				Lucide::TriangleAlert,
				PEACH,
				"Recording device muted. Connect to SteamVR to enable recording.",
			),
			(true, true) => (
				Lucide::Mic,
				GREEN,
				"Recording device active · Controller near headset",
			),
			(true, false) => (
				Lucide::MicOff,
				OVERLAY0,
				"Recording device muted · Controller outside activation range",
			),
		}
	}
}

fn gpu_scheduling_label(priority: crate::scheduling::GpuPriority) -> &'static str {
	#[cfg(windows)]
	{
		priority.label()
	}
	#[cfg(not(windows))]
	{
		match priority {
			crate::scheduling::GpuPriority::Idle => "Smallest · most considerate",
			crate::scheduling::GpuPriority::Low => "Small",
			crate::scheduling::GpuPriority::Normal => "Standard",
		}
	}
}
