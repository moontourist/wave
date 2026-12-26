//! Shared spacing, corner radii and focus cues for Yamato, Jolt and Wave (F5).
//!
//! Values are in logical pixels at 100% display scale (96 DPI). Consumers scale by the
//! active display factor without changing token proportions.

/// Compact spacing unit used between icon and label elements.
pub const SPACE_XS: u16 = 4;
/// Standard inline gap between sibling controls and badges.
pub const SPACE_SM: u16 = 8;
/// Default padding inside list rows, cards and compact popups.
pub const SPACE_MD: u16 = 12;
/// Outer container margin for panels, dialogs and setup steps.
pub const SPACE_LG: u16 = 16;
/// Section gap separating primary workflow groups.
pub const SPACE_XL: u16 = 24;

/// Corner radius for pills, keycaps and workspace chips.
pub const RADIUS_SM: u16 = 6;
/// Corner radius for list selections, buttons and input boxes.
pub const RADIUS_MD: u16 = 8;
/// Corner radius for floating surfaces, popups, launcher and setup cards.
pub const RADIUS_LG: u16 = 12;

/// Hairline border width for resting frames and dividers.
pub const BORDER_REST: u16 = 1;
/// Active focus ring and focused window outline width.
pub const BORDER_FOCUS: u16 = 2;

/// Default height of the reserved top bar at 100% scale.
pub const BAR_HEIGHT: u16 = 32;
/// Minimum interactive hit target height for list rows and buttons.
pub const ROW_HEIGHT: u16 = 34;

/// Scale a logical pixel metric by a Windows DPI percentage (for example `100`, `125`, `150`, `200`).
/// Always rounds to the nearest whole pixel and preserves at least `1` px for non-zero tokens.
pub fn scale_percent(logical: u16, dpi_percent: u16) -> u16 {
    if logical == 0 || dpi_percent == 0 {
        return 0;
    }
    let scaled = (u32::from(logical) * u32::from(dpi_percent) + 50) / 100;
    if scaled == 0 {
        1
    } else {
        u16::try_from(scaled).unwrap_or(u16::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spacing_and_radii_are_strictly_monotonic() {
        const {
            assert!(SPACE_XS < SPACE_SM);
            assert!(SPACE_SM < SPACE_MD);
            assert!(SPACE_MD < SPACE_LG);
            assert!(SPACE_LG < SPACE_XL);
            assert!(RADIUS_SM < RADIUS_MD);
            assert!(RADIUS_MD < RADIUS_LG);
            assert!(BORDER_REST < BORDER_FOCUS);
        }
    }

    #[test]
    fn dpi_scaling_covers_standard_windows_factors() {
        assert_eq!(scale_percent(BAR_HEIGHT, 100), 32);
        assert_eq!(scale_percent(BAR_HEIGHT, 125), 40);
        assert_eq!(scale_percent(BAR_HEIGHT, 150), 48);
        assert_eq!(scale_percent(BAR_HEIGHT, 200), 64);
        assert_eq!(scale_percent(BORDER_REST, 100), 1);
        assert_eq!(scale_percent(BORDER_REST, 125), 1);
        assert_eq!(scale_percent(BORDER_REST, 150), 2);
        assert_eq!(scale_percent(BORDER_REST, 200), 2);
        assert_eq!(scale_percent(0, 150), 0);
    }
}
