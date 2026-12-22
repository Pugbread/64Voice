//! Measuring and drawing single lines of text with a TrueType font.

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};

use super::canvas::{Canvas, Color};

pub struct Fonts {
    /// In order of preference; later ones fill in characters the earlier ones lack.
    faces: Vec<FontVec>,
}

impl Fonts {
    /// `files` are the contents of font files. Unusable ones are skipped; `None` if nothing is left.
    pub fn new(files: impl IntoIterator<Item = Vec<u8>>) -> Option<Self> {
        let faces: Vec<_> = files.into_iter().filter_map(|f| FontVec::try_from_vec_and_index(f, 0).ok()).collect();
        (!faces.is_empty()).then_some(Self { faces })
    }

    fn face_for(&self, c: char) -> &FontVec {
        self.faces.iter().find(|f| f.glyph_id(c).0 != 0).unwrap_or(&self.faces[0])
    }

    /// Scale at which the em square is `size` pixels high, which is what "font size" means everywhere else.
    fn scale(face: &FontVec, size: f32) -> PxScale {
        let units = face.units_per_em().unwrap_or(1000.0);
        PxScale::from(size * face.height_unscaled() / units)
    }

    /// Width in points of `text` at a font size in points.
    pub fn width(&self, text: &str, size: f64) -> f64 {
        self.walk(text, size as f32, |_, _, _| {}).into()
    }

    /// Calls `glyph` with face, glyph and pen position for every character; returns the total width.
    fn walk(&self, text: &str, size: f32, mut glyph: impl FnMut(&FontVec, ab_glyph::GlyphId, f32)) -> f32 {
        let mut pen = 0.0;
        let mut previous: Option<(*const FontVec, ab_glyph::GlyphId)> = None;
        for c in text.chars().filter(|c| !c.is_control()) {
            let face = self.face_for(c);
            let scaled = face.as_scaled(Self::scale(face, size));
            let id = face.glyph_id(c);
            if let Some((last_face, last)) = previous
                && std::ptr::eq(last_face, face)
            {
                pen += scaled.kern(last, id);
            }
            glyph(face, id, pen);
            pen += scaled.h_advance(id);
            previous = Some((face, id));
        }
        pen
    }

    /// Draws with the baseline at `y`; everything in points. `fade` gives the opacity at an x position.
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        text: &str,
        (x, y): (f64, f64),
        size: f64,
        color: Color,
        fade: impl Fn(f64) -> f64,
    ) {
        let s = canvas.scale;
        let (left, baseline) = ((x * s + canvas.origin.0) as f32, ((y * s + canvas.origin.1) as f32).round());
        let origin = canvas.origin.0;
        let to_points = |px: f32| (f64::from(px) - origin) / s;
        let mut glyphs = Vec::new();
        self.walk(text, (size * s) as f32, |face, id, pen| {
            let glyph = id.with_scale_and_position(Self::scale(face, (size * s) as f32), point(left + pen, baseline));
            glyphs.extend(face.outline_glyph(glyph));
        });
        for glyph in glyphs {
            let bounds = glyph.px_bounds();
            if bounds.max.x < 0.0 || bounds.min.x > canvas.width as f32 {
                continue;
            }
            let middle = fade(to_points((bounds.min.x + bounds.max.x) / 2.0));
            if middle <= 0.0 && fade(to_points(bounds.min.x)) <= 0.0 && fade(to_points(bounds.max.x)) <= 0.0 {
                continue;
            }
            let (ox, oy) = (bounds.min.x as i32, bounds.min.y as i32);
            glyph.draw(|gx, gy, coverage| {
                let px = ox + gx as i32;
                let opacity = fade(to_points(px as f32 + 0.5)) as f32;
                canvas.plot(px, oy + gy as i32, color, coverage * opacity);
            });
        }
    }
}
