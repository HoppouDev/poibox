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

	#[cfg(target_os = "linux")]
	pub fn new() -> anyhow::Result<Self> {
		anyhow::ensure!(
			cpal::default_host().id() == cpal::HostId::PipeWire,
			"Direct VRChat audio output requires PipeWire. Disable direct output to select a playback device manually."
		);
		let sink = format!("poibox_vrchat_{}", std::process::id());
		let mut output = Self {
			output_name: format!("poibox Playback Device ({})", std::process::id()),
			modules: Vec::new(),
		};
		let module = pactl(&[
			"load-module",
			"module-null-sink",
			&format!("sink_name={sink}"),
			&format!(
				"sink_properties='device.description=\"{}\" priority.session=0'",
				output.output_name
			),
			"rate=48000",
			"channels=1",
			"channel_map=mono",
		])?;
		output
			.modules
			.push(module.parse().context("invalid virtual sink module ID")?);
		let module = pactl(&[
			"load-module",
			"module-remap-source",
			&format!("master={sink}.monitor"),
			&format!("source_name={sink}_mic"),
			"source_properties='device.description=\"poibox Recording Device\" priority.session=0'",
			"channels=1",
			"channel_map=mono",
		])?;
		output.modules.push(
			module
				.parse()
				.context("invalid virtual recording device module ID")?,
		);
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
	let route = VrchatOutput::new().unwrap();
	assert!(crate::output_devices().contains(&route.output_name));
	assert_eq!(pactl(&["get-default-source"]).unwrap(), default_source);
	assert_eq!(pactl(&["get-default-sink"]).unwrap(), default_sink);
	let source = format!("poibox_vrchat_{}_mic", std::process::id());
	assert!(
		pactl(&["list", "short", "sources"])
			.unwrap()
			.contains(&source)
	);
	let host = cpal::default_host();
	let input = host
		.device_by_id(&cpal::DeviceId::new(cpal::HostId::PipeWire, &source))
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
	let playback = crate::build::<f32>(&output, &config, Arc::new(Mutex::new(queue))).unwrap();
	playback.play().unwrap();
	let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
	while !received.load(Ordering::Relaxed) {
		assert!(
			std::time::Instant::now() < deadline,
			"audio did not reach the virtual recording device"
		);
		std::thread::sleep(std::time::Duration::from_millis(10));
	}
	drop((playback, capture));
	drop(route);
	assert!(
		!pactl(&["list", "short", "sources"])
			.unwrap()
			.contains(&source)
	);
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
	for source in [format!("poibox_vrchat_{}_mic", std::process::id()), sink] {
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
