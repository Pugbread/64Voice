//! The settings window. What is on it and how it looks comes from `voice_core::ui::settings`; here it becomes
//! a window with real Windows controls, so that the keyboard, screen readers and Remote Desktop just work.
//!
//! Windows calls the window procedure in the middle of many API calls. So the state is only borrowed for
//! moments in which no such call is made.

use std::cell::RefCell;

use voice_core::geometry::{Rect, rect};
use voice_core::hotkey::Hotkey;
use voice_core::ui::settings::{
    Align, HEIGHT, Id, Interaction, Item, Kind, Page, Row, TextRun, View, WIDTH, Weight, paint_background, paint_item,
    paint_row, surface,
};
use voice_core::ui::{Canvas, Color, Shape, Theme};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, ClientToScreen, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, DeleteObject, DrawTextW, EndPaint, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, GetMonitorInfoW, HBRUSH,
    HDC, HFONT, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromRect,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, RDW_ALLCHILDREN, RDW_INVALIDATE, RedrawWindow, SelectObject, SetBkColor,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    CDDS_PREERASE, CDDS_PREPAINT, CDIS_FOCUS, CDIS_HOT, CDIS_SELECTED, CDRF_DODEFAULT, CDRF_SKIPDEFAULT,
    DRAWITEMSTRUCT, EM_SETCUEBANNER, NM_CUSTOMDRAW, NMCUSTOMDRAW, NMHDR, ODS_FOCUS, ODS_SELECTED, SetWindowTheme,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetActiveWindow, GetFocus, IsWindowEnabled, SetFocus, VK_DELETE};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_PUSHBUTTON, CreateWindowExW,
    DefWindowProcW, DestroyWindow, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL, GetClientRect, GetCursorPos,
    GetWindowTextLengthW, GetWindowTextW, HMENU, HWND_TOP, IDCANCEL, IDOK, IsDialogMessageW, IsIconic,
    LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL, LB_SETITEMHEIGHT, LBN_DBLCLK, LBN_SELCHANGE,
    LBS_HASSTRINGS, LBS_NOINTEGRALHEIGHT, LBS_NOTIFY, LBS_OWNERDRAWFIXED, LBS_WANTKEYBOARDINPUT, MSG, SW_RESTORE,
    SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetWindowPos,
    SetWindowTextW, ShowWindow, UIS_INITIALIZE, UISF_HIDEFOCUS, WA_INACTIVE, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_ACTIVATE, WM_CHANGEUISTATE, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_DESTROY,
    WM_DPICHANGED, WM_DRAWITEM, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_NOTIFY, WM_PAINT, WM_QUERYUISTATE, WM_SETFONT,
    WM_SETREDRAW, WM_VKEYTOITEM, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_GROUP,
    WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};

use crate::bitmap::Bitmap;
use crate::tray::{MenuItem, choose};
use crate::win;

/// What the user did.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// A button, a switch or a choice.
    Press(Id),
    Hotkey(Hotkey),
    SaveEntry { text: String, aliases: String },
    SelectEntry(usize),
    /// Row in the list of microphones; 0 is the Windows default.
    SelectMicrophone(usize),
    /// The window came to the front, so things may have changed elsewhere.
    Activated,
    Closed,
}

struct Control {
    id: Id,
    number: i32,
    window: HWND,
    /// Invisible text in front of fields and lists, which screen readers use as their name.
    label: Option<HWND>,
    item: Item,
    rows: Vec<Row>,
}

struct State {
    window: HWND,
    view: View,
    items: Vec<Item>,
    controls: Vec<Control>,
    next_number: i32,
    theme: Theme,
    scale: f64,
    fonts: Vec<((i32, bool), HFONT)>,
    /// Where the focus was when another window came to the front.
    last_focus: Option<Id>,
    /// Behind text fields and lists.
    brushes: Vec<(u32, HBRUSH)>,
    /// Controls that Windows asked us to paint; for the self-test.
    painted: Vec<Id>,
    report: Box<dyn Fn(Change)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(action: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(action))
}

fn report(change: Change) {
    with(|s| (s.report)(change));
}

fn window() -> Option<HWND> {
    with(|s| s.window)
}

pub fn is_open() -> bool {
    window().is_some()
}

const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0);

/// Opens the window, or brings it to the front.
pub fn open(view: View, theme: Theme, report: impl Fn(Change) + 'static) -> windows::core::Result<()> {
    if let Some(window) = window() {
        update(view);
        show(window);
        return Ok(());
    }
    let class = w!("64VoiceSettings");
    win::register_class(class, window_proc);
    let mut cursor = POINT::default();
    // SAFETY: plain calls with valid arguments; the window is destroyed by `close` or by the user.
    let window = unsafe {
        let _ = GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let (scale, w, h) = fit(&info.rcWork, dpi);
        let x = info.rcWork.left + (win::width(&info.rcWork) - w) / 2;
        let y = info.rcWork.top + (win::height(&info.rcWork) - h) / 2;
        let instance = Some(win::instance());
        let window =
            CreateWindowExW(WS_EX_CONTROLPARENT, class, w!("64Voice"), STYLE, x, y, w, h, None, None, instance, None)?;
        STATE.with_borrow_mut(|s| {
            *s = Some(State {
                window,
                view,
                items: Vec::new(),
                controls: Vec::new(),
                next_number: 100,
                theme,
                scale,
                fonts: Vec::new(),
                last_focus: None,
                brushes: Vec::new(),
                painted: Vec::new(),
                report: Box::new(report),
            });
        });
        // Shows focus rings only once the keyboard is used.
        SendMessageW(window, WM_CHANGEUISTATE, Some(WPARAM(UIS_INITIALIZE as usize)), None);
        window
    };
    set_title_bar(window, theme.is_dark);
    sync();
    show(window);
    Ok(())
}

fn show(window: HWND) {
    // SAFETY: the window belongs to this thread.
    unsafe {
        let _ = ShowWindow(window, if IsIconic(window).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(window);
    }
}

pub fn close() {
    if let Some(window) = window() {
        // SAFETY: the window belongs to this thread.
        unsafe {
            let _ = DestroyWindow(window);
        }
    }
}

pub fn update(view: View) {
    if with(|s| s.view = view).is_some() {
        sync();
    }
}

/// Changes of all kinds of settings are announced in the same way, several times over.
pub fn set_theme_if_changed(theme: Theme) {
    if with(|s| format!("{:?}", s.theme) != format!("{theme:?}")) == Some(true) {
        set_theme(theme);
    }
}

fn set_theme(theme: Theme) {
    let window = with(|s| {
        s.theme = theme;
        s.brushes.drain(..).for_each(|(_, b)| delete(b.0));
        s.window
    });
    if let Some(window) = window {
        set_title_bar(window, theme.is_dark);
        sync();
    }
}

/// Fills in the text fields of the dictionary page.
pub fn set_fields(text: &str, aliases: &str) {
    for (id, value) in [(Id::EntryText, text), (Id::EntryAliases, aliases)] {
        if let Some(field) = control(id) {
            // SAFETY: the string outlives the call.
            unsafe {
                let _ = SetWindowTextW(field, &HSTRING::from(value));
            }
        }
    }
    focus(Id::EntryText);
}

fn focus(id: Id) {
    if let Some(field) = control(id) {
        // SAFETY: the control belongs to this thread.
        unsafe {
            let _ = SetFocus(Some(field));
        }
    }
}

/// Lets the window handle Tab, arrow keys, Enter and Esc. Returns true if the message is dealt with.
pub fn is_dialog_message(message: &MSG) -> bool {
    // SAFETY: the message is valid.
    window().is_some_and(|w| unsafe { IsDialogMessageW(w, message) }.as_bool())
}

fn set_title_bar(window: HWND, is_dark: bool) {
    let value = BOOL::from(is_dark);
    // The attribute got its official number 20 with Windows 10 2004; before that it was 19.
    for attribute in [20, 19] {
        // SAFETY: the pointer and size describe `value`.
        let result = unsafe {
            DwmSetWindowAttribute(window, DWMWINDOWATTRIBUTE(attribute), (&raw const value).cast(), size_of::<BOOL>() as u32)
        };
        if result.is_ok() {
            break;
        }
    }
}

/// Pixels per point and the outer size of the window, small enough for the screen.
fn fit(work: &RECT, dpi: u32) -> (f64, i32, i32) {
    let mut frame = RECT::default();
    // SAFETY: the rectangle is valid.
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut frame, STYLE, false, WS_EX_CONTROLPARENT, dpi);
    }
    let (extra_w, extra_h) = (win::width(&frame), win::height(&frame));
    let room = |work: i32, extra: i32, size: f64| f64::from(work - extra) / size;
    let scale = (f64::from(dpi) / 96.0)
        .min(room(win::width(work), extra_w, WIDTH))
        .min(room(win::height(work), extra_h, HEIGHT))
        .max(0.5);
    (scale, (WIDTH * scale).round() as i32 + extra_w, (HEIGHT * scale).round() as i32 + extra_h)
}

fn control(id: Id) -> Option<HWND> {
    with(|s| s.controls.iter().find(|c| c.id == id).map(|c| c.window)).flatten()
}

fn redraw(window: HWND) {
    // SAFETY: the window belongs to this thread.
    unsafe {
        let _ = RedrawWindow(Some(window), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
    }
}

// MARK: Controls

/// The radio buttons that belong together.
fn group(id: Id) -> u8 {
    match id {
        Id::Page(_) => 1,
        Id::Mode(_) => 2,
        Id::Model(_) => 3,
        _ => 0,
    }
}

/// Makes the controls match the view.
fn sync() {
    let Some((window, mut old, items, scale)) = with(|s| {
        s.items = s.view.items();
        (s.window, std::mem::take(&mut s.controls), s.items.clone(), s.scale)
    }) else {
        return;
    };
    let mut controls: Vec<Control> = Vec::new();
    let mut has_new = false;
    for item in items {
        let Some(id) = item.id else { continue };
        let is_first = controls.last().is_none_or(|c| group(c.id) == 0 || group(c.id) != group(id));
        let existing = old.iter().position(|c| c.id == id).map(|i| old.swap_remove(i));
        let control = existing.or_else(|| {
            has_new = true;
            create(window, id, &item, is_first)
        });
        let Some(mut control) = control else { continue };
        arrange(&mut control, item, scale);
        controls.push(control);
    }
    // SAFETY: all windows belong to this thread.
    unsafe {
        for control in old {
            let _ = control.label.map(|l| DestroyWindow(l));
            let _ = DestroyWindow(control.window);
        }
        if has_new {
            // The order of the windows is the order of the Tab key.
            let mut previous = HWND_TOP;
            for window in controls.iter().flat_map(|c| c.label.into_iter().chain([c.window])) {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                let _ = SetWindowPos(window, Some(previous), 0, 0, 0, 0, flags);
                previous = window;
            }
        }
    }
    let page = with(|s| {
        s.controls = controls;
        s.view.page
    });
    fill_lists();
    keep_focus(page.unwrap_or_default());
    redraw(window);
}

/// The control that had the focus may be gone or switched off.
fn keep_focus(page: Page) {
    // SAFETY: only handles are passed around.
    let is_lost = unsafe {
        // Moving the focus in a window in the background would bring it to the front.
        if window() != Some(GetActiveWindow()) {
            return;
        }
        let focused = GetFocus();
        let is_ours = with(|s| s.controls.iter().any(|c| c.window == focused)).unwrap_or(false);
        !is_ours || !IsWindowEnabled(focused).as_bool()
    };
    if is_lost {
        focus(if control(Id::EntryList).is_some() { Id::EntryList } else { Id::Page(page) });
    }
}

fn create(parent: HWND, id: Id, item: &Item, is_first: bool) -> Option<Control> {
    let number = with(|s| {
        s.next_number += 1;
        s.next_number
    })?;
    let make = |class: PCWSTR, text: &str, style: u32| {
        // SAFETY: the parent belongs to this thread and strings outlive the call.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                &HSTRING::from(text),
                WINDOW_STYLE(style) | WS_CHILD | WS_VISIBLE,
                0,
                0,
                0,
                0,
                Some(parent),
                Some(HMENU(number as usize as *mut _)),
                Some(win::instance()),
                None,
            )
        }
        .ok()
    };
    let radio_style = |is_on: bool| {
        let tab = if is_on { WS_TABSTOP.0 } else { 0 };
        BS_AUTORADIOBUTTON as u32 | tab | if is_first { WS_GROUP.0 } else { 0 }
    };
    let common = WS_GROUP.0 | WS_TABSTOP.0;
    let (label, window) = match &item.kind {
        Kind::Nav { is_on, .. } | Kind::Radio { is_on, .. } => (None, make(w!("BUTTON"), "", radio_style(*is_on))?),
        Kind::Toggle { .. } => (None, make(w!("BUTTON"), "", BS_AUTOCHECKBOX as u32 | common)?),
        Kind::Button { .. } => (None, make(w!("BUTTON"), "", BS_PUSHBUTTON as u32 | common)?),
        Kind::Field { hint, name } => {
            let label = make(w!("STATIC"), name, 0);
            let field = make(w!("EDIT"), "", ES_AUTOHSCROLL as u32 | common)?;
            let hint = HSTRING::from(*hint);
            // SAFETY: the string outlives the call.
            unsafe { SendMessageW(field, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(hint.as_ptr() as isize))) };
            (label, field)
        }
        Kind::List { name, .. } => {
            let label = make(w!("STATIC"), name, 0);
            let style = LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_WANTKEYBOARDINPUT;
            let list = make(w!("LISTBOX"), "", style as u32 | WS_VSCROLL.0 | common)?;
            (label, list)
        }
        _ => return None,
    };
    Some(Control { id, number, window, label, item: item.clone(), rows: Vec::new() })
}

/// Position, text and state.
fn arrange(control: &mut Control, item: Item, scale: f64) {
    let window = control.window;
    let is_dark = with(|s| s.theme.is_dark).unwrap_or(false);
    let mut area = item.rect;
    if let Kind::Field { .. } = item.kind {
        // The field's frame is painted by the window; the control is only the line of text in it.
        let height = 20.0;
        area = rect(area.x + 10.0, area.y + (area.h - height) / 2.0, area.w - 20.0, height);
    }
    let r = pixels(&area, scale);
    let text = match &item.kind {
        Kind::Nav { title, .. } => Some((*title).to_owned()),
        Kind::Button { title, .. } => Some(title.clone()),
        Kind::Toggle { title, detail, .. } => Some(format!("{title}. {detail}")),
        Kind::Radio { title, detail, .. } => Some(format!("{title}. {detail}")),
        _ => None,
    };
    let is_on = match &item.kind {
        Kind::Nav { is_on, .. } | Kind::Radio { is_on, .. } | Kind::Toggle { is_on, .. } => Some(*is_on),
        _ => None,
    };
    // SAFETY: the control belongs to this thread and strings outlive the calls.
    unsafe {
        let _ = SetWindowPos(window, None, r.left, r.top, win::width(&r), win::height(&r), SWP_NOACTIVATE | SWP_NOZORDER);
        if let Some(text) = text
            && read_text(window) != text
        {
            let _ = SetWindowTextW(window, &HSTRING::from(text));
        }
        if let Some(is_on) = is_on
            && (SendMessageW(window, BM_GETCHECK, None, None).0 == 1) != is_on
        {
            SendMessageW(window, BM_SETCHECK, Some(WPARAM(usize::from(is_on))), None);
        }
        match &item.kind {
            Kind::Button { is_enabled, .. } => {
                let _ = EnableWindow(window, *is_enabled);
            }
            Kind::Field { .. } => {
                if let Some(font) = with(|s| s.font(14.0, Weight::Regular)) {
                    SendMessageW(window, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                }
            }
            Kind::List { row_height, .. } => {
                let height = (row_height * scale).round() as isize;
                SendMessageW(window, LB_SETITEMHEIGHT, Some(WPARAM(0)), Some(LPARAM(height)));
                // For the scroll bar.
                let _ = SetWindowTheme(window, if is_dark { w!("DarkMode_Explorer") } else { w!("Explorer") }, None);
            }
            _ => {}
        }
    }
    control.item = item;
}

fn fill_lists() {
    let lists = with(|s| {
        let mut changes = Vec::new();
        for control in &mut s.controls {
            let (rows, selected) = match control.id {
                Id::EntryList => (s.view.entry_rows(), s.view.selected_entry),
                Id::MicrophoneList => {
                    let rows = s.view.microphone_rows();
                    let selected = rows.iter().position(|r| r.is_checked);
                    (rows, selected)
                }
                _ => continue,
            };
            let texts = (rows != control.rows).then(|| rows.iter().map(|r| format!("{} {}", r.title, r.detail)).collect());
            control.rows = rows;
            changes.push((control.window, texts, selected));
        }
        changes
    });
    for (window, texts, selected) in lists.unwrap_or_default() {
        let send = |message: u32, w: usize, l: isize| {
            // SAFETY: the control belongs to this thread; strings outlive the call.
            unsafe { SendMessageW(window, message, Some(WPARAM(w)), Some(LPARAM(l))).0 }
        };
        if let Some(texts) = texts {
            let texts: Vec<String> = texts;
            send(WM_SETREDRAW, 0, 0);
            send(LB_RESETCONTENT, 0, 0);
            for text in texts {
                send(LB_ADDSTRING, 0, HSTRING::from(text).as_ptr() as isize);
            }
            send(WM_SETREDRAW, 1, 0);
        }
        let selected = selected.map_or(-1, |i| i as isize);
        if send(LB_GETCURSEL, 0, 0) != selected {
            send(LB_SETCURSEL, selected as usize, 0);
        }
    }
}

fn read_text(window: HWND) -> String {
    // SAFETY: the buffer's length is passed along.
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(window) as usize + 1];
        GetWindowTextW(window, &mut buffer);
        win::from_wide(&buffer)
    }
}

// MARK: Painting

fn pixels(r: &Rect, scale: f64) -> RECT {
    let px = |v: f64| (v * scale).round() as i32;
    RECT { left: px(r.x), top: px(r.y), right: px(r.right()), bottom: px(r.bottom()) }
}

fn color_ref(color: Color) -> COLORREF {
    let hex = color.to_hex();
    COLORREF((hex & 0xFF) << 16 | hex & 0xFF00 | hex >> 16)
}

fn delete(object: *mut std::ffi::c_void) {
    // SAFETY: only called for objects of ours that nothing uses any more.
    unsafe {
        let _ = DeleteObject(windows::Win32::Graphics::Gdi::HGDIOBJ(object));
    }
}

impl State {
    fn font(&mut self, size: f64, weight: Weight) -> HFONT {
        let key = ((size * self.scale).round() as i32, weight == Weight::Semibold);
        if let Some((_, font)) = self.fonts.iter().find(|(k, _)| *k == key) {
            return *font;
        }
        let weight = if key.1 { FW_SEMIBOLD } else { FW_NORMAL };
        // SAFETY: the name is a constant string. The font is deleted with the window.
        let font = unsafe {
            CreateFontW(
                -key.0,
                0,
                0,
                0,
                weight.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                u32::from(FF_DONTCARE.0),
                w!("Segoe UI"),
            )
        };
        self.fonts.push((key, font));
        font
    }

    fn brush(&mut self, color: Color) -> HBRUSH {
        let key = color.to_hex();
        if let Some((_, brush)) = self.brushes.iter().find(|(k, _)| *k == key) {
            return *brush;
        }
        // SAFETY: no pointers involved. The brush is deleted with the window or the theme.
        let brush = unsafe { CreateSolidBrush(color_ref(color)) };
        self.brushes.push((key, brush));
        brush
    }

    /// Paints part of the window: `area` in pixels.
    fn render(&mut self, area: RECT, paint: impl FnOnce(&mut Canvas, &Theme) -> Vec<TextRun>) -> Option<Bitmap> {
        let (w, h) = (win::width(&area).max(1) as usize, win::height(&area).max(1) as usize);
        let mut canvas = Canvas::new(w, h, self.scale);
        canvas.origin = (-f64::from(area.left), -f64::from(area.top));
        let texts = paint(&mut canvas, &self.theme);
        let mut bitmap = Bitmap::new(w, h).ok()?;
        bitmap.load(&canvas);
        for run in &texts {
            self.write(bitmap.dc, run, &area);
        }
        Some(bitmap)
    }

    fn write(&mut self, dc: HDC, run: &TextRun, area: &RECT) {
        let mut r = pixels(&run.rect, self.scale);
        (r.left, r.right) = (r.left - area.left, r.right - area.left);
        (r.top, r.bottom) = (r.top - area.top, r.bottom - area.top);
        let mut format: DRAW_TEXT_FORMAT = DT_NOPREFIX;
        format |= match run.align {
            Align::Left => DT_LEFT,
            Align::Center => DT_CENTER,
            Align::Right => DT_RIGHT,
        };
        format |= if run.is_wrapped { DT_WORDBREAK } else { DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS };
        let font = self.font(run.size, run.weight);
        let mut text: Vec<u16> = run.text.encode_utf16().collect();
        // SAFETY: the font stays selected only during the call; the text's length is passed along.
        unsafe {
            let previous = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, color_ref(run.color));
            DrawTextW(dc, &mut text, &mut r, format);
            SelectObject(dc, previous);
        }
    }

    /// Everything that isn't a control, including the frames of text fields.
    fn render_window(&mut self) -> Option<Bitmap> {
        // SAFETY: no pointers involved.
        let focused = unsafe { GetFocus() };
        let has_focus = |id: Option<Id>| {
            self.controls.iter().any(|c| Some(c.id) == id && c.window == focused)
        };
        let items: Vec<(Item, Interaction)> = self
            .items
            .iter()
            .filter(|i| i.id.is_none() || matches!(i.kind, Kind::Field { .. }))
            .map(|i| (i.clone(), Interaction { has_focus: has_focus(i.id), ..Default::default() }))
            .collect();
        let all = pixels(&rect(0.0, 0.0, WIDTH, HEIGHT), self.scale);
        self.render(all, |canvas, theme| {
            paint_background(canvas, theme);
            items.iter().flat_map(|(item, state)| paint_item(canvas, item, *state, theme)).collect()
        })
    }

    fn render_control(&mut self, window: HWND, state: Interaction) -> Option<Bitmap> {
        let control = self.controls.iter().find(|c| c.window == window)?;
        let (item, id) = (control.item.clone(), control.id);
        if !self.painted.contains(&id) {
            self.painted.push(id);
        }
        self.render(pixels(&item.rect, self.scale), |canvas, theme| {
            canvas.fill(Shape::Rounded(item.rect.grow(2.0), 0.0), surface(&item, theme));
            paint_item(canvas, &item, state, theme)
        })
    }
}

fn paint_window(window: HWND) {
    let mut paint = PAINTSTRUCT::default();
    // SAFETY: begin and end belong together.
    unsafe {
        let dc = BeginPaint(window, &mut paint);
        if let Some(Some(bitmap)) = with(State::render_window) {
            bitmap.copy_to(dc, 0, 0);
        }
        let _ = EndPaint(window, &paint);
    }
}

/// Whether the keyboard is in use, so that the focus has to be visible.
fn shows_focus(window: HWND) -> bool {
    // SAFETY: the control belongs to this thread.
    let state = unsafe { SendMessageW(window, WM_QUERYUISTATE, None, None) }.0 as u32;
    state & UISF_HIDEFOCUS == 0
}

fn paint_button(draw: &NMCUSTOMDRAW) -> LRESULT {
    if draw.dwDrawStage != CDDS_PREERASE && draw.dwDrawStage != CDDS_PREPAINT {
        return LRESULT(CDRF_DODEFAULT as isize);
    }
    let window = draw.hdr.hwndFrom;
    let is = |flag: u32| draw.uItemState.0 & flag != 0;
    let state = Interaction {
        is_hovered: is(CDIS_HOT.0),
        is_pressed: is(CDIS_SELECTED.0),
        has_focus: is(CDIS_FOCUS.0) && shows_focus(window),
    };
    let is_known = with(|s| s.controls.iter().any(|c| c.window == window)) == Some(true);
    match with(|s| s.render_control(window, state)) {
        Some(Some(bitmap)) => {
            bitmap.copy_to(draw.hdc, 0, 0);
            LRESULT(CDRF_SKIPDEFAULT as isize)
        }
        // Being set up right now; everything is painted again when that is done.
        _ if !is_known => LRESULT(CDRF_SKIPDEFAULT as isize),
        // Windows' own look is better than nothing.
        _ => LRESULT(CDRF_DODEFAULT as isize),
    }
}

fn paint_list_row(draw: &DRAWITEMSTRUCT) {
    let has_focus = draw.itemState.0 & ODS_FOCUS.0 != 0 && shows_focus(draw.hwndItem);
    let is_selected = draw.itemState.0 & ODS_SELECTED.0 != 0;
    let bitmap = with(|s| {
        let control = s.controls.iter().find(|c| c.window == draw.hwndItem)?;
        let row = control.rows.get(draw.itemID as usize)?.clone();
        let id = control.id;
        if !s.painted.contains(&id) {
            s.painted.push(id);
        }
        let list = pixels(&control.item.rect, s.scale);
        let r = draw.rcItem;
        let area = RECT {
            left: list.left + r.left,
            top: list.top + r.top,
            right: list.left + r.right,
            bottom: list.top + r.bottom,
        };
        let points = |v: i32| f64::from(v) / s.scale;
        let place = rect(points(area.left), points(area.top), points(win::width(&r)), points(win::height(&r)));
        s.render(area, |canvas, theme| paint_row(canvas, &row, place, is_selected, has_focus, theme))
    });
    if let Some(Some(bitmap)) = bitmap {
        bitmap.copy_to(draw.hDC, draw.rcItem.left, draw.rcItem.top);
    }
}

// MARK: Messages

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => paint_window(window),
        WM_ERASEBKGND => return LRESULT(1),
        WM_NOTIFY => {
            // SAFETY: for WM_NOTIFY, Windows passes a valid header, and with this code the longer structure.
            unsafe {
                if (*(lparam.0 as *const NMHDR)).code == NM_CUSTOMDRAW {
                    return paint_button(&*(lparam.0 as *const NMCUSTOMDRAW));
                }
            }
        }
        WM_DRAWITEM => {
            // SAFETY: for WM_DRAWITEM, Windows passes a valid structure.
            paint_list_row(unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) });
            return LRESULT(1);
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let colors = with(|s| {
                let back = if message == WM_CTLCOLOREDIT { s.theme.control } else { s.theme.card };
                (s.brush(back), color_ref(back), color_ref(s.theme.text))
            });
            if let Some((brush, back, text)) = colors {
                let dc = HDC(wparam.0 as *mut _);
                // SAFETY: the device context is valid during the message.
                unsafe {
                    SetBkColor(dc, back);
                    SetTextColor(dc, text);
                }
                return LRESULT(brush.0 as isize);
            }
        }
        WM_COMMAND => command((wparam.0 & 0xFFFF) as i32, (wparam.0 >> 16) as u32 & 0xFFFF),
        WM_VKEYTOITEM => {
            if (wparam.0 & 0xFFFF) as u16 == VK_DELETE.0 && control(Id::EntryList) == Some(HWND(lparam.0 as *mut _)) {
                report(Change::Press(Id::EntryRemove));
                return LRESULT(-2);
            }
            return LRESULT(-1);
        }
        WM_LBUTTONDOWN => {
            // The space around the text of a field belongs to the field.
            let (x, y) = (f64::from(lparam.0 as i16), f64::from((lparam.0 >> 16) as i16));
            let field = with(|s| {
                let p = voice_core::geometry::point(x / s.scale, y / s.scale);
                let is_hit = |c: &&Control| matches!(c.item.kind, Kind::Field { .. }) && c.item.rect.has(p);
                s.controls.iter().find(is_hit).map(|c| c.id)
            });
            if let Some(Some(id)) = field {
                focus(id);
            }
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // SAFETY: no pointers involved.
                let focused = unsafe { GetFocus() };
                with(|s| s.last_focus = s.controls.iter().find(|c| c.window == focused).map(|c| c.id));
            } else {
                report(Change::Activated);
                // Windows returns the focus to the window, not to the control that had it.
                if let Some(Some(id)) = with(|s| s.last_focus.take()) {
                    focus(id);
                }
                keep_focus(with(|s| s.view.page).unwrap_or_default());
            }
        }
        WM_DPICHANGED => {
            // SAFETY: for WM_DPICHANGED, Windows passes a suggested rectangle.
            unsafe { change_dpi(window, (wparam.0 & 0xFFFF) as u32, &*(lparam.0 as *const RECT)) };
        }
        WM_CLOSE => close(),
        WM_DESTROY => {
            if let Some(state) = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take())) {
                state.fonts.iter().for_each(|(_, f)| delete(f.0));
                state.brushes.iter().for_each(|(_, b)| delete(b.0));
                (state.report)(Change::Closed);
            }
        }
        // SAFETY: default handling of a message for this window.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

fn change_dpi(window: HWND, dpi: u32, suggested: &RECT) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the structure states its size and the window belongs to this thread.
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromRect(suggested, MONITOR_DEFAULTTONEAREST), &mut info);
        let (scale, w, h) = fit(&info.rcWork, dpi);
        let fonts = with(|s| {
            s.scale = scale;
            std::mem::take(&mut s.fonts)
        });
        let _ = SetWindowPos(window, None, suggested.left, suggested.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        // Text fields use their old font until this gives them a new one.
        sync();
        fonts.unwrap_or_default().iter().for_each(|(_, f)| delete(f.0));
    }
}

fn command(number: i32, code: u32) {
    let found = with(|s| {
        let control = s.controls.iter().find(|c| c.number == number)?;
        Some((control.id, control.window, control.item.rect, s.scale, s.window))
    });
    let Some(Some((id, control_window, area, scale, window))) = found else {
        // Enter and Esc arrive as the buttons "OK" and "Cancel".
        match number {
            n if n == IDOK.0 && control(Id::EntrySave).is_some() => save_entry(),
            n if n == IDCANCEL.0 => match control(Id::EntryCancel) {
                Some(_) => report(Change::Press(Id::EntryCancel)),
                None => close(),
            },
            _ => {}
        }
        return;
    };
    let selected = || {
        // SAFETY: the control belongs to this thread.
        usize::try_from(unsafe { SendMessageW(control_window, LB_GETCURSEL, None, None) }.0).ok()
    };
    match id {
        Id::EntryText | Id::EntryAliases => {
            if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                let r = pixels(&area.grow(3.0), scale);
                // SAFETY: the window belongs to this thread.
                unsafe {
                    let _ = InvalidateRect(Some(window), Some(&r), false);
                }
            }
        }
        Id::EntryList if code == LBN_SELCHANGE => {
            if let Some(i) = selected() {
                report(Change::SelectEntry(i));
            }
        }
        Id::EntryList if code == LBN_DBLCLK => report(Change::Press(Id::EntryEdit)),
        Id::MicrophoneList if code == LBN_SELCHANGE => {
            if let Some(i) = selected() {
                report(Change::SelectMicrophone(i));
            }
        }
        Id::EntryList | Id::MicrophoneList => {}
        _ if code != BN_CLICKED => {}
        Id::EntrySave => save_entry(),
        Id::Hotkey => choose_hotkey(window, &area, scale),
        _ => report(Change::Press(id)),
    }
}

fn save_entry() {
    let read = |id: Id| control(id).map(read_text).unwrap_or_default();
    report(Change::SaveEntry { text: read(Id::EntryText), aliases: read(Id::EntryAliases) });
}

fn choose_hotkey(window: HWND, button: &Rect, scale: f64) {
    let Some(current) = with(|s| s.view.settings.hotkey) else { return };
    let items: Vec<_> = Hotkey::ALL
        .iter()
        .enumerate()
        .map(|(i, h)| MenuItem::Choice(i + 1, h.title().into(), *h == current))
        .collect();
    let r = pixels(button, scale);
    let mut corner = POINT { x: r.left, y: r.bottom + 2 };
    // SAFETY: the window belongs to this thread.
    unsafe {
        let _ = ClientToScreen(window, &mut corner);
    }
    if let Some(choice) = choose(window, &items, Some(corner)) {
        report(Change::Hotkey(Hotkey::ALL[choice - 1]));
    }
}

// MARK: Self-test

/// The window as it looks right now, the controls that were painted by us so far, and all controls.
pub fn picture() -> Option<(Canvas, Vec<Id>, Vec<Id>)> {
    let window = window()?;
    let mut client = RECT::default();
    // SAFETY: the window belongs to this thread; the flag asks for the content including child windows.
    unsafe {
        let _ = GetClientRect(window, &mut client);
        let (w, h) = (win::width(&client).max(1) as usize, win::height(&client).max(1) as usize);
        let mut bitmap = Bitmap::new(w, h).ok()?;
        let flags = windows::Win32::Storage::Xps::PRINT_WINDOW_FLAGS(1 | 2); // client area, full content
        let _ = windows::Win32::Storage::Xps::PrintWindow(window, bitmap.dc, flags);
        let mut canvas = Canvas::new(w, h, f64::from(GetDpiForWindow(window)) / 96.0);
        for (pixel, source) in canvas.pixels.iter_mut().zip(bitmap.pixels().chunks_exact(4)) {
            *pixel = [source[0], source[1], source[2], 255];
        }
        with(|s| (canvas, s.painted.clone(), s.controls.iter().map(|c| c.id).collect()))
    }
}
