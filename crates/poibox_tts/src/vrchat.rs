//! A dedicated virtual recording device for synthesized voice.

use anyhow::Context;

/// Keeps the virtual recording device available, including between listening runs.
pub struct VrchatOutput {
	output_name: String,
	#[cfg(target_os = "linux")]
	modules: Vec<u32>,
}

impl VrchatOutput {
	pub fn output_name(&self) -> &str {
		&self.output_name
	}

	/// Reuses or creates the persistent virtual device, and installs a PipeWire
	/// fragment so it exists from login. Wine lists devices only when a game
	/// starts, so a device created later is invisible to an already running VRChat.
	#[cfg(target_os = "linux")]
	pub fn new() -> anyhow::Result<Self> {
		anyhow::ensure!(
			cpal::default_host().id() == cpal::HostId::PipeWire,
			"Direct VRChat audio output requires PipeWire. Disable direct output to select a playback device manually."
		);
		let output = Self {
			output_name: PLAYBACK_NAME.into(),
			modules: Vec::new(),
		};
		// Older versions named the device per process and leaked it when killed.
		for (id, args) in modules()? {
			if let Some(pid) = legacy_owner(&args)
				&& !std::path::Path::new(&format!("/proc/{pid}")).exists()
			{
				// A remap source may already be gone with its sink.
				let _ = pactl(&["unload-module", &id]);
			}
		}
		// Each node separately: reloading a surviving sink would duplicate it.
		for (args, (kind, name)) in MODULES
			.into_iter()
			.zip([("sinks", SINK), ("sources", SOURCE)])
		{
			if !pactl(&["list", "short", kind])?
				.lines()
				.any(|line| line.split('\t').nth(1) == Some(name))
			{
				pactl(&[&["load-module"], args].concat())?;
			}
		}
		if let Some(path) = login_config()
			&& let Err(error) = std::fs::create_dir_all(path.parent().unwrap())
				.and_then(|()| std::fs::write(&path, login_config_text()))
		{
			tracing::warn!(%error, "could not keep the poibox recording device after login");
		}
		// PipeWire publishes the new nodes asynchronously after loading the modules.
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
		while !crate::output_devices().contains(&output.output_name) {
			anyhow::ensure!(
				std::time::Instant::now() < deadline,
				"poibox virtual output did not appear"
			);
			std::thread::sleep(std::time::Duration::from_millis(25));
		}
		Ok(output)
	}

	/// Removes the persistent virtual device and its login fragment.
	#[cfg(target_os = "linux")]
	pub fn remove() -> anyhow::Result<()> {
		if let Some(path) = login_config() {
			match std::fs::remove_file(path) {
				Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
				_ => {}
			}
		}
		let mut ours: Vec<_> = modules()?
			.into_iter()
			.filter(|(_, args)| args.contains("poibox_vrchat") && legacy_owner(args).is_none())
			.collect();
		// Unload the recording device before the sink it reads from.
		ours.sort_by_key(|(_, args)| !args.contains("master="));
		for (id, _) in ours {
			pactl(&["unload-module", &id])?;
		}
		Ok(())
	}

	#[cfg(not(target_os = "linux"))]
	pub fn remove() -> anyhow::Result<()> {
		Ok(())
	}

	#[cfg(windows)]
	pub fn new() -> anyhow::Result<Self> {
		let output_name = crate::output_devices()
			.into_iter()
			.find(|name| name.eq_ignore_ascii_case("CABLE Input (VB-Audio Virtual Cable)"))
			.context("VB-CABLE was not found. Install VB-CABLE, restart poibox, and select CABLE Output as the VRChat recording device. Alternatively, disable direct output and select a playback device.")?;
		Ok(Self { output_name })
	}

	#[cfg(not(any(target_os = "linux", windows)))]
	pub fn new() -> anyhow::Result<Self> {
		anyhow::bail!(
			"Direct VRChat audio output is supported on Linux with PipeWire and Windows with VB-CABLE."
		)
	}
}

#[cfg(target_os = "linux")]
const SINK: &str = "poibox_vrchat";
#[cfg(target_os = "linux")]
const SOURCE: &str = "poibox_vrchat_mic";
#[cfg(target_os = "linux")]
const PLAYBACK_NAME: &str = "poibox Playback Device";
/// `load-module` arguments, shared by pactl and the login fragment.
#[cfg(target_os = "linux")]
const MODULES: [&[&str]; 2] = [
	&[
		"module-null-sink",
		"sink_name=poibox_vrchat",
		"sink_properties='device.description=\"poibox Playback Device\" priority.session=0'",
		"rate=48000",
		"channels=1",
		"channel_map=mono",
	],
	&[
		"module-remap-source",
		"master=poibox_vrchat.monitor",
		"source_name=poibox_vrchat_mic",
		"source_properties='device.description=\"poibox Recording Device\" priority.session=0'",
		"channels=1",
		"channel_map=mono",
	],
];

#[cfg(target_os = "linux")]
fn modules() -> anyhow::Result<Vec<(String, String)>> {
	Ok(pactl(&["list", "short", "modules"])?
		.lines()
		.filter_map(|line| {
			let mut fields = line.split('\t');
			let id = fields.next()?.to_owned();
			Some((id, fields.nth(1).unwrap_or_default().to_owned()))
		})
		.collect())
}

/// The process ID in an older per-process module's `poibox_vrchat_<pid>` name.
#[cfg(target_os = "linux")]
fn legacy_owner(args: &str) -> Option<u32> {
	let (_, rest) = args.split_once("poibox_vrchat_")?;
	let digits = rest
		.find(|c: char| !c.is_ascii_digit())
		.unwrap_or(rest.len());
	rest[..digits].parse().ok()
}

#[test]
#[cfg(target_os = "linux")]
fn recognizes_only_legacy_per_process_modules() {
	assert_eq!(
		legacy_owner("sink_name=poibox_vrchat_61322 rate=48000"),
		Some(61322)
	);
	assert_eq!(
		legacy_owner("master=poibox_vrchat_702923.monitor source_name=poibox_vrchat_702923_mic"),
		Some(702923)
	);
	for args in MODULES {
		assert_eq!(legacy_owner(&args.join(" ")), None);
	}
}

#[cfg(target_os = "linux")]
fn login_config() -> Option<std::path::PathBuf> {
	Some(dirs::config_dir()?.join("pipewire/pipewire-pulse.conf.d/poibox.conf"))
}

#[cfg(target_os = "linux")]
fn login_config_text() -> String {
	let commands: String = MODULES
		.iter()
		.map(|args| {
			let args = args.join(" ").replace('"', "\\\"");
			format!("    {{ cmd = \"load-module\" args = \"{args}\" flags = [ \"nofail\" ] }}\n")
		})
		.collect();
	format!(
		"# Created by poibox for its VRChat recording device. Disable direct VRChat output in poibox to remove.\npulse.cmd = [\n{commands}]\n"
	)
}

#[cfg(target_os = "linux")]
fn pactl(args: &[&str]) -> anyhow::Result<String> {
	let result = std::process::Command::new("pactl")
		.args(args)
		.output()
		.context("Could not run pactl. Install libpulse (Arch) or pulseaudio-utils (Debian/Ubuntu) for direct VRChat audio output.")?;
	anyhow::ensure!(
		result.status.success(),
		"Could not configure the poibox recording device: {}",
		String::from_utf8_lossy(&result.stderr).trim()
	);
	Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

#[cfg(target_os = "linux")]
impl Drop for VrchatOutput {
	fn drop(&mut self) {
		for id in self.modules.iter().rev() {
			if let Err(error) = pactl(&["unload-module", &id.to_string()]) {
				tracing::warn!(%error, "could not remove poibox audio module");
			}
		}
	}
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs PipeWire, pipewire-pulse and pactl; creates a temporary virtual recording device"]
fn creates_and_removes_virtual_recording_device() {
	use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
	use std::sync::{
		Arc, Mutex,
		atomic::{AtomicBool, Ordering},
	};

	let _lock = ROUTING_TEST_LOCK.lock().unwrap();
	let default_source = pactl(&["get-default-source"]).unwrap();
	let default_sink = pactl(&["get-default-sink"]).unwrap();
	// Leave a device the user already set up in place.
	let existed = login_config().unwrap().exists();
	let route = VrchatOutput::new().unwrap();
	let again = VrchatOutput::new().unwrap();
	assert!(crate::output_devices().contains(&route.output_name));
	assert_eq!(pactl(&["get-default-source"]).unwrap(), default_source);
	assert_eq!(pactl(&["get-default-sink"]).unwrap(), default_sink);
	let source = SOURCE;
	let listed = pactl(&["list", "short", "modules"]).unwrap();
	assert_eq!(
		listed.matches("poibox_vrchat_mic").count(),
		1,
		"reuse must not duplicate"
	);
	assert!(login_config().unwrap().exists());
	assert!(
		pactl(&["list", "short", "sources"])
			.unwrap()
			.contains(source)
	);
	let host = cpal::default_host();
	let input = host
		.device_by_id(&cpal::DeviceId::new(cpal::HostId::PipeWire, source))
		.unwrap();
	let received = Arc::new(AtomicBool::new(false));
	let signal = received.clone();
	let capture = input
		.build_input_stream(
			input.default_input_config().unwrap().config(),
			move |data: &[f32], _| {
				if data.iter().any(|s| s.abs() > 0.005) {
					signal.store(true, Ordering::Relaxed);
				}
			},
			|e| eprintln!("virtual recording device capture: {e}"),
			None,
		)
		.unwrap();
	capture.play().unwrap();
	let output = host
		.output_devices()
		.unwrap()
		.find(|d| {
			d.description()
				.is_ok_and(|description| description.name() == route.output_name)
		})
		.unwrap();
	let config = output.default_output_config().unwrap().config();
	// A quiet tone goes only to our private virtual recording device, never to playback devices.
	let queue = (0..config.sample_rate)
		.map(|i| {
			0.025 * (i as f32 * 440.0 * std::f32::consts::TAU / config.sample_rate as f32).sin()
		})
		.collect();
	let playback = crate::build::<f32>(
		&output,
		&config,
		Arc::new(Mutex::new(queue)),
		Arc::new(AtomicBool::new(false)),
	)
	.unwrap();
	playback.play().unwrap();
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
	while !received.load(Ordering::Relaxed) {
		assert!(
			std::time::Instant::now() < deadline,
			"audio did not reach the virtual recording device"
		);
		std::thread::sleep(std::time::Duration::from_millis(10));
	}
	drop((playback, capture, route, again));
	let sources = || pactl(&["list", "short", "sources"]).unwrap();
	assert!(sources().contains(source), "the device outlives the app");
	if !existed {
		VrchatOutput::remove().unwrap();
		assert!(!sources().contains(source));
		assert!(!login_config().unwrap().exists());
	}
	assert_eq!(pactl(&["get-default-source"]).unwrap(), default_source);
	assert_eq!(pactl(&["get-default-sink"]).unwrap(), default_sink);
}

#[cfg(all(test, target_os = "linux"))]
static ROUTING_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs PipeWire, pactl and downloaded Kokoro; uses only private virtual outputs"]
fn monitors_voice_while_sending_to_vrchat() {
	use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
	use std::sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	};

	let _lock = ROUTING_TEST_LOCK.lock().unwrap();
	let route = VrchatOutput::new().unwrap();
	let sink = format!("poibox_monitor_test_{}", std::process::id());
	let mut monitor = VrchatOutput {
		output_name: "poibox Test Monitor".into(),
		modules: Vec::new(),
	};
	let id = pactl(&[
		"load-module", "module-null-sink", &format!("sink_name={sink}"),
		"sink_properties='device.description=\"poibox Test Monitor\" priority.session=0 node.rate=1/44100'",
		"rate=44100", "channels=2", "channel_map=front-left,front-right",
	]).unwrap();
	monitor.modules.push(id.parse().unwrap());
	let host = cpal::default_host();
	let monitor_config = host
		.device_by_id(&cpal::DeviceId::new(cpal::HostId::PipeWire, &sink))
		.unwrap()
		.default_output_config()
		.unwrap();
	assert_eq!(monitor_config.sample_rate(), 44100);
	assert_eq!(monitor_config.channels(), 2);
	let mut captures = Vec::new();
	let mut received = Vec::new();
	for source in [SOURCE.to_owned(), sink] {
		let device = host
			.device_by_id(&cpal::DeviceId::new(cpal::HostId::PipeWire, source))
			.unwrap();
		let signal = Arc::new(AtomicBool::new(false));
		let captured = signal.clone();
		let capture = device
			.build_input_stream(
				device.default_input_config().unwrap().config(),
				move |data: &[f32], _| {
					if data.iter().any(|s| s.abs() > 0.005) {
						captured.store(true, Ordering::Relaxed);
					}
				},
				|e| eprintln!("monitor test capture: {e}"),
				None,
			)
			.unwrap();
		capture.play().unwrap();
		captures.push(capture);
		received.push(signal);
	}
	let provider = std::env::var("POIBOX_TEST_PROVIDER").unwrap_or_else(|_| "cpu".into());
	let mut paths = poibox_setup::Paths::new(poibox_setup::data_dir().unwrap());
	paths.gpu = !provider.starts_with("cpu");
	let playback = crate::Playback::start(
		&paths.voice(),
		&paths.espeak(),
		route.output_name(),
		Some(monitor.output_name()),
		&provider,
		crate::DEFAULT_VOICE,
		|_| {},
	)
	.unwrap();
	assert_eq!(playback._streams.len(), 2);
	playback.say("The quick brown fox jumps over the lazy dog.");
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
	while !received.iter().all(|signal| signal.load(Ordering::Relaxed)) {
		assert!(
			std::time::Instant::now() < deadline,
			"speech did not reach both outputs"
		);
		std::thread::sleep(std::time::Duration::from_millis(10));
	}
	drop((playback, captures));
}

#[test]
#[cfg(target_os = "linux")]
fn checked_node_names_match_the_loaded_modules() {
	assert!(MODULES[0].contains(&format!("sink_name={SINK}").as_str()));
	assert!(MODULES[1].contains(&format!("source_name={SOURCE}").as_str()));
	assert!(MODULES[1].contains(&format!("master={SINK}.monitor").as_str()));
}
