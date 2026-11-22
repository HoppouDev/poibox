//! Cooperative process scheduling; never changes another application's priority.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuPriority {
	Idle,
	#[default]
	Low,
	Normal,
}

impl GpuPriority {
	pub const ALL: [Self; 3] = [Self::Idle, Self::Low, Self::Normal];

	pub fn batch_size(self) -> u32 {
		match self {
			Self::Idle => 1,
			Self::Low => 4,
			Self::Normal => 16,
		}
	}

	#[cfg(windows)]
	pub fn label(self) -> &'static str {
		match self {
			Self::Idle => "Idle · most considerate",
			Self::Low => "Below normal",
			Self::Normal => "Normal",
		}
	}
}

pub fn apply(niceness: i32, gpu: GpuPriority) -> anyhow::Result<()> {
	anyhow::ensure!(
		(0..=19).contains(&niceness),
		"CPU niceness must be between 0 and 19"
	);
	#[cfg(target_os = "linux")]
	{
		let _ = gpu;
		// Linux niceness is per-thread, including UI/runtime threads already created by eframe.
		for task in std::fs::read_dir("/proc/self/task")? {
			let id: u32 = task?.file_name().to_string_lossy().parse()?;
			// SAFETY: setpriority takes scalar arguments and only targets this process's threads.
			if unsafe { libc::setpriority(libc::PRIO_PROCESS, id, niceness) } != 0 {
				let error = std::io::Error::last_os_error();
				if error.raw_os_error() != Some(libc::ESRCH) {
					return Err(error.into());
				}
			}
		}
	}
	#[cfg(windows)]
	{
		use std::ffi::c_void;
		#[link(name = "kernel32")]
		unsafe extern "system" {
			fn GetCurrentProcess() -> *mut c_void;
			fn SetPriorityClass(process: *mut c_void, class: u32) -> i32;
		}
		#[link(name = "gdi32")]
		unsafe extern "system" {
			fn D3DKMTSetProcessSchedulingPriorityClass(process: *mut c_void, class: u32) -> i32;
		}
		let class = if niceness >= 15 {
			0x40
		} else if niceness > 0 {
			0x4000
		} else {
			0x20
		};
		let gpu_class = match gpu {
			GpuPriority::Idle => 0,
			GpuPriority::Low => 1,
			GpuPriority::Normal => 2,
		};
		// SAFETY: the pseudo handle is valid for this process; classes are documented non-realtime values.
		unsafe {
			let process = GetCurrentProcess();
			if SetPriorityClass(process, class) == 0 {
				return Err(std::io::Error::last_os_error().into());
			}
			let status = D3DKMTSetProcessSchedulingPriorityClass(process, gpu_class);
			anyhow::ensure!(
				status >= 0,
				"Windows rejected GPU priority (status {status:#x})"
			);
		}
	}
	Ok(())
}

#[test]
fn friendly_default_limits_gpu_batches() {
	assert_eq!(GpuPriority::default(), GpuPriority::Low);
	assert_eq!(GpuPriority::Low.batch_size(), 4);
	assert_eq!(GpuPriority::Idle.batch_size(), 1);
	assert_eq!(GpuPriority::Normal.batch_size(), 16);
	assert!(apply(-1, GpuPriority::Idle).is_err());
	assert!(apply(20, GpuPriority::Idle).is_err());
}

#[test]
#[cfg(target_os = "linux")]
fn background_niceness_covers_existing_and_new_threads() {
	const CHILD: &str = "POIBOX_NICENESS_TEST_CHILD";
	if std::env::var_os(CHILD).is_none() {
		let status = std::process::Command::new(std::env::current_exe().unwrap())
			.args([
				"--exact",
				"scheduling::background_niceness_covers_existing_and_new_threads",
			])
			.env(CHILD, "1")
			.status()
			.unwrap();
		assert!(status.success());
		return;
	}
	apply(19, GpuPriority::Idle).unwrap();
	for task in std::fs::read_dir("/proc/self/task").unwrap() {
		let id: u32 = task.unwrap().file_name().to_string_lossy().parse().unwrap();
		// SAFETY: querying scalar priorities of this disposable test process's threads.
		assert_eq!(unsafe { libc::getpriority(libc::PRIO_PROCESS, id) }, 19);
	}
	std::thread::spawn(|| {
		// SAFETY: zero queries the calling thread's inherited priority.
		assert_eq!(unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }, 19);
	})
	.join()
	.unwrap();
}
