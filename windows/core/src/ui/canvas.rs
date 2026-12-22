//! A small anti-aliased rasteriser for rounded shapes, lines and text.

use crate::geometry::{Point, Rect, rect};

/// Straight (not premultiplied) colour, components 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn gray(v: f32) -> Self {
        Self::new(v, v, v)
    }

    /// From 0xRRGGBB.
    pub const fn hex(rgb: u32) -> Self {
        Self::new(
            ((rgb >> 16) & 0xFF) as f32 / 255.0,
            ((rgb >> 8) & 0xFF) as f32 / 255.0,
            (rgb & 0xFF) as f32 / 255.0,
        )
    }

    pub fn to_hex(self) -> u32 {
        let part = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        part(self.r) << 16 | part(self.g) << 8 | part(self.b)
    }

    pub const fn alpha(self, a: f32) -> Self {
        Self { a: self.a * a, ..self }
    }

    pub fn mix(self, other: Self, t: f32) -> Self {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Self { r: m(self.r, other.r), g: m(self.g, other.g), b: m(self.b, other.b), a: m(self.a, other.a) }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Fill {
    Solid(Color),
    /// From the first colour at the first y to the second at the second y.
    Vertical(Color, Color, f64, f64),
    /// From full colour at a point to nothing at a distance.
    Glow(Color, Point, f64),
}

impl From<Color> for Fill {
    fn from(c: Color) -> Self {
        Self::Solid(c)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Shape {
    Rounded(Rect, f64),
    /// A line with round ends.
    Line(Point, Point, f64),
}

impl Shape {
    pub fn capsule(r: Rect) -> Self {
        Self::Rounded(r, r.w.min(r.h) / 2.0)
    }

    pub fn circle(center: Point, radius: f64) -> Self {
        Self::Rounded(Rect::centered(center, radius * 2.0, radius * 2.0), radius)
    }

    fn bounds(&self) -> Rect {
        match *self {
            Self::Rounded(r, _) => r,
            Self::Line(a, b, width) => {
                rect(a.x.min(b.x), a.y.min(b.y), (a.x - b.x).abs(), (a.y - b.y).abs()).grow(width / 2.0)
            }
        }
    }

    fn scaled(&self, s: f64, dx: f64, dy: f64) -> Self {
        let p = |p: Point| Point { x: p.x * s + dx, y: p.y * s + dy };
        match *self {
            Self::Rounded(r, radius) => Self::Rounded(rect(r.x * s + dx, r.y * s + dy, r.w * s, r.h * s), radius * s),
            Self::Line(a, b, width) => Self::Line(p(a), p(b), width * s),
        }
    }

    /// Distance from the edge, negative inside.
    fn distance(&self, x: f32, y: f32) -> f32 {
        match *self {
            Self::Rounded(r, radius) => {
                let radius = radius as f32;
                let qx = (x - (r.x + r.w / 2.0) as f32).abs() - (r.w / 2.0) as f32 + radius;
                let qy = (y - (r.y + r.h / 2.0) as f32).abs() - (r.h / 2.0) as f32 + radius;
                let outside = (qx.max(0.0) * qx.max(0.0) + qy.max(0.0) * qy.max(0.0)).sqrt();
                outside + qx.max(qy).min(0.0) - radius
            }
            Self::Line(a, b, width) => {
                let (px, py) = (x - a.x as f32, y - a.y as f32);
                let (bx, by) = ((b.x - a.x) as f32, (b.y - a.y) as f32);
                let t = ((px * bx + py * by) / (bx * bx + by * by).max(1e-6)).clamp(0.0, 1.0);
                ((px - bx * t).powi(2) + (py - by * t).powi(2)).sqrt() - width as f32 / 2.0
            }
        }
    }
}

/// Pixels in the layout Windows wants: premultiplied, bytes in the order blue, green, red, alpha.
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[u8; 4]>,
    /// Pixels per point.
    pub scale: f64,
    /// Everything drawn is moved by this many pixels.
    pub origin: (f64, f64),
}

impl Canvas {
    pub fn new(width: usize, height: usize, scale: f64) -> Self {
        Self { width, height, pixels: vec![[0; 4]; width * height], scale, origin: (0.0, 0.0) }
    }

    /// Reuses the memory if the size is the same.
    pub fn reset(&mut self, width: usize, height: usize, scale: f64) {
        self.pixels.clear();
        self.pixels.resize(width * height, [0; 4]);
        (self.width, self.height, self.scale, self.origin) = (width, height, scale, (0.0, 0.0));
    }

    pub fn bytes(&self) -> &[u8] {
        self.pixels.as_flattened()
    }

    pub fn fill(&mut self, shape: Shape, fill: impl Into<Fill>) {
        self.paint(shape, 0.0, fill.into(), |d| 0.5 - d);
    }

    /// A line of the given width along the inside of the edge.
    pub fn stroke(&mut self, shape: Shape, width: f64, fill: impl Into<Fill>) {
        let w = (width * self.scale) as f32;
        self.paint(shape, 0.0, fill.into(), move |d| (0.5 - d).clamp(0.0, 1.0) - (0.5 - d - w).clamp(0.0, 1.0));
    }

    /// The soft shadow the shape would cast; `blur` is the standard deviation in points.
    pub fn shadow(&mut self, shape: Shape, blur: f64, color: Color) {
        // Blurring an edge gives the Gaussian integral of the distance to it. That holds for a straight edge and
        // is close enough for round ones this large.
        let sigma = (blur * self.scale) as f32;
        self.paint(shape, blur * 3.0, color.into(), move |d| {
            let t = (d / sigma * 0.5).clamp(-1.5, 1.5) / 1.5;
            0.5 - t * (0.75 - 0.25 * t * t)
        });
    }

    fn paint(&mut self, shape: Shape, margin: f64, fill: Fill, coverage: impl Fn(f32) -> f32) {
        let shape = shape.scaled(self.scale, self.origin.0, self.origin.1);
        let b = shape.bounds().grow(margin * self.scale + 1.0);
        let (x0, x1) = span(b.x, b.right(), self.width);
        let (y0, y1) = span(b.y, b.bottom(), self.height);
        let to_pixel_x = |x: f64| (x * self.scale + self.origin.0) as f32;
        let to_pixel_y = |y: f64| (y * self.scale + self.origin.1) as f32;
        let gradient = match fill {
            Fill::Vertical(_, _, from, to) => (to_pixel_y(from), 1.0 / (to_pixel_y(to) - to_pixel_y(from))),
            _ => (0.0, 0.0),
        };
        for y in y0..y1 {
            let cy = y as f32 + 0.5;
            let row = match fill {
                Fill::Vertical(a, b, ..) => a.mix(b, ((cy - gradient.0) * gradient.1).clamp(0.0, 1.0)),
                Fill::Solid(c) | Fill::Glow(c, ..) => c,
            };
            if row.a <= 0.0 {
                continue;
            }
            for (x, pixel) in self.pixels[y * self.width + x0..y * self.width + x1].iter_mut().enumerate() {
                let cx = (x + x0) as f32 + 0.5;
                let mut c = coverage(shape.distance(cx, cy)).clamp(0.0, 1.0);
                if c <= 0.0 {
                    continue;
                }
                if let Fill::Glow(_, center, radius) = fill {
                    let d = (cx - to_pixel_x(center.x)).hypot(cy - to_pixel_y(center.y));
                    c *= (1.0 - d / (radius * self.scale) as f32).max(0.0);
                }
                blend(pixel, row, c);
            }
        }
    }

    /// Blends one pixel; for glyphs.
    pub fn plot(&mut self, x: i32, y: i32, color: Color, coverage: f32) {
        if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height {
            blend(&mut self.pixels[y as usize * self.width + x as usize], color, coverage.clamp(0.0, 1.0));
        }
    }

    /// Draws `source` on top, scaled around both centres and moved by `dx` pixels.
    pub fn draw_scaled(&mut self, source: &Self, scale: f64, dx: f64, opacity: f32) {
        let k = (1.0 / scale) as f32;
        // Shrinking a lot needs more than one sample per pixel, or thin lines flicker.
        let samples = (k.ceil() as usize).clamp(1, 4);
        let weight = opacity / (samples * samples) as f32;
        let (cx, cy) = (self.width as f32 / 2.0 + dx as f32, self.height as f32 / 2.0);
        let (sx, sy) = (source.width as f32 / 2.0, source.height as f32 / 2.0);
        let half = (sx / k + 1.0, sy / k + 1.0);
        let (x0, x1) = span(f64::from(cx - half.0), f64::from(cx + half.0), self.width);
        let (y0, y1) = span(f64::from(cy - half.1), f64::from(cy + half.1), self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let mut sum = [0f32; 4];
                for j in 0..samples {
                    for i in 0..samples {
                        let u = (x as f32 + (i as f32 + 0.5) / samples as f32 - cx) * k + sx;
                        let v = (y as f32 + (j as f32 + 0.5) / samples as f32 - cy) * k + sy;
                        source.sample(u, v, &mut sum);
                    }
                }
                let pixel = &mut self.pixels[y * self.width + x];
                let keep = 1.0 - sum[3] * weight / 255.0;
                for (p, s) in pixel.iter_mut().zip(sum) {
                    *p = (s * weight + f32::from(*p) * keep + 0.5) as u8;
                }
            }
        }
    }

    /// Adds the interpolated colour at a position.
    fn sample(&self, u: f32, v: f32, sum: &mut [f32; 4]) {
        let (u, v) = (u - 0.5, v - 0.5);
        let (fu, fv) = (u - u.floor(), v - v.floor());
        let (x, y) = (u.floor() as i32, v.floor() as i32);
        for (dx, dy, w) in
            [(0, 0, (1.0 - fu) * (1.0 - fv)), (1, 0, fu * (1.0 - fv)), (0, 1, (1.0 - fu) * fv), (1, 1, fu * fv)]
        {
            let (x, y) = (x + dx, y + dy);
            if w > 0.0 && x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height {
                for (s, p) in sum.iter_mut().zip(self.pixels[y as usize * self.width + x as usize]) {
                    *s += f32::from(p) * w;
                }
            }
        }
    }
}

fn span(from: f64, to: f64, limit: usize) -> (usize, usize) {
    let from = (from.floor().max(0.0) as usize).min(limit);
    (from, (to.ceil().max(0.0) as usize).clamp(from, limit))
}

#[inline]
fn blend(pixel: &mut [u8; 4], c: Color, coverage: f32) {
    let a = c.a * coverage;
    let keep = 1.0 - a;
    for (p, s) in pixel.iter_mut().zip([c.b, c.g, c.r, 1.0]) {
        *p = (s * a * 255.0 + f32::from(*p) * keep + 0.5) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::point;

    fn at(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
        c.pixels[y * c.width + x]
    }

    #[test]
    fn shapes_are_filled_inside_and_smooth_at_the_edge() {
        let mut c = Canvas::new(40, 40, 2.0);
        c.fill(Shape::circle(point(10.0, 10.0), 5.0), Color::new(1.0, 0.0, 0.0));
        assert_eq!(at(&c, 20, 20), [0, 0, 255, 255]);
        assert_eq!(at(&c, 2, 2), [0; 4]);
        let area: f64 = c.pixels.iter().map(|p| f64::from(p[3]) / 255.0).sum();
        assert!((area - std::f64::consts::PI * 100.0).abs() < 4.0, "{area}");
    }

    #[test]
    fn colours_stay_premultiplied_and_in_range() {
        let mut c = Canvas::new(60, 30, 1.0);
        let pill = Shape::capsule(rect(5.0, 5.0, 50.0, 20.0));
        c.shadow(pill, 4.0, Color::gray(0.0).alpha(0.4));
        c.fill(pill, Fill::Vertical(Color::hex(0xFF8800).alpha(0.7), Color::gray(1.0), 5.0, 25.0));
        c.stroke(pill, 1.0, Color::gray(1.0).alpha(0.5));
        c.fill(pill, Fill::Glow(Color::hex(0xFF0000), point(5.0, 15.0), 30.0));
        assert!(c.pixels.iter().all(|p| p[..3].iter().all(|&v| u16::from(v) <= u16::from(p[3]) + 1)));
    }

    #[test]
    fn scaling_keeps_the_picture_centred() {
        let mut source = Canvas::new(40, 20, 1.0);
        source.fill(Shape::Rounded(rect(0.0, 0.0, 40.0, 20.0), 0.0), Color::gray(1.0));
        let mut c = Canvas::new(40, 20, 1.0);
        c.draw_scaled(&source, 1.0, 0.0, 1.0);
        assert_eq!(c.pixels, source.pixels);
        let mut c = Canvas::new(40, 20, 1.0);
        c.draw_scaled(&source, 0.5, 0.0, 0.5);
        assert_eq!(at(&c, 20, 10)[3], 128);
        assert_eq!((at(&c, 5, 10), at(&c, 20, 2)), ([0; 4], [0; 4]));
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(Color::hex(0x12_AB_FF).to_hex(), 0x12_AB_FF);
    }
}
