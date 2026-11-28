//! Detects a hand held next to the head, using SteamVR tracking.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use openvr::system::Event;
use openvr::{
	ApplicationType, TrackedControllerRole, TrackingUniverseOrigin, tracked_device_index,
};

mod gate;
mod panel;
mod startup;
pub use startup::{STARTUP_ARGUMENT, Startup, StartupStatus};
mod texture;
#[cfg(target_os = "linux")]
mod xr;
pub use panel::{PANEL_HEIGHT, PANEL_WIDTH, Panel, PanelEvent};

// Dashboard interfaces also exist in xrizer, but calling their stubs aborts the process.
fn steamvr_dashboard_available(_context: &openvr::Context) -> bool {
	native_steamvr_available()
}

fn native_steamvr_available() -> bool {
	unsafe extern "C" {
		fn VR_GetRuntimePath(buffer: *mut std::ffi::c_char, size: u32, required: *mut u32) -> bool;
	}
	let mut required = 0;
	let mut probe = 0;
	// SAFETY: OpenVR writes only the supplied buffer and size output; context is live.
	if !unsafe { VR_GetRuntimePath(&mut probe, 1, &mut required) } || required == 0 {
		return false;
	}
	let mut bytes = vec![0; required as usize];
	// SAFETY: the writable buffer is required bytes long; OpenVR bounds its copy to that size.
	if !unsafe { VR_GetRuntimePath(bytes.as_mut_ptr().cast(), required, &mut required) } {
		return false;
	}
	let Some(path) = std::ffi::CStr::from_bytes_until_nul(&bytes)
		.ok()
		.and_then(|path| path.to_str().ok())
	else {
		return false;
	};
	let server = if cfg!(windows) {
		"bin/win64/vrserver.exe"
	} else {
		"bin/linux64/vrserver"
	};
	std::path::Path::new(path).join(server).is_file()
}

/// How much further out than the trigger distance (metres) the hand must move
/// to count as away again, so the state doesn't flicker at the edge.
const HYSTERESIS: f32 = 0.10;

/// If SteamVR dies without sending Quit, poses stop being valid; after this
/// long, reconnect so a restarted SteamVR is picked up again.
const DEAD_AFTER: Duration = Duration::from_secs(10);

/// Live SteamVR state, updated by a background thread.
pub struct HandNearHead {
	connected: AtomicBool,
	gate: gate::Gate,
	/// Trigger distance in metres, stored as `f32` bits.
	distance: AtomicU32,
	/// Watch the left hand instead of the right.
	left: AtomicBool,
	running: AtomicBool,
	worker: Mutex<Option<std::thread::JoinHandle<()>>>,
	panel: Panel,
	startup: Startup,
	quit_requested: AtomicBool,
}

impl HandNearHead {
	/// Starts watching; keeps retrying until SteamVR is running. The hand counts
	/// as next to the head within `distance` metres of the headset.
	pub fn spawn(distance: f32, left: bool) -> Arc<Self> {
		let state = Arc::new(Self {
			connected: AtomicBool::new(false),
			gate: gate::Gate::new(),
			distance: AtomicU32::new(distance.to_bits()),
			left: AtomicBool::new(left),
			running: AtomicBool::new(true),
			worker: Mutex::new(None),
			panel: Panel::default(),
			startup: Startup::default(),
			quit_requested: AtomicBool::new(false),
		});
		let watcher = state.clone();
		let worker = std::thread::spawn(move || {
			while watcher.running.load(Ordering::Relaxed) {
				// xrizer logs native errors on each init when no OpenXR runtime is selected.
				#[cfg(target_os = "linux")]
				if !native_steamvr_available() && !xr::runtime_configured() {
					std::thread::park_timeout(Duration::from_secs(3));
					continue;
				}
				// Vulkan resources must outlive OpenVR shutdown, including on reconnect.
				let graphics = RefCell::new(None);
				// SAFETY: only this thread uses OpenVR, and the context is dropped before re-init.
				match unsafe { openvr::init(ApplicationType::Background) } {
					Ok(context) => {
						watch(&context, &watcher, &graphics);
						watcher.connected.store(false, Ordering::Relaxed);
						watcher.gate.close();
					}
					Err(e) => tracing::debug!("SteamVR not available: {e}"),
				}
				watcher.panel.disconnected();
				watcher.startup.disconnected();
				if watcher.running.load(Ordering::Relaxed) {
					std::thread::park_timeout(Duration::from_secs(3));
				}
			}
		});
		*state.worker.lock().unwrap() = Some(worker);
		state
	}

	pub fn startup(&self) -> &Startup {
		&self.startup
	}

	pub fn quit_requested(&self) -> bool {
		self.quit_requested.load(Ordering::Relaxed)
	}

	pub fn panel(&self) -> &Panel {
		&self.panel
	}

	/// Release dashboard resources and the single OpenVR context before GUI shutdown.
	pub fn stop(&self) {
		self.running.store(false, Ordering::Relaxed);
		self.gate.close();
		if let Some(worker) = self.worker.lock().unwrap().take() {
			worker.thread().unpark();
			let _ = worker.join();
		}
	}

	pub fn connected(&self) -> bool {
		self.connected.load(Ordering::Relaxed)
	}

	pub fn near(&self) -> bool {
		self.running.load(Ordering::Relaxed) && self.gate.near(Instant::now())
	}

	pub fn set_distance(&self, metres: f32) {
		self.distance.store(metres.to_bits(), Ordering::Relaxed);
	}

	pub fn set_left(&self, left: bool) {
		self.left.store(left, Ordering::Relaxed);
	}

	fn distance(&self) -> f32 {
		f32::from_bits(self.distance.load(Ordering::Relaxed))
	}
}

/// Polls poses until SteamVR quits, stops tracking the headset for
/// [`DEAD_AFTER`], or the system interface is unavailable.
fn watch(
	context: &openvr::Context,
	state: &HandNearHead,
	graphics: &RefCell<Option<texture::Texture>>,
) {
	let Ok(system) = context.system() else {
		return;
	};
	state.connected.store(true, Ordering::Relaxed);
	tracing::info!("connected to SteamVR");
	let mut head_seen = Instant::now();
	let mut panel = None;
	let mut panel_retry = Instant::now() - Duration::from_secs(3);
	let mut startup_checked = Instant::now() - Duration::from_secs(1);
	let mut last_tracking = None;
	#[cfg(target_os = "linux")]
	let mut openxr = if steamvr_dashboard_available(context) {
		None
	} else {
		xr::Tracker::new()
			.inspect_err(|e| tracing::warn!("OpenXR controller tracking unavailable: {e:#}"))
			.ok()
	};
	while state.running.load(Ordering::Relaxed) {
		while let Some((info, _)) =
			system.poll_next_event_with_pose(TrackingUniverseOrigin::Standing)
		{
			if let Event::Quit(_) = info.event {
				state.quit_requested.store(true, Ordering::Relaxed);
				system.acknowledge_quit_exiting();
				return;
			}
		}
		// Age the observation from before the OpenVR call, including any delay inside it.
		let sampled = Instant::now();
		let poses = system.device_to_absolute_tracking_pose(TrackingUniverseOrigin::Standing, 0.0);
		let left = state.left.load(Ordering::Relaxed);
		let role = if left {
			TrackedControllerRole::LeftHand
		} else {
			TrackedControllerRole::RightHand
		};
		let index = system.tracked_device_index_for_controller_role(role);
		let head = &poses[tracked_device_index::HMD.0 as usize];
		if head.pose_is_valid() {
			head_seen = Instant::now();
		} else if head_seen.elapsed() > DEAD_AFTER {
			tracing::info!("headset not tracked for {DEAD_AFTER:?}; reconnecting to SteamVR");
			return;
		}
		let hand = index
			.filter(|i| *i != tracked_device_index::HMD)
			.and_then(|i| poses.get(i.0 as usize));
		let head_usable = usable_pose(head);
		let hand_usable = hand.is_some_and(usable_pose);
		let measured = hand.filter(|_| head_usable && hand_usable).map(|hand| {
			distance(
				head.device_to_absolute_tracking(),
				hand.device_to_absolute_tracking(),
			)
		});
		// shortcut: an OpenXR failure falls back to OpenVR poses until SteamVR reconnects.
		#[cfg(target_os = "linux")]
		let (hand_usable, measured) = match openxr.as_mut().map(|t| t.distance(left)) {
			Some(Ok(measured)) => (measured.is_some(), measured),
			Some(Err(e)) => {
				tracing::warn!("OpenXR controller tracking stopped: {e:#}");
				openxr = None;
				(false, None)
			}
			None => (hand_usable, measured),
		};
		let tracking = (left, index.map(|i| i.0), head_usable, hand_usable);
		let trigger = state.distance();
		let was_near = state.near();
		let expired = state.gate.expired(Instant::now());
		let near = measured.is_some_and(|distance| next_near(was_near, trigger, distance));
		state.gate.update(sampled, near);
		let active = state.near();
		if active != was_near || expired || last_tracking != Some(tracking) {
			tracing::info!(
				active,
				left,
				controller = ?index,
				distance_cm = ?measured.map(|d| d * 100.),
				trigger_cm = trigger * 100.,
				expired,
				head_usable,
				hand_usable,
				head_tracking = head.0.eTrackingResult,
				hand_tracking = ?hand.map(|p| p.0.eTrackingResult),
				"controller recording gate updated"
			);
		}
		last_tracking = Some(tracking);
		if startup_checked.elapsed() >= Duration::from_secs(1) || state.startup.pending() {
			state.startup.tick(context);
			startup_checked = Instant::now();
		}
		if !state.panel.enabled() {
			panel.take();
			state.panel.disconnected();
		} else if panel.is_none() && panel_retry.elapsed() >= Duration::from_secs(3) {
			panel_retry = Instant::now();
			match panel::NativePanel::new(context, &state.panel, graphics) {
				Ok(created) => panel = Some(created),
				Err(error) => state.panel.failed(&error),
			}
		}
		if let Some(active) = &mut panel
			&& let Err(error) = active.tick(&state.panel)
		{
			state.panel.failed(&error);
			panel.take();
			state.panel.disconnected();
			panel_retry = Instant::now();
		}
		if !state.panel.visible() {
			std::thread::park_timeout(Duration::from_millis(50));
		}
	}
}

// Read the raw enum: older openvr wrappers panic on newer/unknown tracking results.
fn usable_pose(pose: &openvr::TrackedDevicePose) -> bool {
	pose.device_is_connected()
		&& pose.pose_is_valid()
		&& pose.0.eTrackingResult == openvr_sys::ETrackingResult_TrackingResult_Running_OK
		&& pose
			.device_to_absolute_tracking()
			.iter()
			.all(|row| row[3].is_finite())
}

/// Distance between the translation parts of two 3x4 pose matrices.
fn distance(a: &[[f32; 4]; 3], b: &[[f32; 4]; 3]) -> f32 {
	(0..3)
		.map(|i| (a[i][3] - b[i][3]).powi(2))
		.sum::<f32>()
		.sqrt()
}

fn next_near(was_near: bool, trigger: f32, distance: f32) -> bool {
	trigger.is_finite()
		&& trigger > 0.0
		&& distance.is_finite()
		&& distance >= 0.0
		&& distance
			< if was_near {
				trigger + HYSTERESIS
			} else {
				trigger
			}
}

#[test]
fn near_has_hysteresis() {
	assert!(!next_near(false, 0.2, 0.25));
	assert!(next_near(false, 0.2, 0.15));
	assert!(next_near(true, 0.2, 0.25));
	assert!(!next_near(true, 0.2, 0.35));
	let at = |x: f32| {
		[
			[1.0, 0.0, 0.0, x],
			[0.0, 1.0, 0.0, 0.0],
			[0.0, 0.0, 1.0, 0.0],
		]
	};
	assert!((distance(&at(0.0), &at(0.5)) - 0.5).abs() < 1e-6);
}

#[test]
fn ignores_disconnected_and_unreliable_poses_even_when_marked_valid() {
	let mut pose = openvr::TrackedDevicePose::default();
	pose.0.bPoseIsValid = true;
	pose.0.eTrackingResult = openvr_sys::ETrackingResult_TrackingResult_Running_OK;
	assert!(!usable_pose(&pose));
	pose.0.bDeviceIsConnected = true;
	assert!(usable_pose(&pose));
	pose.0.eTrackingResult = openvr_sys::ETrackingResult_TrackingResult_Running_OutOfRange;
	assert!(!usable_pose(&pose));
	pose.0.eTrackingResult = 300; // Rotation-only fallback is not positional tracking.
	assert!(!usable_pose(&pose));
	pose.0.eTrackingResult = openvr_sys::ETrackingResult_TrackingResult_Running_OK;
	pose.0.mDeviceToAbsoluteTracking.m[0][3] = f32::NAN;
	assert!(!usable_pose(&pose));
	assert!(!next_near(false, f32::INFINITY, 0.1));
	assert!(!next_near(true, 0.2, f32::NAN));
}

#[test]
fn an_expired_gate_does_not_reopen_using_hysteresis() {
	let gate = gate::Gate::new();
	let now = Instant::now();
	gate.update(now, true);
	let later = now + Duration::from_millis(300);
	assert!(!next_near(gate.near(later), 0.2, 0.25));
	assert!(next_near(gate.near(later), 0.2, 0.15));
}

#[test]
#[ignore = "needs connected WiVRn/xrizer; close other poibox instances before testing"]
fn xrizer_tracks_without_calling_steamvr_dashboard_stubs() {
	let hand = HandNearHead::spawn(0.2, false);
	hand.panel().set_enabled(true);
	let deadline = Instant::now() + Duration::from_secs(10);
	while (!hand.connected() || hand.panel().error().is_none()) && Instant::now() < deadline {
		std::thread::sleep(Duration::from_millis(50));
	}
	let connected = hand.connected();
	let error = hand.panel().error();
	let startup = hand.startup().status();
	hand.stop();
	assert!(
		connected,
		"connect WiVRn through xrizer before running this test"
	);
	assert!(error.is_some_and(|error| error.contains("requires the native SteamVR runtime")));
	assert!(!startup.available);
	assert!(!hand.panel().ready());
	assert!(!hand.near());
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs xrizer selected with no OpenXR runtime configured; opens no VR session"]
fn waits_for_runtime_selection_without_initializing_xrizer() {
	assert!(!native_steamvr_available());
	assert!(!xr::runtime_configured());
	let hand = HandNearHead::spawn(0.2, false);
	std::thread::sleep(Duration::from_millis(3200));
	assert!(!hand.connected());
	assert!(!hand.near());
	hand.stop();
}
