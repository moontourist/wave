//! Native parent-directory notifications for atomic replacements. Callbacks carry
//! no file data. A single worker validates a whole palette before waking the UI.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::{RgbTheme, Theme, selection};

/// Subscribe to file create, replace, change and delete events. Retain the returned guard.
/// Clients that already have a worker can use this without adding a second file reader.
///
/// # Errors
///
/// The directory cannot be created or the native subscription failed.
pub fn observe(dir: &Path, signal: impl Fn() + Send + 'static) -> Result<RecommendedWatcher> {
    std::fs::create_dir_all(dir)?;
    let mut watcher =
        notify::recommended_watcher(move |result: notify::Result<notify::Event>| match result {
            Ok(event)
                if !matches!(event.kind, EventKind::Access(_))
                    && (event.need_rescan()
                        || event.paths.is_empty()
                        || event.paths.iter().any(|p| {
                            p.file_name()
                                .is_some_and(|name| name.eq_ignore_ascii_case(selection::FILE))
                        })) =>
            {
                signal();
            }
            Err(error) => {
                tracing::warn!(%error, "theme watcher failed");
                signal();
            }
            _ => {}
        })?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

/// A deletion explicitly restores standalone colors.
pub type Snapshot = Option<(String, Theme)>;

type Pending = Arc<Mutex<Option<(Snapshot, Instant)>>>;

/// One bounded slot per UI loop. Dropping this handle stops its worker.
#[derive(Debug)]
pub struct Updates {
    pending: Pending,
    stop: Arc<AtomicBool>,
    signal: mpsc::SyncSender<()>,
}

impl Drop for Updates {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.signal.try_send(());
    }
}

impl Updates {
    /// Start a reader. The callback should only post a message to the UI loop.
    /// Unavailable shared storage must never prevent an app from opening.
    pub fn start(wake: impl Fn() + Send + 'static) -> Option<Self> {
        let dir = selection::directory()?;
        Self::at(dir, wake)
            .map_err(|error| {
                tracing::warn!(%error, "shared themes unavailable");
            })
            .ok()
    }

    /// Watch an explicit directory. Reads, parsing and logging run off the UI thread.
    ///
    /// # Errors
    ///
    /// The worker could not start.
    pub fn at(dir: PathBuf, wake: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let (signal, events) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let updates = Self {
            pending: Arc::clone(&pending),
            stop: Arc::clone(&stop),
            signal: signal.clone(),
        };
        std::thread::Builder::new().name("desktop-palette".into()).spawn(move || {
            let mut last = None;
            let mut watcher = None;
            let mut last_error = None;
            while !stop.load(Ordering::Acquire) {
                if watcher.is_none() {
                    let send = signal.clone();
                    watcher = observe(&dir, move || {
                        let _ = send.try_send(());
                    })
                    .ok();
                }
                match selection::load(&dir) {
                    Ok(snapshot) => {
                        last_error = None;
                        if snapshot != last {
                            last.clone_from(&snapshot);
                            let stamp = std::fs::metadata(dir.join(selection::FILE))
                                .and_then(|file| file.modified())
                                .ok();
                            let start = crate::transition::epoch(stamp);
                            let notify = pending
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .replace((snapshot, start))
                                .is_none();
                            if notify && !stop.load(Ordering::Acquire) {
                                wake();
                            }
                        }
                    }
                    Err(error) => {
                        let message = format!("{error:#}");
                        if last_error.as_ref() != Some(&message) {
                            tracing::warn!(%message, "keeping the previous palette");
                            last_error = Some(message);
                        }
                    }
                }
                let delay = if watcher.is_some() {
                    Duration::from_secs(30)
                } else {
                    Duration::from_secs(1)
                };
                match events.recv_timeout(delay) {
                    Ok(()) => {}
                    Err(RecvTimeoutError::Timeout) => {
                        if !dir.is_dir() {
                            watcher = None;
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })?;
        Ok(updates)
    }

    /// Take the newest validated change. No lock is held during I/O or rendering.
    pub fn take(&self) -> Option<Snapshot> { self.take_timed().map(|(snapshot, _)| snapshot) }

    /// Include the shared start time for animated consumers.
    pub fn take_timed(&self) -> Option<(Snapshot, Instant)> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }
}

/// Exercise a release binary's reader with the suite's temporary profile. No windows,
/// hotkeys, config writes or singleton locks. One response for every distinct snapshot.
/// The caller preloads a valid file and specifies a finite number of replies.
///
/// # Errors
///
/// Missing test directory, invalid count, timeout, output failure or rejected palette.
pub fn probe(count: usize, apply: impl Fn(&Updates) -> Option<RgbTheme>) -> Result<()> {
    if count == 0 && std::env::var_os("FJORD_TEST_BOOT").is_some() {
        anyhow::ensure!(crate::session::probe(), "startup aborted");
        return Ok(());
    }
    let dir = std::env::var_os("MOONTOURIST_THEME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("missing theme probe directory"))?;
    anyhow::ensure!(
        dir.is_dir() && (1..=10000).contains(&count),
        "bad probe arguments"
    );
    let (send, receive) = mpsc::sync_channel(1);
    let updates = Updates::at(dir, move || {
        let _ = send.try_send(());
    })?;
    let mut out = std::io::stdout().lock();
    for _ in 0..count {
        receive.recv_timeout(Duration::from_secs(10))?;
        let palette = apply(&updates).ok_or_else(|| anyhow::anyhow!("cannot apply palette"))?;
        for (red, green, blue) in [
            palette.bg,
            palette.text,
            palette.title,
            palette.mark,
            palette.third,
        ] {
            write!(out, "{red:02x}{green:02x}{blue:02x}")?;
        }
        writeln!(out)?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_replacements_bad_writes_and_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        selection::select(root, "nord").unwrap();
        let (send, recv) = mpsc::channel();
        let updates = Updates::at(root.to_owned(), move || {
            let _ = send.send(());
        })
        .unwrap();
        let next = || {
            recv.recv_timeout(Duration::from_secs(4)).unwrap();
            updates.take().unwrap().map(|(id, _)| id)
        };
        assert_eq!(next().as_deref(), Some("nord"));
        std::fs::write(root.join(selection::FILE), "{}").unwrap();
        assert!(recv.recv_timeout(Duration::from_millis(120)).is_err());
        selection::select(root, "catppuccin-latte").unwrap();
        assert_eq!(next().as_deref(), Some("catppuccin-latte"));
        std::fs::remove_file(root.join(selection::FILE)).unwrap();
        assert_eq!(next(), None);
        selection::select(root, "gruvbox").unwrap();
        assert_eq!(next().as_deref(), Some("gruvbox"));
    }
}
