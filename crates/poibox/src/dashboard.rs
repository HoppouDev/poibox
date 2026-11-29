//! Offscreen dashboard UI: independent input and rendering, shared application state.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use eframe::{egui, egui_wgpu, wgpu};
use poibox_vr::{PANEL_HEIGHT as HEIGHT, PANEL_WIDTH as WIDTH, PanelEvent};

use crate::App;

pub(super) struct Desktop {
	app: Arc<Mutex<App>>,
	running: Arc<AtomicBool>,
	worker: Option<std::thread::JoinHandle<()>>,
}

impl Desktop {
	pub(super) fn new(mut app: App, creator: &eframe::CreationContext<'_>) -> Self {
		app.attach_jarvis(&creator.egui_ctx);
		let running = Arc::new(AtomicBool::new(true));
		let desktop_repaint = Arc::new(AtomicBool::new(true));
		let requested = desktop_repaint.clone();
		creator.egui_ctx.set_repaint_observer(move |info| {
			if info.delay.is_zero() {
				requested.store(true, Ordering::Relaxed);
			}
		});
		let hand = app.hand.clone();
		let graphics = creator.wgpu_render_state.clone();
		if graphics.is_none() {
			app.error = "SteamVR panel requires the WGPU UI renderer".into();
		}
		let app = Arc::new(Mutex::new(app));
		let worker = graphics.map(|graphics| {
			let app = app.clone();
			let running = running.clone();
			let desktop = creator.egui_ctx.clone();
			let worker = std::thread::spawn(move || {
				let mut desktop_updated = Instant::now();
				while running.load(Ordering::Relaxed) {
					{
						let mut app = app.lock().unwrap();
						if desktop_repaint.swap(false, Ordering::Relaxed)
							&& let Some(renderer) = &app.panel_renderer
						{
							renderer.context.request_repaint();
						}
						if app.hand.panel().visible() {
							app.poll();
						}
						if let Err(error) = update(
							&mut app,
							&mut |text| desktop.copy_text(text),
							&graphics.device,
							&graphics.queue,
						) {
							app.error = format!("SteamVR panel: {error:#}");
							app.panel_renderer = None;
						}
						if app.hand.panel().visible() {
							app.sync();
						}
						if app.hand.panel().visible()
							&& desktop_updated.elapsed() >= Duration::from_millis(100)
						{
							desktop
								.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
							desktop.request_repaint();
							desktop_updated = Instant::now();
						}
					}
					std::thread::park_timeout(Duration::from_millis(250));
				}
			});
			let wake = worker.thread().clone();
			hand.panel().set_repaint_callback(move || wake.unpark());
			worker
		});
		Self {
			app,
			running,
			worker,
		}
	}
}

impl eframe::App for Desktop {
	fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
		self.app.lock().unwrap().ui(ui, frame);
	}
}

impl Drop for Desktop {
	fn drop(&mut self) {
		self.running.store(false, Ordering::Relaxed);
		if let Some(worker) = self.worker.take() {
			worker.thread().unpark();
			let _ = worker.join();
		}
	}
}

pub(super) fn run_panel_only() -> anyhow::Result<()> {
	let mut app = App::default();
	app.panel_only = true;
	app.sync();
	let wake = std::thread::current();
	app.hand.panel().set_repaint_callback(move || wake.unpark());
	// Jarvis's repaints (answers, actions) wake this loop as panel events do.
	let jarvis_wake = std::thread::current();
	let jarvis_repaint = Arc::new(AtomicBool::new(true));
	let requested = jarvis_repaint.clone();
	let jarvis_context = egui::Context::default();
	jarvis_context.set_request_repaint_callback(move |_| {
		requested.store(true, Ordering::Relaxed);
		jarvis_wake.unpark();
	});
	app.attach_jarvis(&jarvis_context);
	let runtime = tokio::runtime::Builder::new_current_thread().build()?;
	let mut graphics = None;
	let mut clipboard = None;
	let mut copy_text = |text| {
		let result = (|| -> Result<(), arboard::Error> {
			if clipboard.is_none() {
				clipboard = Some(arboard::Clipboard::new()?);
			}
			clipboard.as_mut().unwrap().set_text(text)
		})();
		if let Err(error) = result {
			tracing::warn!("Cannot copy text: {error}");
		}
	};
	while !app.quit_requested && !app.hand.quit_requested() {
		app.poll();
		if jarvis_repaint.swap(false, Ordering::Relaxed)
			&& let Some(renderer) = &app.panel_renderer
		{
			renderer.context.request_repaint();
		}
		if app.hand.panel().visible() && graphics.is_none() {
			let instance =
				wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
			let adapter = runtime.block_on(instance.request_adapter(&Default::default()))?;
			graphics = Some(runtime.block_on(adapter.request_device(&Default::default()))?);
		}
		if let Some((device, queue)) = &graphics
			&& let Err(error) = update(&mut app, &mut copy_text, device, queue)
		{
			app.error = format!("SteamVR panel: {error:#}");
			app.panel_renderer = None;
		}
		app.sync();
		app.save_when_idle(false);
		if !app.quit_requested {
			let interval = if app.running() || app.installer.busy() {
				Duration::from_millis(100)
			} else {
				Duration::from_secs(1)
			};
			std::thread::park_timeout(interval);
		}
	}
	Ok(())
}

fn panel_context() -> egui::Context {
	let context = egui::Context::default();
	crate::theme::apply(&context);
	// A controller laser moves more than a desktop mouse when the trigger is squeezed.
	context.options_mut(|options| options.input_options.max_click_dist = 24.0);
	egui_extras::install_image_loaders(&context);
	context
}

#[derive(Default)]
struct ControllerInput {
	position: egui::Pos2,
	pressed: [bool; 3],
	events: Vec<egui::Event>,
}

impl ControllerInput {
	fn push(&mut self, event: PanelEvent) {
		use egui::{Event, Modifiers, PointerButton};
		if self.events.len() > 512 {
			self.events.clear();
			self.release();
		}
		match event {
			PanelEvent::Move { x, y } | PanelEvent::Button { x, y, .. } => {
				self.position = egui::pos2(x * WIDTH as f32, y * HEIGHT as f32);
				self.events.push(Event::PointerMoved(self.position));
				if let PanelEvent::Button {
					button, pressed, ..
				} = event
				{
					for (index, (mask, pointer)) in [
						(1, PointerButton::Primary),
						(2, PointerButton::Secondary),
						(4, PointerButton::Middle),
					]
					.into_iter()
					.enumerate()
					{
						if button & mask != 0 {
							self.pressed[index] = pressed;
							self.events.push(Event::PointerButton {
								pos: self.position,
								button: pointer,
								pressed,
								modifiers: Modifiers::NONE,
							});
						}
					}
				}
			}
			PanelEvent::Scroll { x, y } => self.events.push(Event::MouseWheel {
				unit: egui::MouseWheelUnit::Line,
				delta: egui::vec2(x, y),
				phase: egui::TouchPhase::Move,
				source: egui::MouseWheelSource::Unknown,
				modifiers: Modifiers::NONE,
			}),
			PanelEvent::Leave => self.release(),
		}
	}
	fn release(&mut self) {
		let cancelled = egui::pos2(-(WIDTH as f32), -(HEIGHT as f32));
		if self.pressed.iter().any(|pressed| *pressed) {
			// Cancel the click, then restore position so a slider release retains its value.
			self.events.push(egui::Event::PointerMoved(cancelled));
			self.events.push(egui::Event::PointerMoved(self.position));
		}
		for (index, button) in [
			egui::PointerButton::Primary,
			egui::PointerButton::Secondary,
			egui::PointerButton::Middle,
		]
		.into_iter()
		.enumerate()
		{
			if std::mem::take(&mut self.pressed[index]) {
				self.events.push(egui::Event::PointerButton {
					pos: self.position,
					button,
					pressed: false,
					modifiers: egui::Modifiers::NONE,
				});
			}
		}
		self.events.push(egui::Event::PointerGone);
	}
}

pub(super) struct Renderer {
	context: egui::Context,
	device: wgpu::Device,
	queue: wgpu::Queue,
	renderer: egui_wgpu::Renderer,
	texture: wgpu::Texture,
	buffer: wgpu::Buffer,
	pending: Option<mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
	input: ControllerInput,
	started: Instant,
	shown: bool,
	repaint: Arc<Mutex<Option<Instant>>>,
	poll_at: Instant,
	painted: Option<Painted>,
}

struct Painted {
	shapes: Vec<egui::epaint::ClippedShape>,
	pixels_per_point: f32,
}

fn request_repaint(deadline: &Mutex<Option<Instant>>, now: Instant, delay: Duration) {
	if let Some(at) = now.checked_add(delay) {
		let mut deadline = deadline.lock().unwrap();
		*deadline = Some(deadline.map_or(at, |previous| previous.min(at)));
	}
}

fn consume_repaint(deadline: &Mutex<Option<Instant>>, now: Instant) {
	let mut deadline = deadline.lock().unwrap();
	if deadline.is_some_and(|at| at <= now) {
		*deadline = None;
	}
}

fn paint_changed(previous: &mut Option<Painted>, output: &egui::FullOutput) -> bool {
	if output.textures_delta.is_empty()
		&& previous.as_ref().is_some_and(|last| {
			last.pixels_per_point == output.pixels_per_point && last.shapes == output.shapes
		}) {
		return false;
	}
	*previous = Some(Painted {
		shapes: output.shapes.clone(),
		pixels_per_point: output.pixels_per_point,
	});
	true
}

impl Renderer {
	pub(super) fn pointer_down(&self) -> bool {
		self.input.pressed.iter().any(|pressed| *pressed)
	}
	fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
		let context = panel_context();
		let repaint = Arc::new(Mutex::new(Some(Instant::now())));
		let (requested, wake) = (repaint.clone(), std::thread::current());
		context.set_request_repaint_callback(move |info| {
			request_repaint(&requested, Instant::now(), info.delay);
			if info.delay.is_zero() {
				wake.unpark();
			}
		});
		let texture = device.create_texture(&wgpu::TextureDescriptor {
			label: Some("poibox dashboard"),
			size: wgpu::Extent3d {
				width: WIDTH,
				height: HEIGHT,
				depth_or_array_layers: 1,
			},
			mip_level_count: 1,
			sample_count: 1,
			dimension: wgpu::TextureDimension::D2,
			format: wgpu::TextureFormat::Rgba8Unorm,
			usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
			view_formats: &[],
		});
		let buffer = device.create_buffer(&wgpu::BufferDescriptor {
			label: Some("poibox dashboard readback"),
			size: u64::from(WIDTH) * u64::from(HEIGHT) * 4,
			usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
			mapped_at_creation: false,
		});
		let renderer =
			egui_wgpu::Renderer::new(&device, wgpu::TextureFormat::Rgba8Unorm, Default::default());
		Self {
			context,
			device,
			queue,
			renderer,
			texture,
			buffer,
			pending: None,
			input: Default::default(),
			started: Instant::now(),
			shown: false,
			repaint,
			poll_at: Instant::now(),
			painted: None,
		}
	}

	fn reset_input(&mut self) {
		self.input.events.clear();
		self.input.release();
		let mut input = self.input();
		input.focused = false;
		// Process cancellation without widgets, so hiding a pressed button cannot activate it later.
		let mut output = self.context.run_ui(input, |_| {});
		for (id, deltas) in &output.textures_delta.set {
			for delta in deltas {
				self.renderer
					.update_texture(&self.device, &self.queue, *id, delta);
			}
		}
		for id in &output.textures_delta.free {
			self.renderer.free_texture(id);
		}
		output.textures_delta.clear();
		self.shown = false;
		self.painted = None;
		request_repaint(&self.repaint, Instant::now(), Duration::ZERO);
	}

	fn input(&mut self) -> egui::RawInput {
		egui::RawInput {
			screen_rect: Some(egui::Rect::from_min_size(
				egui::Pos2::ZERO,
				egui::vec2(WIDTH as f32, HEIGHT as f32),
			)),
			time: Some(self.started.elapsed().as_secs_f64()),
			focused: true,
			events: std::mem::take(&mut self.input.events),
			max_texture_side: Some(self.device.limits().max_texture_dimension_2d as usize),
			..Default::default()
		}
	}

	fn pixels(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
		let _ = self.device.poll(wgpu::PollType::Poll)?;
		let Some(pending) = &self.pending else {
			return Ok(None);
		};
		match pending.try_recv() {
			Err(mpsc::TryRecvError::Empty) => Ok(None),
			result => {
				self.pending = None;
				result
					.context("dashboard readback callback disconnected")?
					.context("dashboard readback failed")?;
				let bytes = self.buffer.slice(..).get_mapped_range()?.to_vec();
				self.buffer.unmap();
				Ok(Some(bytes))
			}
		}
	}

	fn paint(&mut self, mut output: egui::FullOutput) {
		for (id, deltas) in &output.textures_delta.set {
			for delta in deltas {
				self.renderer
					.update_texture(&self.device, &self.queue, *id, delta);
			}
		}
		let jobs = self
			.context
			.tessellate(output.shapes, output.pixels_per_point);
		let screen = egui_wgpu::ScreenDescriptor {
			size_in_pixels: [WIDTH, HEIGHT],
			pixels_per_point: output.pixels_per_point,
		};
		let mut encoder = self.device.create_command_encoder(&Default::default());
		let commands =
			self.renderer
				.update_buffers(&self.device, &self.queue, &mut encoder, &jobs, &screen);
		let view = self.texture.create_view(&Default::default());
		{
			let mut pass = encoder
				.begin_render_pass(&wgpu::RenderPassDescriptor {
					label: Some("poibox dashboard"),
					color_attachments: &[Some(wgpu::RenderPassColorAttachment {
						view: &view,
						resolve_target: None,
						depth_slice: None,
						ops: wgpu::Operations {
							load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
							store: wgpu::StoreOp::Store,
						},
					})],
					..Default::default()
				})
				.forget_lifetime();
			self.renderer.render(&mut pass, &jobs, &screen);
		}
		// WIDTH * 4 is 256-byte aligned, so readback needs no padding pass or extra buffer.
		encoder.copy_texture_to_buffer(
			self.texture.as_image_copy(),
			wgpu::TexelCopyBufferInfo {
				buffer: &self.buffer,
				layout: wgpu::TexelCopyBufferLayout {
					offset: 0,
					bytes_per_row: Some(WIDTH * 4),
					rows_per_image: Some(HEIGHT),
				},
			},
			self.texture.size(),
		);
		self.queue
			.submit(commands.into_iter().chain([encoder.finish()]));
		for id in &output.textures_delta.free {
			self.renderer.free_texture(id);
		}
		output.textures_delta.clear();
		let (tx, rx) = mpsc::channel();
		self.buffer
			.slice(..)
			.map_async(wgpu::MapMode::Read, move |result| {
				let _ = tx.send(result);
			});
		self.pending = Some(rx);
	}
}

pub(super) fn update(
	app: &mut App,
	copy_text: &mut impl FnMut(String),
	device: &wgpu::Device,
	queue: &wgpu::Queue,
) -> anyhow::Result<()> {
	let hand = app.hand.clone();
	let panel = hand.panel();
	if !panel.ready() {
		app.panel_renderer = None;
		panel.take_events();
		return Ok(());
	}
	if !panel.visible() {
		if let Some(renderer) = &mut app.panel_renderer {
			renderer.pixels()?;
			if renderer.shown {
				renderer.reset_input();
			}
		}
		panel.take_events();
		return Ok(());
	}
	let mut renderer = app
		.panel_renderer
		.take()
		.unwrap_or_else(|| Renderer::new(device.clone(), queue.clone()));
	let result = (|| {
		let first_frame = !renderer.shown;
		renderer.shown = true;
		if let Some(pixels) = renderer.pixels()? {
			panel.submit_rgba(WIDTH, HEIGHT, pixels)?;
		}
		for event in panel.take_events() {
			renderer.input.push(event);
		}
		let now = Instant::now();
		let requested = renderer.repaint.lock().unwrap().is_some_and(|at| at <= now);
		let due = first_frame
			|| !renderer.input.events.is_empty()
			|| requested
			|| now >= renderer.poll_at;
		if renderer.pending.is_some() || !due || !panel.take_frame_request() {
			return Ok(());
		}
		consume_repaint(&renderer.repaint, now);
		renderer.poll_at = now
			+ if app.running() || app.installer.busy() {
				Duration::from_millis(100)
			} else {
				Duration::from_secs(1)
			};
		let input = renderer.input();
		let context = renderer.context.clone();
		let mut output = context.run_ui(input, |ui| app.render(ui));
		for command in output.platform_output.commands.drain(..) {
			if let egui::OutputCommand::CopyText(text) = command {
				copy_text(text);
			}
		}
		// shortcut: portable CPU readback; use native texture sharing if dashboard profiling warrants it.
		if paint_changed(&mut renderer.painted, &output) {
			renderer.paint(output);
		}
		Ok(())
	})();
	app.panel_renderer = Some(renderer);
	result
}

#[test]
#[ignore = "needs a headless WGPU adapter; no SteamVR or application state"]
fn static_dashboard_skips_gpu_readback_and_changed_text_repaints() {
	let runtime = tokio::runtime::Builder::new_current_thread()
		.build()
		.unwrap();
	let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
	let adapter = runtime
		.block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
			force_fallback_adapter: false,
			..Default::default()
		}))
		.unwrap();
	let (device, queue) = runtime
		.block_on(adapter.request_device(&Default::default()))
		.unwrap();
	let mut renderer = Renderer::new(device, queue);
	let mut painted = Vec::new();
	let mut last_pixels = Vec::new();
	for index in 0..7 {
		let context = renderer.context.clone();
		let input = renderer.input();
		let mut output = context.run_ui(input, |ui| {
			ui.label(if index < 6 {
				"Static dashboard"
			} else {
				"Changed dashboard"
			});
		});
		let changed = paint_changed(&mut renderer.painted, &output);
		painted.push(changed);
		if changed {
			renderer.paint(output);
			renderer
				.device
				.poll(wgpu::PollType::Wait {
					submission_index: None,
					timeout: Some(Duration::from_secs(10)),
				})
				.unwrap();
			let pixels = renderer.pixels().unwrap().unwrap();
			assert_eq!(pixels.len(), WIDTH as usize * HEIGHT as usize * 4);
			assert!(
				pixels
					.as_chunks::<4>()
					.0
					.iter()
					.any(|p| p[0] > 0 || p[1] > 0 || p[2] > 0)
			);
			if index == 6 {
				assert_ne!(pixels, last_pixels);
			}
			last_pixels = pixels;
		} else {
			output.textures_delta.clear();
		}
	}
	assert!(painted[0]);
	assert!(
		painted[3..6].iter().all(|changed| !changed),
		"static frames repainted: {painted:?}"
	);
	assert!(painted[6]);
}

#[test]
fn repaint_deadlines_coalesce_without_ignoring_delayed_or_immediate_requests() {
	let now = Instant::now();
	let deadline = Mutex::new(None);
	request_repaint(&deadline, now, Duration::from_millis(500));
	request_repaint(&deadline, now, Duration::from_secs(1));
	assert_eq!(
		*deadline.lock().unwrap(),
		Some(now + Duration::from_millis(500))
	);
	consume_repaint(&deadline, now);
	assert_eq!(
		*deadline.lock().unwrap(),
		Some(now + Duration::from_millis(500))
	);
	consume_repaint(&deadline, now + Duration::from_millis(500));
	assert!(deadline.lock().unwrap().is_none());
	request_repaint(&deadline, now, Duration::ZERO);
	assert_eq!(*deadline.lock().unwrap(), Some(now));
	request_repaint(&deadline, now, Duration::MAX);
	assert_eq!(*deadline.lock().unwrap(), Some(now));
}

#[test]
fn unchanged_shapes_skip_readback_but_textures_and_scale_always_repaint() {
	let mut previous = None;
	let mut output = egui::FullOutput::default();
	assert!(paint_changed(&mut previous, &output));
	assert!(!paint_changed(&mut previous, &output));
	output.shapes.push(egui::epaint::ClippedShape {
		transform_after_tessellation: Default::default(),
		clip_rect: egui::Rect::EVERYTHING,
		shape: egui::Shape::circle_filled(egui::Pos2::ZERO, 4., egui::Color32::WHITE),
	});
	assert!(paint_changed(&mut previous, &output));
	assert!(!paint_changed(&mut previous, &output));
	output.pixels_per_point = 2.;
	assert!(paint_changed(&mut previous, &output));
	output
		.textures_delta
		.free
		.insert(egui::TextureId::Managed(10));
	assert!(paint_changed(&mut previous, &output));
	output.textures_delta.clear();
}

#[test]
fn controller_input_activates_controls_and_releases_drag_state() {
	let ctx = panel_context();
	let screen =
		egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(WIDTH as f32, HEIGHT as f32));
	let mut rect = egui::Rect::NOTHING;
	let mut output = ctx.run_ui(
		egui::RawInput {
			screen_rect: Some(screen),
			focused: true,
			..Default::default()
		},
		|ui| {
			rect = ui.button("Panel control").rect;
		},
	);
	output.textures_delta.clear();
	let mut input = ControllerInput::default();
	for pressed in [true, false] {
		input.push(PanelEvent::Button {
			x: rect.center().x / WIDTH as f32,
			y: rect.center().y / HEIGHT as f32,
			button: 1,
			pressed,
		});
		let mut clicked = false;
		let mut output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(screen),
				focused: true,
				events: std::mem::take(&mut input.events),
				..Default::default()
			},
			|ui| {
				clicked = ui.button("Panel control").clicked();
			},
		);
		assert_eq!(clicked, !pressed);
		assert_eq!(ctx.input(|i| i.pointer.any_down()), pressed);
		output.textures_delta.clear();
	}
}

#[test]
#[ignore = "needs a working GPU adapter; validates offscreen rendering without SteamVR"]
fn renders_rgba_without_a_desktop_surface() {
	let runtime = tokio::runtime::Builder::new_current_thread()
		.build()
		.unwrap();
	let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
	let adapter = runtime
		.block_on(instance.request_adapter(&Default::default()))
		.unwrap();
	let (device, queue) = runtime
		.block_on(adapter.request_device(&Default::default()))
		.unwrap();
	let mut renderer = Renderer::new(device, queue);
	for _ in 0..2 {
		let input = renderer.input();
		let output = renderer.context.run_ui(input, |ui| {
			egui::CentralPanel::default()
				.frame(egui::Frame::new().fill(egui::Color32::from_rgb(12, 34, 56)))
				.show(ui, |ui| {
					ui.label("SteamVR dashboard rendering test");
				});
		});
		renderer.paint(output);
		let started = Instant::now();
		let pixels = loop {
			if let Some(pixels) = renderer.pixels().unwrap() {
				break pixels;
			}
			assert!(started.elapsed() < Duration::from_secs(5));
			std::thread::sleep(Duration::from_millis(5));
		};
		assert_eq!(pixels.len(), (WIDTH * HEIGHT * 4) as usize);
		let bottom = ((HEIGHT - 10) * WIDTH + WIDTH - 10) as usize * 4;
		for (actual, expected) in pixels[bottom..][..4].iter().zip([12_u8, 34, 56, 255]) {
			assert!(
				actual.abs_diff(expected) <= 1,
				"RGBA {:?}",
				&pixels[bottom..][..4]
			);
		}
	}
}

#[test]
fn controller_click_scroll_and_leave_preserve_order_and_release_buttons() {
	let mut input = ControllerInput::default();
	input.push(PanelEvent::Button {
		x: 0.25,
		y: 0.5,
		button: 1,
		pressed: true,
	});
	assert_eq!(input.position, egui::pos2(256.0, 432.0));
	assert!(matches!(input.events[0], egui::Event::PointerMoved(_)));
	assert!(matches!(
		input.events[1],
		egui::Event::PointerButton { pressed: true, .. }
	));
	input.push(PanelEvent::Scroll { x: 0.0, y: -1.0 });
	assert!(matches!(input.events[2], egui::Event::MouseWheel { .. }));
	input.push(PanelEvent::Leave);
	assert!(matches!(
		input.events[5],
		egui::Event::PointerButton { pressed: false, .. }
	));
	assert!(matches!(input.events[3], egui::Event::PointerMoved(_)));
	assert!(matches!(input.events[4], egui::Event::PointerMoved(_)));
	assert!(matches!(input.events[6], egui::Event::PointerGone));
	assert_eq!(input.pressed, [false; 3]);
}

#[test]
fn quick_controller_click_works_without_a_hover_frame() {
	let ctx = panel_context();
	let screen =
		egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(WIDTH as f32, HEIGHT as f32));
	let mut rect = egui::Rect::NOTHING;
	let mut output = ctx.run_ui(
		egui::RawInput {
			screen_rect: Some(screen),
			focused: true,
			..Default::default()
		},
		|ui| {
			rect = ui.button("Panel control").rect;
		},
	);
	output.textures_delta.clear();
	let mut input = ControllerInput::default();
	for pressed in [true, false] {
		input.push(PanelEvent::Button {
			x: rect.center().x / WIDTH as f32,
			y: rect.center().y / HEIGHT as f32,
			button: 1,
			pressed,
		});
	}
	let mut clicked = false;
	let mut output = ctx.run_ui(
		egui::RawInput {
			screen_rect: Some(screen),
			focused: true,
			events: std::mem::take(&mut input.events),
			..Default::default()
		},
		|ui| {
			clicked = ui.button("Panel control").clicked();
		},
	);
	output.textures_delta.clear();
	assert!(clicked, "one fast trigger press must activate the button");
}

#[test]
fn controller_click_accepts_trigger_jitter_and_cancels_large_movements_or_leaving() {
	for (excursion, leave, should_click) in [
		(12.0, false, true),
		(200.0, false, false),
		(0.0, true, false),
	] {
		let ctx = panel_context();
		let mut input = ControllerInput::default();
		let render = |input: &mut ControllerInput| {
			let mut response = None;
			let mut output = ctx.run_ui(
				egui::RawInput {
					screen_rect: Some(egui::Rect::from_min_size(
						egui::Pos2::ZERO,
						egui::vec2(WIDTH as f32, HEIGHT as f32),
					)),
					focused: true,
					events: std::mem::take(&mut input.events),
					..Default::default()
				},
				|ui| {
					response =
						Some(ui.add_sized([180.0, 36.0], egui::Button::new("Panel control")));
				},
			);
			output.textures_delta.clear();
			response.unwrap()
		};
		let center = render(&mut input).rect.center();
		input.push(PanelEvent::Button {
			x: center.x / WIDTH as f32,
			y: center.y / HEIGHT as f32,
			button: 1,
			pressed: true,
		});
		assert!(!render(&mut input).clicked());
		input.push(PanelEvent::Move {
			x: (center.x + excursion) / WIDTH as f32,
			y: center.y / HEIGHT as f32,
		});
		assert!(!render(&mut input).clicked());
		if leave {
			input.push(PanelEvent::Leave);
		} else {
			input.push(PanelEvent::Button {
				x: center.x / WIDTH as f32,
				y: center.y / HEIGHT as f32,
				button: 1,
				pressed: false,
			});
		}
		assert_eq!(
			render(&mut input).clicked(),
			should_click,
			"excursion={excursion}, leave={leave}"
		);
		assert!(
			!render(&mut input).clicked(),
			"one trigger press must not activate twice"
		);
		assert!(!ctx.input(|i| i.pointer.any_down()));
	}
}

#[test]
fn leaving_panel_during_slider_drag_preserves_its_value() {
	let ctx = panel_context();
	let mut input = ControllerInput::default();
	let mut value = 0.5_f32;
	let mut render = |input: &mut ControllerInput| {
		let mut rect = egui::Rect::NOTHING;
		let mut output = ctx.run_ui(
			egui::RawInput {
				screen_rect: Some(egui::Rect::from_min_size(
					egui::Pos2::ZERO,
					egui::vec2(WIDTH as f32, HEIGHT as f32),
				)),
				focused: true,
				events: std::mem::take(&mut input.events),
				..Default::default()
			},
			|ui| {
				rect = ui
					.add(egui::Slider::new(&mut value, 0.0..=1.0).show_value(false))
					.rect;
			},
		);
		output.textures_delta.clear();
		(rect, value)
	};
	let center = render(&mut input).0.center();
	input.push(PanelEvent::Button {
		x: center.x / WIDTH as f32,
		y: center.y / HEIGHT as f32,
		button: 1,
		pressed: true,
	});
	let before = render(&mut input).1;
	input.push(PanelEvent::Move {
		x: (center.x + 5.0) / WIDTH as f32,
		y: center.y / HEIGHT as f32,
	});
	let dragged = render(&mut input).1;
	assert!(
		dragged > before,
		"small slider movements must still take effect immediately"
	);
	input.push(PanelEvent::Leave);
	assert_eq!(
		render(&mut input).1,
		dragged,
		"leaving must not move the slider"
	);
	assert!(!ctx.input(|i| i.pointer.any_down()));
}
