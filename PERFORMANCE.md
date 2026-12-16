# Wave performance and Rust review

Reviewed 0.2.0 at `711ac75` on December 14, 2026. Wave is an application with three library crates, including the public client and protocol. All use Rust 2024 with no declared MSRV. I ran workspace checks and manually traced config loading, BSP navigation and sizing, animation scheduling, border updates, capture ownership and native Settings. This was a targeted review of those paths. The highest priority was keeping invalid timing values out of a process that aborts on panic.

Section numbers refer to the local Rust review checklist. Line numbers refer to the working tree at review time.

## Must fix

1. **Invalid timing could stop the manager.** `src/common/config/types.rs:1675`, `src/common/config/parse.rs:17`, `src/bin/wave.rs:120`. Sections 3 and 6. Startup skipped validation and unwrapped read errors. Comparing against zero admitted NaN and rates whose period rounds to zero. Those can panic when converted to a duration or used as a divisor. Fixed with checked duration and deadline conversion, nonzero frame periods, startup validation matching reload and a path-bearing error. Existing invalid files can now fail at startup. The bundled template still has a build-time invariant checked by tests.
2. **Cyclic navigation accepted a zero divisor.** `crates/wave-protocol/src/layout.rs:62`. Sections 3 and 13. The public helper could panic on an empty row or overflow on a large index. Fixed by normalizing with `index.checked_rem(len)` before stepping. Empty rows return zero like vertical moves. There is no in-tree layout caller, so this is a library fix.

## Should fix

3. **Scratch allocations multiplied with split count.** `src/layout_engine/systems/constraints.rs:102`, `src/layout_engine/systems/bsp.rs:79`. Sections 4 and 9. The old solver created separate vectors for limits, weights and indices. The binary path now uses `constraints::solve_split([left, right], available)` with fixed arrays. Variable sizes use one scratch copy plus the result. Focus navigation uses child links and reversible traversal. The longer-side split, minimum-size policy, stacking and directional anchor are preserved.
4. **Idle work retained resources.** `src/actor/reactor.rs:1367`, `src/actor/reactor/animation.rs:862,1015`, `src/ui/border.rs:261`. Sections 4 and 10. Disabling close effects left the capture sender alive. Cancelling the final motion could strand app handles until another tick. Dropping the sender and clearing retired batches releases these resources. Border work starts with the first scene, stops when disabled and reuses its moving-window map.
5. **The template overrode native behavior.** `wave.default.toml:19,261`, `src/ui/settings/layouts.rs:226`, `src/ui/settings/interface.rs:274`. Sections 2 and 13. The template disabled motion, forced 100 FPS and pinned two colors. Spring motion, auto refresh and system colors are now explicit. Capture effects remain opt-in. The Layouts inspector has room for numeric controls at 700 points. Overview camera duration remains editable independently of label fades. The permission explanation covers both uses of window images.
6. **Focus can wait behind another app.** `src/actor/app.rs:1985,2226`. Section 10. The activation helper drops the mutable borrow before waiting. The global raise guard can still serialize other work during the wait. Measure contention before narrowing the lock. Preserve make-key, raise, cancellation and multi-window ordering in tests.

## Consider

- `src/actor/reactor/animation.rs:1616`. Sections 4 and 10. Retargeting now indexes incoming windows and keeps unchanged transitions on their own clocks. Large-layout profiling remains open. The border backlog identified during the initial review is addressed below.
- `crates/wave-client/src/lib.rs:126,141`. Sections 5 and 8. Public IPC getters hide I/O cost. Add documented `fetch_windows` and `fetch_workspaces` methods with error sections in a compatibility release and keep forwarding aliases for existing clients.

## What already works well

Wave already has velocity-preserving springs, one replaceable display tick, per-app frame batches, longer-side BSP splitting and system-aware border rendering. Keep live window contents during movement. The experimental screenshot compositor would freeze content and raise the capture budget. Keep that experiment separate.

## Batches and evidence

| Phase | Outcome | Check |
| --- | --- | --- |
| 1. Startup and cadence | Implemented | Invalid TOML timing tests failed before the fix. Explicit overrides and zero duration pass. |
| 2. Layout and focus | Implemented | Existing BSP and constraint tests, exhausted-space regression and differential comparison below. |
| 3. Resource lifetime | Implemented | Disabled capture and last-motion cancellation tests. Process footprint remains to be measured. |
| 4. Native polish and library audit | Implemented | System colors, search accessibility, compact layout sizing, Overview duration, permission text and cyclic navigation. |
| 5. Live desktop comparison | Partial | Measured display callbacks, Accessibility capabilities and WindowServer queries. The December 16 comparison below covers WindowServer geometry. Visual presentation checks remain open. |
| 6. Profile-guided changes | Border feedback retained, spring restored | Reducing peak frame changes made swaps feel sluggish. Check tearing separately from motion timing. |

**Solver experiment.** An isolated `rustc -O` harness compared the old and new solvers with 100,000 deterministic generated cases of 0–19 segments including fixed, minimum, capped, zero-weight and invalid values. Outputs matched exactly. For timing, three runs each used 500,000 black-box calls with 1,200 points, equal weights, growable children and a 100-point minimum every third child starting at the first. Median integer nanoseconds per call were:

| Children | Original | Revised |
| ---: | ---: | ---: |
| 2 (BSP) | 70 | 9 |
| 3 | 79 | 31 |
| 6 | 139 | 45 |
| 12 | 213 | 74 |

These are local solver timings. They exclude tree traversal, Accessibility calls, WindowServer composition and memory footprint. An earlier inline-vector experiment regressed larger layouts and was discarded.

**Motion follow-up.** Tiled layout changes interpolate sizes to whole points and submit the exact final frame. This adds Accessibility resize requests while sizes change. Compare frame times in apps that reflow text on resize. Workspace switches place both sets of windows directly in a single pass. Unchanged sizes use position-only writes. A send to a hidden workspace can reuse the close image. Only one departure overlay is held at a time. Closing no longer waits for adjacent tiles to move. Check quick successive sends, a send during opening, and switching layouts before the workspace settles in the live comparison.

**Frame pacing.** Auto motion samples each new display-link target time. It skips duplicate and stale times, including after a fallback tick. Each screen supplies its own period. Explicit tile rates still use a separate deadline with half a refresh of tolerance. New commands during motion leave the fallback timer alone. A fixed-origin resize test dropped from six Accessibility setters to three over three frames. The final geometry check still runs. Opening, closing and sending use explicit Core Animation transforms and opacity with a preferred rate when the target display reports one.

**Display timing check.** A three-second local probe of Wave’s display link on the 240 Hz screen measured 713 intervals during compilation. Median and p95 target intervals were both 4.166 ms. The receiver woke at a median interval of 4.166 ms and a p95 of 4.225 ms, with ten intervals above 6.25 ms. Immediately after the service restart, a second sample had a 10.017 ms p95 wake interval and 113 intervals above 6.25 ms out of 659. Six subsequent three-second samples had median wake intervals of 4.165–4.166 ms and p95 values of 4.214–4.398 ms. Three used the default scheduling priority and three used interactive priority in the probe. There was no consistent benefit to changing Wave’s thread priority. The cause of the slow sample remains unconfirmed. This measures the link and receiving thread only. App response, compositor output and actual visible frame rate still require the live comparison.

### Border and swap follow-up

**Phase 5, observation.** The presenter sent a border position before the application consumed its frame queue. The border worker then discarded actual move reports until the animation ended. The regression test reproduced a border at x = 90 while the observed window was still at x = 10. A read-only capability check found that all three movable, resizable windows sampled on this Mac required separate position and size setters. That can expose a partial update. We have not established a scan-out or monitor fault.

**Phase 6a, borders.** A native move or resize notification, an app write or a changed scene prompts a bounds check on the border worker. The latest complete scene and one set of changed window IDs share a single wake slot. Repeated events reuse storage and the animation thread no longer builds per-tick frame vectors for borders. A failed read keeps the previous observation for an existing window. The test covers app-clamped sizes and a burst of 240 updates. A local comparison on two managed windows returned equal rectangles in 200 of 200 paired reads. Median / p95 lookup times were 15.2 / 27.0 microseconds for the direct bounds read and 16.9 / 38.1 microseconds for the metadata query. These are lookup times only.

**Phase 6b, unequal swaps.** A cubic Hermite curve reduced the largest position step from 123.21 to 54.54 points in a simulated 240 Hz Dwindle swap. In use it lost the spring’s quick start and felt sluggish. At 42 ms into a 220 ms swap the cubic had covered about 9% of the distance, compared with 52% for the spring. Peak step size alone was a poor measure of animation quality.

**Phase 6c, restore motion.** Removed the swap-specific timing override. Every tile uses the configured easing again. The three-window BSP regression test checks early travel, resizing and exact landing. A second test compares position, size and velocity for the same movement alone and in a swap. The reversal test checks continuity and both final frames. Separate Accessibility position and size calls can still expose a partially applied frame. The next visual check should compare that effect while keeping the motion curve fixed.

**Phase 6b release check.** The signed build responded with 15 workspaces and one active after an automatic launchd retry. Direct window geometry showed all four visible tiles aligned at rest, with zero edge error for a three-point border in two checks. The previous build also aligned at rest on both tiles visible at the time. This does not measure alignment during motion. Passive footprint readings for the previous build were 20 MB and 31 MB at different times. The new build measured 19 MB shortly after launch and 20 MB after one minute. Both tiles visible at the one-minute check still had zero edge error. Window counts, session ages and capture activity were uncontrolled, so these readings cannot establish a memory saving.

**Verification.** Workspace tests increased from 961 to 979 passing. Run `cargo test --workspace --locked`, `cargo +nightly fmt --check`, `scripts/audit.sh`, and `cargo doc --workspace --no-deps`. Native checks require `cargo test --test settings_native -- --ignored --verify`. The changed-line audit is clean. Strict all-feature workspace Clippy still fails on the application, including the activation warning and existing style lints. Counts from `scripts/audit.sh --counts` include tests and generated expansions. They are triage leads, not confirmed production failures.

**Signature changes.** The binary entry point changed from `fn main()` to `fn main() -> anyhow::Result<()>` to propagate startup failures. No existing public library signatures changed. The shared solver keeps its slice-to-vector interface and adds an internal array path. Internally, `Animation::stage_frame` no longer takes a previous progress value. `Closer::depart` replaces `Closer::closed` and takes a departure direction or a close action. The slide-start notification and the global slowest-screen rate lookup were removed. The internal border follower now uses the observed scene without a frame callback. The public `BorderThread::follow` signature remains available and treats supplied positions as refresh hints. Internally, `Motion::sample` takes an optional display period and `ActiveAnimation::send_frame` receives the current interval. `Overlay::animate` takes a transform so the same surface can translate and scale.

## Live comparison protocol

1. Use the same Mac, display modes, power mode, app versions and configuration for both builds. Run each build separately. Test 60 Hz, 120 Hz and mixed displays. Record idle CPU and physical footprint after 60 seconds using `footprint -p PID`. The README's roughly 17 MB idle is a historical reference.
2. Compare 20 repeated focus changes, tile swaps, mid-flight reversals, drag cancellations and workspace swipes. Record p50 and p95 input-to-first-movement, missed display intervals, border lag and final geometry. Test accent changes, light and dark appearance, Increase Contrast and Reduce Transparency. Require exact landing and no visible jump on reversal.
3. On an empty workspace run `scripts/stress.sh 6 60` three times per build. Compare reaction and settle separately from CLI launch time. Aim to settle within configured duration plus 100 ms for windows that fit. Report oversized bursts separately because applications can reject tiny tiles.
4. Repeat with borders off and on, then with capture enabled and disabled. Measure after 20 Overview and close cycles and again after 60 seconds idle. Check for a rising floor and release of the last capture after disabling effects. Investigate any sustained increase over the paired baseline before shipping.


### December 16 motion comparison

On one display with automatic refresh and a 220 ms spring, two AppKit windows in the same process swapped between 2,291 × 1,037 and 1,527 × 1,037 point tiles. Run `python3 scripts/benchmark-motion.py 2` from a release checkout with Wave running and workspace index 2 empty and inactive. The script performs 20 swaps and 20 reversals per run. For a reversal it starts the second CLI command 50 ms after the first. Each cell below gives median / p95 in milliseconds. Start includes CLI launch. Settle measures from launching the last command to the last bounds change. Gap is the longest interval between consecutive observed changes in each trial.

| Build and mode | Trial | Start | Settle | Gap |
| --- | --- | ---: | ---: | ---: |
| Dec 14 bundle | Swap | 17.7 / 23.0 | 238.6 / 241.0 | 11.3 / 13.3 |
| Dec 14 bundle | Reverse | 16.8 / 20.2 | 238.4 / 243.4 | 16.6 / 21.1 |
| Dec 16, default | Swap | 18.8 / 23.3 | 241.7 / 245.6 | 11.9 / 14.8 |
| Dec 16, default | Reverse | 21.0 / 23.6 | 240.9 / 245.4 | 15.1 / 17.7 |
| Dec 16, adaptive | Swap | 17.7 / 23.2 | 242.9 / 246.2 | 12.1 / 15.5 |
| Dec 16, adaptive | Reverse | 16.4 / 19.5 | 240.8 / 244.2 | 16.5 / 20.5 |

All landings were exact. The default build's individual size calls took 1.98 / 6.52 ms, but the combined setter cost per app batch containing a resize was 6.53 / 16.49 ms. The latter is what adaptive pacing now checks against the refresh interval. With adaptive pacing, combined cost was 7.01 / 12.44 ms. Those percentiles cover the last 128 measurements per category. Across the fixture's lifetime the default run replaced 1,328 of 4,644 published window updates while queued. Adaptive pacing replaced 562 of 3,369. Neither run recorded an interactive setter failure. Adaptive pacing remains opt-in because fewer queued updates coincided with longer gaps in some trials. Footprint after testing was 20 MB.

One run per condition on a single Mac cannot establish a speedup. The sampler polls about every millisecond, can observe a partial position or size update, and can miss intermediate changes. It cannot measure visible FPS or tearing. Separate master-ratio checks moved the split by five percentage points and back three times per mode. All six transitions with `composited_resize` enabled showed 31–39 bounds changes, consistent with live motion. Snapshot playback and the reason for fallback remain unverified. The original settings and workspace were restored.
