use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{LayoutKind, LayoutStateData, WindowId};

/// The kinds of event a program can subscribe to over the named pipe.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// The active workspace changed.
    WorkspaceChanged,
    /// Windows were added to or removed from a workspace.
    WindowsChanged,
    /// A window's title changed.
    WindowTitleChanged,
    /// Another window took focus.
    FocusedWindowChanged,
    /// A stack of windows changed.
    StacksChanged,
    /// A workspace's layout changed.
    LayoutChanged,
    /// The selected window or container changed.
    SelectionChanged,
    /// The hotkey mode changed.
    BindingModeChanged,
    /// The configuration changed.
    ConfigChanged,
    /// Every kind of event.
    #[serde(rename = "*")]
    All,
}

impl EventKind {
    /// The name used on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceChanged => "workspace_changed",
            Self::WindowsChanged => "windows_changed",
            Self::WindowTitleChanged => "window_title_changed",
            Self::FocusedWindowChanged => "focused_window_changed",
            Self::StacksChanged => "stacks_changed",
            Self::LayoutChanged => "layout_changed",
            Self::SelectionChanged => "selection_changed",
            Self::BindingModeChanged => "binding_mode_changed",
            Self::ConfigChanged => "config_changed",
            Self::All => "*",
        }
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
}

/// The typed payload delivered for a subscription event.
///
/// It keeps wave's JSON shape, with Windows names for display and window ids.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RippleEvent {
    /// The hotkey mode changed.
    BindingModeChanged {
        /// The mode before the change.
        previous_mode: String,
        /// The mode now.
        mode: String,
    },
    /// The configuration changed; `revision` identifies the new source.
    ConfigChanged {
        /// Which revision of the configuration is now in use.
        revision: u64,
    },
    /// The active workspace changed.
    WorkspaceChanged {
        /// The space it happened on.
        space_id: u64,
        /// The workspace.
        workspace_id: WorkspaceId,
        /// The workspace's name.
        workspace_name: String,
        /// The device id of the display it happened on.
        display_id: Option<String>,
    },
    /// Windows were added to or removed from a workspace.
    WindowsChanged {
        /// The workspace.
        workspace_id: WorkspaceId,
        /// The workspace's name.
        workspace_name: String,
        /// The workspace's windows, as `WindowId` debug strings.
        windows: Vec<String>,
        /// The space it happened on.
        space_id: u64,
        /// The device id of the display it happened on.
        display_id: Option<String>,
    },
    /// A window's title changed.
    WindowTitleChanged {
        /// The window.
        window_id: WindowId,
        /// The workspace.
        workspace_id: WorkspaceId,
        /// The workspace's position on its display, counting from 0.
        workspace_index: Option<u64>,
        /// The workspace's name.
        workspace_name: String,
        /// Its title before.
        previous_title: String,
        /// Its title now.
        new_title: String,
        /// The space it happened on.
        space_id: u64,
        /// The device id of the display it happened on.
        display_id: Option<String>,
    },
    /// Another window took focus.
    FocusedWindowChanged {
        /// The window.
        window_id: WindowId,
        /// The workspace.
        workspace_id: WorkspaceId,
        /// The workspace's position on its display, counting from 0.
        workspace_index: Option<u64>,
        /// The workspace's name.
        workspace_name: String,
        /// The space it happened on.
        space_id: u64,
        /// The device id of the display it happened on.
        display_id: Option<String>,
    },
    /// A stack of windows changed.
    StacksChanged {
        /// The workspace.
        workspace_id: WorkspaceId,
        /// The workspace's position on its display, counting from 0.
        workspace_index: Option<u64>,
        /// The workspace's name.
        workspace_name: String,
        /// Every stack on the workspace.
        stacks: Vec<StackInfo>,
        /// Whether a window fills the active workspace.
        active_workspace_has_fullscreen: bool,
        /// The space it happened on.
        space_id: u64,
        /// The device id of the display it happened on.
        display_id: Option<String>,
    },
    /// A workspace's layout changed.
    LayoutChanged {
        /// The workspace.
        workspace_id: WorkspaceId,
        /// The workspace's position on its display, counting from 0.
        workspace_index: Option<u64>,
        /// The workspace's name.
        workspace_name: String,
        /// The space it happened on.
        space_id: u64,
        /// The device id of the display it happened on.
        display_id: Option<String>,
        /// The workspace's layout after the change.
        layout: LayoutStateData,
    },
    /// The selected window or container changed.
    SelectionChanged {
        /// The workspace.
        workspace_id: WorkspaceId,
        /// The workspace's position on its display, counting from 0.
        workspace_index: Option<u64>,
        /// The workspace's name.
        workspace_name: String,
        /// The space it happened on.
        space_id: u64,
        /// The device id of the display it happened on.
        display_id: Option<String>,
        /// The workspace's layout after the change.
        layout: LayoutStateData,
    },
}

impl RippleEvent {
    /// Which kind of event this is.
    pub const fn kind(&self) -> EventKind {
        match self {
            Self::BindingModeChanged { .. } => EventKind::BindingModeChanged,
            Self::ConfigChanged { .. } => EventKind::ConfigChanged,
            Self::WorkspaceChanged { .. } => EventKind::WorkspaceChanged,
            Self::WindowsChanged { .. } => EventKind::WindowsChanged,
            Self::WindowTitleChanged { .. } => EventKind::WindowTitleChanged,
            Self::FocusedWindowChanged { .. } => EventKind::FocusedWindowChanged,
            Self::StacksChanged { .. } => EventKind::StacksChanged,
            Self::LayoutChanged { .. } => EventKind::LayoutChanged,
            Self::SelectionChanged { .. } => EventKind::SelectionChanged,
        }
    }

    /// The space the event happened on, or `0` for events about all of ripple. Use
    /// [`Self::space_id_opt`] to tell the two apart.
    pub const fn space_id(&self) -> u64 {
        match self.space_id_opt() {
            Some(space_id) => space_id,
            None => 0,
        }
    }

    /// The space the event happened on, or `None` for events about all of ripple.
    pub const fn space_id_opt(&self) -> Option<u64> {
        match self {
            Self::BindingModeChanged { .. } | Self::ConfigChanged { .. } => None,
            Self::WorkspaceChanged { space_id, .. }
            | Self::WindowsChanged { space_id, .. }
            | Self::WindowTitleChanged { space_id, .. }
            | Self::FocusedWindowChanged { space_id, .. }
            | Self::StacksChanged { space_id, .. }
            | Self::LayoutChanged { space_id, .. }
            | Self::SelectionChanged { space_id, .. } => Some(*space_id),
        }
    }

    /// The device id of the display the event happened on, if it has one.
    pub fn display_id(&self) -> Option<&str> {
        match self {
            Self::BindingModeChanged { .. } | Self::ConfigChanged { .. } => None,
            Self::WorkspaceChanged { display_id, .. }
            | Self::WindowsChanged { display_id, .. }
            | Self::WindowTitleChanged { display_id, .. }
            | Self::FocusedWindowChanged { display_id, .. }
            | Self::StacksChanged { display_id, .. }
            | Self::LayoutChanged { display_id, .. }
            | Self::SelectionChanged { display_id, .. } => display_id.as_deref(),
        }
    }
}

/// The serialized identity of a virtual workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct WorkspaceId {
    /// Its slot in ripple's workspace store.
    pub idx: u32,
    /// How many times the slot has been reused, so an old id never names a new workspace.
    pub version: u32,
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08}", format!("{}{}", self.idx, self.version))
    }
}

/// A stack: windows sharing one tile, one shown at a time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StackInfo {
    /// How the stack is drawn.
    pub container_kind: LayoutKind,
    /// How many windows it holds.
    pub total_count: usize,
    /// Which one is shown, counting from 0.
    pub selected_index: usize,
    /// Its windows, as `WindowId` debug strings.
    pub windows: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_mode_event_has_global_context_and_round_trips() {
        let event = RippleEvent::BindingModeChanged {
            previous_mode: "default".into(),
            mode: "resize".into(),
        };
        let json = serde_json::json!({"type": "binding_mode_changed", "previous_mode": "default", "mode": "resize"});
        assert_eq!(serde_json::to_value(&event).unwrap(), json);
        assert_eq!(serde_json::from_value::<RippleEvent>(json).unwrap(), event);
        assert_eq!(event.kind().as_str(), "binding_mode_changed");
        assert_eq!(event.space_id(), 0);
        assert_eq!(event.space_id_opt(), None);
        assert_eq!(event.display_id(), None);
    }

    #[test]
    fn typed_event_preserves_the_legacy_wire_shape() {
        let event = RippleEvent::WorkspaceChanged {
            space_id: 42,
            workspace_id: WorkspaceId { idx: 3, version: 1 },
            workspace_name: "main".into(),
            display_id: Some("display".into()),
        };

        assert_eq!(
            serde_json::to_value(event).unwrap(),
            serde_json::json!({
                "type": "workspace_changed",
                "space_id": 42,
                "workspace_id": { "idx": 3, "version": 1 },
                "workspace_name": "main",
                "display_id": "display"
            })
        );
    }

    #[test]
    fn selection_changed_is_a_typed_subscription_kind() {
        assert_eq!(EventKind::SelectionChanged.as_str(), "selection_changed");
        assert_eq!(
            serde_json::to_string(&EventKind::SelectionChanged).unwrap(),
            "\"selection_changed\""
        );
    }

    #[test]
    fn layout_changed_has_a_typed_subscription_and_workspace_context() {
        let event = RippleEvent::LayoutChanged {
            workspace_id: WorkspaceId { idx: 3, version: 1 },
            workspace_index: Some(2),
            workspace_name: "main".into(),
            space_id: 42,
            display_id: Some("display".into()),
            layout: LayoutStateData {
                space_id: 42,
                workspace_id: 2,
                is_active_workspace: true,
                mode: "traditional".into(),
                floating_windows: Vec::new(),
                tiled_windows: Vec::new(),
                focused_window: None,
                selected_window: None,
                container_tree: crate::ContainerTreeNode {
                    node_id: 1,
                    node_type: crate::ContainerNodeType::Placeholder,
                    frame: crate::Rect::default(),
                    layout_kind: None,
                    weight: None,
                    window_id: None,
                    is_selected: false,
                    is_fullscreen: false,
                    is_fullscreen_within_gaps: false,
                    role: None,
                    pending_split: None,
                    children: Vec::new(),
                },
            },
        };

        assert_eq!(event.kind(), EventKind::LayoutChanged);
        assert_eq!(event.space_id(), 42);
        assert_eq!(event.space_id_opt(), Some(42));
        assert_eq!(event.display_id(), Some("display"));
        assert_eq!(
            serde_json::to_value(event).unwrap(),
            serde_json::json!({
                "type": "layout_changed",
                "workspace_id": { "idx": 3, "version": 1 },
                "workspace_index": 2,
                "workspace_name": "main",
                "space_id": 42,
                "display_id": "display",
                "layout": {
                    "space_id": 42,
                    "workspace_id": 2,
                    "is_active_workspace": true,
                    "mode": "traditional",
                    "floating_windows": [],
                    "tiled_windows": [],
                    "focused_window": null,
                    "selected_window": null,
                    "container_tree": {
                        "node_id": 1,
                        "node_type": "placeholder",
                        "frame": {
                            "origin": { "x": 0.0, "y": 0.0 },
                            "size": { "width": 0.0, "height": 0.0 }
                        },
                        "layout_kind": null,
                        "weight": null,
                        "window_id": null,
                        "is_selected": false,
                        "is_fullscreen": false,
                        "is_fullscreen_within_gaps": false,
                        "role": null,
                        "pending_split": null,
                        "children": []
                    }
                }
            })
        );
    }
}
