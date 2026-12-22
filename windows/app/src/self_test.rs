//! `--self-test`: tries out everything 64Voice needs from Windows, without a person in front of the computer.
//! Meant for test machines and for bug reports. Nothing is recorded or kept.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use voice_core::hotkey::{Hotkey, HotkeyEvent, vk};
use voice_core::notch::Phase;
use voice_core::notch::motion::Options;
use voice_core::session::Inserted;
use voice_core::speech::model::check_runtime;
use voice_core::ui::settings::{Id, Page};
use voice_core::ui::{Canvas, Theme, png};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, FindWindowW, GetForegroundWindow, GetWindowRect, GetWindowTextW,
    IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, SW_SHOW, SetForegroundWindow, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WINDOW_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::bitmap::{Bitmap, WindowDc};
use crate::hook::{KeyboardHook, key, press};
use crate::insert::{self, Inserter};
use crate::overlay::Overlay;
use crate::tray::Tray;
use crate::win::{self, Com, from_wide};
use crate::{app, capture, settings_window, system};

enum Outcome {
    Good(String),
    /// Depends on the machine: no microphone, nobody signed in.
    Skipped(String),
    Bad(String),
}

use Outcome::{Bad, Good, Skipped};

pub fn run(folder: Option<&Path>) -> Result<(), String> {
    let _com = Com::start(COINIT_APARTMENTTHREADED);
    if let Some(folder) = folder {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    let save = |name: &str, picture: &Canvas| {
        if let Some(folder) = folder {
            let _ = std::fs::write(folder.join(name), png::encode(picture, None));
        }
    };
    println!(
        "64Voice {} for {}, {} speech threads, {} MB of memory",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        system::speech_threads(),
        system::total_memory() >> 20
    );
    let checks: [(&str, &dyn Fn() -> Outcome); 8] = [
        ("speech engine", &speech_engine),
        ("keyboard hook", &keyboard_hook),
        ("notch", &|| notch(&save)),
        ("microphones", &microphones),
        ("clipboard", &clipboard),
        ("typing into another window", &typing),
        ("notification area", &notification_area),
        ("settings window", &|| settings(&save)),
    ];
    let mut failures = 0;
    for (name, check) in checks {
        let (word, detail) = match check() {
            Good(detail) => ("ok", detail),
            Skipped(detail) => ("skipped", detail),
            Bad(detail) => {
                failures += 1;
                ("FAILED", detail)
            }
        };
        println!("{word:<8} {name}: {detail}");
    }
    if failures == 0 { Ok(()) } else { Err(format!("{failures} checks failed")) }
}

/// Handles this thread's messages for a while.
fn pump(time: Duration) {
    let until = Instant::now() + time;
    while Instant::now() < until {
        let mut message = MSG::default();
        // SAFETY: the message structure is valid.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn speech_engine() -> Outcome {
    let library = app::load_options(Default::default()).library;
    match check_runtime(&library) {
        Ok(()) => Good("ONNX Runtime loaded".into()),
        Err(e) => Bad(e.to_string()),
    }
}

fn keyboard_hook() -> Outcome {
    let (tell, told) = mpsc::channel();
    if let Err(e) = KeyboardHook::start(Hotkey::RightCtrl, move |event| {
        let _ = tell.send(event);
    }) {
        return Bad(e);
    }
    // Without the mark that makes the hook ignore 64Voice's own keystrokes.
    let stroke = |is_up: bool| -> INPUT {
        let mut input = key(vk::RIGHT_CTRL, is_up);
        input.Anonymous.ki.dwExtraInfo = 0;
        input
    };
    let mut seen = Vec::new();
    for is_up in [false, true] {
        press(&[stroke(is_up)]);
        seen.extend(told.recv_timeout(Duration::from_secs(1)));
    }
    match seen[..] {
        [HotkeyEvent::Down, HotkeyEvent::Up] => Good("installed, saw the key go down and up".into()),
        [] => Skipped("installed, but this session doesn't deliver simulated keys".into()),
        _ => Bad(format!("saw {seen:?}")),
    }
}

fn notch(save: &dyn Fn(&str, &Canvas)) -> Outcome {
    let overlay = match Overlay::start() {
        Ok(overlay) => overlay,
        Err(e) => return Bad(e),
    };
    // SAFETY: only constant strings and handles are passed on.
    let (window, front) = unsafe { (FindWindowW(w!("64VoiceNotch"), PCWSTR::null()), GetForegroundWindow()) };
    let Ok(window) = window else { return Bad("the window is missing".into()) };
    let is_visible = || {
        // SAFETY: no pointers involved.
        unsafe { IsWindowVisible(window) }.as_bool()
    };
    let options = Options { follow_cursor: true, smart_placement: true, reduce_motion: false };
    overlay.show(Phase::Listening, options, true);
    pump(Duration::from_millis(700));
    overlay.set_transcript("The quick brown fox".into());
    pump(Duration::from_millis(900));
    if !is_visible() {
        return Bad("it didn't appear".into());
    }
    // SAFETY: no pointers involved.
    if unsafe { GetForegroundWindow() } != front {
        return Bad("it took the focus".into());
    }
    if let Some(picture) = screenshot(window) {
        save("notch.png", &picture);
    }
    overlay.show(Phase::Done, options, false);
    overlay.hide_after(0.3);
    let started = Instant::now();
    while is_visible() && started.elapsed() < Duration::from_secs(5) {
        pump(Duration::from_millis(50));
    }
    if is_visible() { Bad("it didn't go away".into()) } else { Good("appeared and left without taking the focus".into()) }
}

/// The screen where a window is.
fn screenshot(window: HWND) -> Option<Canvas> {
    let mut r = Default::default();
    // SAFETY: the rectangle is valid.
    unsafe { GetWindowRect(window, &mut r) }.ok()?;
    let (w, h) = (win::width(&r).max(1) as usize, win::height(&r).max(1) as usize);
    let mut bitmap = Bitmap::new(w, h).ok()?;
    bitmap.capture(WindowDc::new(None).0, r.left, r.top).ok()?;
    let mut canvas = Canvas::new(w, h, 1.0);
    for (pixel, source) in canvas.pixels.iter_mut().zip(bitmap.pixels().chunks_exact(4)) {
        *pixel = [source[0], source[1], source[2], 255];
    }
    Some(canvas)
}

fn microphones() -> Outcome {
    let (inputs, _) = capture::inputs();
    if inputs.is_empty() {
        return Skipped("none connected".into());
    }
    match capture::probe(Duration::from_millis(600)) {
        Ok(0) => Bad(format!("{} found, but the default one stays silent", inputs.len())),
        Ok(samples) => Good(format!("{} found, {samples} samples recorded and forgotten", inputs.len())),
        Err(e) if system::is_microphone_blocked() => Skipped(format!("access is turned off in Windows ({e})")),
        Err(e) => Bad(e),
    }
}

fn clipboard() -> Outcome {
    match insert::probe() {
        Ok(()) => Good("text written, read back, and the previous contents restored".into()),
        Err(e) => Bad(e),
    }
}

/// Pastes into a text field in a window of our own, the way it is done with other apps.
fn typing() -> Outcome {
    let class = w!("64VoiceSelfTest");
    win::register_class(class, plain_window);
    // SAFETY: the class was just registered; both windows are destroyed below.
    unsafe {
        let none = WINDOW_EX_STYLE(0);
        let instance = Some(win::instance());
        let made = CreateWindowExW(none, class, w!("64Voice"), WS_OVERLAPPEDWINDOW, 60, 60, 420, 160, None, None, instance, None);
        let Ok(window) = made else { return Bad("no window".into()) };
        // A child window; the constants for that style are plain numbers here.
        const CHILD: WINDOW_STYLE = WINDOW_STYLE(0x4000_0000);
        let made = CreateWindowExW(
            none, w!("EDIT"), w!(""), CHILD | WS_VISIBLE, 10, 10, 380, 40, Some(window), None, instance, None,
        );
        let Ok(field) = made else { return Bad("no text field".into()) };
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        let _ = SetFocus(Some(field));
        pump(Duration::from_millis(300));
        let read = || {
            let mut text = [0u16; 200];
            GetWindowTextW(field, &mut text);
            from_wide(&text)
        };
        let outcome = if GetForegroundWindow() != window {
            Skipped("this session doesn't let a window come to the front".into())
        } else {
            match Inserter::start() {
                Err(e) => Bad(e.to_string()),
                Ok(inserter) => {
                    let (tell, told) = mpsc::channel();
                    let mut results = Vec::new();
                    for text in ["Hello from 64Voice.", "And again ✓"] {
                        let tell = tell.clone();
                        inserter.insert(text.into(), true, move |r| {
                            let _ = tell.send(r);
                        });
                        pump(Duration::from_millis(1200));
                        results.extend(told.try_recv());
                    }
                    let text = read();
                    match (&results[..], text.as_str()) {
                        ([Inserted::Pasted, Inserted::Pasted], "Hello from 64Voice. And again ✓") => {
                            Good("pasted twice, with a space in between".into())
                        }
                        // The space needs an answer from UI Automation in time.
                        ([Inserted::Pasted, Inserted::Pasted], "Hello from 64Voice.And again ✓") => {
                            Good("pasted twice; Windows didn't tell what is before the cursor".into())
                        }
                        _ => Bad(format!("{results:?}, the field says {text:?}")),
                    }
                }
            }
        };
        let _ = DestroyWindow(window);
        outcome
    }
}

unsafe extern "system" fn plain_window(
    window: HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    // SAFETY: default handling of a message for this window.
    unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(window, message, wparam, lparam) }
}

fn notification_area() -> Outcome {
    let class = w!("64VoiceSelfTestTray");
    let window = match win::message_window(class, plain_window) {
        Ok(window) => window,
        Err(e) => return Bad(e.message()),
    };
    let mut tray = Tray::new(window);
    tray.update("64Voice self-test", false, true);
    if !tray.has_icon() {
        return Bad("the icon couldn't be made".into());
    }
    if tray.add() { Good("icon shown and removed".into()) } else { Skipped("no taskbar in this session".into()) }
}

fn settings(save: &dyn Fn(&str, &Canvas)) -> Outcome {
    for (theme_name, theme) in [("light", Theme::LIGHT), ("dark", Theme::DARK)] {
        for page in Page::ALL {
            if let Err(e) = settings_window::open(app::sample_view(page), theme, |_| {}) {
                return Bad(e.message());
            }
            pump(Duration::from_millis(350));
            let Some((picture, painted, controls)) = settings_window::picture() else {
                return Bad(format!("{page:?}: no picture"));
            };
            save(&format!("settings-{}-{theme_name}.png", format!("{page:?}").to_lowercase()), &picture);
            // Text fields are painted by Windows, and an empty list has no rows to paint.
            let others = painted.iter().filter(|i| !matches!(i, Id::EntryList | Id::MicrophoneList)).count();
            let expected = controls.iter().filter(|i| {
                !matches!(i, Id::EntryText | Id::EntryAliases | Id::EntryList | Id::MicrophoneList)
            });
            let expected = expected.count();
            if others != expected {
                return Bad(format!("{page:?}: {others} of {expected} controls were painted ({painted:?})"));
            }
            settings_window::close();
            pump(Duration::from_millis(50));
        }
    }
    Good(format!("{} pages in light and dark", Page::ALL.len()))
}
