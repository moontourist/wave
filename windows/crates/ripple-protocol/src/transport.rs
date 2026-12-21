use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{EventKind, RippleCommand, WindowId};

/// Behavior requested for the lifetime of an external window claim.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowClaimFlags(u32);

impl WindowClaimFlags {
    const SUPPORTED_BITS: u32 = Self::SUPPRESS_FOCUS_FOLLOWS_MOUSE.0;
    /// Suspend focus follows mouse while the claimed window is focused.
    pub const SUPPRESS_FOCUS_FOLLOWS_MOUSE: Self = Self(1 << 0);

    /// No flags.
    pub const fn empty() -> Self { Self(0) }

    /// The flags as bits.
    pub const fn bits(self) -> u32 { self.0 }

    /// The flags from bits, keeping any ripple doesn't know.
    pub const fn from_bits_retain(bits: u32) -> Self { Self(bits) }

    /// Whether every flag in `other` is set.
    pub const fn contains(self, other: Self) -> bool { self.0 & other.0 == other.0 }

    /// Whether ripple knows every flag that's set.
    pub const fn is_supported(self) -> bool { self.0 & !Self::SUPPORTED_BITS == 0 }
}

impl std::ops::BitOr for WindowClaimFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self { Self(self.0 | rhs.0) }
}

/// A request accepted by ripple's named pipe.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RippleRequest {
    /// Reply with a space's workspaces.
    GetWorkspaces {
        /// The space, or `None` for the active one.
        space_id: Option<u64>,
    },
    /// Reply with a display's workspaces.
    GetWorkspacesForDisplay {
        /// The display's device id.
        display_id: String,
    },
    /// Reply with every connected display.
    GetDisplays,
    /// Reply with a space's windows.
    GetWindows {
        /// The space, or `None` for the active one.
        space_id: Option<u64>,
    },
    /// Reply with a display's windows.
    GetWindowsForDisplay {
        /// The display's device id.
        display_id: String,
    },
    /// Reply with one window.
    GetWindowInfo {
        /// The window.
        window_id: WindowId,
    },
    /// Exclude a window from ripple's management until it's released or the claiming
    /// connection closes. Claiming again is harmless and updates the flags of the claim the
    /// same connection holds.
    ClaimWindow {
        /// The window.
        window_id: WindowId,
        /// How ripple should treat the window while it's claimed.
        #[serde(default)]
        flags: WindowClaimFlags,
    },
    /// Return a claimed window to ripple. Accepts the id it was claimed by, even if ripple has
    /// since renumbered the window.
    ReleaseWindow {
        /// The window.
        window_id: WindowId,
    },
    /// Reply with a workspace's layout.
    GetLayoutState {
        /// The space, or `None` for the active one.
        space_id: Option<u64>,
        /// The workspace's position, or `None` for the active one.
        workspace_id: Option<usize>,
    },
    /// Reply with the layout of a workspace on a display.
    GetLayoutStateForDisplay {
        /// The display's device id.
        display_id: String,
        /// The workspace's position, or `None` for the active one.
        workspace_id: Option<usize>,
    },
    /// Reply with a space's workspaces, without their windows.
    GetWorkspaceLayouts {
        /// The space, or `None` for the active one.
        space_id: Option<u64>,
        /// The workspace's position, or `None` for the active one.
        workspace_id: Option<usize>,
    },
    /// Reply with a display's workspaces, without their windows.
    GetWorkspaceLayoutsForDisplay {
        /// The display's device id.
        display_id: String,
        /// The workspace's position, or `None` for the active one.
        workspace_id: Option<usize>,
    },
    /// Reply with every app that has windows.
    GetApplications,
    /// Reply with ripple's timing measurements.
    GetMetrics,
    /// Reply with the hotkey mode.
    GetBindingMode,
    /// Temporarily pass keys through to a foreground shortcut recorder. Ending is
    /// conditional on the owning PID, so another Settings process cannot release it.
    SetShortcutRecording {
        /// The settings window's process.
        pid: u32,
        /// Whether a shortcut is being recorded.
        recording: bool,
    },
    /// Reply with the configuration in use.
    GetConfig,
    /// The editable configuration source and its revision.
    GetSettingsSource,
    /// Subscribe to configuration changes before retrieving the initial source.
    /// Events may precede the snapshot reply on the subscription port.
    InitializeSettings,
    /// Replace the configuration source if it is still at `expected_revision`.
    ApplySettingsSource {
        /// The revision the change was made against.
        expected_revision: u64,
        /// The new configuration.
        source: Value,
    },
    /// Reload the configuration file and return the resulting source.
    ReloadSettingsSource,
    /// Run a command.
    ExecuteCommand {
        /// The command.
        command: RippleCommand,
    },
    /// Send this connection every event of a kind.
    Subscribe {
        /// The kind of event.
        event: EventKind,
    },
    /// Stop sending this connection events of a kind.
    Unsubscribe {
        /// The kind of event.
        event: EventKind,
    },
    /// Run a program for every event of a kind.
    SubscribeCli {
        /// The kind of event.
        event: EventKind,
        /// The program.
        command: String,
        /// Its arguments.
        args: Vec<String>,
    },
    /// Stop running programs for events of a kind.
    UnsubscribeCli {
        /// The kind of event.
        event: EventKind,
    },
    /// Reply with the programs run for events.
    ListCliSubscriptions,
}

/// The response envelope returned by ripple's named pipe.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RippleResponse<T = Value> {
    /// The request worked; here's the reply.
    Success {
        /// The reply.
        data: T,
    },
    /// The request failed; here's why.
    Error {
        /// What went wrong.
        error: Value,
    },
}

impl<T> RippleResponse<T> {
    /// The reply as a `Result`.
    ///
    /// # Errors
    ///
    /// The error ripple sent, when the request failed.
    pub fn into_result(self) -> Result<T, Value> {
        match self {
            Self::Success { data } => Ok(data),
            Self::Error { error } => Err(error),
        }
    }
}

/// The compatibility response type for callers that intentionally want raw
/// JSON values.
pub type JsonRippleResponse = RippleResponse<Value>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayoutCommand;

    #[test]
    fn claim_requests_use_the_window_claim_wire_shape() {
        let window_id = WindowId { pid: 7, idx: 3 };
        let claim = RippleRequest::ClaimWindow {
            window_id,
            flags: WindowClaimFlags::SUPPRESS_FOCUS_FOLLOWS_MOUSE,
        };
        let value = serde_json::to_value(&claim).unwrap();
        assert_eq!(
            value,
            serde_json::json!({ "claim_window": { "window_id": { "pid": 7, "idx": 3 }, "flags": 1 } })
        );
        assert_eq!(serde_json::from_value::<RippleRequest>(value).unwrap(), claim);
        assert_eq!(
            serde_json::from_value::<RippleRequest>(
                serde_json::json!({ "claim_window": { "window_id": { "pid": 7, "idx": 3 } } })
            )
            .unwrap(),
            RippleRequest::ClaimWindow {
                window_id,
                flags: WindowClaimFlags::empty()
            }
        );
        let release = RippleRequest::ReleaseWindow { window_id };
        assert_eq!(
            serde_json::to_value(&release).unwrap(),
            serde_json::json!({ "release_window": { "window_id": { "pid": 7, "idx": 3 } } })
        );
        let unknown = WindowClaimFlags::from_bits_retain(0x8000_0001);
        assert_eq!(
            serde_json::from_str::<WindowClaimFlags>(&serde_json::to_string(&unknown).unwrap())
                .unwrap(),
            unknown
        );
        assert!(!unknown.is_supported());
        assert!(unknown.contains(WindowClaimFlags::SUPPRESS_FOCUS_FOLLOWS_MOUSE));
    }

    #[test]
    fn request_uses_typed_command_wire_shape() {
        let request = RippleRequest::ExecuteCommand {
            command: RippleCommand::Layout(LayoutCommand::NextWindow),
        };
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({
                "execute_command": { "command": { "layout": "next_window" } }
            })
        );
    }

    #[test]
    fn layout_query_allows_the_server_to_select_the_active_space() {
        let request = RippleRequest::GetLayoutState {
            space_id: None,
            workspace_id: None,
        };
        assert_eq!(
            serde_json::to_value(request).unwrap(),
            serde_json::json!({
                "get_layout_state": { "space_id": null, "workspace_id": null }
            })
        );
        assert_eq!(
            serde_json::from_value::<RippleRequest>(serde_json::json!({ "get_layout_state": {} }))
                .unwrap(),
            RippleRequest::GetLayoutState {
                space_id: None,
                workspace_id: None,
            }
        );
    }

    #[test]
    fn display_queries_do_not_change_existing_query_shapes() {
        let legacy = serde_json::json!({ "get_windows": { "space_id": 7 } });
        assert_eq!(
            serde_json::from_value::<RippleRequest>(legacy.clone()).unwrap(),
            RippleRequest::GetWindows { space_id: Some(7) }
        );
        assert_eq!(
            serde_json::to_value(RippleRequest::GetWindows { space_id: Some(7) }).unwrap(),
            legacy
        );

        assert_eq!(
            serde_json::to_value(RippleRequest::GetWorkspacesForDisplay {
                display_id: "display-a".into(),
            })
            .unwrap(),
            serde_json::json!({
                "get_workspaces_for_display": { "display_id": "display-a" }
            })
        );

        assert_eq!(
            serde_json::to_value(RippleRequest::GetLayoutStateForDisplay {
                display_id: "display-a".into(),
                workspace_id: Some(2),
            })
            .unwrap(),
            serde_json::json!({
                "get_layout_state_for_display": {
                    "display_id": "display-a",
                    "workspace_id": 2
                }
            })
        );

        assert_eq!(
            serde_json::to_value(RippleRequest::GetWorkspaceLayoutsForDisplay {
                display_id: "display-a".into(),
                workspace_id: None,
            })
            .unwrap(),
            serde_json::json!({
                "get_workspace_layouts_for_display": {
                    "display_id": "display-a",
                    "workspace_id": null
                }
            })
        );
    }

    #[test]
    fn typed_response_decodes_shared_query_types() {
        let response: RippleResponse<Vec<crate::WorkspaceData>> =
            serde_json::from_value(serde_json::json!({ "data": [{
                "id": "workspace-1",
                "index": 0,
                "name": "main",
                "layout_mode": "bsp",
                "is_active": true,
                "window_count": 0,
                "windows": []
            }] }))
            .unwrap();

        assert_eq!(response.into_result().unwrap()[0].name, "main");
    }

    #[test]
    fn legacy_stringified_reactor_commands_still_decode() {
        let request: RippleRequest = serde_json::from_value(serde_json::json!({
            "execute_command": {
                "command": "{\"Reactor\":{\"switch_to_workspace\":5}}",
                "args": []
            }
        }))
        .unwrap();

        assert_eq!(request, RippleRequest::ExecuteCommand {
            command: RippleCommand::Layout(LayoutCommand::SwitchToWorkspace(5)),
        });
    }

    #[test]
    fn legacy_window_id_strings_still_decode() {
        let request: RippleRequest = serde_json::from_value(serde_json::json!({
            "get_window_info": { "window_id": "WindowId { pid: 42, idx: 7 }" }
        }))
        .unwrap();

        assert_eq!(request, RippleRequest::GetWindowInfo {
            window_id: WindowId::new(42, 7).unwrap(),
        });
    }
}
