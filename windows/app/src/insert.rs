//! Puts text into whatever app is in front: through the clipboard and Ctrl+V, which works nearly everywhere
//! and keeps long texts in one undo step. What was on the clipboard comes back afterwards.

use std::sync::Arc;
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use voice_core::hotkey::vk;
use voice_core::session::{Inserted, needs_leading_space};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenIntegrityLevel,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DSPBITMAP, CF_DSPENHMETAFILE, CF_DSPMETAFILEPICT, CF_ENHMETAFILE, CF_METAFILEPICT, CF_OWNERDISPLAY, CF_PALETTE, CF_UNICODETEXT};
use windows::Win32::System::Threading::{
    GetCurrentProcess, INFINITE, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, TextPatternRangeEndpoint_Start, TextUnit_Character,
    UIA_TextPatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DispatchMessageW, GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, MSG,
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
};
use windows::core::{Result, w};

use crate::hook::{OWN_INPUT, is_down, key, press};
use crate::win::{self, Com, Owned, Signal, from_wide};

/// Apps read the clipboard only when they get around to handling Ctrl+V.
const RESTORE_AFTER: Duration = Duration::from_millis(400);
/// Clipboard contents larger than this aren't copied just to put them back.
const LARGEST_SNAPSHOT: usize = 64 << 20;

const CTRL: u16 = 0x11;
const SHIFT: u16 = 0x10;
const KEY_V: u16 = 0x56;

enum Job {
    Insert { text: String, restore: bool, done: Box<dyn FnOnce(Inserted) + Send> },
    Copy(String),
}

/// The thread that owns the clipboard while pasting.
pub struct Inserter {
    jobs: Sender<Job>,
    wake: Arc<Signal>,
}

impl Inserter {
    pub fn start() -> std::io::Result<Self> {
        let (jobs, inbox) = mpsc::channel();
        let wake = Arc::new(Signal::new().map_err(std::io::Error::other)?);
        let signal = wake.clone();
        thread::Builder::new().name("insert".into()).spawn(move || {
            let Ok(window) = win::message_window(w!("64VoiceClipboard"), window_proc) else { return };
            let mut restore: Option<Restore> = None;
            loop {
                // Whoever copies something next tells the previous owner of the clipboard, which is this
                // window, and waits for it. So messages have to be answered at all times.
                pump();
                let job = match inbox.try_recv() {
                    Ok(job) => job,
                    Err(TryRecvError::Disconnected) => return,
                    Err(TryRecvError::Empty) => {
                        let left = restore.as_ref().map(|r| r.at.saturating_duration_since(Instant::now()));
                        if left == Some(Duration::ZERO) {
                            restore.take().into_iter().for_each(|r| r.run(window));
                        } else {
                            let time = left.map_or(INFINITE, |t| t.as_millis() as u32 + 1);
                            let handles = [signal.handle()];
                            // SAFETY: the handle is open as long as this thread runs.
                            unsafe {
                                MsgWaitForMultipleObjectsEx(Some(&handles), time, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                            };
                        }
                        continue;
                    }
                };
                // Otherwise the next snapshot would contain our own text.
                if let Some(r) = restore.take() {
                    thread::sleep(r.at.saturating_duration_since(Instant::now()));
                    r.run(window);
                }
                match job {
                    Job::Copy(text) => {
                        let _ = set_text(window, &text, false);
                    }
                    Job::Insert { text, restore: wants_restore, done } => {
                        let result = insert(window, &text, wants_restore, &mut restore);
                        done(result);
                    }
                }
            }
        })?;
        Ok(Self { jobs, wake })
    }

    pub fn insert(&self, text: String, restore: bool, done: impl FnOnce(Inserted) + Send + 'static) {
        let _ = self.jobs.send(Job::Insert { text, restore, done: Box::new(done) });
        self.wake.set();
    }

    /// Leaves text on the clipboard for the user to paste.
    pub fn copy(&self, text: String) {
        let _ = self.jobs.send(Job::Copy(text));
        self.wake.set();
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: default handling of a message for this window.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Lets other apps talk to our clipboard window.
fn pump() {
    let mut message = MSG::default();
    // SAFETY: the message structure is valid.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

fn insert(window: HWND, text: &str, wants_restore: bool, restore: &mut Option<Restore>) -> Inserted {
    // SAFETY: no pointers involved.
    let target = unsafe { GetForegroundWindow() };
    if target.is_invalid() {
        return Inserted::Failed;
    }
    if is_out_of_reach(target) {
        return Inserted::Elevated;
    }
    wait_for_modifiers();
    let text = if needs_space(text) { format!(" {text}") } else { text.to_owned() };

    let snapshot = if wants_restore { Snapshot::take(window) } else { Ok(None) };
    // Too large, or in the hands of another app: type instead of destroying what is there.
    let Ok(snapshot) = snapshot else { return type_out(&text) };
    if set_text(window, &text, true).is_err() {
        return type_out(&text);
    }
    let paste = if pastes_with_shift_insert(target) { (SHIFT, vk::INSERT) } else { (CTRL, KEY_V) };
    press(&[key(paste.0, false), key(paste.1, false), key(paste.1, true), key(paste.0, true)]);
    if wants_restore {
        *restore = Some(Restore { at: Instant::now() + RESTORE_AFTER, snapshot });
    }
    Inserted::Pasted
}

/// Pasting while the user still holds Alt or Shift would trigger some other shortcut.
fn wait_for_modifiers() {
    const MODIFIERS: [u16; 8] = [
        vk::LEFT_SHIFT,
        vk::RIGHT_SHIFT,
        vk::LEFT_CTRL,
        vk::RIGHT_CTRL,
        vk::LEFT_ALT,
        vk::RIGHT_ALT,
        vk::LEFT_WIN,
        vk::RIGHT_WIN,
    ];
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until && MODIFIERS.iter().any(|&m| is_down(m)) {
        thread::sleep(Duration::from_millis(8));
    }
    let stuck: Vec<INPUT> = MODIFIERS.iter().filter(|&&m| is_down(m)).map(|&m| key(m, true)).collect();
    if !stuck.is_empty() {
        press(&stuck);
    }
}

fn type_out(text: &str) -> Inserted {
    let mut keys = Vec::new();
    for unit in text.encode_utf16() {
        for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
            let ki =
                KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: unit, dwFlags: flags, time: 0, dwExtraInfo: OWN_INPUT };
            keys.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } });
        }
    }
    for part in keys.chunks(64) {
        press(part);
        thread::sleep(Duration::from_millis(2));
    }
    Inserted::Pasted
}

// MARK: Clipboard

/// The clipboard, open. Other apps use it only for moments, so a few tries get through.
struct Clipboard;

impl Clipboard {
    fn open(window: HWND) -> Result<Self> {
        let mut wait = 4;
        loop {
            // SAFETY: the window belongs to this thread; closed by `drop`.
            match unsafe { OpenClipboard(Some(window)) } {
                Ok(()) => return Ok(Self),
                Err(e) if wait > 300 => return Err(e),
                Err(_) => {
                    thread::sleep(Duration::from_millis(wait));
                    wait = wait * 3 / 2 + 1;
                }
            }
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: opened by this thread.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// Hands a copy of `bytes` to the open clipboard.
fn put(format: u32, bytes: &[u8]) -> Result<()> {
    // SAFETY: the block is large enough for `bytes`. On success it belongs to Windows, otherwise it is freed.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let target = GlobalLock(block);
        if !target.is_null() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast(), bytes.len());
            let _ = GlobalUnlock(block);
        }
        if let Err(e) = SetClipboardData(format, Some(HANDLE(block.0))) {
            let _ = GlobalFree(Some(block));
            return Err(e);
        }
        Ok(())
    }
}

/// Asks clipboard managers, the Windows clipboard history and cloud sync to look away.
fn mark_as_private() {
    // SAFETY: the names are constant strings.
    unsafe {
        let _ = put(RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")), &[0; 4]);
        let _ = put(RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")), &[0; 4]);
        let _ = put(RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")), &[0; 4]);
    }
}

/// Replaces the clipboard's contents.
fn set_text(window: HWND, text: &str, is_private: bool) -> Result<()> {
    let wide: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let _clipboard = Clipboard::open(window)?;
    // SAFETY: the clipboard is open.
    unsafe { EmptyClipboard()? };
    put(u32::from(CF_UNICODETEXT.0), &wide)?;
    if is_private {
        mark_as_private();
    }
    Ok(())
}

/// Everything that was on the clipboard, as far as it is plain data.
struct Snapshot(Vec<(u32, Vec<u8>)>);

impl Snapshot {
    /// `Ok(None)` if the clipboard is empty.
    fn take(window: HWND) -> Result<Option<Self>> {
        // These are handles to something other than memory. Windows makes bitmaps again from CF_DIB.
        let handles = [
            CF_BITMAP,
            CF_METAFILEPICT,
            CF_PALETTE,
            CF_ENHMETAFILE,
            CF_OWNERDISPLAY,
            CF_DSPBITMAP,
            CF_DSPMETAFILEPICT,
            CF_DSPENHMETAFILE,
        ]
        .map(|f| u32::from(f.0));
        let _clipboard = Clipboard::open(window)?;
        let (mut formats, mut total, mut format) = (Vec::new(), 0, 0);
        loop {
            // SAFETY: the clipboard is open; the data stays valid until it is closed.
            unsafe {
                format = EnumClipboardFormats(format);
                if format == 0 {
                    break;
                }
                // 0x200 to 0x3FF are handles only the owner understands.
                if handles.contains(&format) || (0x200..0x400).contains(&format) {
                    continue;
                }
                let Ok(data) = GetClipboardData(format) else { continue };
                let block = HGLOBAL(data.0);
                let size = GlobalSize(block);
                total += size;
                if total > LARGEST_SNAPSHOT {
                    return Err(windows::Win32::Foundation::E_OUTOFMEMORY.into());
                }
                let source = GlobalLock(block);
                if !source.is_null() {
                    formats.push((format, std::slice::from_raw_parts(source.cast::<u8>(), size).to_vec()));
                    let _ = GlobalUnlock(block);
                }
            }
        }
        Ok((!formats.is_empty()).then_some(Self(formats)))
    }
}

struct Restore {
    at: Instant,
    snapshot: Option<Snapshot>,
}

impl Restore {
    fn run(self, window: HWND) {
        let Ok(_clipboard) = Clipboard::open(window) else { return };
        // SAFETY: the clipboard is open.
        unsafe {
            // Someone else copied something in the meantime: that is newer than what we have.
            if GetClipboardOwner().ok() != Some(window) || EmptyClipboard().is_err() {
                return;
            }
        }
        if let Some(Snapshot(formats)) = self.snapshot {
            for (format, bytes) in &formats {
                let _ = put(*format, bytes);
            }
            // It is already in the history from when it was copied.
            mark_as_private();
        }
    }
}

// MARK: The app in front

/// Whether Windows keeps us from typing into the window because it runs with higher rights.
fn is_out_of_reach(target: HWND) -> bool {
    let mut process = 0;
    // SAFETY: handles are closed by their owners.
    unsafe {
        GetWindowThreadProcessId(target, Some(&mut process));
        let Ok(own) = integrity(GetCurrentProcess()) else { return false };
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).map(Owned) {
            // Not even this much is allowed for some protected processes.
            Err(_) => process != 0,
            Ok(handle) => integrity(handle.0).map_or(own < HIGH_INTEGRITY, |theirs| theirs > own),
        }
    }
}

const HIGH_INTEGRITY: u32 = 0x3000;

/// The process's integrity level: 0x2000 for normal apps, 0x3000 for administrators.
unsafe fn integrity(process: HANDLE) -> Result<u32> {
    // SAFETY: the buffer is aligned and large enough for the label and its short identifier.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let token = Owned(token);
        let (mut buffer, mut length) = ([0u64; 16], 0);
        let size = size_of_val(&buffer) as u32;
        GetTokenInformation(token.0, TokenIntegrityLevel, Some(buffer.as_mut_ptr().cast()), size, &mut length)?;
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = u32::from(*GetSidSubAuthorityCount(sid));
        Ok(*GetSidSubAuthority(sid, count.saturating_sub(1)))
    }
}

/// Terminals that take Ctrl+V as a control character.
fn pastes_with_shift_insert(target: HWND) -> bool {
    let mut class = [0u16; 64];
    // SAFETY: the buffer's length is passed along.
    unsafe { GetClassNameW(target, &mut class) };
    matches!(from_wide(&class).as_str(), "mintty" | "PuTTY" | "KiTTY")
}

/// Whether the text cursor stands directly after a word, so the dictation needs a space in front. Asks the
/// app through UI Automation; one that doesn't answer quickly gets no space.
fn needs_space(text: &str) -> bool {
    let (tell, told) = mpsc::channel();
    let ask = move || {
        let _com = Com::start(COINIT_MULTITHREADED);
        let _ = tell.send(character_before_cursor());
    };
    // An unresponsive app can block the question for a long time, so it gets a thread to be stuck on.
    if thread::Builder::new().name("caret".into()).spawn(ask).is_err() {
        return false;
    }
    let before = told.recv_timeout(Duration::from_millis(120)).ok().flatten();
    before.is_some_and(|c| needs_leading_space(c, text))
}

fn character_before_cursor() -> Option<char> {
    // SAFETY: COM is running on this thread.
    unsafe {
        let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let element = automation.GetFocusedElement().ok()?;
        let pattern: IUIAutomationTextPattern = element.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        let selection = pattern.GetSelection().ok()?;
        if selection.Length().ok()? < 1 {
            return None;
        }
        let range = selection.GetElement(0).ok()?;
        // A selection is replaced, so what is before its start matters.
        let moved = range.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1).ok()?;
        if moved == 0 {
            return None;
        }
        String::from_utf16_lossy(&range.GetText(1).ok()?).chars().next()
    }
}

/// Puts text on the clipboard, reads it back and restores what was there, for the self-test.
pub fn probe() -> std::result::Result<(), String> {
    let window = win::message_window(w!("64VoiceClipboard"), window_proc).map_err(|e| e.message())?;
    let say = |what: &str, e: &windows::core::Error| format!("{what}: {}", e.message());
    set_text(window, "before", false).map_err(|e| say("set", &e))?;
    let snapshot = Snapshot::take(window).map_err(|e| say("snapshot", &e))?;
    set_text(window, "dictated text ✓", true).map_err(|e| say("private", &e))?;
    let read = || -> Result<String> {
        let _clipboard = Clipboard::open(window)?;
        // SAFETY: the clipboard is open and the text is NUL-terminated.
        unsafe {
            let data = GetClipboardData(u32::from(CF_UNICODETEXT.0))?;
            let block = HGLOBAL(data.0);
            let source = GlobalLock(block).cast::<u16>();
            let text = from_wide(std::slice::from_raw_parts(source, GlobalSize(block) / 2));
            let _ = GlobalUnlock(block);
            Ok(text)
        }
    };
    let now = read().map_err(|e| say("read", &e))?;
    if now != "dictated text ✓" {
        return Err(format!("read back {now:?}"));
    }
    Restore { at: Instant::now(), snapshot }.run(window);
    let after = read().map_err(|e| say("read restored", &e))?;
    if after == "before" { Ok(()) } else { Err(format!("restored {after:?}")) }
}
