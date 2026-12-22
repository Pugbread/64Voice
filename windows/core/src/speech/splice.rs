//! Puts the dictionary terms that were heard into the plain transcript, and changes nothing else.
//!
//! Searching with a bias toward the dictionary finds the terms, but it can also disturb the words around
//! them: a different start makes the model end a sentence elsewhere or skip a mumbled word. So the audio is
//! decoded twice, with and without the dictionary (the encoder, where nearly all the time goes, runs once).
//! The plain transcript is the one that counts. From the other one only the terms are taken, and each
//! replaces exactly the words that were said at the same moment.

use std::collections::HashSet;

use super::bias::Bias;
use super::decoder::Token;
use super::vocab::Vocab;
use crate::dictionary::rewrite::{Match, Rewriter, Word, is_joined, spell, words};

/// The dictionary in the form the recognizer needs.
pub struct Vocabulary {
    /// `None` if every term is too short to listen for.
    pub bias: Option<Bias>,
    pub rewriter: Rewriter,
}

/// Text that remembers when each part of it was said.
pub struct TimedText {
    pub text: String,
    /// Where each token's text ends, and its encoder frame (80 ms).
    ends: Vec<(usize, usize)>,
}

impl TimedText {
    pub fn new(tokens: &[Token], vocab: &Vocab) -> Self {
        let mut timed = Self { text: String::new(), ends: Vec::with_capacity(tokens.len()) };
        for token in tokens {
            timed.text.push_str(vocab.text(token.id));
            timed.ends.push((timed.text.len(), token.frame));
        }
        timed
    }

    fn frame(&self, byte: usize) -> usize {
        let i = self.ends.partition_point(|&(end, _)| end <= byte);
        self.ends.get(i).or(self.ends.last()).map_or(0, |&(_, frame)| frame)
    }

    /// First and last frame of a non-empty part of the text.
    fn span(&self, from: usize, to: usize) -> (usize, usize) {
        (self.frame(from), self.frame(to - 1))
    }
}

/// Words the model gets right. At the edge of what a term replaces they belong to the sentence, not the name.
const SMALL_WORDS: [&str; 15] =
    ["a", "an", "and", "at", "for", "i", "in", "is", "it", "of", "on", "or", "so", "the", "to"];
/// Shorter terms get no plural: too many ordinary words are one letter away.
const LETTERS_FOR_PLURAL: usize = 5;
/// Frames by which the two searches may place the same sound differently.
const JITTER: usize = 2;
/// The same, for recognising one word in both.
const SAME_MOMENT: usize = 2;

/// `plain` with the terms in `biased`.
pub fn splice(plain: &TimedText, biased: &TimedText, rewriter: &Rewriter) -> String {
    let said = words(&plain.text);
    let mut terms = rewriter.matches(&biased.text);
    terms.retain(|m| m.is_own);
    if terms.is_empty() {
        return plain.text.clone();
    }
    // Words that both searches heard at the same moment are certainly not part of a term.
    let others: HashSet<(String, usize)> = words(&biased.text)
        .into_iter()
        .filter(|w| terms.iter().all(|m| w.range.end <= m.bytes.start || w.range.start >= m.bytes.end))
        .flat_map(|w| {
            let frame = biased.frame(w.range.start);
            (frame.saturating_sub(SAME_MOMENT)..=frame + SAME_MOMENT).map(move |f| (w.key.clone(), f))
        })
        .collect();
    let is_other = |w: &Word| others.contains(&(w.key.clone(), plain.frame(w.range.start)));

    let mut out = String::new();
    let mut copied = 0;
    for term in terms {
        let Some((from, to)) = replaced_words(plain, &said, biased, &term, &is_other) else { continue };
        let start = said[from].range.start;
        if start < copied {
            continue;
        }
        out.push_str(&plain.text[copied..start]);
        out.push_str(&spell(&term.term, &plain.text, start));
        out.push_str(&term.plural);
        // A possessive stays, unless it is only a misheard "s" of the term ("flux field's" for "Flux Fields").
        let is_misheard = said[to].ending == "s" && term.plural.is_empty() && term.term.ends_with('s');
        copied = if is_misheard { said[to].end } else { said[to].range.end };
    }
    out.push_str(&plain.text[copied..]);
    out
}

/// First and last of the words that `term` should replace, or `None` if it is better left out.
fn replaced_words(
    plain: &TimedText,
    said: &[Word],
    biased: &TimedText,
    term: &Match,
    is_other: &dyn Fn(&Word) -> bool,
) -> Option<(usize, usize)> {
    let term_words = words(&term.term);
    let letters: usize = term_words.iter().map(|w| w.key.chars().count()).sum();
    if !term.plural.is_empty() && letters < LETTERS_FOR_PLURAL {
        return None;
    }

    let (start, end) = biased.span(term.bytes.start, term.bytes.end);
    // Compare the middles, doubled to stay in whole numbers.
    let is_during = |w: &Word| {
        let (a, b) = plain.span(w.range.start, w.range.end);
        a + b + 2 * JITTER >= 2 * start && a + b <= 2 * (end + JITTER)
    };
    let mut from = said.iter().position(|w| is_during(w) && !is_other(w))?;
    let mut to = said.iter().rposition(|w| is_during(w) && !is_other(w))?;

    let is_foreign = |w: &Word, own: Option<&Word>| {
        SMALL_WORDS.contains(&w.key.as_str()) && own.is_none_or(|own| own.key != w.key)
    };
    while from < to && is_foreign(&said[from], term_words.first()) {
        from += 1;
    }
    while from < to && is_foreign(&said[to], term_words.last()) {
        to -= 1;
    }
    // Names aren't spoken across a comma or the end of a sentence.
    let is_one_phrase = said[from..=to].windows(2).all(|w| is_joined(&plain.text, &w[0], &w[1], false));
    is_one_phrase.then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "word@frame word@frame"; tokens are whole words.
    fn timed(text: &str) -> TimedText {
        let mut timed = TimedText { text: String::new(), ends: Vec::new() };
        for part in text.split(' ') {
            let (word, frame) = part.split_once('@').unwrap();
            timed.text.push(' ');
            timed.text.push_str(word);
            timed.ends.push((timed.text.len(), frame.parse().unwrap()));
        }
        timed
    }

    fn check(plain: &str, biased: &str, expected: &str) {
        let terms = ["Roblox", "Flux Fields", "Lyra", "Kubernetes", "webhook"];
        let rewriter = Rewriter::new(terms.map(|t| (t, [""; 0])));
        assert_eq!(splice(&timed(plain), &timed(biased), &rewriter).trim(), expected);
    }

    #[test]
    fn only_the_words_said_during_a_term_change() {
        check("i@0 play@4 row@8 blocks,@9 mostly@16", "I@0 play@4 Roblox.@8", "i play Roblox, mostly");
        check("i@0 play@4 row@8 blox@9 daily@16", "Eye@0 prey@4 Roblox@9 mostly@16", "i play Roblox daily");
        check("use@0 cooper@4 netties'@7 pods@12", "use@0 Kubernetes@5", "use Kubernetes' pods");
        check("nothing@0 here@5", "nothing@0 here@5", "nothing here");
    }

    #[test]
    fn a_word_the_other_search_skipped_is_not_lost() {
        check("three@0 web-hooks,@5 zergle.@12 And@20", "three@0 webhooks.@6 And@20", "three webhooks, zergle. And");
    }

    #[test]
    fn short_terms_get_no_plural() {
        check("draw@0 lines@4 here@9", "draw@0 Lyras@4 here@9", "draw lines here");
        check("draw@0 lira@4 here@9", "draw@0 Lyra@4 here@9", "draw Lyra here");
        check("draw@0 roblocks@4 here@9", "draw@0 Robloxes@4 here@9", "draw Robloxes here");
    }

    #[test]
    fn small_words_and_commas_stay() {
        check("in@0 the@3 lira@4 now@9", "in@0 Lyra@3 now@9", "in the Lyra now");
        check("rob,@3 locks@4 it@9", "Roblox@3 it@9", "rob, locks it");
    }

    #[test]
    fn neighbours_that_both_searches_heard_stay() {
        check("a@0 lira@4 out@5 loud@9", "a@0 Lyra@4 out@6 loud@9", "a Lyra out loud");
        check("a@0 lira@4 out@5 loud@9", "a@0 Lyra@4 loud@9", "a Lyra loud");
        check("the@0 web@3 hook's@5 url@9", "the@0 webhook@4 url@9", "the webhook's url");
        check("two@0 flocks@3 field's@5 maps@9", "two@0 Flux@3 Fields@5 maps@9", "two Flux Fields maps");
    }

    #[test]
    fn sentences_keep_their_capital() {
        check("Whip@0 hook@2 failed@6", "webhook@1 failed@6", "Webhook failed");
        check("a@0 Whip@2 failed@6", "a@0 webhook@2 failed@6", "a webhook failed");
    }

    #[test]
    fn terms_heard_in_silence_are_ignored() {
        check("so@0 yes@30", "so@0 Roblox@15 yes@30", "so yes");
    }
}
