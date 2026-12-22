//! Turns samples into the 0…1 level that drives the notch's waveform.

/// Loudness of the latest audio, on a scale that matches how loud speech feels.
#[derive(Default)]
pub struct LevelMeter {
    pending_sum: f32,
    pending: usize,
    level: f32,
}

const WINDOW: usize = 256; // 16 ms at 16 kHz
const QUIETEST_DB: f32 = -50.0;
const LOUDEST_DB: f32 = -15.0;

impl LevelMeter {
    /// Feeds 16 kHz samples and returns the current level.
    pub fn push(&mut self, samples: &[f32]) -> f32 {
        for &s in samples {
            self.pending_sum += s * s;
            self.pending += 1;
            if self.pending == WINDOW {
                let rms = (self.pending_sum / WINDOW as f32).sqrt();
                let db = 20.0 * rms.max(1e-7).log10();
                let target = ((db - QUIETEST_DB) / (LOUDEST_DB - QUIETEST_DB)).clamp(0.0, 1.0).powf(1.2);
                let speed = if target > self.level { 0.5 } else { 0.15 };
                self.level += (target - self.level) * speed;
                (self.pending_sum, self.pending) = (0.0, 0);
            }
        }
        self.level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_is_zero_speech_is_not_and_clipping_is_one() {
        let mut meter = LevelMeter::default();
        assert_eq!(meter.push(&[0.0; 4000]), 0.0);
        let tone = |a: f32| (0..8000).map(|i| (i as f32 * 0.3).sin() * a).collect::<Vec<_>>();
        let speech = meter.push(&tone(0.08));
        assert!((0.4..0.8).contains(&speech), "{speech}");
        assert!(meter.push(&tone(1.0)) > 0.99);
        assert!(meter.push(&[0.0; 16_000]) < 0.01);
    }
}
