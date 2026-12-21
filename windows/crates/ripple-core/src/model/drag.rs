use crate::display::SpaceId;
use crate::geometry::{Point, Rect};
use crate::layout_engine::WindowDropAction;
use crate::window::WindowId;

#[derive(Debug, Clone, Copy)]
pub(crate) struct DragSceneTarget {
    pub window: WindowId,
    pub space: SpaceId,
    pub frame: Rect,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DragScene {
    /// Layout-wide semantic override. Stack layouts use Swap for every zone.
    pub action_override: Option<WindowDropAction>,
    /// Whether each source-tile edge points toward a logical tiled neighbor.
    #[expect(
        dead_code,
        reason = "populated by drop scene builder for future neighbor-aware drop hints"
    )]
    pub source_neighbors: [bool; 4],
    pub targets: Vec<DragSceneTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropZone {
    Center,
    West,
    East,
    North,
    South,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DropIntent {
    pub window: WindowId,
    #[expect(dead_code, reason = "carried on DropIntent for drop scene callers")]
    pub space: SpaceId,
    pub frame: Rect,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "carried on DropIntent for drop scene callers and tests"
        )
    )]
    pub zone: DropZone,
    pub action: WindowDropAction,
}

/// Whether `point` is inside `rect`, or within `margin` of it.
fn contains(rect: Rect, point: Point, margin: f64) -> bool {
    point.x >= rect.origin.x - margin
        && point.x <= rect.origin.x + rect.size.width + margin
        && point.y >= rect.origin.y - margin
        && point.y <= rect.origin.y + rect.size.height + margin
}

/// Which part of `frame` the pointer is over: the middle, or the edge it's nearest, each edge a
/// band `fraction` of the frame deep. `None` when it's outside.
#[must_use]
pub(crate) fn classify_zone(frame: Rect, point: Point, fraction: f64) -> Option<DropZone> {
    if frame.size.width <= 0.0 || frame.size.height <= 0.0 || !contains(frame, point, 0.0) {
        return None;
    }
    let left = (point.x - frame.origin.x) / frame.size.width;
    let right = 1.0 - left;
    let top = (point.y - frame.origin.y) / frame.size.height;
    let bottom = 1.0 - top;
    if left >= fraction && right >= fraction && top >= fraction && bottom >= fraction {
        return Some(DropZone::Center);
    }
    let mut nearest = (left, DropZone::West);
    for candidate in [
        (right, DropZone::East),
        (top, DropZone::North),
        (bottom, DropZone::South),
    ] {
        if candidate.0 < nearest.0 {
            nearest = candidate;
        }
    }
    Some(nearest.1)
}

/// What dropping on `zone` does: the middle does `center`, an edge puts the window beside the
/// target on that side.
#[must_use]
pub(crate) fn resolve_action(
    zone: DropZone,
    center: crate::common::config::MouseDropAction,
) -> WindowDropAction {
    use crate::layout_engine::Direction;
    match zone {
        DropZone::Center => center.into(),
        DropZone::West => WindowDropAction::Insert(Direction::Left),
        DropZone::East => WindowDropAction::Insert(Direction::Right),
        DropZone::North => WindowDropAction::Insert(Direction::Up),
        DropZone::South => WindowDropAction::Insert(Direction::Down),
    }
}

/// Where a window dropped at `point` goes: the target under the pointer, the zone it's in, and
/// what that does. `None` when it's over no target.
#[must_use]
pub(crate) fn hit_test(
    scene: &DragScene,
    point: Point,
    fraction: f64,
    center: crate::common::config::MouseDropAction,
) -> Option<DropIntent> {
    scene.targets.iter().find_map(|target| {
        let zone = classify_zone(target.frame, point, fraction)?;
        Some(DropIntent {
            window: target.window,
            space: target.space,
            frame: target.frame,
            zone,
            action: scene.action_override.unwrap_or_else(|| resolve_action(zone, center)),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::config::MouseDropAction;
    use crate::geometry::Size;
    use crate::layout_engine::Direction;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect::new(Point::new(x, y), Size::new(width, height))
    }

    #[test]
    fn zones_are_the_middle_or_the_nearest_edge() {
        let frame = rect(0.0, 0.0, 400.0, 200.0);
        assert_eq!(
            classify_zone(frame, Point::new(200.0, 100.0), 0.25),
            Some(DropZone::Center)
        );
        assert_eq!(
            classify_zone(frame, Point::new(10.0, 100.0), 0.25),
            Some(DropZone::West)
        );
        assert_eq!(
            classify_zone(frame, Point::new(390.0, 100.0), 0.25),
            Some(DropZone::East)
        );
        assert_eq!(
            classify_zone(frame, Point::new(200.0, 5.0), 0.25),
            Some(DropZone::North)
        );
        assert_eq!(
            classify_zone(frame, Point::new(200.0, 195.0), 0.25),
            Some(DropZone::South)
        );
        assert_eq!(classify_zone(frame, Point::new(500.0, 100.0), 0.25), None);
    }

    #[test]
    fn a_drop_hits_the_target_under_the_pointer() {
        let space = SpaceId::new(1);
        let target = |index: u32, x: f64| DragSceneTarget {
            window: WindowId::new(1, index),
            space,
            frame: rect(x, 0.0, 400.0, 400.0),
        };
        let mut scene = DragScene {
            targets: vec![target(1, 0.0), target(2, 400.0)],
            ..DragScene::default()
        };
        let hit = hit_test(&scene, Point::new(600.0, 200.0), 0.25, MouseDropAction::Swap).unwrap();
        assert_eq!(
            (hit.window, hit.zone, hit.action),
            (WindowId::new(1, 2), DropZone::Center, WindowDropAction::Swap)
        );
        let edge = hit_test(&scene, Point::new(10.0, 200.0), 0.25, MouseDropAction::Swap).unwrap();
        assert_eq!(edge.action, WindowDropAction::Insert(Direction::Left));
        // A layout that only swaps swaps from every zone.
        scene.action_override = Some(WindowDropAction::Swap);
        let edge = hit_test(&scene, Point::new(10.0, 200.0), 0.25, MouseDropAction::Stack).unwrap();
        assert_eq!(edge.action, WindowDropAction::Swap);
        assert!(hit_test(&scene, Point::new(900.0, 200.0), 0.25, MouseDropAction::Swap).is_none());
    }
}
