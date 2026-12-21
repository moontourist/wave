# Wave for Windows

[Download the x64 beta ZIP](https://github.com/moontourist/wave/releases/download/windows-v0.1.0-beta.1/wave-0.1.0-beta.1-windows-x86_64.zip) · [Release notes and checksums](https://github.com/moontourist/wave/releases/tag/windows-v0.1.0-beta.1)

Wave tiles windows on each monitor, animates moves and resizes on a spring, and lets you drag windows between workspaces in Overview. Choose a layout per workspace, from binary splits to scrolling columns or floating windows.

## Try it

1. Save your work. Quit any running Wave or Ripple manager from its tray menu.
2. Extract the entire ZIP into a folder you plan to keep. This beta is unsigned.
3. Run `wave.exe`. It immediately tiles eligible windows across your monitors. To preview placements first, open PowerShell in the extracted folder and run `.\wave.exe --dry-run`. Quit the dry run before starting Wave normally.
4. Hold **Caps Lock** and press **2**, then **1** to switch workspaces and return. Use the tray menu to open Settings, enable **start with windows**, or quit.

Coming from [Ripple](https://github.com/moontourist/ripple)? The beta shares its settings, named pipe, startup entry and single-instance guard. Some labels still say **ripple**. If Ripple already starts at sign-in, turn **start with windows** off and back on from the new build to update the executable path.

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

## Build from source

The [Windows workspace](https://github.com/moontourist/wave/tree/main/windows) uses Rust and the MSVC C++ build tools with a Windows SDK. Run these commands from the Wave repository root in PowerShell.

```powershell
Set-Location windows
cargo +stable-x86_64-pc-windows-msvc build --locked --release -p ripple --bin wave -p ripple-cli --bin wave-cli
.\target\release\wave.exe
```

The Windows workspace has its own lockfile. The `ripple` crate runs the manager, `ripple-core` owns layouts and workspaces, `wave-motion` supplies spring math and timing, and `ripple-win32` handles native windows, input and rendering.

Wave for Windows includes code from Ripple, Wave, Rift and glide-wm. See LICENSE and NOTICE in the ZIP for Apache 2.0 terms and attribution.
