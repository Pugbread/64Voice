//! Converts whatever a microphone delivers to 16 kHz mono, in a streaming fashion.

use std::f64::consts::PI;

pub const OUTPUT_RATE: u32 = 16_000;
/// Zero crossings of the sinc on each side; enough for > 80 dB of alias rejection.
const LOBES: f64 = 24.0;
/// Share of the usable band that passes untouched.
const ROLLOFF: f64 = 0.94;
const KAISER_BETA: f64 = 9.0;

/// A polyphase windowed-sinc resampler. `push` accepts chunks of any size and the result doesn't depend on
/// how the input was split.
pub struct Resampler {
    /// Interpolation / decimation factors of the reduced rate ratio.
    up: usize,
    down: usize,
    taps: usize,
    /// `up` filters of `taps` coefficients each.
    phases: Vec<f32>,
    history: Vec<f32>,
    /// Position of the next output, in 1/`up` input samples from the start of `history`.
    position: usize,
}

impl Resampler {
    pub fn new(input_rate: u32) -> Self {
        let divisor = gcd(input_rate, OUTPUT_RATE);
        let (up, down) = ((OUTPUT_RATE / divisor) as usize, (input_rate / divisor) as usize);
        let scale = (f64::from(OUTPUT_RATE) / f64::from(input_rate)).min(1.0) * ROLLOFF;
        let half = (LOBES / scale).ceil() as usize;
        let taps = if up == down { 1 } else { half * 2 };
        let mut phases = Vec::with_capacity(up * taps);
        if taps == 1 {
            phases.push(1.0);
        } else {
            for phase in 0..up {
                let offset = phase as f64 / up as f64;
                let filter: Vec<f64> = (0..taps)
                    .map(|i| {
                        let x = i as f64 - (half - 1) as f64 - offset;
                        sinc(x * scale) * kaiser(x / half as f64)
                    })
                    .collect();
                // Unity gain for every phase, so there is no ripple at DC.
                let sum: f64 = filter.iter().sum();
                phases.extend(filter.iter().map(|c| (c / sum) as f32));
            }
        }
        // Start with silence so the first output lines up with the first input sample.
        let history = vec![0.0; if taps == 1 { 0 } else { half - 1 }];
        Self { up, down, taps, phases, history, position: 0 }
    }

    pub fn push(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.taps == 1 {
            output.extend_from_slice(input);
            return;
        }
        self.history.extend_from_slice(input);
        while self.position / self.up + self.taps <= self.history.len() {
            let start = self.position / self.up;
            let phase = self.position % self.up * self.taps;
            let filter = &self.phases[phase..phase + self.taps];
            output.push(self.history[start..start + self.taps].iter().zip(filter).map(|(x, c)| x * c).sum());
            self.position += self.down;
        }
        let used = (self.position / self.up).min(self.history.len());
        self.history.drain(..used);
        self.position -= used * self.up;
    }

    /// Pushes out the samples still held back by the filter's look-ahead.
    pub fn flush(&mut self, output: &mut Vec<f32>) {
        let silence = vec![0.0; self.taps / 2];
        self.push(&silence, output);
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

fn kaiser(x: f64) -> f64 {
    if x.abs() >= 1.0 { 0.0 } else { bessel_i0(KAISER_BETA * (1.0 - x * x).sqrt()) / bessel_i0(KAISER_BETA) }
}

fn bessel_i0(x: f64) -> f64 {
    let quarter = x * x / 4.0;
    let (mut term, mut sum) = (1.0, 1.0);
    for k in 1..40 {
        term *= quarter / f64::from(k * k);
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64, seconds: f64) -> Vec<f32> {
        (0..(f64::from(rate) * seconds) as usize)
            .map(|n| (2.0 * PI * hz * n as f64 / f64::from(rate)).sin() as f32 * 0.5)
            .collect()
    }

    fn convert(rate: u32, input: &[f32], chunk: usize) -> Vec<f32> {
        let mut resampler = Resampler::new(rate);
        let mut out = Vec::new();
        for c in input.chunks(chunk) {
            resampler.push(c, &mut out);
        }
        resampler.flush(&mut out);
        out
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn keeps_speech_and_length_at_every_common_rate() {
        for rate in [8_000, 11_025, 16_000, 22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 192_000] {
            let out = convert(rate, &tone(rate, 1_000.0, 1.0), 441);
            assert!((out.len() as i64 - 16_000).abs() <= 2, "{rate}: {}", out.len());
            let expected = tone(16_000, 1_000.0, 1.0);
            let error: Vec<f32> = out[800..15_000].iter().zip(&expected[800..15_000]).map(|(a, b)| a - b).collect();
            assert!(rms(&error) < 0.002, "{rate}: {}", rms(&error));
        }
    }

    #[test]
    fn removes_what_16_khz_cannot_carry() {
        for (rate, hz) in [(48_000, 9_000.0), (48_000, 15_000.0), (44_100, 12_000.0), (96_000, 30_000.0)] {
            let out = convert(rate, &tone(rate, hz, 0.5), 480);
            assert!(rms(&out[500..7_000]) < 0.001, "{rate} {hz}: {}", rms(&out[500..7_000]));
        }
    }

    #[test]
    fn chunk_size_does_not_matter() {
        let input = tone(44_100, 440.0, 0.3);
        let whole = convert(44_100, &input, usize::MAX);
        for chunk in [1, 7, 160, 1000] {
            assert_eq!(convert(44_100, &input, chunk), whole);
        }
    }
}
