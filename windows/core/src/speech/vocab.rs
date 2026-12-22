//! The model's word-piece vocabulary (`tokens.txt`: one `piece id` pair per line, blank last).

use std::fmt;

/// SentencePiece's word-start marker, U+2581.
const WORD_START: char = '\u{2581}';

pub struct Vocab {
    pieces: Vec<String>,
}

#[derive(Debug)]
pub struct VocabError(String);

impl fmt::Display for VocabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tokens.txt: {}", self.0)
    }
}

impl std::error::Error for VocabError {}

impl Vocab {
    pub fn parse(text: &str) -> Result<Self, VocabError> {
        let mut pieces = Vec::new();
        for (number, line) in text.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let (piece, id) =
                line.rsplit_once(' ').ok_or_else(|| VocabError(format!("line {} has no id", number + 1)))?;
            if id.trim().parse::<usize>().ok() != Some(pieces.len()) {
                return Err(VocabError(format!("line {} is out of order", number + 1)));
            }
            pieces.push(piece.replace(WORD_START, " "));
        }
        match pieces.last().map(String::as_str) {
            Some("<blk>") => Ok(Self { pieces }),
            _ => Err(VocabError("the blank token is missing".into())),
        }
    }

    /// Number of tokens including the blank.
    pub fn len(&self) -> usize {
        self.pieces.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    pub fn blank(&self) -> usize {
        self.pieces.len() - 1
    }

    /// The token's text; a word start is a leading space.
    pub fn piece(&self, token: usize) -> &str {
        &self.pieces[token]
    }

    /// What the token adds to a transcript: nothing for `<unk>`, `<blk>` and friends.
    pub fn text(&self, token: usize) -> &str {
        let piece = self.piece(token);
        if piece.len() > 2 && piece.starts_with('<') && piece.ends_with('>') { "" } else { piece }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tiny vocabulary for decoder and bias tests.
    pub(crate) fn toy(pieces: &[&str]) -> Vocab {
        let text: String =
            pieces.iter().chain(&["<blk>"]).enumerate().map(|(i, p)| format!("{p} {i}\n")).collect();
        Vocab::parse(&text).unwrap()
    }

    #[test]
    fn parses_pieces_and_joins_words() {
        let v = toy(&["<unk>", "▁Hel", "lo", "▁there", "."]);
        assert_eq!(v.len(), 6);
        assert_eq!(v.blank(), 5);
        assert_eq!([1, 2, 3, 4, 0].map(|t| v.text(t)).concat(), " Hello there.");
    }

    #[test]
    fn rejects_damaged_files() {
        assert!(Vocab::parse("a 0\nb 2\n").is_err());
        assert!(Vocab::parse("a 0\nb 1\n").is_err(), "no blank");
        assert!(Vocab::parse("").is_err());
    }
}
