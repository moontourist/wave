//! Windows and the apps that own them, as the platform reports them.

use std::fmt;
use std::num::NonZeroU32;
use std::path::PathBuf;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::geometry::{Rect, Size};

/// A process id.
pub type Pid = u32;

/// The platform's own number for a window. On Windows it's the window's handle (`HWND`), which
/// only ever uses its low 32 bits, even in a 64-bit process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NativeId(pub u32);

impl NativeId {
    /// The id for the platform's number `id`.
    pub const fn new(id: u32) -> Self { Self(id) }

    /// The platform's number.
    pub const fn get(self) -> u32 { self.0 }

    /// The number, or `None` for zero, which no real window has.
    pub const fn as_nonzero(self) -> Option<NonZeroU32> { NonZeroU32::new(self.0) }
}

impl From<NativeId> for u32 {
    fn from(id: NativeId) -> Self { id.0 }
}

/// ripple's name for a window: the process that owns it, and a number unique within that
/// process. It's only valid while that process runs, and isn't kept across restarts of ripple.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId {
    /// The process that owns the window.
    pub pid: Pid,
    /// The window's number within its process.
    pub idx: NonZeroU32,
}

impl WindowId {
    /// The id of window `idx` in process `pid`, or `None` when `idx` is zero.
    pub const fn try_new(pid: Pid, idx: u32) -> Option<Self> {
        match NonZeroU32::new(idx) {
            Some(idx) => Some(Self { pid, idx }),
            None => None,
        }
    }

    /// The id of window `idx` in process `pid`, for tests that pass literal numbers.
    #[cfg(test)]
    pub(crate) fn new(pid: Pid, idx: u32) -> Self { Self::try_new(pid, idx).unwrap() }

    /// Parses the id from its `Debug` text: `WindowId { pid: 123, idx: 456 }`.
    pub fn from_debug_string(s: &str) -> Option<Self> {
        let rest = s.strip_prefix("WindowId { pid: ")?;
        let (pid, rest) = rest.split_once(", idx: ")?;
        let idx = rest.strip_suffix(" }")?;
        Self::try_new(pid.parse().ok()?, idx.parse().ok()?)
    }

    /// The id's `Debug` text, which [`Self::from_debug_string`] reads back.
    pub fn to_debug_string(self) -> String { format!("{self:?}") }
}

impl Serialize for WindowId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("WindowId", 2)?;
        s.serialize_field("pid", &self.pid)?;
        s.serialize_field("idx", &self.idx.get())?;
        s.end()
    }
}

/// Reads a [`WindowId`] written as a struct, a `(pid, idx)` pair, or its `Debug` text.
struct WindowIdVisitor;

impl<'de> Visitor<'de> for WindowIdVisitor {
    type Value = WindowId;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(
            "a WindowId struct (fields `pid` and `idx`), a (pid, idx) pair, or a debug string \
             like `WindowId { pid: 123, idx: 456 }`",
        )
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<WindowId, E> {
        WindowId::from_debug_string(v).ok_or_else(|| E::custom("invalid WindowId debug string"))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<WindowId, A::Error> {
        let pid: Pid = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(0, &self))?;
        let idx: u32 = seq.next_element()?.ok_or_else(|| de::Error::invalid_length(1, &self))?;
        WindowId::try_new(pid, idx).ok_or_else(|| de::Error::custom("idx must be non-zero"))
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<WindowId, M::Error> {
        let mut pid: Option<Pid> = None;
        let mut idx: Option<u32> = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "pid" => pid = Some(map.next_value()?),
                "idx" => idx = Some(map.next_value()?),
                // Unknown fields are skipped, so ids written by a newer ripple still read.
                _ => {
                    let _: IgnoredAny = map.next_value()?;
                }
            }
        }
        let pid = pid.ok_or_else(|| de::Error::missing_field("pid"))?;
        let idx = idx.ok_or_else(|| de::Error::missing_field("idx"))?;
        WindowId::try_new(pid, idx).ok_or_else(|| de::Error::custom("idx must be non-zero"))
    }
}

impl<'de> Deserialize<'de> for WindowId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WindowIdVisitor)
    }
}

/// The app that owns a window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    /// The executable's file name, such as `firefox.exe`: what app rules match.
    pub exe: Option<String>,
    /// The app's name as it calls itself, for showing to the user.
    pub name: Option<String>,
}

/// The window class Windows gives standard dialog boxes.
pub const DIALOG_CLASS: &str = "#32770";

/// What the platform knows about a window when ripple first sees it or rechecks it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate fact the platform reports about the window"
)]
pub struct WindowInfo {
    /// An app window rather than a tool window or a popup. Dialog boxes count; see
    /// [`WindowInfo::is_dialog`].
    pub is_standard: bool,
    /// No other window owns it.
    #[serde(default)]
    pub is_root: bool,
    /// Minimized to the taskbar.
    #[serde(default)]
    pub is_minimized: bool,
    /// The user can resize it.
    #[serde(default)]
    pub is_resizable: bool,
    /// The title bar's text.
    pub title: String,
    /// Where it is, without the invisible resize border Windows draws around it.
    pub frame: Rect,
    /// The smallest size its app allows, when known.
    #[serde(skip)]
    pub min_size: Option<Size>,
    /// The largest size its app allows, when known.
    #[serde(skip)]
    pub max_size: Option<Size>,
    /// The platform's number for it.
    pub native_id: Option<NativeId>,
    /// Its app's executable file name, such as `firefox.exe`.
    pub exe: Option<String>,
    /// Its app's executable, in full.
    pub path: Option<PathBuf>,
    /// Its window class name, such as `MozillaWindowClass`.
    pub class: Option<String>,
}

impl WindowInfo {
    /// Whether it's a standard dialog box, which ripple leaves floating unless a rule says
    /// otherwise.
    pub fn is_dialog(&self) -> bool { self.class.as_deref() == Some(DIALOG_CLASS) }
}

/// What the platform's own window list says about a window.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NativeInfo {
    /// The platform's number for the window.
    pub id: NativeId,
    /// The process that owns it.
    pub pid: Pid,
    /// Its band in the stacking order: 0 for ordinary windows, above 0 for windows kept on top.
    pub layer: i32,
    /// Where it is.
    pub frame: Rect,
    /// The smallest size its app allows.
    pub min_frame: Size,
    /// The largest size its app allows.
    pub max_frame: Size,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_id_zero_is_no_window() {
        assert_eq!(NativeId::new(0).as_nonzero(), None);
        assert_eq!(
            NativeId::new(0x0002_04a6).as_nonzero().map(NonZeroU32::get),
            Some(0x0002_04a6)
        );
        assert_eq!(u32::from(NativeId::new(7)), 7);
    }

    #[test]
    fn window_id_needs_a_nonzero_index() {
        assert_eq!(WindowId::try_new(10, 0), None);
        assert_eq!(WindowId::try_new(10, 3), Some(WindowId::new(10, 3)));
    }

    #[test]
    fn window_id_debug_text_round_trips() {
        let id = WindowId::new(123, 456);
        assert_eq!(id.to_debug_string(), "WindowId { pid: 123, idx: 456 }");
        assert_eq!(WindowId::from_debug_string(&id.to_debug_string()), Some(id));
        assert_eq!(WindowId::from_debug_string("WindowId { pid: 1, idx: 0 }"), None);
        assert_eq!(WindowId::from_debug_string("Window { pid: 1, idx: 2 }"), None);
        assert_eq!(WindowId::from_debug_string("WindowId { pid: -1, idx: 2 }"), None);
    }

    #[test]
    fn window_id_reads_every_form_wave_wrote() {
        let id = WindowId::new(5, 9);
        assert_eq!(serde_json::to_string(&id).unwrap(), r#"{"pid":5,"idx":9}"#);
        for json in [
            r#"{"pid":5,"idx":9}"#,
            r#"{"idx":9,"pid":5,"later":true}"#,
            "[5,9]",
            r#""WindowId { pid: 5, idx: 9 }""#,
        ] {
            assert_eq!(serde_json::from_str::<WindowId>(json).unwrap(), id, "{json}");
        }
        for bad in [
            r#"{"pid":5,"idx":0}"#,
            r#"{"pid":5}"#,
            "[5]",
            "[5,0]",
            r#""nonsense""#,
        ] {
            assert!(serde_json::from_str::<WindowId>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn window_info_leaves_size_limits_out_of_saved_state() {
        let info = WindowInfo {
            is_standard: true,
            is_root: true,
            is_minimized: false,
            is_resizable: true,
            title: "notes".into(),
            frame: Rect::ZERO,
            min_size: Some(Size::new(100., 100.)),
            max_size: None,
            native_id: Some(NativeId::new(42)),
            exe: Some("notepad.exe".into()),
            path: None,
            class: Some("Notepad".into()),
        };
        let back: WindowInfo =
            serde_json::from_str(&serde_json::to_string(&info).unwrap()).unwrap();
        assert_eq!(back.min_size, None);
        assert_eq!(back, WindowInfo { min_size: None, ..info });
    }
}
