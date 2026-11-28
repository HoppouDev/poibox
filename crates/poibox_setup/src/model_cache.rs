//! Exclusive ownership of one warm model across listening sessions.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::SystemTime;

#[derive(PartialEq, Eq)]
struct Key {
	directory: PathBuf,
	files: Vec<(PathBuf, u64, SystemTime)>,
	provider: String,
	options: Vec<u8>,
}

impl Key {
	fn new(directory: &Path, provider: &str) -> anyhow::Result<Self> {
		fn collect(dir: &Path, files: &mut Vec<(PathBuf, u64, SystemTime)>) -> std::io::Result<()> {
			for entry in std::fs::read_dir(dir)? {
				let path = entry?.path();
				let metadata = path.metadata()?;
				if metadata.is_dir() {
					collect(&path, files)?;
				} else if metadata.is_file() {
					files.push((path, metadata.len(), metadata.modified()?));
				}
			}
			Ok(())
		}
		let directory = directory.canonicalize()?;
		let mut files = Vec::new();
		collect(&directory, &mut files)?;
		files.sort();
		let (provider, options) = match provider.split_once(':') {
			Some((name, file)) => (name, std::fs::read(file)?),
			None => (provider, Vec::new()),
		};
		Ok(Self {
			directory,
			files,
			provider: provider.to_owned(),
			options,
		})
	}
}

struct State<T> {
	busy: bool,
	ready: Option<(Key, T)>,
}

/// Keeps one model loaded, with at most one live owner, including during reloads.
pub struct ModelCache<T> {
	state: Mutex<State<T>>,
	available: Condvar,
}

impl<T> ModelCache<T> {
	pub const fn new() -> Self {
		Self {
			state: Mutex::new(State {
				busy: false,
				ready: None,
			}),
			available: Condvar::new(),
		}
	}

	/// Reuses unchanged files and provider settings; drops an old model before loading another.
	/// Provider file contents identify a profile, so temporary profile paths can change.
	pub fn get(
		&'static self,
		directory: &Path,
		provider: &str,
		load: impl FnOnce() -> anyhow::Result<T>,
	) -> anyhow::Result<CachedModel<T>> {
		let key = Key::new(directory, provider)?;
		let mut state = self.state.lock().unwrap();
		while state.busy {
			state = self.available.wait(state).unwrap();
		}
		state.busy = true;
		let previous = state.ready.take();
		drop(state);
		// The lease also releases waiters when loading fails or panics.
		let mut lease = CachedModel {
			cache: self,
			key: Some(key),
			model: None,
		};
		if let Some((old_key, model)) = previous {
			if lease.key.as_ref() == Some(&old_key) {
				lease.model = Some(model);
				return Ok(lease);
			}
			drop(model);
		}
		lease.model = Some(load()?);
		Ok(lease)
	}
}

impl<T> Default for ModelCache<T> {
	fn default() -> Self {
		Self::new()
	}
}

/// A movable, exclusive model lease; dropping it returns the model to its cache.
pub struct CachedModel<T: 'static> {
	cache: &'static ModelCache<T>,
	key: Option<Key>,
	model: Option<T>,
}

impl<T> Deref for CachedModel<T> {
	type Target = T;
	fn deref(&self) -> &T {
		self.model.as_ref().unwrap()
	}
}

impl<T> DerefMut for CachedModel<T> {
	fn deref_mut(&mut self) -> &mut T {
		self.model.as_mut().unwrap()
	}
}

impl<T> Drop for CachedModel<T> {
	fn drop(&mut self) {
		let mut state = self.cache.state.lock().unwrap();
		state.ready = self
			.model
			.take()
			.map(|model| (self.key.take().unwrap(), model));
		state.busy = false;
		self.cache.available.notify_one();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn reuses_profiles_by_contents_and_invalidates_changed_files_or_settings() {
		let temp = tempfile::tempdir().unwrap();
		let dir = temp.path().join("model");
		std::fs::create_dir(&dir).unwrap();
		let weights = dir.join("model.onnx");
		std::fs::write(&weights, "original").unwrap();
		let profile = temp.path().join("first");
		let next_profile = temp.path().join("second");
		std::fs::write(&profile, "adapter=0").unwrap();
		std::fs::write(&next_profile, "adapter=0").unwrap();
		let cache = Box::leak(Box::new(ModelCache::new()));
		let first = format!("webgpu:{}", profile.display());
		let second = format!("webgpu:{}", next_profile.display());
		drop(cache.get(&dir, &first, || Ok(1)).unwrap());
		assert_eq!(
			*cache
				.get(&dir, &second, || panic!("reloaded unchanged model"))
				.unwrap(),
			1
		);
		std::fs::write(&weights, "updated weights").unwrap();
		assert_eq!(*cache.get(&dir, &second, || Ok(2)).unwrap(), 2);
		std::fs::write(&next_profile, "adapter=1").unwrap();
		assert_eq!(*cache.get(&dir, &second, || Ok(3)).unwrap(), 3);
		assert_eq!(*cache.get(&dir, "cpu", || Ok(4)).unwrap(), 4);
	}

	#[test]
	fn waits_for_previous_owner_and_drops_old_model_before_reload_even_after_errors() {
		use std::sync::{
			Arc,
			atomic::{AtomicUsize, Ordering},
			mpsc,
		};
		struct Model(Arc<AtomicUsize>);
		impl Drop for Model {
			fn drop(&mut self) {
				self.0.fetch_sub(1, Ordering::SeqCst);
			}
		}
		let dir = tempfile::tempdir().unwrap();
		let live = Arc::new(AtomicUsize::new(1));
		let cache: &'static ModelCache<Model> = Box::leak(Box::new(ModelCache::new()));
		let lease = cache
			.get(dir.path(), "cpu", || Ok(Model(live.clone())))
			.unwrap();
		let path = dir.path().to_owned();
		let count = live.clone();
		let (tx, rx) = mpsc::channel();
		let worker = std::thread::spawn(move || {
			tx.send(()).unwrap();
			assert!(
				cache
					.get(&path, "webgpu", || {
						assert_eq!(count.load(Ordering::SeqCst), 0);
						anyhow::bail!("load failed")
					})
					.is_err()
			);
			let model = cache
				.get(&path, "webgpu", || {
					assert_eq!(count.fetch_add(1, Ordering::SeqCst), 0);
					Ok(Model(count))
				})
				.unwrap();
			drop(model);
		});
		rx.recv().unwrap();
		assert!(cache.state.lock().unwrap().busy);
		drop(lease);
		worker.join().unwrap();
		assert_eq!(live.load(Ordering::SeqCst), 1);
	}
}
