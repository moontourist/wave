//! The commands hotkeys and the CLI run: ripple's own, layout commands that read the
//! configuration, and sequences of both.

use std::sync::LazyLock;

use ripple_protocol::WorkspaceSelector;
use serde::{Deserialize, Serialize};
use strum::VariantNames;

use crate::model::reactor;

/// A command triggered by a hotkey or configuration binding.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum WmCommand {
    /// A top-level window manager command.
    Wm(WmCmd),
    /// A layout command that reads additional configuration options.
    ConfiguredLayout(ConfiguredLayoutCommand),
    /// A command forwarded directly to the reactor or layout engine.
    ReactorCommand(reactor::Command),
    /// A list of commands run in order.
    Sequence(Vec<WmCommand>),
}

impl WmCommand {
    /// Iterates over every leaf command in execution order, flattening nested sequences.
    pub fn steps(&self) -> Box<dyn Iterator<Item = &WmCommand> + '_> {
        match self {
            WmCommand::Sequence(commands) => Box::new(commands.iter().flat_map(WmCommand::steps)),
            command @ (WmCommand::Wm(_)
            | WmCommand::ConfiguredLayout(_)
            | WmCommand::ReactorCommand(_)) => Box::new(std::iter::once(command)),
        }
    }
}

/// A layout command whose parameters come from configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ConfiguredLayoutCommand {
    /// Floats or re-tiles the focused window with optional placement overrides.
    ToggleWindowFloating(ripple_protocol::ToggleWindowFloatingOptions),
    /// Cycles through the configured scrolling column width presets.
    SwitchPresetColumnWidth,
}

/// Top-level window manager commands available in hotkey bindings.
#[derive(
    Debug,
    Clone,
    Serialize,
    Deserialize,
    PartialEq,
    Eq,
    strum::VariantNames,
    ripple_config_derive::CommandCatalog,
)]
#[serde(rename_all = "snake_case")]
pub enum WmCmd {
    /// Pauses or resumes tiling on the active display.
    #[command(group = 2, label = "Toggle tiling", order = 40)]
    ToggleSpaceActivated,
    /// Spawns an external program.
    #[command(
        label = "Run command",
        order = 45,
        sample = "Self::Exec(ExecCmd::String(String::new()))"
    )]
    Exec(ExecCmd),
    /// Reloads the configuration file from disk.
    #[command(order = 46)]
    ReloadConfig,
    /// Switches to the named hotkey binding mode.
    #[command(
        label = "Switch to keymap",
        order = 44,
        sample = "Self::BindingMode(\"default\".into())"
    )]
    BindingMode(String),

    /// Switches to the next workspace on the active display.
    #[command(group = 2, order = 31)]
    NextWorkspace,
    /// Switches to the previous workspace on the active display.
    #[command(group = 2, label = "Previous workspace", order = 32)]
    PrevWorkspace,
    /// Switches to a specific workspace by index or name.
    #[command(
        group = 2,
        order = 29,
        sample = "Self::SwitchToWorkspace(WorkspaceSelector::Index(0))"
    )]
    SwitchToWorkspace(WorkspaceSelector),
    /// Moves the focused window to a specific workspace.
    #[command(
        group = 2,
        order = 30,
        sample = "Self::MoveWindowToWorkspace(WorkspaceSelector::Index(0))"
    )]
    MoveWindowToWorkspace(WorkspaceSelector),
    /// Creates a new workspace on the active display.
    #[command(group = 2, order = 34)]
    CreateWorkspace,
    /// Switches back to the previously active workspace.
    #[command(group = 2, label = "Last workspace", order = 33)]
    SwitchToLastWorkspace,

    /// Opens the overview showing all workspaces on the active display.
    #[command(group = 5, label = "Show all workspaces", order = 41)]
    ShowMissionControlAll,
    /// Opens the overview zoomed into the active workspace.
    #[command(group = 5, label = "Show current workspace", order = 42)]
    ShowMissionControlCurrent,
    /// Closes the overview if it is open.
    #[command(group = 5, label = "Dismiss overview", order = 43)]
    DismissMissionControl,
    /// Asks the focused window to close.
    #[command(group = 0, order = 11)]
    CloseWindow,
}

/// Command invocation syntax for [`WmCmd::Exec`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ExecCmd {
    /// A single executable name or path.
    String(String),
    /// An executable followed by its arguments.
    Array(Vec<String>),
}

static BUILTIN_WM_CMD_VARIANTS: LazyLock<Vec<String>> = LazyLock::new(|| {
    WmCmd::VARIANTS
        .iter()
        .map(|v| {
            let mut out = String::with_capacity(v.len());
            for (i, ch) in v.chars().enumerate() {
                if ch.is_uppercase() {
                    if i != 0 {
                        out.push('_');
                    }
                    for lc in ch.to_lowercase() {
                        out.push(lc);
                    }
                } else {
                    out.push(ch);
                }
            }
            out
        })
        .collect()
});

impl WmCmd {
    /// Returns every built-in command name formatted in `snake_case`.
    pub fn snake_case_variants() -> &'static [String] { &BUILTIN_WM_CMD_VARIANTS }
}
