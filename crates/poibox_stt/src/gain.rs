//! Recording gain applied to mono 16 kHz audio before VAD and recognition.

/// Live recording gain settings. Automatic mode replaces the manual adjustment.
#[derive(Clone, Copy, Debug, Default)]
pub struct InputGain {
	pub db: f32,
	pub automatic: bool,
}

impl InputGain {
	pub const MIN_DB: f32 = -20.0;
	pub const MAX_DB: f32 = 30.0;
}

pub(super) struct GainProcessor {
	gain: f32,
	automatic: bool,
	power: f64,
	samples: usize,
}

impl Default for GainProcessor {
	fn default() -> Self {
		Self {
			gain: 1.0,
			automatic: false,
			power: 0.0,
			samples: 0,
		}
	}
}

impl GainProcessor {
	/// Discard an incomplete measurement when recording is muted, retaining learned gain.
	pub fn pause(&mut self) {
		self.power = 0.0;
		self.samples = 0;
	}

	pub fn process(&mut self, audio: &mut [f32], settings: InputGain) {
		if settings.automatic != self.automatic {
			*self = Self {
				automatic: settings.automatic,
				..Default::default()
			};
		}
		let db = if settings.db.is_finite() {
			settings.db.clamp(InputGain::MIN_DB, InputGain::MAX_DB)
		} else {
			0.0
		};
		let manual = 10.0_f32.powf(db / 20.0);
		for sample in audio {
			let input = if sample.is_finite() { *sample } else { 0.0 };
			if !self.automatic {
				*sample = (input * manual).clamp(-1.0, 1.0);
				continue;
			}
			// Catch sudden peaks immediately; gain recovers gradually below.
			if input.abs() * self.gain > 0.98 {
				self.gain = (0.98 / input.abs()).max(0.1);
			}
			*sample = (input * self.gain).clamp(-0.98, 0.98);
			self.power += f64::from(input).powi(2);
			self.samples += 1;
			if self.samples == super::RATE as usize / 100 {
				let rms = (self.power / self.samples as f64).sqrt() as f32;
				// Hold through near silence instead of continually increasing background noise.
				if rms > 0.001 {
					let target = (0.1 / rms).clamp(0.1, 10.0_f32.powf(InputGain::MAX_DB / 20.0));
					let seconds = if target < self.gain { 0.03 } else { 0.8 };
					self.gain += (target - self.gain) * (1.0 - (-0.01_f32 / seconds).exp());
				}
				self.pause();
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn tone(level: f32, seconds: usize) -> Vec<f32> {
		(0..super::super::RATE as usize * seconds)
			.map(|i| {
				level * (i as f32 * std::f32::consts::TAU * 200.0 / super::super::RATE as f32).sin()
			})
			.collect()
	}

	fn rms(samples: &[f32]) -> f32 {
		(samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
	}

	#[test]
	fn manual_gain_is_bounded_and_handles_invalid_settings_and_samples() {
		let mut processor = GainProcessor::default();
		let mut audio = [0.25, -0.25, 0.0, f32::NAN, f32::INFINITY];
		processor.process(
			&mut audio,
			InputGain {
				db: 20.0,
				automatic: false,
			},
		);
		assert_eq!(audio, [1.0, -1.0, 0.0, 0.0, 0.0]);
		let mut audio = [0.25, -0.25];
		processor.process(
			&mut audio,
			InputGain {
				db: -20.0,
				automatic: false,
			},
		);
		assert!((audio[0] - 0.025).abs() < 1e-6);
		processor.process(
			&mut audio,
			InputGain {
				db: f32::NAN,
				automatic: false,
			},
		);
		assert!(audio.iter().all(|s| s.is_finite()));
	}

	#[test]
	fn automatic_gain_normalizes_quiet_and_loud_input_without_clipping() {
		let automatic = InputGain {
			automatic: true,
			..Default::default()
		};
		let mut processor = GainProcessor::default();
		for level in [0.01, 0.8, 0.02] {
			let mut audio = tone(level, 5);
			processor.process(&mut audio, automatic);
			assert!(audio.iter().all(|s| s.is_finite() && s.abs() <= 0.98));
			assert!((rms(&audio[audio.len() - 1600..]) - 0.1).abs() < 0.005);
		}
		let learned = processor.gain;
		let mut silence = vec![0.0001; 16_000 * 5];
		processor.process(&mut silence, automatic);
		assert_eq!(processor.gain, learned);
		let mut peak = [1.0, -1.0];
		processor.process(&mut peak, automatic);
		assert!(peak.iter().all(|s| s.abs() <= 0.98));
		let mut manual = [0.2];
		processor.process(&mut manual, InputGain::default());
		assert_eq!(manual, [0.2]);
	}

	#[test]
	fn automatic_gain_is_independent_of_capture_buffer_size_and_pauses() {
		let settings = InputGain {
			automatic: true,
			..Default::default()
		};
		let mut whole = tone(0.02, 2);
		let mut split = whole.clone();
		GainProcessor::default().process(&mut whole, settings);
		let mut processor = GainProcessor::default();
		for chunk in split.chunks_mut(73) {
			processor.process(chunk, settings);
		}
		assert_eq!(whole, split);
		let gain = processor.gain;
		processor.pause();
		assert_eq!(processor.samples, 0);
		assert_eq!(processor.power, 0.0);
		assert_eq!(processor.gain, gain);
	}
}
