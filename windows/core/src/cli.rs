//! `--transcribe`: runs WAV files through the same pipeline as a dictation and prints the text and the cost.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::audio::wav;
use crate::dictionary::Dictionary;
use crate::speech::bias::BiasStrength;
use crate::speech::decoder::BeamConfig;
use crate::speech::mel::SAMPLE_RATE;
use crate::speech::{Cancel, Dictation, Load, Recognizer, Vocabulary};

pub const USAGE: &str = "\
--transcribe FILE.wav...    print name, milliseconds and text for each file, separated by tabs
    --dictionary PATH       use the words in this dictionary.json
    --models FOLDER         folder with the speech model
    --runtime LIBRARY       path of the ONNX Runtime library
    --threads N             encoder threads
    --low-memory            leave the weights in the file cache, as on machines with little memory
    --live                  feed the audio in pieces, as during a real dictation
    --beam W,MARGIN,SPREAD,FAVOURED  decoder settings (for tuning)
    --bias REWARD,PER_CHAR,MAX       dictionary strength (for tuning)";

/// Where things are when the command line doesn't say.
pub struct Defaults {
    pub load: Load,
    /// Peak memory of this process in bytes, where the platform can tell.
    pub peak_memory: fn() -> Option<u64>,
}

struct Options {
    files: Vec<PathBuf>,
    dictionary: Option<PathBuf>,
    load: Load,
    live: bool,
    beam: BeamConfig,
    bias: BiasStrength,
}

fn parse(args: &[String], defaults: &Defaults) -> Result<Options, String> {
    let mut o = Options {
        files: Vec::new(),
        dictionary: None,
        load: defaults.load.clone(),
        live: false,
        beam: BeamConfig::default(),
        bias: BiasStrength::default(),
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{arg} needs a value"));
        let numbers = |text: String, count: usize| -> Result<Vec<f32>, String> {
            let parsed: Option<Vec<f32>> = text.split(',').map(|n| n.trim().parse().ok()).collect();
            parsed.filter(|n| n.len() == count).ok_or(format!("{arg} needs {count} numbers"))
        };
        match arg.as_str() {
            "--dictionary" => o.dictionary = Some(value()?.into()),
            "--models" => o.load.models = value()?.into(),
            "--runtime" => o.load.library = value()?.into(),
            "--threads" => {
                o.load.threads = value()?.parse().ok().filter(|&n| n > 0).ok_or("--threads needs a positive number")?;
            }
            "--low-memory" => o.load.repack = false,
            "--live" => o.live = true,
            "--beam" => {
                let n = numbers(value()?, 4)?;
                o.beam = BeamConfig { width: n[0] as usize, margin: n[1], spread: n[2], favoured_floor: n[3] };
            }
            "--bias" => {
                let n = numbers(value()?, 3)?;
                o.bias = BiasStrength { reward: n[0], per_char: n[1], max: n[2] };
            }
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}\n{USAGE}")),
            file => o.files.push(file.into()),
        }
    }
    if o.files.is_empty() { Err(format!("no files given\n{USAGE}")) } else { Ok(o) }
}

/// Runs the command; results go to `print`, one line per file, and the measurements to `note`.
pub fn transcribe(
    args: &[String],
    defaults: &Defaults,
    print: &mut dyn FnMut(&str),
    note: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let options = parse(args, defaults)?;
    let started = Instant::now();
    let mut recognizer = Recognizer::load(&options.load).map_err(|e| e.to_string())?;
    recognizer.beam = options.beam;
    note(&format!("model loaded in {:.2} s, {} threads", started.elapsed().as_secs_f64(), options.load.threads));

    let dictionary = options.dictionary.as_ref().map(Dictionary::open);
    if let Some(problem) = dictionary.as_ref().and_then(Dictionary::problem) {
        return Err(problem.to_string());
    }
    let words = dictionary.as_ref().and_then(|d| d.vocabulary(options.bias));

    let (mut audio_seconds, mut busy) = (0.0, Duration::ZERO);
    for file in &options.files {
        let audio = read(file)?;
        let started = Instant::now();
        let text = if options.live {
            let (text, last) = live(&mut recognizer, &audio, words.as_ref()).map_err(|e| e.to_string())?;
            note(&format!("{:.3} s from the end of the recording to the text", last.as_secs_f64()));
            text
        } else {
            recognizer.transcribe(&audio, words.as_ref(), &Cancel::default()).map_err(|e| e.to_string())?
        };
        let took = started.elapsed();
        busy += took;
        audio_seconds += audio.len() as f64 / SAMPLE_RATE as f64;
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        print(&format!("{name}\t{}\t{}", took.as_millis(), text));
    }
    note(&format!(
        "{audio_seconds:.1} s of audio in {:.2} s, real-time factor {:.3}",
        busy.as_secs_f64(),
        busy.as_secs_f64() / audio_seconds.max(1e-9)
    ));
    if let Some(bytes) = (defaults.peak_memory)() {
        note(&format!("peak memory {} MB", bytes / 1_000_000));
    }
    Ok(())
}

fn read(file: &Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    wav::read(&bytes).map_err(|e| format!("{}: {e}", file.display()))
}

/// Previews every 0.7 s of audio like the app does, then finishes. Returns how long finishing took.
fn live(
    recognizer: &mut Recognizer,
    audio: &[f32],
    words: Option<&Vocabulary>,
) -> Result<(String, Duration), crate::speech::SpeechError> {
    let mut dictation = Dictation::default();
    let cancel = Cancel::default();
    let step = SAMPLE_RATE * 7 / 10;
    for end in (step..audio.len()).step_by(step) {
        recognizer.preview(&mut dictation, &audio[..end], words, &cancel)?;
    }
    let released = Instant::now();
    let text = recognizer.finish(&mut dictation, audio, words, &cancel)?;
    Ok((text, released.elapsed()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Defaults {
        let load = Load { models: "m".into(), library: "r".into(), threads: 4, repack: true };
        Defaults { load, peak_memory: || None }
    }

    #[test]
    fn reads_options() {
        let args = ["a.wav", "--threads", "2", "--live", "--bias", "1,2,3", "b.wav"].map(String::from);
        let o = parse(&args, &defaults()).unwrap();
        assert_eq!((o.files.len(), o.load.threads, o.live, o.bias.max), (2, 2, true, 3.0));
        for bad in [&["--threads", "0", "a"][..], &["--beam", "1,2"], &["--what"], &["a", "--models"], &[]] {
            let args: Vec<String> = bad.iter().map(|s| (*s).to_owned()).collect();
            assert!(parse(&args, &defaults()).is_err(), "{bad:?}");
        }
    }
}
