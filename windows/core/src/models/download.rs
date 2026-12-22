//! Fetches model files: resumable, verified against pinned hashes, and patient with bad connections.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::{Model, ModelFile};

/// A response to a request for a file from some offset on.
pub struct Response {
    /// Offset of the first byte in `body`: the requested one, or 0 if the server ignored it.
    pub start: u64,
    pub body: Box<dyn Read>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// No connection, or the name could not be resolved.
    Offline,
    /// The server answered with an error.
    Status(u16),
    Other(String),
}

pub trait Transport {
    fn get(&self, url: &str, from: u64) -> Result<Response, FetchError>;
    /// Free space on the disk that holds `folder`, if known.
    fn free_space(&self, folder: &Path) -> Option<u64>;
    /// Waits before another attempt; returns false if the download was cancelled meanwhile.
    fn wait(&self, time: Duration) -> bool;
    fn cancelled(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    /// Bytes per second over the last few seconds; 0 while unknown.
    pub speed: f64,
    pub is_retrying: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadError {
    Cancelled,
    Offline,
    Server(String),
    NoSpace { needed: u64 },
    Disk(String),
    /// The finished file isn't the one that was published. Seen with proxies that alter downloads.
    WrongContents(&'static str),
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "Download paused."),
            Self::Offline => write!(f, "No internet connection. The speech model has to be downloaded once; after that 64Voice works offline."),
            Self::Server(e) => write!(f, "The download server didn't cooperate ({e}). Try again in a while."),
            Self::NoSpace { needed } => {
                write!(f, "Not enough disk space. Free up {} MB and try again.", needed.div_ceil(1_000_000))
            }
            Self::Disk(e) => write!(f, "The model couldn't be saved: {e}"),
            Self::WrongContents(name) => {
                write!(f, "The downloaded {name} is damaged. A proxy or antivirus may be changing it; try another network.")
            }
        }
    }
}

impl std::error::Error for DownloadError {}

const ATTEMPTS_WITHOUT_PROGRESS: u32 = 6;

/// A file only gets its final name after its hash was checked, so existing with the right size means good.
pub fn is_installed(model: Model, folder: &Path) -> bool {
    model.files().iter().all(|f| is_complete(f, folder))
}

fn is_complete(file: &ModelFile, folder: &Path) -> bool {
    fs::metadata(folder.join(file.name)).is_ok_and(|m| m.len() == file.size)
}

fn partial_path(file: &ModelFile, folder: &Path) -> PathBuf {
    folder.join(format!("{}.part", file.name))
}

/// Brings `folder` up to date with `model`. Picks up where an earlier attempt stopped.
pub fn install(
    model: Model,
    folder: &Path,
    transport: &dyn Transport,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), DownloadError> {
    install_files(model.files(), &|f| model.url(f), folder, transport, progress)
}

fn install_files(
    files: &'static [ModelFile],
    url: &dyn Fn(&ModelFile) -> String,
    folder: &Path,
    transport: &dyn Transport,
    progress: &mut dyn FnMut(Progress),
) -> Result<(), DownloadError> {
    fs::create_dir_all(folder).map_err(disk)?;
    let missing: Vec<&ModelFile> = files.iter().filter(|f| !is_complete(f, folder)).collect();
    let on_disk = |f: &ModelFile| fs::metadata(partial_path(f, folder)).map_or(0, |m| m.len().min(f.size));
    let needed: u64 = missing.iter().map(|f| f.size - on_disk(f)).sum();
    // Leave the system some air.
    let reserve = 200_000_000.min(needed);
    if let Some(free) = transport.free_space(folder)
        && free < needed + reserve
    {
        return Err(DownloadError::NoSpace { needed: needed + reserve - free });
    }

    let total = files.iter().map(|f| f.size).sum();
    let mut meter = Meter { total, before: total - missing.iter().map(|f| f.size).sum::<u64>(), samples: Vec::new() };
    for file in missing {
        fetch(file, &url(file), folder, transport, &mut |done, is_retrying| {
            progress(meter.read(done, is_retrying));
        })?;
        meter.before += file.size;
    }
    progress(Progress { done: total, total, speed: 0.0, is_retrying: false });
    Ok(())
}

struct Meter {
    total: u64,
    /// Bytes of the files that are finished.
    before: u64,
    samples: Vec<(Instant, u64)>,
}

impl Meter {
    fn read(&mut self, done: u64, is_retrying: bool) -> Progress {
        const WINDOW: Duration = Duration::from_secs(5);
        let (now, done) = (Instant::now(), self.before + done);
        self.samples.retain(|(t, d)| now - *t < WINDOW && *d <= done);
        self.samples.push((now, done));
        let (since, from) = self.samples[0];
        let elapsed = (now - since).as_secs_f64();
        let speed = if elapsed > 0.5 && !is_retrying { (done - from) as f64 / elapsed } else { 0.0 };
        Progress { done, total: self.total, speed, is_retrying }
    }
}

fn disk(e: io::Error) -> DownloadError {
    DownloadError::Disk(e.to_string())
}

fn fetch(
    file: &ModelFile,
    url: &str,
    folder: &Path,
    transport: &dyn Transport,
    progress: &mut dyn FnMut(u64, bool),
) -> Result<(), DownloadError> {
    let partial = partial_path(file, folder);
    let mut has_started_over = false;
    loop {
        let hash = fetch_partial(file, url, &partial, transport, progress)?;
        if hash == file.sha256 {
            return fs::rename(&partial, folder.join(file.name)).map_err(disk);
        }
        // Possibly a leftover from an interrupted write. Once more from the start, then give up.
        fs::remove_file(&partial).map_err(disk)?;
        if std::mem::replace(&mut has_started_over, true) {
            return Err(DownloadError::WrongContents(file.name));
        }
    }
}

/// Completes the partial file and returns the hash of all of it.
fn fetch_partial(
    file: &ModelFile,
    url: &str,
    partial: &Path,
    transport: &dyn Transport,
    progress: &mut dyn FnMut(u64, bool),
) -> Result<String, DownloadError> {
    let mut out = OpenOptions::new().create(true).read(true).append(true).open(partial).map_err(disk)?;
    let mut buffer = vec![0u8; 1 << 17];
    let (mut hasher, mut done) = (Sha256::new(), 0u64);
    if out.metadata().map_err(disk)?.len() > file.size {
        out.set_len(0).map_err(disk)?;
    }
    loop {
        match out.read(&mut buffer).map_err(disk)? {
            0 => break,
            n => {
                hasher.update(&buffer[..n]);
                done += n as u64;
            }
        }
    }

    let mut failures = 0;
    while done < file.size {
        if transport.cancelled() {
            return Err(DownloadError::Cancelled);
        }
        progress(done, failures > 0);
        let before = done;
        let error = match transport.get(url, done) {
            Ok(mut response) => {
                if response.start != done {
                    // No support for resuming: start over.
                    out.set_len(0).map_err(disk)?;
                    (hasher, done) = (Sha256::new(), 0);
                }
                receive(&mut *response.body, &mut out, file.size, &mut done, &mut hasher, &mut buffer, transport, progress)?
            }
            Err(e) => e,
        };
        if done == file.size {
            break;
        }
        failures = if done > before { 1 } else { failures + 1 };
        // "Not found" and the like won't fix themselves.
        let is_final = matches!(error, FetchError::Status(400..=407 | 409..=428 | 430..=499));
        if is_final || failures >= ATTEMPTS_WITHOUT_PROGRESS {
            return Err(match error {
                FetchError::Offline => DownloadError::Offline,
                FetchError::Status(code) => DownloadError::Server(format!("error {code}")),
                FetchError::Other(e) => DownloadError::Server(e),
            });
        }
        progress(done, true);
        if !transport.wait(Duration::from_secs(1 << (failures - 1).min(4))) {
            return Err(DownloadError::Cancelled);
        }
    }
    out.sync_all().map_err(disk)?;
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Writes one response to disk. Returns why it ended; reaching the full size is up to the caller to check.
#[allow(clippy::too_many_arguments)]
fn receive(
    body: &mut dyn Read,
    out: &mut File,
    size: u64,
    done: &mut u64,
    hasher: &mut Sha256,
    buffer: &mut [u8],
    transport: &dyn Transport,
    progress: &mut dyn FnMut(u64, bool),
) -> Result<FetchError, DownloadError> {
    let mut reported = Instant::now();
    while *done < size {
        if transport.cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let room = usize::try_from(size - *done).unwrap_or(usize::MAX).min(buffer.len());
        match body.read(&mut buffer[..room]) {
            Ok(0) => return Ok(FetchError::Other("the connection was closed early".into())),
            Ok(n) => {
                out.write_all(&buffer[..n]).map_err(disk)?;
                hasher.update(&buffer[..n]);
                *done += n as u64;
                if reported.elapsed() > Duration::from_millis(100) {
                    reported = Instant::now();
                    progress(*done, false);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Ok(FetchError::Other(e.to_string())),
        }
    }
    Ok(FetchError::Other(String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TempDir;
    use std::cell::{Cell, RefCell};

    // SHA-256 of "abc" and of a megabyte of 'a'.
    static FILES: [ModelFile; 2] = [
        ModelFile {
            name: "abc",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        },
        ModelFile {
            name: "many",
            size: 1_000_000,
            sha256: "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        },
    ];

    /// Serves the files, misbehaving as told.
    #[derive(Default)]
    struct Server {
        /// Bytes after which each successive connection breaks.
        breaks: RefCell<Vec<usize>>,
        ignores_offsets: bool,
        error: Option<FetchError>,
        corrupt: Cell<u32>,
        free: Option<u64>,
        requests: RefCell<Vec<u64>>,
        waited: Cell<u64>,
        cancelled: Cell<bool>,
    }

    impl Transport for Server {
        fn get(&self, url: &str, from: u64) -> Result<Response, FetchError> {
            self.requests.borrow_mut().push(from);
            if let Some(e) = &self.error {
                return Err(e.clone());
            }
            let mut contents = if url.ends_with("abc") { b"abc".to_vec() } else { vec![b'a'; 1_000_000] };
            if self.corrupt.get() > 0 {
                self.corrupt.set(self.corrupt.get() - 1);
                contents[0] ^= 1;
            }
            let start = if self.ignores_offsets { 0 } else { from };
            let mut body = contents.split_off(start as usize);
            if let Some(limit) = self.breaks.borrow_mut().pop() {
                body.truncate(limit);
            }
            Ok(Response { start, body: Box::new(io::Cursor::new(body)) })
        }
        fn free_space(&self, _: &Path) -> Option<u64> {
            self.free
        }
        fn wait(&self, time: Duration) -> bool {
            self.waited.set(self.waited.get() + time.as_secs());
            true
        }
        fn cancelled(&self) -> bool {
            self.cancelled.get()
        }
    }

    fn run(server: &Server, dir: &TempDir) -> Result<Vec<Progress>, DownloadError> {
        let mut seen = Vec::new();
        install_files(&FILES, &|f| format!("https://x/{}", f.name), &dir.0, server, &mut |p| seen.push(p)).map(|()| seen)
    }

    fn names(dir: &TempDir) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn downloads_verifies_and_does_nothing_the_second_time() {
        let (dir, server) = (TempDir::new(), Server::default());
        let seen = run(&server, &dir).unwrap();
        assert_eq!(names(&dir), ["abc", "many"]);
        assert!(seen.windows(2).all(|w| w[0].done <= w[1].done));
        assert_eq!(seen.last().unwrap().done, 1_000_003);
        run(&server, &dir).unwrap();
        assert_eq!(server.requests.borrow().len(), 2);
    }

    #[test]
    fn resumes_after_broken_connections_and_restarts() {
        let dir = TempDir::new();
        let server = Server { breaks: RefCell::new(vec![usize::MAX, 0, 500_000, 200_000, usize::MAX]), ..Server::default() };
        run(&server, &dir).unwrap();
        assert_eq!(*server.requests.borrow(), [0, 0, 200_000, 700_000, 700_000]);

        // A leftover from an earlier run of the app is used as well.
        fs::rename(dir.0.join("many"), dir.0.join("many.part")).unwrap();
        OpenOptions::new().write(true).open(dir.0.join("many.part")).unwrap().set_len(999_000).unwrap();
        let server = Server::default();
        run(&server, &dir).unwrap();
        assert_eq!(*server.requests.borrow(), [999_000]);
    }

    #[test]
    fn copes_with_servers_that_cannot_resume() {
        let dir = TempDir::new();
        let server =
            Server { breaks: RefCell::new(vec![usize::MAX, 600_000, usize::MAX]), ignores_offsets: true, ..Server::default() };
        run(&server, &dir).unwrap();
        assert_eq!(names(&dir), ["abc", "many"]);
    }

    #[test]
    fn altered_files_are_never_installed() {
        let (dir, server) = (TempDir::new(), Server { corrupt: Cell::new(1), ..Server::default() });
        run(&server, &dir).unwrap();
        let (dir, server) = (TempDir::new(), Server { corrupt: Cell::new(9), ..Server::default() });
        assert_eq!(run(&server, &dir), Err(DownloadError::WrongContents("abc")));
        assert!(names(&dir).is_empty());
    }

    #[test]
    fn gives_clear_errors() {
        let dir = TempDir::new();
        let offline = Server { error: Some(FetchError::Offline), ..Server::default() };
        assert_eq!(run(&offline, &dir), Err(DownloadError::Offline));
        assert_eq!(offline.requests.borrow().len(), 6);
        assert_eq!(offline.waited.get(), 1 + 2 + 4 + 8 + 16);
        let missing = Server { error: Some(FetchError::Status(404)), ..Server::default() };
        assert!(matches!(run(&missing, &dir), Err(DownloadError::Server(_))));
        assert_eq!(missing.requests.borrow().len(), 1, "no point in repeating that");
        let full = Server { free: Some(1_500_000), ..Server::default() };
        assert_eq!(run(&full, &dir), Err(DownloadError::NoSpace { needed: 500_006 }));
        let cancelled = Server { cancelled: Cell::new(true), ..Server::default() };
        assert_eq!(run(&cancelled, &dir), Err(DownloadError::Cancelled));
    }
}
