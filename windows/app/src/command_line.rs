//! What happens when the program starts: usually the app, or one of the commands for testing.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::io::IntoRawHandle;
use std::path::Path;
use std::process::ExitCode;

use voice_core::cli;
use voice_core::models::Model;
use voice_core::models::download::is_installed;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, MB_ICONERROR, MB_OK, MESSAGEBOX_STYLE,
    MessageBoxW, PostMessageW,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::app::{self, MAIN_CLASS, SHOW_SETTINGS};
use crate::win::{self, Owned};
use crate::{download, self_test, system};

const USAGE: &str = "\
64Voice                     start, or open the settings if it is already running
--background                start without a window
--download-model            fetch the speech model now
--self-test [FOLDER]        check that everything 64Voice needs from Windows works; pictures go to FOLDER";

pub fn run() -> ExitCode {
    // SAFETY: also set in the manifest, in which case this fails without consequences.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map(String::as_str);
    if !matches!(command, None | Some("--background")) {
        attach_console();
    }
    let result = match command {
        None | Some("--background") => return start(command.is_some()),
        Some("--transcribe") => transcribe(&args[1..]),
        Some("--download-model") => download_model(),
        Some("--self-test") => self_test::run(args.get(1).map(Path::new)),
        Some("--version") => {
            println!("64Voice {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(_) => Err(format!("{USAGE}\n{}", cli::USAGE)),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn start(in_background: bool) -> ExitCode {
    // SAFETY: the name is a constant string. The mutex goes away with the process.
    let (mutex, is_running) = unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\64Voice")).map(Owned);
        (mutex, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if is_running {
        if !in_background {
            show_running_copy();
        }
        return ExitCode::SUCCESS;
    }
    log_panics();
    let result = app::run(in_background);
    drop(mutex);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            show_error(&format!("64Voice couldn't start.\n\n{e}"));
            ExitCode::FAILURE
        }
    }
}

fn show_running_copy() {
    // SAFETY: only constant strings and handles are passed on.
    unsafe {
        let Ok(window) = FindWindowW(MAIN_CLASS, PCWSTR::null()) else { return };
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        // Lets the running copy bring its window to the front.
        let _ = AllowSetForegroundWindow(process);
        let _ = PostMessageW(Some(window), SHOW_SETTINGS, Default::default(), Default::default());
    }
}

fn show_error(text: &str) {
    let style: MESSAGEBOX_STYLE = MB_OK | MB_ICONERROR;
    // SAFETY: the strings outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("64Voice"), style) };
}

/// A bug in any thread would leave the app half dead and silent. Better to say so and stop.
fn log_panics() {
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(ToString::to_string).unwrap_or_default();
        let message = info.payload_as_str().unwrap_or("unknown");
        let path = win::local_folder().join("errors.log");
        let _ = path.parent().map(std::fs::create_dir_all);
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(file, "64Voice {} at {place}: {message}", env!("CARGO_PKG_VERSION"));
        }
        show_error(&format!("64Voice ran into a problem and has to close.\n\nDetails are in {}.", path.display()));
        std::process::exit(1);
    }));
}

/// The app has no console of its own. When started from one, use that for output, unless it is redirected.
fn attach_console() {
    // SAFETY: handles stay open for the rest of the process.
    unsafe {
        let is_open = |id| GetStdHandle(id).is_ok_and(|h: HANDLE| !h.is_invalid());
        let redirected = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(is_open);
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        for (id, is_redirected) in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].into_iter().zip(redirected) {
            if !is_redirected && let Ok(console) = OpenOptions::new().write(true).open("CONOUT$") {
                let _ = SetStdHandle(id, HANDLE(console.into_raw_handle()));
            }
        }
    }
}

fn transcribe(args: &[String]) -> Result<(), String> {
    let defaults = cli::Defaults { load: app::load_options(Model::default()), peak_memory: system::peak_memory };
    cli::transcribe(args, &defaults, &mut |line| println!("{line}"), &mut |line| eprintln!("{line}"))
}

fn download_model() -> Result<(), String> {
    let model = Model::default();
    let folder = app::models_folder(model);
    if !is_installed(model, &folder) {
        let mut last = u64::MAX;
        download::install(model, &folder, &mut |p| {
            let percent = p.done * 100 / p.total.max(1);
            if percent / 5 != last {
                last = percent / 5;
                println!("{percent} % of {} MB", p.total / 1_000_000);
            }
        })
        .map_err(|e| e.to_string())?;
    }
    println!("{}", folder.display());
    Ok(())
}
