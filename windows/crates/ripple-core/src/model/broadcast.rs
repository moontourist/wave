//! Broadcast event channel types and protocol ID conversions.

/// The actor broadcast channel uses the protocol event directly. This keeps
/// the server and client on one event definition instead of maintaining a
/// runtime copy that must be translated before IPC.
pub use ripple_protocol::RippleEvent as BroadcastEvent;
use slotmap::Key;

use crate::model::virtual_workspace::VirtualWorkspaceId;
use crate::window::WindowId;

/// Sender half of the broadcast event channel.
pub type BroadcastSender = crate::channel::Sender<BroadcastEvent>;
/// Receiver half of the broadcast event channel.
pub type BroadcastReceiver = crate::channel::Receiver<BroadcastEvent>;

/// Converts a `VirtualWorkspaceId` into its wire-protocol `ripple_protocol::WorkspaceId`.
pub fn protocol_workspace_id(id: VirtualWorkspaceId) -> ripple_protocol::WorkspaceId {
    let value = id.data().as_ffi();
    let bytes = value.to_le_bytes();
    ripple_protocol::WorkspaceId {
        idx: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        version: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
    }
}

/// Converts a `WindowId` into its wire-protocol `ripple_protocol::WindowId`.
pub fn protocol_window_id(id: WindowId) -> ripple_protocol::WindowId { id.into() }
