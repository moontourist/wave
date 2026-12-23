# Changelog

All notable changes to wave are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and wave uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [Windows Dev 4](https://github.com/moontourist/wave/releases/tag/windows-v0.1.0-beta.1.dev.4) - 2026-12-22

Windows x64 prerelease `0.1.0-beta.1.dev.4`. This includes the changes from development builds 1 through 4 since [Windows Beta 1](https://github.com/moontourist/wave/releases/tag/windows-v0.1.0-beta.1).

### Fixed
- Reversing a split while one window is still catching up now replaces its pending resize. Returning quickly to a workspace also supersedes an earlier request to hide its windows.
- Delayed animation ticks skip missed resize steps. Short animations wait for their final deadline, and unrelated layout changes preserve motion already in progress.
- With `mouse_follows_focus` enabled, Wave waits until Windows confirms focus and the tile settles before moving the pointer. Moving the mouse yourself cancels the handoff. Pending requests expire after 400 ms.

### Changed
- Focus borders reuse a bitmap during resizes and redraw only the edges of hollow outlines. Wave frees the drawing bitmap when motion and fades settle or the overlay hides.
- In three paired tests at up to 2560 pixels wide, the median p95 time to update an outline fell from 2.264 ms in Dev 3 to 0.618 ms in Dev 4. The [benchmark details](https://github.com/moontourist/wave/blob/windows-v0.1.0-beta.1.dev.4/windows/README.md#focus-borders-in-development-build-4) cover drawing time in an isolated Windows session. Desktop performance also depends on each app and the compositor.

### Added
- `wave-cli.exe query metrics` reports display refresh rates, per-process and per-display motion timings, placement corrections, focus confirmation, skipped ticks and outline resize costs.
- Contributors can run headless checks, benchmark focus borders and build verified Windows x64 ZIPs with SHA-256 checksums.

## [0.3.0-rc.1] - 2026-12-17

### Added
- `wave-cli query metrics` reports time waiting for a focus turn and time waiting for activation, plus deferred compositor ticks.
- A repeatable headless benchmark exercises 64 windows across 16 apps.

### Changed
- With adaptive resizing enabled, resizing tiles share a steady cadence during wide-to-tall transitions and eligible two-tile split changes. The spring duration and position-only movement are unchanged.
- When reshaping a wide tile into a tall one or back in a tight corner, Wave can move the window to a position that fits both sizes and resize it once. A rejected preliminary move or a display crossing keeps the shrink-first fallback. The switching curve and duration stay the same.
- A queued focus request yields to other work in its app and can be cancelled while it waits. Wave still completes each activation and raise sequence in order unless cancelled.
- Adaptive resizing follows recent per-app latency. Windows that only move keep their full cadence even when another window in the same app resizes slowly.
- Spring transitions share one decay calculation across all tiles on a tick and reuse each app’s batch handle.
- The optional split compositor can retry on fast displays within a 13 ms startup budget. Both experimental settings remain off by default.
- Experimental split animations stop preparing captures once the presenter switches to live movement. `wave-cli query metrics` now reports compositor setup, missed deadlines and presentation counts.

## [0.2.1] - 2026-12-16

### Added
- `wave-cli query metrics` reports interactive frame counts, Accessibility setter latency and combined resize costs by app.
- Optional `adaptive_resize` and experimental `composited_resize` settings let you compare reduced resize traffic and captured split transitions. Both are off by default. Adaptive pacing responds to the combined time spent moving and resizing windows in one app. Snapshot playback requires Screen Recording and currently targets only two adjacent tiles with a moving split. In local tests these transitions used live resizing.
- `scripts/benchmark-motion.py` measures time to first movement, settling and exact landing for swaps and reversals with two temporary AppKit windows. `PERFORMANCE.md` documents the review, test protocol, and initial results.

### Changed
- The default animation duration is 220 ms. Existing explicit durations still apply. Wave skips redundant pixel positions and unchanged final sizes, and updates only the borders that moved.
- Tiles move and resize together during layout changes. Workspace switches are instant. Sending a focused tile to a hidden workspace fades its cached image in the direction of travel.
- New windows grow from closer to their final size. Closing windows start shrinking as soon as Wave detects the close.
- The bundled configuration enables spring motion and uses the Mac’s accent and window edge colors. Auto frame pacing follows each display independently, including when its refresh rate changes. Explicit frame rates still apply to tile motion.
- Wave indexes moving tiles when their destinations change, reuses pending frame storage, and collects timing data once per app batch. It avoids a second layout calculation when the scrolling viewport stays put.
- The README includes a dwindle-style BSP setup, release installation instructions, and guidance for measuring motion. The dimmer example and configuration derive macro use simpler conversions and documentation parsing. Rust documentation links for the tree and run loop now resolve correctly.
- BSP splits use stack storage for size constraints. Directional navigation walks the tree directly. Other tiled layouts share a solver with fewer temporary allocations.

### Fixed
- Interrupted springs carry resize velocity, and unrelated layout commands preserve each moving group's deadline. Grabbing a moving tile anchors the drag to its last presented frame. A delayed cancellation can no longer erase the first drag update.
- Borders follow the window bounds that macOS reports, including through slow app resizes and the final frame. Repeated notifications share a single pending wake.
- Unequal tile swaps follow the configured easing curve, preserving the spring’s quick start and velocity through reversals.
- A layout change or window send immediately after a workspace switch can animate again. Auto pacing skips stale and duplicate display callbacks. A new command during motion preserves the fallback timer.
- Sending a window to another workspace while it opens cancels the pending animation so it cannot reappear on the original workspace.
- Startup validates the same settings as reload and reports configuration errors with the file path. Invalid timing values cannot reach the animation clock through a config file.
- Turning off close animations releases the cached window image. Disabled borders skip frame collection and the border thread. Cancelling the last animation releases its app handles from the frame batch.
- The Layouts inspector fits compact windows, Settings search has a distinct accessibility label, and Overview duration stays editable when decorative fades are off.
- Screen Recording guidance covers window animations as well as previews. Cyclic direction steps handle empty rows and large indices.

## [0.2.0] - 2026-11-30

### Added
- Window borders, built in (`[settings.ui.borders]`). Every window gets an outline that moves and resizes with it on the same animation frame. The focused window's outline is `active_color` and the rest are `inactive_color`; when focus moves they fade between the two, like Hyprland's. `inactive = false` shows only the focused window's outline. Each border costs about 16 KB.
- wave follows the Mac's look. Border colors default to `system`: the focused window's outline is the accent color, and the others are the edge color macOS draws its own windows with, which follows light and dark mode and grows stronger under Increase Contrast. The drop preview takes the accent color too. Under Reduce Transparency the drop preview and the Overview's controls lose their blur. Changes apply at once, without a restart.
- `scripts/stress.sh` opens a burst of Ghostty windows and measures how fast wave tiles them, its input lag and where its threads spend the time.

### Changed
- Windows move on a spring by default (`animation_easing = "spring"`), like macOS and iOS motion: no bounce, settled within `animation_duration`, and a move that is interrupted turns from where it is at its current speed instead of restarting from rest. A window takes its new size once it has covered half its distance. The old curves stay available.
- A new window pops into its tile like Hyprland's "popin" instead of flying across the screen: its picture grows in from a little smaller as it fades in, with its border, while the neighbors slide aside, and both settle together. A closing window shrinks away with its border too.
- During a burst of new windows, only the first pops in and the rest appear straight in their tiles, so each pop-in's preparation no longer delays the next window.
- Window outlines match the corners macOS draws: Apple's continuous corner curve at a 16.4-point radius, measured on macOS 27, so no gap shows between a window and its outline at the corners.
- The focus color fade eases out gently and takes a little longer than a window move, so it reads as a glow moving over instead of a snap.
- The bsp layout splits a new window's tile along its longer side, as Hyprland's dwindle does. A wide tile puts the new window beside it and a tall one below, so a 32:9 display fits three windows side by side before stacking.

### Fixed
- A window that opens thin in one direction, such as a 48-point-tall Ghostty window opened while many are tiled, is tiled instead of skipped as a tooltip.
- A border sits just under its window, as a plain WindowServer window like JankyBorders' borders. It used to float above every window, so a tiled window's outline crossed a floating window over it, and a dragged window's outline showed through the drop preview.
- A border follows its window within a frame when the window moves without wave, dragged or moved by its app, instead of trailing it.
- Borders move in one commit per frame and run on their own thread, so with many windows they no longer slow window motion.
- A window move no longer jumps at its start. Its first frame could come a frame or more after the move was asked for and skip the start of the curve: 268 points of a 734-point move on a 60 Hz display, now 115. A window whose size doesn't change no longer has its size written again halfway through a move.
- Focus follows the mouse onto apps that refuse to raise their windows through Accessibility, such as Rex. wave waited out a timeout for each one, so focus-follows-mouse stalled for about a second.
- Windows opened in quick succession tile in order, each splitting or following the one before it. macOS focuses none of them until the burst ends, which left every new window next to the one selected before it.

## [0.1.0] - 2026-11-18

wave's first release. It starts from [rift](https://github.com/acsandmann/rift) and adds these changes.

### Added
- Animations follow an easing curve (`animation_easing`) at the slowest display's refresh rate (`animation_fps = 0.0`).
- New windows fly into their tile and closed ones shrink away (`window_open_close_animation`).
- wave ships as `wave.app`, with its own `[~]` icon in Finder and the permission lists. `scripts/bundle.sh` builds and signs it.
- `scripts/audit.sh` checks a change against the code rules.

### Changed
- Renamed to wave: the binaries are `wave` and `wave-cli`, the config lives in `~/.config/wave/`, and the service is `com.moontourist.wave`.
- The overview takes its desktop background snapshot when it opens and frees it when it closes, and the service tells macOS to return freed large blocks right away (`MallocLargeCache=0`). On a 7680×2160 display, wave idles at about 17 MB and returns to about 20 MB after the overview.

### Fixed
- `wave service restart` no longer leaves the service stopped when the service file has changed.
- No panics outside tests: unexpected input becomes an error or a logged fallback. Every `unsafe` block does one thing and documents why it's sound.

[Unreleased]: https://github.com/moontourist/wave/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/moontourist/wave/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/moontourist/wave/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/moontourist/wave/releases/tag/v0.1.0
