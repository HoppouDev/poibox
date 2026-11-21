//! One explicitly selected compute adapter for recognition, VAD and synthesis.

use std::io::Write;

use serde::{Deserialize, Deserializer, Serialize};

use crate::scheduling::GpuPriority;

pub const GPU_SUPPORTED: bool = cfg!(feature = "gpu");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Device {
	#[default]
	Cpu,
	Gpu(u32),
}

impl Device {
	pub fn is_gpu(self) -> bool {
		matches!(self, Self::Gpu(_))
	}

	pub fn label(self) -> String {
		match self {
			Self::Cpu => "CPU".into(),
			Self::Gpu(index) => {
				format!("GPU {} · WebGPU adapter {}", index.saturating_add(1), index)
			}
		}
	}
}

pub fn deserialize_device<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Device, D::Error> {
	#[derive(Deserialize)]
	#[serde(untagged)]
	enum Saved {
		Device(Device),
		Legacy(bool),
	}
	Ok(match Saved::deserialize(deserializer)? {
		Saved::Device(device) => device,
		Saved::Legacy(true) => Device::Gpu(0),
		Saved::Legacy(false) => Device::Cpu,
	})
}

pub fn devices() -> anyhow::Result<Vec<Device>> {
	let mut devices = vec![Device::Cpu];
	#[cfg(feature = "gpu")]
	{
		initialize_gpu()?;
		unsafe extern "C" {
			fn PoiboxWebGpuDeviceCount() -> i32;
		}
		// SAFETY: the native context is immutable after its thread-safe initialization.
		let count = unsafe { PoiboxWebGpuDeviceCount() };
		anyhow::ensure!(
			(0..=64).contains(&count),
			"Could not enumerate WebGPU adapters"
		);
		devices.extend((0..count as u32).map(Device::Gpu));
	}
	#[cfg(not(feature = "gpu"))]
	let _ = &mut devices;
	Ok(devices)
}

/// The plugin keeps one default Dawn context alive across model reloads.
pub fn restart_needed(
	initialized: Option<(Device, GpuPriority)>,
	device: Device,
	priority: GpuPriority,
) -> bool {
	device.is_gpu() && initialized.is_some_and(|profile| profile != (device, priority))
}

pub struct Provider {
	pub name: String,
	// sherpa reads this file while constructing each model, including on Windows.
	_config: tempfile::NamedTempFile,
}

pub fn provider(device: Device, priority: GpuPriority) -> anyhow::Result<Provider> {
	if let Device::Gpu(index) = device {
		anyhow::ensure!(
			devices()?.contains(&device),
			"GPU adapter {index} is unavailable. Select another compute device."
		);
	}
	let mut file = tempfile::Builder::new()
		.prefix("poibox-compute-")
		.tempfile()?;
	// Sleeping inference workers leave CPU time for VRChat instead of busy-spinning.
	writeln!(file, "SessionConfig.session.intra_op.allow_spinning=0")?;
	writeln!(file, "SessionConfig.session.inter_op.allow_spinning=0")?;
	if let Device::Gpu(index) = device {
		writeln!(
			file,
			"SessionConfig.ep.webgpuexecutionprovider.adapterIndex={index}"
		)?;
		writeln!(
			file,
			"SessionConfig.ep.webgpuexecutionprovider.maxNumPendingDispatches={}",
			priority.batch_size()
		)?;
	}
	file.flush()?;
	let name = format!(
		"{}:{}",
		if device.is_gpu() { "webgpu" } else { "cpu" },
		file.path().display()
	);
	Ok(Provider {
		name,
		_config: file,
	})
}

#[cfg(feature = "gpu")]
fn initialize_gpu() -> anyhow::Result<()> {
	use std::ffi::{CStr, c_char};
	unsafe extern "C" {
		fn PoiboxInitWebGpu() -> *const c_char;
	}
	// SAFETY: null means success; otherwise the thread-local error lives until the next call.
	let error = unsafe { PoiboxInitWebGpu() };
	if !error.is_null() {
		// SAFETY: the native function returned a valid, null-terminated error string.
		let error = unsafe { CStr::from_ptr(error) }.to_string_lossy();
		anyhow::bail!("GPU initialization failed: {error}. Select CPU in Compute to continue.");
	}
	Ok(())
}

#[test]
fn cpu_profile_disables_spin_and_lives_until_models_are_loaded() {
	let profile = provider(Device::Cpu, GpuPriority::Idle).unwrap();
	let (_, path) = profile.name.split_once(':').unwrap();
	let path = std::path::PathBuf::from(path);
	let text = std::fs::read_to_string(&path).unwrap();
	assert!(text.contains("session.intra_op.allow_spinning=0"));
	assert!(!text.contains("adapterIndex"));
	drop(profile);
	assert!(!path.exists());
	#[cfg(not(feature = "gpu"))]
	assert!(provider(Device::Gpu(0), GpuPriority::Idle).is_err());
}

#[test]
#[cfg(feature = "gpu")]
#[ignore = "needs the native WebGPU plugin and compatible GPUs; no audio or models"]
fn enumerates_gpu_adapters_and_creates_distinct_profiles() {
	let devices = devices().unwrap();
	assert!(devices.len() > 1);
	for device in devices.into_iter().filter(|device| device.is_gpu()) {
		let profile = provider(device, GpuPriority::Idle).unwrap();
		let text = std::fs::read_to_string(profile.name.split_once(':').unwrap().1).unwrap();
		let Device::Gpu(index) = device else {
			unreachable!()
		};
		assert!(text.contains(&format!("adapterIndex={index}")));
		assert!(text.contains("maxNumPendingDispatches=1"));
	}
}

#[test]
fn gpu_context_settings_stay_fixed_after_first_use() {
	let old = Some((Device::Gpu(0), GpuPriority::Idle));
	assert!(!restart_needed(None, Device::Gpu(1), GpuPriority::Normal));
	assert!(!restart_needed(old, Device::Cpu, GpuPriority::Normal));
	assert!(!restart_needed(old, Device::Gpu(0), GpuPriority::Idle));
	assert!(restart_needed(old, Device::Gpu(1), GpuPriority::Idle));
	assert!(restart_needed(old, Device::Gpu(0), GpuPriority::Normal));
}
