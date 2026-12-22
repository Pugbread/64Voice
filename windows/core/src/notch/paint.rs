//! What the notch looks like: the pill, the waveform and its change into three dots, badges and text.

use std::f64::consts::TAU;

use super::Phase;
use super::layout::{
    BAR_GAP, BAR_WIDTH, BARS, FONT_SIZE, HEIGHT, MARGIN_X, MARGIN_Y, MAX_WIDTH, Metrics, Transcript, WAVE_WIDTH,
};
use super::spring::{Fade, Spring, Value};
use crate::geometry::{Rect, point, rect};
use crate::ui::{Canvas, Color, Fill, Fonts, Shape};

/// Size of the bitmap in points.
pub const PANEL: (f64, f64) = (MAX_WIDTH + 2.0 * MARGIN_X, HEIGHT + 2.0 * MARGIN_Y);

const RED: Color = Color::new(1.0, 0.27, 0.23);
const GREEN: Color = Color::new(0.19, 0.80, 0.35);
const WHITE: Color = Color::gray(1.0);

const BAR_MIN: f64 = 3.0;
const BAR_MAX: f64 = 22.0;

/// The bars, and how they turn into dots.
struct Wave {
    bars: [f64; BARS],
    morph: f64,
    last: f64,
}

impl Wave {
    /// Rectangles relative to the middle of the wave's left edge, with their opacity.
    fn step(&mut self, now: f64, level: f64, is_dots: bool, reduce_motion: bool) -> [(Rect, f32); BARS] {
        // Bell-shaped, and every bar swings to its own rhythm so they never move in lockstep.
        const ENVELOPE: [f64; BARS] = [0.42, 0.6, 0.78, 0.93, 1.0, 0.9, 0.76, 0.58, 0.4];
        const FAST: [f64; BARS] = [7.3, 9.1, 6.2, 8.4, 10.3, 7.7, 9.6, 6.8, 8.9];
        const SLOW: [f64; BARS] = [3.1, 4.4, 2.7, 3.9, 2.3, 4.8, 3.3, 2.9, 4.1];
        const PHASE: [f64; BARS] = [0.0, 1.7, 3.1, 0.9, 2.4, 4.0, 5.2, 1.2, 3.6];
        const DOT: f64 = 5.5;
        const DOT_PITCH: f64 = 9.0;

        let dt = (now - self.last).clamp(0.0, 0.05);
        self.last = now;
        self.morph += (f64::from(u8::from(is_dots)) - self.morph) * (1.0 - (-dt / 0.11).exp());
        let m = self.morph;
        let loudness = (level * 1.05).clamp(0.0, 1.0);
        std::array::from_fn(|i| {
            let swing = 0.62
                + 0.38 * (0.5 + 0.25 * (now * FAST[i] + PHASE[i]).sin() + 0.25 * (now * SLOW[i] + PHASE[i] * 1.3).sin());
            let target = loudness * ENVELOPE[i] * if reduce_motion { 0.85 } else { swing };
            let time = if target > self.bars[i] { 0.05 } else { 0.16 };
            self.bars[i] += (target - self.bars[i]) * (1.0 - (-dt / time).exp());
            let bar = self.bars[i];

            // In silence a calm ripple shows that it is listening.
            let ripple = if reduce_motion { 0.0 } else { 0.55 + 0.55 * (now * 3.2 - i as f64 * 0.55).sin() };
            let bar_height = BAR_MIN + ripple * (1.0 - bar * 4.0).max(0.0) + (BAR_MAX - BAR_MIN) * bar;
            let bar_x = i as f64 * (BAR_WIDTH + BAR_GAP) + BAR_WIDTH / 2.0;

            let dot = i * 3 / BARS;
            let pulse =
                if reduce_motion { 0.6 } else { 0.5 + 0.5 * (now * TAU / 1.05 - dot as f64 * 1.15).sin() };
            let dot_size = DOT * (0.78 + 0.22 * pulse);
            let dot_x = WAVE_WIDTH / 2.0 + (dot as f64 - 1.0) * DOT_PITCH;

            let mix = |a: f64, b: f64| a + (b - a) * m;
            let (w, h) = (mix(BAR_WIDTH, dot_size), mix(bar_height, dot_size));
            // Three bars end up on top of each other in each dot; only one may show there or the edges get rough.
            let is_extra = i % 3 != 1;
            let opacity = mix(0.95, if is_extra { 0.0 } else { 0.38 + 0.6 * pulse });
            (Rect::centered(point(mix(bar_x, dot_x), 0.0), w, h), opacity as f32)
        })
    }
}

/// The visible contents of the notch.
pub struct Notch {
    fonts: Fonts,
    phase: Phase,
    metrics: Metrics,
    transcript: Transcript,
    /// Keeps the words that were there in place at first, then lets them slide.
    line_shift: Value,
    error_width: f64,
    message: String,
    wave: Wave,
    level: f64,
    reduce_motion: bool,

    dot: Fade,
    bars: Fade,
    badge: Fade,
    badge_is_error: bool,
    badge_since: f64,
    line: Fade,
    line_dim: Fade,
    error: Fade,

    last: f64,
    layer: Canvas,
}

impl Notch {
    pub fn new(fonts: Fonts) -> Self {
        Self {
            fonts,
            phase: Phase::Listening,
            metrics: Metrics::new(&Phase::Listening, 0.0),
            transcript: Transcript::default(),
            line_shift: Value::default(),
            error_width: 0.0,
            message: String::new(),
            wave: Wave { bars: [0.0; BARS], morph: 0.0, last: 0.0 },
            level: 0.0,
            reduce_motion: false,
            dot: Fade::new(1.0),
            bars: Fade::new(1.0),
            badge: Fade::new(0.0),
            badge_is_error: false,
            badge_since: 0.0,
            line: Fade::new(1.0),
            line_dim: Fade::new(0.0),
            error: Fade::new(0.0),
            last: 0.0,
            layer: Canvas::new(0, 0, 1.0),
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Width the pill should have.
    pub fn width(&self) -> f64 {
        self.metrics.width()
    }

    pub fn has_text(&self) -> bool {
        !self.transcript.words.is_empty()
    }

    /// Starts over with nothing carried over from the last time.
    pub fn reset(&mut self, phase: Phase, reduce_motion: bool, now: f64) {
        self.transcript = Transcript::default();
        self.line_shift = Value::default();
        self.wave = Wave { bars: [0.0; BARS], morph: 0.0, last: now };
        self.level = 0.0;
        self.reduce_motion = reduce_motion;
        self.last = now;
        self.set_phase(phase, now);
        for fade in [&mut self.dot, &mut self.bars, &mut self.badge, &mut self.line, &mut self.line_dim, &mut self.error] {
            *fade = Fade::new(fade.at(f64::INFINITY));
        }
    }

    pub fn set_phase(&mut self, phase: Phase, now: f64) {
        let is_active = matches!(phase, Phase::Listening | Phase::Transcribing);
        let to = |fade: &mut Fade, on: bool| {
            let target = f64::from(u8::from(on));
            if fade.at(f64::INFINITY) != target {
                fade.ease_out(target, if on { 0.28 } else { 0.16 }, now);
            }
        };
        to(&mut self.dot, phase == Phase::Listening);
        to(&mut self.bars, is_active);
        to(&mut self.badge, !is_active);
        to(&mut self.line, is_active);
        to(&mut self.line_dim, phase == Phase::Transcribing);
        to(&mut self.error, matches!(phase, Phase::Error(_)));
        if !is_active {
            self.badge_is_error = phase != Phase::Done;
            self.badge_since = now;
        }
        if let Phase::Error(message) = &phase {
            self.message = self.shortened(message);
            self.error_width = self.fonts.width(&self.message, FONT_SIZE).ceil();
        }
        self.phase = phase;
        self.update_metrics();
    }

    /// Cuts a message off with an ellipsis where the pill ends.
    fn shortened(&self, message: &str) -> String {
        let room = MAX_WIDTH - Metrics::new(&Phase::Error(String::new()), 0.0).width() - 9.0;
        let mut text = message.to_owned();
        while self.fonts.width(&text, FONT_SIZE) > room && text.chars().count() > 1 {
            let cut = text.trim_end_matches('…').trim_end();
            let end = cut.char_indices().next_back().map_or(0, |(i, _)| i);
            text = format!("{}…", cut[..end].trim_end());
        }
        text
    }

    /// Live transcript; empty clears it.
    pub fn set_transcript(&mut self, text: &str, now: f64) {
        let fonts = &self.fonts;
        let grown = self.transcript.update(text, now, |t| fonts.width(t, FONT_SIZE));
        self.line_shift.value += grown.min(MAX_WIDTH);
        self.update_metrics();
    }

    fn update_metrics(&mut self) {
        let text = match self.phase {
            Phase::Error(_) => self.error_width,
            _ => self.transcript.width(),
        };
        self.metrics = Metrics::new(&self.phase, text);
    }

    /// 0 to 1, from the microphone.
    pub fn set_level(&mut self, level: f32) {
        self.level = if level.is_finite() { f64::from(level) } else { 0.0 };
    }

    /// Paints the notch into a bitmap of `PANEL` size; `width` is the pill's width right now, `scale` its size
    /// while it appears or leaves, `dpi` the pixels per point.
    pub fn paint(&mut self, canvas: &mut Canvas, now: f64, width: f64, scale: f64, dpi: f64) {
        let (w, h) = ((PANEL.0 * dpi).ceil() as usize, (PANEL.1 * dpi).ceil() as usize);
        canvas.reset(w, h, dpi);
        if (scale - 1.0).abs() < 0.002 {
            self.paint_pill(canvas, now, width);
        } else {
            let mut layer = std::mem::replace(&mut self.layer, Canvas::new(0, 0, 1.0));
            layer.reset(w, h, dpi);
            self.paint_pill(&mut layer, now, width);
            canvas.draw_scaled(&layer, scale, 0.0, 1.0);
            self.layer = layer;
        }
    }

    fn paint_pill(&mut self, c: &mut Canvas, now: f64, width: f64) {
        let dt = (now - self.last).clamp(0.0, 0.05);
        self.last = now;
        self.line_shift.step(0.0, dt, Spring::LAYOUT);

        let left = (PANEL.0 - width) / 2.0;
        let (top, middle, bottom) = (MARGIN_Y, MARGIN_Y + HEIGHT / 2.0, MARGIN_Y + HEIGHT);
        let pill = rect(left, top, width, HEIGHT);
        let shape = Shape::capsule(pill);
        let black = Color::gray(0.0);
        c.shadow(Shape::capsule(pill.offset(0.0, 6.0)), 7.5, black.alpha(0.32));
        c.shadow(Shape::capsule(pill.offset(0.0, 0.5)), 0.8, black.alpha(0.22));
        c.fill(shape, Color::gray(0.015));
        // A faint glow along the top gives the pill an edge on dark backgrounds.
        c.fill(shape, Fill::Vertical(WHITE.alpha(0.075), WHITE.alpha(0.0), top, middle));
        let error = self.error.at(now) as f32;
        if error > 0.0 {
            c.fill(shape, Fill::Glow(RED.alpha(0.30 * error), point(left, middle), 150.0));
        }
        c.stroke(shape, 0.75, Fill::Vertical(WHITE.alpha(0.24), WHITE.alpha(0.07), top, bottom));

        let m = self.metrics;
        self.paint_dot(c, now, left + 16.0 + 4.0, middle);
        self.paint_wave(c, now, left, middle);
        self.paint_badge(c, now, left + 9.0 + 11.0, middle);
        // Baseline that centres capital letters.
        let baseline = middle + FONT_SIZE * 0.36;
        let end = left + width - m.pad_trailing;
        self.paint_line(c, now, left + m.text_x(), end, baseline);
        if error > 0.0 {
            let limit = left + width - 8.0;
            let fade = |x: f64| if x < limit { 1.0 } else { 0.0 };
            self.fonts.draw(c, &self.message, (left + 40.0, baseline), FONT_SIZE, WHITE.alpha(0.92 * error), fade);
        }
    }

    fn paint_dot(&self, c: &mut Canvas, now: f64, x: f64, y: f64) {
        let p = self.dot.at(now);
        if p <= 0.0 {
            return;
        }
        let (center, size, alpha) = (point(x, y), 0.25 + 0.75 * p, p as f32);
        if !self.reduce_motion {
            let t = (now / 1.8).fract();
            let spread = 1.0 - (1.0 - t).powi(4);
            let halo = Shape::circle(center, 4.0 * size * (1.0 + 1.15 * spread));
            c.fill(halo, RED.alpha(0.45 * (1.0 - spread as f32) * alpha));
        }
        let dot = Shape::circle(center, 4.0 * size);
        c.shadow(dot, 2.0, RED.alpha(0.5 * alpha));
        c.fill(dot, RED.alpha(alpha));
    }

    fn paint_wave(&mut self, c: &mut Canvas, now: f64, left: f64, y: f64) {
        let bars = self.wave.step(now, self.level, self.phase != Phase::Listening, self.reduce_motion);
        let p = self.bars.at(now);
        if p <= 0.0 {
            return;
        }
        // From its place after the recording dot to the start of the pill.
        let listening = Metrics::new(&Phase::Listening, 0.0);
        let dots = Metrics::new(&Phase::Transcribing, 0.0);
        let from = listening.center_x();
        let to = dots.center_x() + (dots.center - WAVE_WIDTH) / 2.0;
        let x = left + from + (to - from) * self.wave.morph;
        let size = 0.25 + 0.75 * p;
        for (bar, alpha) in bars {
            let bar = Rect::centered(point(x + bar.center().x, y), bar.w * size, bar.h * size);
            c.fill(Shape::capsule(bar), WHITE.alpha(alpha * p as f32));
        }
    }

    fn paint_badge(&self, c: &mut Canvas, now: f64, x: f64, y: f64) {
        let p = self.badge.at(now);
        if p <= 0.0 {
            return;
        }
        let (size, alpha) = (0.25 + 0.75 * p, p as f32);
        let at = |dx: f64, dy: f64| point(x + dx * size, y + dy * size);
        let color = if self.badge_is_error { RED } else { GREEN };
        c.fill(Shape::circle(at(0.0, 0.0), 11.0 * size), color.alpha(alpha));
        let white = WHITE.alpha(alpha);
        if self.badge_is_error {
            c.fill(Shape::Line(at(0.0, -4.6), at(0.0, 0.9), 2.2 * size), white);
            c.fill(Shape::circle(at(0.0, 4.6), 1.35 * size), white);
            return;
        }
        // The check mark draws itself.
        let t = if self.reduce_motion { 1.0 } else { ((now - self.badge_since - 0.1) / 0.26).clamp(0.0, 1.0) };
        let drawn = 1.0 - (1.0 - t).powi(3);
        let (a, b, d) = ((-5.25, 0.65), (-1.65, 4.25), (4.75, -3.75));
        let corner = 0.36;
        let toward = |from: (f64, f64), to: (f64, f64), t: f64| at(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        if drawn > 0.0 {
            c.fill(Shape::Line(at(a.0, a.1), toward(a, b, (drawn / corner).min(1.0)), 2.3 * size), white);
        }
        if drawn > corner {
            c.fill(Shape::Line(at(b.0, b.1), toward(b, d, (drawn - corner) / (1.0 - corner)), 2.3 * size), white);
        }
    }

    /// The transcript: its end stays at the right, older words slide out to the left under a fade.
    fn paint_line(&self, c: &mut Canvas, now: f64, start: f64, end: f64, baseline: f64) {
        let visible = self.line.at(now);
        if visible <= 0.0 || self.transcript.words.is_empty() || end <= start {
            return;
        }
        let brightness = 0.93 + (0.55 - 0.93) * self.line_dim.at(now);
        let overflows = self.metrics.text_overflows;
        let fade = |x: f64| {
            let left = if overflows { ((x - start) / 30.0).clamp(0.0, 1.0) } else { f64::from(u8::from(x > start - 2.0)) };
            left * ((end + 13.0 - x) / 13.0).clamp(0.0, 1.0)
        };
        let mut x = end - self.transcript.width() + self.line_shift.value;
        if !overflows {
            // While the pill is still growing the words are already where they belong.
            x = x.max(start);
        }
        for word in &self.transcript.words {
            let age = ((now - word.since) / 0.25).clamp(0.0, 1.0);
            let color = WHITE.alpha((brightness * visible * age) as f32);
            if x < end + 13.0 && x + word.width > start - 2.0 {
                self.fonts.draw(c, &word.text, (x, baseline), FONT_SIZE, color, fade);
            }
            x += word.width + self.transcript.space;
        }
    }
}
