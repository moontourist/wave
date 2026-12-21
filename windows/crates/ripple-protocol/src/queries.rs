use std::fmt;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{Direction, LayoutKind};

/// A window on the wire: ripple's `WindowId`, with its index as a plain number.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
pub struct WindowId {
    /// The process that owns it.
    pub pid: u32,
    /// The window's number within its process, never 0.
    pub idx: u32,
}

impl<'de> Deserialize<'de> for WindowId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where D: Deserializer<'de> {
        struct WindowIdVisitor;

        impl<'de> Visitor<'de> for WindowIdVisitor {
            type Value = WindowId;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str(
                    "a window id object, tuple, or debug string like `WindowId { pid: 123, idx: 456 }`",
                )
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where E: de::Error {
                let value = value
                    .strip_prefix("WindowId { pid: ")
                    .and_then(|value| value.strip_suffix(" }"))
                    .ok_or_else(|| E::custom("invalid WindowId debug string"))?;
                let (pid, idx) = value
                    .split_once(", idx: ")
                    .ok_or_else(|| E::custom("invalid WindowId debug string"))?;
                let pid = pid.parse().map_err(|_| E::custom("invalid WindowId pid"))?;
                let idx = idx.parse().map_err(|_| E::custom("invalid WindowId idx"))?;
                WindowId::new(pid, idx).ok_or_else(|| E::custom("window id index must be non-zero"))
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where A: SeqAccess<'de> {
                let pid =
                    sequence.next_element()?.ok_or_else(|| de::Error::invalid_length(0, &self))?;
                let idx =
                    sequence.next_element()?.ok_or_else(|| de::Error::invalid_length(1, &self))?;
                WindowId::new(pid, idx)
                    .ok_or_else(|| de::Error::custom("window id index must be non-zero"))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where A: MapAccess<'de> {
                let mut pid = None;
                let mut idx = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "pid" => pid = Some(map.next_value()?),
                        "idx" => idx = Some(map.next_value()?),
                        _ => {
                            let _: de::IgnoredAny = map.next_value()?;
                        }
                    }
                }
                let pid = pid.ok_or_else(|| de::Error::missing_field("pid"))?;
                let idx = idx.ok_or_else(|| de::Error::missing_field("idx"))?;
                WindowId::new(pid, idx)
                    .ok_or_else(|| de::Error::custom("window id index must be non-zero"))
            }
        }

        deserializer.deserialize_any(WindowIdVisitor)
    }
}

impl WindowId {
    /// The id of window `idx` in process `pid`, or `None` when `idx` is zero.
    pub const fn new(pid: u32, idx: u32) -> Option<Self> {
        if idx == 0 {
            None
        } else {
            Some(Self { pid, idx })
        }
    }

    /// The id as text, `WindowId { pid: 123, idx: 456 }`, which the deserializer reads back.
    pub fn to_debug_string(self) -> String {
        format!("WindowId {{ pid: {}, idx: {} }}", self.pid, self.idx)
    }
}

/// A position on the desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Distance from the left edge of the primary display.
    pub x: f64,
    /// Distance from the top edge of the primary display.
    pub y: f64,
}

/// A width and a height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    /// The extent left to right.
    pub width: f64,
    /// The extent top to bottom.
    pub height: f64,
}

/// A rectangle: its top-left corner and its size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    /// The top-left corner.
    pub origin: Point,
    /// The width and height.
    pub size: Size,
}

/// Where a window sits in its workspace's columns and rows.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WindowLayoutPosition {
    /// Zero-based logical column in the workspace layout.
    pub column: usize,
    /// Zero-based logical row within `column`.
    pub row: usize,
}

/// A window ripple knows about.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowData {
    /// Its id.
    pub id: WindowId,
    /// Its title.
    pub title: String,
    /// Where it is.
    pub frame: Rect,
    /// Whether it floats above the tiled windows.
    pub is_floating: bool,
    /// Claimed by an external window manager and excluded from ripple's layout.
    #[serde(default)]
    pub externally_managed: bool,
    /// Whether it has, or holds, the focused window.
    pub is_focused: bool,
    /// Its app's executable file name, such as `firefox.exe`.
    pub exe: Option<String>,
    /// Its app's name.
    pub app_name: Option<String>,
    /// The window's handle (`HWND`), as a number.
    pub native_id: Option<u32>,
    /// Stable topology-derived position in the workspace layout.
    ///
    /// This does not depend on the window's animated frame. It is `None` for floating windows,
    /// layout modes without column semantics, and queries without a workspace context.
    pub layout_position: Option<WindowLayoutPosition>,
}

/// A workspace and its windows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceData {
    /// Its id, as text.
    pub id: String,
    /// Its position on its display, counting from 0.
    pub index: usize,
    /// Its name.
    pub name: String,
    /// Its layout, by name.
    pub layout_mode: String,
    /// Whether its display shows it now.
    pub is_active: bool,
    /// The device id of its display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_id: Option<String>,
    /// Whether it has, or holds, the focused window.
    #[serde(default)]
    pub is_focused: bool,
    /// How many windows it holds.
    pub window_count: usize,
    /// Workspace windows in logical column-major order when the layout has column semantics.
    /// Windows without a logical position follow in their existing stable order.
    pub windows: Vec<WindowData>,
}

/// A workspace without its windows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceLayoutData {
    /// Its id, as text.
    pub id: String,
    /// Its position on its display, counting from 0.
    pub index: usize,
    /// Its name.
    pub name: String,
    /// Its layout, by name.
    pub layout_mode: String,
    /// Whether its display shows it now.
    pub is_active: bool,
}

/// An app with windows ripple knows about.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApplicationData {
    /// The process that owns it.
    pub pid: u32,
    /// Its app's executable file name, such as `firefox.exe`.
    pub exe: Option<String>,
    /// Its name.
    pub name: String,
    /// Whether it owns the focused window.
    pub is_frontmost: bool,
    /// How many windows it holds.
    pub window_count: usize,
}

/// A workspace's layout, as the layout engine sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutStateData {
    /// The space it's on.
    pub space_id: u64,
    /// Its position on its display, counting from 0.
    pub workspace_id: usize,
    /// Whether its display shows it now.
    pub is_active_workspace: bool,
    /// Its layout, by name.
    pub mode: String,
    /// Its floating windows.
    pub floating_windows: Vec<WindowId>,
    /// Its tiled windows.
    pub tiled_windows: Vec<WindowId>,
    /// The window with focus, if it's on this workspace.
    pub focused_window: Option<WindowId>,
    /// The layout engine's selected window in the queried workspace.
    pub selected_window: Option<WindowId>,
    /// Normalized topology for the queried workspace's tiled layout.
    ///
    pub container_tree: ContainerTreeNode,
}

/// The type of a node in ripple's normalized layout topology.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerNodeType {
    /// A container of other nodes.
    #[default]
    Container,
    /// A window.
    Window,
    /// An empty slot retained by a layout engine, such as an empty BSP root.
    Placeholder,
}

/// A platform-neutral view of one node in a tiled layout.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContainerTreeNode {
    /// Stable identity for this node for as long as it exists in the workspace.
    pub node_id: u64,
    /// Whether it's a container, a window or an empty slot.
    pub node_type: ContainerNodeType,
    /// The layout target for this node, in the same coordinate space as `WindowData::frame`.
    ///
    /// Container frames describe the space allocated by the layout engine, before any window
    /// animation. Window frames are the target frames emitted by that same layout calculation.
    pub frame: Rect,
    /// Split/stack behavior for a container. Window and placeholder nodes use `None`.
    pub layout_kind: Option<LayoutKind>,
    /// This node's relative share within its parent, when the layout engine has one.
    pub weight: Option<f64>,
    /// The window, for a window node.
    pub window_id: Option<WindowId>,
    /// Layout-engine selection, which is distinct from OS window focus.
    pub is_selected: bool,
    /// Whether its window fills the display.
    pub is_fullscreen: bool,
    /// Whether its window fills the display inside the gaps.
    pub is_fullscreen_within_gaps: bool,
    /// Semantic role when the mode defines one, such as `master`, `stack`, or `column`.
    pub role: Option<String>,
    /// Pending BSP split direction, if this leaf is preselected for insertion.
    pub pending_split: Option<Direction>,
    /// The nodes inside it, in order.
    pub children: Vec<ContainerTreeNode>,
}

/// A connected display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayData {
    /// Its device id, which stays the same across reconnects.
    pub device_id: String,
    /// Its model name.
    pub name: Option<String>,
    /// Its number while it's connected.
    pub screen_id: u32,
    /// Where it is.
    pub frame: Rect,
    /// Physical pixels per logical pixel: 1.0 at 96 DPI.
    #[serde(default = "unit_scale")]
    pub scale: f64,
    /// The space it shows.
    pub space: Option<u64>,
    /// Whether Windows reports `space` as visible, managed by ripple or not.
    /// Older servers omit this field; it defaults to false (visibility unknown).
    #[serde(default)]
    pub is_visible_space: bool,
    /// Whether the visible space is enabled for ripple management.
    pub is_active_space: bool,
    /// The display targeted by commands without an explicit space id.
    /// Can be true when management is disabled, so toggling can re-enable it.
    pub is_active_context: bool,
    /// Visible space ids enabled for ripple management.
    pub active_space_ids: Vec<u64>,
    /// Hidden space ids and visible space ids with ripple management disabled.
    pub inactive_space_ids: Vec<u64>,
}

fn unit_scale() -> f64 { 1.0 }
