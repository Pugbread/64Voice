//! The global keyboard hook behind the dictation key.
//!
//! Windows calls the hook for every keystroke on the whole system and waits for it, and silently removes hooks
//! that are too slow. So it has a thread of its own that does nothing else, the callback only runs a small
//! state machine and posts the result, and a hook that has heard nothing although someone used the computer is
//! replaced. (Raw Input would tell more precisely, but Windows is reported to skip the hooks of a program that
//! listens to it.)

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread;

use voice_core::hotkey::{Hotkey, HotkeyEvent, HotkeyMachine, KeyEvent, Verdict, vk};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, LASTINPUTINFO, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DefWindowProcW, DispatchMessageW, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, KillTimer, MSG,
    SetTimer, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_SYSKEYDOWN, WM_TIMER,
};
use windows::core::w;

use crate::win;

/// Marks keystrokes sent by 64Voice, so the hook lets them pass.
pub const OWN_INPUT: usize = 0x3634_566F;

const SET_HOTKEY: u32 = WM_APP + 1;
const WANT_ESCAPE: u32 = WM_APP + 2;
const REINSTALL: u32 = WM_APP + 3;
const MASK_MENU: u32 = WM_APP + 4;

/// While the hotkey is down: whether it still is.
const HELD_TIMER: usize = 1;
const HELD_EVERY_MS: u32 = 250;
/// Always: whether the hook still works.
const HEALTH_TIMER: usize = 2;
const HEALTH_EVERY_MS: u32 = 15_000;

struct State {
    machine: HotkeyMachine,
    hook: Option<HHOOK>,
    window: HWND,
    /// Whether the hook was called since the last check.
    is_alive: bool,
    /// When a key or the mouse was last used, as of the last check.
    last_input: u32,
    report: Box<dyn Fn(HotkeyEvent)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// The hook thread. It ends with the process.
#[derive(Clone, Copy)]
pub struct KeyboardHook {
    window: isize,
}

impl KeyboardHook {
    /// `report` is called on the hook thread and must return immediately.
    pub fn start(hotkey: Hotkey, report: impl Fn(HotkeyEvent) + Send + 'static) -> Result<Self, String> {
        let (ready, started) = mpsc::channel();
        thread::Builder::new()
            .name("keyboard".into())
            .spawn(move || run(hotkey, Box::new(report), &ready))
            .map_err(|e| e.to_string())?;
        let window = started.recv().map_err(|e| e.to_string())??;
        Ok(Self { window })
    }

    pub fn set_hotkey(self, hotkey: Hotkey) {
        let index = Hotkey::ALL.iter().position(|&h| h == hotkey).unwrap_or(0);
        win::post(self.window, SET_HOTKEY, index);
    }

    /// While wanted, Esc is kept from other apps and reported.
    pub fn want_escape(self, wanted: bool) {
        win::post(self.window, WANT_ESCAPE, usize::from(wanted));
    }

    /// For after unlocking or waking up, when Windows may have dropped the hook.
    pub fn reinstall(self) {
        win::post(self.window, REINSTALL, 0);
    }
}

fn run(hotkey: Hotkey, report: Box<dyn Fn(HotkeyEvent)>, ready: &mpsc::Sender<Result<isize, String>>) {
    // SAFETY: plain calls with valid arguments; the state outlives the message loop.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let window = match win::message_window(w!("64VoiceKeyboard"), window_proc) {
            Ok(window) => window,
            Err(e) => return drop(ready.send(Err(e.to_string()))),
        };
        let hook = match install() {
            Ok(hook) => hook,
            Err(e) => return drop(ready.send(Err(e.to_string()))),
        };
        STATE.with_borrow_mut(|s| {
            let machine = HotkeyMachine::new(hotkey);
            *s = Some(State { machine, hook: Some(hook), window, is_alive: true, last_input: last_input(), report });
        });
        SetTimer(Some(window), HEALTH_TIMER, HEALTH_EVERY_MS, None);
        let _ = ready.send(Ok(window.0 as isize));

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
}

fn install() -> windows::core::Result<HHOOK> {
    // SAFETY: the procedure has the right signature and is part of this program.
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), Some(win::instance()), 0) }
}

/// Must not call anything that can wait.
unsafe extern "system" fn hook_proc(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, Windows passes a KBDLLHOOKSTRUCT that is valid during the call.
        let key = unsafe { &*(data.0 as *const KBDLLHOOKSTRUCT) };
        let event = KeyEvent {
            vk: key.vkCode as u16,
            scan: key.scanCode,
            is_down: matches!(message.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN),
            is_own: key.dwExtraInfo == OWN_INPUT,
        };
        let swallow = with_state(|s| {
            s.is_alive = true;
            if event.is_down && event.vk == s.machine.hotkey().code() {
                s.machine.forget_released(is_down);
            }
            let verdict = s.machine.handle(event);
            s.act_on(&verdict);
            verdict.swallow
        });
        if swallow == Some(true) {
            return LRESULT(1);
        }
    }
    // SAFETY: passes on what Windows handed in.
    unsafe { CallNextHookEx(None, code, message, data) }
}

/// `None` before the start, and when called from within itself.
fn with_state<R>(action: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(action))
}

impl State {
    fn act_on(&mut self, verdict: &Verdict) {
        for event in verdict.events.iter().flatten() {
            (self.report)(*event);
            if *event == HotkeyEvent::Down {
                // SAFETY: the window belongs to this thread.
                unsafe { SetTimer(Some(self.window), HELD_TIMER, HELD_EVERY_MS, None) };
            }
        }
        if verdict.mask_menu {
            // Sending input from inside the hook would call the hook again.
            win::post(self.window.0 as isize, MASK_MENU, 0);
        }
    }

    /// Puts a new hook in place of the old one, without a gap in between.
    fn renew(&mut self) {
        let Ok(hook) = install() else { return };
        if let Some(old) = self.hook.replace(hook) {
            // SAFETY: the hook was installed by this thread. If Windows has removed it already, this fails harmlessly.
            unsafe {
                let _ = UnhookWindowsHookEx(old);
            }
        }
    }

    fn check_health(&mut self) {
        let input = last_input();
        let was_used = input != std::mem::replace(&mut self.last_input, input);
        if !std::mem::take(&mut self.is_alive) && was_used {
            // Perhaps it was only the mouse, but asking costs more than a new hook.
            self.renew();
        }
    }

    fn reinstall(&mut self) {
        self.renew();
        let verdict = self.machine.reset();
        self.act_on(&verdict);
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        SET_HOTKEY => {
            with_state(|s| {
                let verdict = s.machine.set_hotkey(Hotkey::ALL[wparam.0.min(Hotkey::ALL.len() - 1)]);
                s.act_on(&verdict);
            });
        }
        WANT_ESCAPE => {
            with_state(|s| s.machine.set_wants_escape(wparam.0 != 0));
        }
        REINSTALL => {
            with_state(State::reinstall);
        }
        MASK_MENU => press(&[key(vk::UNASSIGNED, false), key(vk::UNASSIGNED, true)]),
        WM_TIMER if wparam.0 == HEALTH_TIMER => {
            with_state(State::check_health);
        }
        WM_TIMER => {
            with_state(|s| match s.machine.held_modifier() {
                None => {
                    // SAFETY: the timer belongs to this window.
                    unsafe {
                        let _ = KillTimer(Some(window), HELD_TIMER);
                    }
                }
                Some(code) if !is_down(code) => {
                    // The release went elsewhere, for example to the lock screen or an administrator's window.
                    let verdict = s.machine.reset();
                    s.act_on(&verdict);
                }
                Some(_) => {}
            });
        }
        // SAFETY: default handling of a message for this window.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// When a key or the mouse was last used, in Windows' milliseconds.
fn last_input() -> u32 {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: the structure is valid and knows its size.
    unsafe {
        let _ = GetLastInputInfo(&mut info);
    }
    info.dwTime
}

/// Whether a key is physically down right now.
pub fn is_down(code: u16) -> bool {
    // SAFETY: no pointers involved.
    unsafe { GetAsyncKeyState(i32::from(code)) < 0 }
}

/// A keystroke that the hook will recognise as 64Voice's own.
pub fn key(code: u16, is_up: bool) -> INPUT {
    // Keys that the first PC keyboards didn't have. Without the flag, Windows takes Right Alt for Left Alt and
    // Insert for the 0 on the number pad.
    const EXTENDED: [u16; 5] = [vk::RIGHT_CTRL, vk::RIGHT_ALT, vk::LEFT_WIN, vk::RIGHT_WIN, vk::INSERT];
    let mut flags = if is_up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    if EXTENDED.contains(&code) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    // Remote desktops and virtual machines pass on the scan code, not the key.
    // SAFETY: no pointers involved.
    let scan = unsafe { MapVirtualKeyW(u32::from(code), MAPVK_VK_TO_VSC) } as u16;
    let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(code), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: OWN_INPUT };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

/// Sends keystrokes. Windows drops them if the window in front has higher rights.
pub fn press(keys: &[INPUT]) {
    // SAFETY: the slice is valid and the size is that of its elements.
    unsafe { SendInput(keys, size_of::<INPUT>() as i32) };
}
