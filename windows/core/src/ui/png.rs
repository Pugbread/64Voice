//! Writes a canvas as a PNG file, uncompressed. For previews and self-tests, not for shipping images.

use super::canvas::Canvas;

/// `background` fills in where the canvas is transparent; without one, transparency is kept.
pub fn encode(canvas: &Canvas, background: Option<[u8; 3]>) -> Vec<u8> {
    let mut raw = Vec::with_capacity((canvas.width * 4 + 1) * canvas.height);
    for row in canvas.pixels.chunks_exact(canvas.width) {
        raw.push(0); // no filter
        for &[b, g, r, a] in row {
            let keep = 255 - u32::from(a);
            match background {
                Some(under) => {
                    let mix = |over: u8, under: u8| (u32::from(over) + u32::from(under) * keep / 255).min(255) as u8;
                    raw.extend([mix(r, under[0]), mix(g, under[1]), mix(b, under[2]), 255]);
                }
                None => {
                    let straight = |v: u8| (u32::from(v) * 255).checked_div(u32::from(a)).unwrap_or(0).min(255) as u8;
                    raw.extend([straight(r), straight(g), straight(b), a]);
                }
            }
        }
    }

    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend((block.len() as u16).to_le_bytes());
        zlib.extend((!(block.len() as u16)).to_le_bytes());
        zlib.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in raw.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        (a, b) = (a % 65_521, b % 65_521);
    }
    zlib.extend((b << 16 | a).to_be_bytes());

    let mut header = Vec::new();
    header.extend((canvas.width as u32).to_be_bytes());
    header.extend((canvas.height as u32).to_be_bytes());
    header.extend([8, 6, 0, 0, 0]); // 8 bits per channel, RGBA
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", &header), (b"IDAT", &zlib), (b"IEND", &Vec::new())] {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = crc32(&out[start..]);
        out.extend(crc.to_be_bytes());
    }
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|n| {
        (0..8).fold(n as u32, |c, _| if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 })
    });
    !bytes.iter().fold(!0u32, |c, &b| table[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_match_the_standard() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let png = encode(&Canvas::new(3, 2, 1.0), None);
        assert_eq!(&png[png.len() - 8..], b"IEND\xAE\x42\x60\x82");
    }
}
