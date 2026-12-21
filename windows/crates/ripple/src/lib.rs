//! ripple: a tiling window manager for Windows, ported from wave.
//!
//! It tiles the app windows on every monitor, gives each monitor workspaces, and runs the
//! hotkeys in `~/.config/ripple/config.toml` (or the built-in defaults when there's no file).
//! Saving the config reloads it. Press Ctrl+C in its console to stop it; windows on hidden
//! workspaces come back on screen.
//!
//! `ripple --dry-run` runs the same way but only logs what it would do: where windows would go,
//! which would take focus, what a binding would start. Nothing on the desktop changes, so it's a
//! safe way to try a config's bindings. `--config <path>` reads that file in place of the usual
//! one.
//!
//! `ripple --restore` brings back windows a ripple that couldn't clean up left parked off screen,
//! as after it was ended from Task Manager, and exits.
//!
//! ripple is a windowed program, so starting at sign-in opens no console. Started from a terminal,
//! it logs there; otherwise it logs to `%LOCALAPPDATA%\ripple\ripple.log`. Its tray icon's menu
//! reloads or edits the config, turns starting with Windows on and off, and quits.

#![forbid(unsafe_code)]

mod config_watch;
mod hotkeys;
mod manager;
mod rescue;
mod settings;

use std::fs::File;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ripple_core::common::config::{Config, DEFAULT_CONFIG, config_file};
use ripple_win32::events::{self, Event, Flow, Signaller};
use ripple_win32::tray::Tray;
use ripple_win32::{process, startup};
use tracing_subscriber::EnvFilter;

use crate::hotkeys::Bindings;
use crate::manager::Manager;

/// The tray menu's signal codes. The config watcher and the frame clock use 1 and 2.
const TRAY_RELOAD: u32 = 3;
/// Opens the config file, writing the defaults there first if there's none.
const TRAY_EDIT: u32 = 4;
/// Stops ripple.
const TRAY_QUIT: u32 = 5;
/// Turns starting with Windows on or off.
const TRAY_STARTUP: u32 = 6;
/// Opens the Poimandres settings window.
const TRAY_SETTINGS: u32 = 8;
const TRAY_LAST: u32 = 9;
const TRAY_NEXT: u32 = 10;
const TRAY_OVERVIEW: u32 = 11;

/// The tray's label for starting with Windows, a toggle.
fn startup_label(on: bool) -> &'static str {
    if on {
        "[x] start with windows"
    } else {
        "[ ] start with windows"
    }
}

/// Logs to the terminal ripple was started from, or to a file when there's none, as at sign-in.
fn start_logging() {
    let filter = EnvFilter::try_from_env("RIPPLE_LOG")
        .unwrap_or_else(|_| EnvFilter::new("ripple=info,ripple_win32=info,ripple_core=warn"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_target(false);
    if ripple_win32::attach_console() {
        builder.init();
        return;
    }
    let file = std::env::var_os("LOCALAPPDATA").and_then(|local| {
        let folder = PathBuf::from(local).join("ripple");
        std::fs::create_dir_all(&folder).ok()?;
        File::create(folder.join("ripple.log")).ok()
    });
    match file {
        Some(file) => builder.with_ansi(false).with_writer(std::sync::Mutex::new(file)).init(),
        // Handles the program that started ripple passed it, if any.
        None => builder.init(),
    }
}

/// Makes this the only ripple running: two would fight over every window, as when one started
/// at sign-in and another from a terminal. A dry run moves nothing, so it may run beside the real
/// one and claims nothing.
///
/// # Errors
///
/// When another ripple is running.
fn claim_only(dry_run: bool) -> Result<Option<process::Only>, ()> {
    if dry_run {
        return Ok(None);
    }
    let only = process::Only::claim("ripple");
    if only.is_none() {
        tracing::error!("ripple is already running; quit it from its tray icon first");
    }
    only.map(Some).ok_or(())
}

/// Runs the Windows entry point with the current process arguments.
pub fn launch() -> ExitCode {
    start_logging();
    ripple_win32::make_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--restore") {
        let moved = rescue::restore_all();
        tracing::info!(moved, "brought windows back on screen");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|arg| arg == "--settings") {
        return settings::run(config_path(&args));
    }
    let dry_run = args.iter().any(|arg| arg == "--dry-run");
    let Ok(only) = claim_only(dry_run) else {
        return ExitCode::FAILURE;
    };
    let path = config_path(&args);
    let config = load_config(&path);
    let keys = config.keys.clone();
    let caps_lock = config.settings.caps_lock;
    let mut manager = Manager::new(config, path.clone(), dry_run);
    manager.start();
    manager.open_pipe(if dry_run { "ripple-dry-run" } else { "ripple" });
    let mut hotkeys = Some(Bindings::register(&keys, caps_lock));
    config_watch::watch(path.clone(), Signaller::for_this_thread());
    let tray = show_tray(dry_run);
    if dry_run {
        tracing::info!("dry run: nothing will move; press Ctrl+C here to stop");
    } else {
        tracing::info!("ripple is tiling; press Ctrl+C here to stop");
    }

    // A panic here would leave parked windows off screen, so it's caught, the windows come back,
    // and then ripple exits with an error.
    let ran = std::panic::catch_unwind(AssertUnwindSafe(|| {
        events::run(|event| {
            if matches!(event, Event::Signal(manager::FRAME)) {
                manager.frame();
                return Flow::Continue;
            }
            let pointer_only = matches!(event, Event::PointerMoved(..));
            let flow = dispatch(event, &path, dry_run, &mut manager, &mut hotkeys, tray.as_ref());
            if manager.take_reload_request() {
                reload(&path, &mut manager, &mut hotkeys);
            }
            if let Some((keys, caps_lock)) = manager.take_binding_mode_keys() {
                drop(hotkeys.take());
                hotkeys = Some(Bindings::register(&keys, caps_lock));
            }
            if !pointer_only {
                manager.publish_changes();
            }
            flow
        });
    }));

    drop(hotkeys);
    drop(tray);
    manager.release_all();
    events::finished();
    drop(only);
    if ran.is_err() {
        tracing::error!("ripple stopped after a bug; windows are back on screen");
        return ExitCode::FAILURE;
    }
    tracing::info!("ripple stopped");
    ExitCode::SUCCESS
}

/// Handles one event from the platform loop.
fn dispatch(
    event: Event,
    path: &Path,
    dry_run: bool,
    manager: &mut Manager,
    hotkeys: &mut Option<Bindings>,
    tray: Option<&Tray>,
) -> Flow {
    use ripple_core::commands::{WmCmd, WmCommand};
    match event {
        Event::Signal(TRAY_LAST) => manager.run(WmCommand::Wm(WmCmd::SwitchToLastWorkspace)),
        Event::Signal(TRAY_NEXT) => manager.run(WmCommand::Wm(WmCmd::NextWorkspace)),
        Event::Signal(TRAY_OVERVIEW) => manager.run(WmCommand::Wm(WmCmd::ShowMissionControlAll)),
        Event::Hotkey(id) => match hotkeys.as_ref().and_then(|hotkeys| hotkeys.command(id)) {
            Some(command) => {
                tracing::debug!(?command, "binding");
                manager.run(command)
            }
            None => Flow::Continue,
        },
        Event::Signal(TRAY_RELOAD) => {
            reload(path, manager, hotkeys);
            Flow::Continue
        }
        Event::Signal(TRAY_EDIT) => {
            edit_config(path);
            Flow::Continue
        }
        Event::Signal(TRAY_SETTINGS) => {
            settings::open_child(path);
            Flow::Continue
        }
        Event::Signal(TRAY_QUIT) => Flow::Quit,
        Event::Signal(manager::PIPE) => manager.answer_requests(),
        Event::Signal(TRAY_STARTUP) => {
            let on = toggle_startup(dry_run);
            if let Some(tray) = tray {
                tray.relabel(TRAY_STARTUP, startup_label(on));
            }
            Flow::Continue
        }
        Event::Signal(config_watch::CONFIG_CHANGED) => {
            tracing::info!("the config file changed");
            reload(path, manager, hotkeys);
            Flow::Continue
        }
        other @ (Event::Shown(_)
        | Event::Hidden(_)
        | Event::Destroyed(_)
        | Event::Focused(_)
        | Event::Minimized(_)
        | Event::Restored(_)
        | Event::MoveSizeStarted(_)
        | Event::MoveSizeEnded(_)
        | Event::Cloaked(_)
        | Event::Uncloaked(_)
        | Event::TitleChanged(_)
        | Event::Moved(_)
        | Event::DisplaysChanged
        | Event::PointerOver(_)
        | Event::PointerMoved(_, _)
        | Event::Overview(_)
        | Event::StackTabSelected(_)
        | Event::Signal(_)) => {
            manager.handle(other);
            Flow::Continue
        }
    }
}

/// Reads the config again and switches to it, bindings included. A config that doesn't parse or
/// that the engine refuses leaves the running one in place.
fn reload(path: &Path, manager: &mut Manager, hotkeys: &mut Option<Bindings>) {
    let read = if path.exists() {
        Config::read(path).map_err(|error| format!("{error:#}"))
    } else {
        Ok(Config::default())
    };
    let config = match read {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!("kept the running config; the file doesn't parse: {error}");
            return;
        }
    };
    let issues = config.validate();
    if !issues.is_empty() {
        tracing::warn!("kept the running config: {}", issues.join("; "));
        return;
    }
    let keys = config.keys.clone();
    let caps_lock = config.settings.caps_lock;
    if let Err(reason) = manager.reload(config) {
        tracing::warn!("kept the running config: {reason}");
        return;
    }
    // The old bindings go first, or Windows would refuse the new ones as taken.
    drop(hotkeys.take());
    *hotkeys = Some(Bindings::register(&keys, caps_lock));
    tracing::info!("reloaded the config");
}

/// Shows the tray icon and its menu.
fn show_tray(dry_run: bool) -> Option<Tray> {
    let wave = std::env::current_exe()
        .is_ok_and(|path| path.file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case("wave")));
    let (app, title) = if wave {
        ("wave", "[~] wave")
    } else {
        ("ripple", "[r] ripple")
    };
    let tip = if dry_run {
        format!("{app} (dry run)")
    } else {
        app.to_owned()
    };
    let tray = Tray::show(&tip, title, &[
        (TRAY_LAST, "last workspace"),
        (TRAY_NEXT, "next workspace"),
        (TRAY_OVERVIEW, "workspace overview"),
        (TRAY_SETTINGS, "settings"),
        (TRAY_RELOAD, "reload config"),
        (TRAY_EDIT, "edit config"),
        (TRAY_STARTUP, startup_label(startup::is_on())),
        (TRAY_QUIT, "quit"),
    ]);
    if tray.is_none() {
        tracing::warn!("no tray icon; stop ripple with Ctrl+C in its console");
    }
    tray
}

/// Turns starting with Windows on or off, and returns whether it's on now. A dry run only says
/// what it would do.
fn toggle_startup(dry_run: bool) -> bool {
    let on = startup::is_on();
    if dry_run {
        tracing::info!(on = !on, "would change starting with Windows");
        return on;
    }
    let changed = if on {
        startup::turn_off()
    } else {
        std::env::current_exe().is_ok_and(|exe| startup::turn_on(&exe))
    };
    if !changed {
        tracing::warn!("Windows refused the change to starting at sign-in");
    }
    let now = startup::is_on();
    tracing::info!(on = now, "start with Windows");
    now
}

/// Opens the config in its editor, writing the defaults there first when there's no file. With
/// no app for `.toml` files, Notepad opens it.
fn edit_config(path: &Path) {
    if !path.exists() {
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(path, DEFAULT_CONFIG));
        if let Err(error) = written {
            tracing::warn!(path = %path.display(), %error, "couldn't write the config");
            return;
        }
        tracing::info!(path = %path.display(), "wrote the default config");
    }
    if !process::open(path)
        && let Err(error) = std::process::Command::new("notepad.exe").arg(path).spawn()
    {
        tracing::warn!(path = %path.display(), %error, "couldn't open the config");
    }
}

/// The config file: `--config`'s, or the usual one.
fn config_path(args: &[String]) -> PathBuf {
    match args.iter().position(|arg| arg == "--config") {
        Some(at) => args.get(at + 1).map_or_else(PathBuf::new, PathBuf::from),
        None => config_file(),
    }
}

/// The user's config, or the defaults when there's no file or it doesn't parse.
fn load_config(path: &Path) -> Config {
    if !path.exists() {
        tracing::info!(path = %path.display(), "no config file; using the defaults");
        return Config::default();
    }
    match Config::read(path) {
        Ok(config) => {
            let issues = config.validate();
            if !issues.is_empty() {
                tracing::error!(path=%path.display(), "invalid config, using defaults: {}",issues.join(", "));
                return Config::default();
            }
            tracing::info!(path = %path.display(), "read the config");
            config
        }
        Err(error) => {
            tracing::error!(path = %path.display(), "the config doesn't parse, so using the defaults: {error:#}");
            Config::default()
        }
    }
}
