//! Lets ONNX Runtime map the encoder's weights from disk instead of copying them into memory.
//!
//! The model comes as one 650 MB protobuf file, and loading it as is costs that much private memory. ONNX can
//! also keep weights in a separate file which the runtime then maps: such pages are shared with the file
//! cache and can be dropped by Windows when memory is tight. The weights are already stored uncompressed in
//! the model file, so all that is needed is a copy of the graph that points at their positions.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

/// Smaller weights stay inside the graph.
const WORTH_MAPPING: u64 = 4096;

// Field numbers from onnx.proto.
const MODEL_GRAPH: u64 = 7;
const GRAPH_INITIALIZER: u64 = 5;
const TENSOR_DATA_TYPE: u64 = 2;
const TENSOR_RAW_DATA: u64 = 9;
const TENSOR_EXTERNAL_DATA: u64 = 13;
const TENSOR_DATA_LOCATION: u64 = 14;
/// UINT8 and INT8. Wider types would need their alignment checked.
const BYTE_TYPES: [u64; 2] = [2, 3];

/// The model in `path` with its large weights replaced by references into that same file.
pub fn graph_only(path: &Path) -> io::Result<Vec<u8>> {
    let name = path.file_name().and_then(|n| n.to_str()).ok_or(io::ErrorKind::InvalidInput)?;
    let file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut reader = Reader { inner: BufReader::with_capacity(1 << 16, file), at: 0 };
    let mut out = Vec::new();
    while reader.at < length {
        let field = reader.field(length)?;
        if field.number == MODEL_GRAPH && field.wire == 2 {
            let end = field.end;
            let mut graph = Vec::new();
            while reader.at < end {
                let field = reader.field(end)?;
                if field.number == GRAPH_INITIALIZER && field.wire == 2 {
                    let tensor = reader.tensor(field.end, name)?;
                    put_bytes(&mut graph, GRAPH_INITIALIZER, &tensor);
                } else {
                    reader.copy(&field, &mut graph)?;
                }
            }
            put_bytes(&mut out, MODEL_GRAPH, &graph);
        } else {
            reader.copy(&field, &mut out)?;
        }
    }
    Ok(out)
}

struct Field {
    number: u64,
    wire: u64,
    /// The key as it was read, to copy fields through unchanged.
    key: u64,
    /// Where the contents end. They begin at the reader's position.
    end: u64,
}

struct Reader {
    inner: BufReader<File>,
    at: u64,
}

impl Reader {
    fn varint(&mut self) -> io::Result<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let mut byte = [0];
            self.inner.read_exact(&mut byte)?;
            self.at += 1;
            value |= u64::from(byte[0] & 0x7F) << shift;
            if byte[0] < 0x80 {
                return Ok(value);
            }
        }
        Err(damaged())
    }

    /// Reads a field header. For varints (`wire` 0) `end` is unknown and left at the current position.
    fn field(&mut self, limit: u64) -> io::Result<Field> {
        let key = self.varint()?;
        let length = match key & 7 {
            0 => 0,
            1 => 8,
            2 => self.varint()?,
            5 => 4,
            _ => return Err(damaged()),
        };
        let end = self.at.checked_add(length).filter(|&end| end <= limit).ok_or_else(damaged)?;
        Ok(Field { number: key >> 3, wire: key & 7, key, end })
    }

    fn bytes(&mut self, end: u64, out: &mut Vec<u8>) -> io::Result<()> {
        let count = end - self.at;
        if (&mut self.inner).take(count).read_to_end(out)? as u64 != count {
            return Err(damaged());
        }
        self.at = end;
        Ok(())
    }

    fn copy(&mut self, field: &Field, out: &mut Vec<u8>) -> io::Result<()> {
        put_varint(out, field.key);
        match field.wire {
            0 => {
                let value = self.varint()?;
                put_varint(out, value);
                return Ok(());
            }
            2 => put_varint(out, field.end - self.at),
            _ => {}
        }
        self.bytes(field.end, out)
    }

    fn tensor(&mut self, end: u64, file_name: &str) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut data_type = 0;
        while self.at < end {
            let field = self.field(end)?;
            if field.number == TENSOR_DATA_TYPE && field.wire == 0 {
                data_type = self.varint()?;
                put_varint(&mut out, field.key);
                put_varint(&mut out, data_type);
            } else if field.number == TENSOR_RAW_DATA
                && field.wire == 2
                && field.end - self.at >= WORTH_MAPPING
                // The type is written before the data by every known exporter; without it, just copy.
                && BYTE_TYPES.contains(&data_type)
            {
                let (offset, length) = (self.at, field.end - self.at);
                self.inner.seek_relative(length as i64)?;
                self.at = field.end;
                let offset = offset.to_string();
                let length = length.to_string();
                for (key, value) in [("location", file_name), ("offset", &offset), ("length", &length)] {
                    let mut entry = Vec::new();
                    put_bytes(&mut entry, 1, key.as_bytes());
                    put_bytes(&mut entry, 2, value.as_bytes());
                    put_bytes(&mut out, TENSOR_EXTERNAL_DATA, &entry);
                }
                put_varint(&mut out, TENSOR_DATA_LOCATION << 3);
                put_varint(&mut out, 1); // EXTERNAL
            } else {
                self.copy(&field, &mut out)?;
            }
        }
        Ok(out)
    }
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "not an ONNX model")
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_bytes(out: &mut Vec<u8>, number: u64, bytes: &[u8]) {
    put_varint(out, number << 3 | 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TempDir;

    fn tensor(data_type: u64, data: &[u8]) -> Vec<u8> {
        let mut t = vec![1 << 3, 5]; // dims
        t.extend([(TENSOR_DATA_TYPE << 3) as u8, data_type as u8]);
        put_bytes(&mut t, 8, b"weight");
        put_bytes(&mut t, TENSOR_RAW_DATA, data);
        t
    }

    fn model(tensors: &[Vec<u8>]) -> Vec<u8> {
        let mut graph = Vec::new();
        put_bytes(&mut graph, 1, b"a node");
        for t in tensors {
            put_bytes(&mut graph, GRAPH_INITIALIZER, t);
        }
        let mut model = vec![1 << 3, 8]; // ir_version
        put_bytes(&mut model, MODEL_GRAPH, &graph);
        put_bytes(&mut model, 8, b"opset");
        model
    }

    #[test]
    fn large_byte_weights_become_references_and_the_rest_is_unchanged() {
        let dir = TempDir::new();
        let path = dir.0.join("m.onnx");
        let large: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let source = model(&[tensor(2, &large), tensor(2, b"tiny"), tensor(1, &large)]);
        std::fs::write(&path, &source).unwrap();
        let graph = graph_only(&path).unwrap();
        assert!(graph.len() > 5000 && graph.len() < 5300, "one of two large tensors is left inside: {}", graph.len());

        let offset = source.windows(large.len()).position(|w| w == large).unwrap();
        let mut expected = vec![1 << 3, 5, (TENSOR_DATA_TYPE << 3) as u8, 2];
        put_bytes(&mut expected, 8, b"weight");
        for (key, value) in [("location", "m.onnx"), ("offset", &offset.to_string()), ("length", "5000")] {
            let mut entry = Vec::new();
            put_bytes(&mut entry, 1, key.as_bytes());
            put_bytes(&mut entry, 2, value.as_bytes());
            put_bytes(&mut expected, TENSOR_EXTERNAL_DATA, &entry);
        }
        expected.extend([(TENSOR_DATA_LOCATION << 3) as u8, 1]);
        assert_eq!(graph, model(&[expected, tensor(2, b"tiny"), tensor(1, &large)]));
    }

    #[test]
    fn damaged_files_are_errors_not_panics() {
        let dir = TempDir::new();
        let path = dir.0.join("m.onnx");
        let source = model(&[tensor(2, &[7; 6000])]);
        for cut in [1, 3, 5, 20, 40, source.len() - 1] {
            std::fs::write(&path, &source[..cut]).unwrap();
            assert!(graph_only(&path).is_err(), "{cut}");
        }
        std::fs::write(&path, [0xFF; 64]).unwrap();
        assert!(graph_only(&path).is_err());
    }
}
