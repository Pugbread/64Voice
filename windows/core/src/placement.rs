//! Finds the emptiest spot near the cursor for the notch.
//!
//! A port of the Mac app's engine with the same tuning: measure how busy the screen is around the cursor,
//! find text, score positions around the cursor and take the best, with some reluctance to move. Only the
//! text detector is different, as there is no Vision framework here.
//!
//! Coordinates are points (1/96 inch) relative to the top-left corner of the monitor.

use std::f64::consts::TAU;

use crate::geometry::{Point, Rect, point, rect};

/// Points per cell of the busyness map, and points per pixel of the image it is made from.
const CELL: f64 = 4.0;
/// Free space between cursor and notch, per ring of candidates.
const GAPS: [f64; 9] = [14.0, 24.0, 38.0, 56.0, 80.0, 110.0, 150.0, 195.0, 240.0];
const MAX_GAP: f64 = 240.0;
const ANGLES: usize = 24;
const BREATHING_ROOM: f64 = 8.0;
const TEXT_ROOM: f64 = 3.0;
const TEXT_DILATION: f64 = 4.0;
pub const EDGE_INSET: f64 = 8.0;
/// Area around the cursor's tip that must stay free. The arrow extends down and to the right.
pub const CURSOR_GUARD: Rect = Rect { x: -14.0, y: -14.0, w: 36.0, h: 44.0 };
const BUSY_THRESHOLD: f32 = 0.45;

const COST_BUSY: f64 = 1.6;
const COST_PEAK: f64 = 1.0;
const COST_TEXT: f64 = 5.0;
const COST_ANY_TEXT: f64 = 0.9;
const COST_CARET: f64 = 4.0;
const COST_ANY_CARET: f64 = 1.2;
const COST_DISTANCE: f64 = 0.55;
const COST_DIRECTION: f64 = 0.07;
const COST_TIGHT: f64 = 0.04;
const COST_PATH: f64 = 0.6;
/// Move only if the best spot costs less than this share of the current one…
const SWITCH_RATIO: f64 = 0.75;
/// …and is better by at least this much.
const SWITCH_FLOOR: f64 = 0.06;

/// A greyscale picture of part of the screen.
pub struct Image {
    pub luma: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

impl Image {
    /// From 32-bit BGRA pixels, shrunk to one pixel per `scale` source pixels.
    pub fn from_bgra(pixels: &[u8], width: usize, height: usize, scale: f64) -> Self {
        let luma = |x: usize, y: usize| -> u32 {
            let p = &pixels[(y * width + x) * 4..][..3];
            (u32::from(p[0]) * 29 + u32::from(p[1]) * 150 + u32::from(p[2]) * 77) >> 8
        };
        let (w, h) = ((width as f64 / scale) as usize, (height as f64 / scale) as usize);
        let span = |i: usize, limit: usize| {
            let from = (i as f64 * scale) as usize;
            from..(((i + 1) as f64 * scale) as usize).clamp(from + 1, limit.max(from + 1))
        };
        let columns: Vec<_> = (0..w).map(|x| span(x, width)).collect();
        let mut out = Vec::with_capacity(w * h);
        for y in 0..h {
            let rows = span(y, height);
            for column in &columns {
                let (mut sum, mut count) = (0, 0);
                for sy in rows.clone() {
                    for sx in column.clone() {
                        sum += luma(sx, sy);
                        count += 1;
                    }
                }
                out.push((sum / count) as u8);
            }
        }
        Self { luma: out, width: w, height: h }
    }

    /// Whether the notch itself was captured at `own`. Depending on the version of Windows, windows like it
    /// are left out of screen captures, which is better: then the picture shows what is underneath.
    /// The pill is almost black along its upper and lower edge, whatever it shows in the middle.
    pub fn shows_notch(&self, region: Rect, own: &Rect) -> bool {
        const DARK: u8 = 22;
        let (mut dark, mut count) = (0, 0);
        for y in [own.y + 4.0, own.y + 6.0, own.bottom() - 6.0, own.bottom() - 4.0] {
            for x in (own.x + 18.0) as i64..(own.right() - 18.0) as i64 {
                let (px, py) = (x - region.x as i64, (y - region.y) as i64);
                if (0..self.width as i64).contains(&px) && (0..self.height as i64).contains(&py) {
                    count += 1;
                    dark += usize::from(self.luma[py as usize * self.width + px as usize] <= DARK);
                }
            }
        }
        dark * 10 >= count * 9
    }

    fn halved(&self) -> Self {
        let (w, h) = (self.width / 2, self.height / 2);
        let at = |x: usize, y: usize| u32::from(self.luma[y * self.width + x]);
        let luma = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w * 2, i / w * 2);
                ((at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1) + 2) / 4) as u8
            })
            .collect();
        Self { luma, width: w, height: h }
    }
}

/// What to place and where.
#[derive(Clone, Debug)]
pub struct Request {
    pub cursor: Point,
    pub width: f64,
    pub height: f64,
    /// The monitor without the taskbar.
    pub work_area: Rect,
    /// Where the notch would be if it stayed; `None` if it has to move or isn't there yet.
    pub current: Option<Rect>,
    /// Where the notch is drawn right now.
    pub own: Option<Rect>,
}

impl Request {
    /// The part of the screen worth looking at.
    pub fn capture_region(&self, monitor: Rect) -> Rect {
        let room = BREATHING_ROOM + 8.0;
        let half_width = (MAX_GAP + self.width).min(440.0) + room;
        let half_height = MAX_GAP + self.height + room;
        let region = Rect::centered(self.cursor, half_width * 2.0, half_height * 2.0);
        snap(region.intersection(&monitor).unwrap_or(monitor))
    }
}

fn snap(r: Rect) -> Rect {
    let (x, y) = (r.x.floor(), r.y.floor());
    rect(x, y, r.right().ceil() - x, r.bottom().ceil() - y)
}

/// What the notch would hide at some place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coverage {
    pub hits_text: bool,
    pub busy: f64,
    pub peak: f64,
    /// All of it was in the picture.
    pub is_known: bool,
}

impl Coverage {
    /// Not merely improvable: covering this isn't acceptable.
    pub fn must_move(&self) -> bool {
        self.hits_text || self.busy >= 0.5 && self.peak >= 0.5
    }
}

/// An analysed picture: busyness and text per cell, with running sums so any rectangle costs the same.
pub struct Map {
    region: Rect,
    columns: usize,
    rows: usize,
    text_boxes: Vec<Rect>,
    caret: Option<Rect>,
    busy: Vec<f64>,
    peak: Vec<f64>,
    text: Vec<f64>,
}

impl Map {
    /// `image` shows `region` at one pixel per point. `own` is where the notch was when it was taken.
    pub fn new(image: &Image, region: Rect, own: Option<Rect>, caret: Option<Rect>) -> Self {
        let (columns, rows) = ((image.width / CELL as usize).max(1), (image.height / CELL as usize).max(1));
        let own = own.filter(|r| image.shows_notch(region, r)).map(|r| r.grow(6.0));
        let mut busy = busyness(&image.halved(), columns, rows);
        let mut text_boxes = find_text(image, region);
        let mut map = Self {
            region: rect(region.x, region.y, columns as f64 * CELL, rows as f64 * CELL),
            columns,
            rows,
            text_boxes: Vec::new(),
            caret,
            busy: Vec::new(),
            peak: Vec::new(),
            text: Vec::new(),
        };
        let mut text = vec![0f32; columns * rows];
        if let Some(own) = own {
            text_boxes.retain(|b| b.intersection(&own).is_none_or(|i| i.area() < 0.4 * b.area()));
        }
        for b in &text_boxes {
            map.fill(&mut text, &b.grow(TEXT_DILATION), 1.0);
        }
        if let Some(own) = own {
            // The notch hides what is there. Call it slightly busy, but not text.
            map.fill(&mut busy, &own, 0.15);
            map.fill(&mut text, &own, 0.0);
        }
        map.busy = map.integral(|i| f64::from(busy[i]));
        map.peak = map.integral(|i| f64::from(u8::from(busy[i] > BUSY_THRESHOLD)));
        map.text = map.integral(|i| f64::from(text[i]));
        map.text_boxes = text_boxes;
        map
    }

    /// Cells touched by a rectangle: first column and row, end column and row.
    fn cells(&self, r: &Rect) -> Option<[usize; 4]> {
        let low = |v: f64, limit: usize| ((v / CELL).floor().max(0.0) as usize).min(limit);
        let high = |v: f64, limit: usize| ((v / CELL).ceil().max(0.0) as usize).min(limit);
        let c0 = low(r.x - self.region.x, self.columns);
        let r0 = low(r.y - self.region.y, self.rows);
        let c1 = high(r.right() - self.region.x, self.columns);
        let r1 = high(r.bottom() - self.region.y, self.rows);
        (c1 > c0 && r1 > r0).then_some([c0, r0, c1, r1])
    }

    fn fill(&self, cells: &mut [f32], r: &Rect, value: f32) {
        if let Some([c0, r0, c1, r1]) = self.cells(r) {
            for row in r0..r1 {
                cells[row * self.columns + c0..row * self.columns + c1].fill(value);
            }
        }
    }

    fn integral(&self, value: impl Fn(usize) -> f64) -> Vec<f64> {
        let stride = self.columns + 1;
        let mut out = vec![0.0; stride * (self.rows + 1)];
        for row in 0..self.rows {
            let mut sum = 0.0;
            for column in 0..self.columns {
                sum += value(row * self.columns + column);
                out[(row + 1) * stride + column + 1] = out[row * stride + column + 1] + sum;
            }
        }
        out
    }

    /// Mean over a rectangle. What lies outside the picture is unknown and counts as full.
    fn mean(&self, sums: &[f64], r: &Rect) -> f64 {
        let Some([c0, r0, c1, r1]) = self.cells(r) else { return 1.0 };
        let total = (r.w / CELL).ceil().max(1.0) * (r.h / CELL).ceil().max(1.0);
        let stride = self.columns + 1;
        let sum = sums[r1 * stride + c1] - sums[r0 * stride + c1] - sums[r1 * stride + c0] + sums[r0 * stride + c0];
        let inside = ((c1 - c0) * (r1 - r0)) as f64;
        let missing = (total - inside).max(0.0);
        (sum + missing) / (inside + missing)
    }

    fn knows(&self, r: &Rect) -> bool {
        self.region.grow(0.5).contains(r)
    }

    pub fn coverage(&self, r: &Rect) -> Coverage {
        // A quarter of a line's height is enough to make it hard to read.
        let hits_text = self.text_boxes.iter().any(|b| {
            b.intersection(r).is_some_and(|i| i.w >= 6.0 && i.h >= (b.h * 0.25).max(3.0))
        });
        Coverage {
            hits_text,
            busy: self.mean(&self.busy, r),
            peak: self.mean(&self.peak, r),
            is_known: self.knows(r),
        }
    }
}

/// Edge strength and contrast per cell, 0 to 1.
fn busyness(image: &Image, columns: usize, rows: usize) -> Vec<f32> {
    const PIXELS: usize = 2; // per cell and side
    const SCALE: f32 = 1.0 / 255.0;
    let (w, h) = ((columns * PIXELS).min(image.width), (rows * PIXELS).min(image.height));
    let count = columns * rows;
    let (mut edges, mut sums, mut squares) = (vec![0f32; count], vec![0f32; count], vec![0f32; count]);
    let at = |x: usize, y: usize| f32::from(image.luma[y * image.width + x]);
    for y in 0..h {
        for x in 0..w {
            let cell = y / PIXELS * columns + x / PIXELS;
            let g = at(x, y) * SCALE;
            sums[cell] += g;
            squares[cell] += g * g;
            if y > 0 && y < h - 1 && x > 0 && x < w - 1 {
                let gx = at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1)
                    - at(x - 1, y - 1)
                    - 2.0 * at(x - 1, y)
                    - at(x - 1, y + 1);
                let gy = at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1)
                    - at(x - 1, y - 1)
                    - 2.0 * at(x, y - 1)
                    - at(x + 1, y - 1);
                edges[cell] += gx.hypot(gy) * SCALE;
            }
        }
    }
    let per_cell = (PIXELS * PIXELS) as f32;
    let around = |column: usize, row: usize| {
        let columns_near = column.saturating_sub(1)..(column + 2).min(columns);
        (row.saturating_sub(1)..(row + 2).min(rows))
            .flat_map(move |r| columns_near.clone().map(move |c| r * columns + c))
    };
    let busy: Vec<f32> = (0..count)
        .map(|i| {
            let (mut s, mut s2, mut n) = (0.0, 0.0, 0.0);
            for j in around(i % columns, i / columns) {
                s += sums[j];
                s2 += squares[j];
                n += per_cell;
            }
            let mean = s / n;
            let deviation = (s2 / n - mean * mean).max(0.0).sqrt();
            let edge = ((edges[i] / per_cell - 0.04) / 0.55).clamp(0.0, 1.0);
            let contrast = ((deviation - 0.03) / 0.22).clamp(0.0, 1.0);
            edge.max(0.85 * contrast)
        })
        .collect();
    // Grow by one cell, so the notch keeps a little distance.
    (0..count).map(|i| around(i % columns, i / columns).map(|j| busy[j]).fold(0.0, f32::max)).collect()
}

/// Boxes around lines of text, in points.
///
/// Letters are what makes brightness flip back and forth many times along a short piece of a row. Cells where
/// that happens are linked into runs along the line. Pictures with fine detail are caught as well, which does
/// no harm: they shouldn't be covered either.
fn find_text(image: &Image, region: Rect) -> Vec<Rect> {
    const SIDE: usize = 4;
    const STEP: i32 = 24; // brightness change that counts as an edge
    const LINK: usize = 4; // cells between words of one line
    let (columns, rows) = (image.width / SIDE, image.height / SIDE);
    if columns < 4 || rows < 2 {
        return Vec::new();
    }
    // Direction changes of strong edges per cell. A border or a gradient has one direction only.
    let mut flips = vec![0u8; columns * rows];
    for y in 0..rows * SIDE {
        let line = &image.luma[y * image.width..][..columns * SIDE];
        let mut last = 0;
        let mut last_x = 0;
        for x in 1..line.len() {
            let step = i32::from(line[x]) - i32::from(line[x - 1]);
            if step.abs() < STEP {
                continue;
            }
            let sign = step.signum();
            if sign == -last && x - last_x <= 6 {
                flips[y / SIDE * columns + x / SIDE] += 1;
            }
            (last, last_x) = (sign, x);
        }
    }
    let is_dense = |c: usize, r: usize| flips[r * columns + c] >= 2;
    let mut boxes: Vec<[usize; 4]> = Vec::new(); // c0, r0, c1, r1 (inclusive)
    for r in 0..rows {
        let mut c = 0;
        while c < columns {
            if !is_dense(c, r) {
                c += 1;
                continue;
            }
            let (start, mut end, mut dense, mut gap) = (c, c, 1, 0);
            while c + 1 < columns && gap <= LINK {
                c += 1;
                if is_dense(c, r) {
                    (end, gap) = (c, 0);
                    dense += 1;
                } else {
                    gap += 1;
                }
            }
            // At least a short word, and not just scattered specks.
            if dense >= 3 && dense * 3 > end - start {
                // A line of text is two to four cells high: extend the box above if it is still thin.
                let above = boxes.iter_mut().rev().take_while(|b| b[3] + 1 >= r).find(|b| {
                    b[3] + 1 == r && b[3] - b[1] < 3 && start <= b[2] && b[0] <= end
                });
                match above {
                    Some(b) => *b = [b[0].min(start), b[1], b[2].max(end), r],
                    None => boxes.push([start, r, end, r]),
                }
            }
            c = end + 1;
        }
    }
    let side = SIDE as f64;
    boxes
        .into_iter()
        .map(|[c0, r0, c1, r1]| {
            let size = ((c1 + 1 - c0) as f64 * side, (r1 + 1 - r0) as f64 * side);
            rect(region.x + c0 as f64 * side, region.y + r0 as f64 * side, size.0, size.1)
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    rect: Rect,
    gap: f64,
}

fn candidates(request: &Request) -> Vec<Candidate> {
    let (w, h, p) = (request.width, request.height, request.cursor);
    let mut out = Vec::with_capacity(GAPS.len() * ANGLES + 8);
    for gap in GAPS {
        for k in 0..ANGLES {
            let (sin, cos) = (k as f64 / ANGLES as f64 * TAU).sin_cos();
            // Distance from the notch's center to its edge in this direction.
            let across = |half: f64, d: f64| if d.abs() > 1e-6 { half / d.abs() } else { f64::INFINITY };
            let d = gap + across(w / 2.0, cos).min(across(h / 2.0, sin));
            out.push(Candidate { rect: Rect::centered(point(p.x + cos * d, p.y + sin * d), w, h), gap });
        }
    }
    let corners = [
        (14.0, 26.0),           // below right, like a tooltip
        (-w / 2.0, 30.0),       // below
        (-w / 2.0, -18.0 - h),  // above
        (10.0, -16.0 - h),      // above right
        (26.0, -h / 2.0),       // right
        (-18.0 - w, -h / 2.0),  // left
        (-10.0 - w, 26.0),      // below left
        (-10.0 - w, -16.0 - h), // above left
    ];
    out.extend(corners.map(|(x, y)| {
        let rect = rect(p.x + x, p.y + y, w, h);
        Candidate { rect, gap: rect.distance_to(p) }
    }));
    out
}

/// Where dictated text is about to appear: around the caret and along its line.
fn caret_zones(caret: &Rect) -> [Rect; 2] {
    let h = caret.h.max(12.0);
    [
        rect(caret.x - 24.0, caret.y - 14.0, caret.w + 48.0, h + 28.0),
        rect(caret.x - 90.0, caret.y - 6.0, 90.0 + 520.0, h + 12.0),
    ]
}

/// `None` if the notch can't be there at all.
fn cost(c: &Candidate, request: &Request, map: &Map) -> Option<f64> {
    let r = &c.rect;
    let guard = CURSOR_GUARD.offset(request.cursor.x, request.cursor.y);
    if !request.work_area.grow(-EDGE_INSET).contains(r) || !map.knows(r) || r.intersection(&guard).is_some() {
        return None;
    }
    let roomy = r.grow(BREATHING_ROOM);
    let text = map.mean(&map.text, &r.grow(TEXT_ROOM));
    let near = r.grow(4.0);
    let caret = map.caret.iter().flat_map(caret_zones).filter_map(|z| near.intersection(&z));
    let caret = caret.map(|i| (i.area() / r.area()).min(1.0)).fold(0.0, f64::max);

    let center = r.center();
    let (vx, vy) = (center.x - request.cursor.x, center.y - request.cursor.y);
    let toward_below_right = (vx + vy) / (vx.hypot(vy).max(1e-6) * std::f64::consts::SQRT_2);

    Some(
        COST_BUSY * map.mean(&map.busy, &roomy)
            + COST_PEAK * map.mean(&map.peak, &roomy)
            + COST_PATH * request.own.map_or(0.0, |own| text_on_the_way(&own, r, map))
            + COST_TEXT * text
            + if text > 0.01 { COST_ANY_TEXT } else { 0.0 }
            + COST_CARET * caret
            + if caret > 0.0 { COST_ANY_CARET } else { 0.0 }
            + COST_DISTANCE * (c.gap / MAX_GAP).min(1.5)
            + COST_DIRECTION * (1.0 - toward_below_right) / 2.0
            + if c.gap < 20.0 { COST_TIGHT } else { 0.0 },
    )
}

/// Share of the flight from `own` to `target` that would pass over text.
fn text_on_the_way(own: &Rect, target: &Rect, map: &Map) -> f64 {
    const SAMPLES: usize = 6;
    let half = own.w / 2.0;
    let from = own.center();
    let mut to = target.center();
    if target.w > own.w {
        to.x = from.x.clamp(target.x + half, target.right() - half);
    }
    let crossing = (1..=SAMPLES).filter(|&k| {
        let t = k as f64 / (SAMPLES + 1) as f64;
        let p = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
        map.mean(&map.text, &Rect::centered(p, own.w, own.h)) > 0.08
    });
    crossing.count() as f64 / SAMPLES as f64
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    /// The current place is good enough.
    Stay,
    Move(Rect),
}

pub fn choose(request: &Request, map: &Map) -> Choice {
    let current = request.current.map(|r| Candidate { rect: r, gap: r.distance_to(request.cursor) });
    let current_cost = current.as_ref().and_then(|c| cost(c, request, map));
    let scored = candidates(request).into_iter().filter_map(|c| Some((cost(&c, request, map)?, c.rect)));
    let Some((best, spot)) = scored.min_by(|a, b| a.0.total_cmp(&b.0)) else {
        // Nothing fits, for example on a tiny screen.
        return if current.is_some() { Choice::Stay } else { Choice::Move(fallback(request)) };
    };
    match current_cost {
        Some(cost) if best >= cost * SWITCH_RATIO || cost - best < SWITCH_FLOOR => Choice::Stay,
        _ => Choice::Move(spot),
    }
}

/// The cheapest spot that is acceptable both now and `ahead` of the cursor's motion.
pub fn choose_ahead(request: &Request, map: &Map, ahead: Point) -> Option<Rect> {
    let mut scored: Vec<_> =
        candidates(request).into_iter().filter_map(|c| Some((cost(&c, request, map)?, c.rect))).collect();
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    let is_fine = |r: &Rect| {
        let c = map.coverage(r);
        c.is_known && !c.must_move()
    };
    scored.into_iter().map(|(_, r)| r).find(|r| is_fine(r) && is_fine(&r.offset(ahead.x, ahead.y)))
}

/// Without a picture of the screen: below right of the cursor, flipped near the edges.
pub fn fallback(request: &Request) -> Rect {
    let (p, w, h) = (request.cursor, request.width, request.height);
    let allowed = request.work_area.grow(-EDGE_INSET);
    let mut x = p.x + 18.0;
    let mut y = p.y + 30.0;
    if x + w > allowed.right() {
        x = p.x - 18.0 - w;
    }
    if y + h > allowed.bottom() {
        y = p.y - 22.0 - h;
    }
    let keep = |v: f64, low: f64, high: f64| v.min(high).max(low);
    rect(keep(x, allowed.x, allowed.right() - w), keep(y, allowed.y, allowed.bottom() - h), w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 };

    /// A white screen with things drawn on it, seen through a request's capture region.
    struct Screen {
        luma: Vec<u8>,
    }

    impl Screen {
        fn new(background: u8) -> Self {
            Self { luma: vec![background; 1920 * 1080] }
        }

        /// Something with the texture of 12-point text: 3-point strokes and gaps, words, 18-point line spacing.
        fn text(mut self, area: Rect, ink: u8) -> Self {
            let mut line = area.y as usize;
            while line + 9 < area.bottom() as usize {
                for x in area.x as usize..area.right() as usize {
                    let in_word = x % 40 < 32;
                    if in_word && x % 5 < 2 {
                        for y in line..line + 9 {
                            self.luma[y * 1920 + x] = ink;
                        }
                    }
                }
                line += 18;
            }
            self
        }

        fn map(&self, request: &Request) -> Map {
            let region = request.capture_region(SCREEN);
            let (w, h) = (region.w as usize, region.h as usize);
            let mut bgra = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                for x in 0..w {
                    let v = self.luma[(y + region.y as usize) * 1920 + x + region.x as usize];
                    bgra.extend([v, v, v, 255]);
                }
            }
            Map::new(&Image::from_bgra(&bgra, w, h, 1.0), region, request.own, None)
        }
    }

    fn request(x: f64, y: f64) -> Request {
        Request {
            cursor: point(x, y),
            width: 360.0,
            height: 40.0,
            work_area: rect(0.0, 0.0, 1920.0, 1040.0),
            current: None,
            own: None,
        }
    }

    fn chosen(request: &Request, map: &Map) -> Rect {
        match choose(request, map) {
            Choice::Move(r) => r,
            Choice::Stay => panic!("stayed"),
        }
    }

    #[test]
    fn an_empty_screen_puts_it_close_and_to_the_right() {
        let r = request(800.0, 500.0);
        let spot = chosen(&r, &Screen::new(255).map(&r));
        assert!(spot.distance_to(r.cursor) < 45.0, "{spot:?}");
        assert!(spot.x > r.cursor.x);
    }

    #[test]
    fn never_covers_text_when_there_is_room_elsewhere() {
        for (background, ink) in [(255, 0), (30, 220), (255, 120)] {
            let text = rect(400.0, 420.0, 900.0, 250.0);
            let screen = Screen::new(background).text(text, ink);
            for (x, y) in [(500.0, 450.0), (800.0, 500.0), (1200.0, 640.0), (800.0, 660.0)] {
                let r = request(x, y);
                let map = screen.map(&r);
                assert!(!map.text_boxes.is_empty());
                let spot = chosen(&r, &map);
                assert!(spot.intersection(&text).is_none(), "{background} {x},{y}: {spot:?}");
                assert!(!map.coverage(&spot).must_move());
                assert!(map.coverage(&rect(600.0, 500.0, 360.0, 40.0)).hits_text);
            }
        }
    }

    #[test]
    fn borders_and_gradients_are_not_text() {
        let mut screen = Screen::new(240);
        for i in 0..1920 * 1080 {
            let (x, y) = (i % 1920, i / 1920);
            if x % 97 == 0 || y % 61 == 0 {
                screen.luma[i] = 120;
            } else {
                screen.luma[i] = (180 + x * 60 / 1920) as u8;
            }
        }
        let r = request(800.0, 500.0);
        assert!(screen.map(&r).text_boxes.is_empty());
    }

    #[test]
    fn stays_when_the_gain_is_small_and_moves_off_text() {
        let mut r = request(800.0, 500.0);
        r.current = Some(rect(830.0, 540.0, 360.0, 40.0));
        assert_eq!(choose(&r, &Screen::new(255).map(&r)), Choice::Stay);
        let screen = Screen::new(255).text(rect(820.0, 530.0, 400.0, 60.0), 0);
        assert!(matches!(choose(&r, &screen.map(&r)), Choice::Move(_)));
    }

    #[test]
    fn its_own_picture_is_ignored_but_not_what_is_under_it() {
        let pill = rect(830.0, 540.0, 200.0, 40.0);
        let mut r = request(800.0, 500.0);
        r.own = Some(pill);
        let mut screen = Screen::new(255).text(pill, 0);
        assert!(!screen.map(&r).text_boxes.is_empty(), "the capture left the notch out");
        // Now the notch is in the picture: black, with something like text in the middle.
        for y in 540..580 {
            for x in 830..1030 {
                let in_text = (554..566).contains(&y) && (850..1010).contains(&x) && x % 5 < 2;
                screen.luma[y * 1920 + x] = if in_text { 230 } else { 8 };
            }
        }
        assert!(screen.map(&r).text_boxes.is_empty());
    }

    #[test]
    fn keeps_clear_of_the_caret_and_of_the_screen_edges() {
        let r = request(800.0, 500.0);
        let mut map = Screen::new(255).map(&r);
        map.caret = Some(rect(820.0, 530.0, 1.0, 18.0));
        let spot = chosen(&r, &map);
        assert!(caret_zones(&map.caret.unwrap()).iter().all(|z| z.intersection(&spot).is_none()));
        for (x, y) in [(3.0, 3.0), (1915.0, 1035.0), (1915.0, 3.0), (3.0, 1035.0), (1919.0, 1079.0)] {
            let r = request(x, y);
            let spot = chosen(&r, &Screen::new(255).map(&r));
            assert!(r.work_area.grow(-EDGE_INSET).contains(&spot), "{spot:?}");
            assert!(r.work_area.grow(-EDGE_INSET).contains(&fallback(&r)));
        }
    }

    #[test]
    fn looks_ahead_of_a_moving_cursor() {
        let screen = Screen::new(255).text(rect(900.0, 400.0, 500.0, 300.0), 0);
        let r = request(840.0, 500.0);
        let map = screen.map(&r);
        let ahead = point(60.0, 0.0);
        let spot = choose_ahead(&r, &map, ahead).unwrap();
        assert!(!map.coverage(&spot.offset(ahead.x, ahead.y)).must_move());
    }

    #[test]
    fn shrinks_high_resolution_captures() {
        let bgra: Vec<u8> = (0..30 * 20).flat_map(|i| if i % 30 < 15 { [0, 0, 0, 255] } else { [255; 4] }).collect();
        let image = Image::from_bgra(&bgra, 30, 20, 1.5);
        assert_eq!((image.width, image.height), (20, 13));
        assert_eq!((image.luma[0], image.luma[19]), (0, 255));
    }
}
