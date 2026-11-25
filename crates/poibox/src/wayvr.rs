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
		.arg("floating")
		.arg(icon()?)
		.args(["--name", "poibox"])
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

/// The app icon at a lasting path: an AppImage's own files vanish once the launching
/// copy exits, and WayVR keeps showing the icon for the panel's lifetime.
fn icon() -> anyhow::Result<std::path::PathBuf> {
	const SVG: &[u8] = include_bytes!("../../../packaging/linux/io.github.HoppouDev.poibox.svg");
	let path = poibox_setup::data_dir()
		.context("No data folder available")?
		.join("poibox.svg");
	if std::fs::read(&path).ok().as_deref() != Some(SVG) {
		std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
		std::fs::write(&path, SVG)?;
	}
	Ok(path)
}

/// Helper mode: print the clipboard of the display in `WAYLAND_DISPLAY`, then exit.
pub const PRINT_CLIPBOARD: &str = "--print-clipboard";

pub fn print_clipboard() -> anyhow::Result<()> {
	use std::io::Write;
	let text = arboard::Clipboard::new()?.get_text()?;
	std::io::stdout().write_all(text.as_bytes())?;
	Ok(())
}

/// The desktop clipboard's text. WayVR runs apps on its own nested display, which
/// cannot see it, so a helper copy of poibox reads it on WayVR's parent display.
pub fn desktop_clipboard() -> anyhow::Result<String> {
	let runtime = std::path::PathBuf::from(
		std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?,
	);
	let pid = std::fs::read_to_string(runtime.join("wayvr.pid")).context("WayVR is not running")?;
	let environment = std::fs::read(format!("/proc/{}/environ", pid.trim()))
		.context("Could not read WayVR's environment")?;
	let desktop = desktop_display(&environment).context("WayVR has no parent Wayland display")?;
	let launcher = std::env::var_os("POIBOX_LAUNCHER")
		.map(std::path::PathBuf::from)
		.map(Ok)
		.unwrap_or_else(std::env::current_exe)?;
	let output = std::process::Command::new(launcher)
		.arg(PRINT_CLIPBOARD)
		.env("WAYLAND_DISPLAY", desktop)
		.output()
		.context("Could not start the clipboard helper")?;
	ensure!(
		output.status.success(),
		"{}",
		String::from_utf8_lossy(&output.stderr).trim()
	);
	Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `WAYLAND_DISPLAY` from a NUL-separated environment block.
fn desktop_display(environment: &[u8]) -> Option<String> {
	environment
		.split(|&byte| byte == 0)
		.find_map(|entry| entry.strip_prefix(b"WAYLAND_DISPLAY="))
		.filter(|value| !value.is_empty())
		.map(|value| String::from_utf8_lossy(value).into_owned())
}

#[test]
fn finds_the_wayland_display_in_an_environment_block() {
	assert_eq!(
		desktop_display(b"HOME=/h\0WAYLAND_DISPLAY=wayland-1\0DISPLAY=:0\0"),
		Some("wayland-1".into())
	);
	assert_eq!(desktop_display(b"WAYLAND_DISPLAY=\0"), None);
	assert_eq!(desktop_display(b"DISPLAY=:0"), None);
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
