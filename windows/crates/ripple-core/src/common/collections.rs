//! Fast non-cryptographic hash collections and B-tree helpers keyed by window ID.

pub use std::collections::{BTreeMap, BTreeSet, hash_map};
use std::num::NonZeroU32;

// We don't need or want the random state of the default std collections.
// We also don't need cryptographic hashing, and these are faster.
pub use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};

use crate::window::{Pid, WindowId};

/// Extension methods for B-tree collections keyed by [`WindowId`].
pub trait BTreeExt {
    /// Removes and returns all entries belonging to process `pid`.
    #[must_use]
    fn remove_all_for_pid(&mut self, pid: Pid) -> Self;
}

// There's no stable way to remove a range, so split twice and put the far side back.

/// The first id a window of `pid` can have, and the first of the next process.
fn pid_bounds(pid: Pid) -> (WindowId, Option<WindowId>) {
    let first = |pid| WindowId { pid, idx: NonZeroU32::MIN };
    (first(pid), pid.checked_add(1).map(first))
}

impl BTreeExt for BTreeSet<WindowId> {
    fn remove_all_for_pid(&mut self, pid: Pid) -> Self {
        let (start, end) = pid_bounds(pid);
        let mut split = self.split_off(&start);
        if let Some(end) = end {
            self.extend(split.split_off(&end));
        }
        split
    }
}

impl<V> BTreeExt for BTreeMap<WindowId, V> {
    fn remove_all_for_pid(&mut self, pid: Pid) -> Self {
        let (start, end) = pid_bounds(pid);
        let mut split = self.split_off(&start);
        if let Some(end) = end {
            self.extend(split.split_off(&end));
        }
        split
    }
}
