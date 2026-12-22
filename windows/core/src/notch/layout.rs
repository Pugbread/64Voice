//! Sizes inside the pill and the words of the live transcript. All in points; the same numbers as on the Mac.

use super::Phase;

pub const HEIGHT: f64 = 40.0;
pub const MAX_WIDTH: f64 = 360.0;
/// Transparent space around the pill: room for the shadow, the overshoot and the shake.
pub const MARGIN_X: f64 = 44.0;
pub const MARGIN_Y: f64 = 36.0;
pub const FONT_SIZE: f64 = 13.0;

pub const BARS: usize = 9;
pub const BAR_WIDTH: f64 = 3.0;
pub const BAR_GAP: f64 = 2.5;
pub const WAVE_WIDTH: f64 = BARS as f64 * BAR_WIDTH + (BARS - 1) as f64 * BAR_GAP;
const DOTS_WIDTH: f64 = 30.0;

/// `[pad][leading][gap][center][gap][text][pad]`
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Metrics {
    pub pad_leading: f64,
    /// Recording dot or badge.
    pub leading: f64,
    pub gap1: f64,
    /// Waveform or dots.
    pub center: f64,
    pub gap2: f64,
    pub text: f64,
    pub pad_trailing: f64,
    pub text_overflows: bool,
}

impl Metrics {
    pub fn new(phase: &Phase, text_width: f64) -> Self {
        let mut m = match phase {
            Phase::Listening => {
                Self { pad_leading: 16.0, leading: 8.0, gap1: 10.0, center: WAVE_WIDTH, pad_trailing: 16.0, ..Self::default() }
            }
            Phase::Transcribing => Self { pad_leading: 15.0, center: DOTS_WIDTH, pad_trailing: 15.0, ..Self::default() },
            Phase::Done => Self { pad_leading: 9.0, leading: 22.0, pad_trailing: 9.0, ..Self::default() },
            Phase::Error(_) => Self { pad_leading: 9.0, leading: 22.0, pad_trailing: 16.0, ..Self::default() },
        };
        if text_width > 0.0 {
            match phase {
                Phase::Listening => (m.gap2, m.pad_trailing) = (11.0, 17.0),
                Phase::Transcribing => (m.gap2, m.pad_trailing) = (10.0, 17.0),
                Phase::Error(_) => m.gap1 = 9.0,
                Phase::Done => return m,
            }
            let available = MAX_WIDTH - m.width();
            m.text = text_width.min(available);
            m.text_overflows = text_width > available + 0.5;
        }
        m
    }

    pub fn width(&self) -> f64 {
        self.pad_leading + self.leading + self.gap1 + self.center + self.gap2 + self.text + self.pad_trailing
    }

    pub fn center_x(&self) -> f64 {
        self.pad_leading + self.leading + self.gap1
    }

    pub fn text_x(&self) -> f64 {
        self.center_x() + self.center + self.gap2
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub width: f64,
    /// When it first appeared, so it can fade in while its neighbours stay.
    pub since: f64,
}

/// The words on screen. Each update keeps the words that didn't change.
#[derive(Default)]
pub struct Transcript {
    pub words: Vec<Word>,
    pub space: f64,
}

/// How many words may have been dropped or replaced in one place.
const REVISION: usize = 3;

impl Transcript {
    /// Returns the width by which the end of the line moved to the right.
    pub fn update(&mut self, text: &str, now: f64, measure: impl Fn(&str) -> f64) -> f64 {
        self.space = measure(" ");
        let old_width = self.width();
        let tokens: Vec<&str> = text.split_whitespace().collect();
        let mut old = std::mem::take(&mut self.words);
        // The head of a long line isn't kept; find where the old words begin in the new text.
        let start = align(&old, &tokens);
        let mut next = 0;
        for (j, token) in tokens.iter().enumerate().skip(start) {
            let found = (next..old.len().min(next + REVISION)).find(|&i| old[i].text == *token);
            if let Some(i) = found {
                next = i + 1;
                let word = Word { text: std::mem::take(&mut old[i].text), ..old[i] };
                self.words.push(word);
            } else {
                self.words.push(Word { text: (*token).to_owned(), width: measure(token), since: now });
                // Replaced in place: stay in step with what follows.
                if tokens.get(j + 1).is_some_and(|t| old.get(next + 1).is_some_and(|o| o.text == *t)) {
                    next += 1;
                }
            }
        }
        // Keep what can be seen, plus some slack for the fade on the left.
        let mut width = 0.0;
        let visible = self.words.iter().rev().take_while(|w| {
            width += w.width + self.space;
            width - w.width < MAX_WIDTH + 60.0
        });
        let hidden = self.words.len() - visible.count();
        self.words.drain(..hidden);
        (self.width() - old_width).max(0.0)
    }

    pub fn width(&self) -> f64 {
        let spaces = self.words.len().saturating_sub(1) as f64 * self.space;
        self.words.iter().map(|w| w.width).sum::<f64>() + spaces
    }
}

/// Index in `tokens` where the first few of the `old` words are found again; far enough back that the line is
/// full either way.
fn align(old: &[Word], tokens: &[&str]) -> usize {
    const PROBE: usize = 3;
    // Short lines still start with the first word of the dictation.
    let latest = tokens.len().saturating_sub(old.len() + 12);
    if latest == 0 && old.first().is_none_or(|w| tokens.first() == Some(&w.text.as_str())) {
        return 0;
    }
    let probe = &old[..old.len().min(PROBE)];
    let matches = |j: usize| !probe.is_empty() && probe.iter().zip(&tokens[j..]).filter(|(o, t)| o.text == **t).count() == probe.len();
    (0..tokens.len()).rev().find(|&j| matches(j)).unwrap_or_else(|| tokens.len().saturating_sub(80))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(text: &str) -> f64 {
        text.chars().count() as f64 * 7.0
    }

    #[test]
    fn the_pill_never_exceeds_its_maximum() {
        for phase in [Phase::Listening, Phase::Transcribing, Phase::Error("x".into())] {
            for text in [0.0, 40.0, 5000.0] {
                let m = Metrics::new(&phase, text);
                assert!(m.width() <= MAX_WIDTH + 1e-9 && m.text >= 0.0);
                assert_eq!(m.text_overflows, text > 1000.0);
            }
        }
        assert_eq!(Metrics::new(&Phase::Listening, 0.0).width(), 16.0 + 8.0 + 10.0 + 47.0 + 16.0);
        assert_eq!(Metrics::new(&Phase::Done, 50.0).width(), HEIGHT);
    }

    #[test]
    fn unchanged_words_keep_their_age() {
        let mut t = Transcript::default();
        let ages = |t: &Transcript| t.words.iter().map(|w| w.since).collect::<Vec<_>>();
        assert!(t.update("make a new", 1.0, measure) > 0.0);
        t.update("make a new look up", 2.0, measure);
        assert_eq!(ages(&t), [1.0, 1.0, 1.0, 2.0, 2.0]);
        t.update("make a new lookup for", 3.0, measure);
        assert_eq!(ages(&t), [1.0, 1.0, 1.0, 3.0, 3.0]);
        t.update("Make a new lookup for me", 4.0, measure);
        assert_eq!(ages(&t), [4.0, 1.0, 1.0, 3.0, 3.0, 4.0]);
        assert_eq!(t.update("", 5.0, measure), 0.0);
        assert!(t.words.is_empty());
    }

    #[test]
    fn long_dictations_keep_only_what_fits() {
        let mut t = Transcript::default();
        let words: Vec<String> = (0..200).map(|i| format!("word{i}")).collect();
        for n in 1..=200 {
            t.update(&words[..n].join(" "), n as f64, measure);
        }
        assert!(t.width() < MAX_WIDTH + 130.0 && t.width() > MAX_WIDTH);
        assert_eq!(t.words.last().unwrap().text, "word199");
        let ages: Vec<_> = t.words.iter().map(|w| w.since).collect();
        assert!(ages.windows(2).all(|w| w[0] < w[1]), "nothing was faded in twice: {ages:?}");
    }
}
