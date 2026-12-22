//! Nudges the decoder toward dictionary terms.
//!
//! The terms live in a trie of characters, not word pieces, so a term is recognised however the model
//! happens to spell it out ("Rob·lo·x" or "R·ob·lox") and in any letter case.
//!
//! While a hypothesis walks down the trie, the likelihood it gives up by spelling the term instead of what
//! the model would have preferred is paid back, up to a budget that grows with the length of the match, plus
//! a small reward that breaks the tie. All of that is provisional: it becomes permanent only if the whole
//! term ends at a word end and is taken back otherwise, so half-matches never change the transcript. And as
//! only actual losses are paid back, a term the model heard by itself leaves nothing over that could excuse
//! mistakes in the words after it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::vocab::Vocab;

/// How strongly terms are favoured, in nats (natural-log probability).
#[derive(Clone, Copy, Debug)]
pub struct BiasStrength {
    /// Advantage of a term over an equally likely alternative.
    pub reward: f32,
    /// Loss of likelihood that is paid back for each letter or digit matched…
    pub per_char: f32,
    /// …but no more than this for one term, so long phrases can't override clear speech.
    pub max: f32,
}

impl Default for BiasStrength {
    fn default() -> Self {
        Self { reward: 1.0, per_char: 1.0, max: 12.0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Symbol {
    /// Between words: a space, hyphen, dash, slash or underscore.
    Gap,
    /// A letter or digit, lower-cased, or any symbol a term contains.
    Char(char),
}

fn symbols(text: &str) -> impl Iterator<Item = Symbol> + '_ {
    text.chars().flat_map(char::to_lowercase).map(|c| match c {
        ' ' | '-' | '\u{2010}'..='\u{2015}' | '/' | '_' => Symbol::Gap,
        '\u{2019}' => Symbol::Char('\''),
        c => Symbol::Char(c),
    })
}

struct Node {
    children: Vec<(Symbol, u32)>,
    is_end: bool,
    /// Most loss that is paid back to a hypothesis that has matched up to here.
    budget: f32,
}

const ROOT: u32 = 0;
const MAX_CURSORS: usize = 3;

#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
    node: u32,
    /// Likelihood lost since the first letter.
    lost: f32,
    /// Part of this path's bonus that is already permanent (a shorter term ended on the way).
    credited: f32,
}

/// Where a hypothesis stands in the trie. Cheap to copy.
#[derive(Clone, Copy, Debug, Default)]
pub struct BiasState {
    cursors: [Cursor; MAX_CURSORS],
    len: u8,
    /// Provisional bonus included in the hypothesis score right now.
    held: f32,
}

impl BiasState {
    fn active(&self) -> &[Cursor] {
        &self.cursors[..self.len as usize]
    }

    /// Bonus in the hypothesis score that may still be taken back.
    pub fn provisional(&self) -> f32 {
        self.held
    }

    /// Whether some of a term's letters have been matched.
    pub fn is_in_term(&self) -> bool {
        self.active().iter().any(|c| c.node != ROOT)
    }

    fn push(&mut self, cursor: Cursor) {
        if (self.len as usize) < MAX_CURSORS {
            self.cursors[self.len as usize] = cursor;
            self.len += 1;
        }
    }
}

pub struct Bias {
    nodes: Vec<Node>,
    reward: f32,
    /// Tokens that move a cursor on `node` further down the trie, found on first use.
    advancing: RefCell<HashMap<u32, Arc<[u16]>>>,
}

impl Bias {
    /// `None` when there is nothing to listen for.
    pub fn new<'a>(terms: impl IntoIterator<Item = &'a str>, strength: BiasStrength) -> Option<Self> {
        let mut nodes = vec![Node { children: Vec::new(), is_end: false, budget: 0.0 }];
        for term in terms {
            let mut path: Vec<Symbol> = Vec::new();
            for s in symbols(term.trim()) {
                // Runs of gaps count once, and none may lead or trail.
                if s != Symbol::Gap || path.last().is_some_and(|&p| p != Symbol::Gap) {
                    path.push(s);
                }
            }
            while path.last() == Some(&Symbol::Gap) {
                path.pop();
            }
            // One- and two-letter terms match far too much; the replacement pass still fixes their casing.
            if path.iter().filter(|s| matches!(s, Symbol::Char(c) if c.is_alphanumeric())).count() < 3 {
                continue;
            }
            let mut node = ROOT;
            let mut matched = 0;
            for s in path {
                matched += usize::from(matches!(s, Symbol::Char(_)));
                let known = nodes[node as usize].children.iter().find(|(c, _)| *c == s).map(|&(_, n)| n);
                node = known.unwrap_or_else(|| {
                    let budget = (strength.per_char * matched as f32).min(strength.max);
                    let id = nodes.len() as u32;
                    nodes.push(Node { children: Vec::new(), is_end: false, budget });
                    nodes[node as usize].children.push((s, id));
                    id
                });
            }
            nodes[node as usize].is_end = true;
        }
        (nodes.len() > 1).then(|| Self { nodes, reward: strength.reward, advancing: RefCell::default() })
    }

    fn child(&self, node: u32, symbol: Symbol) -> Option<u32> {
        self.nodes[node as usize].children.iter().find(|(s, _)| *s == symbol).map(|&(_, n)| n)
    }

    /// Everything this path has earned so far.
    fn earned(&self, c: &Cursor) -> f32 {
        if c.node == ROOT { 0.0 } else { self.reward + c.lost.min(self.nodes[c.node as usize].budget) }
    }

    fn pending(&self, c: &Cursor) -> f32 {
        self.earned(c) - c.credited
    }

    /// Moves `state` past `token` and returns the change in score. `loss` is how much less likely the token
    /// was than the model's favourite.
    pub fn step(&self, state: &BiasState, vocab: &Vocab, token: usize, loss: f32) -> (BiasState, f32) {
        let mut now = *state;
        let mut secured = 0.0;
        for symbol in symbols(vocab.piece(token)) {
            now = self.advance(&now, symbol, &mut secured);
        }
        let len = now.len as usize;
        for cursor in &mut now.cursors[..len] {
            cursor.lost += loss;
        }
        now.held = now.active().iter().map(|c| self.pending(c)).fold(0.0, f32::max);
        (now, secured + now.held - state.held)
    }

    /// The utterance is over: terms that just ended keep their bonus, unfinished ones lose it.
    pub fn finish(&self, state: &BiasState) -> f32 {
        self.ended(state) - state.held
    }

    /// Best bonus among cursors sitting at the end of a term.
    fn ended(&self, state: &BiasState) -> f32 {
        let ends = state.active().iter().filter(|c| self.nodes[c.node as usize].is_end);
        ends.map(|c| self.pending(c)).fold(0.0, f32::max)
    }

    fn advance(&self, state: &BiasState, symbol: Symbol, secured: &mut f32) -> BiasState {
        let mut next = BiasState::default();
        let continues_word = |s: Symbol| matches!(s, Symbol::Char(c) if c.is_alphanumeric());
        // Anything but another letter ends the word; a plural or possessive "s" may still follow a term.
        if !continues_word(symbol) || symbol == Symbol::Char('s') {
            *secured += self.ended(state);
        }
        for cursor in state.active() {
            if let Some(node) = self.child(cursor.node, symbol) {
                let here = &self.nodes[cursor.node as usize];
                let ended = here.is_end && !continues_word(symbol);
                let credited = if ended { self.earned(cursor) } else { cursor.credited };
                next.push(Cursor { node, credited, ..*cursor });
            }
        }
        if symbol == Symbol::Gap {
            next.push(Cursor::default());
        }
        next
    }

    /// Tokens worth trying after `state` even when the acoustics alone would rank them low.
    pub fn favoured(&self, state: &BiasState, vocab: &Vocab, mut visit: impl FnMut(usize)) {
        // A new word can start after any token, so every list also holds the tokens that begin a term.
        const NOWHERE: u32 = u32::MAX;
        let nowhere = state.active().is_empty().then_some(NOWHERE);
        for node in state.active().iter().map(|c| c.node).chain(nowhere) {
            let tokens = self.advancing.borrow().get(&node).cloned();
            let tokens = tokens.unwrap_or_else(|| {
                let found: Arc<[u16]> = self.find_advancing(node, vocab).into();
                self.advancing.borrow_mut().insert(node, found.clone());
                found
            });
            for &t in tokens.iter() {
                visit(t as usize);
            }
        }
    }

    fn find_advancing(&self, node: u32, vocab: &Vocab) -> Vec<u16> {
        let mut from = BiasState::default();
        if (node as usize) < self.nodes.len() {
            from.push(Cursor { node, ..Cursor::default() });
        }
        (0..vocab.blank())
            .filter(|&t| !vocab.text(t).is_empty())
            .filter(|&t| {
                let mut ignored = 0.0;
                let end = symbols(vocab.piece(t)).fold(from, |s, symbol| self.advance(&s, symbol, &mut ignored));
                end.active().iter().any(|c| c.node != ROOT)
            })
            .map(|t| t as u16)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::vocab::tests::toy;
    use super::*;

    const PIECES: [&str; 14] =
        ["▁Rob", "lo", "x", "▁R", "ob", "lox", "▁row", "▁blocks", "'", "s", ",", "▁pen", "▁Red", "▁robin"];

    fn strength() -> BiasStrength {
        BiasStrength { reward: 1.0, per_char: 1.0, max: 20.0 }
    }

    /// Total bonus when every token is so unlikely that the budget is used up.
    fn run(terms: &[&str], tokens: &[usize]) -> f32 {
        run_losing(100.0, terms, tokens)
    }

    fn run_losing(loss: f32, terms: &[&str], tokens: &[usize]) -> f32 {
        let vocab = toy(&PIECES);
        let bias = Bias::new(terms.iter().copied(), strength()).unwrap();
        let (mut state, mut total) = (BiasState::default(), 0.0);
        for &t in tokens {
            let (next, delta) = bias.step(&state, &vocab, t, loss);
            state = next;
            total += delta;
        }
        total + bias.finish(&state)
    }

    #[test]
    fn any_spelling_of_a_term_earns_the_same_bonus() {
        assert_eq!(run(&["Roblox"], &[0, 1, 2]), 7.0);
        assert_eq!(run(&["Roblox"], &[3, 4, 5]), 7.0);
        assert_eq!(run(&["roblox"], &[0, 1, 2]), 7.0);
    }

    #[test]
    fn only_actual_losses_are_paid_back() {
        assert_eq!(run_losing(0.0, &["Roblox"], &[0, 1, 2]), 1.0);
        assert_eq!(run_losing(1.5, &["Roblox"], &[0, 1, 2]), 5.5);
        assert_eq!(run_losing(0.5, &["Red", "Red pen"], &[12, 11]), 2.0);
        // Losses outside the term are not the dictionary's business.
        assert_eq!(run_losing(1.0, &["Roblox"], &[6, 7, 3, 4, 5, 7]), 4.0);
    }

    #[test]
    fn partial_matches_are_taken_back() {
        assert_eq!(run(&["Roblox"], &[0]), 0.0);
        assert_eq!(run(&["Roblox"], &[0, 1]), 0.0);
        assert_eq!(run(&["Roblox"], &[13]), 0.0);
        assert_eq!(run(&["Roblox"], &[6, 7]), 0.0);
        // The bonus is visible on the way, or the hypothesis would be pruned too early.
        let vocab = toy(&PIECES);
        let bias = Bias::new(["Roblox"], strength()).unwrap();
        let (state, delta) = bias.step(&BiasState::default(), &vocab, 0, 100.0);
        assert_eq!(delta, 4.0);
        assert_eq!(bias.step(&state, &vocab, 7, 0.0).1, -4.0);
    }

    #[test]
    fn possessives_plurals_and_punctuation_end_a_term() {
        assert_eq!(run(&["Roblox"], &[0, 1, 2, 8, 9]), 7.0);
        assert_eq!(run(&["Roblox"], &[0, 1, 2, 9]), 7.0);
        assert_eq!(run(&["Roblox"], &[0, 1, 2, 10, 11]), 7.0);
        assert_eq!(run(&["Roblox"], &[0, 1, 2, 4]), 0.0, "another word that merely starts like the term");
    }

    #[test]
    fn phrases_and_overlapping_terms() {
        assert_eq!(run(&["Red Roblox"], &[12, 0, 1, 2]), 10.0);
        // The second word can start a term of its own when the phrase falls through.
        assert_eq!(run(&["Red pen", "Roblox"], &[12, 0, 1, 2]), 7.0);
        // "Red" is a term inside "Red pen": together they are worth the longer one, not the sum.
        assert_eq!(run(&["Red", "Red pen"], &[12, 11]), 7.0);
        assert_eq!(run(&["Red", "Red pen"], &[12, 7]), 4.0);
    }

    #[test]
    fn favoured_tokens_lead_into_or_along_a_term() {
        let vocab = toy(&PIECES);
        let bias = Bias::new(["Roblox"], strength()).unwrap();
        let list = |state: &BiasState| {
            let mut tokens = Vec::new();
            bias.favoured(state, &vocab, |t| tokens.push(t));
            tokens
        };
        assert_eq!(list(&BiasState::default()), [0, 3]);
        let (state, _) = bias.step(&BiasState::default(), &vocab, 0, 100.0);
        assert_eq!(list(&state), [0, 1, 3, 5]);
    }

    #[test]
    fn nothing_to_bias_toward() {
        assert!(Bias::new([], strength()).is_none());
        assert!(Bias::new(["", "a", "C#"], strength()).is_none());
    }
}
