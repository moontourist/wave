# Changelog

All notable changes to wave are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and wave uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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

[Unreleased]: https://github.com/moontourist/wave/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/moontourist/wave/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/moontourist/wave/releases/tag/v0.1.0
