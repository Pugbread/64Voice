//! NeMo-compatible log-mel features: what Parakeet was trained on.
//!
//! 16 kHz mono in, 128 mel bands every 10 ms out: pre-emphasis 0.97, a symmetric 25 ms Hann window
//! centred in a 512-point FFT, power spectrum, Slaney mel filters, `ln(x + 2^-24)`, then every band is
//! normalised to zero mean and unit variance over the clip.

use std::f64::consts::PI;

pub const SAMPLE_RATE: usize = 16_000;
/// Samples per feature frame (10 ms).
pub const HOP: usize = 160;
pub const BANDS: usize = 128;

const FFT: usize = 512;
const WINDOW: usize = 400;
const BINS: usize = FFT / 2 + 1;
const PREEMPHASIS: f32 = 0.97;
const LOG_GUARD: f32 = 5.960_464_5e-8; // 2^-24

struct Filter {
    first_bin: usize,
    weights: Vec<f32>,
}

pub struct MelFrontend {
    window: [f32; FFT],
    twiddles: Vec<(f32, f32)>,
    bit_reversed: Vec<u16>,
    filters: Vec<Filter>,
}

/// Row-major `[BANDS][frames]`, the layout the encoder takes.
pub struct Features {
    pub data: Vec<f32>,
    pub frames: usize,
}

impl Default for MelFrontend {
    fn default() -> Self {
        Self::new()
    }
}

impl MelFrontend {
    pub fn new() -> Self {
        let mut window = [0f32; FFT];
        let pad = (FFT - WINDOW) / 2;
        for (i, w) in window[pad..pad + WINDOW].iter_mut().enumerate() {
            *w = (0.5 - 0.5 * (2.0 * PI * i as f64 / (WINDOW - 1) as f64).cos()) as f32;
        }
        let twiddles = (0..FFT / 2)
            .map(|k| {
                let a = -2.0 * PI * k as f64 / FFT as f64;
                (a.cos() as f32, a.sin() as f32)
            })
            .collect();
        let bits = FFT.trailing_zeros();
        let bit_reversed = (0..FFT as u16).map(|i| i.reverse_bits() >> (16 - bits)).collect();
        Self { window, twiddles, bit_reversed, filters: slaney_filters() }
    }

    /// Frames produced for a clip of `samples` samples.
    pub fn frame_count(samples: usize) -> usize {
        samples / HOP
    }

    pub fn compute(&self, samples: &[f32]) -> Features {
        let frames = Self::frame_count(samples.len());
        let mut data = vec![0f32; BANDS * frames];
        if frames == 0 {
            return Features { data, frames };
        }

        let mut re = [0f32; FFT];
        let mut im = [0f32; FFT];
        let mut power = [0f32; BINS];
        // Two real frames share one complex FFT: frame `f` in the real part, `f + 1` in the imaginary part.
        let mut f = 0;
        while f < frames {
            self.load_frame(samples, f, &mut re);
            let pair = f + 1 < frames;
            if pair {
                self.load_frame(samples, f + 1, &mut im);
            } else {
                im.fill(0.0);
            }
            self.fft(&mut re, &mut im);

            for second in 0..=usize::from(pair) {
                for (k, p) in power.iter_mut().enumerate() {
                    let m = (FFT - k) % FFT;
                    let (a, b) = if second == 0 {
                        (re[k] + re[m], im[k] - im[m])
                    } else {
                        (im[k] + im[m], re[m] - re[k])
                    };
                    *p = 0.25 * (a * a + b * b);
                }
                for (band, filter) in self.filters.iter().enumerate() {
                    let bins = &power[filter.first_bin..filter.first_bin + filter.weights.len()];
                    let energy: f32 = bins.iter().zip(&filter.weights).map(|(p, w)| p * w).sum();
                    data[band * frames + f + second] = (energy + LOG_GUARD).ln();
                }
            }
            f += 2;
        }

        for row in data.chunks_exact_mut(frames) {
            let mean = row.iter().map(|&x| f64::from(x)).sum::<f64>() / frames as f64;
            let spread: f64 = row.iter().map(|&x| (f64::from(x) - mean).powi(2)).sum();
            let deviation = (spread / (frames.max(2) - 1) as f64).sqrt() + 1e-5;
            for x in row {
                *x = ((f64::from(*x) - mean) / deviation) as f32;
            }
        }
        Features { data, frames }
    }

    /// Windowed, pre-emphasised samples centred on frame `f`; outside the clip counts as silence.
    fn load_frame(&self, samples: &[f32], f: usize, out: &mut [f32; FFT]) {
        let start = (f * HOP) as isize - (FFT / 2) as isize;
        for (i, o) in out.iter_mut().enumerate() {
            let at = start + i as isize;
            let w = self.window[i];
            *o = if w == 0.0 || at < 0 || at as usize >= samples.len() {
                0.0
            } else {
                let at = at as usize;
                let previous = if at == 0 { 0.0 } else { samples[at - 1] };
                (samples[at] - PREEMPHASIS * previous) * w
            };
        }
    }

    fn fft(&self, re: &mut [f32; FFT], im: &mut [f32; FFT]) {
        for (i, &j) in self.bit_reversed.iter().enumerate() {
            let j = j as usize;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut half = 1;
        while half < FFT {
            let stride = FFT / 2 / half;
            for block in (0..FFT).step_by(half * 2) {
                for k in 0..half {
                    let (wr, wi) = self.twiddles[k * stride];
                    let (a, b) = (block + k, block + k + half);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            half *= 2;
        }
    }
}

/// Triangular filters on the Slaney mel scale, area-normalised (librosa's defaults).
fn slaney_filters() -> Vec<Filter> {
    const LINEAR_STEP: f64 = 200.0 / 3.0;
    const BREAK_HZ: f64 = 1000.0;
    let break_mel = BREAK_HZ / LINEAR_STEP;
    let log_step = 6.4f64.ln() / 27.0;
    let to_mel = |hz: f64| if hz < BREAK_HZ { hz / LINEAR_STEP } else { break_mel + (hz / BREAK_HZ).ln() / log_step };
    let to_hz = |mel: f64| if mel < break_mel { mel * LINEAR_STEP } else { BREAK_HZ * ((mel - break_mel) * log_step).exp() };

    let top = to_mel(SAMPLE_RATE as f64 / 2.0);
    let edges: Vec<f64> = (0..BANDS + 2).map(|i| to_hz(top * i as f64 / (BANDS + 1) as f64)).collect();
    let bin_hz = SAMPLE_RATE as f64 / FFT as f64;
    (0..BANDS)
        .map(|b| {
            let (low, mid, high) = (edges[b], edges[b + 1], edges[b + 2]);
            let weight = |bin: usize| {
                let hz = bin as f64 * bin_hz;
                let rising = (hz - low) / (mid - low);
                let falling = (high - hz) / (high - mid);
                rising.min(falling).max(0.0) * 2.0 / (high - low)
            };
            let first_bin = (0..BINS).find(|&k| weight(k) > 0.0).unwrap_or(0);
            let weights = (first_bin..BINS).map(weight).take_while(|&w| w > 0.0).map(|w| w as f32).collect();
            Filter { first_bin, weights }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pure_tone_lands_in_its_band() {
        let frontend = MelFrontend::new();
        let tone = |hz: f64| -> Vec<f32> {
            (0..SAMPLE_RATE)
                .map(|n| {
                    // Half silence, so per-band normalisation has something to compare against.
                    let on = f64::from(u8::from(n >= SAMPLE_RATE / 2));
                    (0.5 * on * (2.0 * PI * hz * n as f64 / SAMPLE_RATE as f64).sin()) as f32
                })
                .collect()
        };
        let raw_peak = |hz: f64| {
            let mut re = [0f32; FFT];
            let mut im = [0f32; FFT];
            frontend.load_frame(&tone(hz), 75, &mut re);
            frontend.fft(&mut re, &mut im);
            (0..BINS).max_by(|&a, &b| (re[a].hypot(im[a])).total_cmp(&re[b].hypot(im[b]))).unwrap()
        };
        assert_eq!(raw_peak(1000.0), 32);
        assert_eq!(raw_peak(4000.0), 128);
    }

    #[test]
    fn paired_frames_match_a_direct_transform() {
        let frontend = MelFrontend::new();
        let noise: Vec<f32> = (0..5 * HOP + 37)
            .scan(1u32, |s, _| {
                *s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                Some((*s >> 16) as f32 / 65_536.0 - 0.5)
            })
            .collect();
        let features = frontend.compute(&noise);
        assert_eq!(features.frames, 5);
        for band in features.data.chunks_exact(5) {
            let mean: f32 = band.iter().sum::<f32>() / 5.0;
            let variance: f32 = band.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / 4.0;
            assert!(mean.abs() < 1e-3 && (variance - 1.0).abs() < 0.01, "{mean} {variance}");
        }

        // Frame 3 is the imaginary half of the second pair: compare it with a plain O(n²) DFT.
        let mut frame = [0f32; FFT];
        frontend.load_frame(&noise, 3, &mut frame);
        let (mut a, mut b) = ([0f32; FFT], [0f32; FFT]);
        frontend.load_frame(&noise, 2, &mut a);
        b.copy_from_slice(&frame);
        frontend.fft(&mut a, &mut b);
        for k in [1usize, 17, 100, 255] {
            let (mut dr, mut di) = (0f64, 0f64);
            for (n, &x) in frame.iter().enumerate() {
                let angle = -2.0 * PI * (k * n) as f64 / FFT as f64;
                dr += f64::from(x) * angle.cos();
                di += f64::from(x) * angle.sin();
            }
            let (pr, pi) = (0.5 * (b[k] + b[FFT - k]), 0.5 * (a[FFT - k] - a[k]));
            assert!((f64::from(pr) - dr).abs() < 1e-3 && (f64::from(pi) - di).abs() < 1e-3);
        }
    }

    #[test]
    fn clips_shorter_than_a_frame_are_empty() {
        assert_eq!(MelFrontend::new().compute(&[0.1; 100]).frames, 0);
    }
}
