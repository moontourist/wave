# Wave for Windows

[Download Dev 4 for Windows x64](https://github.com/moontourist/wave/releases/download/windows-v0.1.0-beta.1.dev.4/wave-0.1.0-beta.1.dev.4-windows-x86_64.zip) · [Release notes and checksums](https://github.com/moontourist/wave/releases/tag/windows-v0.1.0-beta.1.dev.4)

Wave tiles windows on each monitor, animates moves and resizes on a spring, and lets you drag windows between workspaces in Overview. Choose a layout per workspace, from binary splits to scrolling columns or floating windows.

## Try it

1. Save your work. Quit any running Wave or Ripple manager from its tray menu.
2. Extract the entire ZIP into a folder you plan to keep. This beta is unsigned.
3. Run `wave.exe`. It immediately tiles eligible windows across your monitors. To preview placements first, open PowerShell in the extracted folder and run `.\wave.exe --dry-run`. Quit the dry run before starting Wave normally.
4. Hold **Caps Lock** and press **2**, then **1** to switch workspaces and return. Use the tray menu to open Settings, enable **start with windows**, or quit.

**Upgrading from an earlier Wave build or [Ripple](https://github.com/moontourist/ripple)?** Wave shares Ripple's settings, named pipe, startup entry and single-instance guard. Some labels still say **ripple**. If the previous build starts at sign-in, turn **start with windows** off and back on from Dev 4 to update the executable path.

## Default shortcuts

Hold Caps Lock for each shortcut. Existing custom bindings take precedence.

| Keys with Caps Lock | Action |
| --- | --- |
| H / J / K / L | Focus left / down / up / right |
| Shift + H / J / K / L | Move the focused window |
| 1 through 4 | Switch workspace |
| Shift + 1 through 4 | Send the focused window to a workspace |
| Tab | Return to the last workspace |
| Ctrl + M | Open Overview |
| Ctrl + 1 through 6 | Select traditional, BSP, master-stack, scrolling, stack or floating |
| Z | Pause or resume tiling on the active monitor |

## Configure

Use **edit config** in the tray to open `~/.config/ripple/config.toml`. Saving reloads the file. The ZIP includes `ripple.default.toml` as a reference. The default spring lasts 220 ms and uses each destination monitor's refresh rate. To disable animation, set `animate = false` under `[settings]`.

## Shared themes with fjord

Wave for Windows follows the [suite palette](themes/README.md) in
`~/.config/moontourist/theme.json` for the overview, stack tabs, tray and settings.
Choose a palette in Yamato, type `theme` in Jolt or run `fjord theme set fjord`.
Invalid edits keep the last good palette. Removing the file restores Poimandres.
Set `MOONTOURIST_THEME_DIR` before launching for an isolated profile.

To make the focused outline follow the palette too, set `active_color = "theme"`
under `[settings.ui.borders]` in the Wave config. The default `"system"` keeps
the Windows accent. Explicit hex values and the inactive border stay independent.

## Quit and recover windows

Wave parks hidden workspaces off-screen. Choose **quit** from the tray to bring those windows back. If you had to force the manager to stop, run `.\wave.exe --restore` from the extracted folder before restarting. To roll back, disable startup in the tray, quit, then launch the previous build and re-enable startup if needed.

## Test the beta

From PowerShell in the extracted folder, try the following while Wave is running.

```powershell
.\wave-cli.exe query displays
.\wave-cli.exe query workspaces
.\wave-cli.exe query metrics
.\wave-cli.exe execute overview
```

The CLI and config count workspaces from zero. Keyboard labels start at one. Timings in `query metrics` measure manager work and placement requests. Actual screen updates also depend on each app and the Windows compositor.

Mixed refresh rates, per-monitor scaling, elevated apps and rapid workspace changes need more desktop testing. When [reporting an issue](https://github.com/moontourist/wave/issues), include the build, monitor setup, app names and the shortest sequence that reproduces it. Check logs and command output for private details before sharing.

### Motion diagnostics in development builds after Beta 1

During animation, Wave samples the visible bounds Windows already supplies for each placement. Run `.\wave-cli.exe query metrics` after resizing a split or swapping tiles.

| Field | What it measures |
| --- | --- |
| `placement` | Time spent submitting a placement request, including the bounds lookup |
| `first_bounds_change` | Time from the first accepted animation request's bounds sample until a later sample shows a different position or size |
| `bounds_change_interval` | Time between subsequent changes to the same window during that animation |
| `no_change_before_landing` | Number of animations with multiple samples and unchanged bounds before the final write |

Each timing reports the median and 95th percentile in microseconds over up to 128 samples across windows. Short animations may finish in one write and have no comparison. Measurements can miss changes between requests. A window may still move after the final write. These fields do not measure input latency or displayed frame rate.

### Focus checks in development build 2

With `mouse_follows_focus` enabled, Wave waits for foreground confirmation and any pending tile placement before moving the pointer. Moving the mouse, holding a mouse button, starting a drag or changing focus can prevent that move. Wave drops the request after 400 ms without retrying activation.

Try switching between two populated workspaces with **Caps Lock + Tab**. Switch back quickly, then repeat while moving the mouse. Check that the last selected window accepts typing and that Wave leaves the pointer alone when you move it yourself.

`query metrics` reports `focus_requests`, `focus_denied`, `focus_cancelled`, `focus_timeouts` and `focus_confirmation`. The last field measures time from the native request to observing the intended foreground window. A confirmed request can still be cancelled or expire while its window settles. The counters cover requests made by the manager. Activations by Windows or other apps do not count as requests.

### Compare monitors in development build 3

Resize a split several times on one monitor. Move the same app to the other monitor and repeat. Run these commands from the extracted build folder.

```powershell
$metrics = .\wave-cli.exe query metrics | ConvertFrom-Json
$metrics.display_rates | Format-Table
$metrics.motion_by_process_display | ConvertTo-Json -Depth 4
```

Match each row to a monitor using `space` and to an app using its Windows process ID (`pid`). Compare `write_interval` with `bounds_change_interval` and check how many `landing_checks` required `landing_corrections`. For example, if writes are 4 ms apart but bounds change every 12 ms, Wave is issuing requests faster than it observes the window moving. These samples cannot tell you how many frames reached the screen.

`reported_hz` comes from Windows. Wave assumes 60 Hz for an unknown rate and applies any lower `animation_fps` limit to calculate `target_hz`. The shared clock reports `compositor_interval` and `fallback_interval` separately. These intervals exclude idle gaps and one-shot checks. `coalesced_wakes` counts ticks skipped while an earlier message was outstanding.

Wave keeps up to 128 samples per timing for the 32 most recently used process and display pairs. Each window starts a fresh comparison when its destination display changes. Display changes and changes to the frame rate limit clear the grouped history and clock intervals. Session counters continue until Wave exits. The grouped history contains no window titles or executable paths.

### Focus borders in development build 4

Wave reuses a drawing bitmap while a focused window resizes. For hollow borders it clears the old edges and draws the new ones, leaving the transparent center alone. Wave releases the bitmap after motion and fades settle or when the overlay hides.

With borders enabled and wider than one pixel, resize a split, reverse direction, then switch focus. Check that the border stays aligned and leaves no old edges inside the tile. Run `.\wave-cli.exe query metrics` and compare `outline_resize` with `frame_handler`. The former times individual outline size updates, including fading outlines. It excludes initial creation, moves and opacity-only changes. One frame can update several outlines.

For a repeatable drawing test, run the following command from `windows` on a test desktop. The benchmark shows a temporary overlay, checks that Windows graphics objects are released, and reports update times in microseconds.

```powershell
cargo test --release --locked -p ripple-win32 --lib benchmark_outline_resize -- --ignored --nocapture
```

In three paired runs on an isolated Windows session, each trial used 20 warm-up updates followed by 240 measured resizes. The table shows the median of the three p95 times and the slowest single update. These figures cover calls to update the overlay. Actual presentation and app responsiveness need separate desktop testing.

| Maximum tile width | Dev 3 p95 | Dev 4 p95 | Dev 3 worst | Dev 4 worst |
| --- | ---: | ---: | ---: | ---: |
| 1280 px | 1.062 ms | 0.155 ms | 2.833 ms | 1.981 ms |
| 2560 px | 2.264 ms | 0.618 ms | 5.859 ms | 3.816 ms |

## Build from source

The [Windows workspace](https://github.com/moontourist/wave/tree/main/windows) uses Rust and the MSVC C++ build tools with a Windows SDK. Run these commands from the Wave repository root in PowerShell.

```powershell
Set-Location windows
cargo +stable-x86_64-pc-windows-msvc build --locked --release -p ripple --bin wave -p ripple-cli --bin wave-cli
.\target\release\wave.exe
```

The Windows workspace has its own lockfile. The `ripple` crate runs the manager, `ripple-core` owns layouts and workspaces, `wave-motion` supplies spring math and timing, and `ripple-win32` handles native windows, input and rendering.

Run `python scripts/check.py --headless` from `windows` for nightly formatting, strict Clippy, workspace tests and repository rules. Omit `--headless` on an interactive test desktop to include five additional tests that exercise keyboard input, pointer movement, registration of a hotkey, a temporary registry key and a tray menu.

To build a portable ZIP and SHA-256 checksum, run `python scripts/package.py` from `windows` with Python 3.11 or newer. The script checks the executable architecture, CLI version, local paths and packaged files. It leaves existing archives in `dist` untouched and does not publish anything.

Wave for Windows includes code from Ripple, Wave, Rift and glide-wm. See LICENSE and NOTICE in the ZIP for Apache 2.0 terms and attribution.
