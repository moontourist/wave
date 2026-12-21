//! Bounded dispatch and placement timings. Windows reports submission, not presentation.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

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

#[derive(Debug, Default)]
pub(super) struct Metrics {
    frames: Samples,
    queue: Samples,
    frame_count: u64,
    pub(super) checks: u64,
    submissions: Samples,
    pipe_batches: u64,
    pipe_messages: u64,
    max_batch: usize,
    resize_calls: u64,
    move_calls: u64,
    failed_calls: u64,
    pub(super) corrections: u64,
    pub(super) switches: u64,
    pub(super) stale_focus: u64,
}

impl Metrics {
    pub(super) fn frame(&mut self, started: Instant) {
        self.frame_count += 1;
        self.frames.record(started.elapsed());
    }

    pub(super) fn queue_delay(&mut self, delay: Duration) { self.queue.record(delay); }

    pub(super) fn pipe_batch(&mut self, count: usize) {
        if count > 0 {
            self.pipe_batches += 1;
            self.pipe_messages += u64::try_from(count).unwrap_or_default();
            self.max_batch = self.max_batch.max(count);
        }
    }

    pub(super) fn submit(&mut self, resize: bool, write: impl FnOnce() -> bool) -> bool {
        let now = Instant::now();
        let success = write();
        self.submissions.record(now.elapsed());
        if resize {
            self.resize_calls += 1;
        } else {
            self.move_calls += 1;
        }
        self.failed_calls += u64::from(!success);
        success
    }

    pub(super) fn snapshot(&self) -> Value {
        json!({
            "frame_handler":self.frames.summary(),
            "frame_queue_delay":self.queue.summary(),
            "frame_wakes":self.frame_count,
            "landing_checks":self.checks,
            "pipe_batches":self.pipe_batches,
            "pipe_messages":self.pipe_messages,
            "max_pipe_batch":self.max_batch,
            "placement":self.submissions.summary(),
            "moves":self.move_calls,
            "resizes":self.resize_calls,
            "placement_failures":self.failed_calls,
            "landing_corrections":self.corrections,
            "workspace_switches":self.switches,
            "stale_focus_events":self.stale_focus,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_latency_and_pipe_bursts_are_reported_separately() {
        let mut stats = Metrics::default();
        for delay in 1..=100 {
            stats.queue_delay(Duration::from_micros(delay));
        }
        for size in [8, 8, 7, 0] {
            stats.pipe_batch(size);
        }
        let snapshot = stats.snapshot();
        assert_eq!(snapshot["frame_queue_delay"]["p95_us"], 95);
        assert_eq!(snapshot["frame_handler"]["count"], 0);
        assert_eq!(snapshot["pipe_batches"], 3);
        assert_eq!(snapshot["max_pipe_batch"], 8);
        assert_eq!(snapshot["pipe_messages"], 23);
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
