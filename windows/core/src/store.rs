//! Small JSON files the user may also edit by hand: read tolerantly, written atomically, never clobbered.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

/// Identifies one version of a file on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    length: u64,
}

pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some(Stamp { modified: meta.modified().ok(), length: meta.len() })
}

/// `Ok(None)` if the file doesn't exist. An empty file is an error: it is what a crashed editor leaves behind.
pub fn read(path: &Path) -> Result<Option<Value>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    // Notepad on older Windows 10 puts a byte-order mark in front of UTF-8.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(bytes).map(Some).map_err(|e| e.to_string())
}

/// Writes next to the target and renames over it, so a crash or power cut leaves the old or the new file.
pub fn write(path: &Path, contents: &[u8]) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    // If the file is a link (a synced folder, dotfiles), replace what it points to, not the link.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let temporary = temporary_name(&target);
    let result = (|| {
        let mut file = File::create(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn temporary_name(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    target.with_file_name(name)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A directory that is removed when the test ends.
    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("64voice-test-{}-{n}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn round_trips_and_leaves_no_temporary_files() {
        let dir = TempDir::new();
        let path = dir.0.join("sub").join("file.json");
        assert_eq!(read(&path), Ok(None));
        let value = serde_json::json!({"z": 1, "a": [true]});
        write(&path, value.to_string().as_bytes()).unwrap();
        write(&path, value.to_string().as_bytes()).unwrap();
        assert_eq!(read(&path), Ok(Some(value)));
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn accepts_a_byte_order_mark_and_reports_damage() {
        let dir = TempDir::new();
        let path = dir.0.join("file.json");
        fs::write(&path, b"\xEF\xBB\xBF{\"a\":1}").unwrap();
        assert_eq!(read(&path), Ok(Some(serde_json::json!({"a": 1}))));
        for damage in ["", "{\"a\":", "nope"] {
            fs::write(&path, damage).unwrap();
            assert!(read(&path).is_err());
        }
    }
}
