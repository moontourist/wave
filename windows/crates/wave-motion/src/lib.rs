//! Wave's motion math and deadlines. Callers supply monotonic display timestamps
//! and own the window handles, coordinate units and native presentation policy.
#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// Angular frequency times duration for a critically damped spring at 99.9% travel.
pub const SPRING_SETTLE: f64 = 9.23;

/// Decay shared by every axis sampled at the same time.
#[derive(Debug, Clone, Copy)]
pub struct SpringSample {
    omega: f64,
    elapsed: f64,
    decay: f64,
}

impl SpringSample {
    /// Samples the analytic spring at a time in seconds.
    #[must_use]
    pub fn new(omega: f64, elapsed: f64) -> Self {
        Self {
            omega,
            elapsed,
            decay: (-omega * elapsed).exp(),
        }
    }

    /// Returns position and velocity for a single axis.
    #[must_use]
    pub fn axis(self, from: f64, velocity: f64, to: f64) -> (f64, f64) {
        let offset = from - to;
        let speed = self.omega.mul_add(offset, velocity);
        let distance = speed.mul_add(self.elapsed, offset);
        (
            distance.mul_add(self.decay, to),
            self.omega.mul_add(-distance, speed) * self.decay,
        )
    }

    /// Keeps dimensions inside the range allowed by both layouts on reversal.
    #[must_use]
    pub fn extent(self, from: f64, velocity: f64, to: f64) -> (f64, f64) {
        let (value, speed) = self.axis(from, velocity, to);
        if value < from.min(to) || value > from.max(to) || (to - from).abs() < f64::EPSILON {
            (value.clamp(from.min(to), from.max(to)), 0.)
        } else {
            (value, speed)
        }
    }
}

/// A positive, representable frame interval for a fixed rate.
#[must_use]
pub fn frame_interval(fps: f64) -> Option<Duration> {
    let interval = Duration::try_from_secs_f64(fps.recip()).ok()?;
    let now = Instant::now();
    (now.checked_add(interval)? > now).then_some(interval)
}

/// An independent clock for one transition. Retaining it across layout changes
/// preserves both the next sample and the landing deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeline {
    started: Instant,
    next: Instant,
    interval: Duration,
    duration: Duration,
    first: bool,
    done: bool,
}

impl Timeline {
    /// Schedules the first sample one interval from now.
    #[must_use]
    pub fn start(now: Instant, interval: Duration, duration: Duration) -> Self {
        let interval = interval.max(Duration::from_nanos(1));
        Self {
            started: now,
            next: now.checked_add(interval).unwrap_or(now),
            interval,
            duration,
            first: true,
            done: false,
        }
    }

    /// Whether the final sample has been issued.
    pub fn complete(self) -> bool { self.done }

    /// Time until the next sample or completion, whichever comes first.
    pub fn remaining(self, now: Instant) -> Option<Duration> {
        (!self.done).then(|| {
            self.next
                .saturating_duration_since(now)
                .min(self.duration.saturating_sub(now.saturating_duration_since(self.started)))
        })
    }

    /// Delivers at most one sample per wake and skips missed deadlines.
    pub fn advance(&mut self, now: Instant, slack: Duration) -> Option<f64> {
        if self.done {
            return None;
        }
        // Only ordinary samples may be taken early. A nearby landing deadline
        // must not generate an extra resize just before the exact final write.
        if now.saturating_duration_since(self.started) >= self.duration {
            self.done = true;
            return Some(1.);
        }
        let tolerance = slack.max(Duration::from_micros(1)).min(self.interval / 2);
        if self.next.saturating_duration_since(now) > tolerance
            || self.next.saturating_duration_since(self.started) >= self.duration
        {
            return None;
        }
        if self.first {
            // Keep the sample cadence aligned with the rebased spring after a late start.
            self.started = now.checked_sub(self.interval).unwrap_or(now);
            self.next = now;
            self.first = false;
        }
        let elapsed = now.saturating_duration_since(self.started);
        self.done = elapsed >= self.duration;
        if self.done {
            return Some(1.);
        }
        // Use the same cutoff as admission. Otherwise a delayed wake just before
        // another deadline can service that deadline twice.
        let cutoff = now.checked_add(tolerance).unwrap_or(now);
        let missed =
            cutoff.saturating_duration_since(self.next).as_nanos() / self.interval.as_nanos();
        self.next = u32::try_from(missed + 1)
            .ok()
            .and_then(|count| self.interval.checked_mul(count))
            .and_then(|advance| self.next.checked_add(advance))
            .unwrap_or_else(|| now.checked_add(self.interval).unwrap_or(now));
        Some(elapsed.as_secs_f64() / self.duration.as_secs_f64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_wake_consumes_deadlines_already_within_slack() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut clock = Timeline::start(start, ms(16), ms(220));
        assert!(clock.advance(start + ms(16), ms(2)).is_some());
        // A stall misses 32 ms and ends within the sampling window for 48 ms.
        assert!(clock.advance(start + ms(47), ms(2)).is_some());
        assert_eq!(clock.advance(start + ms(47), ms(2)), None);
        assert_eq!(clock.advance(start + ms(51), ms(2)), None);
        assert!(clock.advance(start + ms(64), ms(2)).is_some());
    }

    #[test]
    fn a_late_first_sample_does_not_trigger_an_immediate_second_write() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut clock = Timeline::start(start, ms(16), ms(220));
        assert!(clock.advance(start + ms(27), ms(2)).is_some());
        assert_eq!(clock.advance(start + ms(31), ms(2)), None);
        assert!(clock.advance(start + ms(43), ms(2)).is_some());
    }

    #[test]
    fn slack_cannot_turn_a_landing_into_an_early_write() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        for duration in [16, 32] {
            let mut clock = Timeline::start(start, ms(16), ms(duration));
            if duration == 32 {
                assert_eq!(clock.advance(start + ms(16), ms(2)), Some(0.5));
            }
            assert_eq!(clock.advance(start + ms(duration - 1), ms(2)), None);
            assert_eq!(clock.advance(start + ms(duration), ms(2)), Some(1.));
        }
    }

    #[test]
    fn the_last_wake_does_not_force_an_extra_intermediate_sample() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut clock = Timeline::start(start, ms(16), ms(50));
        for n in [16, 32, 48] {
            assert!(clock.advance(start + ms(n), ms(2)).is_some());
        }
        assert_eq!(clock.advance(start + ms(49), ms(2)), None);
        assert_eq!(clock.advance(start + ms(50), ms(2)), Some(1.));
        assert!(clock.complete());
    }

    #[test]
    fn impossible_rates_are_rejected() {
        for fps in [f64::INFINITY, f64::NAN, 0., -1., 1e-300, 1e30] {
            assert_eq!(frame_interval(fps), None);
        }
        assert_eq!(frame_interval(100.), Some(Duration::from_millis(10)));
    }
    #[test]
    fn late_first_wake_past_duration_lands_immediately() {
        let now = Instant::now();
        let mut clock = Timeline::start(now, Duration::from_millis(10), Duration::from_millis(220));
        assert_eq!(
            clock.advance(now + Duration::from_secs(1), Duration::ZERO),
            Some(1.)
        );
        assert_eq!(clock.remaining(now), None);
    }
}
