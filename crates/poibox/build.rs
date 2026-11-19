fn main() {
	println!("cargo:rerun-if-env-changed=SHERPA_ONNX_LIB_DIR");
	if std::env::var_os("CARGO_FEATURE_GPU").is_some() {
		assert!(
			std::env::var_os("SHERPA_ONNX_LIB_DIR").is_some(),
			"GPU builds need the patched native libraries. Run python scripts/build-gpu.py first."
		);
	}
	if std::env::var_os("CARGO_FEATURE_GPU").is_some()
		&& std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
	{
		println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
	}
}
