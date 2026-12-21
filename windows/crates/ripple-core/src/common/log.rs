//! Timing for the trace log.

use std::time::Instant;

/// Runs `f` and writes how long it took to the trace log, labeled `desc`.
pub fn trace_misc<T>(desc: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = f();
    tracing::trace!(time = ?start.elapsed(), "{desc}");
    out
}
