//! Dashboard ownership and event exchange. All OpenVR calls stay on the tracking thread.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, ensure};
use openvr_sys as sys;

use super::texture::Texture;

const KEY: &CStr = c"poibox.dashboard";
const MAX_EVENTS: usize = 256;
pub const PANEL_WIDTH: u32 = 1024;
pub const PANEL_HEIGHT: u32 = 864;

/// Controller interaction in normalized, top-left-origin panel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelEvent {
	Move {
		x: f32,
		y: f32,
	},
	Button {
		x: f32,
		y: f32,
		button: u32,
		pressed: bool,
	},
	Scroll {
		x: f32,
		y: f32,
	},
	Leave,
}

struct Pixels {
	width: u32,
	height: u32,
	rgba: Vec<u8>,
}

/// Bounded exchange between the UI renderer and the sole OpenVR worker.
#[derive(Default)]
pub struct Panel {
	enabled: AtomicBool,
	ready: AtomicBool,
	visible: AtomicBool,
	frame_requested: AtomicBool,
	open: AtomicBool,
	frame: Mutex<Option<Pixels>>,
	events: Mutex<VecDeque<PanelEvent>>,
	error: Mutex<Option<String>>,
	repaint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Panel {
	pub fn set_enabled(&self, enabled: bool) {
		self.enabled.store(enabled, Ordering::Relaxed);
	}
	pub fn enabled(&self) -> bool {
		self.enabled.load(Ordering::Relaxed)
	}
	pub fn ready(&self) -> bool {
		self.ready.load(Ordering::Relaxed)
	}
	pub fn visible(&self) -> bool {
		self.visible.load(Ordering::Relaxed)
	}
	pub fn take_frame_request(&self) -> bool {
		self.frame_requested.swap(false, Ordering::Relaxed)
	}
	pub fn error(&self) -> Option<String> {
		self.error.lock().unwrap().clone()
	}
	pub fn show(&self) {
		self.open.store(true, Ordering::Relaxed);
	}
	pub fn set_repaint_callback(&self, callback: impl Fn() + Send + Sync + 'static) {
		*self.repaint.lock().unwrap() = Some(Arc::new(callback));
	}
	pub fn take_events(&self) -> Vec<PanelEvent> {
		self.events.lock().unwrap().drain(..).collect()
	}
	pub fn submit_rgba(&self, width: u32, height: u32, rgba: Vec<u8>) -> anyhow::Result<()> {
		ensure!(
			width == PANEL_WIDTH && height == PANEL_HEIGHT,
			"invalid panel dimensions"
		);
		ensure!(
			rgba.len() == width as usize * height as usize * 4,
			"invalid panel pixel buffer"
		);
		if self.visible() {
			*self.frame.lock().unwrap() = Some(Pixels {
				width,
				height,
				rgba,
			});
		}
		Ok(())
	}
	fn request_frame(&self) {
		self.frame_requested.store(true, Ordering::Relaxed);
		self.wake();
	}
	fn wake(&self) {
		let callback = self.repaint.lock().unwrap().clone();
		if let Some(callback) = callback {
			callback();
		}
	}
	fn event(&self, event: PanelEvent) {
		let mut events = self.events.lock().unwrap();
		if matches!(event, PanelEvent::Move { .. })
			&& matches!(events.back(), Some(PanelEvent::Move { .. }))
		{
			events.pop_back();
		}
		if events.len() >= MAX_EVENTS {
			events.clear();
			events.push_back(PanelEvent::Leave);
		}
		events.push_back(event);
		drop(events);
		self.wake();
	}
	fn set_visible(&self, visible: bool) {
		if self.visible.swap(visible, Ordering::Relaxed) != visible {
			if !visible {
				self.frame_requested.store(false, Ordering::Relaxed);
				self.frame.lock().unwrap().take();
				self.event(PanelEvent::Leave);
			}
			self.wake();
		}
	}
	pub(super) fn disconnected(&self) {
		self.ready.store(false, Ordering::Relaxed);
		self.set_visible(false);
		self.frame.lock().unwrap().take();
	}
	pub(super) fn failed(&self, error: &anyhow::Error) {
		*self.error.lock().unwrap() = Some(format!("{error:#}"));
		self.wake();
	}
}

pub(super) struct NativePanel<'a> {
	api: &'a sys::VR_IVROverlay_FnTable,
	_context: &'a openvr::Context,
	main: u64,
	thumbnail: u64,
	_frame: Option<Pixels>,
	graphics: &'a RefCell<Option<Texture>>,
	_icon: Vec<u8>,
}

fn check(error: sys::EVROverlayError) -> anyhow::Result<()> {
	if error == sys::EVROverlayError_VROverlayError_KeyInUse {
		anyhow::bail!("Another poibox instance is already using the SteamVR dashboard panel.");
	}
	openvr::errors::VROverlayError::new(error)
		.map_err(|error| anyhow::anyhow!("SteamVR overlay request failed: {error:?}"))
}

impl<'a> NativePanel<'a> {
	pub fn new(
		context: &'a openvr::Context,
		state: &Panel,
		graphics: &'a RefCell<Option<Texture>>,
	) -> anyhow::Result<Self> {
		ensure!(
			super::steamvr_dashboard_available(context),
			"The dashboard panel requires the native SteamVR runtime; use the desktop window with WiVRn/xrizer."
		);
		if graphics.borrow().is_none() {
			*graphics.borrow_mut() =
				Some(Texture::new(context).context("Initialize SteamVR dashboard texture")?);
		}
		let version = CStr::from_bytes_with_nul(sys::IVROverlay_Version)?;
		let interface = CString::new(format!("FnTable:{}", version.to_str()?))?;
		let mut error = 0;
		// SAFETY: the version matches these bindings, and the borrowed context outlives the table.
		let api = unsafe {
			sys::VR_GetGenericInterface(interface.as_ptr(), &mut error)
				as *const sys::VR_IVROverlay_FnTable
		};
		ensure!(
			error == 0 && !api.is_null(),
			"SteamVR overlay interface unavailable ({error})"
		);
		let mut panel = Self {
			api: unsafe { &*api },
			_context: context,
			main: 0,
			thumbnail: 0,
			_frame: None,
			graphics,
			_icon: icon(),
		};
		// SAFETY: OpenVR treats these strings as const; both output handles remain owned by panel.
		unsafe {
			check(panel
				.api
				.CreateDashboardOverlay
				.context("CreateDashboardOverlay unavailable")?(
				KEY.as_ptr().cast_mut(),
				c"poibox".as_ptr().cast_mut(),
				&mut panel.main,
				&mut panel.thumbnail,
			))?;
			check(panel.api.SetOverlayWidthInMeters.unwrap()(panel.main, 2.4))?;
			check(panel.api.SetOverlayInputMethod.unwrap()(
				panel.main,
				sys::VROverlayInputMethod_Mouse,
			))?;
			check(panel.api.SetOverlayMouseScale.unwrap()(
				panel.main,
				&mut sys::HmdVector2_t {
					v: [PANEL_WIDTH as f32, PANEL_HEIGHT as f32],
				},
			))?;
			check(panel.api.SetOverlayFlag.unwrap()(
				panel.main,
				sys::VROverlayFlags_SendVRDiscreteScrollEvents,
				true,
			))?;
			check(panel.api.SetOverlayRaw.unwrap()(
				panel.thumbnail,
				panel._icon.as_ptr().cast_mut().cast(),
				64,
				64,
				4,
			))?;
		}
		let placeholder = Pixels {
			width: PANEL_WIDTH,
			height: PANEL_HEIGHT,
			rgba: [30, 30, 46, 255].repeat((PANEL_WIDTH * PANEL_HEIGHT) as usize),
		};
		panel.upload(placeholder)?;
		*state.error.lock().unwrap() = None;
		state.ready.store(true, Ordering::Relaxed);
		state.wake();
		Ok(panel)
	}

	pub fn tick(&mut self, state: &Panel) -> anyhow::Result<()> {
		// SAFETY: only the tracking thread uses the table and both handles are live.
		unsafe {
			if state.open.swap(false, Ordering::Relaxed) {
				self.api.ShowDashboard.unwrap()(KEY.as_ptr().cast_mut());
			}
			let mut event = sys::VREvent_t::default();
			while self.api.PollNextOverlayEvent.unwrap()(
				self.main,
				&mut event,
				std::mem::size_of::<sys::VREvent_t>() as u32,
			) {
				if let Some(event) = translate(event) {
					state.event(event);
				}
			}
			state.set_visible(
				self.api.IsDashboardVisible.unwrap()()
					&& self.api.IsOverlayVisible.unwrap()(self.main)
					&& self.api.IsActiveDashboardOverlay.unwrap()(self.main),
			);
		}
		if state.visible() {
			// SAFETY: the worker owns this interface; timeout bounds shutdown when vsync stops.
			let result = unsafe { self.api.WaitFrameSync.unwrap()(100) };
			if result == sys::EVROverlayError_VROverlayError_TimedOut {
				return Ok(());
			}
			check(result).context("Wait for SteamVR frame sync")?;
		}
		let frame = state.frame.lock().unwrap().take();
		if state.visible()
			&& let Some(frame) = frame
		{
			self.upload(frame)?;
		}
		if state.visible() {
			state.request_frame();
		}
		Ok(())
	}

	fn upload(&mut self, frame: Pixels) -> anyhow::Result<()> {
		if self._frame.as_ref().is_some_and(|previous| {
			previous.width == frame.width
				&& previous.height == frame.height
				&& previous.rgba == frame.rgba
		}) {
			return Ok(());
		}
		let mut graphics = self.graphics.borrow_mut();
		let graphics = graphics.as_mut().unwrap();
		graphics.upload(&frame.rgba)?;
		let mut descriptor = graphics.descriptor();
		let mut texture = sys::Texture_t {
			handle: (&mut descriptor as *mut sys::VRVulkanTextureData_t).cast(),
			eType: sys::ETextureType_TextureType_Vulkan,
			eColorSpace: sys::EColorSpace_ColorSpace_Gamma,
		};
		// SAFETY: the image remains alive until OpenVR shutdown; no other thread uses its queue.
		let result = unsafe { self.api.SetOverlayTexture.unwrap()(self.main, &mut texture) };
		graphics.finish()?;
		check(result).context("Submit SteamVR dashboard texture")?;
		self._frame = Some(frame);
		Ok(())
	}
}

impl Drop for NativePanel<'_> {
	fn drop(&mut self) {
		// SAFETY: handles are ours and context is still alive, including partial initialization failures.
		unsafe {
			for handle in [self.main, self.thumbnail] {
				if handle != 0 {
					let _ = self.api.DestroyOverlay.unwrap()(handle);
				}
			}
		}
	}
}

fn translate(event: sys::VREvent_t) -> Option<PanelEvent> {
	let kind = event.eventType as sys::EVREventType;
	match kind {
		sys::EVREventType_VREvent_MouseMove
		| sys::EVREventType_VREvent_MouseButtonDown
		| sys::EVREventType_VREvent_MouseButtonUp => {
			// SAFETY: OpenVR selects the mouse union member for these event types.
			let mouse = unsafe { event.data.mouse };
			if !mouse.x.is_finite() || !mouse.y.is_finite() {
				return Some(PanelEvent::Leave);
			}
			let (x, y) = (
				(mouse.x / PANEL_WIDTH as f32).clamp(0.0, 1.0),
				1.0 - (mouse.y / PANEL_HEIGHT as f32).clamp(0.0, 1.0),
			);
			if kind == sys::EVREventType_VREvent_MouseMove {
				Some(PanelEvent::Move { x, y })
			} else {
				Some(PanelEvent::Button {
					x,
					y,
					button: mouse.button,
					pressed: kind == sys::EVREventType_VREvent_MouseButtonDown,
				})
			}
		}
		sys::EVREventType_VREvent_ScrollDiscrete | sys::EVREventType_VREvent_ScrollSmooth => {
			// SAFETY: OpenVR selects the scroll union member for these event types.
			let scroll = unsafe { event.data.scroll };
			(scroll.xdelta.is_finite() && scroll.ydelta.is_finite()).then_some(PanelEvent::Scroll {
				x: scroll.xdelta,
				y: scroll.ydelta,
			})
		}
		sys::EVREventType_VREvent_FocusLeave | sys::EVREventType_VREvent_OverlayHidden => {
			Some(PanelEvent::Leave)
		}
		_ => None,
	}
}

fn icon() -> Vec<u8> {
	let mut pixels = [24, 24, 37, 255].repeat(64 * 64);
	for (column, height) in [12, 26, 40, 26, 12].into_iter().enumerate() {
		for y in (64 - height) / 2..(64 + height) / 2 {
			for x in 14 + column * 8..18 + column * 8 {
				pixels[(y * 64 + x) * 4..][..4].copy_from_slice(&[203, 166, 247, 255]);
			}
		}
	}
	pixels
}

#[test]
#[ignore = "needs running SteamVR; close other poibox instances before testing"]
fn creates_and_destroys_native_dashboard_panel() {
	let graphics = RefCell::new(None);
	// SAFETY: this ignored test owns the only OpenVR context in its process.
	let context = unsafe { openvr::init(openvr::ApplicationType::Background) }
		.expect("start SteamVR before running this test");
	let state = Panel::default();
	let panel = NativePanel::new(&context, &state, &graphics).unwrap();
	let api = panel.api;
	let mut handle = 0;
	// SAFETY: the table belongs to context, and handle is a writable output parameter.
	unsafe {
		check(api.FindOverlay.unwrap()(
			KEY.as_ptr().cast_mut(),
			&mut handle,
		))
		.unwrap();
	}
	assert_eq!(handle, panel.main);
	assert!(state.ready());
	let mut scale = sys::HmdVector2_t::default();
	// SAFETY: the live overlay owns this scale and the output is writable.
	unsafe {
		check(api.GetOverlayMouseScale.unwrap()(panel.main, &mut scale)).unwrap();
	}
	assert_eq!(scale.v, [PANEL_WIDTH as f32, PANEL_HEIGHT as f32]);
	let mut panel = panel;
	let image = graphics.borrow().as_ref().unwrap().descriptor().m_nImage;
	panel
		.upload(Pixels {
			width: PANEL_WIDTH,
			height: PANEL_HEIGHT,
			rgba: [12, 34, 56, 255].repeat((PANEL_WIDTH * PANEL_HEIGHT) as usize),
		})
		.unwrap();
	assert_eq!(
		graphics.borrow().as_ref().unwrap().descriptor().m_nImage,
		image,
		"updates must reuse the native image"
	);
	drop(panel);
	// SAFETY: context remains alive; only the overlay has been destroyed.
	assert_ne!(
		unsafe { api.FindOverlay.unwrap()(KEY.as_ptr().cast_mut(), &mut handle) },
		0
	);
}

#[test]
fn panel_buffers_are_bounded_and_validate_pixels() {
	assert!(
		check(sys::EVROverlayError_VROverlayError_KeyInUse)
			.unwrap_err()
			.to_string()
			.contains("Another poibox instance")
	);
	let panel = Panel::default();
	assert!(panel.submit_rgba(0, 1, vec![]).is_err());
	assert!(panel.submit_rgba(1, 1, vec![0; 3]).is_err());
	panel.set_visible(true);
	panel.request_frame();
	panel.request_frame();
	assert!(panel.take_frame_request());
	assert!(!panel.take_frame_request());
	for value in 0..10 {
		panel
			.submit_rgba(
				PANEL_WIDTH,
				PANEL_HEIGHT,
				vec![value; (PANEL_WIDTH * PANEL_HEIGHT * 4) as usize],
			)
			.unwrap();
	}
	assert_eq!(panel.frame.lock().unwrap().as_ref().unwrap().rgba[0], 9);
	for _ in 0..1000 {
		panel.event(PanelEvent::Move { x: 0.5, y: 0.5 });
	}
	assert_eq!(panel.take_events().len(), 1);
	for _ in 0..1000 {
		panel.event(PanelEvent::Scroll { x: 0.0, y: 1.0 });
	}
	assert!(panel.take_events().len() <= MAX_EVENTS);
	panel.request_frame();
	panel.set_visible(false);
	assert!(!panel.take_frame_request());
	assert!(panel.frame.lock().unwrap().is_none());
	assert_eq!(panel.take_events(), [PanelEvent::Leave]);
	assert_eq!(icon().len(), 64 * 64 * 4);
}

#[test]
fn controller_events_use_top_left_coordinates() {
	let event = sys::VREvent_t {
		eventType: sys::EVREventType_VREvent_MouseButtonDown as _,
		data: sys::VREvent_Data_t {
			mouse: sys::VREvent_Mouse_t {
				x: PANEL_WIDTH as f32 * 0.25,
				y: PANEL_HEIGHT as f32 * 0.75,
				button: 1,
				cursorIndex: 0,
			},
		},
		..Default::default()
	};
	assert_eq!(
		translate(event),
		Some(PanelEvent::Button {
			x: 0.25,
			y: 0.25,
			button: 1,
			pressed: true
		})
	);
}
