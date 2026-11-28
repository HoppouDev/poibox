//! Official Fourier Qwen3-ASR INT8 export, including external weights and tokenizer.

use std::{fs, path::Path};

use crate::{State, download};

const URL: &str = "https://huggingface.co/oruk/oruk-fourier-2b/resolve/3fda023e157ce7986f137f76fcf326ed6e08fa73/onnx/sherpa-int8";
const FILES: &[(&str, u64, &str)] = &[
	(
		"README.md",
		439,
		"5341821f41c314adf20a93e6089f6697cd5c874374f31e5d5d684d973fb7963d",
	),
	(
		"SHA256SUMS",
		882,
		"f327beacfa4f04f2f08667b302b5853f9de89005f5f4a9f8d54c426794d43cad",
	),
	(
		"conv_frontend.onnx",
		48_080_440,
		"19ddcb711237bba84f7aa385ce7c63320bcb736ce8888299064036d57a774bd9",
	),
	(
		"decoder.int8.onnx",
		5_393_503,
		"d252adc96e55aa858876896e20783a357fda4c38e216d5be1c7b42bf73c86e8b",
	),
	(
		"decoder.int8.onnx.data",
		2_032_082_944,
		"4625b41d68653f974af294b6ef5539c36e32d0477d0a2262a9157e275a09433f",
	),
	(
		"encoder.int8.onnx",
		1_670_820,
		"61255ca9e30a52c0d1da59ade9327792f08e32849cb1570da19be9ed6760cef9",
	),
	(
		"encoder.int8.onnx.data",
		306_487_296,
		"a11a260308504627190fbf662478eec9ff95cb36b3387f257892f6fb8886e8a1",
	),
	(
		"tokenizer/config.json",
		2_072,
		"9306077f32e1989f6128d12a0e471a3bd612389dbd5bff81305b8f558fee9901",
	),
	(
		"tokenizer/merges.txt",
		1_671_853,
		"8831e4f1a044471340f7c0a83d7bd71306a5b867e95fd870f74d0c5308a904d5",
	),
	(
		"tokenizer/tokenizer.json",
		11_429_377,
		"bd2a97b55c8f7f9c328c73ee9b9178771037e9f566dfca8e238a063d41cbac92",
	),
	(
		"tokenizer/tokenizer_config.json",
		10_386,
		"e8f0641c46b7c259b8d4a34097471dab636bd5d5062f480ed7c97a3d3b3981ee",
	),
	(
		"tokenizer/vocab.json",
		3_080_118,
		"97dfe4fe392c23cda68fe01c60babe50a57c894fc0cf44d02c4048ad283499c3",
	),
];

pub(super) fn installed(target: &Path) -> bool {
	FILES.iter().all(|(name, _, _)| target.join(name).is_file())
}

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
		assert_eq!(size_mb(), 2410);
		for &(name, size, hash) in FILES {
			assert!(size > 0);
			assert_eq!(hash.len(), 64);
			assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
			assert!(!Path::new(name).is_absolute());
			assert!(!name.contains(".."));
		}
		for file in [
			"conv_frontend.onnx",
			"encoder.int8.onnx",
			"encoder.int8.onnx.data",
			"decoder.int8.onnx",
			"decoder.int8.onnx.data",
			"tokenizer/vocab.json",
			"tokenizer/merges.txt",
			"README.md",
		] {
			assert!(FILES.iter().any(|(name, _, _)| *name == file));
		}
	}

	#[test]
	fn requires_external_weights_and_tokenizer_before_reporting_installed() {
		let root =
			std::env::temp_dir().join(format!("poibox-fourier-files-{}", std::process::id()));
		let _ = fs::remove_dir_all(&root);
		let mut paths = crate::Paths::new(root.clone());
		let dir = paths.speech();
		assert!(!installed(&dir));
		for &(name, _, _) in FILES {
			let path = dir.join(name);
			fs::create_dir_all(path.parent().unwrap()).unwrap();
			fs::write(path, "").unwrap();
		}
		assert!(installed(&dir));
		assert!(crate::Part::Speech.installed(&paths));
		paths.gpu = true;
		assert!(!crate::Part::Speech.installed(&paths));
		for name in ["encoder", "decoder"] {
			fs::write(dir.join(format!("{name}.q8.onnx")), "").unwrap();
			assert!(!crate::Part::Speech.installed(&paths));
			fs::write(dir.join(format!("{name}.q8.onnx.data")), "").unwrap();
		}
		assert!(crate::Part::Speech.installed(&paths));
		for &(name, _, _) in FILES {
			let path = dir.join(name);
			fs::remove_file(&path).unwrap();
			assert!(!installed(&dir), "missing {name}");
			fs::write(path, "").unwrap();
		}
		fs::remove_dir_all(root).unwrap();
	}
}
