//! One dictation from key press to pasted text, as a state machine.
//!
//! Everything that takes time (opening the microphone, transcribing, pasting) happens elsewhere. This module
//! is told about events and answers with things to do, so the whole flow can be tested without a microphone.
//! Answers to old requests carry the number of the session they belong to; a cancelled one can't act.

use std::time::{Duration, Instant};

use crate::audio::chime::Sound;
use crate::hotkey::HotkeyEvent;
use crate::notch::Phase;
use crate::settings::Mode;

/// The hotkey must have been down alone for this long before the microphone opens. AltGr combinations are
/// typed faster than that, so typing "@" never touches the microphone.
pub const CHORD_GRACE: Duration = Duration::from_millis(140);
/// In hybrid mode, releasing the key earlier than this is a tap: recording goes on hands-free.
const HOLD_THRESHOLD: Duration = Duration::from_millis(300);
/// Shorter recordings are accidents.
const SHORTEST_RECORDING: f64 = 0.3;

const DONE_FOR: f64 = 0.6;
const NOTHING_HEARD_FOR: f64 = 1.1;
const ERROR_FOR: f64 = 1.8;
/// Errors that ask the user to do something stay long enough to be read.
const ADVICE_FOR: f64 = 3.2;

pub type SessionId = u64;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Hotkey(HotkeyEvent),
    /// The time asked for with `Action::StartGrace` is over.
    GraceOver(SessionId),
    MicrophoneOpened(SessionId),
    MicrophoneFailed(SessionId, MicrophoneProblem),
    /// The microphone went away for good in the middle of a recording. What was heard so far is still used.
    MicrophoneLost(SessionId),
    /// The microphone is closed and this many seconds were recorded.
    Recorded(SessionId, f64),
    Preview(SessionId, String),
    Transcribed(SessionId, Result<String, String>),
    Inserted(SessionId, Inserted),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicrophoneProblem {
    /// Turned off in Windows' privacy settings.
    Blocked,
    /// There is no microphone at all.
    Missing,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inserted {
    Pasted,
    /// The window in front runs as administrator, so Windows doesn't let other apps type into it.
    Elevated,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    StartGrace(SessionId),
    OpenMicrophone(SessionId),
    /// Stop recording. With `keep`, answer with `Event::Recorded`; otherwise forget the audio.
    CloseMicrophone { keep: bool },
    /// Take Esc away from other apps, or give it back.
    WantEscape(bool),
    /// Ask Windows for precise timing and full speed while a dictation is going on.
    Hurry(bool),
    Play(Sound),
    Show(Phase),
    SetTranscript(String),
    HideAfter(f64),
    /// Turn the recording into text and answer with `Event::Transcribed`.
    Transcribe(SessionId),
    CancelTranscription,
    /// Paste and answer with `Event::Inserted`.
    Insert(SessionId, String),
    CopyToClipboard(String),
    OpenMicrophonePrivacy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// The key is down, but it may still turn out to be part of a shortcut.
    Pending,
    Recording {
        /// When the key went down, while it is still held from then.
        pressed: Option<Instant>,
    },
    /// Recording has ended; waiting for the rest of the audio.
    Closing,
    Transcribing,
    Inserting,
}

pub struct Session {
    state: State,
    id: SessionId,
    pressed_at: Instant,
    pub mode: Mode,
    /// Whether the speech model is ready; if not, the notch says so instead of just waiting.
    pub model_ready: bool,
    last_transcript: String,
}

impl Session {
    pub fn new(mode: Mode) -> Self {
        Self {
            state: State::Idle,
            id: 0,
            pressed_at: Instant::now(),
            mode,
            model_ready: false,
            last_transcript: String::new(),
        }
    }

    pub fn is_idle(&self) -> bool {
        self.state == State::Idle
    }

    pub fn is_recording(&self) -> bool {
        matches!(self.state, State::Recording { .. })
    }

    /// Whether this number belongs to the recording in progress, and not to one that was cancelled.
    pub fn is_live_session(&self, id: SessionId) -> bool {
        id == self.id && self.is_live()
    }

    pub fn last_transcript(&self) -> &str {
        &self.last_transcript
    }

    pub fn handle(&mut self, event: Event, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        match event {
            Event::Hotkey(HotkeyEvent::Down) => self.key_down(now, &mut out),
            Event::Hotkey(HotkeyEvent::Up) => self.key_up(now, &mut out),
            Event::Hotkey(HotkeyEvent::Chord) => self.chord(&mut out),
            Event::Hotkey(HotkeyEvent::Escape) => self.cancel(&mut out),
            Event::GraceOver(id) if id == self.id && self.state == State::Pending => {
                self.record(Some(self.pressed_at), &mut out);
            }
            Event::MicrophoneOpened(id) if id == self.id && self.is_recording() => out.push(Action::Play(Sound::Start)),
            Event::MicrophoneFailed(id, problem) if self.is_live_session(id) => {
                self.microphone_failed(problem, &mut out);
            }
            Event::MicrophoneLost(id) if id == self.id && self.is_recording() => self.finish(&mut out),
            Event::Recorded(id, seconds) if id == self.id && self.state == State::Closing => {
                self.recorded(seconds, &mut out);
            }
            Event::Preview(id, text) if id == self.id && self.is_recording() => out.push(Action::SetTranscript(text)),
            Event::Transcribed(id, result) if id == self.id && self.state == State::Transcribing => {
                self.transcribed(result, &mut out);
            }
            Event::Inserted(id, result) if id == self.id && self.state == State::Inserting => {
                self.inserted(result, &mut out);
            }
            // Too late: that session was cancelled.
            _ => {}
        }
        out
    }

    fn is_live(&self) -> bool {
        matches!(self.state, State::Recording { .. } | State::Closing)
    }

    fn key_down(&mut self, now: Instant, out: &mut Vec<Action>) {
        match self.state {
            State::Idle => {
                self.id += 1;
                self.state = State::Pending;
                self.pressed_at = now;
                out.extend([Action::Hurry(true), Action::StartGrace(self.id)]);
            }
            // The second press ends a hands-free recording.
            State::Recording { .. } if self.mode != Mode::Hold => self.finish(out),
            _ => {}
        }
    }

    fn key_up(&mut self, now: Instant, out: &mut Vec<Action>) {
        match self.state {
            // Released right away: a tap.
            State::Pending if self.mode == Mode::Hold => self.end(out),
            State::Pending => self.record(None, out),
            State::Recording { pressed: Some(at) } => {
                self.state = State::Recording { pressed: None };
                match self.mode {
                    Mode::Hold => self.finish(out),
                    Mode::Hybrid if now.saturating_duration_since(at) >= HOLD_THRESHOLD => self.finish(out),
                    Mode::Hybrid | Mode::Toggle => {}
                }
            }
            _ => {}
        }
    }

    /// The hotkey turned out to be part of a shortcut or of AltGr typing.
    fn chord(&mut self, out: &mut Vec<Action>) {
        match self.state {
            State::Pending => self.end(out),
            State::Recording { pressed: Some(_) } => self.cancel(out),
            _ => {}
        }
    }

    fn record(&mut self, pressed: Option<Instant>, out: &mut Vec<Action>) {
        self.state = State::Recording { pressed };
        out.extend([
            Action::OpenMicrophone(self.id),
            Action::WantEscape(true),
            Action::SetTranscript(String::new()),
            Action::Show(Phase::Listening),
        ]);
    }

    fn microphone_failed(&mut self, problem: MicrophoneProblem, out: &mut Vec<Action>) {
        let (message, time) = match problem {
            MicrophoneProblem::Blocked => {
                out.push(Action::OpenMicrophonePrivacy);
                ("Microphone access is off".to_owned(), ADVICE_FOR)
            }
            MicrophoneProblem::Missing => ("No microphone found".to_owned(), ERROR_FOR),
            MicrophoneProblem::Failed(message) => (message, ERROR_FOR),
        };
        self.fail(message, time, out);
    }

    fn finish(&mut self, out: &mut Vec<Action>) {
        self.state = State::Closing;
        out.extend([
            Action::CloseMicrophone { keep: true },
            Action::Play(Sound::Stop),
            Action::Show(Phase::Transcribing),
        ]);
        if !self.model_ready {
            out.push(Action::SetTranscript("Loading speech model…".into()));
        }
    }

    fn recorded(&mut self, seconds: f64, out: &mut Vec<Action>) {
        if seconds < SHORTEST_RECORDING {
            out.extend([Action::CancelTranscription, Action::HideAfter(0.0)]);
            self.end(out);
            return;
        }
        self.state = State::Transcribing;
        out.push(Action::Transcribe(self.id));
    }

    fn transcribed(&mut self, result: Result<String, String>, out: &mut Vec<Action>) {
        match result {
            Ok(text) if text.trim().is_empty() => {
                out.extend([
                    Action::Show(Phase::Error("Didn't catch that".into())),
                    Action::HideAfter(NOTHING_HEARD_FOR),
                ]);
                self.end(out);
            }
            Ok(text) => {
                self.state = State::Inserting;
                self.last_transcript.clone_from(&text);
                out.push(Action::Insert(self.id, text));
            }
            Err(message) => self.fail(message, ADVICE_FOR, out),
        }
    }

    fn inserted(&mut self, result: Inserted, out: &mut Vec<Action>) {
        if result == Inserted::Pasted {
            out.extend([Action::Show(Phase::Done), Action::HideAfter(DONE_FOR)]);
            self.end(out);
            return;
        }
        out.push(Action::CopyToClipboard(self.last_transcript.clone()));
        let (message, time) = match result {
            Inserted::Elevated => ("Admin window. Press Ctrl+V to paste", ADVICE_FOR),
            _ => ("Couldn't paste. Copied instead", ERROR_FOR),
        };
        self.fail(message.into(), time, out);
    }

    fn fail(&mut self, message: String, time: f64, out: &mut Vec<Action>) {
        out.extend([Action::Play(Sound::Error), Action::Show(Phase::Error(message)), Action::HideAfter(time)]);
        self.end(out);
    }

    /// Esc, a shortcut, or shutting down: drop everything without pasting.
    pub fn cancel(&mut self, out: &mut Vec<Action>) {
        match self.state {
            State::Idle => return,
            State::Pending => {}
            State::Recording { .. } | State::Closing => {
                out.extend([Action::CloseMicrophone { keep: false }, Action::CancelTranscription, Action::HideAfter(0.0)]);
            }
            State::Transcribing => out.extend([Action::CancelTranscription, Action::HideAfter(0.0)]),
            // The paste is already on its way; hiding the notch is all that is left to do.
            State::Inserting => out.push(Action::HideAfter(0.0)),
        }
        self.end(out);
    }

    fn end(&mut self, out: &mut Vec<Action>) {
        if self.state != State::Pending {
            out.push(Action::WantEscape(false));
        }
        out.push(Action::Hurry(false));
        self.state = State::Idle;
        self.id += 1;
    }
}

/// Whether a dictated text needs a space in front, given the character before the text cursor.
pub fn needs_leading_space(previous: char, text: &str) -> bool {
    let starts_a_word = text.chars().next().is_some_and(|c| c.is_alphanumeric());
    starts_a_word && !previous.is_whitespace() && !previous.is_control() && !"([{\"'“‘/-".contains(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_space_goes_between_words_but_not_into_brackets() {
        for before in ['a', '.', ',', ')', '✓', 'é'] {
            assert!(needs_leading_space(before, "Hello"), "{before}");
        }
        for before in [' ', '\n', '\r', '\u{a0}', '(', '"', '“', '/', '-'] {
            assert!(!needs_leading_space(before, "Hello"), "{before}");
        }
        assert!(!needs_leading_space('a', ", and") && !needs_leading_space('a', ""));
    }
    use Action as A;

    struct Run {
        session: Session,
        now: Instant,
        actions: Vec<Action>,
    }

    impl Run {
        fn new(mode: Mode) -> Self {
            let mut session = Session::new(mode);
            session.model_ready = true;
            Self { session, now: Instant::now(), actions: Vec::new() }
        }
        fn at(&mut self, ms: u64) -> &mut Self {
            self.now += Duration::from_millis(ms);
            self
        }
        fn send(&mut self, event: Event) -> &mut Self {
            self.actions = self.session.handle(event, self.now);
            self
        }
        fn key(&mut self, event: HotkeyEvent) -> &mut Self {
            self.send(Event::Hotkey(event))
        }
        fn id(&self) -> SessionId {
            self.session.id
        }
        fn has(&self, action: &Action) -> bool {
            self.actions.contains(action)
        }
        /// Holds the key until the microphone is open.
        fn start_holding(&mut self) -> &mut Self {
            self.key(HotkeyEvent::Down).at(140);
            let id = self.id();
            self.send(Event::GraceOver(id));
            assert!(self.has(&A::OpenMicrophone(id)));
            self.send(Event::MicrophoneOpened(id))
        }
        fn hear(&mut self, text: &str) -> &mut Self {
            let id = self.id();
            self.send(Event::Recorded(id, 2.0));
            assert_eq!(self.actions, [A::Transcribe(id)]);
            self.send(Event::Transcribed(id, Ok(text.into())))
        }
    }

    #[test]
    fn hold_talk_release_paste() {
        for mode in [Mode::Hybrid, Mode::Hold] {
            let mut r = Run::new(mode);
            r.start_holding();
            assert_eq!(r.actions, [A::Play(Sound::Start)]);
            let id = r.id();
            r.at(700).send(Event::Preview(id, "hello".into()));
            assert_eq!(r.actions, [A::SetTranscript("hello".into())]);
            r.at(700).key(HotkeyEvent::Up);
            assert!(r.has(&A::CloseMicrophone { keep: true }) && r.has(&A::Show(Phase::Transcribing)));
            r.hear("hello there");
            assert_eq!(r.actions, [A::Insert(id, "hello there".into())]);
            r.send(Event::Inserted(id, Inserted::Pasted));
            let expected =
                [A::Show(Phase::Done), A::HideAfter(0.6), A::WantEscape(false), A::Hurry(false)];
            assert_eq!(r.actions, expected);
            assert!(r.session.is_idle());
            assert_eq!(r.session.last_transcript(), "hello there");
        }
    }

    #[test]
    fn a_tap_is_hands_free_until_the_next_press() {
        for mode in [Mode::Hybrid, Mode::Toggle] {
            let mut r = Run::new(mode);
            r.key(HotkeyEvent::Down).at(60).key(HotkeyEvent::Up);
            assert!(r.has(&A::OpenMicrophone(r.id())));
            r.at(5000).key(HotkeyEvent::Down);
            assert!(r.has(&A::CloseMicrophone { keep: true }));
            r.at(50).key(HotkeyEvent::Up);
            assert_eq!(r.actions, []);
        }
        // Held a little longer than the grace period, but still a tap.
        let mut r = Run::new(Mode::Hybrid);
        r.start_holding().at(100).key(HotkeyEvent::Up);
        assert_eq!(r.actions, []);
        assert!(r.session.is_recording());
        // In toggle mode even a long press only starts.
        let mut r = Run::new(Mode::Toggle);
        r.start_holding().at(3000).key(HotkeyEvent::Up);
        assert!(r.session.is_recording());
        // In hold mode a tap does nothing at all.
        let mut r = Run::new(Mode::Hold);
        r.key(HotkeyEvent::Down).at(60).key(HotkeyEvent::Up);
        assert_eq!(r.actions, [A::Hurry(false)]);
    }

    #[test]
    fn a_late_failure_of_a_cancelled_recording_leaves_the_next_one_alone() {
        let mut r = Run::new(Mode::Hybrid);
        r.start_holding();
        let old = r.id();
        assert!(r.session.is_live_session(old));
        r.at(400).key(HotkeyEvent::Escape);
        assert!(!r.session.is_live_session(old));
        r.key(HotkeyEvent::Up);
        r.start_holding();
        r.send(Event::MicrophoneFailed(old, MicrophoneProblem::Missing));
        assert_eq!(r.actions, []);
        assert!(r.session.is_recording() && !r.session.is_live_session(old) && r.session.is_live_session(r.id()));
    }

    #[test]
    fn typing_with_altgr_never_opens_the_microphone() {
        let mut r = Run::new(Mode::Hybrid);
        r.key(HotkeyEvent::Down);
        let id = r.id();
        assert_eq!(r.actions, [A::Hurry(true), A::StartGrace(id)]);
        r.at(80).key(HotkeyEvent::Chord);
        assert_eq!(r.actions, [A::Hurry(false)]);
        r.at(60).send(Event::GraceOver(id));
        assert_eq!(r.actions, []);
        r.key(HotkeyEvent::Up);
        assert_eq!(r.actions, []);
        // A slow one is dropped as soon as the other key comes.
        r.start_holding().at(400).key(HotkeyEvent::Chord);
        assert!(r.has(&A::CloseMicrophone { keep: false }) && r.session.is_idle());
        // Typing during a hands-free recording is fine.
        let mut r = Run::new(Mode::Hybrid);
        r.key(HotkeyEvent::Down).at(50).key(HotkeyEvent::Up).key(HotkeyEvent::Chord);
        assert!(r.session.is_recording());
    }

    #[test]
    fn escape_cancels_at_every_stage_and_late_answers_are_ignored() {
        let mut r = Run::new(Mode::Hybrid);
        r.key(HotkeyEvent::Escape);
        assert_eq!(r.actions, []);
        r.start_holding().at(900);
        let id = r.id();
        r.key(HotkeyEvent::Escape);
        assert!(r.has(&A::CloseMicrophone { keep: false }) && r.has(&A::WantEscape(false)));
        for late in [
            Event::Recorded(id, 3.0),
            Event::Transcribed(id, Ok("x".into())),
            Event::Inserted(id, Inserted::Failed),
            Event::Preview(id, "x".into()),
            Event::MicrophoneFailed(id, MicrophoneProblem::Missing),
        ] {
            assert_eq!(r.send(late).actions, []);
        }
        r.key(HotkeyEvent::Up).start_holding().at(900).key(HotkeyEvent::Up);
        let id = r.id();
        r.send(Event::Recorded(id, 2.0)).key(HotkeyEvent::Escape);
        assert!(r.has(&A::CancelTranscription) && r.session.is_idle());
    }

    #[test]
    fn problems_are_shown_and_the_text_is_never_lost() {
        let mut r = Run::new(Mode::Hybrid);
        r.start_holding();
        let id = r.id();
        r.send(Event::MicrophoneFailed(id, MicrophoneProblem::Blocked));
        assert!(r.has(&A::OpenMicrophonePrivacy) && r.has(&A::Play(Sound::Error)) && r.session.is_idle());

        for (problem, message) in [
            (Inserted::Elevated, "Admin window. Press Ctrl+V to paste"),
            (Inserted::Failed, "Couldn't paste. Copied instead"),
        ] {
            r.key(HotkeyEvent::Up).start_holding().at(900).key(HotkeyEvent::Up).hear("some text");
            let id = r.id();
            r.send(Event::Inserted(id, problem));
            assert!(r.has(&A::CopyToClipboard("some text".into())));
            assert!(r.has(&A::Show(Phase::Error(message.into()))));
        }

        r.start_holding().at(900).key(HotkeyEvent::Up).hear("  ");
        assert!(r.has(&A::Show(Phase::Error("Didn't catch that".into()))));
        assert_eq!(r.session.last_transcript(), "some text");
    }

    #[test]
    fn short_and_interrupted_recordings() {
        let mut r = Run::new(Mode::Hold);
        r.start_holding().at(100).key(HotkeyEvent::Up);
        let id = r.id();
        r.send(Event::Recorded(id, 0.2));
        assert!(r.has(&A::HideAfter(0.0)) && r.session.is_idle());
        // Unplugged while talking: use what is there.
        r.start_holding().at(2000);
        let id = r.id();
        r.send(Event::MicrophoneLost(id));
        assert!(r.has(&A::CloseMicrophone { keep: true }));
        r.key(HotkeyEvent::Up);
        assert_eq!(r.actions, []);
        r.hear("half a sentence");
        assert!(r.has(&A::Insert(id, "half a sentence".into())));
    }

    #[test]
    fn waiting_for_the_model_is_explained() {
        let mut r = Run::new(Mode::Hybrid);
        r.session.model_ready = false;
        r.start_holding().at(900).key(HotkeyEvent::Up);
        assert!(r.has(&A::SetTranscript("Loading speech model…".into())));
    }
}
