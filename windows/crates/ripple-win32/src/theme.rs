//! Poimandres color tokens from `brand/theme.rs` and shared GDI helpers for ripple's native UI
//! (the tray menu, the overview, and the settings window).
//!
//! Every color in ripple's UI comes from here rather than inline hex literals.

use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, FW_BOLD, FW_NORMAL,
    HFONT, OUT_DEFAULT_PRECIS,
};
use windows::core::w;

/// Window background (`#1a1e28`).
pub const BG: (u8, u8, u8) = (0x1a, 0x1e, 0x28);
/// Fields, wells and panels, a step darker (`#161a22`).
pub const SUNKEN: (u8, u8, u8) = (0x16, 0x1a, 0x22);
/// Hover and raised bars, a step lighter (`#292e3a`).
pub const RAISED: (u8, u8, u8) = (0x29, 0x2e, 0x3a);
/// Body text (`#a6accd`).
pub const TEXT: (u8, u8, u8) = (0xa6, 0xac, 0xcd);
/// Secondary text (`#9ca2c1`).
pub const SUBTLE: (u8, u8, u8) = (0x9c, 0xa2, 0xc1);
/// Labels and hints (`#858aa6`).
pub const DIM: (u8, u8, u8) = (0x85, 0x8a, 0xa6);
/// Frames, switch borders, the `[ ]` of an unset toggle (`#5c6175`).
pub const EDGE: (u8, u8, u8) = (0x5c, 0x61, 0x75);
/// Box borders at rest, rules. Lines only, never text (`#414555`).
pub const LINE: (u8, u8, u8) = (0x41, 0x45, 0x55);
/// Table rules and empty tracks. Lines only (`#2d323f`).
pub const FAINT: (u8, u8, u8) = (0x2d, 0x32, 0x3f);
/// The project's name, headings, primary accent (`#5de4c7`).
pub const TITLE: (u8, u8, u8) = (0x5d, 0xe4, 0xc7);
/// The letter in `[r]`, chosen tab, secondary accent (`#e5a9ae`).
pub const MARK: (u8, u8, u8) = (0xe5, 0xa9, 0xae);
/// Links, focus rings, hover borders (`#add7ff`).
pub const THIRD: (u8, u8, u8) = (0xad, 0xd7, 0xff);
/// Changed but not saved, chosen segment (`#fffac2`).
pub const CHANGED: (u8, u8, u8) = (0xff, 0xfa, 0xc2);
/// Errors only (`#d0679d`).
pub const ERROR: (u8, u8, u8) = (0xd0, 0x67, 0x9d);
/// Passed, `[x]` toggle (`#5de4c7`).
pub const OK: (u8, u8, u8) = (0x5d, 0xe4, 0xc7);
/// Warning (`#fffac2`).
pub const WARN: (u8, u8, u8) = (0xff, 0xfa, 0xc2);

/// Section accent palette from `brand/theme.rs` (one per section).
pub const ACCENTS: [(u8, u8, u8); 6] = [
    TITLE,              // green / aqua
    THIRD,              // cyan
    MARK,               // rose / orange
    CHANGED,            // yellow
    (0x89, 0xdd, 0xff), // blue
    (0xfc, 0xc5, 0xe9), // magenta
];

/// Converts an RGB tuple to a Win32 `COLORREF` (`0x00BBGGRR`).
#[must_use]
pub fn colorref((red, green, blue): (u8, u8, u8)) -> COLORREF {
    COLORREF(u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16))
}

/// Converts an RGB tuple to opaque BGRA bytes for 32-bit DIBs and icons.
#[must_use]
pub const fn bgra((red, green, blue): (u8, u8, u8)) -> [u8; 4] { [blue, green, red, 0xff] }

/// Creates a JetBrains Mono GDI font at `pixel_height` (falling back gracefully to system
/// monospace when JetBrains Mono is not installed).
#[must_use]
pub fn mono_font(pixel_height: i32, bold: bool) -> HFONT {
    let weight = if bold { FW_BOLD.0 } else { FW_NORMAL.0 };
    let weight = i32::try_from(weight).unwrap_or(400);
    // SAFETY: all parameters are plain values and the face name is a static wide string.
    unsafe {
        CreateFontW(
            -pixel_height.max(8),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("JetBrains Mono"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_packs_rgb_in_windows_order() {
        assert_eq!(colorref(BG).0, 0x0028_1e1a);
        assert_eq!(colorref(TITLE).0, 0x00c7_e45d);
        assert_eq!(bgra(TITLE), [0xc7, 0xe4, 0x5d, 0xff]);
    }
}
