//! Bounded dispatch and placement timings. Windows reports submission, not presentation.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ripple_core::common::collections::HashMap;
use ripple_core::display::SpaceId;
use ripple_core::geometry::Rect;
use ripple_core::window::WindowId;
use ripple_win32::frame_clock::{FrameTiming, WakeSource};
use serde_json::{Value, json};

use super::Manager;

const MAX_CLIENTS: usize = 32;

impl Manager {
    pub(super) fn metrics_snapshot(&self) -> Value {
        let mut report = self.metrics.snapshot();
        let rates: Vec<_> = self
            .displays
            .iter()
            .map(|display| {
                json!({
                    "space": display.space.get(),
                    "device_id": display.device,
                    "reported_hz": display.refresh,
                    "target_hz": self.display_fps(display.refresh),
                })
            })
            .collect();
        if let Some(fields) = report.as_object_mut() {
            fields.insert("display_rates".into(), Value::Array(rates));
        }
        report
    }
}

#[derive(Debug, Default)]
struct Samples(VecDeque<u64>);

impl Samples {
    fn record(&mut self, elapsed: Duration) {
        if self.0.len() >= 128 {
            self.0.pop_front();
        }
        self.0.push_back(u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX));
    }

    fn summary(&self) -> Value {
        let mut values: Vec<_> = self.0.iter().copied().collect();
        values.sort_unstable();
        let percentile = |percent: usize| {
            values.get((values.len() * percent).div_ceil(100).saturating_sub(1)).copied()
        };
        json!({"count":values.len(),"p50_us":percentile(50),"p95_us":percentile(95)})
    }
}

/// The first pre-write sample or the last change seen during one transition.
#[derive(Debug)]
struct Observation {
    bounds: Rect,
    at: Instant,
    changed: bool,
    submitted: Instant,
    space: SpaceId,
}

/// One process on one destination display. No titles, executable paths or frame contents.
#[derive(Debug, Default)]
struct Client {
    last_used: u64,
    writes: Samples,
    first: Samples,
    changes: Samples,
    unchanged: u64,
    checks: u64,
    corrections: u64,
}

#[derive(Debug, Default)]
struct Clients {
    sequence: u64,
    recent: HashMap<(SpaceId, u32), Client>,
}

impl Clients {
    fn touch(&mut self, space: SpaceId, pid: u32) -> &mut Client {
        let key = (space, pid);
        if self.recent.len() >= MAX_CLIENTS
            && !self.recent.contains_key(&key)
            && let Some((&oldest, _)) = self.recent.iter().min_by_key(|(_, entry)| entry.last_used)
        {
            self.recent.remove(&oldest);
        }
        self.sequence += 1;
        let entry = self.recent.entry(key).or_default();
        entry.last_used = self.sequence;
        entry
    }

    fn summary(&self) -> Vec<Value> {
        let mut rows: Vec<_> = self.recent.iter().collect();
        rows.sort_unstable_by_key(|(key, _)| **key);
        rows.into_iter()
            .map(|((space, pid), entry)| {
                json!({
                    "space": space.get(),
                    "pid": pid,
                    "write_interval": entry.writes.summary(),
                    "first_bounds_change": entry.first.summary(),
                    "bounds_change_interval": entry.changes.summary(),
                    "no_change_before_landing": entry.unchanged,
                    "landing_checks": entry.checks,
                    "landing_corrections": entry.corrections,
                })
            })
            .collect()
    }
}

#[derive(Debug, Default)]
pub(super) struct Metrics {
    frames: Samples,
    outline_resizes: Samples,
    queue: Samples,
    frame_count: u64,
    checks: u64,
    clients: Clients,
    compositor_interval: Samples,
    fallback_interval: Samples,
    compositor_wakes: u64,
    fallback_wakes: u64,
    deadline_wakes: u64,
    coalesced: u64,
    submissions: Samples,
    observations: HashMap<WindowId, Observation>,
    first_change: Samples,
    change_interval: Samples,
    unchanged_landings: u64,
    pipe_batches: u64,
    pipe_messages: u64,
    max_batch: usize,
    resize_calls: u64,
    move_calls: u64,
    failed_calls: u64,
    corrections: u64,
    pub(super) switches: u64,
    pub(super) stale_focus: u64,
    focus_confirmation: Samples,
    pub(super) focus_requests: u64,
    pub(super) focus_denied: u64,
    pub(super) focus_timeouts: u64,
    pub(super) focus_cancelled: u64,
}

impl Metrics {
    pub(super) fn reset_display_history(&mut self) {
        self.cancel_all();
        self.clients = Clients::default();
        self.compositor_interval.0.clear();
        self.fallback_interval.0.clear();
    }

    pub(super) fn landing(&mut self, id: WindowId, space: SpaceId, correction: bool) {
        let client = self.clients.touch(space, id.pid);
        self.checks += 1;
        client.checks += 1;
        self.corrections += u64::from(correction);
        client.corrections += u64::from(correction);
    }

    pub(super) fn confirmed_focus(&mut self, elapsed: Duration) {
        self.focus_confirmation.record(elapsed);
    }

    /// Only successful animated writes contribute. A single write has no comparison.
    pub(super) fn observe(
        &mut self,
        id: WindowId,
        space: SpaceId,
        at: Instant,
        bounds: Rect,
        landed: bool,
    ) {
        if self.observations.get(&id).is_some_and(|old| old.space != space) {
            self.cancel(id);
        }
        let client = self.clients.touch(space, id.pid);
        if let Some(previous) = self.observations.get_mut(&id) {
            client.writes.record(at.saturating_duration_since(previous.submitted));
            previous.submitted = at;
            if previous.bounds != bounds {
                let elapsed = at.saturating_duration_since(previous.at);
                if previous.changed {
                    self.change_interval.record(elapsed);
                    client.changes.record(elapsed);
                } else {
                    self.first_change.record(elapsed);
                    client.first.record(elapsed);
                }
                previous.bounds = bounds;
                previous.at = at;
                previous.changed = true;
            }
            if landed {
                self.unchanged_landings += u64::from(!previous.changed);
                client.unchanged += u64::from(!previous.changed);
                self.cancel(id);
            }
        } else if !landed {
            self.observations.insert(id, Observation {
                bounds,
                at,
                changed: false,
                submitted: at,
                space,
            });
        }
    }

    pub(super) fn cancel(&mut self, id: WindowId) { self.observations.remove(&id); }

    pub(super) fn cancel_all(&mut self) { self.observations.clear(); }

    pub(super) fn frame(&mut self, started: Instant) {
        self.frame_count += 1;
        self.frames.record(started.elapsed());
    }

    pub(super) fn outline_resize(&mut self, elapsed: Duration) {
        self.outline_resizes.record(elapsed);
    }

    pub(super) fn wake(&mut self, timing: FrameTiming) {
        self.queue.record(timing.queue_delay);
        self.coalesced += timing.coalesced;
        match timing.source {
            WakeSource::Compositor => {
                self.compositor_wakes += 1;
                if let Some(gap) = timing.interval {
                    self.compositor_interval.record(gap);
                }
            }
            WakeSource::Fallback => {
                self.fallback_wakes += 1;
                if let Some(gap) = timing.interval {
                    self.fallback_interval.record(gap);
                }
            }
            WakeSource::Deadline => self.deadline_wakes += 1,
        }
    }

    pub(super) fn pipe_batch(&mut self, count: usize) {
        if count > 0 {
            self.pipe_batches += 1;
            self.pipe_messages += u64::try_from(count).unwrap_or_default();
            self.max_batch = self.max_batch.max(count);
        }
    }

    pub(super) fn submit(&mut self, resize: bool, write: impl FnOnce() -> bool) -> bool {
        self.submit_with_sample(resize, || write().then_some(())).is_some()
    }

    pub(super) fn submit_with_sample<T>(
        &mut self,
        resize: bool,
        write: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        let now = Instant::now();
        let sample = write();
        self.submissions.record(now.elapsed());
        if resize {
            self.resize_calls += 1;
        } else {
            self.move_calls += 1;
        }
        self.failed_calls += u64::from(sample.is_none());
        sample
    }

    pub(super) fn snapshot(&self) -> Value {
        json!({
            "frame_handler":self.frames.summary(),
            "outline_resize":self.outline_resizes.summary(),
            "frame_queue_delay":self.queue.summary(),
            "frame_wakes":self.frame_count,
            "compositor_wakes":self.compositor_wakes,
            "compositor_interval":self.compositor_interval.summary(),
            "fallback_wakes":self.fallback_wakes,
            "fallback_interval":self.fallback_interval.summary(),
            "deadline_wakes":self.deadline_wakes,
            "coalesced_wakes":self.coalesced,
            "motion_by_process_display":self.clients.summary(),
            "landing_checks":self.checks,
            "pipe_batches":self.pipe_batches,
            "pipe_messages":self.pipe_messages,
            "max_pipe_batch":self.max_batch,
            "placement":self.submissions.summary(),
            "first_bounds_change":self.first_change.summary(),
            "bounds_change_interval":self.change_interval.summary(),
            "no_change_before_landing":self.unchanged_landings,
            "moves":self.move_calls,
            "resizes":self.resize_calls,
            "placement_failures":self.failed_calls,
            "landing_corrections":self.corrections,
            "workspace_switches":self.switches,
            "stale_focus_events":self.stale_focus,
            "focus_requests":self.focus_requests,
            "focus_denied":self.focus_denied,
            "focus_timeouts":self.focus_timeouts,
            "focus_cancelled":self.focus_cancelled,
            "focus_confirmation":self.focus_confirmation.summary(),
        })
    }
}

#[cfg(test)]
mod tests {
    use ripple_core::geometry::{Point, Size};

    use super::*;

    #[test]
    fn repeated_bounds_do_not_reset_the_delay_or_count_as_movement() {
        let mut stats = Metrics::default();
        let start = Instant::now();
        let id = WindowId::try_new(2, 1).unwrap();
        let other = WindowId::try_new(2, 2).unwrap();
        let tile = Rect::new(Point::ZERO, Size::new(800., 600.));
        let wider = Rect::new(Point::ZERO, Size::new(820., 600.));
        let moved = Rect::new(Point::new(20., 0.), wider.size);
        let mut sample = |window, ms, frame, landed| {
            stats.observe(
                window,
                SpaceId::new(1),
                start + Duration::from_millis(ms),
                frame,
                landed,
            );
        };
        sample(id, 0, tile, false);
        sample(other, 2, moved, false);
        sample(id, 4, tile, false);
        sample(id, 8, wider, false);
        sample(other, 10, moved, true);
        sample(id, 12, wider, false);
        sample(id, 20, moved, true);
        let snapshot = stats.snapshot();
        assert_eq!(snapshot["first_bounds_change"]["count"], 1);
        assert_eq!(snapshot["first_bounds_change"]["p50_us"], 8000);
        assert_eq!(snapshot["bounds_change_interval"]["count"], 1);
        assert_eq!(snapshot["bounds_change_interval"]["p95_us"], 12000);
        assert_eq!(snapshot["no_change_before_landing"], 1);
        let client = &snapshot["motion_by_process_display"][0];
        assert_eq!(client["pid"], 2);
        assert_eq!(client["write_interval"]["count"], 5);
        assert_eq!(client["write_interval"]["p50_us"], 4000);
        assert_eq!(client["bounds_change_interval"]["p50_us"], 12000);
        assert_eq!(client["no_change_before_landing"], 1);
        assert!(stats.observations.is_empty());
    }

    #[test]
    fn changing_displays_starts_a_fresh_comparison_and_scopes_corrections() {
        let mut stats = Metrics::default();
        let start = Instant::now();
        let id = WindowId::try_new(7, 1).unwrap();
        let other = WindowId::try_new(8, 1).unwrap();
        let a = SpaceId::new(1);
        let b = SpaceId::new(2);
        let tile = Rect::new(Point::ZERO, Size::new(800., 600.));
        stats.observe(id, a, start, tile, false);
        stats.observe(id, b, start + Duration::from_millis(15), Rect::ZERO, false);
        stats.observe(id, b, start + Duration::from_millis(19), tile, true);
        stats.landing(id, b, true);
        stats.landing(other, b, false);
        let report = stats.snapshot();
        assert_eq!(report["first_bounds_change"]["count"], 1);
        let rows = &report["motion_by_process_display"];
        assert_eq!(rows[0]["space"], 1);
        assert_eq!(rows[0]["write_interval"]["count"], 0);
        assert_eq!(rows[0]["landing_checks"], 0);
        assert_eq!(rows[1]["space"], 2);
        assert_eq!(rows[1]["first_bounds_change"]["p50_us"], 4000);
        assert_eq!(rows[1]["landing_corrections"], 1);
        assert_eq!(rows[2]["pid"], 8);
        assert_eq!(rows[2]["landing_checks"], 1);
        assert_eq!(rows[2]["landing_corrections"], 0);
    }

    #[test]
    fn display_history_evicts_the_least_recent_pair_and_preserves_session_totals_on_reset() {
        let mut stats = Metrics::default();
        let space = SpaceId::new(1);
        let id = |pid| WindowId::try_new(pid, 1).unwrap();
        for pid in 1..=32 {
            stats.landing(id(pid), space, false);
        }
        stats.landing(id(1), space, true);
        stats.landing(id(33), space, false);
        assert_eq!(stats.clients.recent.len(), MAX_CLIENTS);
        assert!(!stats.clients.recent.contains_key(&(space, 2)));
        stats.observe(id(1), space, Instant::now(), Rect::ZERO, false);
        stats.wake(FrameTiming {
            source: WakeSource::Fallback,
            queue_delay: Duration::ZERO,
            interval: Some(Duration::from_millis(8)),
            coalesced: 0,
        });
        stats.reset_display_history();
        let report = stats.snapshot();
        assert!(stats.observations.is_empty());
        assert_eq!(report["motion_by_process_display"], json!([]));
        assert_eq!(report["fallback_interval"]["count"], 0);
        assert_eq!(report["fallback_wakes"], 1);
        assert_eq!(report["landing_checks"], 34);
        assert_eq!(report["landing_corrections"], 1);
    }

    #[test]
    fn cancelled_and_single_write_moves_never_inherit_an_old_sample() {
        let mut stats = Metrics::default();
        let id = WindowId::try_new(1, 1).unwrap();
        let start = Instant::now();
        let tile = Rect::new(Point::ZERO, Size::new(900., 600.));
        let space = SpaceId::new(1);
        stats.observe(id, space, start, tile, false);
        stats.cancel(id);
        stats.observe(id, space, start + Duration::from_secs(1), Rect::ZERO, true);
        assert!(stats.observations.is_empty());
        stats.observe(id, space, start + Duration::from_secs(2), tile, false);
        stats.cancel_all();
        assert!(stats.observations.is_empty());
        let snapshot = stats.snapshot();
        assert_eq!(snapshot["first_bounds_change"]["count"], 0);
        assert_eq!(snapshot["no_change_before_landing"], 0);
    }

    #[test]
    fn queue_latency_and_pipe_bursts_are_reported_separately() {
        let mut stats = Metrics::default();
        for delay in 1..=100 {
            stats.wake(FrameTiming {
                source: WakeSource::Compositor,
                queue_delay: Duration::from_micros(delay),
                interval: Some(Duration::from_millis(4)),
                coalesced: 1,
            });
        }
        for size in [8, 8, 7, 0] {
            stats.pipe_batch(size);
        }
        let snapshot = stats.snapshot();
        assert_eq!(snapshot["frame_queue_delay"]["p95_us"], 95);
        assert_eq!(snapshot["frame_handler"]["count"], 0);
        assert_eq!(snapshot["compositor_interval"]["p95_us"], 4000);
        assert_eq!(snapshot["coalesced_wakes"], 100);
        assert_eq!(snapshot["fallback_interval"]["count"], 0);
        assert_eq!(snapshot["pipe_batches"], 3);
        assert_eq!(snapshot["max_pipe_batch"], 8);
        assert_eq!(snapshot["pipe_messages"], 23);
    }

    #[test]
    fn outline_cost_is_separate_from_placement_and_frame_samples() {
        let mut stats = Metrics::default();
        stats.outline_resize(Duration::from_micros(550));
        let report = stats.snapshot();
        assert_eq!(report["outline_resize"]["p95_us"], 550);
        assert_eq!(report["frame_handler"]["count"], 0);
        assert_eq!(report["placement"]["count"], 0);
    }

    #[test]
    fn timing_storage_is_bounded_and_failures_are_counted() {
        let mut stats = Metrics::default();
        assert_eq!(stats.snapshot()["placement"]["p95_us"], Value::Null);
        for n in 0..200 {
            stats.submit(true, || n != 0);
        }
        let snapshot = stats.snapshot();
        assert_eq!(snapshot["placement"]["count"], 128);
        assert_eq!(snapshot["placement_failures"], 1);
        assert_eq!(snapshot["resizes"], 200);
    }
}
