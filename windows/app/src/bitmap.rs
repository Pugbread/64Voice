//! A bitmap that both our own painter and Windows' text drawing can write to.

use std::ptr;

use voice_core::ui::Canvas;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SRCCOPY, SelectObject,
};
use windows::core::{Error, Result};

pub struct Bitmap {
    pub dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    pub width: usize,
    pub height: usize,
}

impl Bitmap {
    pub fn new(width: usize, height: usize) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width.max(1) as i32,
                biHeight: -(height.max(1) as i32), // top row first
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        // SAFETY: `info` is complete. Everything created here is released in `drop` or on failure.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(Error::from_thread());
            }
            match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => {
                    let previous = SelectObject(dc, bitmap.into());
                    Ok(Self { dc, bitmap, previous, bits: bits.cast(), width: width.max(1), height: height.max(1) })
                }
                other => {
                    let _ = DeleteDC(dc);
                    Err(other.err().unwrap_or_else(Error::from_thread))
                }
            }
        }
    }

    /// Four bytes per pixel: blue, green, red, alpha.
    pub fn pixels(&mut self) -> &mut [u8] {
        // SAFETY: the bitmap has exactly this size and lives as long as `self`. GDI may still be drawing into
        // it, which the flush waits for.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.width * self.height * 4)
        }
    }

    /// Takes over a canvas of the same size.
    pub fn load(&mut self, canvas: &Canvas) {
        let source = canvas.bytes();
        let target = self.pixels();
        let size = source.len().min(target.len());
        target[..size].copy_from_slice(&source[..size]);
    }

    /// Copies from the screen or from a window, whose coordinates `x` and `y` are.
    pub fn capture(&mut self, source: HDC, x: i32, y: i32) -> Result<()> {
        // SAFETY: both device contexts are valid.
        unsafe { BitBlt(self.dc, 0, 0, self.width as i32, self.height as i32, Some(source), x, y, SRCCOPY) }
    }

    pub fn copy_to(&self, target: HDC, x: i32, y: i32) {
        // SAFETY: both device contexts are valid.
        unsafe {
            let _ = BitBlt(target, x, y, self.width as i32, self.height as i32, Some(self.dc), 0, 0, SRCCOPY);
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: these are the only references to the objects.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The device context of a window, or of the whole screen.
pub struct WindowDc(pub HDC, Option<HWND>);

impl WindowDc {
    pub fn new(window: Option<HWND>) -> Self {
        // SAFETY: released in `drop` on the same thread.
        Self(unsafe { windows::Win32::Graphics::Gdi::GetDC(window) }, window)
    }
}

impl Drop for WindowDc {
    fn drop(&mut self) {
        // SAFETY: see `new`.
        unsafe { windows::Win32::Graphics::Gdi::ReleaseDC(self.1, self.0) };
    }
}
