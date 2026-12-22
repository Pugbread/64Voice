//! What the user can choose: `%APPDATA%\64Voice\settings.json`.

use std::io;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::hotkey::Hotkey;
use crate::models::Model;
use crate::store;

/// What pressing the dictation key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// Hold to talk, or tap once to start and again to stop.
    #[default]
    Hybrid,
    Hold,
    Toggle,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Hybrid, Self::Hold, Self::Toggle];

    fn key(self) -> &'static str {
        match self {
            Self::Hybrid => "hybrid",
            Self::Hold => "hold",
            Self::Toggle => "toggle",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Hybrid => "Hold or tap",
            Self::Hold => "Hold to talk",
            Self::Toggle => "Tap to toggle",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::Hybrid => "Hold while you speak, or tap to start and tap again to stop.",
            Self::Hold => "Records only while the key is held down.",
            Self::Toggle => "Tap to start, tap again to stop.",
        }
    }
}

/// A microphone the user picked. The name is kept so it can be shown while the device is unplugged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub hotkey: Hotkey,
    pub mode: Mode,
    /// `None` follows the Windows default.
    pub microphone: Option<Microphone>,
    pub model: Model,
    pub smart_placement: bool,
    pub follow_cursor: bool,
    pub live_transcript: bool,
    pub sounds: bool,
    pub restore_clipboard: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: Hotkey::default(),
            mode: Mode::default(),
            microphone: None,
            model: Model::default(),
            smart_placement: true,
            follow_cursor: true,
            live_transcript: true,
            sounds: true,
            restore_clipboard: true,
        }
    }
}

pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The saved settings, or `None` on the very first start. Anything missing or odd gets its default.
    pub fn load(&self) -> Option<Settings> {
        let document = match store::read(&self.path) {
            Ok(None) => return None,
            Ok(Some(document)) => document,
            Err(_) => Value::Null,
        };
        let d = Settings::default();
        let text = |key: &str| document.get(key).and_then(Value::as_str);
        let flag = |key: &str, default: bool| document.get(key).and_then(Value::as_bool).unwrap_or(default);
        let microphone = document.get("microphone").and_then(|m| {
            Some(Microphone { id: m.get("id")?.as_str()?.to_owned(), name: m.get("name")?.as_str()?.to_owned() })
        });
        Some(Settings {
            hotkey: text("hotkey").and_then(Hotkey::from_key).unwrap_or(d.hotkey),
            mode: text("mode").and_then(|t| Mode::ALL.into_iter().find(|m| m.key() == t)).unwrap_or(d.mode),
            microphone,
            model: text("model").and_then(Model::from_key).unwrap_or(d.model),
            smart_placement: flag("smartPlacement", d.smart_placement),
            follow_cursor: flag("followCursor", d.follow_cursor),
            live_transcript: flag("showLiveTranscript", d.live_transcript),
            sounds: flag("playSounds", d.sounds),
            restore_clipboard: flag("restoreClipboard", d.restore_clipboard),
        })
    }

    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let mut document = match store::read(&self.path) {
            Ok(Some(document)) if document.is_object() => document,
            Ok(None) => json!({}),
            // Damaged: the choices in it are lost, but keep the file in case the user wants to look.
            _ => {
                let _ = std::fs::rename(&self.path, self.path.with_extension("broken.json"));
                json!({})
            }
        };
        let microphone = settings.microphone.as_ref().map(|m| json!({ "id": m.id, "name": m.name }));
        let fields = [
            ("hotkey", json!(settings.hotkey.key())),
            ("mode", json!(settings.mode.key())),
            ("microphone", json!(microphone)),
            ("model", json!(settings.model.key())),
            ("smartPlacement", json!(settings.smart_placement)),
            ("followCursor", json!(settings.follow_cursor)),
            ("showLiveTranscript", json!(settings.live_transcript)),
            ("playSounds", json!(settings.sounds)),
            ("restoreClipboard", json!(settings.restore_clipboard)),
        ];
        let object = document.as_object_mut().expect("made sure above");
        for (key, value) in fields {
            object.insert(key.to_owned(), value);
        }
        store::write(&self.path, format!("{document:#}\n").as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TempDir;
    use std::fs;

    #[test]
    fn round_trips_everything_and_keeps_unknown_fields() {
        let dir = TempDir::new();
        let file = SettingsFile::new(dir.0.join("settings.json"));
        assert_eq!(file.load(), None);
        let settings = Settings {
            hotkey: Hotkey::F9,
            mode: Mode::Toggle,
            microphone: Some(Microphone { id: "{0.0.1}".into(), name: "Mic (USB)".into() }),
            model: Model::Multilingual,
            smart_placement: false,
            follow_cursor: false,
            live_transcript: false,
            sounds: false,
            restore_clipboard: false,
        };
        fs::write(&file.path, r#"{"future": 1}"#).unwrap();
        file.save(&settings).unwrap();
        assert_eq!(file.load(), Some(settings));
        assert!(fs::read_to_string(&file.path).unwrap().contains("future"));
    }

    #[test]
    fn damage_means_defaults_and_a_kept_copy() {
        let dir = TempDir::new();
        let file = SettingsFile::new(dir.0.join("settings.json"));
        fs::write(&file.path, "{ oops").unwrap();
        assert_eq!(file.load(), Some(Settings::default()));
        file.save(&Settings::default()).unwrap();
        assert_eq!(fs::read_to_string(dir.0.join("settings.broken.json")).unwrap(), "{ oops");
        fs::write(&file.path, r#"{"hotkey":"banana","mode":7,"microphone":{"id":1}}"#).unwrap();
        assert_eq!(file.load(), Some(Settings::default()));
    }
}
