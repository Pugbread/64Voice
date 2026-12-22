//! The notch on screen: a layered window that never takes focus or clicks, painted by the CPU and moved by
//! `voice_core::notch::motion`. It has a thread of its own, so nothing else can make it stutter.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use voice_core::geometry::{Point, Rect, point, rect};
use voice_core::notch::Phase;
use voice_core::notch::motion::{Frame, Look, Motion, Options, Screen, Seen};
use voice_core::notch::paint::{Notch, PANEL};
use voice_core::notch::spring::Spring;
use voice_core::placement::Image;
use voice_core::ui::{Canvas, Fonts};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, ClientToScreen, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::COINIT_MULTITHREADED;
use windows::Win32::System::Threading::{
    GetCurrentThread, INFINITE, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{AccessibleObjectFromWindow, IAccessible};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{FOLDERID_Fonts, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GUITHREADINFO, GetCursorPos, GetForegroundWindow,
    GetGUIThreadInfo, GetWindowThreadProcessId, HTTRANSPARENT, HWND_TOPMOST, MSG, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, OBJID_CARET, PM_REMOVE, PeekMessageW, QS_ALLINPUT, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_NCHITTEST,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{Interface, w};

use crate::bitmap::{Bitmap, WindowDc};
use crate::win::{self, Com, Signal};

/// Faster displays than this don't make the notch look better, only the computer warmer.
const SHORTEST_FRAME: Duration = Duration::from_micros(7_500);

enum Command {
    /// `is_growing`: a live transcript is going to appear.
    Show { phase: Phase, options: Options, is_growing: bool },
    Transcript(String),
    HideAfter(f64),
}

#[derive(Clone)]
pub struct Overlay {
    commands: Sender<Command>,
    wake: Arc<Signal>,
    /// Loudness of the microphone, as `f32` bits.
    pub level: Arc<AtomicU32>,
}

impl Overlay {
    pub fn start() -> Result<Self, String> {
        let (commands, inbox) = mpsc::channel();
        let wake = Arc::new(Signal::new().map_err(|e| e.message())?);
        let level = Arc::new(AtomicU32::new(0));
        let overlay = Self { commands, wake: wake.clone(), level: level.clone() };
        let (ready, started) = mpsc::channel();
        thread::Builder::new()
            .name("notch".into())
            .spawn(move || match Stage::new(wake, level) {
                Ok(stage) => {
                    let _ = ready.send(Ok(()));
                    stage.run(&inbox);
                }
                Err(e) => drop(ready.send(Err(e))),
            })
            .map_err(|e| e.to_string())?;
        started.recv().map_err(|e| e.to_string())??;
        Ok(overlay)
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            self.wake.set();
        }
    }

    pub fn show(&self, phase: Phase, options: Options, is_growing: bool) {
        self.send(Command::Show { phase, options, is_growing });
    }

    pub fn set_transcript(&self, text: String) {
        self.send(Command::Transcript(text));
    }

    pub fn hide_after(&self, seconds: f64) {
        self.send(Command::HideAfter(seconds));
    }
}

/// Segoe UI with fallbacks. Every edition of Windows has at least one of them.
fn fonts() -> Option<Fonts> {
    // SAFETY: the returned string is copied and then freed as documented.
    let folder = unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Fonts, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(path.0.cast()));
        std::path::PathBuf::from(text?)
    };
    let names = ["segoeui.ttf", "seguisym.ttf", "arial.ttf", "tahoma.ttf"];
    Fonts::new(names.iter().filter_map(|n| std::fs::read(folder.join(n)).ok()))
}

/// A monitor in pixels.
#[derive(Clone, Copy)]
struct Monitor {
    handle: HMONITOR,
    bounds: RECT,
    work: RECT,
    /// Pixels per point.
    scale: f64,
}

impl Monitor {
    fn at(p: POINT) -> Self {
        // SAFETY: the structures state their sizes; a monitor is always returned for "nearest".
        unsafe { Self::of(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST)) }
    }

    fn of(handle: HMONITOR) -> Self {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut dpi_y) = (96, 96);
        // SAFETY: the structure states its size; an invalid handle only leaves the defaults in place.
        unsafe {
            let _ = GetMonitorInfoW(handle, &mut info);
            let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        }
        Self { handle, bounds: info.rcMonitor, work: info.rcWork, scale: f64::from(dpi.max(48)) / 96.0 }
    }

    /// Points relative to the monitor's corner, which is what the motion works in.
    fn to_points(self, x: i32, y: i32) -> Point {
        point(f64::from(x - self.bounds.left) / self.scale, f64::from(y - self.bounds.top) / self.scale)
    }

    fn rect_to_points(self, r: &RECT) -> Rect {
        let corner = self.to_points(r.left, r.top);
        rect(corner.x, corner.y, f64::from(win::width(r)) / self.scale, f64::from(win::height(r)) / self.scale)
    }

    fn to_pixels(self, p: Point) -> (i32, i32) {
        let px = |v: f64, start: i32| start + (v * self.scale).round() as i32;
        (px(p.x, self.bounds.left), px(p.y, self.bounds.top))
    }

    fn screen(self) -> Screen {
        Screen {
            id: self.handle.0 as u64,
            bounds: self.rect_to_points(&self.bounds),
            work_area: self.rect_to_points(&self.work),
        }
    }
}

/// Everything that belongs to the notch's thread.
struct Stage {
    window: HWND,
    wake: Arc<Signal>,
    level: Arc<AtomicU32>,
    notch: Notch,
    motion: Motion,
    options: Options,
    is_growing: bool,
    canvas: Canvas,
    bitmap: Option<Bitmap>,
    looks: Sender<Look>,
    seen: Receiver<(u64, Seen)>,
    clock: Instant,
}

impl Stage {
    fn new(wake: Arc<Signal>, level: Arc<AtomicU32>) -> Result<Self, String> {
        let fonts = fonts().ok_or("no usable font found")?;
        let class = w!("64VoiceNotch");
        win::register_class(class, window_proc);
        let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        // SAFETY: the class was just registered; the window lives as long as this thread, which never ends.
        let window = unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            CreateWindowExW(style, class, w!("64Voice"), WS_POPUP, 0, 0, 1, 1, None, None, Some(win::instance()), None)
        }
        .map_err(|e| e.message())?;

        let (looks, requests) = mpsc::channel::<Look>();
        let (answer, seen) = mpsc::channel();
        let done = wake.clone();
        let watch = move || {
            let _com = Com::start(COINIT_MULTITHREADED);
            // SAFETY: lowers the priority of this thread only.
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            while let Ok(look) = requests.recv() {
                let result = look_at_screen(&look).unwrap_or(Seen::Nothing);
                if answer.send((look.ticket, result)).is_err() {
                    return;
                }
                done.set();
            }
        };
        thread::Builder::new().name("look".into()).spawn(watch).map_err(|e| e.to_string())?;

        Ok(Self {
            window,
            wake,
            level,
            notch: Notch::new(fonts),
            motion: Motion::default(),
            options: Options { follow_cursor: true, smart_placement: true, reduce_motion: false },
            is_growing: false,
            canvas: Canvas::new(0, 0, 1.0),
            bitmap: None,
            looks,
            seen,
            clock: Instant::now(),
        })
    }

    fn now(&self) -> f64 {
        // Zero means "never" to the motion.
        self.clock.elapsed().as_secs_f64() + 1.0
    }

    fn run(mut self, inbox: &Receiver<Command>) {
        let mut is_visible = false;
        let mut last_frame = Instant::now();
        loop {
            pump();
            let commands: Vec<_> = inbox.try_iter().collect();
            for command in commands {
                self.obey(command);
            }
            let answers: Vec<_> = self.seen.try_iter().collect();
            let now = self.now();
            for (ticket, seen) in answers {
                self.motion.seen(ticket, seen, now);
            }

            if self.motion.is_hidden() {
                if std::mem::take(&mut is_visible) {
                    self.set_visible(false);
                    // A bitmap for the next dictation is quickly made; holding on to it isn't worth the memory.
                    self.bitmap = None;
                }
                let handles = [self.wake.handle()];
                // SAFETY: the handle is open as long as `self`.
                unsafe { MsgWaitForMultipleObjectsEx(Some(&handles), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
                continue;
            }

            let (cursor, monitor) = cursor();
            let position = monitor.to_points(cursor.x, cursor.y);
            if let Some(frame) = self.motion.tick(now, position, monitor.screen(), self.options) {
                self.draw(&frame, monitor, now);
                if !is_visible {
                    is_visible = true;
                    self.set_visible(true);
                }
                if let Some(look) = self.motion.take_look() {
                    let _ = self.looks.send(look);
                }
                wait_for_frame(&mut last_frame);
            }
        }
    }

    fn obey(&mut self, command: Command) {
        let now = self.now();
        match command {
            Command::Show { phase, options, is_growing } => {
                self.options = options;
                self.is_growing = is_growing && phase == Phase::Listening;
                let is_error = matches!(phase, Phase::Error(_));
                if self.motion.is_hidden() {
                    self.notch.reset(phase, options.reduce_motion, now);
                } else {
                    self.notch.set_phase(phase, now);
                }
                self.update_width(Spring::PHASE);
                let (cursor, monitor) = cursor();
                self.motion.show(now, monitor.to_points(cursor.x, cursor.y), monitor.screen(), options);
                if is_error {
                    self.motion.shake(now);
                }
            }
            Command::Transcript(text) => {
                self.notch.set_transcript(&text, now);
                self.update_width(Spring::LAYOUT);
            }
            Command::HideAfter(seconds) => self.motion.hide_after(seconds, now),
        }
    }

    fn update_width(&mut self, spring: Spring) {
        let is_growing = self.is_growing && *self.notch.phase() == Phase::Listening;
        self.motion.set_width(self.notch.width(), spring, is_growing, *self.notch.phase() == Phase::Done);
    }

    fn draw(&mut self, frame: &Frame, current: Monitor, now: f64) {
        // While following is off, the notch may be on another monitor than the cursor.
        let monitor = if frame.screen == current.handle.0 as u64 {
            current
        } else {
            Monitor::of(HMONITOR(frame.screen as *mut c_void))
        };
        self.notch.set_level(f32::from_bits(self.level.load(Ordering::Relaxed)));
        self.notch.paint(&mut self.canvas, now, frame.width, frame.scale, monitor.scale);
        let (w, h) = (self.canvas.width, self.canvas.height);
        if self.bitmap.as_ref().is_none_or(|b| (b.width, b.height) != (w, h)) {
            self.bitmap = Bitmap::new(w, h).ok();
        }
        let Some(bitmap) = &mut self.bitmap else { return };
        bitmap.load(&self.canvas);

        let corner = point(frame.center.x + frame.shake - PANEL.0 / 2.0, frame.center.y - PANEL.1 / 2.0);
        let (x, y) = monitor.to_pixels(corner);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (frame.opacity * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: all pointers are to locals that outlive the call.
        unsafe {
            let _ = UpdateLayeredWindow(
                self.window,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w as i32, cy: h as i32 }),
                Some(bitmap.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    fn set_visible(&self, is_visible: bool) {
        // SAFETY: the window belongs to this thread.
        unsafe {
            if is_visible {
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
                // Other topmost windows may have come on top since the last time.
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(self.window, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            } else {
                let _ = ShowWindow(self.window, SW_HIDE);
            }
        }
    }
}

fn cursor() -> (POINT, Monitor) {
    let mut p = POINT::default();
    // SAFETY: fails while the desktop is locked, which leaves the corner of the main monitor.
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p, Monitor::at(p))
}

/// Until the screen is refreshed.
fn wait_for_frame(last: &mut Instant) {
    loop {
        let before = Instant::now();
        // SAFETY: no pointers involved.
        let flushed = unsafe { DwmFlush() }.is_ok();
        // Over Remote Desktop and in some virtual machines this returns at once.
        if !flushed || before.elapsed() < Duration::from_micros(300) {
            thread::sleep(SHORTEST_FRAME.saturating_sub(last.elapsed()));
        }
        if last.elapsed() >= SHORTEST_FRAME {
            break;
        }
    }
    *last = Instant::now();
}

fn pump() {
    let mut message = MSG::default();
    // SAFETY: the message structure is valid.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    // SAFETY: default handling of a message for this window.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn look_at_screen(look: &Look) -> Option<Seen> {
    let monitor = Monitor::of(HMONITOR(look.screen as *mut c_void));
    let (x, y) = monitor.to_pixels(point(look.region.x, look.region.y));
    let size = |points: f64| (points * monitor.scale).round() as usize;
    let mut bitmap = Bitmap::new(size(look.region.w), size(look.region.h)).ok()?;
    let screen = WindowDc::new(None);
    bitmap.capture(screen.0, x, y).ok()?;
    let (width, height) = (bitmap.width, bitmap.height);
    let image = Image::from_bgra(bitmap.pixels(), width, height, monitor.scale);
    let caret = if look.wants_caret() { caret().map(|r| monitor.rect_to_points(&r)) } else { None };
    Some(look.judge(&image, caret))
}

/// Where the text cursor is, in pixels, as far as the app in front tells.
fn caret() -> Option<RECT> {
    // SAFETY: structures state their sizes and handles are only passed on. The accessibility object is
    // released when it goes out of scope.
    unsafe {
        let front = GetForegroundWindow();
        let thread = GetWindowThreadProcessId(front, None);
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        GetGUIThreadInfo(thread, &mut info).ok()?;
        let r = info.rcCaret;
        if !info.hwndCaret.is_invalid() && r.bottom > r.top {
            let mut corner = POINT { x: r.left, y: r.top };
            let _ = ClientToScreen(info.hwndCaret, &mut corner);
            let (right, bottom) = (corner.x + win::width(&r).max(1), corner.y + win::height(&r));
            return Some(RECT { left: corner.x, top: corner.y, right, bottom });
        }
        // Browsers and apps built on them only tell assistive technology.
        let focus = if info.hwndFocus.is_invalid() { front } else { info.hwndFocus };
        let mut raw = std::ptr::null_mut();
        AccessibleObjectFromWindow(focus, OBJID_CARET.0 as u32, &IAccessible::IID, &mut raw).ok()?;
        let object = IAccessible::from_raw(raw);
        let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
        object.accLocation(&mut x, &mut y, &mut w, &mut h, &VARIANT::from(0i32)).ok()?;
        (h > 0).then_some(RECT { left: x, top: y, right: x + w.max(1), bottom: y + h })
    }
}
