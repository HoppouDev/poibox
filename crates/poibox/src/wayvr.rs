//! Reopening poibox as a WayVR panel (Linux only): WayVR runs Wayland apps inside VR.

use std::sync::OnceLock;

use anyhow::{Context, ensure};

/// Whether this process is running inside WayVR, which sets this for apps it launches.
pub fn inside() -> bool {
	std::env::var_os("WAYVR_DISPLAY_AUTH").is_some()
}

/// Whether WayVR's control tool is installed; checked once.
pub fn available() -> bool {
	static FOUND: OnceLock<bool> = OnceLock::new();
	*FOUND.get_or_init(|| {
		std::env::var_os("PATH").is_some_and(|path| {
			std::env::split_paths(&path).any(|dir| dir.join("wayvrctl").is_file())
		})
	})
}

/// Starts poibox as a floating WayVR panel at the desktop window's size.
pub fn launch() -> anyhow::Result<()> {
	// The AppImage wrapper names itself; otherwise this executable.
	let launcher = std::env::var_os("POIBOX_LAUNCHER")
		.map(std::path::PathBuf::from)
		.map(Ok)
		.unwrap_or_else(std::env::current_exe)?;
	let output = std::process::Command::new("wayvrctl")
		.arg("process-launch")
		.arg(&launcher)
		.arg(format!(
			"{}x{}",
			crate::WINDOW_SIZE[0],
			crate::WINDOW_SIZE[1]
		))
		.args(["floating", "--name", "poibox"])
		.output()
		.context("Could not run wayvrctl")?;
	// wayvrctl exits 0 even when the launch fails; success prints the new process handle.
	ensure!(
		launched(&String::from_utf8_lossy(&output.stdout)),
		"WayVR could not start poibox. Is WayVR running?\n{}",
		String::from_utf8_lossy(&output.stderr).trim()
	);
	Ok(())
}

fn launched(stdout: &str) -> bool {
	stdout.trim_start().starts_with("{\"user\"")
}

#[test]
fn recognizes_only_a_returned_process_handle() {
	assert!(launched("{\"user\":4294967298}\n"));
	assert!(!launched(""));
	assert!(!launched("[]"));
}
