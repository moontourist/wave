//! What ripple knows about windows and workspaces, and the rules that place them.

pub mod app_rules;
pub mod broadcast;
pub(crate) mod drag;
pub(crate) mod floating_position_store;
pub(crate) mod hidden_window_placement;
pub mod reactor;
pub(crate) mod selection;
pub mod server;
pub mod space_activation;
pub(crate) mod tree;
pub mod tx_store;
pub mod virtual_workspace;
pub mod window_store;

pub use app_rules::{
    AppRuleDecision, AppRuleEffects, AppRuleEngine, AppRuleRejection, AppRuleResult,
    WindowRuleContext,
};
pub(crate) use floating_position_store::FloatingPositionStore;
pub(crate) use hidden_window_placement::{HiddenWindowPlacement, HideCorner};
pub use reactor::RippleState;
pub use virtual_workspace::{VirtualWorkspace, VirtualWorkspaceId, WorkspaceStore};
pub use window_store::{PendingWindowTransfer, WindowRecord, WindowStore, WindowVisibility};
