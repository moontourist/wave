# [~] wave

![[~] wave: a tiling window manager for macOS](assets/logo.png)

A tiling window manager for macOS and Windows, with smooth spring animations and per-display workspaces.

| Platform | Download | Setup |
| --- | --- | --- |
| macOS · Apple silicon | [Latest stable release](https://github.com/moontourist/wave/releases/latest) | [Install on macOS](#install-on-macos) |
| Windows · x64 | [Windows Dev 4 prerelease](https://github.com/moontourist/wave/releases/tag/windows-v0.1.0-beta.1.dev.4) | [Windows guide, shortcuts and recovery](windows/README.md) |

The Windows beta builds on [Ripple](https://github.com/moontourist/ripple) and uses its existing settings. The rest of this page covers macOS.

wave is built on [rift](https://github.com/acsandmann/rift) by acsandmann, which includes code from glide-wm by tmandry. Licensed under Apache 2.0: see [LICENSE](LICENSE) and [NOTICE](NOTICE).

## What it does
- **Many layouts.** Tiling (like i3), binary space partitioning (like bspwm), master-stack (like dwm), scrolling columns (like niri), stacks and floating windows.
- **Smooth motion.** Tiles move and resize together on a spring (`animation_easing = "spring"`) paced by each display's refresh callbacks (`animation_fps = 0.0`). Swapping tiles of different sizes uses the same spring as other moves. Workspace switches are instant. With `window_open_close_animation`, new windows grow into their tiles and closing windows shrink away. When you send the focused window to a hidden workspace, its cached image fades up or down if available.
- **No SIP changes.** Works with System Integrity Protection on, and with "Displays have separate Spaces" turned on.
- **Workspaces you can see.** A niri-style overview for dragging windows between workspaces, and trackpad swipes between them like native macOS.
- **Menu bar menu.** Switch workspaces and layouts, and save or restore layouts.
- **Focus follows the mouse,** with auto raise.
- **Live config.** Edit the TOML file and the change applies when you save.
- **Scriptable.** A Mach-port IPC lets other programs (sketchybar and others) query wave and react to its events.
- **Hard to crash.** Unexpected input becomes an error or a logged fallback, never a panic, and every `unsafe` block does one thing and says why it's sound.

## Install on macOS
1. On Apple silicon, download the macOS zip from [Releases](https://github.com/moontourist/wave/releases/latest), unzip it, and move `wave.app` to `/Applications`. The download is ad hoc signed. See the release notes for the macOS quarantine notice. To build from source, run `cargo build --release && scripts/bundle.sh` and move `target/release/wave.app` to `/Applications`.
2. For a new installation, copy `wave.default.toml` to `~/.config/wave/config.toml` and edit it to taste.
3. `/Applications/wave.app/Contents/MacOS/wave service install`, then the same with `service start`.
4. Give it Accessibility permission when macOS asks. The overview, open and close effects, and optional captured resizes also need Screen Recording.

To use `wave-cli` from anywhere, link it onto your PATH: `ln -s /Applications/wave.app/Contents/MacOS/wave-cli /usr/local/bin/wave-cli`. `wave service restart` picks up a new build.

## Configure
Every setting is in [`wave.default.toml`](wave.default.toml), with a comment explaining it. `wave-cli settings` opens the native Settings window.

### Coming from Hyprland

For a dwindle-style layout, set `mode = "bsp"` under `[settings.layout]` in your config. Keep `window_insertion_point = "next_to_selection"`. New windows split the selected tile along its longer side. The bundled layout remains `traditional`.

For the new motion defaults, edit the existing keys under `[settings]` in an older config.

```toml
animate = true
animation_easing = "spring"
animation_duration = 0.22
animation_fps = 0.0
```

Under `[settings.ui.borders]`, set `active_color` and `inactive_color` to `"system"` to follow macOS appearance. Leave `window_open_close_animation` off under `[settings]` for the lowest memory use. Regular tiling springs work without window captures.

### Animation diagnostics

Run `wave-cli query metrics` to inspect `interactive_frames` by application. Each entry reports how many window updates Wave published, coalesced while queued, and consumed in the app actor. The position and size statistics include call and failure counts plus median and p95 latency in microseconds over the last 128 interactive calls of each kind. The `resize_batches` statistics total all interactive position and size calls in each app batch containing a resize. These measure Accessibility work. Actual display timing also depends on the app and WindowServer.

The `focus` section reports queue waits and activation waits separately. A queue wait covers the time until a focus request gets its turn. An activation wait starts after Wave asks macOS to bring the app forward. Cancelled waits count as failures and are included in the timing history. These process-wide measurements exclude the last main-window check.

Two optional settings under `[settings]` work with automatic refresh. Both default to `false`. Try one at a time and set it back to `false` to restore ordinary live resizing.

- `adaptive_resize = true` reduces intermediate resize updates when the last three resize batches for an app each took longer than a refresh. Wave uses the fastest of those three times, capped at four refresh intervals or 33 ms, whichever is shorter. During a wide-to-tall reshape, its reverse, or an eligible two-tile split, all resizing tiles in the transition share a fixed number of display ticks between updates. Wave limits that spacing to about 17 ms on fast displays and recalculates it on a substantial refresh-rate change. Other resizes recover full cadence independently as soon as a batch fits. The first and last samples remain eligible. Position-only moves keep their normal cadence even in the same app. Apps may still apply position and size separately.
- `composited_resize = true` experiments with Core Animation snapshots of adjacent tiles sharing a moving split. Window contents freeze briefly. On fast displays, moves of at least 100 ms may defer their start while the next display target fits within 13 ms of scheduling. This can add initial latency. Missing Screen Recording permission, late images or ineligible layouts select live motion. Retargeting or grabbing a tile ends the overlay. Ordinary movement, swaps and workspace switches stay live.

Compare `composited_resize` in `wave-cli query metrics` before and after moving a split. The `eligible` counter counts matching pairs, `deferred_ticks` counts skipped startup ticks and `presented` counts overlays submitted to Core Animation. A setup timeout increments `missed_deadline`. The worker checks for cancellation between setup steps, so `cancelled_during_setup` can overlap with missed deadlines. Other counters cover a busy worker, missing permission, window changes, capture errors and setup failures.

See the [0.3 release plan and validation results](WAVE-0.3.md) for benchmark scope and remaining desktop checks.

## How it's built
Rust, using macOS's private SkyLight APIs for speed and Core Animation for the overlays.

| Path | What it is |
|---|---|
| `src/bin/wave.rs` | the window manager, and `wave service` to install and run it |
| `src/bin/wave-cli.rs` | the command line: query, execute, subscribe |
| `src/actor/` | one thread per job: the reactor (layout decisions), apps, animation, input |
| `src/layout_engine/` | the layouts |
| `src/sys/` | the macOS layer: AX, SkyLight, Mach ports, event taps |
| `src/ui/` | the menu bar, the workspace overview and Settings |
| `crates/wave-client/` | a Rust library for talking to wave over IPC |
| `assets/` | the banner above (`node assets/render.mjs` redraws it) and the app's Info.plist |

## Develop
- `cargo test --workspace` runs the tests.
- With Wave running on macOS and `cargo build --release` complete, run `python3 scripts/benchmark-motion.py 2` to compare 20 swaps and 20 reversals. Replace `2` with an empty, inactive workspace index from `wave-cli query workspaces`. The script switches there, creates two temporary AppKit windows and returns to your workspace. Use a two-tile layout and the default 220 ms duration. Start time includes CLI launch. Settle time runs from the last command to the last observed bounds change. WindowServer samples can include partial updates and cannot measure visible FPS.
- `scripts/audit.sh` checks a change against the code rules: no panics outside tests, documented single-operation `unsafe`, no unchecked casts. It prints nothing when the change is clean.
- `scripts/release.sh` builds the zip for a GitHub release: no local paths, no debug info, signed ad hoc.
- `scripts/bundle.sh` packs the release build into `wave.app` with its icon and signs it. With a local certificate, macOS keeps wave's Accessibility and Screen Recording permissions across rebuilds; without one, it asks again after each build. Make the certificate once: in Keychain Access, Certificate Assistant → Create a Certificate, name it `wave`, identity type Self Signed Root, certificate type Code Signing. The first signing asks for your login password: choose Always Allow.
- Format changed files with nightly rustfmt only: `rustfmt +nightly --edition 2024 <files>`. Stable `cargo fmt` skips the repo's unstable options and reformats everything.

## Roadmap
Done:
- [x] Spring animations like macOS's, at your display's refresh rate, with windows that pop in when they open and shrink away when they close
- [x] No panics outside tests, and every `unsafe` block documented and doing one thing
- [x] wave's own name, identity and config folder
- [x] Small memory use: about 17 MB idle and 20 MB after using the overview
- [x] Window borders, built in: an outline on every window that follows the bounds macOS reports, fading between focused and unfocused colors as focus moves. Borders follow windows you drag or that move themselves, and sit under their window, so an overlapping window covers them
- [x] New windows pop into their tile like Hyprland's, with their border, while the neighbors slide aside

Next:
- [ ] **Fast with many windows.** Open a burst of windows and have them all tile quickly, with no input lag.
- [ ] **Accordion on any tile.** Fold a group of windows into one tile in any layout, not only the stack layout.

Every feature is held to a memory budget: wave idles at about 17 MB and returns there after the overview, moving windows adds nothing measurable, and new features are measured against that.
