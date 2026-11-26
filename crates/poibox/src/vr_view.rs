//! Jarvis's VR view: installs or removes the `jarvis_vr_capture` OpenXR layer (Linux).

/// The layer library shipped beside the executable: next to it in a Cargo build,
/// in `../lib` in the AppImage.
fn library() -> Option<std::path::PathBuf> {
	let exe = std::env::current_exe().ok()?;
	let dir = exe.parent()?;
	[
		dir.join("libjarvis_vr_capture.so"),
		dir.join("../lib/libjarvis_vr_capture.so"),
	]
	.into_iter()
	.find(|path| path.is_file())
}

/// Installs the layer (refreshing the copy VR apps load) or removes it.
pub fn apply(enabled: bool) -> Result<(), String> {
	if !enabled {
		return jarvis::vr_capture::uninstall()
			.map_err(|e| format!("Could not remove the VR view layer: {e}"));
	}
	let library = library().ok_or("The VR view layer is missing from this build.")?;
	jarvis::vr_capture::install(&library)
		.map_err(|e| format!("Could not install the VR view layer: {e}"))
}
