# Wave 0.3 motion and responsiveness plan

Target a local 0.3.0-rc.1 candidate. Keep Rust, existing shortcuts, layouts, live config, instant workspace changes, automatic per-display timing and the 220 ms spring. Keep capture and adaptive pacing opt-in while collecting evidence. No new permissions, persistent polling or helper processes. Preserve the existing working tree changes. This plan covers the performance release. The accordion and any Swift UI work have separate scope.

## Execution order

0. **Baseline.** Record the starting revision and existing changes, workspace tests, formatting, strict Clippy and the changed-line audit. Separate historical machine observations from candidate results.
1. **Split animation.** Give the capture worker a small bounded opportunity on fast displays to finish before the first move. Never block the presenter. Reject invalid geometry, retain live fallback, cancel on interruption and always submit exact final bounds. Test readiness, timeout, disconnect and cancellation with simulated time.
2. **Per-app pacing.** Replace alternate sampling with a bounded interval calculated from recent sustained resize cost. Isolate slow resizes from fast apps and translations, preserve first and last samples, recover on a fast batch and respect explicit frame caps. Test mixed apps and changing refresh rates.
3. **Focus.** Replace the blocking global raise lock with cancellable asynchronous admission. Preserve make-key and raise ordering through activation and release before final readback. Measure queue waits separately from activation. Test contention, cancellation and ordering.
4. **Scale and idle work.** Share spring math across a transition and remove unnecessary per-frame work for large window groups. Test mixed multi-window motion, interruption, exact landing and release of idle resources. Compare reproducible headless workloads.
5. **Candidate.** Document controls, results and rollback. Run the Scadoshi review checks, Rust docs, workspace tests, audit, locked build and verify a local ad hoc archive. Keep findings visible and hold publication for unresolved checks.

For each runtime phase write the regression or performance test first, run it, implement the change, then run nightly formatting on touched files, the locked workspace suite and scripts/audit.sh. Apply scadoshi-rust to the diff. No production panics, unchecked indexing, silent casts, new unsafe code or blanket lint exceptions. Separate any pre-existing strict Clippy debt from new diagnostics.

## Desktop and release checks

Use an approved desktop session for disruptive testing. Compare the installed build and candidate on the same display and app mix. Follow PERFORMANCE.md for swaps, reversals, focus changes, rapid window creation, border tracking and idle footprint. Check the compositor's presented count and watch for stale pictures or a jump on cancellation. Record p50 and p95 first movement, gaps, settling, CPU and footprint. Require exact landing, no focus ordering regressions and no sustained idle cost increase. Keep optional paths off by default without evidence of improvement. Restore the starting service, config and workspace after any live test. Release from a reviewed commit through the existing CI tag workflow only after validation and publication approval.

## Results

### 0. Baseline

Started from `b47e500` with local work in the README, changelog, app actor, animation, query and split compositor. The existing mixed-axis write optimization and setup diagnostics are included. Rust 2024 application code, rustc 1.97.1, no declared minimum Rust version. No client or protocol changes.

The initial locked workspace suite passed 993 tests. Formatting and the changed-line audit passed. Strict all-feature Clippy failed with 229 library diagnostics and 285 library test diagnostics. These counts overlap. The historical AppKit comparison in [PERFORMANCE.md](PERFORMANCE.md#december-16-motion-comparison) and the observed Chrome resize batch median of 18.18 ms motivated this work. Neither measurement describes the candidate.

### 1. Split animation

The worker still captures at most one pair at a time. An empty readiness channel can defer a tick only for durations of at least 100 ms and only while the next expected display target is within 13 ms of starting the transition. A disconnected worker selects live motion immediately. The bound limits requested deferrals. A delayed macOS callback can still arrive later. Deferral can add latency, so this mode remains experimental.

The readiness test covers retry, timeout, a short transition, successful start and disconnect. Separate tests cover cancellation and geometry rejection. The workspace passed 994 tests, formatting and the audit.

### 2. Per-app pacing

A failing test reproduced a dropped position-only move on tick two during a slow resize in the same application. With 21 ms simulated resize batches and a 4 ms display period, the translation now gets all ten ticks. The resizing window gets ticks 1, 5, 9 and 10. A separate test covers cadence changes and recovery. The workspace passed 996 tests, formatting and the audit.

### 3. Focus

A single asynchronous permit serializes make-key and raise operations. The app event loop can process other work while queued. Cancellation removes stale requests from the queue. A synchronous method registers the activation callback, and only owned values cross the wait. Queue and activation durations use bounded histories of 128 samples each. The test polls two waiters in order and covers cancellation both during contention and before admission. The workspace passed 997 tests, formatting and the audit.

### 4. Scale and idle work

Shared spring decay and borrowed app handles replace repeated per-axis exponentials and temporary per-group handle clones. A 64-window test checks landing across 16 apps and empty motion and batch storage after retirement. Existing interruption and cancellation tests also pass. The workspace passed 998 tests, formatting and the audit.

Run the optimized benchmark separately with `cargo test --profile release-fast --locked --lib benchmark_mixed_transition -- --ignored --nocapture`. It stages 53 ticks per transition, 500 transitions per round and six rounds per invocation. The comparison used three runs per build in A B B A A B order. A is the phase 3 code with the benchmark added. B includes the phase 4 optimization. The median of the 18 round averages fell from 1,444 to 1,020.5 ns per tick, about 29%. This measures preparing batches in memory. It excludes channel delivery, Accessibility writes, app redraw, WindowServer, and input-to-display latency. The absolute saving is about 0.42 microseconds per tick in this fixture.

### 5. Candidate verification

The locked check, nightly formatting check, documentation build, changed-line audit and 998 workspace tests passed. The ignored benchmark passed separately. Strict all-target, all-feature Clippy still reports 225 library and 281 library test diagnostics. Comparing diagnostics by path and message found four removed in the focus code and none added. The supplemental pedantic check still reports existing style issues including function length. A clean strict workspace run remains outstanding.

The new focus and compositor metrics are additive. No public Rust signatures changed. Internally, `slow_resizes` became `resize_spacing`, `Resize::start` became `poll_start`, `FrameBatch::extend` became `pending`, `stage_with_budget` accepts a display tick, and `wait_for_activation` takes an owned app and receiver. The bundle uses numeric version 0.3.0 and the package and archive retain the prerelease suffix.

The first ad hoc Apple silicon archive passed ZIP integrity, plist validation, icon, signature, architecture, version and home path checks. That archive predates the following changes. Build any distribution archive from the tagged revision.

### Desktop follow-up

Testing highlighted slow wide-to-tall resizes near display edges. Wave now moves to an origin that fits both sizes and requests one resize, with a shrink-first fallback if the preliminary move fails or the display changes. A second test reproduced adjacent windows taking separate steps under adaptive pacing. Reshapes and eligible splits now schedule resizing windows on the same display ticks. Each app still applies its own geometry updates.

The final desktop test used a locally signed build with `adaptive_resize = true`, `composited_resize = false`, automatic refresh and the 220 ms spring. The tester reported better motion. The defaults remain opt-in. After the follow-up changes, 1,002 default workspace tests and 1,007 all-feature tests passed. Formatting, documentation and the changed-line audit passed. The strict Clippy counts were unchanged.

### Rollback and open checks

Set `adaptive_resize` and `composited_resize` to false under `[settings]` to disable the experiments. To revert the focus and spring changes after installation, restore the previous application bundle and restart its Wave service. No config migration is needed. The distribution archive uses an ad hoc signature, so macOS may request permissions on installation.

Controlled desktop comparisons, native settings verification, visible snapshot playback, idle power and footprint remain open. Accessibility timing and headless benchmarks cannot measure visible tearing or frame rate.
