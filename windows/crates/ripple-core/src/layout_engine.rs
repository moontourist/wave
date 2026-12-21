//! The layout engine: the layouts (traditional, bsp, master and stack, scrolling), the
//! floating windows, and the frames every window should have.

/// Core layout engine state, event handling, commands, and persistence.
pub mod engine;
mod floating;
pub(crate) mod graph;
pub(crate) mod systems;
pub(crate) mod utils;
pub(crate) mod workspaces;

pub use engine::{
    EventResponse, LayoutCommand, LayoutEngine, LayoutEvent, LayoutEventOutcome, ResolvedWindow,
    RestoreReport, RestoreRequest, RestoreScope, RestoreSource, WindowLayoutInfo,
};
pub(crate) use floating::FloatingManager;
pub use graph::{Direction, LayoutKind, Orientation, ResizeOrientation};

/// Action taken when dropping a dragged window onto a target window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowDropAction {
    /// Swaps positions with the target window.
    Swap,
    /// Stacks the dragged window with the target window.
    Stack,
    /// Inserts the dragged window adjacent to the target in the given direction.
    Insert(Direction),
    /// Moves the dragged window across the target in the given direction.
    Move(Direction),
    /// Consumes into or expels from a container in the given direction.
    ConsumeOrExpel(Direction),
}

impl From<crate::common::config::MouseDropAction> for WindowDropAction {
    fn from(action: crate::common::config::MouseDropAction) -> Self {
        match action {
            crate::common::config::MouseDropAction::Swap => Self::Swap,
            crate::common::config::MouseDropAction::Stack => Self::Stack,
        }
    }
}

/// The user's destination and placement; source membership and classification are authoritative.
#[derive(Debug, Clone)]
pub struct WorkspaceDropRequest {
    /// The window being dropped.
    pub window: crate::window::WindowId,
    /// The destination virtual workspace.
    pub workspace: VirtualWorkspaceId,
    /// Optional target window and drop action within the destination workspace.
    pub target: Option<(crate::window::WindowId, WindowDropAction)>,
    /// Optional floating frame to assign when dropping as a floating window.
    pub frame: Option<crate::geometry::Rect>,
}

pub(crate) struct WindowDropRequest {
    pub source: crate::window::WindowId,
    pub target: crate::window::WindowId,
    pub space: crate::display::SpaceId,
    pub action: WindowDropAction,
}
#[cfg(test)]
pub(crate) use systems::{
    BspLayoutSystem, MasterStackLayoutSystem, ScrollingLayoutSystem, StackLayoutSystem,
};
pub(crate) use systems::{LayoutId, LayoutSystem, LayoutSystemKind, TraditionalLayoutSystem};

pub use crate::model::virtual_workspace::{VirtualWorkspaceId, WorkspaceStore};

#[cfg(test)]
mod drop_preview_tests;
