//! Motion: how windows get from one frame to another. A spring, or one of the curves from
//! easings.net, turns time into distance, and a [`Motion`] samples each window at its
//! destination display rate.
//!
//! This is wave's motion math without the parts that send frames: the platform asks a [`Motion`]
//! for frames on each display tick and moves the windows itself.

use std::time::{Duration, Instant};

pub use wave_motion::SPRING_SETTLE;
use wave_motion::{SpringSample, Timeline};

use crate::common::collections::HashMap;
use crate::common::config::AnimationEasing;
use crate::geometry::{Point, Rect, Size};
use crate::window::WindowId;

/// Time fraction at which the spring covers half its distance from rest.
pub const SPRING_HALF: f64 = 0.1817;

/// The refresh rate assumed for a display that doesn't report one.
const FALLBACK_HZ: f64 = 60.0;

/// Where a critically damped spring with angular frequency `omega` is, and how fast it moves,
/// `t` seconds after leaving `from` at speed `v0` toward `to`.
#[must_use]
pub fn spring(from: f64, v0: f64, to: f64, omega: f64, t: f64) -> (f64, f64) {
    SpringSample::new(omega, t).axis(from, v0, to)
}

/// Maps time progress `t` (0 to 1) to distance progress. Each curve family is defined once as its
/// "in" curve; "out" and "in-out" are derived from it. `EaseInOut` is wave's original curve.
#[must_use]
pub fn ease(easing: AnimationEasing, t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let ease_out = |ease_in: fn(f64) -> f64| 1.0 - ease_in(1.0 - t);
    let ease_in_out = |ease_in: fn(f64) -> f64| {
        if t < 0.5 {
            ease_in(2.0 * t) / 2.0
        } else {
            1.0 - ease_in(2.0f64.mul_add(-t, 2.0)) / 2.0
        }
    };
    match easing {
        AnimationEasing::Spring => {
            let from_rest = |t: f64| spring(0.0, 0.0, 1.0, SPRING_SETTLE, t).0;
            from_rest(t) / from_rest(1.0)
        }
        AnimationEasing::Linear => t,
        AnimationEasing::EaseInSine => sine(t),
        AnimationEasing::EaseOutSine => ease_out(sine),
        AnimationEasing::EaseInOutSine => ease_in_out(sine),
        AnimationEasing::EaseInQuad => quad(t),
        AnimationEasing::EaseOutQuad => ease_out(quad),
        AnimationEasing::EaseInOutQuad => ease_in_out(quad),
        AnimationEasing::EaseInCubic => cubic(t),
        AnimationEasing::EaseOutCubic => ease_out(cubic),
        AnimationEasing::EaseInOutCubic => ease_in_out(cubic),
        AnimationEasing::EaseInQuart => quart(t),
        AnimationEasing::EaseOutQuart => ease_out(quart),
        AnimationEasing::EaseInOutQuart => ease_in_out(quart),
        AnimationEasing::EaseInQuint => quint(t),
        AnimationEasing::EaseOutQuint => ease_out(quint),
        AnimationEasing::EaseInOutQuint => ease_in_out(quint),
        AnimationEasing::EaseInExpo => expo(t),
        AnimationEasing::EaseOutExpo => ease_out(expo),
        AnimationEasing::EaseInOutExpo => ease_in_out(expo),
        AnimationEasing::EaseInCirc => circ(t),
        AnimationEasing::EaseOutCirc => ease_out(circ),
        AnimationEasing::EaseInOut | AnimationEasing::EaseInOutCirc => ease_in_out(circ),
    }
}

fn sine(t: f64) -> f64 { 1.0 - (t * std::f64::consts::FRAC_PI_2).cos() }

fn quad(t: f64) -> f64 { t.powi(2) }

fn cubic(t: f64) -> f64 { t.powi(3) }

fn quart(t: f64) -> f64 { t.powi(4) }

fn quint(t: f64) -> f64 { t.powi(5) }

/// 2^(10t - 10) is 1/1024 at t = 0, so the start is pinned to exactly zero.
fn expo(t: f64) -> f64 {
    if t <= 0.0 {
        0.0
    } else {
        2f64.powf(10.0f64.mul_add(t, -10.0))
    }
}

fn circ(t: f64) -> f64 { 1.0 - t.mul_add(-t, 1.0).sqrt() }

/// The slowest supplied display rate. Missing and unknown rates default to 60 Hz.
#[must_use]
pub fn slowest_refresh(rates: impl IntoIterator<Item = f64>) -> f64 {
    let slowest = rates
        .into_iter()
        .map(|rate| if rate > 0.0 { rate } else { FALLBACK_HZ })
        .fold(f64::INFINITY, f64::min);
    if slowest.is_finite() {
        slowest
    } else {
        FALLBACK_HZ
    }
}

fn blend(a: f64, b: f64, s: f64) -> f64 { (1.0 - s).mul_add(a, s * b) }

/// The frame `s` of the way from `a` to `b`.
fn interpolate(a: Rect, b: Rect, s: f64) -> Rect {
    Rect::new(
        Point::new(
            blend(a.origin.x, b.origin.x, s),
            blend(a.origin.y, b.origin.y, s),
        ),
        Size::new(
            blend(a.size.width, b.size.width, s),
            blend(a.size.height, b.size.height, s),
        ),
    )
}

/// Bounds velocity overshoot when a moving window changes direction.
fn contain(from: Rect, to: Rect, mut frame: Rect) -> Rect {
    let fit = |origin: f64, len: f64, a: f64, a_len: f64, b: f64, b_len: f64| {
        let max = (a + a_len).max(b + b_len) - len;
        origin.min(max).max(a.min(b))
    };
    frame.origin.x = fit(
        frame.origin.x,
        frame.size.width,
        from.origin.x,
        from.size.width,
        to.origin.x,
        to.size.width,
    );
    frame.origin.y = fit(
        frame.origin.y,
        frame.size.height,
        from.origin.y,
        from.size.height,
        to.origin.y,
        to.size.height,
    );
    frame
}

/// A window origin's speed, in pixels per second, under spring motion.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Velocity {
    /// At the start of the current transition.
    start: Point,
    /// At the last sample.
    now: Point,
    size_start: Size,
    size_now: Size,
}

/// One frame of one window: where it goes, and whether its size should be written this time.
/// Writing a size makes the app lay out again, which can cost it a frame, so sizes are written
/// only where they change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// The window.
    pub window: WindowId,
    /// Where it goes.
    pub frame: Rect,
    /// Whether to write its size along with its position.
    pub set_size: bool,
    /// This transition has reached its exact destination.
    pub landed: bool,
}

/// What one sample asks of every transition.
#[derive(Clone, Copy, Debug)]
struct Sample {
    /// Time progress, 0 to 1.
    progress: f64,
    /// Distance progress for curve motion.
    eased: f64,
    spring: Option<SpringSample>,
}

/// One window's move from one frame to another.
#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    window: WindowId,
    from: Rect,
    to: Rect,
    /// The frame it was last given.
    frame: Rect,
    velocity: Velocity,
    timeline: Option<Timeline>,
    interval: Duration,
}

impl Transition {
    /// The window moving.
    #[must_use]
    pub fn window(&self) -> WindowId { self.window }

    /// Where it started.
    #[must_use]
    pub fn from(&self) -> Rect { self.from }

    /// Where it's going.
    #[must_use]
    pub fn to(&self) -> Rect { self.to }

    /// The frame it was last given.
    #[must_use]
    pub fn frame(&self) -> Rect { self.frame }

    /// Whether this window has received its last frame.
    pub fn complete(&self) -> bool { self.timeline.is_some_and(Timeline::complete) }

    fn sample(&mut self, sample: Sample) -> Option<Frame> {
        let landed = sample.progress >= 1.;
        let frame = if landed {
            self.to
        } else if let Some(spring) = sample.spring {
            let (x, vx) = spring.axis(self.from.origin.x, self.velocity.start.x, self.to.origin.x);
            let (y, vy) = spring.axis(self.from.origin.y, self.velocity.start.y, self.to.origin.y);
            let (width, vw) = spring.extent(
                self.from.size.width,
                self.velocity.size_start.width,
                self.to.size.width,
            );
            let (height, vh) = spring.extent(
                self.from.size.height,
                self.velocity.size_start.height,
                self.to.size.height,
            );
            self.velocity.now = Point::new(vx, vy);
            self.velocity.size_now = Size::new(vw, vh);
            Rect::new(Point::new(x, y), Size::new(width, height))
        } else {
            interpolate(self.from, self.to, sample.eased)
        };
        let frame = if landed {
            self.to
        } else {
            contain(self.from, self.to, frame)
        };
        let set_size = landed || frame.round().size != self.frame.round().size;
        let changed = landed || frame != self.frame;
        self.frame = frame;
        changed.then_some(Frame {
            window: self.window,
            frame,
            set_size,
            landed,
        })
    }
}

/// What a [`Motion::tick`] produced: frames to place now, and how long until it wants another
/// tick, or `None` once it's done.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tick {
    /// The frames to place.
    pub frames: Vec<Frame>,
    /// How long until the next frame is due.
    pub next: Option<Duration>,
}

/// Independently timed windows presented on the same display wake.
#[derive(Clone, Debug)]
pub struct Motion {
    interval: Duration,
    duration: Duration,
    easing: AnimationEasing,
    transitions: Vec<Transition>,
    /// A slot for each moving window. An explicit None stops that window on interruption.
    slots: HashMap<WindowId, Option<usize>>,
}

impl Motion {
    /// A motion sampled `fps` times a second, lasting `duration` seconds, on `easing`'s curve.
    /// A rate that isn't positive counts as 60, and a negative duration as none.
    #[must_use]
    pub fn new(fps: f64, duration: f64, easing: AnimationEasing) -> Self {
        Self {
            interval: wave_motion::frame_interval(fps)
                .unwrap_or_else(|| Duration::from_secs_f64(1.0 / FALLBACK_HZ)),
            duration: Duration::try_from_secs_f64(duration).unwrap_or_default(),
            easing,
            transitions: Vec::new(),
            slots: HashMap::default(),
        }
    }

    /// Moves `window` from `from` to `to`.
    pub fn add(&mut self, window: WindowId, from: Rect, to: Rect) {
        self.add_with_interval(window, from, to, self.interval);
    }

    /// Assigns the destination display cadence to a single window.
    pub fn add_with_interval(
        &mut self,
        window: WindowId,
        from: Rect,
        to: Rect,
        interval: Duration,
    ) {
        self.insert(Transition {
            interval,
            window,
            from,
            to,
            frame: from,
            velocity: Velocity::default(),
            timeline: None,
        });
    }

    fn insert(&mut self, transition: Transition) {
        let slot = self.slots.entry(transition.window).or_default();
        if let Some(existing) = slot.and_then(|index| self.transitions.get_mut(index)) {
            *existing = transition;
        } else {
            *slot = Some(self.transitions.len());
            self.transitions.push(transition);
        }
    }

    /// Says this motion decides `window` even though it doesn't move it, so an interrupted
    /// motion's transition for it stops instead of carrying on.
    pub fn mark_handled(&mut self, window: WindowId) { self.slots.entry(window).or_default(); }

    /// Looks up a moving window without scanning the other transitions.
    #[must_use]
    pub fn active_transition(&self, window: WindowId) -> Option<&Transition> {
        let index = (*self.slots.get(&window)?)?;
        self.transitions.get(index).filter(|t| !t.complete())
    }

    /// The windows moving.
    #[must_use]
    pub fn transitions(&self) -> &[Transition] { &self.transitions }

    /// Whether nothing moves.
    #[must_use]
    pub fn is_empty(&self) -> bool { self.transitions.is_empty() }

    /// The time between frames.
    #[must_use]
    pub fn interval(&self) -> Duration { self.interval }

    /// Starts the clock: the first frame is due one interval from `now`.
    pub fn start(&mut self, now: Instant) {
        for t in &mut self.transitions {
            t.timeline = Some(Timeline::start(now, t.interval, self.duration));
        }
    }

    /// Whether all active windows have landed.
    pub fn is_complete(&self) -> bool {
        !self.transitions.is_empty() && self.transitions.iter().all(Transition::complete)
    }

    /// Samples the windows due at this instant, sharing spring math within each group.
    pub fn tick(&mut self, now: Instant, slack: Duration) -> Tick {
        let mut result = Tick::default();
        self.tick_into(now, slack, &mut result);
        result
    }

    /// Samples into caller-owned storage so the compositor loop can reuse its allocation.
    pub fn tick_into(&mut self, now: Instant, slack: Duration, result: &mut Tick) {
        result.frames.clear();
        result.next = None;
        let mut cached: Option<Sample> = None;
        let duration = self.duration.as_secs_f64();
        for transition in &mut self.transitions {
            let Some(clock) = transition.timeline.as_mut() else {
                continue;
            };
            let progress = clock.advance(now, slack);
            if let Some(wait) = clock.remaining(now) {
                result.next = Some(result.next.map_or(wait, |previous| previous.min(wait)));
            }
            let Some(progress) = progress else { continue };
            let sample = cached
                .filter(|s| s.progress.to_bits() == progress.to_bits())
                .unwrap_or_else(|| {
                    let spring = (self.easing == AnimationEasing::Spring && duration > 0.)
                        .then(|| SpringSample::new(SPRING_SETTLE / duration, progress * duration));
                    Sample {
                        progress,
                        eased: if spring.is_some() {
                            progress
                        } else {
                            ease(self.easing, progress)
                        },
                        spring,
                    }
                });
            cached = Some(sample);
            if let Some(frame) = transition.sample(sample) {
                result.frames.push(frame);
            }
        }
    }

    /// Issues every final frame immediately.
    pub fn finish(&mut self, now: Instant) -> Vec<Frame> {
        self.transitions
            .iter_mut()
            .filter_map(|transition| {
                transition.timeline = Some(Timeline::start(now, self.interval, Duration::ZERO));
                let _ = transition.timeline.as_mut()?.advance(now, Duration::ZERO);
                transition.sample(Sample {
                    progress: 1.,
                    eased: 1.,
                    spring: None,
                })
            })
            .collect()
    }

    /// Preserves timing for unchanged windows and velocity for retargeted ones.
    #[must_use]
    pub fn interrupt(self, mut next: Self, now: Instant) -> Self {
        // An unrelated layout can leave all windows on their original deadlines.
        // Keep both allocations when there is nothing to replace or retire.
        if next.slots.is_empty() && self.transitions.iter().all(|t| !t.complete()) {
            next.transitions = self.transitions;
            next.slots = self.slots;
            return next;
        }
        next.start(now);
        for old in self.transitions {
            if old.complete() {
                continue;
            }
            let Some(slot) = next.slots.get(&old.window) else {
                next.insert(old);
                continue;
            };
            if let Some(t) = slot.and_then(|index| next.transitions.get_mut(index)) {
                if t.to == old.to {
                    *t = old;
                    continue;
                }
                t.from = old.frame;
                t.frame = old.frame;
                t.velocity = Velocity {
                    start: old.velocity.now,
                    now: old.velocity.now,
                    size_start: old.velocity.size_now,
                    size_now: old.velocity.size_now,
                };
            }
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect::new(Point::new(x, y), Size::new(width, height))
    }

    fn window(index: u32) -> WindowId { WindowId::try_new(1, index).unwrap() }

    const ALL_EASINGS: [AnimationEasing; 24] = [
        AnimationEasing::Spring,
        AnimationEasing::EaseInOut,
        AnimationEasing::Linear,
        AnimationEasing::EaseInSine,
        AnimationEasing::EaseOutSine,
        AnimationEasing::EaseInOutSine,
        AnimationEasing::EaseInQuad,
        AnimationEasing::EaseOutQuad,
        AnimationEasing::EaseInOutQuad,
        AnimationEasing::EaseInCubic,
        AnimationEasing::EaseOutCubic,
        AnimationEasing::EaseInOutCubic,
        AnimationEasing::EaseInQuart,
        AnimationEasing::EaseOutQuart,
        AnimationEasing::EaseInOutQuart,
        AnimationEasing::EaseInQuint,
        AnimationEasing::EaseOutQuint,
        AnimationEasing::EaseInOutQuint,
        AnimationEasing::EaseInExpo,
        AnimationEasing::EaseOutExpo,
        AnimationEasing::EaseInOutExpo,
        AnimationEasing::EaseInCirc,
        AnimationEasing::EaseOutCirc,
        AnimationEasing::EaseInOutCirc,
    ];

    #[test]
    fn every_easing_starts_at_zero_ends_at_one_and_never_reverses() {
        for easing in ALL_EASINGS {
            assert!(ease(easing, 0.0).abs() < 1e-12, "{easing:?} start");
            assert!((ease(easing, 1.0) - 1.0).abs() < 1e-12, "{easing:?} end");
            let mut previous = 0.0;
            for step in 1..=100_u32 {
                let eased = ease(easing, f64::from(step) / 100.0);
                assert!(eased >= previous - 1e-12, "{easing:?} reversed at step {step}");
                previous = eased;
            }
        }
    }

    #[test]
    fn ease_out_curves_lead_and_ease_in_curves_lag() {
        for easing in [
            AnimationEasing::EaseOutSine,
            AnimationEasing::EaseOutQuad,
            AnimationEasing::EaseOutCubic,
            AnimationEasing::EaseOutQuint,
            AnimationEasing::EaseOutExpo,
        ] {
            assert!(ease(easing, 0.25) > 0.25, "{easing:?}");
        }
        for easing in [
            AnimationEasing::EaseInSine,
            AnimationEasing::EaseInQuad,
            AnimationEasing::EaseInCubic,
            AnimationEasing::EaseInQuint,
            AnimationEasing::EaseInExpo,
        ] {
            assert!(ease(easing, 0.25) < 0.25, "{easing:?}");
        }
        assert!((ease(AnimationEasing::Linear, 0.25) - 0.25).abs() < f64::EPSILON);
        assert!((ease(AnimationEasing::EaseOutCubic, 0.5) - 0.875).abs() < 1e-12);
    }

    #[test]
    fn ease_in_out_is_the_original_circular_curve() {
        for step in 0..=20_u32 {
            let t = f64::from(step) / 20.0;
            let original = if t < 0.5 {
                (1.0 - (1.0 - (2.0 * t).powi(2)).sqrt()) / 2.0
            } else {
                f64::midpoint((1.0 - (-2.0 * t + 2.0).powi(2)).sqrt(), 1.0)
            };
            assert!((ease(AnimationEasing::EaseInOut, t) - original).abs() < 1e-12);
        }
    }

    #[test]
    fn spring_is_the_default_and_settles_on_its_target_without_bouncing() {
        assert_eq!(AnimationEasing::default(), AnimationEasing::Spring);
        let omega = SPRING_SETTLE / 0.25;
        let (end, speed) = spring(0.0, 0.0, 800.0, omega, 0.25);
        assert!((end - 800.0).abs() < 1.0, "{end}");
        assert!(speed.abs() < 30.0, "{speed}");
        let mut previous = 0.0;
        for step in 1..=100_u32 {
            let (x, _) = spring(0.0, 0.0, 800.0, omega, 0.25 * f64::from(step) / 100.0);
            assert!((previous..=800.0).contains(&x), "bounced at step {step}: {x}");
            previous = x;
        }
        let (half, _) = spring(0.0, 0.0, 1.0, SPRING_SETTLE, SPRING_HALF);
        assert!((half - 0.5).abs() < 1e-3, "{half}");
    }

    #[test]
    fn an_interrupted_spring_keeps_its_speed_and_place() {
        let omega = SPRING_SETTLE / 0.25;
        let (x, v) = spring(0.0, 0.0, 800.0, omega, 0.05);
        // Retarget the other way: the new spring starts where and as fast as the old one was.
        let (x2, v2) = spring(x, v, -400.0, omega, 0.0);
        assert!((x2 - x).abs() < 1e-9 && (v2 - v).abs() < 1e-9);
        // And still heads toward the old target for a moment, instead of reversing at once.
        let (x3, _) = spring(x, v, -400.0, omega, 0.004);
        assert!(x3 > x, "{x} -> {x3}");
    }

    #[test]
    fn spring_transitions_carry_velocity_into_the_replacement() {
        let start = Instant::now();
        let from = rect(0.0, 0.0, 400.0, 300.0);
        let to = rect(800.0, 0.0, 400.0, 300.0);
        let mut first = Motion::new(60.0, 0.25, AnimationEasing::Spring);
        first.add(window(1), from, to);
        first.start(start);
        let _ = first.tick(start + Duration::from_millis(17), Duration::ZERO);
        let _ = first.tick(start + Duration::from_millis(50), Duration::ZERO);
        let moving = first.transitions.first().unwrap().velocity.now;
        assert!(moving.x > 0.0, "{moving:?}");

        let mut next = Motion::new(60.0, 0.25, AnimationEasing::Spring);
        next.add(window(1), from, from);
        let replaced = first.interrupt(next, start + Duration::from_millis(50));
        assert_eq!(replaced.transitions.first().unwrap().velocity.start, moving);
    }

    #[test]
    fn sampling_follows_elapsed_time_at_any_rate_and_finishes_exactly() {
        let start = Instant::now();
        let mut results = Vec::new();
        for fps in [60.0, 120.0] {
            let mut motion = Motion::new(fps, 0.3, AnimationEasing::EaseInOut);
            motion.add(
                window(1),
                rect(0.0, 0.0, 10.0, 10.0),
                rect(100.0, 50.0, 20.0, 30.0),
            );
            motion.start(start);
            let mut frames = Vec::new();
            // The first tick lands one frame in, so the clock stays where it started.
            let first = Duration::from_secs_f64(1.0 / fps);
            for at in [
                first,
                Duration::from_millis(150),
                Duration::from_millis(300),
            ] {
                frames.extend(motion.tick(start + at, Duration::ZERO).frames);
                // A duplicate wake must not advance time or replay a frame.
                assert_eq!(motion.tick(start + at, Duration::ZERO).frames, []);
            }
            assert_eq!(frames.len(), 3);
            assert_eq!(frames.get(1).unwrap().frame.origin, Point::new(50.0, 25.0));
            assert_eq!(frames.get(2).unwrap().frame, rect(100.0, 50.0, 20.0, 30.0));
            assert!(motion.is_complete());
            assert_eq!(
                motion.tick(start + Duration::from_secs(1), Duration::ZERO),
                Tick::default()
            );
            results.push(frames.split_off(1));
        }
        assert_eq!(results.first(), results.get(1));
    }

    #[test]
    fn mixed_display_transitions_keep_independent_refresh_rates() {
        let start = Instant::now();
        let mut motion = Motion::new(240., 1., AnimationEasing::Linear);
        let from = rect(0., 0., 400., 400.);
        let to = rect(1200., 0., 400., 400.);
        motion.add(window(1), from, to);
        motion.add_with_interval(window(2), from, to, Duration::from_secs_f64(1. / 60.));
        motion.start(start);
        let (mut fast, mut slow) = (0, 0);
        for n in 1..=120 {
            let now = start + Duration::from_secs_f64(f64::from(n) / 240.);
            let tick = motion.tick(now, Duration::from_secs_f64(0.5 / 240.));
            for frame in tick.frames {
                if frame.window == window(1) {
                    fast += 1;
                } else {
                    slow += 1;
                }
            }
        }
        assert_eq!((fast, slow), (120, 30));
    }

    #[test]
    fn slowest_refresh_picks_lowest_and_treats_unknown_as_60() {
        assert!((slowest_refresh([240.0, 120.0]) - 120.0).abs() < f64::EPSILON);
        assert!((slowest_refresh([240.0]) - 240.0).abs() < f64::EPSILON);
        assert!((slowest_refresh([240.0, 0.0]) - 60.0).abs() < f64::EPSILON);
        assert!((slowest_refresh([]) - 60.0).abs() < f64::EPSILON);
    }

    #[test]
    fn half_refresh_slack_keeps_120fps_even_on_jittery_240hz_ticks() {
        let start = Instant::now();
        let tick = 1.0 / 240.0;
        let mut motion = Motion::new(120.0, 1.0, AnimationEasing::default());
        motion.add(
            window(1),
            rect(0.0, 0.0, 10.0, 10.0),
            rect(1000.0, 0.0, 10.0, 10.0),
        );
        motion.start(start);
        let mut sent = Vec::new();
        for n in 1..=200_u32 {
            // Frames fall due right on a tick; real ticks land a hair early or late.
            let jitter = if n % 3 == 0 { -0.0002 } else { 0.0002 };
            let at = start + Duration::from_secs_f64(f64::from(n).mul_add(tick, jitter));
            if !motion.tick(at, Duration::from_secs_f64(tick / 2.0)).frames.is_empty() {
                sent.push(n);
            }
        }
        assert!(sent.len() > 50);
        assert!(sent.windows(2).all(|pair| pair[1] - pair[0] == 2), "{sent:?}");
    }

    #[test]
    fn reusing_tick_storage_clears_stale_frames_and_deadlines() {
        let start = Instant::now();
        let mut motion = Motion::new(60., 0.2, AnimationEasing::Linear);
        motion.add(window(1), rect(0., 0., 100., 100.), rect(500., 0., 100., 100.));
        motion.start(start);
        let mut tick = Tick::default();
        motion.tick_into(start + Duration::from_millis(17), Duration::ZERO, &mut tick);
        assert_eq!(tick.frames.len(), 1);
        let capacity = tick.frames.capacity();
        motion.tick_into(start + Duration::from_millis(18), Duration::ZERO, &mut tick);
        assert_eq!(tick.frames, []);
        assert!(tick.next.is_some());
        motion.tick_into(start + Duration::from_secs(1), Duration::ZERO, &mut tick);
        assert!(tick.frames[0].landed);
        assert_eq!(tick.next, None);
        assert_eq!(capacity, tick.frames.capacity());
    }

    #[test]
    fn missed_intervals_are_skipped_not_replayed() {
        let start = Instant::now();
        let mut motion = Motion::new(60.0, 1.0, AnimationEasing::Linear);
        motion.add(
            window(1),
            rect(0.0, 0.0, 10.0, 10.0),
            rect(600.0, 0.0, 10.0, 10.0),
        );
        motion.start(start);
        assert_eq!(
            motion.tick(start + Duration::from_millis(17), Duration::ZERO).frames.len(),
            1
        );
        // Half a second goes by with ripple busy: one frame, where the window should be by now.
        // The clock started a frame before the first frame, at 17 ms less one interval.
        let late = motion.tick(start + Duration::from_millis(517), Duration::ZERO);
        assert_eq!(late.frames.len(), 1);
        let frame = late.frames.first().unwrap().frame;
        let elapsed = 0.517 - (0.017 - 1.0 / 60.0);
        assert!((frame.origin.x - 600.0 * elapsed).abs() < 1e-3, "{frame:?}");
        assert_eq!(
            motion.tick(start + Duration::from_millis(520), Duration::ZERO).frames,
            []
        );
    }

    #[test]
    fn frames_stay_between_their_endpoints_and_resize_continuously() {
        let start = Instant::now();
        // Growing toward the screen's right edge, while moving right.
        let from = rect(0.0, 0.0, 100.0, 100.0);
        let to = rect(400.0, 0.0, 600.0, 100.0);
        let mut motion = Motion::new(60.0, 0.25, AnimationEasing::EaseInOut);
        motion.add(window(1), from, to);
        motion.start(start);
        let mut sizes_written = 0;
        for step in 1..=20_u32 {
            let tick = motion.tick(
                start + Duration::from_millis(u64::from(step) * 17),
                Duration::ZERO,
            );
            for frame in tick.frames {
                assert!(frame.frame.max().x <= 1000.0 + 1e-9, "{frame:?}");
                assert!(frame.frame.origin.x >= -1e-9, "{frame:?}");
                sizes_written += usize::from(frame.set_size);
            }
        }
        assert!(motion.is_complete());
        assert!(
            sizes_written > 10,
            "expected intermediate sizes and exact landing"
        );
    }

    #[test]
    fn interrupting_continues_shared_windows_and_carries_the_rest() {
        let start = Instant::now();
        let mut first = Motion::new(60.0, 0.3, AnimationEasing::EaseInOut);
        first.add(
            window(1),
            rect(0.0, 0.0, 10.0, 10.0),
            rect(50.0, 60.0, 10.0, 10.0),
        );
        first.add(
            window(2),
            rect(10.0, 0.0, 10.0, 10.0),
            rect(60.0, 60.0, 10.0, 10.0),
        );
        first.add(
            window(4),
            rect(20.0, 0.0, 10.0, 10.0),
            rect(70.0, 60.0, 10.0, 10.0),
        );
        first.start(start);
        let _ = first.tick(start + Duration::from_millis(17), Duration::ZERO);
        let _ = first.tick(start + Duration::from_millis(60), Duration::ZERO);
        let now_at = |motion: &Motion, index: u32| {
            motion.transitions().iter().find(|t| t.window() == window(index)).cloned()
        };
        let moved = now_at(&first, 1).unwrap().frame();
        let carried = now_at(&first, 2).unwrap().frame();

        let mut second = Motion::new(60.0, 0.3, AnimationEasing::EaseInOut);
        second.add(
            window(1),
            rect(50.0, 60.0, 10.0, 10.0),
            rect(80.0, 90.0, 10.0, 10.0),
        );
        second.add(
            window(3),
            rect(30.0, 0.0, 10.0, 10.0),
            rect(90.0, 90.0, 10.0, 10.0),
        );
        second.mark_handled(window(4));
        let second = first.interrupt(second, start + Duration::from_millis(60));

        // Window 1 continues from where it was shown, not from the new layout's stale start.
        assert_eq!(now_at(&second, 1).unwrap().from(), moved);
        assert_eq!(now_at(&second, 1).unwrap().to(), rect(80.0, 90.0, 10.0, 10.0));
        // Window 2 isn't in the new motion, so it carries on to its old target from here.
        assert_eq!(now_at(&second, 2).unwrap().frame(), carried);
        assert_eq!(now_at(&second, 2).unwrap().to(), rect(60.0, 60.0, 10.0, 10.0));
        // Window 3 is new; window 4 was handled by the new motion, so it stops.
        assert!(now_at(&second, 3).is_some());
        assert!(now_at(&second, 4).is_none());
    }

    #[test]
    fn unchanged_motion_reuses_storage_and_replacement_keeps_one_slot_per_window() {
        let start = Instant::now();
        let make = || Motion::new(240., 0.22, AnimationEasing::Spring);
        let from = rect(0., 0., 200., 300.);
        let to = rect(150., 0., 350., 300.);
        let mut motion = make();
        for n in 1..=64 {
            motion.add(window(n), from, to);
        }
        motion.start(start);
        let frames = motion.transitions().as_ptr();
        let now = start + Duration::from_millis(5);
        let _ = motion.tick(now, Duration::ZERO);
        motion = motion.interrupt(make(), now);
        assert_eq!(motion.transitions().as_ptr(), frames);

        let mut next = make();
        next.mark_handled(window(2));
        next.add(window(1), to, from);
        next.mark_handled(window(1));
        next.add(window(3), to, from);
        next.add(window(3), to, rect(10., 0., 200., 300.));
        motion = motion.interrupt(next, now);
        assert_eq!(motion.transitions().len(), 63);
        assert!(motion.active_transition(window(2)).is_none());
        assert_eq!(motion.active_transition(window(1)).unwrap().to(), from);
        assert_eq!(motion.active_transition(window(3)).unwrap().to().origin.x, 10.);
        for t in motion.transitions() {
            assert_eq!(motion.active_transition(t.window()), Some(t));
        }
        let tick = motion.tick(start + Duration::from_millis(230), Duration::ZERO);
        assert_eq!(tick.frames.len(), 63);
        assert!(tick.frames.iter().all(|frame| frame.landed));
        assert!(motion.active_transition(window(64)).is_none());
        let retired = motion.interrupt(make(), start + Duration::from_millis(235));
        assert_eq!(retired.transitions(), []);
        assert!(retired.slots.is_empty());
    }

    #[test]
    fn split_edges_stay_together_across_unrelated_relayouts() {
        for (fps, duration) in [(100.0, 0.3), (240.0, 0.22)] {
            let start = Instant::now();
            let make = || Motion::new(fps, duration, AnimationEasing::Spring);
            let mut motion = make();
            motion.add(window(1), rect(0., 0., 1200., 800.), rect(0., 0., 800., 800.));
            motion.add(
                window(2),
                rect(1200., 0., 800., 800.),
                rect(800., 0., 1200., 800.),
            );
            motion.start(start);
            let mut worst = 0.0_f64;
            for n in 1..=120 {
                let at = Duration::from_secs_f64(f64::from(n) / 240.);
                let tick = motion.tick(start + at, Duration::from_secs_f64(0.5 / 240.));
                let pair = motion.transitions();
                worst = worst.max(
                    (pair[0].frame().size.width.round() - pair[1].frame().origin.x.round()).abs(),
                );
                if tick.next.is_none() {
                    assert!(worst <= 1.0, "worst split error {worst}");
                    assert!(at.as_secs_f64() <= duration + 1. / fps);
                    assert_eq!(pair[0].frame(), pair[0].to());
                    break;
                }
                if n % 12 == 0 && n <= 48 {
                    motion = motion.interrupt(make(), start + at);
                }
            }
            assert!(motion.is_complete());
        }
    }

    #[test]
    fn split_reversals_keep_the_divider_together_and_land_after_the_last_command() {
        for hz in [60, 120, 240] {
            let fps = f64::from(hz);
            let start = Instant::now();
            let split = |from: f64, to: f64| {
                let mut motion = Motion::new(fps, 0.22, AnimationEasing::Spring);
                let left = |x| rect(-2000., 0., x, 800.);
                let right = |x| rect(x - 2000., 0., 2000. - x, 800.);
                motion.add(window(1), left(from), left(to));
                motion.add(window(2), right(from), right(to));
                motion
            };
            let mut motion = split(1200., 800.);
            motion.start(start);
            let mut reversals = 0;
            for tick in 1..=hz {
                let elapsed = f64::from(tick) / fps;
                let now = start + Duration::from_secs_f64(elapsed);
                let sample = motion.tick(now, Duration::from_secs_f64(0.5 / fps));
                let pair = motion.transitions();
                let left = pair[0].frame().round();
                let right = pair[1].frame().round();
                assert!(
                    (left.max().x - right.origin.x).abs() <= 1.,
                    "{hz} Hz tick {tick}"
                );
                if sample.next.is_none() {
                    assert_eq!(reversals, 4);
                    assert!((0.42..=0.42 + 1. / fps).contains(&elapsed));
                    assert_eq!(left, rect(-2000., 0., 800., 800.));
                    assert_eq!(right, rect(-1200., 0., 1200., 800.));
                    break;
                }
                // Change direction every 50 ms, using the old targets as stale origins.
                if tick % (hz / 20) == 0 && reversals < 4 {
                    let next = if reversals % 2 == 0 {
                        split(800., 1200.)
                    } else {
                        split(1200., 800.)
                    };
                    motion = motion.interrupt(next, now);
                    assert_eq!(motion.transitions()[0].frame().round(), left);
                    assert_eq!(motion.transitions()[1].frame().round(), right);
                    reversals += 1;
                }
            }
            assert!(motion.is_complete());
        }
    }

    #[test]
    fn finishing_gives_every_window_its_target() {
        let start = Instant::now();
        let mut motion = Motion::new(60.0, 0.3, AnimationEasing::Spring);
        motion.add(
            window(1),
            rect(0.0, 0.0, 10.0, 10.0),
            rect(50.0, 60.0, 20.0, 10.0),
        );
        motion.add(
            window(2),
            rect(10.0, 0.0, 10.0, 10.0),
            rect(60.0, 60.0, 10.0, 10.0),
        );
        motion.start(start);
        let _ = motion.tick(start + Duration::from_millis(17), Duration::ZERO);
        let frames = motion.finish(start + Duration::from_millis(20));
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().all(|frame| frame.set_size));
        assert_eq!(frames.first().unwrap().frame, rect(50.0, 60.0, 20.0, 10.0));
        assert!(motion.is_complete());
        assert_eq!(
            motion.tick(start + Duration::from_millis(40), Duration::ZERO).frames,
            []
        );
    }
}
