//! Facts about this computer and the few Windows settings 64Voice reads or changes.

use std::ffi::c_void;
use std::path::Path;

use voice_core::hotkey::Hotkey;
use voice_core::speech::cpu::{Core, encoder_threads};
use voice_core::ui::{Color, Theme};
use windows::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor, SYS_COLOR_INDEX};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GlobalMemoryStatusEx, MEMORYSTATUSEX, RelationProcessorCore,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling,
    SetProcessInformation,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_ACTION,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};

use crate::win::from_wide;

/// Threads for the speech model, from the real layout of the processor.
pub fn speech_threads() -> usize {
    encoder_threads(&cores())
}

fn cores() -> Vec<Core> {
    let mut length = 0u32;
    // SAFETY: the first call only reports the size; the second fills a buffer of that size. The entries have
    // varying lengths, so they are walked by the size each one states, and never past the end.
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut length);
        let mut buffer = vec![0u64; (length as usize).div_ceil(8)];
        let start = buffer.as_mut_ptr().cast::<u8>();
        if GetLogicalProcessorInformationEx(RelationProcessorCore, Some(start.cast()), &mut length).is_err() {
            return Vec::new();
        }
        let mut cores = Vec::new();
        let mut at = 0;
        while at + 8 <= length as usize {
            let entry = &*start.add(at).cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
            let core = &entry.Anonymous.Processor;
            cores.push(Core { efficiency: core.EfficiencyClass });
            at += (entry.Size as usize).max(8);
        }
        cores
    }
}

/// Installed memory in bytes.
pub fn total_memory() -> u64 {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure states its size.
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut status);
    }
    status.ullTotalPhys
}

/// Highest working set of this process so far.
pub fn peak_memory() -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: the buffer has the size that is passed along.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.as_bool().then_some(counters.PeakWorkingSetSize as u64)
}

/// During a dictation, asks Windows not to move the process to slow cores just because it has no window.
pub fn set_hurry(is_on: bool) {
    const BOTH: u32 =
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
    // Windows 10 refuses the whole call if it doesn't know one of the flags.
    for mask in [BOTH, PROCESS_POWER_THROTTLING_EXECUTION_SPEED] {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            // Controlling a feature with its state bit off means "never throttle"; no control leaves it to Windows.
            ControlMask: if is_on { mask } else { 0 },
            StateMask: 0,
        };
        let (data, size) = ((&raw const state).cast(), size_of_val(&state) as u32);
        // SAFETY: the pointer and size describe `state`.
        if unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, data, size) }.is_ok() {
            break;
        }
    }
}

fn read_text(root: HKEY, key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: the buffer and its size in bytes belong together.
    let result = unsafe {
        RegGetValueW(root, key, name, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut size))
    };
    result.is_ok().then(|| from_wide(&buffer))
}

fn read_number(root: HKEY, key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4u32);
    // SAFETY: the buffer and its size in bytes belong together.
    let result = unsafe {
        RegGetValueW(root, key, name, RRF_RT_REG_DWORD, None, Some((&raw mut value).cast()), Some(&mut size))
    };
    result.is_ok().then_some(value)
}

/// Whether microphone access is turned off in Windows' privacy settings, for the whole computer, for this
/// user, or for desktop apps.
pub fn is_microphone_blocked() -> bool {
    const ALL: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone");
    const DESKTOP: PCWSTR =
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone\\NonPackaged");
    [(HKEY_LOCAL_MACHINE, ALL), (HKEY_CURRENT_USER, ALL), (HKEY_CURRENT_USER, DESKTOP)]
        .into_iter()
        .any(|(root, key)| read_text(root, key, w!("Value")).is_some_and(|v| v.eq_ignore_ascii_case("deny")))
}

pub fn open_microphone_privacy() {
    open(&HSTRING::from("ms-settings:privacy-microphone"));
}

fn open(target: &HSTRING) {
    // SAFETY: the strings outlive the call.
    unsafe { ShellExecuteW(None, w!("open"), target, None, None, SW_SHOWNORMAL) };
}

/// Opens Explorer with the file selected, or its folder if the file doesn't exist yet.
pub fn show_in_explorer(file: &Path) {
    if file.exists() {
        // The path can't contain quotes, so this can't break out of them.
        let arguments = HSTRING::from(format!("/select,\"{}\"", file.display()));
        // SAFETY: the strings outlive the call.
        unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &arguments, None, SW_SHOWNORMAL) };
    } else if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
        open(&HSTRING::from(folder.as_os_str()));
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("64Voice");

/// The command Windows runs at sign-in.
fn run_command() -> Option<String> {
    std::env::current_exe().ok().map(|exe| format!("\"{}\" --background", exe.display()))
}

pub fn starts_with_windows() -> bool {
    read_text(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME).is_some()
}

pub fn set_starts_with_windows(is_on: bool) {
    // SAFETY: the data pointer and its size in bytes, including the NUL, belong together.
    unsafe {
        if !is_on {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
        } else if let Some(command) = run_command() {
            let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
            let size = size_of_val(&*wide) as u32;
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0, Some(wide.as_ptr().cast()), size);
        }
    }
}

/// After the program was moved, the entry would start nothing.
pub fn repair_start_with_windows() {
    if starts_with_windows() && read_text(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME) != run_command() {
        set_starts_with_windows(true);
    }
}

fn parameter(action: SYSTEM_PARAMETERS_INFO_ACTION, size: u32, target: *mut c_void) -> bool {
    // SAFETY: callers pass a buffer that fits the action.
    unsafe { SystemParametersInfoW(action, size, Some(target), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.is_ok()
}

/// "Animation effects" are turned off in Windows.
pub fn prefers_reduced_motion() -> bool {
    let mut animates = BOOL(1);
    parameter(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animates).cast());
    !animates.as_bool()
}

pub fn theme() -> Theme {
    let size = size_of::<HIGHCONTRASTW>() as u32;
    let mut contrast = HIGHCONTRASTW { cbSize: size, ..Default::default() };
    if parameter(SPI_GETHIGHCONTRAST, size, (&raw mut contrast).cast()) && contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
        let color = |index: SYS_COLOR_INDEX| {
            // SAFETY: no pointers involved.
            let c = unsafe { GetSysColor(index) };
            Color::hex((c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF)
        };
        return Theme::high_contrast(
            color(COLOR_WINDOW),
            color(COLOR_WINDOWTEXT),
            color(COLOR_HIGHLIGHT),
            color(COLOR_HIGHLIGHTTEXT),
        );
    }
    match read_number(HKEY_CURRENT_USER, PERSONALIZE, w!("AppsUseLightTheme")) {
        Some(0) => Theme::DARK,
        _ => Theme::LIGHT,
    }
}

const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

/// The taskbar has a light/dark setting of its own.
pub fn is_taskbar_dark() -> bool {
    read_number(HKEY_CURRENT_USER, PERSONALIZE, w!("SystemUsesLightTheme")) != Some(1)
}

/// The key to start with. On Korean keyboards Right Alt and Right Ctrl switch between Hangul and Latin or
/// Hanja and are typed all the time.
pub fn default_hotkey() -> Hotkey {
    const KOREAN: usize = 0x12;
    // SAFETY: no pointers involved.
    let layout = unsafe { GetKeyboardLayout(0) }.0 as usize;
    if layout & 0x3FF == KOREAN { Hotkey::F9 } else { Hotkey::default() }
}
