//! eSpeak NG, loaded at runtime, pronounces words Kokoro's lexicon lacks.
//! The IPA-to-Kokoro phoneme mapping is adapted from kokoroxide (MIT OR Apache-2.0),
//! which follows misaki's espeak fallback.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, anyhow};
use libloading::Library;

type TextToPhonemes = unsafe extern "C" fn(*mut *const c_void, c_int, c_int) -> *const c_char;

struct Espeak {
	_lib: Library,
	text_to_phonemes: TextToPhonemes,
}

static ESPEAK: OnceLock<Result<Mutex<Espeak>, String>> = OnceLock::new();

fn espeak() -> Result<&'static Mutex<Espeak>, &'static str> {
	ESPEAK
		.get_or_init(|| load().map(Mutex::new).map_err(|e| format!("{e:#}")))
		.as_ref()
		.map_err(String::as_str)
}

/// Loads eSpeak NG once; without it, words outside Kokoro's lexicon would be silent.
pub fn check() -> anyhow::Result<()> {
	espeak()
		.map(drop)
		.map_err(|e| anyhow!("{e}; install it with `scoop install espeak-ng`"))
}

/// Kokoro phonemes for `text`, or `None` if eSpeak NG isn't available.
pub fn phonemes(text: &str) -> Option<String> {
	let espeak = espeak().ok()?.lock().unwrap();
	let text = CString::new(text).ok()?;
	let mut ptr = text.as_ptr().cast::<c_void>();
	let mut ipa = String::new();
	// IPA, with '^' tying multi-letter phonemes; one call per clause.
	let mode = 0x02 | 0x80 | (('^' as c_int) << 8);
	while !ptr.is_null() {
		// SAFETY: `ptr` points into `text`, which eSpeak advances and nulls at the end.
		let out = unsafe { (espeak.text_to_phonemes)(&mut ptr, 1, mode) };
		if out.is_null() {
			break;
		}
		// SAFETY: eSpeak returns a NUL-terminated string valid until the next call.
		let clause = unsafe { CStr::from_ptr(out) }.to_string_lossy();
		if !ipa.is_empty() {
			ipa.push(' ');
		}
		ipa.push_str(clause.trim());
	}
	Some(to_kokoro(&ipa))
}

fn load() -> anyhow::Result<Espeak> {
	// Where scoop and the MSI install it; scoop's ESPEAK_DATA_PATH only reaches terminals opened later.
	let env = |name| std::env::var_os(name).map(PathBuf::from);
	let dirs = [
		env("ESPEAK_DATA_PATH").and_then(|data| Some(data.parent()?.to_owned())),
		env("SCOOP")
			.or_else(|| Some(env("USERPROFILE")?.join("scoop")))
			.map(|scoop| scoop.join(r"apps\espeak-ng\current")),
		env("ProgramFiles").map(|programs| programs.join("eSpeak NG")),
	];
	// SAFETY: loading eSpeak NG runs only its own initialisers.
	let (lib, data) = dirs
		.into_iter()
		.flatten()
		.find_map(|dir| {
			let lib = unsafe { Library::new(dir.join("libespeak-ng.dll")) }.ok()?;
			Some((lib, Some(dir)))
		})
		.or_else(|| Some((unsafe { Library::new("libespeak-ng.dll") }.ok()?, None)))
		.context("eSpeak NG (libespeak-ng.dll) not found")?;
	// The directory holding espeak-ng-data, or null for eSpeak's default.
	let data = data
		.filter(|dir| dir.join("espeak-ng-data").is_dir())
		.map(|dir| CString::new(dir.to_string_lossy().into_owned()))
		.transpose()?;
	// SAFETY: signatures match espeak-ng's speak_lib.h.
	unsafe {
		let initialize = *lib
			.get::<unsafe extern "C" fn(c_int, c_int, *const c_char, c_int) -> c_int>(
				b"espeak_Initialize",
			)?;
		let set_voice =
			*lib.get::<unsafe extern "C" fn(*const c_char) -> c_int>(b"espeak_SetVoiceByName")?;
		let text_to_phonemes = *lib.get::<TextToPhonemes>(b"espeak_TextToPhonemes")?;
		// Synchronous output mode, default buffer, no options.
		let path = data.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
		if initialize(2, 0, path, 0) < 0 {
			return Err(anyhow!("eSpeak NG failed to initialise"));
		}
		if set_voice(c"en-us".as_ptr()) != 0 {
			return Err(anyhow!("eSpeak NG has no en-us voice"));
		}
		Ok(Espeak {
			_lib: lib,
			text_to_phonemes,
		})
	}
}

/// Maps eSpeak's American English IPA to the phoneme set Kokoro was trained on.
fn to_kokoro(ipa: &str) -> String {
	const FROM_ESPEAK: [(&str, &str); 21] = [
		("ʔˌn\u{0329}", "tᵊn"),
		("a^ɪ", "I"),
		("a^ʊ", "W"),
		("d^ʒ", "ʤ"),
		("e^ɪ", "A"),
		("t^ʃ", "ʧ"),
		("ɔ^ɪ", "Y"),
		("ə^l", "ᵊl"),
		("ʔn", "tᵊn"),
		("ɚ", "əɹ"),
		("ʲO", "jO"),
		("ʲQ", "jQ"),
		("\u{0303}", ""),
		("e", "A"),
		("r", "ɹ"),
		("x", "k"),
		("ç", "k"),
		("ɐ", "ə"),
		("ɬ", "l"),
		("ʔ", "t"),
		("ʲ", ""),
	];
	let mut s = ipa.replace('\u{0361}', "^");
	for (from, to) in FROM_ESPEAK {
		s = s.replace(from, to);
	}
	// Syllabic consonant: "n̩" becomes "ᵊn".
	let mut out = String::with_capacity(s.len());
	let mut chars = s.chars().peekable();
	while let Some(c) = chars.next() {
		if chars.next_if_eq(&'\u{0329}').is_some() {
			out.push('ᵊ');
		}
		out.push(c);
	}
	out.replace("o^ʊ", "O")
		.replace("ɜːɹ", "ɜɹ")
		.replace("ɜː", "ɜɹ")
		.replace("ɪə", "iə")
		.replace(['ː', '^'], "")
}

#[test]
fn maps_espeak_ipa() {
	assert_eq!(to_kokoro("həlˈo^ʊ"), "həlˈO");
	assert_eq!(to_kokoro("bˈʌtn\u{0329}"), "bˈʌtᵊn");
	assert_eq!(to_kokoro("t^ʃˈe^ɪɚ"), "ʧˈAəɹ");
}
