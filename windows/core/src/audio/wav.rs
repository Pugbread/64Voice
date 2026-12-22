//! Just enough WAV reading for `--transcribe`: PCM 16/24/32-bit and 32-bit float, any rate and channel count.

use super::resample::Resampler;

/// Returns the clip as 16 kHz mono.
pub fn read(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let mut format = None;
    let mut rest = &bytes[12..];
    while rest.len() >= 8 {
        let length = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]) as usize;
        let id = &rest[..4];
        let body = &rest[8..(8 + length.min(rest.len() - 8))];
        if id == b"fmt " && body.len() >= 16 {
            let mut tag = u16_at(body, 0);
            if tag == 0xFFFE && body.len() >= 26 {
                tag = u16_at(body, 24); // WAVE_FORMAT_EXTENSIBLE keeps the real tag in the sub-format GUID.
            }
            let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            format = Some((tag, u16_at(body, 2) as usize, rate, u16_at(body, 14)));
        } else if id == b"data" {
            let (tag, channels, rate, bits) = format.ok_or("no format before the audio data")?;
            if channels == 0 || !(4_000..=768_000).contains(&rate) {
                return Err(format!("unsupported format: {channels} channels at {rate} Hz"));
            }
            let samples: Vec<f32> = match (tag, bits) {
                (1, 16) => body.chunks_exact(2).map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0).collect(),
                (1, 24) => body
                    .chunks_exact(3)
                    .map(|b| i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0)
                    .collect(),
                (1, 32) => body
                    .chunks_exact(4)
                    .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0)
                    .collect(),
                (3, 32) => body.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect(),
                _ => return Err(format!("unsupported encoding: format {tag}, {bits} bits")),
            };
            let mono: Vec<f32> =
                samples.chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32).collect();
            let mut resampler = Resampler::new(rate);
            let mut out = Vec::new();
            resampler.push(&mono, &mut out);
            resampler.flush(&mut out);
            return Ok(out);
        }
        let step = 8 + length + (length & 1);
        rest = rest.get(step..).unwrap_or(&[]);
    }
    Err("no audio data".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0\x01\0".to_vec();
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn mixes_down_and_skips_unknown_chunks() {
        assert_eq!(read(&wav(2, 16_000, &[16_384, 0, -16_384, -16_384])).unwrap(), [0.25, -0.5]);
    }

    #[test]
    fn refuses_nonsense() {
        assert!(read(b"hello").is_err());
        assert!(read(&wav(0, 16_000, &[])).is_err());
        assert!(read(&wav(1, 0, &[1])).is_err());
    }
}
