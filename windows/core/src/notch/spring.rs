//! Motion: springs in SwiftUI's terms (response and damping) and simple timed fades. The parameters are
//! those of the Mac app, so both move alike.

use std::f64::consts::TAU;

use crate::geometry::{Point, point};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub response: f64,
    pub damping: f64,
}

const fn spring(response: f64, damping: f64) -> Spring {
    Spring { response, damping }
}

impl Spring {
    /// The flight out of the cursor: a small overshoot, like a thrown object settling.
    pub const ENTRANCE: Self = spring(0.5, 0.74);
    /// Trailing the cursor: critically damped, so it never swings when the cursor stops.
    pub const FOLLOW: Self = spring(0.26, 1.0);
    /// Moving to a better spot.
    pub const RELOCATE: Self = spring(0.46, 0.88);
    /// Getting off text that appeared underneath.
    pub const ESCAPE: Self = spring(0.32, 0.92);
    /// Width changes as the transcript grows.
    pub const LAYOUT: Self = spring(0.42, 0.86);
    /// Changes between waveform, dots, check mark and error.
    pub const PHASE: Self = spring(0.38, 0.82);
    /// The short drift toward the cursor at the end.
    pub const EXIT_DRIFT: Self = spring(0.32, 1.0);
    /// With animations turned off in Windows: no travel, just stay put.
    pub const REDUCED: Self = spring(0.12, 1.0);
}

/// A damped oscillator advanced with its exact solution, so any frame rate gives the same curve.
#[derive(Clone, Copy, Debug, Default)]
pub struct Value {
    pub value: f64,
    pub velocity: f64,
}

impl Value {
    pub fn new(value: f64) -> Self {
        Self { value, velocity: 0.0 }
    }

    /// `dt` in seconds. Springs here are never over-damped.
    pub fn step(&mut self, target: f64, dt: f64, spring: Spring) {
        if dt <= 0.0 {
            return;
        }
        let (x0, v0) = (self.value - target, self.velocity);
        let omega = TAU / spring.response.max(0.001);
        let zeta = spring.damping.clamp(0.0, 1.0);
        let (x, v);
        if zeta > 0.999 {
            let e = (-omega * dt).exp();
            let b = v0 + omega * x0;
            x = (x0 + b * dt) * e;
            v = (v0 - omega * b * dt) * e;
        } else {
            let a = zeta * omega;
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let e = (-a * dt).exp();
            let (s, c) = (wd * dt).sin_cos();
            x = e * (x0 * c + (v0 + a * x0) / wd * s);
            v = e * (v0 * c - (a * v0 + omega * omega * x0) / wd * s);
        }
        self.value = target + x;
        self.velocity = v;
    }

    pub fn is_settled(&self, target: f64) -> bool {
        (self.value - target).abs() < 0.05 && self.velocity.abs() < 0.5
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Position {
    pub x: Value,
    pub y: Value,
}

impl Position {
    pub fn new(p: Point) -> Self {
        Self { x: Value::new(p.x), y: Value::new(p.y) }
    }

    pub fn step(&mut self, target: Point, dt: f64, spring: Spring) {
        self.x.step(target.x, dt, spring);
        self.y.step(target.y, dt, spring);
    }

    pub fn point(&self) -> Point {
        point(self.x.value, self.y.value)
    }
}

/// A fade over a fixed time.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fade {
    from: f64,
    to: f64,
    start: f64,
    duration: f64,
    eases_in: bool,
}

impl Fade {
    pub fn new(value: f64) -> Self {
        Self { from: value, to: value, ..Self::default() }
    }

    pub fn at(&self, now: f64) -> f64 {
        if self.duration <= 0.0 {
            return self.to;
        }
        let u = ((now - self.start) / self.duration).clamp(0.0, 1.0);
        let eased = if self.eases_in { u * u } else { 1.0 - (1.0 - u).powi(3) };
        self.from + (self.to - self.from) * eased
    }

    pub fn ease_out(&mut self, to: f64, duration: f64, now: f64) {
        *self = Self { from: self.at(now), to, start: now, duration, eases_in: false };
    }

    pub fn ease_in(&mut self, to: f64, duration: f64, now: f64) {
        *self = Self { from: self.at(now), to, start: now, duration, eases_in: true };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rate_does_not_change_the_curve() {
        for s in [Spring::ENTRANCE, Spring::FOLLOW, Spring::ESCAPE] {
            let run = |dt: f64| {
                let mut v = Value::new(0.0);
                for _ in 0..(0.24 / dt).round() as usize {
                    v.step(100.0, dt, s);
                }
                v.value
            };
            assert!((run(1.0 / 125.0) - run(0.03)).abs() < 1e-6);
        }
    }

    #[test]
    fn springs_arrive_and_only_the_entrance_overshoots() {
        for (s, overshoots) in [(Spring::ENTRANCE, true), (Spring::FOLLOW, false)] {
            let (mut v, mut highest) = (Value::new(0.0), 0f64);
            for _ in 0..240 {
                v.step(100.0, 1.0 / 120.0, s);
                highest = highest.max(v.value);
            }
            assert!(v.is_settled(100.0));
            assert_eq!(highest > 101.0, overshoots, "{highest}");
        }
    }

    #[test]
    fn fades_start_where_the_last_one_was() {
        let mut f = Fade::new(0.0);
        f.ease_out(1.0, 0.2, 10.0);
        assert_eq!((f.at(9.0), f.at(10.2)), (0.0, 1.0));
        let middle = f.at(10.05);
        f.ease_in(0.0, 0.1, 10.05);
        assert!((f.at(10.05) - middle).abs() < 1e-9);
        assert_eq!(f.at(11.0), 0.0);
    }
}
