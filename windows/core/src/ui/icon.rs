//! The program icon and the one in the notification area: five bars of a waveform.

use super::canvas::{Canvas, Color, Shape};
use crate::geometry::{point, rect};

/// Half the height of each bar, in 32nds of the picture.
const BARS: [f64; 5] = [3.5, 8.0, 11.5, 6.5, 2.5];

/// Bars on a transparent background, for the notification area. `badge` marks that something needs attention.
pub fn tray(size: usize, color: Color, badge: Option<Color>) -> Canvas {
    let mut canvas = Canvas::new(size, size, size as f64 / 32.0);
    bars(&mut canvas, color, 1.0);
    if let Some(badge) = badge {
        canvas.fill(Shape::circle(point(25.5, 25.5), 6.0), badge);
    }
    canvas
}

/// The same bars on a dark tile.
pub fn app(size: usize) -> Canvas {
    let mut canvas = Canvas::new(size, size, size as f64 / 32.0);
    canvas.fill(Shape::Rounded(rect(1.0, 1.0, 30.0, 30.0), 7.0), Color::hex(0x17_17_1C));
    bars(&mut canvas, Color::hex(0xFF_FF_FF), 0.72);
    canvas
}

fn bars(canvas: &mut Canvas, color: Color, scale: f64) {
    for (i, half) in BARS.into_iter().enumerate() {
        let (x, half, width) = (16.0 + (i as f64 - 2.0) * 6.0 * scale, half * scale, 3.4 * scale);
        canvas.fill(Shape::Line(point(x, 16.0 - half), point(x, 16.0 + half), width), color);
    }
}

/// An `.ico` file with the program icon in all sizes Windows asks for.
pub fn ico() -> Vec<u8> {
    const SIZES: [usize; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
    let images: Vec<(usize, Vec<u8>)> = SIZES
        .iter()
        .map(|&size| (size, if size == 256 { super::png::encode(&app(size), None) } else { bitmap(&app(size)) }))
        .collect();
    let mut out = Vec::new();
    out.extend([0u16, 1, SIZES.len() as u16].iter().flat_map(|n| n.to_le_bytes()));
    let mut offset = 6 + 16 * SIZES.len();
    for (size, data) in &images {
        out.extend([*size as u8, *size as u8, 0, 0]); // 256 is written as 0
        out.extend([1u16, 32].iter().flat_map(|n| n.to_le_bytes()));
        out.extend([data.len() as u32, offset as u32].iter().flat_map(|n| n.to_le_bytes()));
        offset += data.len();
    }
    images.into_iter().for_each(|(_, data)| out.extend(data));
    out
}

/// The bitmap format inside icons: bottom row first, colours not multiplied by alpha, plus an empty mask.
fn bitmap(canvas: &Canvas) -> Vec<u8> {
    let (w, h) = (canvas.width, canvas.height);
    let mut out = Vec::new();
    out.extend([40u32, w as u32, 2 * h as u32].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([1u16, 32].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([0u32; 6].iter().flat_map(|n| n.to_le_bytes()));
    for row in canvas.pixels.chunks_exact(w).rev() {
        for &[b, g, r, a] in row {
            let full = |c: u8| (u32::from(c) * 255 / u32::from(a.max(1))).min(255) as u8;
            out.extend([full(b), full(g), full(r), a]);
        }
    }
    out.resize(out.len() + w.div_ceil(32) * 4 * h, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_file_is_well_formed() {
        let file = ico();
        let count = usize::from(file[4]);
        let number = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let mut end = 6 + 16 * count;
        for i in 0..count {
            let entry = 6 + 16 * i;
            assert_eq!(number(entry + 12), end);
            let size = usize::from(file[entry]);
            if size > 0 {
                assert_eq!(number(entry + 8), 40 + size * size * 4 + size.div_ceil(32) * 4 * size);
                assert_eq!((number(end), number(end + 4), number(end + 8)), (40, size, 2 * size));
            } else {
                assert_eq!(&file[end + 1..end + 4], b"PNG");
            }
            end += number(entry + 8);
        }
        assert_eq!(end, file.len());
    }
}
