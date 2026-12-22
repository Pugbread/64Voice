//! Developer command line for machines without Windows. The Windows app accepts `--transcribe` as well.

#[path = "../../dev/previews.rs"]
mod previews;

use std::path::PathBuf;
use std::process::ExitCode;

use voice_core::cli;
use voice_core::speech::Load;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let from_env = |name: &str| PathBuf::from(std::env::var_os(name).unwrap_or_default());
    let result = match args.first().map(String::as_str) {
        Some("--transcribe") => {
            let load = Load {
                models: from_env("SFV_MODELS"),
                library: from_env("ORT_DYLIB_PATH"),
                threads: std::thread::available_parallelism().map_or(2, |n| n.get().min(4)),
                repack: true,
            };
            let defaults = cli::Defaults { load, peak_memory: || None };
            cli::transcribe(&args[1..], &defaults, &mut |line| println!("{line}"), &mut |line| eprintln!("{line}"))
        }
        Some("--render") => match args.get(1) {
            Some(folder) => previews::render(&PathBuf::from(folder)),
            None => Err("--render needs a folder".into()),
        },
        Some("--icon") => match args.get(1) {
            Some(file) => std::fs::write(file, voice_core::ui::icon::ico()).map_err(|e| e.to_string()),
            None => Err("--icon needs a file".into()),
        },
        _ => Err(format!(
            "{}\n--render FOLDER             pictures of the notch, the icons and the settings window\n\
             --icon FILE.ico             write the program icon",
            cli::USAGE
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
