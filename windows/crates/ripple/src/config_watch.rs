//! Watching the config file, so saving it reloads ripple, as wave does.
//!
//! A thread checks the file's modified time and size twice a second. Editors often save in
//! steps, truncating and then writing, so a change counts once the file has held still for one
//! check; a half-written file is never read.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ripple_win32::events::Signaller;

/// The signal code for "the config file changed".
pub(crate) const CONFIG_CHANGED: u32 = 1;

/// How often the file is checked.
const POLL: Duration = Duration::from_millis(500);

/// What a check sees: the file's modified time and size, or nothing when it's missing.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// Decides, check by check, when a change has settled.
#[derive(Debug)]
struct Settle {
    last: Stamp,
    pending: bool,
}

impl Settle {
    fn new(first: Stamp) -> Self { Self { last: first, pending: false } }

    /// Takes one check's stamp; returns whether a change just settled.
    fn observe(&mut self, now: Stamp) -> bool {
        if now != self.last {
            self.last = now;
            self.pending = true;
            return false;
        }
        std::mem::take(&mut self.pending)
    }
}

/// Watches `path` on a thread of its own, signalling [`CONFIG_CHANGED`] after each settled
/// change, until the loop it signals has ended.
pub(crate) fn watch(path: PathBuf, signaller: Signaller) {
    let spawned = std::thread::Builder::new().name("ripple-config".to_owned()).spawn(move || {
        let mut settle = Settle::new(stamp(&path));
        loop {
            std::thread::sleep(POLL);
            if settle.observe(stamp(&path)) && !signaller.signal(CONFIG_CHANGED) {
                return;
            }
        }
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "saving the config won't reload it; reload_config still will");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_counts_once_the_file_holds_still() {
        let at = |seconds: u64, size: u64| {
            Some((SystemTime::UNIX_EPOCH + Duration::from_secs(seconds), size))
        };
        let mut settle = Settle::new(at(1, 100));
        assert!(!settle.observe(at(1, 100)), "nothing changed");
        assert!(!settle.observe(at(2, 0)), "truncated, mid-save");
        assert!(!settle.observe(at(2, 120)), "written");
        assert!(settle.observe(at(2, 120)), "held still");
        assert!(!settle.observe(at(2, 120)), "only once");
        assert!(!settle.observe(None), "deleted");
        assert!(settle.observe(None), "deleting is a change too");
    }
}
