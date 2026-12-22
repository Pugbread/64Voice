//! The three ONNX networks of a Parakeet TDT model and the glue around them.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use ort::environment::Environment;
use ort::memory::{AllocationDevice, AllocatorType, MemoryInfo, MemoryType};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{NoSelectedOutputs, RunOptions, Session};
use ort::value::TensorRef;

use super::decoder::Transducer;
use super::mel::{BANDS, Features};
use super::vocab::Vocab;
use super::weights;

pub const ENCODER_FILE: &str = "encoder.int8.onnx";
pub const DECODER_FILE: &str = "decoder.int8.onnx";
pub const JOINER_FILE: &str = "joiner.int8.onnx";
pub const TOKENS_FILE: &str = "tokens.txt";

/// Feature frames per encoder frame; one encoder frame is 80 ms.
pub const SUBSAMPLING: usize = 8;
const PREDICTION_LAYERS: usize = 2;
const PREDICTION_SIZE: usize = 640;

#[derive(Debug)]
pub enum SpeechError {
    /// The recording was cancelled while it was being transcribed.
    Cancelled,
    /// ONNX Runtime itself could not be loaded; the installation is damaged.
    Runtime(String),
    /// A model file is missing, damaged or of an unexpected shape.
    Model(String),
    /// Inference failed, usually because memory ran out.
    Inference(String),
}

impl fmt::Display for SpeechError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "Cancelled"),
            Self::Runtime(e) => write!(f, "The speech engine couldn't start. Reinstall 64Voice. ({e})"),
            Self::Model(e) => write!(f, "The speech model couldn't be loaded. ({e})"),
            Self::Inference(e) => write!(f, "Transcription failed. ({e})"),
        }
    }
}

impl std::error::Error for SpeechError {}

fn inference(e: ort::Error) -> SpeechError {
    SpeechError::Inference(e.to_string())
}

/// Stops a transcription from another thread, even in the middle of the encoder.
#[derive(Clone, Default)]
pub struct Cancel(Arc<CancelInner>);

#[derive(Default)]
struct CancelInner {
    set: AtomicBool,
    running: Mutex<Option<Arc<RunOptions>>>,
}

impl Cancel {
    pub fn cancel(&self) {
        self.0.set.store(true, Ordering::Release);
        if let Some(run) = self.0.running.lock().unwrap().as_ref() {
            let _ = run.terminate();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.set.load(Ordering::Acquire)
    }

    fn begin(&self) -> Result<Arc<RunOptions>, SpeechError> {
        let options: Arc<RunOptions<NoSelectedOutputs>> = Arc::new(RunOptions::new().map_err(inference)?);
        *self.0.running.lock().unwrap() = Some(options.clone());
        // `cancel` may have come between the caller's last check and the line above.
        if self.is_cancelled() { Err(SpeechError::Cancelled) } else { Ok(options) }
    }

    fn end(&self) {
        *self.0.running.lock().unwrap() = None;
    }
}

/// Loads ONNX Runtime from an explicit path, once per process.
///
/// The path is always absolute: Windows ships its own, older `onnxruntime.dll` in System32, and picking
/// that one up by accident would fail in confusing ways.
fn environment(library: &Path) -> Result<&'static Environment, SpeechError> {
    static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();
    let environment = ENVIRONMENT.get_or_init(|| {
        let library: PathBuf = library.canonicalize().map_err(|e| format!("{}: {e}", library.display()))?;
        ort::init_from(&library)
            .map_err(|e| e.to_string())?
            .with_name("64Voice")
            // The bundled build has no telemetry client. This keeps it off should that ever change.
            .with_telemetry(false)
            .build()
            .map_err(|e| e.to_string())
    });
    environment.as_ref().map_err(|e| SpeechError::Runtime(e.clone()))
}

/// Whether ONNX Runtime can be loaded on this computer.
pub fn check_runtime(library: &Path) -> Result<(), SpeechError> {
    environment(library).map(|_| ())
}

pub struct Networks {
    encoder: Session,
    decoder: Session,
    joiner: Session,
    pub vocab: Vocab,
    decoder_outputs: [String; 3],
}

/// Encoder output, one row of `width` numbers per 80 ms frame.
pub struct Encoded {
    data: Vec<f32>,
    width: usize,
    pub frames: usize,
}

/// Where the model is and how to run it on this machine.
#[derive(Clone, Debug)]
pub struct Load {
    /// Folder with the model files.
    pub models: PathBuf,
    /// The ONNX Runtime library.
    pub library: PathBuf,
    pub threads: usize,
    /// Lay the weights out for the CPU in memory of our own: about 20 % faster, but some 500 MB that Windows
    /// can't reclaim. Without it the weights stay in the file cache.
    pub repack: bool,
}

impl Networks {
    // ONNX Runtime's builder comes back inside its errors.
    #[expect(clippy::result_large_err)]
    pub fn load(options: &Load) -> Result<Self, SpeechError> {
        let environment = environment(&options.library)?;
        let directory = &options.models;
        let open = |file: &str| -> Result<Session, SpeechError> {
            let is_encoder = file == ENCODER_FILE;
            let path = directory.join(file);
            let failed = |e: &dyn fmt::Display| SpeechError::Model(format!("{file}: {e}"));
            // The arena keeps the largest scratch space ever used. The encoder needs hundreds of megabytes for
            // a moment and nothing in between, so it allocates straight from the system instead.
            let allocator = if is_encoder { AllocatorType::Device } else { AllocatorType::Arena };
            let memory = MemoryInfo::new(AllocationDevice::CPU, 0, allocator, MemoryType::Default)
                .map_err(|e| failed(&e))?;
            let mut builder = Session::builder(environment)
                .map_err(|e| failed(&e))?
                .with_optimization_level(GraphOptimizationLevel::All)
                .and_then(|b| b.with_intra_threads(if is_encoder { options.threads } else { 1 }))
                .and_then(|b| b.with_inter_threads(1))
                // Worker threads would otherwise keep spinning after a run and eat battery.
                .and_then(|b| b.with_config_entry("session.force_spinning_stop", "1"))
                .and_then(|b| b.with_prepacking(options.repack || !is_encoder))
                .and_then(|b| b.with_allocator(memory))
                .map_err(|e| failed(&e))?;
            if !is_encoder {
                return builder.commit_from_file(&path).map_err(|e| failed(&e));
            }
            let graph = weights::graph_only(&path).map_err(|e| failed(&e))?;
            let folder = directory.to_str().ok_or_else(|| failed(&"the folder name is not valid Unicode"))?;
            builder
                .with_config_entry("session.model_external_initializers_file_folder_path", folder)
                .map_err(|e| failed(&e))?
                .commit_from_memory(&graph)
                .map_err(|e| failed(&e))
        };

        let tokens = std::fs::read_to_string(directory.join(TOKENS_FILE))
            .map_err(|e| SpeechError::Model(format!("{TOKENS_FILE}: {e}")))?;
        let vocab = Vocab::parse(&tokens).map_err(|e| SpeechError::Model(e.to_string()))?;

        // Loading is dominated by the encoder; the small ones fit in beside it.
        let (encoder, small) = std::thread::scope(|s| {
            let small = s.spawn(|| Ok::<_, SpeechError>((open(DECODER_FILE)?, open(JOINER_FILE)?)));
            (open(ENCODER_FILE), small.join().expect("loader thread panicked"))
        });
        let (decoder, joiner) = small?;

        // Outputs are [prediction, lengths, state 1, state 2]; only the names of the last two vary.
        let names: Vec<String> = decoder.outputs().iter().map(|o| o.name().to_owned()).collect();
        let [prediction, _, first, second] = <[String; 4]>::try_from(names)
            .map_err(|n| SpeechError::Model(format!("{DECODER_FILE}: {} outputs instead of 4", n.len())))?;
        Ok(Self { encoder: encoder?, decoder, joiner, vocab, decoder_outputs: [prediction, first, second] })
    }

    pub fn encode(&mut self, features: &Features, cancel: &Cancel) -> Result<Encoded, SpeechError> {
        let shape = [1usize, BANDS, features.frames];
        let length = [features.frames as i64];
        let audio = TensorRef::from_array_view((shape, features.data.as_slice())).map_err(inference)?;
        let length = TensorRef::from_array_view(([1usize], length.as_slice())).map_err(inference)?;

        let options = cancel.begin()?;
        let result = self.encoder.run_with_options(ort::inputs![audio, length], &*options);
        cancel.end();
        let outputs = result.map_err(|e| if cancel.is_cancelled() { SpeechError::Cancelled } else { inference(e) })?;

        let (shape, channels_first) = outputs[0].try_extract_tensor::<f32>().map_err(inference)?;
        let &[1, width, total] = &shape[..] else {
            return Err(SpeechError::Model(format!("{ENCODER_FILE}: unexpected output shape {shape:?}")));
        };
        let (width, total) = (width as usize, total as usize);
        let (_, lengths) = outputs[1].try_extract_tensor::<i64>().map_err(inference)?;
        let frames = lengths.first().map_or(total, |&l| (l.max(0) as usize).min(total));
        // The joint network reads one frame at a time, so lay frames out contiguously.
        let mut data = vec![0f32; width * frames];
        for (channel, row) in channels_first.chunks_exact(total).enumerate() {
            for (frame, &x) in row[..frames].iter().enumerate() {
                data[frame * width + channel] = x;
            }
        }
        Ok(Encoded { data, width, frames })
    }

    /// Pairs the prediction and joint networks with one clip's encoder output.
    pub fn transducer<'a>(&'a mut self, encoded: &'a Encoded) -> (NetworkRun<'a>, &'a Vocab) {
        let run = NetworkRun {
            decoder: &mut self.decoder,
            joiner: &mut self.joiner,
            outputs: &self.decoder_outputs,
            encoded,
        };
        (run, &self.vocab)
    }
}

pub struct NetworkRun<'a> {
    decoder: &'a mut Session,
    joiner: &'a mut Session,
    outputs: &'a [String; 3],
    encoded: &'a Encoded,
}

/// Output and recurrent state of the prediction network after some token.
pub struct Prediction {
    output: Vec<f32>,
    memory: [Vec<f32>; 2],
}

impl Transducer for NetworkRun<'_> {
    type State = Prediction;
    type Error = SpeechError;

    fn predict(&mut self, token: usize, after: Option<&Prediction>) -> Result<Prediction, SpeechError> {
        const ZERO: [f32; PREDICTION_LAYERS * PREDICTION_SIZE] = [0.0; PREDICTION_LAYERS * PREDICTION_SIZE];
        let shape = [PREDICTION_LAYERS, 1, PREDICTION_SIZE];
        let memory = |i: usize| after.map_or(ZERO.as_slice(), |p| p.memory[i].as_slice());
        let token = [token as i32];
        let one = [1i32];
        let outputs = self
            .decoder
            .run(ort::inputs![
                TensorRef::from_array_view(([1usize, 1], token.as_slice())).map_err(inference)?,
                TensorRef::from_array_view(([1usize], one.as_slice())).map_err(inference)?,
                TensorRef::from_array_view((shape, memory(0))).map_err(inference)?,
                TensorRef::from_array_view((shape, memory(1))).map_err(inference)?,
            ])
            .map_err(inference)?;
        let copy = |name: &str| -> Result<Vec<f32>, SpeechError> {
            Ok(outputs[name].try_extract_tensor::<f32>().map_err(inference)?.1.to_vec())
        };
        let [output, first, second] = self.outputs;
        Ok(Prediction { output: copy(output)?, memory: [copy(first)?, copy(second)?] })
    }

    fn joint(&mut self, frame: usize, state: &Prediction, scores: &mut Vec<f32>) -> Result<(), SpeechError> {
        let width = self.encoded.width;
        let audio = &self.encoded.data[frame * width..(frame + 1) * width];
        let outputs = self
            .joiner
            .run(ort::inputs![
                TensorRef::from_array_view(([1usize, width, 1], audio)).map_err(inference)?,
                TensorRef::from_array_view(([1usize, state.output.len(), 1], state.output.as_slice()))
                    .map_err(inference)?,
            ])
            .map_err(inference)?;
        let (_, logits) = outputs[0].try_extract_tensor::<f32>().map_err(inference)?;
        scores.clear();
        scores.extend_from_slice(logits);
        Ok(())
    }
}
