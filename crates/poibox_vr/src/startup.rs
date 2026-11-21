//! Persistent registration; OpenVR calls run only on the existing tracking worker.

use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, ensure};
use openvr_sys as sys;
use serde::Serialize;

const KEY: &CStr = c"poibox.dashboard";
pub const STARTUP_ARGUMENT: &str = "--steamvr";

#[derive(Clone, Default)]
pub struct StartupStatus {
	pub available: bool,
	pub registered: bool,
	pub enabled: bool,
	pub busy: bool,
	pub error: Option<String>,
}

struct Request {
	enabled: bool,
	manifest: PathBuf,
	executable: PathBuf,
}

#[derive(Default)]
pub struct Startup {
	status: Mutex<StartupStatus>,
	request: Mutex<Option<Request>>,
}

impl Startup {
	pub fn status(&self) -> StartupStatus {
		self.status.lock().unwrap().clone()
	}

	pub fn set_enabled(&self, enabled: bool, manifest: PathBuf, executable: PathBuf) {
		let mut status = self.status.lock().unwrap();
		if status.busy {
			return;
		}
		status.busy = true;
		status.error = None;
		*self.request.lock().unwrap() = Some(Request {
			enabled,
			manifest,
			executable,
		});
	}

	pub(super) fn pending(&self) -> bool {
		self.request.lock().unwrap().is_some()
	}

	pub(super) fn disconnected(&self) {
		self.status.lock().unwrap().available = false;
	}

	pub(super) fn tick(&self, context: &openvr::Context) {
		let request = self.request.lock().unwrap().take();
		let result = (|| -> anyhow::Result<(bool, bool)> {
			ensure!(
				super::steamvr_dashboard_available(context),
				"Startup registration requires the native SteamVR runtime."
			);
			let api = applications(context)?;
			if let Some(request) = request.as_ref() {
				apply(api, request)?;
			}
			// SAFETY: the exact-version table belongs to the live context on this worker.
			unsafe {
				let registered = api.IsApplicationInstalled.unwrap()(KEY.as_ptr().cast_mut());
				if registered && api.GetApplicationProcessId.unwrap()(KEY.as_ptr().cast_mut()) == 0
				{
					check(api.IdentifyApplication.unwrap()(
						std::process::id(),
						KEY.as_ptr().cast_mut(),
					))?;
				}
				Ok((
					registered,
					registered && api.GetApplicationAutoLaunch.unwrap()(KEY.as_ptr().cast_mut()),
				))
			}
		})();
		let mut status = self.status.lock().unwrap();
		status.busy = false;
		match result {
			Ok((registered, enabled)) => {
				status.available = true;
				status.registered = registered;
				status.enabled = enabled;
				if request.is_some() {
					status.error = None;
				}
			}
			Err(error) => status.error = Some(format!("{error:#}")),
		}
	}
}

fn applications(_context: &openvr::Context) -> anyhow::Result<&sys::VR_IVRApplications_FnTable> {
	let version = CStr::from_bytes_with_nul(sys::IVRApplications_Version)?;
	let name = CString::new(format!("FnTable:{}", version.to_str()?))?;
	let mut error = 0;
	// SAFETY: the returned table's lifetime is bounded by the borrowed OpenVR context.
	let api = unsafe {
		sys::VR_GetGenericInterface(name.as_ptr(), &mut error)
			as *const sys::VR_IVRApplications_FnTable
	};
	ensure!(
		error == 0 && !api.is_null(),
		"SteamVR application interface unavailable ({error})"
	);
	Ok(unsafe { &*api })
}

fn check(error: sys::EVRApplicationError) -> anyhow::Result<()> {
	openvr::errors::VRApplicationError::new(error)
		.map_err(|error| anyhow::anyhow!("SteamVR startup registration failed: {error:?}"))
}

fn apply(api: &sys::VR_IVRApplications_FnTable, request: &Request) -> anyhow::Result<()> {
	ensure!(
		request.manifest.is_absolute(),
		"SteamVR manifest path must be absolute"
	);
	let path = CString::new(
		request
			.manifest
			.to_str()
			.context("SteamVR manifest path must be valid Unicode")?,
	)?;
	// SAFETY: strings remain live for each call; this worker owns the OpenVR context.
	unsafe {
		if request.enabled {
			let bytes = manifest(&request.executable)?;
			std::fs::create_dir_all(
				request
					.manifest
					.parent()
					.context("Manifest has no parent directory")?,
			)?;
			std::fs::write(&request.manifest, bytes).context("Write SteamVR startup manifest")?;
			check(api.AddApplicationManifest.unwrap()(
				path.as_ptr().cast_mut(),
				false,
			))?;
			check(api.SetApplicationAutoLaunch.unwrap()(
				KEY.as_ptr().cast_mut(),
				true,
			))?;
		} else {
			if api.IsApplicationInstalled.unwrap()(KEY.as_ptr().cast_mut()) {
				check(api.SetApplicationAutoLaunch.unwrap()(
					KEY.as_ptr().cast_mut(),
					false,
				))?;
			}
			check(api.RemoveApplicationManifest.unwrap()(
				path.as_ptr().cast_mut(),
			))?;
			match std::fs::remove_file(&request.manifest) {
				Ok(()) => {}
				Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
				Err(error) => return Err(error).context("Remove SteamVR startup manifest"),
			}
		}
	}
	Ok(())
}

#[derive(Serialize)]
struct Manifest<'a> {
	source: &'a str,
	applications: [Application<'a>; 1],
}
#[derive(Serialize)]
struct Application<'a> {
	app_key: &'a str,
	launch_type: &'a str,
	#[cfg_attr(windows, serde(rename = "binary_path_windows"))]
	#[cfg_attr(not(windows), serde(rename = "binary_path_linux"))]
	binary_path: &'a str,
	working_directory: &'a str,
	arguments: &'a str,
	is_dashboard_overlay: bool,
	strings: Localizations<'a>,
}
#[derive(Serialize)]
struct Localizations<'a> {
	en_us: Description<'a>,
}
#[derive(Serialize)]
struct Description<'a> {
	name: &'a str,
	description: &'a str,
}

fn manifest(executable: &Path) -> anyhow::Result<Vec<u8>> {
	ensure!(
		executable.is_absolute(),
		"Startup executable path must be absolute"
	);
	let binary_path = executable
		.to_str()
		.context("Startup executable path must be valid Unicode")?;
	let working_directory = executable
		.parent()
		.and_then(Path::to_str)
		.context("Startup executable has no directory")?;
	Ok(serde_json::to_vec_pretty(&Manifest {
		source: "builtin",
		applications: [Application {
			app_key: KEY.to_str()?,
			launch_type: "binary",
			binary_path,
			working_directory,
			arguments: STARTUP_ARGUMENT,
			is_dashboard_overlay: true,
			strings: Localizations {
				en_us: Description {
					name: "poibox",
					description: "Speech recognition and synthesis for VRChat",
				},
			},
		}],
	})?)
}

#[test]
fn startup_manifest_preserves_paths_and_uses_panel_only_launch() {
	let executable = std::env::temp_dir()
		.join("poibox test\"é")
		.join(if cfg!(windows) {
			"poibox.exe"
		} else {
			"poibox"
		});
	let value: serde_json::Value = serde_json::from_slice(&manifest(&executable).unwrap()).unwrap();
	let app = &value["applications"][0];
	assert_eq!(app["app_key"], KEY.to_str().unwrap());
	assert_eq!(
		app[if cfg!(windows) {
			"binary_path_windows"
		} else {
			"binary_path_linux"
		}],
		executable.to_str().unwrap()
	);
	assert_eq!(
		app["working_directory"],
		executable.parent().unwrap().to_str().unwrap()
	);
	assert_eq!(app["arguments"], STARTUP_ARGUMENT);
	assert_eq!(app["is_dashboard_overlay"], true);
	assert!(manifest(Path::new("relative/poibox")).is_err());
}
