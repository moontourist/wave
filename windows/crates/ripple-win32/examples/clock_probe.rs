//! Measures the compositor clock motion is paced by: how often it ticks, and how evenly.
//! Run it with the displays on: `cargo run -p ripple-win32 --example clock_probe`. While they're
//! off or the PC is locked, Windows reports the clock as occluded and ripple paces motion with a
//! timer instead.

#![expect(
    clippy::print_stdout,
    reason = "a measuring tool, whose output is the point"
)]

use std::time::Instant;

use windows::Win32::Graphics::DirectComposition::DCompositionWaitForCompositorClock;

fn main() {
    let mut gaps = Vec::new();
    let mut failures = Vec::new();
    let mut last = Instant::now();
    let start = last;
    for _ in 0..240 {
        // SAFETY: no handles to wait on besides the clock; waits up to a second.
        let result = unsafe { DCompositionWaitForCompositorClock(None, 1000) };
        if result != 0 {
            failures.push(result);
        }
        let now = Instant::now();
        gaps.push((now - last).as_secs_f64() * 1000.0);
        last = now;
    }
    if let Some(code) = failures.first() {
        println!(
            "the compositor clock didn't tick {} times (first code {code:#x})",
            failures.len()
        );
    }
    gaps.sort_by(f64::total_cmp);
    // Percentiles of 240 gaps, by index.
    let at = |index: usize| gaps.get(index).copied().unwrap_or(0.0);
    println!(
        "{:.1} Hz; gap min {:.2} ms, median {:.2} ms, 99th {:.2} ms, max {:.2} ms",
        240.0 / (last - start).as_secs_f64(),
        at(0),
        at(120),
        at(237),
        at(239)
    );
}
