//! `ripple --settings`: the Poimandres settings window in a short-lived process.
//!
//! Closing the window exits the process so the tiling daemon holds no UI state at idle.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ripple_client::{ConfigCommand, RippleClient, RippleCommand};
use ripple_core::common::config::ConfigDocument;
use ripple_core::settings_ui::{SettingsModel, StatusKind};
use ripple_win32::settings_window::{self, WindowAction};

/// Reads the config document from `path`, falling back to the built-in defaults when there is no
/// file yet.
fn read_document(path: &Path) -> Result<ConfigDocument, String> {
    if path.exists() {
        ConfigDocument::read(path).map_err(|error| format!("{error:#}"))
    } else {
        Ok(ConfigDocument::default())
    }
}

/// Runs the settings window for `path` until the user closes it.
pub(crate) fn run(path: PathBuf) -> ExitCode {
    let mut document = match read_document(&path) {
        Ok(document) => document,
        Err(error) => {
            tracing::error!(path = %path.display(), "couldn't read config: {error}");
            ConfigDocument::default()
        }
    };
    let source = match document.source() {
        Ok(source) => source,
        Err(error) => {
            tracing::error!(path = %path.display(), "couldn't decode config: {error:#}");
            return ExitCode::FAILURE;
        }
    };
    let model = SettingsModel::new(source);
    let client = RippleClient::connect();
    let opened = settings_window::run(model, move |model, action| match action {
        WindowAction::Save => {
            if model.apply_to_document(&mut document).is_err() {
                return;
            }
            if let Err(error) = document.save(&path) {
                model.set_status(StatusKind::Error, format!("couldn't write config: {error:#}"));
                return;
            }
            if client.is_available()
                && client.execute(RippleCommand::Config(ConfigCommand::ReloadConfig)).is_ok()
            {
                model.mark_saved("saved and reloaded");
            } else {
                model.mark_saved(format!("saved to {}", path.display()));
            }
        }
        WindowAction::Reload => match read_document(&path).and_then(|next| {
            let source = next.source().map_err(|error| format!("{error:#}"))?;
            Ok((next, source))
        }) {
            Ok((next_doc, next_source)) => {
                document = next_doc;
                model.reset(next_source, "reloaded from disk");
            }
            Err(error) => model.set_status(StatusKind::Error, error),
        },
    });
    if opened {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Launches settings as a child process targeting `path`, using `--internal-wm` when running
/// from the unified `fjord.exe` binary.
pub(crate) fn open_child(path: &Path) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(&exe);
    if exe.file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case("fjord")) {
        command.arg("--internal-wm");
    }
    command.arg("--settings").arg("--config").arg(path);
    if let Err(error) = command.spawn() {
        tracing::warn!(%error, "couldn't open settings window");
    }
}
