//! Reactor-owned domain state, commands, and transient lifecycle state machines.

use ripple_protocol::MetricsCommand;
pub use ripple_protocol::{DisplaySelector, ReactorCommand};
use serde::{Deserialize, Serialize};

use crate::display::SpaceId;
use crate::geometry::Rect;
use crate::layout_engine::LayoutCommand;
use crate::model::WindowStore;
use crate::window::{Pid, WindowInfo};

/// All mutable domain state is owned by the reactor thread.
///
/// Workspace topology is still carried by the layout coordinator during this
/// migration, but window identity, native-space observations, and workspace
/// assignments have one explicit owner here. Cross-store operations receive
/// this store by reference instead of retaining an alias to it.
#[derive(Debug, Default)]
pub struct RippleState {
    /// Authoritative per-window metadata and workspace assignment store.
    pub windows: WindowStore,
}

/// Wrapper indicating whether a window action was explicitly requested by the user or reactor.
#[derive(Serialize, Deserialize, Debug)]
pub struct Requested(pub bool);

/// Top-level command dispatched to the reactor.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum Command {
    /// Command targeting the layout engine.
    Layout(LayoutCommand),
    /// Command requesting metrics or diagnostics.
    Metrics(MetricsCommand),
    /// Command targeting reactor-level control and persistence.
    Reactor(ReactorCommand),
}

/// Current Mission Control overlay state.
#[derive(Debug, Clone)]
pub enum MissionControlState {
    /// Mission Control is not active.
    Inactive,
    /// Mission Control is currently open.
    Active,
    /// Mission Control is entering or exiting.
    Transitioning,
}

/// Current state of an application menu bar or popup menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuState {
    /// No application menu is currently open.
    Closed,
    /// A menu is open for the application with the given process ID.
    Open(Pid),
}

/// Tracks whether a workspace switch is currently in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceSwitchState {
    /// No workspace switch is active.
    Inactive,
    /// A workspace switch is actively executing.
    Active,
}

/// Indicates how a workspace switch was initiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceSwitchOrigin {
    /// Triggered explicitly by a user command.
    Manual,
    /// Triggered automatically by focus or app-rule activity.
    Auto,
}

/// Controls whether periodic stale-window cleanup is allowed to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaleCleanupState {
    /// Stale-window cleanup is active.
    Enabled,
    /// Stale-window cleanup is temporarily paused.
    Suppressed,
}

/// Tracks a deferred focus restoration request for a native space.
#[derive(Debug, Clone, PartialEq)]
pub enum RefocusState {
    /// No refocus operation is pending.
    None,
    /// Focus should be restored on the specified native space once ready.
    Pending(SpaceId),
}

#[derive(Debug, Clone)]
pub(crate) struct WindowState {
    pub(crate) info: WindowInfo,
    /// The last known frame of the window. Always includes the last write.
    ///
    /// This value only updates monotonically with respect to writes; in other
    /// words, we only accept reads when we know they come after the last write.
    pub(crate) frame_monotonic: Rect,
    /// Wave/macOS heuristic result, kept separately from an explicit app-rule
    /// override so every discovered window can remain tracked.
    pub(crate) is_manageable: bool,
    pub(crate) native_transient: bool,
    pub(crate) manage_override: Option<bool>,
}

impl From<WindowInfo> for WindowState {
    fn from(info: WindowInfo) -> WindowState {
        WindowState {
            frame_monotonic: info.frame,
            info,
            is_manageable: false,
            native_transient: false,
            manage_override: None,
        }
    }
}

impl WindowState {
    /// The single admission policy used by every layout-facing caller.
    pub(crate) fn is_admitted(&self) -> bool {
        self.is_admitted_with_override(self.manage_override)
    }

    pub(crate) fn is_admitted_with_override(&self, manage_override: Option<bool>) -> bool {
        // A rule that explicitly manages a window outranks the dialog check, since some apps
        // use a dialog box as their main window. Owned popups, tool windows and minimized
        // windows stay vetoed.
        let is_dialog = self.info.is_dialog();
        let overrides_dialog_veto = manage_override == Some(true) && is_dialog;
        !self.native_transient
            && !self.info.is_minimized
            && self.info.is_standard
            && (overrides_dialog_veto || !is_dialog)
            && manage_override.unwrap_or(self.is_manageable)
    }

    #[cfg(test)]
    pub(crate) fn can_reconcile_admission(&self) -> bool { !self.info.is_minimized }
}

#[cfg(test)]
mod tests {
    use ripple_protocol::{RestoreScope, RestoreSource};

    use super::*;

    #[test]
    fn legacy_restore_command_defaults_to_portable_source_policy() {
        let mut serialized = serde_json::to_value(ReactorCommand::RestoreLayout {
            path: "layout.ron".into(),
            scope: RestoreScope::Workspace,
            source: RestoreSource::CurrentSpace,
        })
        .unwrap();
        serialized
            .get_mut("restore_layout")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .remove("source");

        let restored: ReactorCommand = serde_json::from_value(serialized).unwrap();

        assert_eq!(restored, ReactorCommand::RestoreLayout {
            path: "layout.ron".into(),
            scope: RestoreScope::Workspace,
            source: RestoreSource::SavedActiveSpace,
        });
    }
}
