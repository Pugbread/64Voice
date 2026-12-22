//! The three short sounds, synthesised so there are no audio files to ship or license.

use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Start,
    Stop,
    Error,
}

const RATE: u32 = 44_100;

/// One struck note: when it starts (s), its pitch (Hz), how fast it fades (s) and its loudness.
type Note = (f32, f32, f32, f32);

/// A complete 16-bit mono WAV file.
pub fn wav(sound: Sound) -> Vec<u8> {
    let (length, notes): (f32, &[Note]) = match sound {
        Sound::Start => (0.13, &[(0.0, 880.0, 0.020, 0.16), (0.035, 1318.5, 0.026, 0.16)]),
        Sound::Stop => (0.13, &[(0.0, 1318.5, 0.020, 0.14), (0.035, 880.0, 0.026, 0.14)]),
        Sound::Error => (0.30, &[(0.0, 392.0, 0.045, 0.20), (0.11, 311.1, 0.055, 0.20)]),
    };
    let count = (length * RATE as f32) as u32;
    let mut out = Vec::with_capacity(44 + count as usize * 2);
    out.extend(b"RIFF");
    out.extend((36 + count * 2).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes()); // PCM
    out.extend(1u16.to_le_bytes()); // mono
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend((count * 2).to_le_bytes());
    for i in 0..count {
        let t = i as f32 / RATE as f32;
        let mut x = 0.0;
        for &(start, pitch, fade, volume) in notes {
            let t = t - start;
            if t >= 0.0 {
                let attack = (t / 0.003).min(1.0);
                let tone = (TAU * pitch * t).sin() + 0.25 * (TAU * pitch * 2.0 * t).sin() * (-t / (fade * 0.5)).exp();
                x += volume * attack * (-t / fade).exp() * tone;
            }
        }
        let end = ((length - t) / 0.01).min(1.0); // no click at the end
        out.extend(((x * end * 32_767.0) as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_valid_quiet_and_end_softly() {
        for sound in [Sound::Start, Sound::Stop, Sound::Error] {
            let bytes = wav(sound);
            assert_eq!(bytes.len() as u32, u32::from_le_bytes(bytes[4..8].try_into().unwrap()) + 8);
            let clip = super::super::wav::read(&bytes).unwrap();
            let peak = clip.iter().fold(0f32, |m, x| m.max(x.abs()));
            assert!((0.05..0.4).contains(&peak), "{sound:?} {peak}");
            assert!(clip.last().unwrap().abs() < 0.01);
        }
    }
}
