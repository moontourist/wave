//! The messages ripple and the programs that talk to it send each other.
//!
//! ripple owns the runtime model and the client owns the named pipe, but both use these types at
//! the wire. JSON encoding is a detail of the transport.

#![forbid(unsafe_code)]

extern crate self as ripple_protocol;

mod commands;
mod events;
mod layout;
mod queries;
mod selectors;
mod transport;

pub use commands::{
    AnimationEasing, CommandArgument, ConfigCommand, FloatingWindowSize, FloatingWindowSizePreset,
    LayoutCommand, MetricsCommand, ReactorCommand, RippleCommand, ToggleWindowFloatingOptions,
};
pub use events::{EventKind, RippleEvent, StackInfo, WorkspaceId};
pub use layout::{
    Direction, DirectionalDistance, LayoutKind, LayoutMode, Orientation, ParseDirectionError,
    ResizeOrientation,
};
pub use queries::{
    ApplicationData, ContainerNodeType, ContainerTreeNode, DisplayData, LayoutStateData, Point,
    Rect, Size, WindowData, WindowId, WindowLayoutPosition, WorkspaceData, WorkspaceLayoutData,
};
pub use selectors::{DisplaySelector, RestoreScope, RestoreSource, WorkspaceSelector};
pub use transport::{JsonRippleResponse, RippleRequest, RippleResponse, WindowClaimFlags};
