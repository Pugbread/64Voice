//! Which speech models exist and which files they consist of.

pub mod download;

/// One file of a model, pinned to exact contents.
#[derive(Debug, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// NVIDIA Parakeet TDT 0.6B, exported to 8-bit ONNX by the sherpa-onnx project. Licence: CC BY 4.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Model {
    #[default]
    English,
    Multilingual,
}

impl Model {
    pub const ALL: [Self; 2] = [Self::English, Self::Multilingual];

    pub fn key(self) -> &'static str {
        match self {
            Self::English => "parakeet-tdt-0.6b-v2",
            Self::Multilingual => "parakeet-tdt-0.6b-v3",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == key)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Multilingual => "25 European languages",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::English => "Parakeet v2. The most accurate choice for English.",
            Self::Multilingual => "Parakeet v3. Recognises the language by itself.",
        }
    }

    /// Folder below `%LOCALAPPDATA%\64Voice\models`.
    pub fn folder(self) -> &'static str {
        self.key()
    }

    pub fn files(self) -> &'static [ModelFile; 4] {
        match self {
            Self::English => &ENGLISH,
            Self::Multilingual => &MULTILINGUAL,
        }
    }

    pub fn size(self) -> u64 {
        self.files().iter().map(|f| f.size).sum()
    }

    /// Address of one file, at the revision whose hashes are listed here.
    pub fn url(self, file: &ModelFile) -> String {
        let (name, revision) = match self {
            Self::English => ("v2", "84b478d541cdbf0c296a7ab5f1e20a6f8f998114"),
            Self::Multilingual => ("v3", "47ae16ffe8296c615b38407145d645adf5f9e8c0"),
        };
        format!(
            "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-{name}-int8/resolve/{revision}/{}",
            file.name
        )
    }
}

// The small files come first, so a wrong setup shows after seconds and not after 650 MB.
const ENGLISH: [ModelFile; 4] = [
    ModelFile {
        name: "tokens.txt",
        size: 9_384,
        sha256: "ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d",
    },
    ModelFile {
        name: "joiner.int8.onnx",
        size: 1_739_080,
        sha256: "77a29f3e5ac7d37074e0af465391b80f314015d5b97f0f90c6c7767f1d56f428",
    },
    ModelFile {
        name: "decoder.int8.onnx",
        size: 7_257_753,
        sha256: "4d097bae3bac5c96018d5293ba39f1b657296102b142affda40378f38b020f41",
    },
    ModelFile {
        name: "encoder.int8.onnx",
        size: 652_282_309,
        sha256: "92a10bd9c23936ea0566c29f963bc57c2a5df4261b6a8921c39abea66557ca8b",
    },
];

const MULTILINGUAL: [ModelFile; 4] = [
    ModelFile {
        name: "tokens.txt",
        size: 93_939,
        sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    },
    ModelFile {
        name: "joiner.int8.onnx",
        size: 6_355_277,
        sha256: "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98",
    },
    ModelFile {
        name: "decoder.int8.onnx",
        size: 11_845_274,
        sha256: "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5",
    },
    ModelFile {
        name: "encoder.int8.onnx",
        size: 653_312_901,
        sha256: "269c3819b33395c9a85b68afa6378d76cb52ccb2f38cb9e657285c23e0a1ebe8",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::model::{DECODER_FILE, ENCODER_FILE, JOINER_FILE, TOKENS_FILE};

    #[test]
    fn manifests_are_complete() {
        for model in Model::ALL {
            let mut names: Vec<_> = model.files().iter().map(|f| f.name).collect();
            names.sort_unstable();
            assert_eq!(names, [DECODER_FILE, ENCODER_FILE, JOINER_FILE, TOKENS_FILE]);
            for file in model.files() {
                assert!(file.sha256.len() == 64 && file.sha256.bytes().all(|b| b.is_ascii_hexdigit()), "{}", file.name);
                assert!(model.url(file).starts_with("https://"));
            }
            assert_eq!(Model::from_key(model.key()), Some(model));
        }
    }
}
