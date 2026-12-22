//! The thread that owns the speech model: loads it, transcribes while the user talks, and lets go of it again.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::bias::BiasStrength;
use super::mel::SAMPLE_RATE;
use super::model::{Cancel, Load, SpeechError};
use super::recognizer::{Dictation, Recognizer};
use super::splice::Vocabulary;
use crate::dictionary::Dictionary;
use crate::session::SessionId;

/// Recorded audio, 16 kHz mono, appended to by the microphone thread.
pub type Recording = Arc<Mutex<Vec<f32>>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Loading,
    Ready,
    LoadFailed(String),
    /// The model was released to save memory. It comes back by itself with the next dictation.
    Unloaded,
    Preview(SessionId, String),
    Transcribed(SessionId, Result<String, String>),
}

enum Command {
    Configure(Option<Load>),
    Begin { session: SessionId, recording: Recording, previews: bool },
    Finish(SessionId),
    Abort,
}

/// Time between the end of one preview and the start of the next.
const PREVIEW_PAUSE: Duration = Duration::from_millis(700);
/// Nothing is shown for less audio than this.
const PREVIEW_FROM: usize = SAMPLE_RATE * 6 / 10;
/// Without previews, long recordings are still worked off along the way so that the end comes fast.
const WORTH_SETTLING: usize = SAMPLE_RATE * 10;

/// Sends work to the speech thread. Cheap calls, no waiting.
pub struct SpeechWorker {
    commands: Sender<Command>,
    /// Commands the thread hasn't looked at yet.
    waiting: Arc<AtomicUsize>,
    /// Stops the preview that is running right now.
    running: Arc<Mutex<Cancel>>,
}

impl SpeechWorker {
    /// `idle_unload`: release the model after this long without a dictation.
    pub fn start(
        dictionary: PathBuf,
        idle_unload: Option<Duration>,
        output: impl Fn(Output) + Send + 'static,
    ) -> std::io::Result<Self> {
        let (commands, inbox) = mpsc::channel();
        let running = Arc::new(Mutex::new(Cancel::default()));
        let waiting = Arc::new(AtomicUsize::new(0));
        let worker = Worker {
            inbox,
            waiting: waiting.clone(),
            running: running.clone(),
            output: Box::new(output),
            words: Words::new(dictionary),
            load: None,
            recognizer: None,
            has_failed: false,
            idle_unload,
        };
        thread::Builder::new().name("speech".into()).spawn(move || worker.run())?;
        Ok(Self { commands, waiting, running })
    }

    /// Every command makes the current work pointless, so it is stopped first.
    fn send(&self, command: Command) {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.running.lock().unwrap().cancel();
        // The thread only ends with the process.
        let _ = self.commands.send(command);
    }

    /// Loads a model, replacing the current one. `None` releases it, for example before its files change.
    pub fn configure(&self, load: Option<Load>) {
        self.send(Command::Configure(load));
    }

    /// A recording has started.
    pub fn begin(&self, session: SessionId, recording: Recording, previews: bool) {
        self.send(Command::Begin { session, recording, previews });
    }

    /// The recording is complete: answer with `Transcribed`.
    pub fn finish(&self, session: SessionId) {
        self.send(Command::Finish(session));
    }

    pub fn abort(&self) {
        self.send(Command::Abort);
    }
}

/// The dictionary, prepared for the recognizer again whenever the file changes.
struct Words {
    dictionary: Dictionary,
    vocabulary: Option<Vocabulary>,
}

impl Words {
    fn new(path: PathBuf) -> Self {
        let dictionary = Dictionary::open(path);
        Self { vocabulary: dictionary.vocabulary(BiasStrength::default()), dictionary }
    }

    fn refresh(&mut self) {
        if self.dictionary.refresh() {
            self.vocabulary = self.dictionary.vocabulary(BiasStrength::default());
        }
    }
}

struct Active {
    session: SessionId,
    recording: Recording,
    previews: bool,
    dictation: Dictation,
    next_look: Instant,
}

struct Worker {
    inbox: Receiver<Command>,
    waiting: Arc<AtomicUsize>,
    running: Arc<Mutex<Cancel>>,
    output: Box<dyn Fn(Output) + Send>,
    words: Words,
    load: Option<Load>,
    recognizer: Option<Recognizer>,
    has_failed: bool,
    idle_unload: Option<Duration>,
}

impl Worker {
    fn run(mut self) {
        let mut active: Option<Active> = None;
        let mut last_use = Instant::now();
        loop {
            let deadline = match (&active, self.idle_unload) {
                (Some(a), _) => Some(a.next_look),
                (None, Some(limit)) if self.recognizer.is_some() => Some(last_use + limit),
                _ => None,
            };
            let command = match deadline {
                None => self.inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => self.inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            if command.is_ok() {
                self.waiting.fetch_sub(1, Ordering::SeqCst);
            }
            match command {
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => match &mut active {
                    Some(a) => {
                        self.look(a);
                        last_use = Instant::now();
                    }
                    None => {
                        self.recognizer = None;
                        (self.output)(Output::Unloaded);
                    }
                },
                Ok(Command::Configure(load)) => {
                    self.recognizer = None;
                    self.has_failed = false;
                    self.load = load;
                    self.ensure_loaded();
                    last_use = Instant::now();
                }
                Ok(Command::Begin { session, recording, previews }) => {
                    active = Some(Active {
                        session,
                        recording,
                        previews,
                        dictation: Dictation::default(),
                        next_look: Instant::now() + PREVIEW_PAUSE,
                    });
                    self.words.refresh();
                    // After an idle unload this happens while the user is talking, so it is rarely noticed.
                    self.ensure_loaded();
                }
                Ok(Command::Abort) => active = None,
                Ok(Command::Finish(session)) => {
                    let Some(mut a) = active.take().filter(|a| a.session == session) else { continue };
                    if let Some(result) = self.finish(&mut a) {
                        (self.output)(Output::Transcribed(session, result));
                    }
                    last_use = Instant::now();
                }
            }
        }
    }

    fn ensure_loaded(&mut self) {
        let Some(load) = self.load.as_ref().filter(|_| self.recognizer.is_none() && !self.has_failed) else { return };
        (self.output)(Output::Loading);
        match Recognizer::load(load) {
            Ok(recognizer) => {
                self.recognizer = Some(recognizer);
                (self.output)(Output::Ready);
            }
            Err(e) => {
                self.has_failed = true;
                (self.output)(Output::LoadFailed(e.to_string()));
            }
        }
    }

    /// A fresh handle for the next run; whoever interrupts from now on stops that one.
    fn arm(&self) -> Cancel {
        let cancel = Cancel::default();
        *self.running.lock().unwrap() = cancel.clone();
        cancel
    }

    fn look(&mut self, a: &mut Active) {
        a.next_look = Instant::now() + PREVIEW_PAUSE;
        let cancel = self.arm();
        // A command that came just before the new handle was in place didn't stop it.
        if self.waiting.load(Ordering::SeqCst) > 0 {
            return;
        }
        let Some(recognizer) = &mut self.recognizer else { return };
        let audio = {
            let recording = a.recording.lock().unwrap();
            let open = a.dictation.open_samples(recording.len());
            if recording.len() < PREVIEW_FROM || !a.previews && open < WORTH_SETTLING {
                return;
            }
            recording.clone()
        };
        let started = Instant::now();
        if let Ok(text) = recognizer.preview(&mut a.dictation, &audio, self.words.vocabulary.as_ref(), &cancel)
            && a.previews
        {
            (self.output)(Output::Preview(a.session, text));
        }
        // On slow machines, leave time for everything else.
        a.next_look = Instant::now() + PREVIEW_PAUSE.max(started.elapsed().mul_f32(1.5));
    }

    /// `None` if it was called off.
    fn finish(&mut self, a: &mut Active) -> Option<Result<String, String>> {
        self.ensure_loaded();
        let cancel = self.arm();
        let Some(recognizer) = &mut self.recognizer else {
            let message = if self.load.is_none() { "The speech model isn't downloaded yet" } else { "The speech model couldn't be loaded" };
            return Some(Err(message.into()));
        };
        let audio = std::mem::take(&mut *a.recording.lock().unwrap());
        match recognizer.finish(&mut a.dictation, &audio, self.words.vocabulary.as_ref(), &cancel) {
            Ok(text) => Some(Ok(text)),
            Err(SpeechError::Cancelled) => None,
            Err(e) => Some(Err(e.to_string())),
        }
    }
}
