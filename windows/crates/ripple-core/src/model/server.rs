//! Runtime snapshots for workspaces, windows, and displays and their protocol conversions.

use ripple_protocol as protocol;
use serde::de::Deserializer;
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;

use crate::display::{ScreenId, ScreenInfo, SpaceId};
use crate::window::{NativeId, WindowId, WindowInfo};

/// Runtime-only workspace projection. Its windows retain the macOS
/// accessibility metadata needed by the UI; IPC uses the protocol-owned
/// `ripple_protocol::WorkspaceData` representation.
#[derive(Debug, Clone)]
pub struct RuntimeWorkspaceData {
    /// Internal identifier of the virtual workspace.
    pub workspace_id: crate::model::VirtualWorkspaceId,
    /// Remembered focus within this workspace, including inactive workspaces.
    pub focused_window: Option<WindowId>,
    /// Bounding frame of the display hosting this workspace.
    pub display_frame: crate::geometry::Rect,
    /// Native space that owns this workspace.
    pub space: SpaceId,
    /// String representation of the workspace identifier for IPC.
    pub id: String,
    /// Zero-based ordinal of the workspace within its scope.
    pub index: usize,
    /// Human-readable workspace name.
    pub name: String,
    /// Name of the active layout mode for this workspace.
    pub layout_mode: String,
    /// Whether this workspace is currently active on its space.
    pub is_active: bool,
    /// Persistent device identifier of the hosting display, if known.
    pub display_id: Option<String>,
    /// Whether this workspace currently holds focus.
    pub is_focused: bool,
    /// Number of windows currently belonging to this workspace.
    pub window_count: usize,
    /// Snapshot entries for windows in this workspace.
    pub windows: Vec<RuntimeWindowData>,
}

/// Runtime snapshot of a tracked window with native accessibility metadata.
#[derive(Debug, Clone)]
pub struct RuntimeWindowData {
    /// Unparked layout geometry for presentation; `info.frame` keeps its existing native semantics.
    pub layout_frame: Option<crate::geometry::Rect>,
    /// Tracked window identifier.
    pub id: WindowId,
    /// Whether the window is currently floating.
    pub is_floating: bool,
    /// Whether the window is temporarily claimed by an external client.
    pub externally_managed: bool,
    /// Whether this window is currently focused.
    pub is_focused: bool,
    /// Grid or column and row layout coordinates, when applicable.
    pub layout_position: Option<protocol::WindowLayoutPosition>,
    /// Display name of the owning application, if known.
    pub app_name: Option<String>,
    /// Native window metadata reported by the platform layer.
    pub info: WindowInfo,
}

/// Runtime snapshot of a physical display and its managed native spaces.
#[derive(Debug, Clone)]
pub struct RuntimeDisplayData {
    /// Physical screen geometry and identity metadata.
    pub info: ScreenInfo,
    /// True if macOS reports this display's current space as visible, even when Wave is disabled.
    pub is_visible_space: bool,
    /// True if this display's current space is enabled for Wave management.
    pub is_active_space: bool,
    /// True if this display corresponds to the context Wave uses when no `space_id` is provided
    pub is_active_context: bool,
    /// Visible space ids enabled for Wave management on this display (empty if none).
    pub active_space_ids: Vec<u64>,
    /// Space ids not currently managed: hidden spaces and visible spaces with Wave disabled.
    pub inactive_space_ids: Vec<u64>,
}

/// A rectangle as the protocol spells it.
#[must_use]
pub fn protocol_rect(frame: crate::geometry::Rect) -> protocol::Rect {
    protocol::Rect {
        origin: protocol::Point {
            x: frame.origin.x,
            y: frame.origin.y,
        },
        size: protocol::Size {
            width: frame.size.width,
            height: frame.size.height,
        },
    }
}

impl From<WindowId> for protocol::WindowId {
    fn from(value: WindowId) -> Self {
        Self {
            pid: value.pid,
            idx: value.idx.get(),
        }
    }
}

impl From<RuntimeWindowData> for protocol::WindowData {
    fn from(value: RuntimeWindowData) -> Self {
        Self {
            id: value.id.into(),
            title: value.info.title,
            frame: protocol_rect(value.info.frame),
            is_floating: value.is_floating,
            externally_managed: value.externally_managed,
            is_focused: value.is_focused,
            exe: value.info.exe,
            app_name: value.app_name,
            native_id: value.info.native_id.map(super::super::window::NativeId::get),
            layout_position: value.layout_position,
        }
    }
}

impl From<RuntimeWorkspaceData> for protocol::WorkspaceData {
    fn from(value: RuntimeWorkspaceData) -> Self {
        Self {
            id: value.id,
            index: value.index,
            name: value.name,
            layout_mode: value.layout_mode,
            is_active: value.is_active,
            display_id: value.display_id,
            is_focused: value.is_focused,
            window_count: value.window_count,
            windows: value.windows.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<RuntimeDisplayData> for protocol::DisplayData {
    fn from(value: RuntimeDisplayData) -> Self {
        Self {
            device_id: value.info.device_id,
            name: value.info.name,
            screen_id: value.info.id.get(),
            frame: protocol_rect(value.info.frame),
            scale: value.info.scale,
            space: value.info.space.map(super::super::display::SpaceId::get),
            is_visible_space: value.is_visible_space,
            is_active_space: value.is_active_space,
            is_active_context: value.is_active_context,
            active_space_ids: value.active_space_ids,
            inactive_space_ids: value.inactive_space_ids,
        }
    }
}

impl Serialize for RuntimeWindowData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where S: Serializer {
        #[serde_as]
        #[derive(Serialize)]
        struct WindowDataSer<'a> {
            id: WindowId,
            title: &'a str,
            frame: &'a crate::geometry::Rect,
            is_floating: bool,
            externally_managed: bool,
            is_focused: bool,
            exe: Option<&'a String>,
            app_name: Option<&'a String>,
            native_id: Option<u32>,
            layout_position: Option<&'a protocol::WindowLayoutPosition>,
        }

        let helper = WindowDataSer {
            id: self.id,
            title: &self.info.title,
            frame: &self.info.frame,
            is_floating: self.is_floating,
            externally_managed: self.externally_managed,
            is_focused: self.is_focused,
            exe: self.info.exe.as_ref(),
            app_name: self.app_name.as_ref(),
            native_id: self.info.native_id.map(super::super::window::NativeId::get),
            layout_position: self.layout_position.as_ref(),
        };

        helper.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RuntimeWindowData {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where D: Deserializer<'de> {
        #[serde_as]
        #[derive(Deserialize)]
        struct WindowDataDe {
            id: WindowId,
            title: String,
            frame: crate::geometry::Rect,
            is_floating: bool,
            #[serde(default)]
            externally_managed: bool,
            is_focused: bool,
            exe: Option<String>,
            app_name: Option<String>,
            native_id: Option<u32>,
            layout_position: Option<protocol::WindowLayoutPosition>,
        }

        let helper = WindowDataDe::deserialize(deserializer)?;
        let info = WindowInfo {
            is_standard: true,
            is_root: true,
            is_minimized: false,
            is_resizable: true,
            min_size: None,
            max_size: None,
            title: helper.title,
            frame: helper.frame,
            native_id: helper.native_id.map(NativeId::new),
            exe: helper.exe,
            path: None,
            class: None,
        };

        Ok(RuntimeWindowData {
            layout_frame: None,
            id: helper.id,
            is_floating: helper.is_floating,
            externally_managed: helper.externally_managed,
            is_focused: helper.is_focused,
            layout_position: helper.layout_position,
            app_name: helper.app_name,
            info,
        })
    }
}

impl Serialize for RuntimeDisplayData {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where S: Serializer {
        #[serde_as]
        #[derive(Serialize)]
        struct DisplayDataSer<'a> {
            device_id: &'a str,
            name: Option<&'a String>,
            screen_id: u32,
            frame: &'a crate::geometry::Rect,
            space: Option<u64>,
            is_visible_space: bool,
            is_active_space: bool,
            is_active_context: bool,
            active_space_ids: &'a [u64],
            inactive_space_ids: &'a [u64],
        }

        let helper = DisplayDataSer {
            device_id: &self.info.device_id,
            name: self.info.name.as_ref(),
            screen_id: self.info.id.get(),
            frame: &self.info.frame,
            space: self.info.space.map(super::super::display::SpaceId::get),
            is_visible_space: self.is_visible_space,
            is_active_space: self.is_active_space,
            is_active_context: self.is_active_context,
            active_space_ids: &self.active_space_ids,
            inactive_space_ids: &self.inactive_space_ids,
        };

        helper.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RuntimeDisplayData {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where D: Deserializer<'de> {
        #[serde_as]
        #[derive(Deserialize)]
        struct DisplayDataDe {
            device_id: String,
            name: Option<String>,
            screen_id: u32,
            frame: crate::geometry::Rect,
            space: Option<u64>,
            #[serde(default)]
            is_visible_space: bool,
            is_active_space: bool,
            is_active_context: bool,
            active_space_ids: Vec<u64>,
            inactive_space_ids: Vec<u64>,
        }

        let helper = DisplayDataDe::deserialize(deserializer)?;
        let info = ScreenInfo {
            is_builtin: false,
            scale: 1.0,
            id: ScreenId::new(helper.screen_id),
            frame: helper.frame,
            device_id: helper.device_id,
            name: helper.name,
            space: helper.space.map(SpaceId::new),
        };

        Ok(RuntimeDisplayData {
            info,
            is_visible_space: helper.is_visible_space,
            is_active_space: helper.is_active_space,
            is_active_context: helper.is_active_context,
            active_space_ids: helper.active_space_ids,
            inactive_space_ids: helper.inactive_space_ids,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::geometry::{Point, Rect, Size};

    #[test]
    fn window_data_serializes_with_legacy_shape() {
        let info = WindowInfo {
            is_standard: true,
            is_root: true,
            is_minimized: false,
            is_resizable: true,
            min_size: None,
            max_size: None,
            title: "Test".to_string(),
            frame: Rect::new(Point::new(1.0, 2.0), Size::new(3.0, 4.0)),
            native_id: Some(NativeId::new(99)),
            exe: Some("com.example.test".to_string()),
            path: None,
            class: None,
        };
        let data = RuntimeWindowData {
            layout_frame: None,
            id: WindowId::new(123, 7),
            is_floating: true,
            externally_managed: false,
            is_focused: false,
            layout_position: Some(protocol::WindowLayoutPosition { column: 2, row: 1 }),
            app_name: Some("Test App".to_string()),
            info,
        };

        let value = serde_json::to_value(&data).expect("serialize WindowData");
        let expected = json!({
            "id": { "pid": 123, "idx": 7 },
            "title": "Test",
            "frame": { "origin": { "x": 1.0, "y": 2.0 }, "size": { "width": 3.0, "height": 4.0 } },
            "is_floating": true,
            "externally_managed": false,
            "is_focused": false,
            "exe": "com.example.test",
            "app_name": "Test App",
            "native_id": 99,
            "layout_position": { "column": 2, "row": 1 },
        });
        assert_eq!(value, expected);
        let mut legacy = value;
        legacy.as_object_mut().unwrap().remove("externally_managed");
        assert!(
            !serde_json::from_value::<protocol::WindowData>(legacy)
                .unwrap()
                .externally_managed
        );
    }

    #[test]
    fn display_data_serializes_with_legacy_shape() {
        let info = ScreenInfo {
            is_builtin: false,
            scale: 1.0,
            id: ScreenId::new(7),
            frame: Rect::new(Point::new(10.0, 20.0), Size::new(300.0, 400.0)),
            device_id: "display-uuid".to_string(),
            name: Some("Primary".to_string()),
            space: Some(SpaceId::new(42)),
        };
        let data = RuntimeDisplayData {
            info,
            is_visible_space: true,
            is_active_space: true,
            is_active_context: false,
            active_space_ids: vec![42],
            inactive_space_ids: vec![43, 44],
        };

        let value = serde_json::to_value(&data).expect("serialize DisplayData");
        let expected = json!({
            "device_id": "display-uuid",
            "name": "Primary",
            "screen_id": 7,
            "frame": { "origin": { "x": 10.0, "y": 20.0 }, "size": { "width": 300.0, "height": 400.0 } },
            "space": 42,
            "is_visible_space": true,
            "is_active_space": true,
            "is_active_context": false,
            "active_space_ids": [42],
            "inactive_space_ids": [43, 44],
        });
        assert_eq!(value, expected);
    }
}
