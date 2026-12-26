//! File access for clients that opt in. Call these functions on a worker thread.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::{PRESETS, Theme};

/// Active filename in the user's shared theme directory.
pub const FILE: &str = "theme.json";

/// Shared directory, with a process-local override for isolated desktop sessions.
pub fn directory() -> Option<PathBuf> {
    std::env::var_os("MOONTOURIST_THEME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".config/moontourist")))
}

/// Missing files select the application's standalone palette.
///
/// # Errors
///
/// Returns a diagnostic for I/O errors and invalid palettes. Keep the previous good
/// snapshot until this function succeeds again.
pub fn load(dir: &Path) -> Result<Option<(String, Theme)>> {
    let path = dir.join(FILE);
    match fs::read_to_string(&path) {
        Ok(text) => Theme::shared(&text).map(Some),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Atomically replace the selection with a validated built-in preset.
///
/// # Errors
///
/// Rejects unrecognized IDs and reports staging or replacement failures.
pub fn select(dir: &Path, id: &str) -> Result<()> {
    let preset = PRESETS
        .iter()
        .find(|p| p.id == id)
        .with_context(|| format!("unknown theme '{id}'"))?;
    Theme::shared(preset.document)?;
    fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    let path = dir.join(FILE);
    let mut next = tempfile::NamedTempFile::new_in(dir)?;
    next.write_all(preset.document.as_bytes())?;
    next.as_file().sync_all()?;
    next.persist(&path).with_context(|| format!("saving {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hundred_replacements_then_failure_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(load(root).unwrap().is_none());
        for preset in PRESETS.iter().cycle().take(100) {
            select(root, preset.id).unwrap();
            assert_eq!(
                load(root).unwrap().unwrap(),
                Theme::shared(preset.document).unwrap()
            );
        }
        let before = load(root).unwrap();
        assert!(select(root, "../bad").is_err());
        assert_eq!(load(root).unwrap(), before);
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        fs::write(root.join(FILE), "{}").unwrap();
        assert!(load(root).is_err());
        select(root, "nord").unwrap();
        assert_eq!(load(root).unwrap().unwrap().0, "nord");
    }
}
