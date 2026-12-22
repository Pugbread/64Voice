//! Beam search for token-and-duration transducers (Parakeet TDT).
//!
//! Every step the network scores the next token and how many encoder frames to skip after it. Hypotheses
//! can therefore sit at different frames; they are kept in one bucket per frame and only compared where
//! that is fair. In clear speech one hypothesis is far ahead of the rest and the search costs the same as
//! greedy decoding; it widens only where the audio is ambiguous or a dictionary term is in play.

use std::collections::VecDeque;
use std::rc::Rc;

use super::bias::{Bias, BiasState};
use super::vocab::Vocab;

/// The prediction and joint networks, abstracted so the search can be tested without a model.
pub trait Transducer {
    type State;
    type Error;
    /// Prediction-network output after `token`, or at the very start of a dictation.
    fn predict(&mut self, token: usize, after: Option<&Self::State>) -> Result<Self::State, Self::Error>;
    /// Unnormalised scores for `frame`: vocabulary (blank last) followed by the durations.
    fn joint(&mut self, frame: usize, state: &Self::State, scores: &mut Vec<f32>) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug)]
pub struct BeamConfig {
    /// Hypotheses expanded per frame.
    pub width: usize,
    /// Hypotheses this far (nats) behind the best comparable one are dropped.
    pub margin: f32,
    /// How much less likely than the favourite another choice may be to get explored. With 0 the search only
    /// ever leaves the greedy path to spell a dictionary term, so it can't lose or swap any other word.
    pub spread: f32,
    /// Tokens that continue a dictionary term are explored down to this log-probability.
    pub favoured_floor: f32,
}

impl BeamConfig {
    /// For the transcript itself. A little wider than greedy, which gets a few more words right.
    pub const PLAIN: Self = Self { width: 4, margin: 6.0, spread: 0.7, favoured_floor: 0.0 };
}

impl Default for BeamConfig {
    fn default() -> Self {
        Self { width: 4, margin: 6.0, spread: 0.0, favoured_floor: -10.0 }
    }
}

const MAX_SYMBOLS_PER_FRAME: u8 = 10;

struct Link {
    token: Token,
    previous: Option<Rc<Link>>,
}

struct Hypothesis<S> {
    tokens: Option<Rc<Link>>,
    /// Identifies the token sequence, to merge duplicates.
    hash: u64,
    /// Log-probability plus the bias bonus.
    score: f32,
    bias: BiasState,
    /// Prediction state before the last token…
    state: Option<Rc<S>>,
    /// …which still has to be fed to the network (done only if this hypothesis is expanded).
    unread: Option<u16>,
    symbols: u8,
}

impl<S> Hypothesis<S> {
    /// The score without any bonus for a dictionary term that isn't complete yet.
    fn settled(&self) -> f32 {
        self.score - self.bias.provisional()
    }
}

impl<S> Clone for Hypothesis<S> {
    fn clone(&self) -> Self {
        Self {
            tokens: self.tokens.clone(),
            hash: self.hash,
            score: self.score,
            bias: self.bias,
            state: self.state.clone(),
            unread: self.unread,
            symbols: self.symbols,
        }
    }
}

/// Decoder memory carried from one stretch of a long dictation to the next.
pub struct Carry<S> {
    state: Option<Rc<S>>,
    unread: Option<u16>,
    /// Frames the last token reached past the end of its stretch.
    overshoot: usize,
}

impl<S> Default for Carry<S> {
    fn default() -> Self {
        Self { state: None, unread: None, overshoot: 0 }
    }
}

impl<S> Clone for Carry<S> {
    fn clone(&self) -> Self {
        Self { state: self.state.clone(), unread: self.unread, overshoot: self.overshoot }
    }
}

/// One emitted token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub id: usize,
    /// The encoder frame at which it was heard.
    pub frame: usize,
}

pub struct Decoded<S> {
    pub tokens: Vec<Token>,
    pub carry: Carry<S>,
}

/// Decodes encoder frames `start..end`. `cancelled` is polled between frames and ends the search early.
pub fn decode<T: Transducer>(
    network: &mut T,
    vocab: &Vocab,
    bias: Option<&Bias>,
    config: &BeamConfig,
    (start, end): (usize, usize),
    carry: &Carry<T::State>,
    cancelled: &dyn Fn() -> bool,
) -> Result<Decoded<T::State>, T::Error> {
    let first = Hypothesis {
        tokens: None,
        hash: 0,
        score: 0.0,
        bias: BiasState::default(),
        state: carry.state.clone(),
        unread: carry.unread,
        symbols: 0,
    };
    // `waiting[i]` holds the hypotheses at frame `t + i`.
    let mut waiting: VecDeque<Vec<Hypothesis<T::State>>> = VecDeque::from([vec![]]);
    let mut finished: Vec<(usize, Hypothesis<T::State>)> = Vec::new();
    let mut t = start + carry.overshoot;
    if t >= end {
        finished.push((t, first));
    } else {
        waiting[0].push(first);
    }

    let blank = vocab.blank();
    let mut scores = Vec::new();
    let mut candidates: Vec<(usize, f32)> = Vec::new();
    while t < end && !cancelled() {
        let Some(mut here) = waiting.pop_front() else { break };
        // Tokens with duration 0 stay on the frame, so it is worked through in rounds.
        while !here.is_empty() {
            // A hypothesis further along has paid for more frames already, so falling behind it is conclusive.
            let ahead = waiting.iter().flatten().chain(finished.iter().map(|(_, h)| h));
            let ahead = ahead.map(Hypothesis::settled).fold(f32::NEG_INFINITY, f32::max);
            prune(&mut here, config, ahead);
            let mut again: Vec<Hypothesis<T::State>> = Vec::new();
            for mut hyp in std::mem::take(&mut here) {
                if hyp.unread.is_some() || hyp.state.is_none() {
                    let token = hyp.unread.take().map_or(blank, usize::from);
                    hyp.state = Some(Rc::new(network.predict(token, hyp.state.as_deref())?));
                }
                let state = hyp.state.as_ref().expect("just computed");
                network.joint(t, state, &mut scores)?;
                let (tokens, durations) = scores.split_at_mut(blank + 1);
                log_softmax(tokens);
                log_softmax(durations);

                let mut place = |frames: usize, h: Hypothesis<T::State>, again: &mut Vec<_>| {
                    if t + frames >= end {
                        finished.push((t + frames, h));
                    } else if frames == 0 {
                        again.push(h);
                    } else {
                        while waiting.len() < frames {
                            waiting.push_back(Vec::new());
                        }
                        waiting[frames - 1].push(h);
                    }
                };

                let favourite = tokens.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let floor = favourite - config.spread;
                let closeness = |b: &BiasState| if b.is_in_term() { CLOSE } else { config.spread.min(CLOSE) };

                // Blank: nothing was said here, move on by at least one frame. Inside a term the next letters
                // may simply come a little later.
                if tokens[blank] >= floor || hyp.bias.is_in_term() {
                    for (frames, log_prob) in best_durations(durations, 1, closeness(&hyp.bias)) {
                        let mut next = hyp.clone();
                        next.score += tokens[blank] + log_prob;
                        next.symbols = 0;
                        place(frames, next, &mut again);
                    }
                }

                candidates.clear();
                candidates.extend(tokens[..blank].iter().copied().enumerate().filter(|&(_, p)| p >= floor));
                if let Some(bias) = bias {
                    bias.favoured(&hyp.bias, vocab, |token| {
                        let p = tokens[token];
                        if p < floor && p >= config.favoured_floor {
                            candidates.push((token, p));
                        }
                    });
                }
                candidates.sort_by_key(|c| c.0);
                candidates.dedup_by_key(|c| c.0);
                let at_least = usize::from(hyp.symbols + 1 >= MAX_SYMBOLS_PER_FRAME);
                for &(token, token_log_prob) in &candidates {
                    let (bias_state, gain) = match bias {
                        Some(bias) => bias.step(&hyp.bias, vocab, token, favourite - token_log_prob),
                        None => (hyp.bias, 0.0),
                    };
                    for (frames, log_prob) in best_durations(durations, at_least, closeness(&bias_state)) {
                        let next = Hypothesis {
                            tokens: Some(Rc::new(Link { token: Token { id: token, frame: t }, previous: hyp.tokens.clone() })),
                            hash: extend_hash(hyp.hash, token),
                            score: hyp.score + token_log_prob + log_prob + gain,
                            bias: bias_state,
                            state: hyp.state.clone(),
                            unread: Some(token as u16),
                            symbols: if frames == 0 { hyp.symbols + 1 } else { 0 },
                        };
                        place(frames, next, &mut again);
                    }
                }
            }
            here = again;
        }
        t += 1;
        if waiting.is_empty() {
            waiting.push_back(Vec::new());
        }
    }

    let settle = |h: &Hypothesis<T::State>| h.score + bias.map_or(0.0, |b| b.finish(&h.bias));
    // Cancelled searches have no finished hypothesis; whatever is waiting will do.
    let unfinished = waiting.into_iter().flatten().map(|h| (end, h));
    let best = finished.into_iter().chain(unfinished).max_by(|(_, a), (_, b)| settle(a).total_cmp(&settle(b)));
    let Some((reached, best)) = best else {
        return Ok(Decoded { tokens: Vec::new(), carry: carry.clone() });
    };
    let mut tokens = Vec::new();
    let mut link = best.tokens.as_ref();
    while let Some(l) = link {
        tokens.push(l.token);
        link = l.previous.as_ref();
    }
    tokens.reverse();
    Ok(Decoded { tokens, carry: Carry { state: best.state, unread: best.unread, overshoot: reached - end } })
}

/// Merges hypotheses with identical text and keeps the best few.
///
/// Half of a dictionary term can look much better than it turns out to be. So that the transcript without
/// the term is still around when it falls through, the best hypothesis that owes nothing to an unfinished
/// term is always kept as well.
fn prune<S>(hyps: &mut Vec<Hypothesis<S>>, config: &BeamConfig, ahead: f32) {
    hyps.sort_by(|a, b| b.score.total_cmp(&a.score));
    let best = hyps.iter().map(Hypothesis::settled).fold(ahead, f32::max);
    let mut kept = 0;
    let mut has_settled = false;
    for i in 0..hyps.len() {
        let h = &hyps[i];
        let is_settled = h.bias.provisional() == 0.0;
        let has_room = if is_settled && !has_settled { true } else { kept < config.width };
        if !has_room || h.score < best - config.margin || hyps[..kept].iter().any(|k| k.hash == h.hash) {
            continue;
        }
        has_settled |= is_settled;
        hyps.swap(kept, i);
        kept += 1;
    }
    hyps.truncate(kept);
}

/// Durations this close to the best one are worth trying.
const CLOSE: f32 = 1.5;

/// The most likely duration of at least `minimum`, plus the runner-up if it is less than `close` behind.
fn best_durations(log_probs: &[f32], minimum: usize, close: f32) -> impl Iterator<Item = (usize, f32)> {
    let mut best = (minimum, f32::NEG_INFINITY);
    let mut second = best;
    for (d, &p) in log_probs.iter().enumerate().skip(minimum) {
        if p > best.1 {
            second = best;
            best = (d, p);
        } else if p > second.1 {
            second = (d, p);
        }
    }
    std::iter::once(best).chain((second.1 > best.1 - close).then_some(second))
}

fn log_softmax(scores: &mut [f32]) {
    let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = scores.iter().map(|&s| (s - max).exp()).sum();
    let norm = max + sum.ln();
    for s in scores {
        *s -= norm;
    }
}

fn extend_hash(hash: u64, token: usize) -> u64 {
    (hash.rotate_left(5) ^ (token as u64 + 1)).wrapping_mul(0x517c_c1b7_2722_0a95)
}

#[cfg(test)]
mod tests {
    use super::super::splice::TimedText;
    use super::super::bias::BiasStrength;
    use super::super::vocab::tests::toy;
    use super::*;

    /// Scripted network: per frame a list of (token, probability); one frame per token. After a token was
    /// said on a frame the network moves on, so state = number of tokens spoken so far.
    struct Script {
        frames: Vec<Vec<(usize, f32)>>,
        vocab: usize,
        predictions: usize,
    }

    impl Transducer for Script {
        type State = usize;
        type Error = String;
        fn predict(&mut self, _token: usize, after: Option<&usize>) -> Result<usize, String> {
            self.predictions += 1;
            Ok(after.map_or(0, |n| n + 1))
        }
        fn joint(&mut self, frame: usize, _state: &usize, scores: &mut Vec<f32>) -> Result<(), String> {
            scores.clear();
            scores.resize(self.vocab, 1e-9f32.ln());
            for &(token, p) in &self.frames[frame] {
                scores[token] = p.ln();
            }
            scores.extend([1e-9f32.ln(), 0.0, 1e-9f32.ln()]); // durations: always one frame
            Ok(())
        }
    }

    // 0 "▁row" 1 "▁blocks" 2 "▁Rob" 3 "lox" 4 blank
    const PIECES: [&str; 4] = ["▁row", "▁blocks", "▁Rob", "lox"];

    fn ambiguous() -> Script {
        Script {
            frames: vec![vec![(0, 0.9), (2, 0.1)], vec![(4, 1.0)], vec![(1, 0.9), (3, 0.1)], vec![(4, 1.0)]],
            vocab: 5,
            predictions: 0,
        }
    }

    fn text(script: &mut Script, terms: &[&str]) -> String {
        let vocab = toy(&PIECES);
        let strength = BiasStrength { reward: 1.0, per_char: 1.0, max: 9.0 };
        let bias = Bias::new(terms.iter().copied(), strength);
        let end = script.frames.len();
        let d = decode(script, &vocab, bias.as_ref(), &BeamConfig::default(), (0, end), &Carry::default(), &|| false)
            .unwrap();
        TimedText::new(&d.tokens, &vocab).text
    }

    #[test]
    fn without_a_dictionary_the_likeliest_words_win() {
        assert_eq!(text(&mut ambiguous(), &[]), " row blocks");
    }

    #[test]
    fn a_dictionary_term_wins_when_the_audio_allows_it() {
        assert_eq!(text(&mut ambiguous(), &["Roblox"]), " Roblox");
    }

    #[test]
    fn clear_speech_beats_the_dictionary() {
        let mut clear = ambiguous();
        clear.frames[0] = vec![(0, 0.99999), (2, 0.00001)];
        clear.frames[2] = vec![(1, 0.99999), (3, 0.00001)];
        assert_eq!(text(&mut clear, &["Roblox"]), " row blocks");
    }

    #[test]
    fn confident_audio_costs_one_prediction_per_token() {
        let mut clear = ambiguous();
        clear.frames[0] = vec![(0, 1.0)];
        clear.frames[2] = vec![(1, 1.0)];
        assert_eq!(text(&mut clear, &[]), " row blocks");
        assert_eq!(clear.predictions, 3);
    }

    #[test]
    fn a_long_dictation_can_be_decoded_in_stretches() {
        let vocab = toy(&PIECES);
        let mut script = ambiguous();
        let config = BeamConfig::default();
        let never = || false;
        let a = decode(&mut script, &vocab, None, &config, (0, 2), &Carry::default(), &never).unwrap();
        let b = decode(&mut script, &vocab, None, &config, (2, 4), &a.carry, &never).unwrap();
        let text = |tokens| TimedText::new(tokens, &vocab).text;
        assert_eq!(text(&a.tokens) + &text(&b.tokens), " row blocks");
    }

    #[test]
    fn a_stuck_network_still_terminates() {
        /// Always says token 0 with duration 0.
        struct Stuck;
        impl Transducer for Stuck {
            type State = ();
            type Error = ();
            fn predict(&mut self, _: usize, _: Option<&()>) -> Result<(), ()> {
                Ok(())
            }
            fn joint(&mut self, _: usize, _: &(), scores: &mut Vec<f32>) -> Result<(), ()> {
                scores.clear();
                scores.extend([9.0, 0.0, 0.0, 0.0, 0.0, 9.0, 0.0, 0.0]);
                Ok(())
            }
        }
        let vocab = toy(&PIECES);
        let d = decode(&mut Stuck, &vocab, None, &BeamConfig::default(), (0, 3), &Carry::default(), &|| false).unwrap();
        assert!(d.tokens.len() <= 3 * MAX_SYMBOLS_PER_FRAME as usize);
    }

    #[test]
    fn cancelling_stops_the_search() {
        let vocab = toy(&PIECES);
        let mut script = ambiguous();
        let d = decode(&mut script, &vocab, None, &BeamConfig::default(), (0, 4), &Carry::default(), &|| true);
        assert!(d.unwrap().tokens.is_empty());
    }
}
