//! Display topology and selector resolution for [`super::Reactor`].

use ripple_protocol::{Direction, DisplaySelector};

use crate::display::SpaceId;
use crate::geometry::{Point, Rect};

/// Connected display tracked by the reactor.
#[derive(Clone, Debug, PartialEq)]
pub struct ReactorDisplay {
    /// Stable display space id (preserved across disconnects/reconnects by device id).
    pub space: SpaceId,
    /// Full physical monitor rectangle, in pixels.
    pub bounds: Rect,
    /// Usable work area excluding the taskbar, in pixels.
    pub work_area: Rect,
    /// Refresh rate in hertz, or `0.0` when unknown.
    pub refresh: f64,
    /// Stable device identifier.
    pub device: String,
    /// Physical pixels per logical point.
    pub scale: f64,
    /// Whether this is the primary or built-in display.
    pub is_primary: bool,
}

/// Center point of `rect`.
#[must_use]
pub(super) fn rect_center(rect: Rect) -> Point {
    Point::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    )
}

/// Resolves `selector` to an index in `displays` relative to `active`.
#[must_use]
pub fn resolve_display(
    displays: &[ReactorDisplay],
    active: Option<SpaceId>,
    selector: &DisplaySelector,
    wrap: bool,
) -> Option<usize> {
    if displays.is_empty() {
        return None;
    }
    match selector {
        DisplaySelector::Index(index) => (*index < displays.len()).then_some(*index),
        DisplaySelector::Id(id) => {
            displays.iter().position(|display| display.device.eq_ignore_ascii_case(id))
        }
        DisplaySelector::Direction(direction) => {
            let from = active
                .and_then(|space| displays.iter().position(|display| display.space == space))
                .unwrap_or(0);
            let origin = rect_center(displays.get(from)?.work_area);
            let directional = displays
                .iter()
                .enumerate()
                .filter(|&(index, _)| index != from)
                .filter_map(|(index, display)| {
                    let pt = rect_center(display.work_area);
                    let dx = pt.x - origin.x;
                    let dy = pt.y - origin.y;
                    let (primary, cross) = match direction {
                        Direction::Left => (-dx, dy.abs()),
                        Direction::Right => (dx, dy.abs()),
                        Direction::Up => (-dy, dx.abs()),
                        Direction::Down => (dy, dx.abs()),
                    };
                    (primary > 0.0).then_some((index, primary + cross * 2.0))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(index, _)| index);
            if directional.is_some() || !wrap {
                return directional;
            }
            displays
                .iter()
                .enumerate()
                .filter(|&(index, _)| index != from)
                .max_by(|(_, a), (_, b)| {
                    let ca = rect_center(a.work_area);
                    let cb = rect_center(b.work_area);
                    let score = |pt: Point| match direction {
                        Direction::Left => pt.x,
                        Direction::Right => -pt.x,
                        Direction::Up => pt.y,
                        Direction::Down => -pt.y,
                    };
                    score(ca).total_cmp(&score(cb))
                })
                .map(|(index, _)| index)
        }
    }
}
