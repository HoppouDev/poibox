//! Opt-in timing logs for diagnosing latency on another machine.
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn writer() -> Option<Mutex<File>> {
	if std::env::var_os("POIBOX_DIAGNOSTICS").as_deref() != Some(std::ffi::OsStr::new("1")) {
		return None;
	}
	let directory = poibox_setup::data_dir()?.join("logs");
	let seconds = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
	let path = directory.join(format!("diagnostics-{seconds}-{}.log", std::process::id()));
	match create(&path) {
		Ok(file) => Some(Mutex::new(file)),
		Err(error) => {
			eprintln!(
				"Could not create diagnostics log {}: {error}",
				path.display()
			);
			None
		}
	}
}

fn create(path: &Path) -> std::io::Result<File> {
	if let Some(parent) = path.parent() {
		std::fs::create_dir_all(parent)?;
	}
	OpenOptions::new().write(true).create_new(true).open(path)
}

#[test]
fn diagnostics_preserve_existing_logs() {
	use std::io::Write;
	let directory = tempfile::tempdir().unwrap();
	let path = directory.path().join("logs/test.log");
	let mut file = create(&path).unwrap();
	writeln!(file, "inference_ms=15.0").unwrap();
	drop(file);
	assert_eq!(
		create(&path).unwrap_err().kind(),
		std::io::ErrorKind::AlreadyExists
	);
	assert_eq!(
		std::fs::read_to_string(path).unwrap(),
		"inference_ms=15.0\n"
	);
}
