//! The portable first-run protocol shared by the picker, controller and Wave.

/// The same marker is checked at package time before launching suite components.
pub const READY: &[u8] = b"fjord-ready-v1\n";

/// Signal the parent after native initialization. A temporary worker waits for
/// the one-byte commit. A failed sibling or a dead parent closes this private
/// pipe, which requests normal shutdown without targeting existing processes.
///
/// # Errors
///
/// Returns the OS error if a readiness worker cannot be created.
pub fn ready(abort: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name("fjord-start".into()).spawn(move || {
        if !exchange(std::io::stdin(), std::io::stdout()) {
            abort();
        }
    })?;
    Ok(())
}

fn exchange(mut input: impl std::io::Read, mut output: impl std::io::Write) -> bool {
    let mut commit = [0];
    output.write_all(READY).is_ok()
        && output.flush().is_ok()
        && input.read_exact(&mut commit).is_ok()
        && commit == [1]
}

#[cfg(feature = "watch")]
pub(crate) fn probe() -> bool { exchange(std::io::stdin(), std::io::stdout()) }

/// Physical keys that can be captured without swallowing a Windows modifier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Hyper {
    /// Disable Caps Lock toggling.
    #[default]
    CapsLock,
    /// Take over the application menu key.
    Menu,
    /// Take over Scroll Lock.
    ScrollLock,
    /// A dedicated function key on programmable keyboards.
    F13,
}

impl Hyper {
    /// Display order in setup.
    pub const ALL: [Self; 4] = [Self::CapsLock, Self::Menu, Self::ScrollLock, Self::F13];

    /// Stable value in the v1 profile and command line.
    pub const fn id(self) -> &'static str {
        match self {
            Self::CapsLock => "caps-lock",
            Self::Menu => "menu",
            Self::ScrollLock => "scroll-lock",
            Self::F13 => "f13",
        }
    }

    /// Visible key name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::CapsLock => "Caps Lock",
            Self::Menu => "Menu",
            Self::ScrollLock => "Scroll Lock",
            Self::F13 => "F13",
        }
    }

    /// Reject unknown values instead of disabling an unexpected key.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.id() == value)
    }
}

/// Checked conversion between one-based visible workspace labels (`1..=MAX_WORKSPACES`) and
/// zero-based Wave protocol indices (`0..MAX_WORKSPACES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceSlot(u8);

impl WorkspaceSlot {
    /// Highest one-based workspace label supported across keyboard bindings and the bar.
    pub const MAX: u8 = 9;

    /// Construct from a one-based user-facing label (`1..=9`).
    pub const fn from_label(label: u8) -> Option<Self> {
        if label >= 1 && label <= Self::MAX {
            Some(Self(label - 1))
        } else {
            None
        }
    }

    /// Construct from a zero-based Wave protocol index (`0..=8`).
    pub fn from_protocol_index(index: usize) -> Option<Self> {
        if index < usize::from(Self::MAX) {
            u8::try_from(index).ok().map(Self)
        } else {
            None
        }
    }

    /// One-based label shown in Yamato, Jolt and shortcut references (`1..=9`).
    pub const fn label(self) -> u8 { self.0 + 1 }

    /// Zero-based index expected by Wave IPC commands (`0..=8`).
    pub fn protocol_index(self) -> usize { usize::from(self.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_requires_positive_commit_and_aborts_on_eof() {
        for (input, ok) in [(vec![], false), (vec![0], false), (vec![1], true)] {
            let mut reply = Vec::new();
            assert_eq!(exchange(input.as_slice(), &mut reply), ok);
            assert_eq!(reply, READY);
        }
    }

    #[test]
    fn only_supported_keys_round_trip() {
        for key in Hyper::ALL {
            assert_eq!(Hyper::parse(key.id()), Some(key));
        }
        assert_eq!(Hyper::parse("ctrl"), None);
        assert_eq!(Hyper::default().id(), "caps-lock");
    }

    #[test]
    fn workspace_slots_prevent_off_by_one_conversions() {
        assert_eq!(WorkspaceSlot::from_label(0), None);
        assert_eq!(WorkspaceSlot::from_label(10), None);
        assert_eq!(WorkspaceSlot::from_protocol_index(9), None);
        for label in 1..=WorkspaceSlot::MAX {
            let slot = WorkspaceSlot::from_label(label).unwrap();
            assert_eq!(slot.label(), label);
            assert_eq!(slot.protocol_index(), usize::from(label - 1));
            assert_eq!(
                WorkspaceSlot::from_protocol_index(slot.protocol_index()),
                Some(slot)
            );
        }
    }
}
