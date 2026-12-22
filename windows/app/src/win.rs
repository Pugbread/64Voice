//! Small helpers around the Windows API.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{COINIT, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, HWND_MESSAGE, IDC_ARROW, LoadCursorW, PostMessageW, RegisterClassExW, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WNDCLASSEXW,
};
use windows::core::{GUID, HSTRING, PCWSTR, Result, w};

pub type WindowProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

pub fn instance() -> HINSTANCE {
    // SAFETY: asks for the running program itself, which always exists.
    unsafe { GetModuleHandleW(None) }.unwrap_or_default().into()
}

/// Text up to the first NUL.
pub fn from_wide(text: &[u16]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

/// Copies `text` into a fixed buffer, cut to fit and NUL-terminated.
pub fn copy_wide(text: &str, buffer: &mut [u16]) {
    let room = buffer.len() - 1;
    let units: Vec<u16> = text.encode_utf16().take(room).collect();
    buffer[..units.len()].copy_from_slice(&units);
    buffer[units.len()] = 0;
}

/// Registers a window class once; doing it again is harmless.
pub fn register_class(name: PCWSTR, procedure: WindowProc) {
    // SAFETY: the structure is complete and the procedure is a plain function that lives forever.
    unsafe {
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: name,
            ..Default::default()
        });
    }
}

/// A window that is never shown and only receives messages sent to it.
pub fn message_window(class: PCWSTR, procedure: WindowProc) -> Result<HWND> {
    register_class(class, procedure);
    // SAFETY: the class was just registered.
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance()),
            None,
        )
    }
}

/// Closes the handle when dropped.
pub struct Owned(pub HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: this is the only owner.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// An auto-reset event.
pub struct Signal(Owned);

// SAFETY: event handles may be used from any thread.
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    pub fn new() -> Result<Self> {
        // SAFETY: no pointers involved.
        unsafe { CreateEventW(None, false, false, None) }.map(|h| Self(Owned(h)))
    }

    pub fn set(&self) {
        // SAFETY: the handle is open as long as `self` exists.
        unsafe {
            let _ = SetEvent(self.0.0);
        }
    }

    pub fn handle(&self) -> HANDLE {
        self.0.0
    }
}

/// COM on the current thread, until dropped.
pub struct Com;

impl Com {
    pub fn start(mode: COINIT) -> Self {
        // SAFETY: balanced by `drop`; the guard stays on this thread because every user keeps it in a local.
        unsafe {
            let _ = CoInitializeEx(None, mode);
        }
        Self
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: see `start`.
        unsafe { CoUninitialize() };
    }
}

/// Sends messages to a window's thread: the value goes through a channel, the window is woken with `WM_APP`.
pub struct Outlet<T> {
    sender: Sender<T>,
    window: isize,
}

impl<T> Clone for Outlet<T> {
    fn clone(&self) -> Self {
        Self { sender: self.sender.clone(), window: self.window }
    }
}

impl<T> Outlet<T> {
    pub fn new(sender: Sender<T>, window: HWND) -> Self {
        Self { sender, window: window.0 as isize }
    }

    pub fn send(&self, message: T) {
        if self.sender.send(message).is_ok() {
            post(self.window, WM_APP, 0);
        }
    }
}

/// Posts to a window that may belong to another thread. A window that is gone is ignored.
pub fn post(window: isize, message: u32, value: usize) {
    // SAFETY: posting to a stale handle fails without side effects.
    unsafe {
        let _ = PostMessageW(Some(HWND(window as *mut c_void)), message, WPARAM(value), LPARAM(0));
    }
}

fn known_folder(id: &GUID) -> PathBuf {
    // SAFETY: the returned string is copied and then freed as documented.
    unsafe {
        let Ok(path) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) else { return PathBuf::new() };
        let text = path.to_string().unwrap_or_default();
        CoTaskMemFree(Some(path.0.cast()));
        text.into()
    }
}

/// `%APPDATA%\64Voice`: settings and dictionary.
pub fn roaming_folder() -> PathBuf {
    known_folder(&FOLDERID_RoamingAppData).join("64Voice")
}

/// `%LOCALAPPDATA%\64Voice`: speech models.
pub fn local_folder() -> PathBuf {
    known_folder(&FOLDERID_LocalAppData).join("64Voice")
}

pub fn hstring(path: &std::path::Path) -> HSTRING {
    HSTRING::from(path.as_os_str())
}

pub fn width(r: &RECT) -> i32 {
    r.right - r.left
}

pub fn height(r: &RECT) -> i32 {
    r.bottom - r.top
}
