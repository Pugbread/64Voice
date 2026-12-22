//! 64Voice for Windows. Everything in this crate is specific to Windows; the logic lives in `voice-core`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod bitmap;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod command_line;
#[cfg(windows)]
mod download;
#[cfg(windows)]
mod hook;
#[cfg(windows)]
mod insert;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod self_test;
#[cfg(windows)]
mod settings_window;
#[cfg(windows)]
mod sound;
#[cfg(windows)]
mod system;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    command_line::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This is the Windows app. On other systems, use voice-dev.");
}
