//! Transaction manager tracking per-window layout writes so the reactor can distinguish its own
//! window moves from manual user drags and detect stubborn windows that clamp their size.

use crate::geometry::Rect;
use crate::model::tx_store::{TransactionId, WindowTxStore};
use crate::window::NativeId;

/// Manages per-window [`TransactionId`]s and pending target frames.
#[derive(Clone, Debug, Default)]
pub struct TransactionManager {
    store: WindowTxStore,
}

impl TransactionManager {
    /// Creates a new transaction manager backed by `store`.
    #[must_use]
    pub fn new(store: WindowTxStore) -> Self { Self { store } }

    /// Returns a reference to the underlying [`WindowTxStore`].
    #[must_use]
    pub fn store(&self) -> &WindowTxStore { &self.store }

    /// Records a layout write for `native` at `target`, advancing and returning its
    /// [`TransactionId`].
    pub fn record_write(&self, native: NativeId, target: Rect) -> TransactionId {
        let txid = self.store.next_txid(native);
        self.store.insert(native, txid, target);
        txid
    }

    /// Stores an explicit `(txid, target)` pair for `native`.
    pub fn store_txid(&self, native: NativeId, txid: TransactionId, target: Rect) {
        self.store.insert(native, txid, target);
    }

    /// Removes all transaction state for `native` (when the window is destroyed or unmanaged).
    pub fn remove_for_window(&self, native: NativeId) { self.store.remove(&native); }

    /// Clears the pending target for `native` while preserving its last [`TransactionId`].
    pub fn clear_target_for_window(&self, native: NativeId) { self.store.clear_target(&native); }

    /// Clears the pending target only if `txid` is still the latest transaction for `native`.
    pub fn clear_target_if_current(&self, native: NativeId, txid: TransactionId) {
        self.store.clear_target_if_current(&native, txid);
    }

    /// Generates and returns the next [`TransactionId`] for `native`.
    pub fn generate_next_txid(&self, native: NativeId) -> TransactionId {
        self.store.next_txid(native)
    }

    /// Returns the last [`TransactionId`] issued for `native`.
    #[must_use]
    pub fn last_txid(&self, native: NativeId) -> TransactionId { self.store.last_txid(&native) }

    /// Returns the pending target frame recorded for `native`, if any.
    #[must_use]
    pub fn target_frame(&self, native: NativeId) -> Option<Rect> { self.store.get(&native)?.target }
}
