//! The user's own words: `%APPDATA%\64Voice\dictionary.json`, shared format with the Mac app.
//!
//! ```json
//! { "version": 1, "entries": [ { "text": "Roblox", "aliases": ["row blocks"], "enabled": true } ] }
//! ```
//!
//! The file is the only source of truth. It may be edited by hand at any time, so every change is applied to
//! what is on disk at that moment, fields this version doesn't know are kept, and a file that can't be read
//! is left alone until the user has fixed it. Both apps accept and reject the same files.

pub mod rewrite;

use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::speech::{Bias, BiasStrength, Vocabulary};
use crate::store::{self, Stamp};
use rewrite::Rewriter;

const VERSION: u64 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub text: String,
    /// What the recognizer tends to hear instead.
    pub aliases: Vec<String>,
    pub enabled: bool,
    /// Fields this version doesn't know.
    unknown: Map<String, Value>,
}

impl Entry {
    /// An enabled entry; tidies up spaces and drops blank or repeated aliases.
    pub fn new(text: &str, aliases: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        let text = tidy(text);
        let aliases = tidy_aliases(aliases, &text);
        Self { text, aliases, enabled: true, unknown: Map::new() }
    }

    fn is(&self, text: &str) -> bool {
        self.text.to_lowercase() == tidy(text).to_lowercase()
    }

    fn parse(value: &Value) -> Result<Self, &'static str> {
        let mut fields = value.as_object().ok_or("isn't an object")?.clone();
        let text = fields.shift_remove("text");
        let text = text.as_ref().and_then(Value::as_str).filter(|t| !t.trim().is_empty()).ok_or("has no \"text\"")?;
        let aliases = match fields.shift_remove("aliases") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(list)) if list.iter().all(Value::is_string) => {
                list.iter().filter_map(Value::as_str).map(str::to_owned).collect()
            }
            Some(_) => return Err("needs \"aliases\" to be a list of words"),
        };
        let enabled = match fields.shift_remove("enabled") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(b)) => b,
            Some(_) => return Err("needs \"enabled\" to be true or false"),
        };
        Ok(Self { enabled, unknown: fields, ..Self::new(text, aliases) })
    }
}

fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tidy_aliases(aliases: impl IntoIterator<Item = impl AsRef<str>>, text: &str) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for alias in aliases {
        let alias = tidy(alias.as_ref());
        if !alias.is_empty() && alias != text && kept.iter().all(|k| k.to_lowercase() != alias.to_lowercase()) {
            kept.push(alias);
        }
    }
    kept
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictionaryError {
    /// The file exists but can't be used; it will not be touched.
    Unreadable(String),
    CannotSave(String),
    /// There is already an entry with this text.
    Duplicate(String),
    Empty,
}

impl fmt::Display for DictionaryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(e) => write!(f, "dictionary.json can't be used. {e} Changes are off until it is fixed."),
            Self::CannotSave(e) => write!(f, "The dictionary couldn't be saved: {e}"),
            Self::Duplicate(text) => write!(f, "“{text}” is already in your dictionary."),
            Self::Empty => write!(f, "Type a word or phrase first."),
        }
    }
}

impl std::error::Error for DictionaryError {}

/// The contents of the file.
#[derive(Clone, Debug, Default, PartialEq)]
struct Document {
    entries: Vec<Entry>,
    unknown: Map<String, Value>,
}

impl Document {
    fn parse(value: Value) -> Result<Self, String> {
        let Value::Object(mut root) = value else { return Err("It has no \"entries\" list.".into()) };
        if let Some(version) = root.shift_remove("version").as_ref().and_then(Value::as_u64)
            && version > VERSION
        {
            return Err(format!("It was made by a newer version of 64Voice (format {version})."));
        }
        let Some(Value::Array(list)) = root.shift_remove("entries") else {
            return Err("It has no \"entries\" list.".into());
        };
        let mut document = Self { entries: Vec::new(), unknown: root };
        for (i, item) in list.iter().enumerate() {
            document.merge(Entry::parse(item).map_err(|e| format!("Entry {} {e}.", i + 1))?);
        }
        Ok(document)
    }

    /// Words are unique, ignoring case. One that is there twice keeps its first spelling and all aliases.
    fn merge(&mut self, entry: Entry) {
        let Some(mine) = self.entries.iter_mut().find(|e| e.is(&entry.text)) else {
            self.entries.push(entry);
            return;
        };
        mine.aliases = tidy_aliases(mine.aliases.iter().chain(&entry.aliases), &mine.text);
        for (key, value) in entry.unknown {
            mine.unknown.entry(key).or_insert(value);
        }
    }

    /// One entry per line, so the file is easy to read and edit by hand. The Mac app writes the same.
    fn encoded(&self) -> String {
        let quoted = |text: &str| Value::from(text).to_string();
        let extra = |fields: &Map<String, Value>, out: &mut String, before: &str| {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort();
            for key in keys {
                let _ = write!(out, "{before}{}: {}", quoted(key), fields[key]);
            }
        };
        let mut out = format!("{{\n  \"version\": {VERSION}");
        extra(&self.unknown, &mut out, ",\n  ");
        out.push_str(",\n  \"entries\": [");
        for (i, entry) in self.entries.iter().enumerate() {
            let aliases: Vec<String> = entry.aliases.iter().map(|a| quoted(a)).collect();
            let _ = write!(
                out,
                "{}\n    {{ \"text\": {}, \"aliases\": [{}], \"enabled\": {}",
                if i == 0 { "" } else { "," },
                quoted(&entry.text),
                aliases.join(", "),
                entry.enabled
            );
            extra(&entry.unknown, &mut out, ", ");
            out.push_str(" }");
        }
        out.push_str(if self.entries.is_empty() { "]\n}\n" } else { "\n  ]\n}\n" });
        out
    }
}

pub struct Dictionary {
    path: PathBuf,
    document: Document,
    problem: Option<DictionaryError>,
    seen: Option<Option<Stamp>>,
}

impl Dictionary {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let mut dictionary = Self { path: path.into(), document: Document::default(), problem: None, seen: None };
        dictionary.refresh();
        dictionary
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn entries(&self) -> &[Entry] {
        &self.document.entries
    }

    /// Why the file can't be used right now.
    pub fn problem(&self) -> Option<&DictionaryError> {
        self.problem.as_ref()
    }

    /// Picks up edits made outside the app. Cheap when nothing changed. Returns true if anything did.
    pub fn refresh(&mut self) -> bool {
        let stamp = store::stamp(&self.path);
        if self.seen == Some(stamp) {
            return false;
        }
        self.seen = Some(stamp);
        match self.load() {
            Ok(document) => (self.document, self.problem) = (document, None),
            // The words from before the mistake keep working in the meantime.
            Err(e) => self.problem = Some(e),
        }
        true
    }

    fn load(&self) -> Result<Document, DictionaryError> {
        match store::read(&self.path) {
            Ok(None) => Ok(Document::default()),
            Ok(Some(value)) => Document::parse(value).map_err(DictionaryError::Unreadable),
            Err(e) => Err(DictionaryError::Unreadable(format!("It isn't valid JSON: {e}."))),
        }
    }

    /// Applies `change` to what is on disk now and saves the result.
    fn edit(&mut self, change: impl FnOnce(&mut Vec<Entry>) -> Result<(), DictionaryError>) -> Result<(), DictionaryError> {
        let mut document = self.load()?;
        let before = document.clone();
        change(&mut document.entries)?;
        if document != before {
            store::write(&self.path, document.encoded().as_bytes())
                .map_err(|e| DictionaryError::CannotSave(e.to_string()))?;
        }
        self.seen = None;
        self.refresh();
        Ok(())
    }

    /// Puts a new word at the top.
    pub fn add(&mut self, text: &str, aliases: &[String]) -> Result<(), DictionaryError> {
        let entry = Entry::new(text, aliases);
        if entry.text.is_empty() {
            return Err(DictionaryError::Empty);
        }
        self.edit(|entries| {
            if entries.iter().any(|e| e.is(&entry.text)) {
                return Err(DictionaryError::Duplicate(entry.text.clone()));
            }
            entries.insert(0, entry);
            Ok(())
        })
    }

    /// Changes the entry whose text is `original`.
    pub fn update(&mut self, original: &str, changed: &Entry) -> Result<(), DictionaryError> {
        let clean = Entry::new(&changed.text, &changed.aliases);
        if clean.text.is_empty() {
            return Err(DictionaryError::Empty);
        }
        self.edit(|entries| {
            let at = entries.iter().position(|e| e.is(original));
            if entries.iter().position(|e| e.is(&clean.text)).is_some_and(|other| Some(other) != at) {
                return Err(DictionaryError::Duplicate(clean.text.clone()));
            }
            // If someone removed it in the meantime, saving it again is what the user is asking for.
            let at = at.unwrap_or_else(|| {
                entries.insert(0, changed.clone());
                0
            });
            let entry = &mut entries[at];
            (entry.text, entry.aliases, entry.enabled) = (clean.text, clean.aliases, changed.enabled);
            Ok(())
        })
    }

    pub fn remove(&mut self, text: &str) -> Result<(), DictionaryError> {
        self.edit(|entries| {
            entries.retain(|e| !e.is(text));
            Ok(())
        })
    }

    /// What the recognizer has to know; `None` if there is nothing.
    pub fn vocabulary(&self, strength: BiasStrength) -> Option<Vocabulary> {
        let enabled = || self.entries().iter().filter(|e| e.enabled);
        let rewriter = Rewriter::new(enabled().map(|e| (e.text.as_str(), e.aliases.iter().map(String::as_str))));
        let bias = Bias::new(enabled().map(|e| e.text.as_str()), strength);
        (!rewriter.is_empty()).then_some(Vocabulary { bias, rewriter })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TempDir;
    use serde_json::json;
    use std::fs;

    fn open(dir: &TempDir, contents: Option<&str>) -> Dictionary {
        let path = dir.0.join("dictionary.json");
        if let Some(contents) = contents {
            fs::write(&path, contents).unwrap();
        }
        Dictionary::open(path)
    }

    fn on_disk(d: &Dictionary) -> String {
        fs::read_to_string(d.path()).unwrap()
    }

    fn texts(d: &Dictionary) -> Vec<&str> {
        d.entries().iter().map(|e| e.text.as_str()).collect()
    }

    fn apply(d: &Dictionary, text: &str) -> String {
        d.vocabulary(BiasStrength::default()).unwrap().rewriter.apply(text).into_owned()
    }

    #[test]
    fn starts_empty_and_creates_the_file_on_the_first_word() {
        let dir = TempDir::new();
        let mut d = open(&dir, None);
        assert!(d.entries().is_empty() && d.problem().is_none() && !d.path().exists());
        assert!(d.vocabulary(BiasStrength::default()).is_none());
        d.add("  Roblox ", &["row  blocks".into(), "Roblox".into(), "".into(), "Row Blocks".into()]).unwrap();
        let expected = "{\n  \"version\": 1,\n  \"entries\": [\n    { \"text\": \"Roblox\", \"aliases\": [\"row blocks\"], \"enabled\": true }\n  ]\n}\n";
        assert_eq!(on_disk(&d), expected);
        d.remove("roblox").unwrap();
        assert_eq!(on_disk(&d), "{\n  \"version\": 1,\n  \"entries\": []\n}\n");
    }

    #[test]
    fn optional_fields_have_defaults_and_repeated_words_are_merged() {
        let dir = TempDir::new();
        let d = open(
            &dir,
            Some(r#"{"entries":[{"text":"Red","aliases":["rad"]},{"text":"Blue","enabled":false},
                {"text":"RED ","aliases":["Rad","read"]},{"text":"Pen","aliases":null,"enabled":null}]}"#),
        );
        assert_eq!(texts(&d), ["Red", "Blue", "Pen"]);
        assert_eq!(d.entries()[0].aliases, ["rad", "read"]);
        assert!(d.entries()[0].enabled && !d.entries()[1].enabled && d.entries()[2].enabled);
        assert_eq!(apply(&d, "rad blue pen"), "Red blue Pen");
    }

    #[test]
    fn unknown_fields_survive_edits() {
        let dir = TempDir::new();
        let source = r#"{"note":"mine","version":1,"entries":[{"weight":1.5,"text":"Zoë \"Z\"","enabled":true},{"text":"Keep","tags":["x",null]}]}"#;
        let mut d = open(&dir, Some(source));
        let mut changed = Entry::new("ZOË \"Z\"", ["zoey"]);
        changed.enabled = false;
        d.update("zoë \"z\"", &changed).unwrap();
        d.add("New", &[]).unwrap();
        let expected = json!({"version":1,"note":"mine","entries":[
            {"text":"New","aliases":[],"enabled":true},
            {"text":"ZOË \"Z\"","aliases":["zoey"],"enabled":false,"weight":1.5},
            {"text":"Keep","aliases":[],"enabled":true,"tags":["x",null]}]});
        assert_eq!(serde_json::from_str::<Value>(&on_disk(&d)).unwrap(), expected);
    }

    #[test]
    fn a_file_that_cannot_be_used_is_never_overwritten() {
        let dir = TempDir::new();
        let mut d = open(&dir, Some(r#"{"version":1,"entries":[{"text":"Roblox"}]}"#));
        for (broken, reason) in [
            (r#"{"version":1,"entries":[{"text":"Roblox"},]}"#, "isn't valid JSON"),
            ("", "isn't valid JSON"),
            ("[]", "has no \"entries\" list"),
            (r#"{"entries":{}}"#, "has no \"entries\" list"),
            (r#"{"version":2,"entries":[]}"#, "newer version"),
            (r#"{"entries":[{"text":"Roblox"},{"aliases":[]}]}"#, "Entry 2 has no \"text\"."),
            (r#"{"entries":[{"text":"Roblox","aliases":"x"}]}"#, "Entry 1 needs \"aliases\""),
            (r#"{"entries":[{"text":"Roblox","enabled":1}]}"#, "Entry 1 needs \"enabled\""),
        ] {
            fs::write(d.path(), broken).unwrap();
            assert!(d.refresh());
            assert!(d.problem().unwrap().to_string().contains(reason), "{:?}", d.problem());
            assert_eq!(texts(&d), ["Roblox"], "the last good words keep working");
            assert!(d.add("X", &[]).is_err() && d.remove("Roblox").is_err());
            assert_eq!(on_disk(&d), broken);
        }
        fs::write(d.path(), r#"{"version":1,"entries":[]}"#).unwrap();
        assert!(d.refresh() && d.problem().is_none() && d.entries().is_empty());
    }

    #[test]
    fn picks_up_outside_edits_and_merges_with_them() {
        let dir = TempDir::new();
        let mut d = open(&dir, Some(r#"{"version":1,"entries":[{"text":"One"}]}"#));
        assert!(!d.refresh(), "nothing changed");
        fs::write(d.path(), r#"{"version":1,"entries":[{"text":"One"},{"text":"Two"}]}"#).unwrap();
        d.add("Three", &[]).unwrap();
        assert_eq!(texts(&d), ["Three", "One", "Two"]);
    }

    #[test]
    fn refuses_duplicates_and_blanks() {
        let dir = TempDir::new();
        let mut d = open(&dir, Some(r#"{"version":1,"entries":[{"text":"One"},{"text":"Two"}]}"#));
        assert_eq!(d.add("one", &[]), Err(DictionaryError::Duplicate("one".into())));
        assert_eq!(d.add(" ", &[]), Err(DictionaryError::Empty));
        let renamed = Entry::new("TWO", [""; 0]);
        assert!(d.update("One", &renamed).is_err());
        assert!(d.update("Two", &renamed).is_ok(), "changing the casing of an entry is not a duplicate");
        assert_eq!(texts(&d), ["One", "TWO"]);
    }
}
