//! English presets in sherpa-onnx's Kokoro v1.0 voice table.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoicePreset {
	pub code: &'static str,
	pub name: &'static str,
	pub(crate) id: i32,
}

pub const DEFAULT_VOICE: &str = "af_bella";

// IDs follow scripts/kokoro/v1.0/generate_voices_bin.py in sherpa-onnx.
pub const VOICES: &[VoicePreset] = &[
	VoicePreset {
		id: 0,
		code: "af_alloy",
		name: "Alloy · American English · Female",
	},
	VoicePreset {
		id: 1,
		code: "af_aoede",
		name: "Aoede · American English · Female",
	},
	VoicePreset {
		id: 2,
		code: "af_bella",
		name: "Bella · American English · Female",
	},
	VoicePreset {
		id: 3,
		code: "af_heart",
		name: "Heart · American English · Female",
	},
	VoicePreset {
		id: 4,
		code: "af_jessica",
		name: "Jessica · American English · Female",
	},
	VoicePreset {
		id: 5,
		code: "af_kore",
		name: "Kore · American English · Female",
	},
	VoicePreset {
		id: 6,
		code: "af_nicole",
		name: "Nicole · American English · Female",
	},
	VoicePreset {
		id: 7,
		code: "af_nova",
		name: "Nova · American English · Female",
	},
	VoicePreset {
		id: 8,
		code: "af_river",
		name: "River · American English · Female",
	},
	VoicePreset {
		id: 9,
		code: "af_sarah",
		name: "Sarah · American English · Female",
	},
	VoicePreset {
		id: 10,
		code: "af_sky",
		name: "Sky · American English · Female",
	},
	VoicePreset {
		id: 11,
		code: "am_adam",
		name: "Adam · American English · Male",
	},
	VoicePreset {
		id: 12,
		code: "am_echo",
		name: "Echo · American English · Male",
	},
	VoicePreset {
		id: 13,
		code: "am_eric",
		name: "Eric · American English · Male",
	},
	VoicePreset {
		id: 14,
		code: "am_fenrir",
		name: "Fenrir · American English · Male",
	},
	VoicePreset {
		id: 15,
		code: "am_liam",
		name: "Liam · American English · Male",
	},
	VoicePreset {
		id: 16,
		code: "am_michael",
		name: "Michael · American English · Male",
	},
	VoicePreset {
		id: 17,
		code: "am_onyx",
		name: "Onyx · American English · Male",
	},
	VoicePreset {
		id: 18,
		code: "am_puck",
		name: "Puck · American English · Male",
	},
	VoicePreset {
		id: 19,
		code: "am_santa",
		name: "Santa · American English · Male",
	},
	VoicePreset {
		id: 20,
		code: "bf_alice",
		name: "Alice · British English · Female",
	},
	VoicePreset {
		id: 21,
		code: "bf_emma",
		name: "Emma · British English · Female",
	},
	VoicePreset {
		id: 22,
		code: "bf_isabella",
		name: "Isabella · British English · Female",
	},
	VoicePreset {
		id: 23,
		code: "bf_lily",
		name: "Lily · British English · Female",
	},
	VoicePreset {
		id: 24,
		code: "bm_daniel",
		name: "Daniel · British English · Male",
	},
	VoicePreset {
		id: 25,
		code: "bm_fable",
		name: "Fable · British English · Male",
	},
	VoicePreset {
		id: 26,
		code: "bm_george",
		name: "George · British English · Male",
	},
	VoicePreset {
		id: 27,
		code: "bm_lewis",
		name: "Lewis · British English · Male",
	},
];

pub fn voice_preset(code: &str) -> Option<&'static VoicePreset> {
	VOICES.iter().find(|voice| voice.code == code)
}

#[test]
fn voice_keys_and_native_ids_are_unique_and_keep_the_existing_default() {
	use std::collections::HashSet;
	assert_eq!(voice_preset(DEFAULT_VOICE).unwrap().id, 2);
	assert_eq!(
		VOICES.iter().map(|v| v.id).collect::<HashSet<_>>().len(),
		VOICES.len()
	);
	assert_eq!(
		VOICES.iter().map(|v| v.code).collect::<HashSet<_>>().len(),
		VOICES.len()
	);
	assert_eq!(voice_preset("bm_lewis").unwrap().id, 27);
	assert!(voice_preset("unknown").is_none());
}
