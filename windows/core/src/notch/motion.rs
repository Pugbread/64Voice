//! Where the notch is at any moment: born at the cursor, flying to a free spot, trailing the cursor, getting
//! out of the way of text, and drifting back when it is done.
//!
//! Positions are points on the monitor the notch is on. Horizontally the springs act on the edge of the pill
//! that faces the cursor, so a growing transcript extends the pill away from it.

use super::layout::{HEIGHT, MAX_WIDTH};
use super::spring::{Fade, Position, Spring, Value};
use crate::geometry::{Point, Rect, point, rect};
use crate::placement::{self, CURSOR_GUARD, Choice, Coverage, EDGE_INSET, Image, Map, Request};

/// The monitor the cursor is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub id: u64,
    pub bounds: Rect,
    /// Without the taskbar.
    pub work_area: Rect,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub follow_cursor: bool,
    /// Look at the screen to find a free spot.
    pub smart_placement: bool,
    /// Animations are turned off in Windows.
    pub reduce_motion: bool,
}

/// How to draw the notch right now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub screen: u64,
    pub center: Point,
    pub width: f64,
    pub scale: f64,
    pub opacity: f64,
    /// Sideways offset while shaking its head at an error.
    pub shake: f64,
}

/// A request to look at a part of the screen.
#[derive(Clone, Debug)]
pub struct Look {
    pub ticket: u64,
    pub screen: u64,
    pub region: Rect,
    own: Option<Rect>,
    purpose: Purpose,
}

#[derive(Clone, Debug)]
enum Purpose {
    Place(Request),
    /// Check that nothing important has appeared where the notch is.
    Watch(Rect),
}

pub enum Seen {
    Placed(Map, Choice),
    Watched(Coverage),
    /// The screen could not be captured.
    Nothing,
}

impl Look {
    /// The text caret matters only when choosing a place.
    pub fn wants_caret(&self) -> bool {
        matches!(self.purpose, Purpose::Place(_))
    }

    /// `image` shows `region` at one pixel per point. Takes a few milliseconds.
    pub fn judge(&self, image: &Image, caret: Option<Rect>) -> Seen {
        let caret = caret.filter(|c| c.grow(1.0).intersection(&self.region).is_some());
        let map = Map::new(image, self.region, self.own, caret);
        match &self.purpose {
            Purpose::Watch(slot) => Seen::Watched(map.coverage(slot)),
            Purpose::Place(request) => {
                let choice = placement::choose(request, &map);
                Seen::Placed(map, choice)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    Hidden,
    Entering,
    Visible,
    Exiting,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    ticket: u64,
    since: f64,
    is_place: bool,
    /// The current spot is unacceptable, so there is no preference for staying.
    is_forced: bool,
    base: Point,
    cursor: Point,
}

/// How long the first flight may wait for a picture of the screen.
const LOOK_BUDGET: f64 = 0.07;
const LOOK_BUDGET_REDUCED: f64 = 0.25;
/// Time between any two looks at the screen.
const LOOK_SPACING: f64 = 0.25;
const PLACE_SPACING: f64 = 0.4;
const WATCH_INTERVAL: f64 = 0.5;
const FORCED_COOLDOWN: f64 = 1.5;
/// A look that takes longer than this is given up.
const LOOK_TIMEOUT: f64 = 3.0;

pub struct Motion {
    presence: Presence,
    screen: Screen,
    options: Options,
    last_tick: f64,
    cursor: Point,
    velocity: Point,
    /// The cursor-side edge (or the centre) of the pill, and which one it is: 1 left edge, -1 right edge, 0 centre.
    anchor: Position,
    side: f64,
    spring: Spring,
    spring_until: f64,
    width: Value,
    width_target: f64,
    width_spring: Spring,
    /// Resting place of the anchor relative to the cursor, or to `frozen` when not following it.
    offset: Point,
    frozen: Point,
    exit_target: Point,

    scale: Value,
    scale_target: f64,
    scale_spring: Spring,
    opacity: Fade,
    shake_from: Option<f64>,

    launched: bool,
    launch_at: f64,
    entered_at: f64,
    hide_at: Option<f64>,
    exit_ends: f64,
    hop_at: Option<f64>,
    blink_at: Option<f64>,

    /// The pill is going to grow to its full width.
    is_growing: bool,
    /// The final check mark never moves.
    is_pinned: bool,
    next_ticket: u64,
    pending: Option<Pending>,
    outbox: Option<Look>,
    map: Option<(Map, u64)>,
    wants_place: bool,
    last_look: f64,
    last_place: f64,
    last_place_cursor: Point,
    last_place_width: f64,
    last_watch: f64,
    last_prediction: f64,
    predicted_at: Point,
    forced_at: f64,
    forced_cursor: Point,
    /// No good spot was found: stay on the least bad one for a while.
    settle_until: f64,
}

impl Default for Motion {
    fn default() -> Self {
        let zero = Point::default();
        Self {
            presence: Presence::Hidden,
            screen: Screen { id: 0, bounds: Rect::default(), work_area: Rect::default() },
            options: Options { follow_cursor: true, smart_placement: true, reduce_motion: false },
            last_tick: 0.0,
            cursor: zero,
            velocity: zero,
            anchor: Position::default(),
            side: 0.0,
            spring: Spring::FOLLOW,
            spring_until: 0.0,
            width: Value::new(HEIGHT),
            width_target: HEIGHT,
            width_spring: Spring::PHASE,
            offset: zero,
            frozen: zero,
            exit_target: zero,
            scale: Value::new(0.2),
            scale_target: 0.2,
            scale_spring: ENTRANCE_SCALE,
            opacity: Fade::new(0.0),
            shake_from: None,
            launched: false,
            launch_at: 0.0,
            entered_at: 0.0,
            hide_at: None,
            exit_ends: 0.0,
            hop_at: None,
            blink_at: None,
            is_growing: false,
            is_pinned: false,
            next_ticket: 0,
            pending: None,
            outbox: None,
            map: None,
            wants_place: false,
            last_look: 0.0,
            last_place: 0.0,
            last_place_cursor: zero,
            last_place_width: 0.0,
            last_watch: 0.0,
            last_prediction: 0.0,
            predicted_at: zero,
            forced_at: f64::NEG_INFINITY,
            forced_cursor: zero,
            settle_until: 0.0,
        }
    }
}

const ENTRANCE_SCALE: Spring = Spring { response: 0.46, damping: 0.66 };

impl Motion {
    pub fn is_hidden(&self) -> bool {
        self.presence == Presence::Hidden
    }

    /// Appears at the cursor, or comes back if it was just leaving.
    pub fn show(&mut self, now: f64, cursor: Point, screen: Screen, options: Options) {
        self.hide_at = None;
        match self.presence {
            Presence::Hidden => {
                self.options = options;
                self.last_tick = 0.0;
                self.width = Value::new(self.width_target);
                self.enter(now, cursor, screen);
            }
            Presence::Exiting => self.return_from_exit(now),
            Presence::Entering | Presence::Visible => {}
        }
    }

    /// Leaves after a while. Measured in frames shown, so a slow start doesn't cut the message short.
    pub fn hide_after(&mut self, seconds: f64, now: f64) {
        if matches!(self.presence, Presence::Entering | Presence::Visible) {
            self.hide_at = Some(now + seconds);
        }
    }

    /// Tells how wide the pill should be now, and whether it is about to grow much wider.
    pub fn set_width(&mut self, width: f64, spring: Spring, is_growing: bool, is_pinned: bool) {
        self.width_target = width;
        self.width_spring = spring;
        self.is_growing = is_growing;
        self.is_pinned = is_pinned;
    }

    pub fn shake(&mut self, now: f64) {
        if !self.options.reduce_motion && !self.is_hidden() {
            self.shake_from = Some(now + 0.06);
        }
    }

    /// The next look at the screen, if one is due. Answer with `seen`.
    pub fn take_look(&mut self) -> Option<Look> {
        self.outbox.take()
    }

    fn enter(&mut self, now: f64, cursor: Point, screen: Screen) {
        self.presence = Presence::Entering;
        self.screen = screen;
        (self.cursor, self.frozen, self.velocity) = (cursor, cursor, Point::default());
        self.side = 0.0;
        self.anchor = Position::new(cursor);
        (self.launched, self.hop_at, self.blink_at, self.shake_from) = (false, None, None, None);
        self.scale = Value::new(if self.options.reduce_motion { 1.0 } else { 0.2 });
        self.scale_target = self.scale.value;
        self.opacity = Fade::new(0.0);
        self.forget_looks();
        self.map = None;
        (self.settle_until, self.forced_at) = (0.0, f64::NEG_INFINITY);
        self.predicted_at = cursor;
        self.last_watch = now;

        let slot = placement::fallback(&self.request(cursor, None));
        self.adopt(slot, cursor);
        self.launch_at = now;
        if self.options.smart_placement {
            self.ask_for_place(now, false, None);
            self.launch_at += if self.options.reduce_motion { LOOK_BUDGET_REDUCED } else { LOOK_BUDGET };
        }
    }

    fn launch(&mut self, now: f64) {
        self.launched = true;
        self.entered_at = now + 0.7;
        if self.options.reduce_motion {
            self.anchor = Position::new(self.resting(now));
            self.spring = Spring::REDUCED;
            self.opacity.ease_out(1.0, 0.2, now);
        } else {
            (self.spring, self.spring_until) = (Spring::ENTRANCE, self.entered_at);
            (self.scale_target, self.scale_spring) = (1.0, ENTRANCE_SCALE);
            self.opacity.ease_out(1.0, 0.14, now);
        }
    }

    fn leave(&mut self, now: f64) {
        self.presence = Presence::Exiting;
        (self.hop_at, self.blink_at, self.hide_at) = (None, None, None);
        self.forget_looks();
        let center = self.center();
        let distance = center.distance(self.cursor);
        self.exit_target = self.anchor.point();
        if self.options.reduce_motion || !self.launched {
            self.opacity.ease_out(0.0, 0.18, now);
            self.exit_ends = now + 0.18;
        } else {
            if distance > 1.0 {
                let drift = (distance * 0.25).min(18.0) / distance;
                self.exit_target.x += (self.cursor.x - center.x) * drift;
                self.exit_target.y += (self.cursor.y - center.y) * drift;
            }
            (self.scale_target, self.scale_spring) = (0.6, Spring { response: 0.3, damping: 1.0 });
            self.opacity.ease_in(0.0, 0.16, now);
            self.exit_ends = now + 0.2;
        }
    }

    fn return_from_exit(&mut self, now: f64) {
        if self.launched {
            self.presence = Presence::Visible;
            self.spring = if self.options.reduce_motion { Spring::REDUCED } else { Spring::RELOCATE };
            self.spring_until = now + 0.5;
            (self.scale_target, self.scale_spring) = (1.0, Spring { response: 0.4, damping: 0.72 });
            self.opacity.ease_out(1.0, 0.15, now);
        } else {
            self.presence = Presence::Entering;
            self.launch_at = now;
        }
        self.wants_place = true;
    }

    /// The cursor went to another monitor: fade out here and start again there.
    fn hop(&mut self, now: f64) {
        self.forget_looks();
        self.hop_at = Some(now + 0.13);
        self.opacity.ease_in(0.0, 0.12, now);
        if !self.options.reduce_motion {
            (self.scale_target, self.scale_spring) = (0.6, Spring { response: 0.25, damping: 1.0 });
        }
    }

    /// Advances to `now` (seconds on any steady clock). `None` once it is gone.
    pub fn tick(&mut self, now: f64, cursor: Point, screen: Screen, options: Options) -> Option<Frame> {
        if self.is_hidden() {
            return None;
        }
        let dt = if self.last_tick == 0.0 { 1.0 / 120.0 } else { (now - self.last_tick).clamp(0.0, 0.05) };
        self.last_tick = now;
        self.options = options;

        if screen.id == self.screen.id {
            self.screen = screen;
            if dt > 0.0 {
                let mix = |old: f64, step: f64| old * 0.7 + step / dt * 0.3;
                self.velocity =
                    point(mix(self.velocity.x, cursor.x - self.cursor.x), mix(self.velocity.y, cursor.y - self.cursor.y));
            }
            self.cursor = cursor;
        } else if options.follow_cursor && self.hop_at.is_none() && self.is_settled_in() {
            self.hop(now);
        }

        if self.hide_at.is_some_and(|t| now >= t) && self.presence != Presence::Exiting {
            self.leave(now);
        }
        if self.presence == Presence::Exiting && now >= self.exit_ends {
            self.presence = Presence::Hidden;
            self.forget_looks();
            return None;
        }
        if self.hop_at.is_some_and(|t| now >= t) {
            self.enter(now, cursor, screen);
        }
        if self.presence == Presence::Entering && self.hop_at.is_none() {
            if !self.launched && now >= self.launch_at {
                self.launch(now);
            } else if self.launched && now >= self.entered_at {
                self.presence = Presence::Visible;
            }
        }
        if self.blink_at.is_some_and(|t| now >= t) && self.is_settled_in() {
            self.blink_at = None;
            self.anchor = Position::new(self.resting(now));
            self.opacity.ease_out(1.0, 0.15, now);
        }
        if self.spring_until > 0.0 && now >= self.spring_until {
            self.spring = if self.options.reduce_motion { Spring::REDUCED } else { Spring::FOLLOW };
            self.spring_until = 0.0;
        }

        if self.presence == Presence::Exiting {
            self.anchor.step(self.exit_target, dt, Spring::EXIT_DRIFT);
        } else if self.launched && self.hop_at.is_none() {
            let target = self.resting(now);
            // While blinking to a new place, stay put.
            if self.blink_at.is_none() {
                self.anchor.step(target, dt, self.spring);
            }
        }
        self.width.step(self.width_target, dt, self.width_spring);
        self.scale.step(self.scale_target, dt, self.scale_spring);

        self.maybe_look(now);
        Some(Frame {
            screen: self.screen.id,
            center: self.center(),
            width: self.width.value.max(HEIGHT * 0.9),
            scale: self.scale.value.max(0.01),
            opacity: self.opacity.at(now).clamp(0.0, 1.0),
            shake: self.shake_offset(now),
        })
    }

    fn shake_offset(&self, now: f64) -> f64 {
        let t = now - self.shake_from.unwrap_or(f64::INFINITY);
        if (0.0..0.5).contains(&t) { 7.0 * (-t / 0.13).exp() * (std::f64::consts::TAU * 11.0 * t).sin() } else { 0.0 }
    }

    /// Flying or resting, as opposed to not started, leaving or changing monitors.
    fn is_settled_in(&self) -> bool {
        self.launched && self.hop_at.is_none() && matches!(self.presence, Presence::Entering | Presence::Visible)
    }

    fn center(&self) -> Point {
        point(self.anchor.x.value + self.side * self.width.value / 2.0, self.anchor.y.value)
    }

    fn pill(&self) -> Rect {
        Rect::centered(self.center(), self.width.value, HEIGHT)
    }

    /// What the offset is relative to.
    fn base(&self) -> Point {
        if self.options.follow_cursor { self.cursor } else { self.frozen }
    }

    /// Resting pill at its final width for an anchor position, kept on the screen.
    fn resting_pill(&self, base: Point, offset: Point, side: f64) -> Rect {
        let w = self.width_target;
        let center = point(base.x + offset.x + side * w / 2.0, base.y + offset.y);
        self.keep_on_screen(Rect::centered(center, w, HEIGHT))
    }

    fn keep_on_screen(&self, r: Rect) -> Rect {
        let allowed = self.screen.work_area.grow(-EDGE_INSET);
        let keep = |v: f64, size: f64, from: f64, room: f64| {
            if room >= size { v.clamp(from, from + room - size) } else { from + (room - size) / 2.0 }
        };
        rect(keep(r.x, r.w, allowed.x, allowed.w), keep(r.y, r.h, allowed.y, allowed.h), r.w, r.h)
    }

    /// Where the anchor belongs right now.
    fn resting(&mut self, now: f64) -> Point {
        let base = self.base();
        let pill = self.resting_pill(base, self.offset, self.side);
        let covers = |r: &Rect| r.intersection(&CURSOR_GUARD.offset(base.x, base.y)).is_some();
        if self.options.follow_cursor && covers(&pill) {
            // Squeezed between the cursor and the edge of the screen: go to the other side of the cursor.
            let c = pill.center();
            let (mx, my) = (2.0 * base.x - c.x, 2.0 * base.y - c.y);
            let mirrored = [point(mx, c.y), point(c.x, my), point(mx, my)];
            let other = mirrored.map(|c| self.keep_on_screen(Rect::centered(c, pill.w, pill.h)));
            if let Some(free) = other.into_iter().find(|r| !covers(r)) {
                self.set_side(side_of(&free, base));
                self.offset = self.offset_of(&free, base);
                self.spring = if self.options.reduce_motion { Spring::REDUCED } else { Spring::RELOCATE };
                self.spring_until = now + 0.6;
                self.wants_place = true;
                return self.anchor_of(&free);
            }
        }
        self.anchor_of(&pill)
    }

    fn anchor_of(&self, pill: &Rect) -> Point {
        let c = pill.center();
        point(c.x - self.side * pill.w / 2.0, c.y)
    }

    fn offset_of(&self, pill: &Rect, base: Point) -> Point {
        let a = self.anchor_of(pill);
        point(a.x - base.x, a.y - base.y)
    }

    /// Changes which edge is anchored without a visible jump.
    fn set_side(&mut self, side: f64) {
        let shift = (self.side - side) / 2.0;
        self.anchor.x.value += shift * self.width.value;
        self.anchor.x.velocity += shift * self.width.velocity;
        self.side = side;
    }

    /// Width to plan for. A live transcript fills the pill within seconds, so its room is reserved from the start
    /// and the pill grows into it instead of growing over something and having to move.
    fn reserved_width(&self) -> f64 {
        if self.is_growing { MAX_WIDTH } else { self.width_target }
    }

    /// Puts the pill at the end of the reserved slot that faces the cursor.
    fn adopt(&mut self, slot: Rect, base: Point) {
        self.set_side(side_of(&slot, self.cursor));
        let w = self.width_target;
        let x = match self.side {
            s if s > 0.0 => slot.x,
            s if s < 0.0 => slot.right() - w,
            _ => slot.center().x - w / 2.0,
        };
        self.offset = self.offset_of(&rect(x, slot.y, w, slot.h), base);
    }

    /// The reserved slot at the current resting place.
    fn slot(&self, base: Point) -> Rect {
        let pill = self.resting_pill(base, self.offset, self.side);
        let extra = self.reserved_width() - pill.w;
        rect(pill.x - extra * (1.0 - self.side) / 2.0, pill.y, pill.w + extra, pill.h)
    }

    fn request(&self, cursor: Point, current: Option<Rect>) -> Request {
        Request {
            cursor,
            width: self.reserved_width(),
            height: HEIGHT,
            work_area: self.screen.work_area,
            current,
            own: self.launched.then(|| self.pill()),
        }
    }

    fn forget_looks(&mut self) {
        (self.pending, self.outbox) = (None, None);
    }

    fn ask(&mut self, now: f64, region: Rect, purpose: Purpose, is_forced: bool) {
        self.next_ticket += 1;
        self.last_look = now;
        self.pending = Some(Pending {
            ticket: self.next_ticket,
            since: now,
            is_place: matches!(purpose, Purpose::Place(_)),
            is_forced,
            base: self.base(),
            cursor: self.cursor,
        });
        let own = self.launched.then(|| self.pill());
        self.outbox = Some(Look { ticket: self.next_ticket, screen: self.screen.id, region, own, purpose });
    }

    fn ask_for_place(&mut self, now: f64, is_forced: bool, current: Option<Rect>) {
        self.wants_place = false;
        self.last_place = now;
        self.last_place_cursor = self.cursor;
        self.last_place_width = self.reserved_width();
        let request = self.request(self.cursor, current);
        self.ask(now, request.capture_region(self.screen.bounds), Purpose::Place(request), is_forced);
    }

    fn maybe_look(&mut self, now: f64) {
        if self.pending.is_some_and(|p| now - p.since > LOOK_TIMEOUT) {
            self.forget_looks();
        }
        if !self.options.smart_placement || self.is_pinned || !self.is_settled_in() || self.blink_at.is_some() {
            return;
        }
        self.look_ahead(now);
        if self.pending.is_some() || now - self.last_look < LOOK_SPACING {
            return;
        }

        let reserved = self.reserved_width();
        let has_grown = reserved - self.last_place_width > 40.0;
        self.last_place_width = self.last_place_width.min(reserved);
        let since = now - self.last_place;
        let has_moved = self.options.follow_cursor && self.cursor.distance(self.last_place_cursor) > 60.0;
        let is_calm = self.velocity.x.hypot(self.velocity.y) < 400.0 || since > 1.0;
        let base = self.base();
        if has_grown || since >= PLACE_SPACING && (self.wants_place || has_moved && is_calm) {
            let current = self.slot(base);
            self.ask_for_place(now, false, Some(current));
        } else if self.presence == Presence::Visible && now - self.last_watch >= WATCH_INTERVAL {
            self.last_watch = now;
            let slot = self.slot(base);
            if let Some(region) = slot.grow(12.0).intersection(&self.screen.bounds) {
                let region = rect(region.x.floor(), region.y.floor(), region.w.ceil(), region.h.ceil());
                self.ask(now, region, Purpose::Watch(slot), false);
            }
        }
    }

    /// While the cursor moves, checks the last picture for text where the notch is about to be.
    fn look_ahead(&mut self, now: f64) {
        if !self.options.follow_cursor
            || now - self.last_prediction < 0.04
            || self.cursor.distance(self.predicted_at) <= 3.0
            || self.pending.is_some_and(|p| p.is_place)
        {
            return;
        }
        let Some((map, _)) = self.map.take_if(|(_, screen)| *screen == self.screen.id) else { return };
        self.last_prediction = now;
        self.predicted_at = self.cursor;

        let speed = self.velocity.x.hypot(self.velocity.y);
        let reach = if speed > 1.0 { (speed * 0.12).min(80.0) / speed } else { 0.0 };
        let ahead = point(self.velocity.x * reach, self.velocity.y * reach);
        let here = map.coverage(&self.slot(self.cursor));
        let there = map.coverage(&self.slot(point(self.cursor.x + ahead.x, self.cursor.y + ahead.y)));
        if !here.is_known || !there.is_known {
            if self.pending.is_none() && now - self.last_look >= LOOK_SPACING {
                let current = self.slot(self.cursor);
                self.ask_for_place(now, false, Some(current));
            }
        } else if (here.must_move() || there.must_move()) && self.may_force(now) {
            let request = self.request(self.cursor, None);
            if let Some(spot) = placement::choose_ahead(&request, &map, ahead) {
                self.force_to(spot, self.cursor, now, false);
                self.wants_place = true;
            } else if self.pending.is_none() {
                self.ask_for_place(now, true, None);
            }
        }
        self.map = Some((map, self.screen.id));
    }

    /// The answer to a look.
    pub fn seen(&mut self, ticket: u64, seen: Seen, now: f64) {
        let Some(pending) = self.pending.take_if(|p| p.ticket == ticket) else { return };
        if self.hop_at.is_some() || !matches!(self.presence, Presence::Entering | Presence::Visible) {
            return;
        }
        match seen {
            Seen::Nothing => {}
            Seen::Placed(map, choice) => {
                if let Choice::Move(spot) = choice
                    && !self.is_pinned
                {
                    if pending.is_forced {
                        let is_bad = map.coverage(&spot).must_move();
                        self.force_to(spot, pending.base, now, is_bad);
                    } else {
                        self.move_to(spot, pending.base, now, false);
                    }
                }
                self.map = Some((map, self.screen.id));
            }
            Seen::Watched(coverage) => {
                let has_moved_on = self.options.follow_cursor && self.cursor.distance(pending.cursor) > 30.0;
                if coverage.must_move() && !has_moved_on && !self.is_pinned && self.may_force(now) {
                    self.ask_for_place(now, true, None);
                }
            }
        }
    }

    fn move_to(&mut self, slot: Rect, base: Point, now: f64, is_urgent: bool) {
        self.adopt(slot, base);
        if !self.launched {
            self.launch_at = now;
        } else if self.options.reduce_motion {
            self.opacity.ease_in(0.0, 0.1, now);
            self.blink_at = Some(now + 0.1);
        } else {
            self.spring = match self.presence {
                _ if is_urgent => Spring::ESCAPE,
                Presence::Entering => Spring::ENTRANCE,
                _ => Spring::RELOCATE,
            };
            self.spring_until = now + 0.7;
        }
    }

    fn force_to(&mut self, slot: Rect, base: Point, now: f64, is_bad: bool) {
        (self.forced_at, self.forced_cursor) = (now, self.cursor);
        self.settle_until = if is_bad { now + 4.0 } else { 0.0 };
        self.move_to(slot, base, now, true);
    }

    /// Keeps the notch from bouncing between two bad spots while the cursor rests.
    fn may_force(&self, now: f64) -> bool {
        let moved = self.cursor.distance(self.forced_cursor);
        if now < self.settle_until && moved < 40.0 {
            return false;
        }
        now >= self.forced_at + FORCED_COOLDOWN || moved > 20.0 && now >= self.forced_at + 0.25
    }
}

/// Which way a pill in this place grows, seen from the cursor.
fn side_of(r: &Rect, cursor: Point) -> f64 {
    if r.x >= cursor.x - 2.0 {
        1.0
    } else if r.right() <= cursor.x + 2.0 {
        -1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 1.0 / 60.0;
    const WORK: Rect = Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1040.0 };

    fn screen(id: u64) -> Screen {
        Screen { id, bounds: rect(0.0, 0.0, 1920.0, 1080.0), work_area: WORK }
    }

    struct Stage {
        motion: Motion,
        now: f64,
        cursor: Point,
        screen: Screen,
        options: Options,
        /// Rectangles of "text" on the otherwise white screen.
        text: Vec<Rect>,
        looks: usize,
    }

    impl Stage {
        fn new() -> Self {
            Self {
                motion: Motion::default(),
                now: 100.0,
                cursor: point(700.0, 500.0),
                screen: screen(1),
                options: Options { follow_cursor: true, smart_placement: true, reduce_motion: false },
                text: Vec::new(),
                looks: 0,
            }
        }

        fn show(&mut self, width: f64) -> &mut Self {
            self.motion.set_width(width, Spring::LAYOUT, false, false);
            self.motion.show(self.now, self.cursor, self.screen, self.options);
            self
        }

        fn picture(&self, region: Rect) -> Image {
            let (w, h) = (region.w as usize, region.h as usize);
            let luma = (0..w * h).map(|i| {
                let p = point(region.x + (i % w) as f64, region.y + (i / w) as f64);
                let ink = self.text.iter().any(|t| t.has(p)) && (p.x as usize % 5) < 2 && (p.y as usize % 18) < 9;
                if ink { 0 } else { 255 }
            });
            Image { luma: luma.collect(), width: w, height: h }
        }

        fn frame(&mut self) -> Option<Frame> {
            self.now += DT;
            let frame = self.motion.tick(self.now, self.cursor, self.screen, self.options);
            if let Some(look) = self.motion.take_look() {
                self.looks += 1;
                assert!(self.screen.bounds.contains(&look.region), "{:?}", look.region);
                let seen = look.judge(&self.picture(look.region), None);
                self.motion.seen(look.ticket, seen, self.now);
            }
            frame
        }

        fn run(&mut self, seconds: f64) -> Frame {
            let mut last = None;
            for _ in 0..(seconds / DT).round() as usize {
                last = self.frame();
            }
            last.expect("still visible")
        }
    }

    fn pill(f: &Frame) -> Rect {
        Rect::centered(f.center, f.width, HEIGHT)
    }

    fn is_clear(f: &Frame, cursor: Point) -> bool {
        pill(f).grow(-0.5).intersection(&CURSOR_GUARD.offset(cursor.x, cursor.y)).is_none() && WORK.grow(-7.0).contains(&pill(f))
    }

    #[test]
    fn is_born_at_the_cursor_and_settles_next_to_it() {
        let mut s = Stage::new();
        let first = s.show(97.0).frame().unwrap();
        assert!(first.center.distance(s.cursor) < 1.0 && first.opacity == 0.0);
        let f = s.run(1.5);
        assert!(is_clear(&f, s.cursor) && f.center.distance(s.cursor) < 120.0, "{f:?}");
        assert!((f.scale - 1.0).abs() < 0.01 && f.opacity == 1.0);
    }

    #[test]
    fn follows_the_cursor_and_stays_on_screen_and_off_the_cursor() {
        let mut s = Stage::new();
        s.show(97.0).run(1.0);
        for target in [point(1910.0, 1030.0), point(5.0, 5.0), point(1915.0, 3.0), point(2.0, 1079.0), point(960.0, 1079.0)] {
            for _ in 0..40 {
                s.cursor.x += (target.x - s.cursor.x) * 0.15;
                s.cursor.y += (target.y - s.cursor.y) * 0.15;
                s.frame();
            }
            s.cursor = target;
            let f = s.run(1.5);
            assert!(is_clear(&f, target), "{target:?} {f:?}");
        }
    }

    #[test]
    fn grows_away_from_the_cursor() {
        for x in [700.0, 1880.0] {
            let mut s = Stage::new();
            s.cursor.x = x;
            let before = pill(&s.show(97.0).run(1.5));
            s.motion.set_width(330.0, Spring::LAYOUT, true, false);
            let mut worst = 0f64;
            for _ in 0..90 {
                let now = pill(&s.frame().unwrap());
                let drift = if before.x > x { now.x - before.x } else { now.right() - before.right() };
                worst = worst.max(drift.abs());
            }
            assert!(worst < 1.0, "the near edge moved by {worst}");
        }
    }

    #[test]
    fn gets_off_text_that_appears_and_then_rests() {
        let mut s = Stage::new();
        let f = s.show(360.0).run(1.5);
        // Something scrolls in under the notch.
        s.text = vec![pill(&f).grow(30.0)];
        let f = s.run(4.0);
        assert!(pill(&f).intersection(&s.text[0]).is_none(), "{f:?}");
        let looks = s.looks;
        let later = s.run(3.0);
        assert!(later.center.distance(f.center) < 0.5);
        assert!(s.looks - looks <= 7, "{} looks in three seconds", s.looks - looks);
    }

    #[test]
    fn avoids_text_while_following() {
        let mut s = Stage::new();
        s.text = vec![rect(900.0, 300.0, 700.0, 400.0)];
        s.show(200.0).run(1.0);
        let mut covered = 0.0;
        for _ in 0..180 {
            s.cursor.x += 1.0;
            let f = s.frame().unwrap();
            covered += pill(&f).intersection(&s.text[0]).map_or(0.0, |i| i.area() / pill(&f).area()) * DT;
        }
        assert!(covered < 0.35, "covered text for {covered} s");
    }

    #[test]
    fn leaves_on_time_and_can_be_called_back() {
        let mut s = Stage::new();
        s.show(97.0).run(1.0);
        s.motion.hide_after(0.6, s.now);
        assert!(s.run(0.55).opacity == 1.0);
        s.run(0.15);
        s.motion.show(s.now, s.cursor, s.screen, s.options);
        assert!(s.run(1.0).opacity == 1.0, "came back");
        s.motion.hide_after(0.0, s.now);
        for _ in 0..20 {
            s.frame();
        }
        assert!(s.motion.is_hidden() && s.frame().is_none());
    }

    #[test]
    fn changes_monitors_with_the_cursor() {
        let mut s = Stage::new();
        s.show(97.0).run(1.0);
        (s.screen, s.cursor) = (screen(2), point(30.0, 400.0));
        s.run(0.05);
        let f = s.run(1.5);
        assert!(f.screen == 2 && is_clear(&f, s.cursor) && f.opacity == 1.0);
        // Without following, it stays where it is.
        s.options.follow_cursor = false;
        (s.screen, s.cursor) = (screen(1), point(300.0, 400.0));
        assert_eq!(s.run(1.0).screen, 2);
    }

    #[test]
    fn a_missing_or_late_picture_does_not_hold_it_up() {
        let mut s = Stage::new();
        s.show(97.0);
        for _ in 0..60 {
            s.now += DT;
            s.motion.tick(s.now, s.cursor, s.screen, s.options);
        }
        let f = s.motion.tick(s.now, s.cursor, s.screen, s.options).unwrap();
        assert!(is_clear(&f, s.cursor) && f.opacity == 1.0);
        s.motion.seen(999, Seen::Nothing, s.now);
        let look = s.motion.take_look().unwrap();
        s.motion.seen(look.ticket, Seen::Nothing, s.now);
        assert!(is_clear(&s.run(1.0), s.cursor));
    }

    #[test]
    fn reduced_motion_never_travels() {
        let mut s = Stage::new();
        s.options.reduce_motion = true;
        s.show(97.0);
        let mut last: Option<Frame> = None;
        for _ in 0..120 {
            let f = s.frame().unwrap();
            if let Some(l) = last.filter(|l| l.opacity > 0.05 && f.opacity > 0.05) {
                assert!(l.center.distance(f.center) < 1.0);
            }
            assert_eq!(f.scale, 1.0);
            last = Some(f);
        }
        assert_eq!(last.unwrap().opacity, 1.0);
    }
}
