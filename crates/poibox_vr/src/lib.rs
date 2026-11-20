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

mod panel;
mod startup;
pub use startup::{STARTUP_ARGUMENT, Startup, StartupStatus};
mod texture;
pub use panel::{PANEL_HEIGHT, PANEL_WIDTH, Panel, PanelEvent};

/// How much further out than the trigger distance (metres) the hand must move
/// to count as away again, so the state doesn't flicker at the edge.
const HYSTERESIS: f32 = 0.10;

/// If SteamVR dies without sending Quit, poses stop being valid; after this
/// long, reconnect so a restarted SteamVR is picked up again.
const DEAD_AFTER: Duration = Duration::from_secs(10);

/// Live SteamVR state, updated by a background thread.
pub struct HandNearHead {
	connected: AtomicBool,
	near: AtomicBool,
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
			near: AtomicBool::new(false),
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
				// Vulkan resources must outlive OpenVR shutdown, including on reconnect.
				let graphics = RefCell::new(None);
				// SAFETY: only this thread uses OpenVR, and the context is dropped before re-init.
				match unsafe { openvr::init(ApplicationType::Background) } {
					Ok(context) => {
						watch(&context, &watcher, &graphics);
						watcher.connected.store(false, Ordering::Relaxed);
						watcher.near.store(false, Ordering::Relaxed);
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
		if let Some(worker) = self.worker.lock().unwrap().take() {
			worker.thread().unpark();
			let _ = worker.join();
		}
	}

	pub fn connected(&self) -> bool {
		self.connected.load(Ordering::Relaxed)
	}

	pub fn near(&self) -> bool {
		self.near.load(Ordering::Relaxed)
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
	let mut near = false;
	let mut head_seen = Instant::now();
	let mut panel = None;
	let mut panel_retry = Instant::now() - Duration::from_secs(3);
	let mut startup_checked = Instant::now() - Duration::from_secs(1);
	while state.running.load(Ordering::Relaxed) {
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
		while let Some((info, _)) =
			system.poll_next_event_with_pose(TrackingUniverseOrigin::Standing)
		{
			if let Event::Quit(_) = info.event {
				state.quit_requested.store(true, Ordering::Relaxed);
				system.acknowledge_quit_exiting();
				return;
			}
		}
		let poses = system.device_to_absolute_tracking_pose(TrackingUniverseOrigin::Standing, 0.0);
		let role = match state.left.load(Ordering::Relaxed) {
			true => TrackedControllerRole::LeftHand,
			false => TrackedControllerRole::RightHand,
		};
		let hand = system.tracked_device_index_for_controller_role(role);
		let head = &poses[tracked_device_index::HMD.0 as usize];
		if head.pose_is_valid() {
			head_seen = Instant::now();
		} else if head_seen.elapsed() > DEAD_AFTER {
			tracing::info!("headset not tracked for {DEAD_AFTER:?}; reconnecting to SteamVR");
			return;
		}
		near = match hand.map(|i| &poses[i.0 as usize]) {
			Some(hand) if hand.pose_is_valid() && head.pose_is_valid() => next_near(
				near,
				state.distance(),
				distance(
					head.device_to_absolute_tracking(),
					hand.device_to_absolute_tracking(),
				),
			),
			_ => false,
		};
		state.near.store(near, Ordering::Relaxed);
		if !state.panel.visible() {
			std::thread::park_timeout(Duration::from_millis(50));
		}
	}
}

/// Distance between the translation parts of two 3x4 pose matrices.
fn distance(a: &[[f32; 4]; 3], b: &[[f32; 4]; 3]) -> f32 {
	(0..3)
		.map(|i| (a[i][3] - b[i][3]).powi(2))
		.sum::<f32>()
		.sqrt()
}

fn next_near(was_near: bool, trigger: f32, distance: f32) -> bool {
	distance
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
