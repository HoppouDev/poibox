//! eSpeak NG, loaded at runtime, pronounces words Kokoro's lexicon lacks.
//! The IPA-to-Kokoro phoneme mapping is adapted from kokoroxide (MIT OR Apache-2.0),
//! which follows misaki's espeak fallback.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, anyhow};
use libloading::Library;

type TextToPhonemes = unsafe extern "C" fn(*mut *const c_void, c_int, c_int) -> *const c_char;

struct Espeak {
	_lib: Library,
	text_to_phonemes: TextToPhonemes,
}

/// Loaded once and kept for the process; a failed load is retried next time.
static ESPEAK: Mutex<Option<Espeak>> = Mutex::new(None);

/// Loads eSpeak NG from `dir` on Windows, or the system library/data on Linux,
/// unless already loaded; without it, words outside Kokoro's lexicon would be silent.
pub fn check(dir: &Path) -> anyhow::Result<()> {
	let mut espeak = ESPEAK.lock().unwrap();
	if espeak.is_none() {
		*espeak = Some(load(dir)?);
	}
	Ok(())
}

/// Kokoro phonemes for `text`, or `None` if eSpeak NG isn't loaded.
pub fn phonemes(text: &str) -> Option<String> {
	let espeak = ESPEAK.lock().unwrap();
	let espeak = espeak.as_ref()?;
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

fn load(dir: &Path) -> anyhow::Result<Espeak> {
	let library = if cfg!(target_os = "linux") {
		"libespeak-ng.so.1".into()
	} else {
		dir.join("libespeak-ng.dll")
	};
	// SAFETY: loading eSpeak NG runs only its own initialisers.
	let lib = unsafe { Library::new(&library) }
		.with_context(|| format!("eSpeak NG not found at {}", library.display()))?;
	let data = if cfg!(target_os = "linux") {
		None
	} else {
		Some(CString::new(dir.to_string_lossy().into_owned())?)
	};
	// SAFETY: signatures match espeak-ng's speak_lib.h.
	unsafe {
		let initialize = *lib
			.get::<unsafe extern "C" fn(c_int, c_int, *const c_char, c_int) -> c_int>(
				b"espeak_Initialize",
			)?;
		let set_voice =
			*lib.get::<unsafe extern "C" fn(*const c_char) -> c_int>(b"espeak_SetVoiceByName")?;
		let text_to_phonemes = *lib.get::<TextToPhonemes>(b"espeak_TextToPhonemes")?;
		// A null data path lets Linux packages choose their own data location.
		if initialize(
			2,
			0,
			data.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
			0x8000,
		) < 0
		{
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

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs the system espeak-ng package"]
fn pronounces_with_system_espeak() {
	check(Path::new("unused-on-linux")).unwrap();
	assert!(phonemes("twenty").unwrap().contains("twˈɛn"));
}
