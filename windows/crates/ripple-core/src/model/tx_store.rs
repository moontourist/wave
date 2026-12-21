//! Per-window transaction identifiers and pending target frame cache.

use std::sync::Arc;

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use serde::{Deserialize, Serialize};

use crate::geometry::Rect;
use crate::window::NativeId;

/// A per-window counter that tracks the last time the reactor asked to move or resize the
/// window, so it can tell its own moves from the user's.
#[derive(Default, Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransactionId(u32);

impl TransactionId {
    /// The id after this one.
    #[must_use]
    pub fn next(self) -> Self { Self(self.0.wrapping_add(1)) }
}

/// Recorded transaction identifier and optional in-flight target frame for one window.
#[derive(Clone, Copy, Debug, Default)]
pub struct TxRecord {
    /// Last transaction identifier issued for the window.
    pub txid: TransactionId,
    /// Pending target frame written by that transaction, if still in flight.
    pub target: Option<Rect>,
}

/// Thread-safe cache mapping native window IDs to their last known transaction.
#[derive(Clone, Default, Debug)]
pub struct WindowTxStore(Arc<DashMap<NativeId, TxRecord>>);

impl WindowTxStore {
    /// Creates an empty transaction store.
    #[must_use]
    pub fn new() -> Self { Self::default() }

    /// Stores `txid` and `target` as the latest pending transaction for `id`.
    pub fn insert(&self, id: NativeId, txid: TransactionId, target: Rect) {
        match self.0.entry(id) {
            Entry::Occupied(mut entry) => {
                *entry.get_mut() = TxRecord { txid, target: Some(target) }
            }
            Entry::Vacant(entry) => {
                entry.insert(TxRecord { txid, target: Some(target) });
            }
        }
    }

    /// Returns the stored transaction record for `id`, if present.
    #[must_use]
    pub fn get(&self, id: &NativeId) -> Option<TxRecord> { self.0.get(id).map(|entry| *entry) }

    /// Removes all transaction state for `id`.
    pub fn remove(&self, id: &NativeId) { self.0.remove(id); }

    /// Clears the pending target frame for `id` while keeping its last [`TransactionId`].
    pub fn clear_target(&self, id: &NativeId) {
        if let Some(mut record) = self.0.get_mut(id) {
            record.target = None;
        }
    }

    /// Clears the pending target only if `txid` still matches the window's latest transaction.
    pub fn clear_target_if_current(&self, id: &NativeId, txid: TransactionId) {
        if let Some(mut record) = self.0.get_mut(id)
            && record.txid == txid
        {
            record.target = None;
        }
    }

    /// Advances and returns the next [`TransactionId`] for `id`, clearing any pending target.
    #[must_use]
    pub fn next_txid(&self, id: NativeId) -> TransactionId { self.advance(id, None) }

    fn advance(&self, id: NativeId, target: Option<Rect>) -> TransactionId {
        let mut record = self.0.entry(id).or_default();
        record.txid = record.txid.next();
        record.target = target;
        record.txid
    }

    /// Records `txid` as the latest transaction for `id` with no pending target.
    pub fn set_last_txid(&self, id: NativeId, txid: TransactionId) {
        match self.0.entry(id) {
            Entry::Occupied(mut entry) => {
                let record = entry.get_mut();
                record.txid = txid;
                record.target = None;
            }
            Entry::Vacant(entry) => {
                entry.insert(TxRecord { txid, target: None });
            }
        }
    }

    /// Returns the latest [`TransactionId`] recorded for `id`, or the default if none.
    #[must_use]
    pub fn last_txid(&self, id: &NativeId) -> TransactionId {
        self.get(id).map_or_default(|record| record.txid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Point, Rect, Size};

    #[test]
    fn clear_target_keeps_last_txid_and_fences_retired_presentations() {
        let store = WindowTxStore::new();
        let wsid = NativeId::new(1);
        let target = Rect::new(Point::new(10.0, 20.0), Size::new(30.0, 40.0));
        let txid = store.next_txid(wsid);
        store.insert(wsid, txid, target);
        assert_eq!(txid, TransactionId::default().next());
        assert_eq!(store.get(&wsid).unwrap().target, Some(target));

        store.clear_target(&wsid);

        let record = store.get(&wsid).expect("tx record should exist");
        assert_eq!(record.txid, txid);
        assert_eq!(record.target, None);

        let newer = store.next_txid(wsid);
        store.insert(wsid, newer, target);
        store.clear_target_if_current(&wsid, txid);
        assert_eq!(
            store.get(&wsid).unwrap().target,
            Some(target),
            "late retirement must preserve the new target"
        );
        store.clear_target_if_current(&wsid, newer);
        assert_eq!(store.get(&wsid).unwrap().target, None);
        assert_eq!(store.last_txid(&wsid), newer);
    }

    #[test]
    fn next_txid_advances_after_clearing_target() {
        let store = WindowTxStore::new();
        let wsid = NativeId::new(2);

        let txid_1 = store.next_txid(wsid);
        let target = Rect::new(Point::new(1.0, 2.0), Size::new(3.0, 4.0));
        store.insert(wsid, txid_1, target);
        store.clear_target(&wsid);

        let txid_2 = store.next_txid(wsid);
        assert_eq!(txid_2, txid_1.next());
    }

    #[test]
    fn set_last_txid_clears_any_stale_target() {
        let store = WindowTxStore::new();
        let wsid = NativeId::new(3);
        let txid_1 = store.next_txid(wsid);
        let target = Rect::new(Point::new(5.0, 6.0), Size::new(7.0, 8.0));
        store.insert(wsid, txid_1, target);

        let txid_2 = txid_1.next();
        store.set_last_txid(wsid, txid_2);

        let record = store.get(&wsid).expect("tx record should exist");
        assert_eq!(record.txid, txid_2);
        assert_eq!(record.target, None);
    }
}
