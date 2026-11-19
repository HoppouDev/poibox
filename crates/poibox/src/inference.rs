//! Chooses one inference provider for speech recognition, VAD and synthesis.

pub const GPU_SUPPORTED: bool = cfg!(feature = "gpu");

pub fn provider(gpu: bool) -> anyhow::Result<&'static str> {
	if !gpu {
		return Ok("cpu");
	}
	#[cfg(feature = "gpu")]
	{
		use std::ffi::{CStr, c_char};

		unsafe extern "C" {
			fn PoiboxInitWebGpu() -> *const c_char;
		}

		// SAFETY: null means success; otherwise the thread-local error lives until the next call.
		let error = unsafe { PoiboxInitWebGpu() };
		if !error.is_null() {
			// SAFETY: the native function returned a valid, null-terminated error string.
			let error = unsafe { CStr::from_ptr(error) }.to_string_lossy();
			anyhow::bail!(
				"GPU initialization failed: {error}. Disable GPU acceleration to use the CPU."
			);
		}
		Ok("webgpu")
	}
	#[cfg(not(feature = "gpu"))]
	anyhow::bail!("GPU acceleration requires a GPU-enabled build; see the README.")
}

#[test]
fn cpu_is_available_without_gpu_support() {
	assert_eq!(provider(false).unwrap(), "cpu");
	#[cfg(not(feature = "gpu"))]
	assert!(provider(true).is_err());
}

#[test]
#[cfg(feature = "gpu")]
#[ignore = "needs the native WebGPU plugin and a compatible GPU"]
fn initializes_gpu() {
	assert_eq!(provider(true).unwrap(), "webgpu");
	assert_eq!(provider(true).unwrap(), "webgpu");
}
