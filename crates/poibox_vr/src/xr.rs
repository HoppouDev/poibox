//! Controller tracking through OpenXR for xrizer, which only creates OpenVR
//! controllers for apps that run a compositor frame loop.
use anyhow::{Context, ensure};
use openxr as xr;

pub(super) struct Tracker {
	// Fields drop in order: spaces and session before the instance.
	running: bool,
	hands: [xr::Space; 2],
	view: xr::Space,
	stage: xr::Space,
	set: xr::ActionSet,
	session: xr::Session<xr::headless::Headless>,
	instance: xr::Instance,
	_entry: xr::Entry,
}

impl Tracker {
	pub fn new() -> anyhow::Result<Self> {
		// SAFETY: the loader is the standard Khronos OpenXR loader.
		let entry = unsafe { xr::Entry::load_from("libopenxr_loader.so.1".as_ref()) }
			.context("OpenXR loader not found")?;
		let available = entry.enumerate_extensions()?;
		ensure!(
			available.mnd_headless && available.khr_convert_timespec_time,
			"OpenXR runtime lacks headless sessions"
		);
		let mut extensions = xr::ExtensionSet::default();
		extensions.mnd_headless = true;
		extensions.khr_convert_timespec_time = true;
		let instance = entry.create_instance(
			&xr::ApplicationInfo {
				application_name: "poibox",
				..Default::default()
			},
			&extensions,
			&[],
		)?;
		let system = instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)?;
		// SAFETY: headless sessions take no graphics bindings.
		let (session, _, _) = unsafe {
			instance.create_session::<xr::headless::Headless>(
				system,
				&xr::headless::SessionCreateInfo {},
			)
		}?;
		let paths = [
			instance.string_to_path("/user/hand/left")?,
			instance.string_to_path("/user/hand/right")?,
		];
		let set = instance.create_action_set("poibox", "poibox", 0)?;
		let grip = set.create_action::<xr::Posef>("grip", "Grip", &paths)?;
		instance.suggest_interaction_profile_bindings(
			instance.string_to_path("/interaction_profiles/khr/simple_controller")?,
			&[
				xr::Binding::new(
					&grip,
					instance.string_to_path("/user/hand/left/input/grip/pose")?,
				),
				xr::Binding::new(
					&grip,
					instance.string_to_path("/user/hand/right/input/grip/pose")?,
				),
			],
		)?;
		session.attach_action_sets(&[&set])?;
		let hands = [
			grip.create_space(&session, paths[0], xr::Posef::IDENTITY)?,
			grip.create_space(&session, paths[1], xr::Posef::IDENTITY)?,
		];
		let view =
			session.create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;
		let stage =
			session.create_reference_space(xr::ReferenceSpaceType::STAGE, xr::Posef::IDENTITY)?;
		Ok(Self {
			running: false,
			hands,
			view,
			stage,
			set,
			session,
			instance,
			_entry: entry,
		})
	}

	/// Headset-to-controller distance in metres, while both are positionally tracked.
	pub fn distance(&mut self, left: bool) -> anyhow::Result<Option<f32>> {
		let mut buffer = xr::EventDataBuffer::new();
		while let Some(event) = self.instance.poll_event(&mut buffer)? {
			if let xr::Event::SessionStateChanged(change) = event {
				match change.state() {
					xr::SessionState::READY => {
						self.session
							.begin(xr::ViewConfigurationType::PRIMARY_STEREO)?;
						self.running = true;
					}
					xr::SessionState::STOPPING => {
						self.running = false;
						self.session.end()?;
					}
					xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
						anyhow::bail!("OpenXR session ended")
					}
					_ => {}
				}
			}
		}
		if !self.running {
			return Ok(None);
		}
		// Unfocused sessions report inactive actions; that reads as no controller.
		self.session
			.sync_actions(&[xr::ActiveActionSet::new(&self.set)])?;
		let time = self.instance.now()?;
		let tracked =
			xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::POSITION_TRACKED;
		let head = self.view.locate(&self.stage, time)?;
		let hand = self.hands[usize::from(!left)].locate(&self.stage, time)?;
		if !head.location_flags.contains(tracked) || !hand.location_flags.contains(tracked) {
			return Ok(None);
		}
		let (a, b) = (head.pose.position, hand.pose.position);
		Ok(Some(
			((a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)).sqrt(),
		))
	}
}

#[test]
#[ignore = "needs a running WiVRn/Monado runtime with both controllers tracked"]
fn tracks_both_controllers_through_a_headless_session() {
	let mut tracker = Tracker::new().unwrap();
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
	let mut measured = [None, None];
	while measured.contains(&None) && std::time::Instant::now() < deadline {
		for (slot, left) in measured.iter_mut().zip([true, false]) {
			*slot = slot.or(tracker.distance(left).unwrap());
		}
		std::thread::sleep(std::time::Duration::from_millis(50));
	}
	assert!(
		measured
			.iter()
			.all(|d| d.is_some_and(|d| d.is_finite() && d < 5.0)),
		"{measured:?}"
	);
}
