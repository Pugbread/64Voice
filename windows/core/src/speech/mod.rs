//! On-device speech recognition with Parakeet TDT 0.6B on ONNX Runtime.

pub mod bias;
pub mod cpu;
pub mod decoder;
pub mod mel;
pub mod model;
pub mod recognizer;
pub mod splice;
pub mod vocab;
pub mod weights;
pub mod worker;

pub use bias::{Bias, BiasStrength};
pub use model::{Cancel, Load, SpeechError};
pub use recognizer::{Dictation, Recognizer};
pub use splice::Vocabulary;
