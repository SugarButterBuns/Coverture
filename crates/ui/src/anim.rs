//! Easing curves, value animations and the scroll physics.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// How an animation moves from start to end.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Ease {
    #[default]
    Linear,
    /// `cubic-bezier(0, 0, 0.58, 1)`.
    Out,
    /// `cubic-bezier(0.42, 0, 0.58, 1)`.
    InOut,
}

impl Ease {
    pub fn at(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Ease::Linear => t,
            Ease::Out => bezier(0.0, 0.0, 0.58, 1.0, t),
            Ease::InOut => bezier(0.42, 0.0, 0.58, 1.0, t),
        }
    }
}

/// `y` of a CSS timing curve at `x`, by bisection (12 steps: exact to a pixel of any screen).
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let f = |a: f32, b: f32, t: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * a + 3.0 * (1.0 - t) * t * t * b + t * t * t;
    if x <= 0.0 || x >= 1.0 {
        return x;
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if f(x1, x2, mid) < x { lo = mid } else { hi = mid }
    }
    f(y1, y2, (lo + hi) / 2.0)
}

/// A value on its way to a target.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tween {
    from: f32,
    pub to: f32,
    start: Duration,
    length: Duration,
    ease: Ease,
}

impl Tween {
    pub fn still(v: f32) -> Self {
        Tween { from: v, to: v, start: Duration::ZERO, length: Duration::ZERO, ease: Ease::Linear }
    }
    pub fn value(&self, now: Duration) -> f32 {
        if self.done(now) {
            return self.to;
        }
        let t = (now - self.start).as_secs_f32() / self.length.as_secs_f32();
        self.from + (self.to - self.from) * self.ease.at(t)
    }
    pub fn done(&self, now: Duration) -> bool {
        self.length.is_zero() || now >= self.start + self.length || now < self.start
    }
    /// Heads for `to` from wherever the value is now.
    pub fn retarget(&mut self, to: f32, now: Duration, length: Duration, ease: Ease) {
        if to != self.to {
            *self = Tween { from: self.value(now), to, start: now, length, ease };
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Scrolling

/// Android's `OverScroller` fling: distance and duration from the velocity, positions from a
/// spline table.
struct Fling {
    start: Duration,
    from: f32,
    distance: f32,
    length: Duration,
}

const FRICTION: f32 = 0.015;
const INFLEXION: f32 = 0.35;
/// ln(0.78) / ln(0.9)
const DECELERATION: f32 = 2.358_201_8;
/// Gravity (m/s²) * inches per metre * 160 logical px per inch * a tuning factor of Android's.
const PHYSICAL: f32 = 9.80665 * 39.37 * 160.0 * 0.84;
/// ViewConfiguration's minimum and maximum fling velocity.
const MIN_VELOCITY: f32 = 50.0;
const MAX_VELOCITY: f32 = 8000.0;

fn spline(t: f32) -> f32 {
    thread_local! {
        static TABLE: [f32; 101] = {
            let (p1, p2) = (0.5 * INFLEXION, 1.0 - (1.0 - INFLEXION));
            let mut table = [1.0; 101];
            for (i, v) in table.iter_mut().enumerate().take(100) {
                let alpha = i as f32 / 100.0;
                let (mut lo, mut hi) = (0.0f32, 1.0f32);
                let mut x = 0.0;
                for _ in 0..24 {
                    x = (lo + hi) / 2.0;
                    let c = 3.0 * x * (1.0 - x);
                    if c * ((1.0 - x) * p1 + x * p2) + x * x * x > alpha { hi = x } else { lo = x }
                }
                *v = 3.0 * x * (1.0 - x) * ((1.0 - x) * 0.5 + x) + x * x * x;
            }
            table[0] = 0.0;
            table
        };
    }
    let p = t.clamp(0.0, 1.0) * 100.0;
    let i = (p as usize).min(99);
    TABLE.with(|tab| tab[i] + (tab[i + 1] - tab[i]) * (p - i as f32))
}

enum Motion {
    Fling(Fling),
    /// Programmatic or mouse wheel scrolling to a position.
    To(Tween),
}

/// The scroll position of a list or page along one axis: 0 at the start, growing to `max`.
#[derive(Default)]
pub struct Scroll {
    offset: Cell<f32>,
    max: Cell<f32>,
    viewport: Cell<f32>,
    motion: RefCell<Option<Motion>>,
}

impl Scroll {
    pub fn new() -> Rc<Self> {
        Rc::default()
    }
    pub fn offset(&self) -> f32 {
        self.offset.get()
    }
    pub fn max(&self) -> f32 {
        self.max.get()
    }
    pub fn viewport(&self) -> f32 {
        self.viewport.get()
    }
    pub fn can_scroll(&self) -> bool {
        self.max.get() > 0.0
    }
    pub fn is_moving(&self) -> bool {
        self.motion.borrow().is_some()
    }
    pub fn stop(&self) {
        *self.motion.borrow_mut() = None;
    }
    /// Jumps to `v` (limited to the content).
    pub fn set(&self, v: f32) {
        self.stop();
        self.move_to(v);
    }
    /// Jumps to `v` before the content's size is known: the next frame limits it.
    pub fn set_unbounded(&self, v: f32) {
        self.stop();
        self.offset.set(v.max(0.0));
        crate::mark_dirty();
    }
    fn move_to(&self, v: f32) {
        let v = v.clamp(0.0, self.max.get());
        if self.offset.replace(v) != v {
            crate::mark_dirty();
        }
    }
    pub(crate) fn drag_by(&self, d: f32) {
        self.move_to(self.offset.get() + d);
    }
    /// Scrolls to `v` over `length`.
    pub fn animate_to(&self, v: f32, length: Duration) {
        if length.is_zero() {
            return self.set(v);
        }
        let now = crate::now();
        let mut t = Tween::still(self.offset.get());
        t.retarget(v.clamp(0.0, self.max.get()), now, length, Ease::Out);
        *self.motion.borrow_mut() = Some(Motion::To(t));
        crate::mark_dirty();
    }
    /// One mouse wheel step; steps in a row add up.
    pub fn wheel(&self, d: f32) -> bool {
        if !self.can_scroll() {
            return false;
        }
        let from = match &*self.motion.borrow() {
            Some(Motion::To(t)) => t.to,
            _ => self.offset.get(),
        };
        self.animate_to(from + d, Duration::from_millis(180));
        true
    }
    /// Lets go at `velocity` (px/s, positive towards the end).
    pub fn fling(&self, velocity: f32) {
        let v = velocity.clamp(-MAX_VELOCITY, MAX_VELOCITY);
        if v.abs() < MIN_VELOCITY {
            return;
        }
        let l = (INFLEXION * v.abs() / (FRICTION * PHYSICAL)).ln();
        let seconds = (l / (DECELERATION - 1.0)).exp();
        let distance = FRICTION * PHYSICAL * (DECELERATION / (DECELERATION - 1.0) * l).exp();
        *self.motion.borrow_mut() = Some(Motion::Fling(Fling {
            start: crate::now(),
            from: self.offset.get(),
            distance: distance.copysign(v),
            length: Duration::from_secs_f32(seconds),
        }));
        crate::mark_dirty();
    }
    /// Moves to where the scroll should be now, for content of `length` in a `viewport`.
    /// Returns whether it is still moving.
    pub fn update(&self, viewport: f32, length: f32) -> bool {
        self.viewport.set(viewport);
        self.max.set((length - viewport).max(0.0));
        let now = crate::now();
        let (v, running) = match &*self.motion.borrow() {
            None => (self.offset.get(), false),
            Some(Motion::To(t)) => (t.value(now), !t.done(now)),
            Some(Motion::Fling(f)) => {
                let t = now.saturating_sub(f.start).as_secs_f32() / f.length.as_secs_f32().max(0.001);
                (f.from + f.distance * spline(t), t < 1.0)
            }
        };
        let clamped = v.clamp(0.0, self.max.get());
        self.offset.set(clamped);
        // Reaching an edge ends a fling (no bounce, as on Android).
        let running = running && (clamped == v || matches!(&*self.motion.borrow(), Some(Motion::To(_))));
        if !running {
            self.stop();
        }
        running
    }
}

/// Finger speed from the last samples of a drag (px/s), by a straight-line fit.
#[derive(Default)]
pub(crate) struct Velocity {
    samples: Vec<(Duration, f32, f32)>,
}

impl Velocity {
    const WINDOW: Duration = Duration::from_millis(100);

    pub fn push(&mut self, time: Duration, x: f32, y: f32) {
        // A finger that rested has no speed left from before.
        if self.samples.last().is_some_and(|l| time.saturating_sub(l.0) > Duration::from_millis(40)) {
            self.samples.clear();
        }
        self.samples.push((time, x, y));
        let oldest = time.saturating_sub(Self::WINDOW);
        self.samples.retain(|s| s.0 >= oldest);
    }
    pub fn estimate(&self, release: Duration) -> (f32, f32) {
        let (Some(first), Some(last)) = (self.samples.first(), self.samples.last()) else { return (0.0, 0.0) };
        if self.samples.len() < 2 || release.saturating_sub(last.0) > Duration::from_millis(40) {
            return (0.0, 0.0);
        }
        let n = self.samples.len() as f32;
        let t = |s: &(Duration, f32, f32)| (s.0 - first.0).as_secs_f32();
        let mean = |f: &dyn Fn(&(Duration, f32, f32)) -> f32| self.samples.iter().map(f).sum::<f32>() / n;
        let (mt, mx, my) = (mean(&t), mean(&|s| s.1), mean(&|s| s.2));
        let var: f32 = self.samples.iter().map(|s| (t(s) - mt).powi(2)).sum();
        if var <= 1e-9 {
            return (0.0, 0.0);
        }
        let slope = |v: &dyn Fn(&(Duration, f32, f32)) -> f32, m: f32| {
            self.samples.iter().map(|s| (t(s) - mt) * (v(s) - m)).sum::<f32>() / var
        };
        (slope(&|s| s.1, mx), slope(&|s| s.2, my))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::tests::install;

    #[test]
    fn easing_ends() {
        for e in [Ease::Linear, Ease::Out, Ease::InOut] {
            assert_eq!((e.at(0.0), e.at(1.0)), (0.0, 1.0));
        }
        assert!((Ease::InOut.at(0.5) - 0.5).abs() < 0.01);
        assert!(Ease::Out.at(0.3) > 0.4);
    }

    #[test]
    fn tween_retargets_from_the_current_value() {
        let ms = Duration::from_millis;
        let mut t = Tween::still(0.0);
        t.retarget(100.0, ms(0), ms(100), Ease::Linear);
        assert_eq!(t.value(ms(50)), 50.0);
        t.retarget(0.0, ms(50), ms(100), Ease::Linear);
        assert_eq!(t.value(ms(50)), 50.0);
        assert_eq!(t.value(ms(100)), 25.0);
        assert!(t.done(ms(150)));
    }

    #[test]
    fn spline_rises_from_zero_to_one() {
        let v: Vec<f32> = (0..=50).map(|i| spline(i as f32 / 50.0)).collect();
        assert_eq!((v[0], v[50]), (0.0, 1.0));
        assert!(v.windows(2).all(|w| w[0] <= w[1]));
        // Android's table: after half the time most of the way is done.
        assert!((0.8..0.95).contains(&v[25]), "{}", v[25]);
    }

    #[test]
    fn fling_stops_at_the_end() {
        let p = install();
        let s = Scroll::default();
        s.update(100.0, 100_000.0);
        s.fling(2000.0);
        p.0.set(Duration::from_secs(5));
        assert!(!s.update(100.0, 100_000.0));
        let free = s.offset();
        assert!((300.0..3000.0).contains(&free), "{free}");
        s.set(0.0);
        s.fling(8000.0);
        p.0.set(Duration::from_millis(5300));
        assert!(!s.update(100.0, 300.0), "stops at the edge");
        assert_eq!(s.offset(), 200.0);
        assert!(s.wheel(-50.0) && s.wheel(-50.0));
        p.0.set(Duration::from_secs(9));
        s.update(100.0, 300.0);
        assert_eq!(s.offset(), 100.0);
        // Content that got shorter pulls the position back.
        s.update(100.0, 150.0);
        assert_eq!(s.offset(), 50.0);
    }

    #[test]
    fn velocity_of_a_steady_drag() {
        let ms = Duration::from_millis;
        let mut v = Velocity::default();
        for i in 0..10 {
            v.push(ms(i * 10), 0.0, i as f32 * 10.0);
        }
        let (x, y) = v.estimate(ms(92));
        assert!(x.abs() < 0.1 && (y - 1000.0).abs() < 1.0, "{y}");
        assert_eq!(v.estimate(ms(200)), (0.0, 0.0), "held still before letting go");
    }
}
