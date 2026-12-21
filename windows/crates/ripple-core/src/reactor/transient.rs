//! Tracks transient windows (such as dialogs, popups, and menus) so focus-follows-mouse and
//! workspace switching do not steal focus away from them.

use crate::common::collections::HashMap;
use crate::display::SpaceId;
use crate::window::{NativeId, Pid, WindowInfo};

/// Returns whether `info` describes a transient window (dialog, non-standard popup, or owned child
/// window) whose focus should not be stolen by focus-follows-mouse.
#[must_use]
pub fn is_transient(info: &WindowInfo) -> bool {
    info.is_dialog() || !info.is_standard || !info.is_root
}

/// State of a tracked transient window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransientWindow {
    /// Owning process identifier.
    pub pid: Pid,
    /// Display space the transient window currently occupies.
    pub space: SpaceId,
    /// Whether the transient window is currently visible.
    pub visible: bool,
}

/// Guards focus and workspace policy when transient windows are active.
#[derive(Clone, Debug, Default)]
pub struct TransientFocusGuard {
    windows: HashMap<NativeId, TransientWindow>,
}

impl TransientFocusGuard {
    /// Updates transient tracking for `id` based on its [`WindowInfo`].
    pub fn observe(&mut self, id: NativeId, pid: Pid, info: &WindowInfo, space: SpaceId) {
        if is_transient(info) {
            self.windows.insert(id, TransientWindow {
                pid,
                space,
                visible: !info.is_minimized,
            });
        } else {
            self.windows.remove(&id);
        }
    }

    /// Explicitly marks or clears `id` as a transient window.
    pub fn set_transient(&mut self, id: NativeId, pid: Pid, space: SpaceId, transient: bool) {
        if transient {
            self.windows.insert(id, TransientWindow { pid, space, visible: true });
        } else {
            self.windows.remove(&id);
        }
    }

    /// Updates visibility of a tracked transient window.
    pub fn set_visible(&mut self, id: NativeId, visible: bool) {
        if let Some(entry) = self.windows.get_mut(&id) {
            entry.visible = visible;
        }
    }

    /// Removes a transient window once destroyed.
    pub fn remove(&mut self, id: NativeId) { self.windows.remove(&id); }

    /// Returns whether `id` is currently tracked as a visible transient window.
    #[must_use]
    pub fn is_active_transient(&self, id: NativeId) -> bool {
        self.windows.get(&id).is_some_and(|entry| entry.visible)
    }

    /// Returns whether any visible transient window is open on `space`.
    #[must_use]
    pub fn has_visible_on(&self, space: SpaceId) -> bool {
        self.windows.values().any(|entry| entry.space == space && entry.visible)
    }

    /// Returns the number of tracked transient windows.
    #[must_use]
    pub fn len(&self) -> usize { self.windows.len() }

    /// Returns whether no transient windows are tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool { self.windows.is_empty() }
}
