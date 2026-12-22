//! Turns recorded audio into text, including recordings of any length.
//!
//! The encoder's cost and memory grow faster than the length of the audio, so long dictations are worked
//! off in stretches while the user is still talking. A stretch ends in a pause, is encoded with some audio
//! on both sides, and the decoder's memory carries over, so the seams don't show in the text. When the
//! user stops, only what was said since the last pause is left to do.

use super::decoder::{BeamConfig, Carry, decode};
use super::mel::{MelFrontend, SAMPLE_RATE};
use super::model::{Cancel, Encoded, Load, Networks, Prediction, SUBSAMPLING, SpeechError};
use super::splice::{TimedText, Vocabulary, splice};

/// Samples per encoder frame. Stretches start and end on multiples of this.
const FRAME: usize = SUBSAMPLING * super::mel::HOP;
/// Audio before a stretch that is encoded again for context.
const LEFT_CONTEXT: usize = 30 * FRAME; // 2.4 s
/// Audio that must follow a pause before the text up to it is final.
const RIGHT_CONTEXT: usize = 12 * FRAME; // ~1 s
/// A stretch is not closed before it has this much audio…
const SHORTEST: usize = 100 * FRAME; // 8 s
/// …and is cut at its quietest moment if it reaches this without a pause.
const LONGEST: usize = 300 * FRAME; // 24 s

/// Clips shorter than this contain nothing useful.
const MINIMUM: usize = SAMPLE_RATE / 4;
/// Shorter clips are padded with silence.
const PADDED_MINIMUM: usize = SAMPLE_RATE;

/// Progress through one recording.
#[derive(Default)]
pub struct Dictation {
    /// Text of the stretches that are done.
    text: String,
    /// First sample that is not covered by them.
    from: usize,
    carry: Carry<Prediction>,
}

impl Dictation {
    /// Seconds of audio whose text is final.
    pub fn settled_seconds(&self) -> f64 {
        self.from as f64 / SAMPLE_RATE as f64
    }

    /// Samples still to be transcribed out of a recording of `length` samples.
    pub fn open_samples(&self, length: usize) -> usize {
        length.saturating_sub(self.from)
    }
}

pub struct Recognizer {
    networks: Networks,
    mel: MelFrontend,
    /// For the search that listens for dictionary terms.
    pub beam: BeamConfig,
}

impl Recognizer {
    pub fn load(options: &Load) -> Result<Self, SpeechError> {
        let networks = Networks::load(options)?;
        let mut recognizer = Self { networks, mel: MelFrontend::new(), beam: BeamConfig::default() };
        // The first run allocates and initialises everything lazily; do that now rather than on the first dictation.
        recognizer.transcribe(&vec![0.0; 2 * SAMPLE_RATE], None, &Cancel::default())?;
        Ok(recognizer)
    }

    /// Transcribes a complete recording.
    pub fn transcribe(&mut self, audio: &[f32], words: Option<&Vocabulary>, cancel: &Cancel) -> Result<String, SpeechError> {
        self.finish(&mut Dictation::default(), audio, words, cancel)
    }

    /// Text so far of a recording that is still going on. Closes stretches along the way.
    pub fn preview(
        &mut self,
        dictation: &mut Dictation,
        audio: &[f32],
        words: Option<&Vocabulary>,
        cancel: &Cancel,
    ) -> Result<String, SpeechError> {
        self.run(dictation, audio, words, cancel, false)
    }

    /// Final text of a recording.
    pub fn finish(
        &mut self,
        dictation: &mut Dictation,
        audio: &[f32],
        words: Option<&Vocabulary>,
        cancel: &Cancel,
    ) -> Result<String, SpeechError> {
        self.run(dictation, audio, words, cancel, true)
    }

    fn run(
        &mut self,
        dictation: &mut Dictation,
        audio: &[f32],
        words: Option<&Vocabulary>,
        cancel: &Cancel,
        is_final: bool,
    ) -> Result<String, SpeechError> {
        if audio.len() < MINIMUM {
            return Ok(String::new());
        }
        loop {
            if cancel.is_cancelled() {
                return Err(SpeechError::Cancelled);
            }
            let open = &audio[dictation.from.min(audio.len())..];
            let too_long = open.len() > LONGEST;
            let end = dictation.from + open.len().min(LONGEST);
            let cut = if too_long {
                Some(quietest(&open[..LONGEST], SHORTEST, LONGEST - RIGHT_CONTEXT))
            } else if !is_final && open.len() >= SHORTEST + RIGHT_CONTEXT {
                pause(open, SHORTEST, open.len() - RIGHT_CONTEXT)
            } else {
                None
            };

            let window_start = dictation.from.saturating_sub(LEFT_CONTEXT);
            let encoded = self.encode(&audio[window_start..end], cancel)?;
            let mut at = (dictation.from - window_start) / FRAME;
            if let Some(cut) = cut {
                let to = (at + cut / FRAME).min(encoded.frames);
                let (text, carry) = self.decode(&encoded, (at, to), &dictation.carry, words, cancel)?;
                dictation.text += &text;
                dictation.carry = carry;
                dictation.from += cut;
                if too_long {
                    continue;
                }
                at = to;
            }
            let (tail, _) = self.decode(&encoded, (at, encoded.frames), &dictation.carry, words, cancel)?;
            let text = format!("{}{tail}", dictation.text).split_whitespace().collect::<Vec<_>>().join(" ");
            return Ok(match words {
                Some(words) => words.rewriter.apply(&text).into_owned(),
                None => text,
            });
        }
    }

    fn encode(&mut self, audio: &[f32], cancel: &Cancel) -> Result<Encoded, SpeechError> {
        let features = if audio.len() < PADDED_MINIMUM {
            let mut padded = audio.to_vec();
            padded.resize(PADDED_MINIMUM, 0.0);
            self.mel.compute(&padded)
        } else {
            self.mel.compute(audio)
        };
        self.networks.encode(&features, cancel)
    }

    fn decode(
        &mut self,
        encoded: &Encoded,
        frames: (usize, usize),
        carry: &Carry<Prediction>,
        words: Option<&Vocabulary>,
        cancel: &Cancel,
    ) -> Result<(String, Carry<Prediction>), SpeechError> {
        let (mut run, vocab) = self.networks.transducer(encoded);
        let is_cancelled = || cancel.is_cancelled();
        let plain = decode(&mut run, vocab, None, &BeamConfig::PLAIN, frames, carry, &is_cancelled)?;
        let mut text = TimedText::new(&plain.tokens, vocab);
        if let Some(words) = words
            && let Some(bias) = &words.bias
        {
            let biased = decode(&mut run, vocab, Some(bias), &self.beam, frames, carry, &is_cancelled)?;
            text.text = splice(&text, &TimedText::new(&biased.tokens, vocab), &words.rewriter);
        }
        if cancel.is_cancelled() { Err(SpeechError::Cancelled) } else { Ok((text.text, plain.carry)) }
    }
}

/// Mean energy of each encoder frame's worth of audio, smoothed over about 0.3 s.
fn energies(audio: &[f32]) -> Vec<f32> {
    let raw: Vec<f32> =
        audio.chunks_exact(FRAME).map(|c| c.iter().map(|x| x * x).sum::<f32>() / FRAME as f32).collect();
    (0..raw.len())
        .map(|i| {
            let around = &raw[i.saturating_sub(1)..(i + 3).min(raw.len())];
            around.iter().sum::<f32>() / around.len() as f32
        })
        .collect()
}

/// The quietest frame boundary in `from..to` (samples).
fn quietest(audio: &[f32], from: usize, to: usize) -> usize {
    let energies = energies(audio);
    let range = from / FRAME..(to / FRAME).min(energies.len());
    let best = range.min_by(|&a, &b| energies[a].total_cmp(&energies[b])).unwrap_or(from / FRAME);
    (best + 1) * FRAME
}

/// The latest real pause in `from..to`: clearly quieter than the speech around it.
fn pause(audio: &[f32], from: usize, to: usize) -> Option<usize> {
    const QUIETER_THAN_SPEECH: f32 = 0.02; // -17 dB
    let energies = energies(audio);
    let mut sorted = energies.clone();
    sorted.sort_by(f32::total_cmp);
    let speech = sorted.get(sorted.len() * 8 / 10).copied()?;
    let silence = speech * QUIETER_THAN_SPEECH;
    let range = from / FRAME..(to / FRAME).min(energies.len());
    range.rev().find(|&i| energies[i] <= silence).map(|i| (i + 1) * FRAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loud noise with silence at the given second ranges.
    fn speech(seconds: f64, silences: &[(f64, f64)]) -> Vec<f32> {
        let mut state = 7u32;
        (0..(seconds * SAMPLE_RATE as f64) as usize)
            .map(|n| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let t = n as f64 / SAMPLE_RATE as f64;
                let quiet = silences.iter().any(|&(a, b)| t >= a && t < b);
                ((state >> 16) as f32 / 65_536.0 - 0.5) * if quiet { 0.002 } else { 0.4 }
            })
            .collect()
    }

    #[test]
    fn finds_the_latest_pause_in_range() {
        let audio = speech(15.0, &[(3.0, 4.0), (9.0, 9.6), (11.0, 11.6), (14.2, 15.0)]);
        let cut = pause(&audio, SHORTEST, audio.len() - RIGHT_CONTEXT).unwrap() as f64 / SAMPLE_RATE as f64;
        assert!((11.0..11.65).contains(&cut), "{cut}");
    }

    #[test]
    fn talking_without_a_break_has_no_pause_but_still_a_cut() {
        let audio = speech(24.0, &[]);
        assert_eq!(pause(&audio, SHORTEST, audio.len() - RIGHT_CONTEXT), None);
        let cut = quietest(&audio, SHORTEST, LONGEST - RIGHT_CONTEXT);
        assert!((SHORTEST..=LONGEST - RIGHT_CONTEXT + FRAME).contains(&cut));
        assert_eq!(cut % FRAME, 0);
    }

    #[test]
    fn complete_silence_is_not_a_pause_marker_problem() {
        let audio = vec![0.0; 12 * SAMPLE_RATE];
        assert!(pause(&audio, SHORTEST, audio.len() - RIGHT_CONTEXT).is_some());
    }
}
