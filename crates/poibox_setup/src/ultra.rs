//! The upstream FP32 export uses external weights rather than a release archive.

use std::{fs, path::Path};

use crate::{State, download};

const URL: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra/resolve/498006306bf134c16efde32386d42a9ee96005c9";
const FILES: &[(&str, u64, &str)] = &[
	(
		"encoder.onnx",
		41_838_396,
		"609ff3ce430c94f7404e31ef6f6c0704fc190c03af1542fc53121332c05b3ae2",
	),
	(
		"encoder.weights",
		2_435_420_160,
		"1209bc92c87a2f596767ae080aec04702d94a2a41eaba4cee5a89f69a9c22c12",
	),
	(
		"decoder.onnx",
		47_233_744,
		"b35bd094acefa4071a1eabe8680977429c30e9bfe4b3feb064a1fa880413852c",
	),
	(
		"joiner.onnx",
		25_286_331,
		"bc237a184a0cb925cf34e4e6b8f50dbe186c72a2fdf66d0b2ff7f72221ddcbce",
	),
	(
		"tokens.txt",
		93_939,
		"d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
	),
	(
		"README.md",
		5_303,
		"a71c034be8a4809dbd68500be96e9ba5a263a5dd384a1736337f19b44d0b439e",
	),
	(
		"test_wavs/en.wav",
		184_608,
		"148b936b43ce7c546a866e64da059f0458aee2d65e617f16e9d94f06e8d99ed6",
	),
];

pub(super) fn size_mb() -> u32 {
	FILES
		.iter()
		.map(|(_, size, _)| size)
		.sum::<u64>()
		.div_ceil(1_000_000) as u32
}

pub(super) fn install(target: &Path, progress: &dyn Fn(State)) -> anyhow::Result<()> {
	let partial = target.with_added_extension("partial");
	if partial.exists() {
		fs::remove_dir_all(&partial)?;
	}
	fs::create_dir_all(&partial)?;
	let total = FILES.iter().map(|(_, size, _)| size).sum::<u64>();
	let mut completed = 0;
	for &(name, size, hash) in FILES {
		let update = |fraction| {
			progress(State::Downloading(
				(completed as f32 + size as f32 * fraction) / total as f32,
			));
		};
		let mut body = download(&format!("{URL}/{name}"), hash, &update)?;
		let path = partial.join(name);
		fs::create_dir_all(path.parent().unwrap())?;
		{
			let mut file = fs::File::create(path)?;
			std::io::copy(&mut body, &mut file)?;
		}
		body.verify()?;
		completed += size;
	}
	progress(State::Preparing);
	if target.exists() {
		fs::remove_dir_all(target)?;
	}
	Ok(fs::rename(partial, target)?)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn pins_every_external_weight_and_metadata_download() {
		assert_eq!(size_mb(), 2551);
		for &(name, size, hash) in FILES {
			assert!(size > 0);
			assert_eq!(hash.len(), 64);
			assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
			assert!(!Path::new(name).is_absolute());
			assert!(!name.contains(".."));
		}
		for file in [
			"encoder.weights",
			"encoder.onnx",
			"decoder.onnx",
			"joiner.onnx",
			"tokens.txt",
			"README.md",
		] {
			assert!(FILES.iter().any(|(name, _, _)| *name == file));
		}
	}
}
