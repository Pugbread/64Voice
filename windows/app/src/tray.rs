//! The icon in the notification area and its menu.

use voice_core::ui::{Canvas, Color, icon};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_NONE, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, HICON, HMENU, ICONINFO,
    MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_NULL,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
use windows::core::HSTRING;

use crate::win::{self, copy_wide};

/// Sent by the icon to its window.
pub const TRAY_MESSAGE: u32 = WM_APP + 10;

pub struct Tray {
    window: HWND,
    icon: Option<HICON>,
    tooltip: String,
    look: Option<(bool, bool)>,
}

impl Tray {
    pub fn new(window: HWND) -> Self {
        Self { window, icon: None, tooltip: String::new(), look: None }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: TRAY_MESSAGE,
            hIcon: self.icon.unwrap_or_default(),
            ..Default::default()
        };
        copy_wide(&self.tooltip, &mut data.szTip);
        data
    }

    pub fn has_icon(&self) -> bool {
        self.icon.is_some()
    }

    /// Adds the icon. Also needed again after Explorer was restarted. Returns false if there is no taskbar.
    pub fn add(&self) -> bool {
        let mut data = self.data();
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // SAFETY: the structure states its size.
        unsafe {
            let is_there =
                Shell_NotifyIconW(NIM_ADD, &data).as_bool() || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool();
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            is_there
        }
    }

    pub fn update(&mut self, tooltip: &str, needs_attention: bool, is_dark: bool) {
        if self.look != Some((needs_attention, is_dark)) {
            self.look = Some((needs_attention, is_dark));
            let old = std::mem::replace(&mut self.icon, make_icon(needs_attention, is_dark));
            destroy(old);
        } else if self.tooltip == tooltip {
            return;
        }
        tooltip.clone_into(&mut self.tooltip);
        // SAFETY: the structure states its size.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data());
        }
    }

    /// Shows a short notification, for when there is no notch to say it with.
    pub fn notify(&self, title: &str, text: &str) {
        let mut data = self.data();
        data.uFlags |= NIF_INFO;
        data.dwInfoFlags = NIIF_NONE;
        copy_wide(title, &mut data.szInfoTitle);
        copy_wide(text, &mut data.szInfo);
        // SAFETY: the structure states its size.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: the structure states its size.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
        }
        destroy(self.icon.take());
    }
}

fn destroy(icon: Option<HICON>) {
    if let Some(icon) = icon {
        // SAFETY: made by `make_icon` and not used any more.
        unsafe {
            let _ = DestroyIcon(icon);
        }
    }
}

/// White on a dark taskbar, black on a light one.
fn make_icon(needs_attention: bool, is_dark: bool) -> Option<HICON> {
    // SAFETY: no pointers involved.
    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }.clamp(16, 64) as usize;
    let color = if is_dark { Color::gray(1.0) } else { Color::gray(0.1) };
    icon_from(&icon::tray(size, color, needs_attention.then_some(Color::hex(0xF5_9E_0B))))
}

fn icon_from(canvas: &Canvas) -> Option<HICON> {
    let (w, h) = (canvas.width as i32, canvas.height as i32);
    // Icons want colours that aren't multiplied by alpha.
    let full = |c: u8, a: u8| (u32::from(c) * 255 / u32::from(a.max(1))).min(255) as u8;
    let pixels: Vec<u8> =
        canvas.pixels.iter().flat_map(|&[b, g, r, a]| [full(b, a), full(g, a), full(r, a), a]).collect();
    let mask = vec![0u8; canvas.width.div_ceil(16) * 2 * canvas.height];
    // SAFETY: both bitmaps are copied from buffers of the stated size, and the icon copies them again.
    unsafe {
        let color = CreateBitmap(w, h, 1, 32, Some(pixels.as_ptr().cast()));
        let mask = CreateBitmap(w, h, 1, 1, Some(mask.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: color, ..Default::default() });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

/// One line of a menu.
pub enum MenuItem {
    /// Number, title, check mark.
    Choice(usize, String, bool),
    /// Grey, only to be read.
    Label(String),
    Separator,
    Menu(String, Vec<MenuItem>),
}

fn build(items: &[MenuItem]) -> Option<HMENU> {
    // SAFETY: strings outlive the calls; submenus belong to their parent once they are attached.
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for item in items {
            let _ = match item {
                MenuItem::Choice(id, title, is_checked) => {
                    let flags = if *is_checked { MF_STRING | MF_CHECKED } else { MF_STRING };
                    AppendMenuW(menu, flags, *id, &escaped(title))
                }
                MenuItem::Label(title) => AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &escaped(title)),
                MenuItem::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, None),
                MenuItem::Menu(title, items) => match build(items) {
                    Some(sub) => AppendMenuW(menu, MF_POPUP, sub.0 as usize, &escaped(title)),
                    None => Ok(()),
                },
            };
        }
        Some(menu)
    }
}

/// In menus "&" underlines the next letter.
fn escaped(title: &str) -> HSTRING {
    title.replace('&', "&&").into()
}

/// Shows a menu and waits for a choice. Messages keep being handled meanwhile, so nothing may be borrowed.
/// `at` is a screen position; without one, the menu opens above the cursor.
pub fn choose(window: HWND, items: &[MenuItem], at: Option<POINT>) -> Option<usize> {
    let menu = build(items)?;
    // SAFETY: the menu is destroyed after use.
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let flags = if at.is_some() { TPM_RETURNCMD } else { TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN };
        let p = at.unwrap_or(p);
        // Without this, a menu of a window in the background doesn't close when the user clicks elsewhere.
        let _ = SetForegroundWindow(window);
        let choice = TrackPopupMenuEx(menu, flags.0, p.x, p.y, window, None);
        win::post(window.0 as isize, WM_NULL, 0);
        let _ = DestroyMenu(menu);
        (choice.0 > 0).then_some(choice.0 as usize)
    }
}
