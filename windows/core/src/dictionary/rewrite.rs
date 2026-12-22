//! The deterministic half of the dictionary: whole-word replacement of aliases, and the user's casing and
//! spacing ("roblox" → "Roblox", "graph ql" → "GraphQL"). Follows the same rules as the Mac app.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// A run of letters and digits.
#[derive(Debug, PartialEq, Eq)]
pub struct Word {
    /// Bytes of the text, without any possessive or contraction ending.
    pub range: Range<usize>,
    /// Lower-cased letters and digits.
    pub key: String,
    /// "'s", "'ll" and so on, lower-cased and without the apostrophe, or empty.
    pub ending: String,
    /// Where the word ends including that ending.
    pub end: usize,
}

impl Word {
    /// `key` with the ending's letters, so "that's" reads as "thats".
    pub fn full_key(&self) -> String {
        format!("{}{}", self.key, self.ending)
    }
}

fn is_word_char(c: char) -> bool {
    // Accents may come as separate characters.
    c.is_alphanumeric() || ('\u{300}'..='\u{36F}').contains(&c)
}

/// Splits a text into words.
pub fn words(text: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if !is_word_char(c) {
            at += c.len_utf8();
            continue;
        }
        let start = at;
        // "C++" and "C#" are words; "1 + 1" isn't.
        let is_inside = |c: char| is_word_char(c) || matches!(c, '+' | '#');
        at += text[at..].find(|c| !is_inside(c)).unwrap_or(text.len() - at);
        let mut word = Word { range: start..at, key: text[start..at].to_lowercase(), ending: String::new(), end: at };
        if let Some(apostrophe) = text[at..].chars().next().filter(|c| matches!(c, '\'' | '\u{2019}')) {
            let letters = &text[at + apostrophe.len_utf8()..];
            let letters = &letters[..letters.find(|c| !is_word_char(c)).unwrap_or(letters.len())];
            let ending = letters.to_lowercase();
            if matches!(ending.as_str(), "s" | "d" | "ll" | "re" | "ve") {
                at += apostrophe.len_utf8() + letters.len();
                (word.ending, word.end) = (ending, at);
            }
        }
        words.push(word);
    }
    words
}

/// Whether nothing but spaces, commas, hyphens and the like separates a word from the one after it.
pub fn is_joined(text: &str, word: &Word, next: &Word, across_commas: bool) -> bool {
    let gap = &text[word.end..next.range.start];
    let length = gap.chars().count();
    length <= 3
        && gap.chars().all(|c| match c {
            // "Node.js", and initials with a space after them ("J. Smith").
            '.' => length == 1 || word.key.chars().count() == 1,
            '\'' | '\u{2019}' => length == 1,
            ',' => across_commas,
            '-' | '\u{2010}' | '\u{2011}' | '_' | '/' | '&' => true,
            c => c.is_whitespace(),
        })
}

/// True for the first word of the text and for words after . ! ? or a line break.
fn starts_sentence(text: &str, at: usize) -> bool {
    for c in text[..at].chars().rev() {
        if matches!(c, '.' | '!' | '?' | '\n') {
            return true;
        }
        if c.is_alphanumeric() || c == ',' {
            return false;
        }
    }
    true
}

/// `term` as it should be written at `at`: words in all lower case still get a capital at the start of a sentence.
pub fn spell(term: &str, text: &str, at: usize) -> String {
    let is_capital = text[at..].starts_with(char::is_uppercase);
    let mut chars = term.chars();
    match chars.next() {
        Some(first) if is_capital && term == term.to_lowercase() && starts_sentence(text, at) => {
            first.to_uppercase().chain(chars).collect()
        }
        _ => term.to_owned(),
    }
}

/// Shorter aliases get no plural.
const LETTERS_FOR_VARIANTS: usize = 5;

struct Target {
    term: usize,
    /// How the phrase is written in the dictionary, as space-separated words.
    phrases: HashSet<String>,
    /// The term's own text, not an alias.
    is_own: bool,
}

/// A dictionary phrase found in a text.
#[derive(Debug, PartialEq, Eq)]
pub struct Match {
    /// Indices of the words.
    pub words: Range<usize>,
    /// Bytes to replace.
    pub bytes: Range<usize>,
    pub term: String,
    /// What was said after the term and stays: a possessive isn't part of it, a plural "s" is.
    pub plural: String,
    pub is_own: bool,
}

/// Replaces whole words and phrases, in time proportional to the length of the text.
#[derive(Default)]
pub struct Rewriter {
    terms: Vec<String>,
    /// Keyed by the phrase's letters and digits run together, so the words in the transcript may be split,
    /// joined or hyphenated differently ("web hook", "web-hook", "webhook").
    targets: HashMap<String, Target>,
    longest_key: usize,
}

impl Rewriter {
    /// `terms` are (text to write, spellings that mean it). Earlier terms win when two claim the same spelling.
    pub fn new<'a, A>(terms: impl IntoIterator<Item = (&'a str, A)>) -> Self
    where
        A: IntoIterator<Item = &'a str>,
    {
        let mut out = Self::default();
        let mut aliases = Vec::new();
        for (text, spellings) in terms {
            let term = out.terms.len();
            out.terms.push(text.to_owned());
            if is_plain(text) {
                out.add(text, term, true);
            }
            aliases.extend(spellings.into_iter().map(|a| (a, term)));
        }
        // A term's own text beats another term's alias, so aliases come second.
        for (alias, term) in aliases {
            out.add(alias, term, false);
        }
        out
    }

    fn add(&mut self, phrase: &str, term: usize, is_own: bool) {
        let keys: Vec<String> = words(phrase).iter().map(Word::full_key).collect();
        let key = keys.concat();
        if key.is_empty() {
            return;
        }
        self.longest_key = self.longest_key.max(key.len());
        let target = self.targets.entry(key).or_insert_with(|| Target { term, phrases: HashSet::new(), is_own });
        if target.term == term {
            target.phrases.insert(keys.join(" "));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    pub fn apply<'a>(&self, text: &'a str) -> Cow<'a, str> {
        match self.pass(text) {
            None => Cow::Borrowed(text),
            // An alias can complete a longer term: "row blocks studio" → "Roblox studio" → "Roblox Studio".
            Some(once) => Cow::Owned(self.pass(&once).unwrap_or(once)),
        }
    }

    /// `None` if nothing changes.
    fn pass(&self, text: &str) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut out = String::new();
        let mut copied = 0;
        for m in self.matches(text) {
            out.push_str(&text[copied..m.bytes.start]);
            out.push_str(&spell(&m.term, text, m.bytes.start));
            out.push_str(&m.plural);
            copied = m.bytes.end;
        }
        out.push_str(&text[copied..]);
        (out != text).then_some(out)
    }

    /// Every dictionary phrase in the text, longest first at each position, already correct ones included.
    pub fn matches(&self, text: &str) -> Vec<Match> {
        let words = words(text);
        let mut matches = Vec::new();
        let mut at = 0;
        while at < words.len() {
            let found = self.longest(text, &words, at);
            at = found.as_ref().map_or(at + 1, |m| m.words.end);
            matches.extend(found);
        }
        matches
    }

    fn longest(&self, text: &str, words: &[Word], start: usize) -> Option<Match> {
        let mut best = None;
        let mut parts: Vec<String> = Vec::new();
        let mut joined = String::new();
        for (end, word) in words.iter().enumerate().skip(start) {
            if end > start && !is_joined(text, &words[end - 1], word, true) {
                break;
            }
            for (stem, stem_end) in readings(word) {
                let key = format!("{joined}{stem}");
                let Some(target) = self.targets.get(&key) else { continue };
                // Short aliases are too close to other words to count for anything but themselves.
                if stem_end < word.range.end && !target.is_own && key.chars().count() < LETTERS_FOR_VARIANTS {
                    continue;
                }
                parts.push(stem);
                let is_allowed = target.allows(&parts);
                parts.pop();
                if is_allowed {
                    best = Some(Match {
                        words: start..end + 1,
                        bytes: words[start].range.start..stem_end.max(word.range.end),
                        term: self.terms[target.term].clone(),
                        plural: text[stem_end.min(word.range.end)..word.range.end].to_owned(),
                        is_own: target.is_own,
                    });
                    break;
                }
            }
            parts.push(word.full_key());
            joined += &word.full_key();
            if joined.len() >= self.longest_key {
                break;
            }
        }
        best
    }
}

impl Target {
    /// Splitting a word differently from the dictionary is fine, except where that would swallow "I" or "a":
    /// "I message her" isn't "iMessage her". Spelled-out letters ("A P I") are.
    fn allows(&self, parts: &[String]) -> bool {
        parts.len() < 2
            || !parts.iter().any(|p| p == "a" || p == "i")
            || parts.iter().all(|p| p.chars().count() == 1)
            || self.phrases.contains(&parts.join(" "))
    }
}

/// "@name" or ".NET" can't be matched by its letters alone: every "net" would turn into ".NET".
fn is_plain(text: &str) -> bool {
    text.starts_with(is_word_char) && text.ends_with(|c| is_word_char(c) || matches!(c, '+' | '#'))
}

/// The ways the last word of a phrase can be read, and where the reading ends: as is, without its possessive,
/// and without a plural ending. What is cut off stays in the text ("roblox's" → "Roblox's").
fn readings(word: &Word) -> Vec<(String, usize)> {
    const NOT_PLURALS: [&str; 6] = ["does", "this", "thus", "plus", "news", "always"];
    let mut readings = Vec::with_capacity(3);
    if !word.ending.is_empty() {
        readings.push((word.full_key(), word.end));
    }
    let (key, end) = (&word.key, word.range.end);
    readings.push((key.clone(), end));
    let Some(singular) = key.strip_suffix('s') else { return readings };
    if key.chars().count() <= 3 || NOT_PLURALS.contains(&key.as_str()) {
        return readings;
    }
    if !singular.ends_with('s') {
        readings.push((singular.to_owned(), end - 1));
    }
    if let Some(stem) = singular.strip_suffix('e')
        && ["x", "s", "z", "ch", "sh"].iter().any(|e| stem.ends_with(e))
    {
        readings.push((stem.to_owned(), end - 2));
    }
    readings
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases of the Mac app's DictionaryReplacerTests.
    fn mac() -> Rewriter {
        Rewriter::new([
            ("Roblox", vec!["row blocks", "ro blocks"]),
            ("Roblox Studio", vec![]),
            ("PostgreSQL", vec!["post gress"]),
            ("GraphQL", vec!["graph queue el"]),
            ("API", vec![]),
            ("iMessage", vec![]),
            ("C++", vec!["see plus plus"]),
            ("Node.js", vec![]),
            ("O'Brien", vec![]),
            ("webhook", vec!["web hook"]),
            ("Lynx", vec![]),
        ])
    }

    #[test]
    fn agrees_with_the_mac_app() {
        let cases = [
            ("open row blocks now", "open Roblox now"),
            ("Row, blocks is open.", "Roblox is open."),
            ("(ROW-BLOCKS)", "(Roblox)"),
            ("roblox", "Roblox"),
            ("\"roblox,\" she said", "\"Roblox,\" she said"),
            ("roblox studio and roblox", "Roblox Studio and Roblox"),
            ("row blocks studio", "Roblox Studio"),
            ("a graph ql query", "a GraphQL query"),
            ("the A P I and the A.P.I.", "the API and the API."),
            ("I use C++, see plus plus and c++.", "I use C++, C++ and C++."),
            ("node.js and node js", "Node.js and Node.js"),
            ("ask o'brien", "ask O'Brien"),
            // Possessives and plurals.
            ("roblox's servers", "Roblox's servers"),
            ("row blocks's servers", "Roblox's servers"),
            ("roblox\u{2019}s servers", "Roblox\u{2019}s servers"),
            ("the apis we call", "the APIs we call"),
            ("two web hooks", "two webhooks"),
            ("two lynxes", "two Lynxes"),
            ("o'brien's desk", "O'Brien's desk"),
            // Sentence starts.
            ("Web hook failed. Web hooks fail.", "Webhook failed. Webhooks fail."),
            ("The Web Hook failed", "The webhook failed"),
            // Left alone.
            ("robloxian", "robloxian"),
            ("a row. Blocks fell over.", "a row. Blocks fell over."),
            ("a row of blocks", "a row of blocks"),
            ("I message her every day", "I message her every day"),
            ("graph the results", "graph the results"),
            ("", ""),
            ("  spaced   out\n\ttext  ", "  spaced   out\n\ttext  "),
        ];
        for (input, expected) in cases {
            assert_eq!(mac().apply(input), expected, "{input}");
        }
    }

    #[test]
    fn tolerates_punctuation_between_words_and_keeps_it_around() {
        let r = Rewriter::new([("Flux Fields", vec!["flocks fields"]), ("Open Cloud", vec![]), ("Zürich", vec![])]);
        for (input, expected) in [
            ("flocks, fields", "Flux Fields"),
            ("I like flocks-fields!", "I like Flux Fields!"),
            ("(\"open cloud\")", "(\"Open Cloud\")"),
            ("open  cloud, please", "Open Cloud, please"),
            ("flocks fields' map", "Flux Fields' map"),
            ("Is it open? Cloud says no.", "Is it open? Cloud says no."),
            ("in ZÜRICH now, zu\u{308}rich", "in Zürich now, zu\u{308}rich"),
        ] {
            assert_eq!(r.apply(input), expected);
        }
        assert!(matches!(r.apply("nothing to see"), Cow::Borrowed(_)));
    }

    #[test]
    fn a_terms_own_text_beats_another_terms_alias() {
        let r = Rewriter::new([("Kotlin", vec!["kit"]), ("Kit", vec![])]);
        assert_eq!(r.apply("kit"), "Kit");
        assert!(r.matches("kit")[0].is_own);
    }

    #[test]
    fn short_aliases_have_no_plural() {
        let r = Rewriter::new([("Lyra", vec!["lira"]), ("Kubernetes", vec!["cooper netty"])]);
        assert_eq!(r.apply("a lira, the liras, the lyras"), "a Lyra, the liras, the Lyras");
    }

    #[test]
    fn a_name_like_dot_net_only_changes_through_its_aliases() {
        let r = Rewriter::new([(".NET", vec!["dot net"])]);
        assert_eq!(r.apply("cast a net with dot net"), "cast a net with .NET");
    }

    #[test]
    fn empty_and_symbol_only_entries_are_ignored() {
        let r = Rewriter::new([("", vec!["-"]), ("  ", vec![]), ("!!!", vec!["-"])]);
        assert!(r.is_empty());
        assert_eq!(r.apply("x - !!!"), "x - !!!");
    }

    #[test]
    fn takes_time_in_proportion_to_the_text() {
        let time = |count: usize| {
            let text = "row blocks and row row row blocks a graph queue el p o s t ".repeat(count);
            let runs = (0..3).map(|_| {
                let started = std::time::Instant::now();
                std::hint::black_box(mac().apply(&text));
                started.elapsed()
            });
            runs.min().unwrap()
        };
        // 16 times the text; quadratic would take 256 times as long.
        assert!(time(1600) < time(100) * 64);
    }
}
