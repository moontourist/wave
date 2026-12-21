//! Displays, and the space each one shows.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::common::config::HorizontalMouseWarp;
use crate::geometry::{Point, Rect};

/// A space: the set of workspaces one display shows. Windows has one per display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(transparent)]
pub struct SpaceId(u64);

impl SpaceId {
    /// The space numbered `id`.
    pub const fn new(id: u64) -> Self { Self(id) }

    /// The space's number.
    pub const fn get(self) -> u64 { self.0 }
}

impl From<SpaceId> for u64 {
    fn from(id: SpaceId) -> Self { id.0 }
}

impl fmt::Display for SpaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(f) }
}

/// A display, by the number the platform gives it while it's connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ScreenId(u32);

impl ScreenId {
    /// The display numbered `id`.
    pub const fn new(id: u32) -> Self { Self(id) }

    /// The display's number.
    pub const fn get(self) -> u32 { self.0 }
}

/// A connected display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenInfo {
    /// Its number while it's connected.
    pub id: ScreenId,
    /// The area windows may use: the display without the taskbar.
    pub frame: Rect,
    /// Physical pixels per logical pixel: 1.0 at 96 DPI, 1.5 at 144.
    #[serde(default = "unit_scale")]
    pub scale: f64,
    /// The panel built into a laptop.
    #[serde(default)]
    pub is_builtin: bool,
    /// A name for the display that stays the same across reconnects and restarts: its device
    /// path on Windows. Empty when the platform couldn't tell.
    pub device_id: String,
    /// The display's model name, for showing to the user and for config to match.
    pub name: Option<String>,
    /// The space it shows, if it shows one ripple manages.
    pub space: Option<SpaceId>,
}

fn unit_scale() -> f64 { 1.0 }

impl ScreenInfo {
    /// The stable name, or `None` when it's unknown.
    pub fn device_id_opt(&self) -> Option<&str> {
        (!self.device_id.is_empty()).then_some(self.device_id.as_str())
    }

    /// The stable name as an owned string, or `None` when it's unknown.
    pub fn device_id_owned(&self) -> Option<String> { self.device_id_opt().map(str::to_owned) }
}

/// Picks the display a rule asks for, trying each of its `preferences` in order.
///
/// A preference is `builtin`, a direction (`left`, `right`, `top` or `bottom`: the display
/// farthest that way), a device id, or a display's name. Only displays with a known id and a
/// managed space that pass `eligible` count. Ties go to the display that's first by direction,
/// then by device id, so the answer doesn't depend on the order displays were listed.
pub fn resolve_display_preference<'a>(
    preferences: &[String],
    screens: &'a [ScreenInfo],
    eligible: impl Fn(&ScreenInfo) -> bool,
) -> Option<&'a ScreenInfo> {
    for preference in preferences {
        let directional = matches!(preference.as_str(), "left" | "right" | "top" | "bottom");
        let matches = screens.iter().filter(|screen| {
            screen.space.is_some()
                && screen.device_id_opt().is_some()
                && eligible(screen)
                && match preference.as_str() {
                    "builtin" => screen.is_builtin,
                    "left" | "right" | "top" | "bottom" => true,
                    value => screen.device_id == value || screen.name.as_deref() == Some(value),
                }
        });
        let compare = |a: &&ScreenInfo, b: &&ScreenInfo| {
            let a_center = a.frame.mid();
            let b_center = b.frame.mid();
            let geometric = match preference.as_str() {
                "left" => a_center.x.total_cmp(&b_center.x).then(a_center.y.total_cmp(&b_center.y)),
                "right" => {
                    b_center.x.total_cmp(&a_center.x).then(a_center.y.total_cmp(&b_center.y))
                }
                "top" => a_center.y.total_cmp(&b_center.y).then(a_center.x.total_cmp(&b_center.x)),
                "bottom" => {
                    b_center.y.total_cmp(&a_center.y).then(a_center.x.total_cmp(&b_center.x))
                }
                _ => Ordering::Equal,
            };
            geometric.then(a.device_id.cmp(&b.device_id))
        };
        let mut count = 0;
        let target = matches.inspect(|_| count += 1).min_by(compare);
        if target.is_some() {
            if count > 1 && !directional && preference != "builtin" {
                warn!(
                    preference,
                    "Workspace rule display is ambiguous; use its device id"
                );
            }
            return target;
        }
    }
    None
}

/// Margin inside a display's edge after a horizontal warp, preventing immediate bounce-back.
const WARP_INSET: f64 = 4.0;
/// Distance from a display's left or right edge that triggers a stacked-display warp.
const WARP_EDGE: f64 = 1.0;

/// Treats vertically stacked displays as a horizontal pointer chain.
///
/// When `cursor` reaches the left or right outer edge of its display (with no side-by-side
/// display touching that edge), returns the warped position on the opposite edge of the
/// previous or next display in `mode`'s order, preserving relative vertical position.
#[must_use]
pub fn warp_horizontal_cursor(
    cursor: Point,
    displays: &[Rect],
    mode: HorizontalMouseWarp,
) -> Option<Point> {
    if displays.len() < 2 {
        return None;
    }
    let current_idx = displays.iter().position(|rect| {
        cursor.x >= rect.origin.x
            && cursor.x <= rect.max().x
            && cursor.y >= rect.origin.y
            && cursor.y <= rect.max().y
    })?;
    let current = *displays.get(current_idx)?;
    if current.size.height <= 0.0 || current.size.width <= 0.0 {
        return None;
    }
    let at_left = cursor.x <= current.origin.x + WARP_EDGE;
    let at_right = cursor.x >= current.max().x - WARP_EDGE;
    if !at_left && !at_right {
        return None;
    }
    // Never intercept normal side-by-side monitor crossings.
    let has_horizontal_neighbor = displays.iter().enumerate().any(|(idx, other)| {
        if idx == current_idx {
            return false;
        }
        let y_overlaps = cursor.y >= other.origin.y && cursor.y <= other.max().y;
        if !y_overlaps {
            return false;
        }
        if at_left {
            (other.max().x - current.origin.x).abs() <= 4.0
        } else {
            (other.origin.x - current.max().x).abs() <= 4.0
        }
    });
    if has_horizontal_neighbor {
        return None;
    }
    let mut order: Vec<usize> = (0..displays.len()).collect();
    order.sort_by(|&a, &b| {
        let ya = displays.get(a).map_or(0.0, |r| r.mid().y);
        let yb = displays.get(b).map_or(0.0, |r| r.mid().y);
        match mode {
            HorizontalMouseWarp::TopToBottom => ya.total_cmp(&yb),
            HorizontalMouseWarp::BottomToTop => yb.total_cmp(&ya),
        }
    });
    let pos = order.iter().position(|&idx| idx == current_idx)?;
    let target_pos = if at_left {
        pos.checked_sub(1)?
    } else {
        let next = pos + 1;
        (next < order.len()).then_some(next)?
    };
    let target = *displays.get(*order.get(target_pos)?)?;
    let ratio = ((cursor.y - current.origin.y) / current.size.height).clamp(0.0, 1.0);
    let target_x = if at_left {
        (target.max().x - WARP_INSET).max(target.origin.x)
    } else {
        (target.origin.x + WARP_INSET).min(target.max().x)
    };
    let target_y = target.origin.y + ratio * target.size.height;
    Some(Point::new(target_x, target_y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Point, Size};

    #[test]
    fn space_id_prints_and_converts_as_its_number() {
        assert_eq!(SpaceId::new(42).to_string(), "42");
        assert_eq!(u64::from(SpaceId::new(42)), 42);
        assert_eq!(ScreenId::new(3).get(), 3);
    }

    #[test]
    fn device_id_is_none_when_unknown() {
        let mut screen = ScreenInfo {
            id: ScreenId::new(1),
            frame: Rect::ZERO,
            scale: 1.,
            is_builtin: false,
            device_id: String::new(),
            name: None,
            space: None,
        };
        assert_eq!(screen.device_id_opt(), None);
        assert_eq!(screen.device_id_owned(), None);
        screen.device_id = r"\\?\DISPLAY#GSM5B7F".into();
        assert_eq!(screen.device_id_opt(), Some(r"\\?\DISPLAY#GSM5B7F"));
    }

    #[test]
    fn ordered_preferences_resolve_identity_geometry_and_eligibility_deterministically() {
        let make = |id: &str, x, y, builtin| ScreenInfo {
            id: ScreenId::new(1),
            frame: Rect::new(Point::new(x, y), Size::new(100., 100.)),
            scale: 1.,
            is_builtin: builtin,
            device_id: id.into(),
            name: Some("Built-in".into()),
            space: Some(SpaceId::new(1)),
        };
        let mut screens = vec![
            make("c", 100., 0., false),
            make("b", 0., -100., true),
            make("a", -100., 0., false),
            make("d", -100., 0., false),
        ];
        for _ in 0..screens.len() {
            for (preferences, expected) in [
                (vec!["builtin", "right"], Some("b")),
                (vec!["missing", "right"], Some("c")),
                (vec!["left"], Some("a")),
                (vec!["right"], Some("c")),
                (vec!["top"], Some("b")),
                (vec!["bottom"], Some("a")),
                (vec!["d"], Some("d")),
                (vec!["Built-in"], Some("a")),
                (vec!["missing"], None),
            ] {
                let values = preferences.iter().map(ToString::to_string).collect::<Vec<_>>();
                assert_eq!(
                    resolve_display_preference(&values, &screens, |_| true)
                        .map(|s| s.device_id.as_str()),
                    expected,
                    "{preferences:?}"
                );
            }
            let values = vec!["builtin".into(), "right".into()];
            assert_eq!(
                resolve_display_preference(&values, &screens, |s| !s.is_builtin)
                    .unwrap()
                    .device_id,
                "c"
            );
            assert!(resolve_display_preference(&values, &screens, |_| false).is_none());
            screens.rotate_left(1);
        }
    }

    #[test]
    fn displays_without_an_id_or_a_space_are_skipped() {
        let screen = |id: &str, space| ScreenInfo {
            id: ScreenId::new(1),
            frame: Rect::ZERO,
            scale: 1.,
            is_builtin: false,
            device_id: id.into(),
            name: None,
            space,
        };
        let screens = [screen("", Some(SpaceId::new(1))), screen("e", None)];
        let values = vec!["left".to_string()];
        assert!(resolve_display_preference(&values, &screens, |_| true).is_none());
    }

    #[test]
    fn horizontal_mouse_warp_chains_stacked_displays_and_leaves_side_by_side_alone() {
        let top = Rect::new(Point::new(0.0, -1080.0), Size::new(1920.0, 1080.0));
        let bottom = Rect::new(Point::new(0.0, 0.0), Size::new(2560.0, 1440.0));
        let stacked = [top, bottom];

        // Top-to-bottom: hitting top's right edge warps to bottom's left edge at matching y ratio.
        let warped = warp_horizontal_cursor(
            Point::new(1920.0, -540.0),
            &stacked,
            HorizontalMouseWarp::TopToBottom,
        )
        .unwrap();
        assert!((warped.x - 4.0).abs() < 1e-6);
        assert!((warped.y - 720.0).abs() < 1e-6);

        // Hitting bottom's left edge warps back to top's right edge.
        let back = warp_horizontal_cursor(
            Point::new(0.0, 720.0),
            &stacked,
            HorizontalMouseWarp::TopToBottom,
        )
        .unwrap();
        assert!((back.x - 1916.0).abs() < 1e-6);
        assert!((back.y - -540.0).abs() < 1e-6);

        // Bottom-to-top reverses the chain.
        let rev = warp_horizontal_cursor(
            Point::new(2560.0, 720.0),
            &stacked,
            HorizontalMouseWarp::BottomToTop,
        )
        .unwrap();
        assert!((rev.x - 4.0).abs() < 1e-6);
        assert!((rev.y - -540.0).abs() < 1e-6);

        // Side-by-side displays touching horizontally are not intercepted.
        let left = Rect::new(Point::new(0.0, 0.0), Size::new(1920.0, 1080.0));
        let right = Rect::new(Point::new(1920.0, 0.0), Size::new(1920.0, 1080.0));
        assert!(
            warp_horizontal_cursor(
                Point::new(1920.0, 500.0),
                &[left, right],
                HorizontalMouseWarp::TopToBottom,
            )
            .is_none()
        );
    }
}
