//! Puts everything together on the main thread: events come in from the other threads, `Session` decides, and
//! the actions go back out.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use voice_core::dictionary::{Dictionary, DictionaryError, Entry};
use voice_core::hotkey::HotkeyEvent;
use voice_core::models::download::{DownloadError, is_installed};
use voice_core::models::Model;
use voice_core::notch::Phase;
use voice_core::notch::motion::Options;
use voice_core::session::{Action, CHORD_GRACE, Event, Session, SessionId};
use voice_core::settings::{Microphone, Mode, Settings, SettingsFile};
use voice_core::speech::Load;
use voice_core::speech::worker::{Output, Recording, SpeechWorker};
use voice_core::ui::settings::{Id, ModelState, Page, View};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer, MSG, PBT_APMRESUMEAUTOMATIC,
    PostQuitMessage, RegisterWindowMessageW, SetTimer, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CONTEXTMENU,
    WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE, WM_TIMER,
    WM_WTSSESSION_CHANGE, WS_POPUP, WTS_SESSION_UNLOCK,
};
use windows::core::{PCWSTR, w};

use crate::capture::{self, Capture};
use crate::download::{Download, Update};
use crate::hook::KeyboardHook;
use crate::insert::Inserter;
use crate::overlay::Overlay;
use crate::settings_window::{self, Change};
use crate::tray::{self, MenuItem, TRAY_MESSAGE, Tray};
use crate::win::{self, Com, Outlet};
use crate::{sound, system};

/// Class of the hidden main window. A second copy of the program looks for it.
pub const MAIN_CLASS: PCWSTR = w!("64VoiceMain");
/// Sent by a second copy of the program instead of running itself.
pub const SHOW_SETTINGS: u32 = WM_APP + 11;

const GRACE_TIMER: usize = 1;
const DEVICE_TIMER: usize = 2;

const COPY_LAST: usize = 1;
const ADD_WORD: usize = 2;
const SETTINGS: usize = 3;
const QUIT: usize = 4;
const DEFAULT_MICROPHONE: usize = 100;

/// From other threads, or from the settings window.
pub enum Message {
    Session(Event),
    Speech(Output),
    /// The number tells downloads apart, so a replaced one has no effect any more.
    Download(u64, Update),
    Settings(Change),
}

struct App {
    window: HWND,
    outlet: Outlet<Message>,
    settings: Settings,
    settings_file: SettingsFile,
    session: Session,
    pending_grace: Option<SessionId>,

    hook: KeyboardHook,
    overlay: Overlay,
    inserter: Inserter,
    speech: SpeechWorker,
    capture: Option<Capture>,
    recording: Recording,

    model: ModelState,
    download: Option<Download>,
    download_number: u64,

    tray: Tray,
    view: View,
    dictionary: Dictionary,
    /// The entry that is being edited in the settings window.
    edited: Option<Entry>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static INBOX: RefCell<Option<Receiver<Message>>> = const { RefCell::new(None) };
}

/// Does nothing while the app is already busy further up the stack.
fn with<R>(action: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(action))
}

/// How the speech model is run on this computer.
pub fn load_options(model: Model) -> Load {
    let folder = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_owned())).unwrap_or_default();
    Load {
        models: models_folder(model),
        library: folder.join("onnxruntime.dll"),
        threads: system::speech_threads(),
        // Rearranged weights are a little faster but take up memory of their own. Otherwise Windows can drop
        // them whenever another program needs the memory.
        repack: system::total_memory() > 12 << 30,
    }
}

pub fn models_folder(model: Model) -> PathBuf {
    win::local_folder().join("models").join(model.folder())
}

/// Runs until the user quits. `in_background`: started by Windows, so don't open a window.
pub fn run(in_background: bool) -> Result<(), String> {
    let _com = Com::start(COINIT_APARTMENTTHREADED);
    let text = |e: windows::core::Error| e.message();
    win::register_class(MAIN_CLASS, window_proc);
    // A normal window that is never shown: message-only windows don't hear about unlocking and new taskbars.
    // SAFETY: the class was just registered.
    let window = unsafe {
        let instance = Some(win::instance());
        CreateWindowExW(WINDOW_EX_STYLE(0), MAIN_CLASS, w!("64Voice"), WS_POPUP, 0, 0, 0, 0, None, None, instance, None)
    }
    .map_err(text)?;
    let (sender, inbox) = mpsc::channel();
    INBOX.set(Some(inbox));
    let outlet = Outlet::new(sender, window);

    let settings_file = SettingsFile::new(win::roaming_folder().join("settings.json"));
    let stored = settings_file.load();
    let is_first_run = stored.is_none();
    let settings = stored
        .unwrap_or_else(|| Settings { hotkey: system::default_hotkey(), ..Settings::default() });
    if is_first_run {
        let _ = settings_file.save(&settings);
    }
    system::repair_start_with_windows();

    let to = outlet.clone();
    let hook = KeyboardHook::start(settings.hotkey, move |e| to.send(Message::Session(Event::Hotkey(e))))?;
    let overlay = Overlay::start()?;
    let inserter = Inserter::start().map_err(|e| e.to_string())?;
    let dictionary_path = win::roaming_folder().join("dictionary.json");
    // With little memory, don't hold on to the model all day.
    let idle_unload = (system::total_memory() < 9 << 30).then_some(Duration::from_secs(600));
    let to = outlet.clone();
    let speech = SpeechWorker::start(dictionary_path.clone(), idle_unload, move |o| to.send(Message::Speech(o)))
        .map_err(|e| e.to_string())?;
    // SAFETY: the window belongs to this thread.
    unsafe {
        let _ = WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);
    }

    let view = View {
        page: if is_first_run { Page::Model } else { Page::General },
        settings: settings.clone(),
        start_with_windows: system::starts_with_windows(),
        model: ModelState::Preparing,
        inputs: Vec::new(),
        default_input: None,
        is_microphone_blocked: false,
        entries: Vec::new(),
        selected_entry: None,
        is_editing: false,
        dictionary_message: None,
    };
    let mut app = App {
        window,
        outlet,
        session: Session::new(settings.mode),
        settings,
        settings_file,
        pending_grace: None,
        hook,
        overlay,
        inserter,
        speech,
        capture: None,
        recording: Recording::default(),
        model: ModelState::Preparing,
        download: None,
        download_number: 0,
        tray: Tray::new(window),
        view,
        dictionary: Dictionary::open(dictionary_path),
        edited: None,
    };
    app.prepare_model();
    app.update_tray();
    app.tray.add();
    if !in_background {
        app.open_settings(None);
    }
    APP.set(Some(app));
    deliver();

    let mut message = MSG::default();
    // SAFETY: a normal message loop.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if !settings_window::is_dialog_message(&message) {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    settings_window::close();
    // Dropping the app removes the icon.
    drop(APP.take());
    Ok(())
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    thread_local! {
        // SAFETY: the name is a constant string.
        static TASKBAR_CREATED: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    }
    match message {
        WM_APP => deliver(),
        WM_TIMER if wparam.0 == GRACE_TIMER => {
            // SAFETY: the timer belongs to this window.
            unsafe {
                let _ = KillTimer(Some(window), GRACE_TIMER);
            }
            with(|a| {
                if let Some(id) = a.pending_grace.take() {
                    a.handle_event(Event::GraceOver(id));
                }
            });
        }
        // Something was plugged in or removed. New microphones take a moment to be ready.
        WM_DEVICECHANGE => {
            if settings_window::is_open() {
                // SAFETY: the timer belongs to this window. Setting it again starts the wait again.
                unsafe { SetTimer(Some(window), DEVICE_TIMER, 800, None) };
            }
            return LRESULT(1);
        }
        WM_TIMER if wparam.0 == DEVICE_TIMER => {
            // SAFETY: the timer belongs to this window.
            unsafe {
                let _ = KillTimer(Some(window), DEVICE_TIMER);
            }
            with(|a| {
                a.refresh_microphones();
                a.update_window();
            });
        }
        TRAY_MESSAGE => match (lparam.0 & 0xFFFF) as u32 {
            // Left click, or Enter on the icon.
            0x0400 | 0x0401 => {
                with(|a| a.open_settings(None));
            }
            WM_CONTEXTMENU => {
                // The menu waits for a choice, so nothing may be borrowed while it is open.
                if let Some(menu) = with(App::menu) {
                    match tray::choose(window, &menu, None) {
                        // SAFETY: ends the message loop of this thread.
                        Some(QUIT) => unsafe { PostQuitMessage(0) },
                        Some(choice) => drop(with(|a| a.menu_choice(choice))),
                        None => {}
                    }
                }
            }
            _ => {}
        },
        SHOW_SETTINGS => {
            with(|a| a.open_settings(None));
        }
        WM_WTSSESSION_CHANGE if wparam.0 as u32 == WTS_SESSION_UNLOCK => {
            with(|a| a.hook.reinstall());
        }
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC {
                with(|a| a.hook.reinstall());
            }
            return LRESULT(1);
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_DISPLAYCHANGE => {
            settings_window::set_theme_if_changed(system::theme());
            with(App::update_tray);
        }
        // Windows is shutting down or the user is signing out.
        WM_ENDSESSION if wparam.0 != 0 => {
            with(|a| a.settings_file.save(&a.settings));
        }
        _ if message == TASKBAR_CREATED.with(|m| *m) => {
            with(|a| a.tray.add());
        }
        // SAFETY: default handling of a message for this window.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// Works off what the other threads have sent.
fn deliver() {
    loop {
        // While the app is busy further up the stack, messages have to wait: whoever is there comes back here.
        let next = with(|_| ()).and_then(|()| INBOX.with_borrow(|i| i.as_ref()?.try_recv().ok()));
        let Some(message) = next else { return };
        with(|a| a.handle(message));
    }
}

impl App {
    fn handle(&mut self, message: Message) {
        match message {
            Message::Session(event) => self.handle_event(event),
            Message::Speech(output) => self.handle_speech(output),
            Message::Download(number, update) if number == self.download_number => match update {
                Update::Progress(p) => {
                    let (done, total, speed, is_retrying) = (p.done, p.total, p.speed, p.is_retrying);
                    self.set_model_state(ModelState::Downloading { done, total, speed, is_retrying });
                }
                Update::Done(Ok(())) => {
                    self.download = None;
                    self.load_model();
                }
                Update::Done(Err(DownloadError::Cancelled)) => {}
                Update::Done(Err(e)) => {
                    self.download = None;
                    self.set_model_state(ModelState::Failed(e.to_string()));
                }
            },
            Message::Download(..) => {}
            Message::Settings(change) => self.handle_change(change),
        }
    }

    // MARK: Dictation

    fn handle_event(&mut self, event: Event) {
        match event {
            Event::Hotkey(HotkeyEvent::Down) => self.session.mode = self.settings.mode,
            // Nothing will come of this recording, so nobody has to listen to it. The answer can be late and
            // about a cancelled one; the recording that is running now has nothing to do with that.
            Event::MicrophoneFailed(id, _) if self.session.is_live_session(id) => {
                self.capture = None;
                self.speech.abort();
            }
            _ => {}
        }
        let actions = self.session.handle(event, Instant::now());
        for action in actions {
            self.act(action);
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::StartGrace(id) => {
                self.pending_grace = Some(id);
                // SAFETY: the window belongs to this thread.
                unsafe { SetTimer(Some(self.window), GRACE_TIMER, CHORD_GRACE.as_millis() as u32, None) };
            }
            Action::OpenMicrophone(id) => self.open_microphone(id),
            Action::CloseMicrophone { keep } => {
                if let Some(capture) = self.capture.take() {
                    capture.stop(keep);
                }
            }
            Action::WantEscape(wanted) => self.hook.want_escape(wanted),
            Action::Hurry(is_on) => system::set_hurry(is_on),
            Action::Play(which) => {
                if self.settings.sounds {
                    sound::play(which);
                }
            }
            Action::Show(phase) => self.show_notch(phase),
            Action::SetTranscript(text) => self.overlay.set_transcript(text),
            Action::HideAfter(seconds) => self.overlay.hide_after(seconds),
            Action::Transcribe(id) => self.speech.finish(id),
            Action::CancelTranscription => self.speech.abort(),
            Action::Insert(id, text) => {
                let to = self.outlet.clone();
                let done = move |result| to.send(Message::Session(Event::Inserted(id, result)));
                self.inserter.insert(text, self.settings.restore_clipboard, done);
            }
            Action::CopyToClipboard(text) => self.inserter.copy(text),
            Action::OpenMicrophonePrivacy => system::open_microphone_privacy(),
        }
    }

    fn open_microphone(&mut self, id: SessionId) {
        self.recording = Recording::default();
        let input = self.settings.microphone.as_ref().map(|m| m.id.clone());
        let to = self.outlet.clone();
        let report = move |event| to.send(Message::Session(event));
        match Capture::start(id, input, self.recording.clone(), self.overlay.level.clone(), report) {
            Ok(capture) => {
                self.capture = Some(capture);
                self.speech.begin(id, self.recording.clone(), self.settings.live_transcript);
            }
            Err(problem) => self.outlet.send(Message::Session(Event::MicrophoneFailed(id, problem))),
        }
    }

    fn show_notch(&mut self, phase: Phase) {
        let options = Options {
            follow_cursor: self.settings.follow_cursor,
            smart_placement: self.settings.smart_placement,
            reduce_motion: system::prefers_reduced_motion(),
        };
        self.overlay.show(phase, options, self.settings.live_transcript);
    }

    fn handle_speech(&mut self, output: Output) {
        match output {
            Output::Loading => self.set_model_state(ModelState::Loading),
            Output::Ready => {
                self.session.model_ready = true;
                self.set_model_state(ModelState::Ready);
            }
            Output::LoadFailed(message) => {
                self.session.model_ready = false;
                self.set_model_state(ModelState::Failed(message));
            }
            // It comes back with the next dictation, so nothing changes for the user.
            Output::Unloaded => {}
            Output::Preview(id, text) => self.handle_event(Event::Preview(id, text)),
            Output::Transcribed(id, result) => self.handle_event(Event::Transcribed(id, result)),
        }
    }

    // MARK: Speech model

    /// Loads the chosen model, after downloading it if necessary. Until then the previous one stays in use.
    fn prepare_model(&mut self) {
        let model = self.settings.model;
        self.download_number += 1;
        self.download = None;
        if is_installed(model, &models_folder(model)) {
            return self.load_model();
        }
        self.set_model_state(ModelState::Preparing);
        let (to, number) = (self.outlet.clone(), self.download_number);
        let report = move |update| to.send(Message::Download(number, update));
        self.download = Some(Download::start(model, models_folder(model), report));
    }

    fn load_model(&mut self) {
        self.speech.configure(Some(load_options(self.settings.model)));
    }

    fn set_model_state(&mut self, state: ModelState) {
        // During a download the old model may still load and unload.
        let is_old_model = self.download.is_some() && matches!(state, ModelState::Loading | ModelState::Ready);
        if !is_old_model && self.model != state {
            self.model = state;
            self.update_tray();
            self.update_window();
        }
    }

    // MARK: Notification area

    fn status(&self) -> String {
        match &self.model {
            ModelState::Preparing => "Preparing the speech model…".into(),
            ModelState::Loading => "Loading the speech model…".into(),
            ModelState::Failed(_) => "The speech model isn't available".into(),
            ModelState::Downloading { done, total, .. } => {
                format!("Downloading the speech model: {} %", done * 100 / (*total).max(1))
            }
            ModelState::Ready => {
                let key = self.settings.hotkey.short_title();
                match self.settings.mode {
                    Mode::Hybrid => format!("Hold or tap {key} to dictate"),
                    Mode::Hold => format!("Hold {key} to dictate"),
                    Mode::Toggle => format!("Tap {key} to dictate"),
                }
            }
        }
    }

    fn update_tray(&mut self) {
        let needs_attention = matches!(self.model, ModelState::Failed(_));
        self.tray.update(&format!("64Voice – {}", self.status()), needs_attention, system::is_taskbar_dark());
    }

    fn menu(&mut self) -> Vec<MenuItem> {
        self.refresh_microphones();
        let rows = self.view.microphone_rows();
        let microphones = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let title = if r.detail.is_empty() { r.title.clone() } else { format!("{} ({})", r.title, r.detail) };
                MenuItem::Choice(DEFAULT_MICROPHONE + i, title, r.is_checked)
            })
            .collect();
        let mut menu = vec![
            MenuItem::Label(self.status()),
            MenuItem::Separator,
            MenuItem::Menu("Microphone".into(), microphones),
        ];
        if !self.session.last_transcript().is_empty() {
            menu.push(MenuItem::Choice(COPY_LAST, "Copy last transcript".into(), false));
        }
        menu.extend([
            MenuItem::Choice(ADD_WORD, "Add word to dictionary…".into(), false),
            MenuItem::Choice(SETTINGS, "Settings…".into(), false),
            MenuItem::Separator,
            MenuItem::Choice(QUIT, "Quit 64Voice".into(), false),
        ]);
        menu
    }

    fn menu_choice(&mut self, choice: usize) {
        match choice {
            COPY_LAST => self.inserter.copy(self.session.last_transcript().to_owned()),
            ADD_WORD => {
                self.stop_editing();
                self.open_settings(Some(Page::Dictionary));
                settings_window::set_fields("", "");
            }
            SETTINGS => self.open_settings(None),
            row if row >= DEFAULT_MICROPHONE => self.choose_microphone(row - DEFAULT_MICROPHONE),
            _ => {}
        }
    }

    // MARK: Settings

    fn open_settings(&mut self, page: Option<Page>) {
        self.view.page = page.unwrap_or(self.view.page);
        self.refresh_microphones();
        self.refresh_dictionary();
        self.refresh_view();
        let to = self.outlet.clone();
        let report = move |change| to.send(Message::Settings(change));
        if settings_window::open(self.view.clone(), system::theme(), report).is_err() {
            self.tray.notify("64Voice", "The settings window couldn't be opened.");
        }
    }

    fn refresh_microphones(&mut self) {
        (self.view.inputs, self.view.default_input) = capture::inputs();
        self.view.is_microphone_blocked = system::is_microphone_blocked();
        self.view.settings = self.settings.clone();
    }

    fn refresh_dictionary(&mut self) {
        self.dictionary.refresh();
        let selected = self.view.selected_entry.and_then(|i| self.view.entries.get(i)).map(|e| e.text.clone());
        self.view.entries = self.dictionary.entries().to_vec();
        self.view.selected_entry = selected.and_then(|t| self.view.entries.iter().position(|e| e.text == t));
        self.view.dictionary_message = self.dictionary.problem().map(ToString::to_string);
    }

    fn refresh_view(&mut self) {
        self.view.settings = self.settings.clone();
        self.view.model = self.model.clone();
        self.view.start_with_windows = system::starts_with_windows();
        self.view.is_editing = self.edited.is_some();
    }

    fn update_window(&mut self) {
        if settings_window::is_open() {
            self.refresh_view();
            settings_window::update(self.view.clone());
        }
    }

    fn handle_change(&mut self, change: Change) {
        match change {
            Change::Closed => {
                self.stop_editing();
                self.view.dictionary_message = None;
                return;
            }
            Change::Activated => {
                self.refresh_microphones();
                if self.edited.is_none() {
                    self.refresh_dictionary();
                }
            }
            Change::Hotkey(hotkey) => {
                self.settings.hotkey = hotkey;
                self.hook.set_hotkey(hotkey);
                self.save();
            }
            Change::SelectEntry(index) => self.view.selected_entry = Some(index),
            Change::SelectMicrophone(row) => self.choose_microphone(row),
            Change::SaveEntry { text, aliases } => self.save_entry(&text, &aliases),
            Change::Press(id) => self.press(id),
        }
        self.update_window();
    }

    fn press(&mut self, id: Id) {
        let s = &mut self.settings;
        match id {
            Id::Page(page) => {
                if page != self.view.page {
                    self.stop_editing();
                    self.view.page = page;
                    self.refresh_microphones();
                    self.refresh_dictionary();
                }
                return;
            }
            Id::Mode(i) => s.mode = Mode::ALL[usize::from(i)],
            Id::Sounds => s.sounds = !s.sounds,
            Id::RestoreClipboard => s.restore_clipboard = !s.restore_clipboard,
            Id::SmartPlacement => s.smart_placement = !s.smart_placement,
            Id::FollowCursor => s.follow_cursor = !s.follow_cursor,
            Id::LiveTranscript => s.live_transcript = !s.live_transcript,
            Id::Model(i) => {
                let model = Model::ALL[usize::from(i)];
                if model == s.model {
                    return;
                }
                s.model = model;
                self.save();
                return self.prepare_model();
            }
            Id::ModelRetry => return self.prepare_model(),
            Id::StartWithWindows => return system::set_starts_with_windows(!system::starts_with_windows()),
            Id::MicrophoneAccess => return system::open_microphone_privacy(),
            Id::DictionaryFile => return system::show_in_explorer(self.dictionary.path()),
            Id::EntryCancel => {
                self.stop_editing();
                return settings_window::set_fields("", "");
            }
            Id::EntryEdit | Id::EntryToggle | Id::EntryRemove => return self.change_entry(id),
            Id::Hotkey | Id::EntryText | Id::EntryAliases | Id::EntrySave | Id::EntryList | Id::MicrophoneList => return,
        }
        self.save();
    }

    fn save(&mut self) {
        if let Err(e) = self.settings_file.save(&self.settings) {
            self.tray.notify("64Voice couldn't save your settings", &e.to_string());
        }
        self.update_tray();
    }

    fn choose_microphone(&mut self, row: usize) {
        self.settings.microphone = match row {
            0 => None,
            // A row after the last one is the chosen microphone that isn't connected.
            _ => match self.view.inputs.get(row - 1) {
                Some(input) => Some(Microphone { id: input.id.clone(), name: input.name.clone() }),
                None => return,
            },
        };
        self.save();
    }

    // MARK: Dictionary

    fn stop_editing(&mut self) {
        self.edited = None;
    }

    fn save_entry(&mut self, text: &str, aliases: &str) {
        let mut entry = Entry::new(text, aliases.split(','));
        let result = match &self.edited {
            Some(old) => {
                entry.enabled = old.enabled;
                self.dictionary.update(&old.text, &entry)
            }
            None => self.dictionary.add(&entry.text, &entry.aliases),
        };
        if self.finish_change(result) {
            self.stop_editing();
            self.view.selected_entry = self.view.entries.iter().position(|e| e.text == entry.text);
            settings_window::set_fields("", "");
        }
    }

    fn change_entry(&mut self, id: Id) {
        let selected = self.view.selected_entry.and_then(|i| self.view.entries.get(i)).cloned();
        let Some(mut entry) = selected.filter(|_| self.edited.is_none()) else { return };
        match id {
            Id::EntryEdit => {
                settings_window::set_fields(&entry.text, &entry.aliases.join(", "));
                self.edited = Some(entry);
            }
            Id::EntryToggle => {
                entry.enabled = !entry.enabled;
                let result = self.dictionary.update(&entry.text, &entry);
                self.finish_change(result);
            }
            _ => {
                let row = self.view.selected_entry;
                let result = self.dictionary.remove(&entry.text);
                if self.finish_change(result) && !self.view.entries.is_empty() {
                    // The next one, so that several can be removed in a row.
                    self.view.selected_entry = row.map(|i| i.min(self.view.entries.len() - 1));
                }
            }
        }
    }

    /// Shows what became of a change to the dictionary.
    fn finish_change(&mut self, result: Result<(), DictionaryError>) -> bool {
        self.refresh_dictionary();
        match result {
            Ok(()) => true,
            Err(e) => {
                self.view.dictionary_message = Some(e.to_string());
                false
            }
        }
    }
}

/// Settings in the state they have after installation, for the self-test.
pub fn sample_view(page: Page) -> View {
    let (inputs, default_input) = capture::inputs();
    View {
        page,
        settings: Settings::default(),
        start_with_windows: false,
        model: ModelState::Ready,
        inputs,
        default_input,
        is_microphone_blocked: false,
        entries: vec![Entry::new("Roblox", ["row blocks"]), Entry::new("Kubernetes", [""; 0])],
        selected_entry: Some(0),
        is_editing: false,
        dictionary_message: None,
    }
}
