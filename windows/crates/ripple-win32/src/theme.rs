//! Native colors with a poimandres fallback and shared GDI helpers.
//! (the tray menu, the overview, and the settings window).
//!
//! Every color in ripple's UI comes from here rather than inline hex literals.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::Instant;

use moontourist_theme::transition::Transition;
pub use moontourist_theme::watch::Updates;
use moontourist_theme::{RgbTheme, Theme};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, FW_BOLD, FW_NORMAL,
    HFONT, OUT_DEFAULT_PRECIS,
};
use windows::core::w;

fn standalone() -> RgbTheme {
    static DEFAULT: OnceLock<RgbTheme> = OnceLock::new();
    *DEFAULT.get_or_init(|| {
        let source = include_str!("../../../themes/poimandres.json");
        let palette = Theme::shared(source).map_or_default(|(_, theme)| theme);
        RgbTheme::from(&palette)
    })
}

thread_local! {
    // Installed only between UI messages. Paint callbacks never parse or lock a file.
    static COLORS: Cell<RgbTheme> = Cell::new(standalone());
    static MOTION: Cell<Option<Transition>> = const { Cell::new(None) };
}

/// Snapshot for this UI thread.
pub(crate) fn colors() -> RgbTheme { COLORS.get() }

/// Install a validated replacement, or restore the app's own colors on deletion.
pub fn refresh(updates: &Updates) -> bool { change(updates, false) }

/// Retarget only on an actual update. The controller probe stays immediate.
pub fn change(updates: &Updates, animate: bool) -> bool {
    let Some((snapshot, start)) = updates.take_timed() else {
        return false;
    };
    let next = snapshot.as_ref().map_or_else(standalone, |(_, theme)| RgbTheme::from(theme));
    let old = COLORS.replace(next);
    MOTION.set(
        if animate && start.elapsed() < moontourist_theme::transition::DURATION {
            Transition::new(old, next, start)
        } else {
            None
        },
    );
    old != next
}

/// Whether the frame clock still owes the renderer a color update.
pub fn moving() -> bool { MOTION.get().is_some() }

/// Advance one frame without touching the layout engine or file watcher.
pub fn step(now: Instant) {
    if let Some(motion) = MOTION.get() {
        let (frame, more) = motion.frame(now);
        COLORS.set(frame);
        if !more {
            MOTION.set(None);
        }
    }
}

/// Settle immediately if the manager cannot start the frame clock.
pub fn finish() { step(Instant::now() + moontourist_theme::transition::DURATION); }

/// Check Windows' animation preference once per selection.
pub fn motion_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut enabled = windows::core::BOOL::default();
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to the live output value.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && enabled.as_bool()
}

/// Accent for borders explicitly configured to follow the desktop.
pub fn accent() -> (u8, u8, u8) { colors().title }

/// Run the finite suite compatibility check without starting the desktop manager.
pub fn probe(count: usize) -> bool {
    moontourist_theme::watch::probe(count, |updates| {
        refresh(updates);
        Some(colors())
    })
    .is_ok()
}

pub(crate) fn accents() -> [(u8, u8, u8); 6] {
    let c = colors();
    [c.title, c.third, c.mark, c.changed, c.blue, c.magenta]
}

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
        assert_eq!(colorref(colors().bg).0, 0x0028_1e1a);
        assert_eq!(colorref(colors().title).0, 0x00c7_e45d);
        assert_eq!(bgra(colors().title), [0xc7, 0xe4, 0x5d, 0xff]);
    }
}
