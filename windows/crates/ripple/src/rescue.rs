//! Bringing windows back on screen. ripple parks windows on hidden workspaces just past a
//! monitor's edge; whenever it stops, and on `ripple --restore` after a crash, those windows come
//! back.

use ripple_core::geometry::{Point, Rect, Size};
use ripple_core::window::NativeId;
use ripple_win32::{monitor, window};

/// How far `point` is from `area`, zero inside it.
fn distance(point: Point, area: Rect) -> f64 {
    let max = area.max();
    let dx = (area.origin.x - point.x).max(point.x - max.x).max(0.0);
    let dy = (area.origin.y - point.y).max(point.y - max.y).max(0.0);
    dx.hypot(dy)
}

/// Where a window at `frame` should go when less than half of it is on the work areas: centered
/// on the nearest one, and no bigger than it. `None` when it's on screen enough to leave alone.
pub(crate) fn rescued(frame: Rect, work_areas: &[Rect]) -> Option<Rect> {
    let visible: f64 = work_areas.iter().map(|&area| frame.intersection(area).area()).sum();
    if visible >= frame.area() * 0.5 {
        return None;
    }
    let center = frame.mid();
    let nearest = work_areas
        .iter()
        .copied()
        .min_by(|&a, &b| distance(center, a).total_cmp(&distance(center, b)))?;
    let width = frame.size.width.min(nearest.size.width);
    let height = frame.size.height.min(nearest.size.height);
    let mid = nearest.mid();
    Some(Rect::new(
        Point::new(mid.x - width / 2.0, mid.y - height / 2.0),
        Size::new(width, height),
    ))
}

/// Brings each of `windows` that's mostly off screen back on, and returns how many moved.
pub(crate) fn rescue(windows: impl IntoIterator<Item = NativeId>) -> usize {
    let work_areas: Vec<Rect> = monitor::all().into_iter().map(|m| m.work_area).collect();
    windows
        .into_iter()
        .filter(|&native| {
            window::frame(native)
                .and_then(|frame| rescued(frame, &work_areas))
                .is_some_and(|target| window::set_frame(native, target))
        })
        .count()
}

/// `ripple --restore`: brings every app window that's mostly off screen back on. For after
/// ripple was stopped in a way that gave it no chance to, such as from Task Manager.
pub(crate) fn restore_all() -> usize {
    let windows = window::all()
        .into_iter()
        .filter(|&native| window::report(native).is_some_and(|report| report.manageable));
    rescue(windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect::new(Point::new(x, y), Size::new(width, height))
    }

    #[test]
    fn parked_windows_come_back_to_the_monitor_they_were_parked_beside() {
        let left = rect(0.0, 0.0, 3440.0, 1380.0);
        let right = rect(3440.0, 0.0, 2560.0, 1380.0);
        let screens = [left, right];
        // Parked past the left monitor's left edge, as wave parks them.
        let parked = rect(-859.0, 1379.0, 860.0, 1380.0);
        assert_eq!(rescued(parked, &screens), Some(rect(1290.0, 0.0, 860.0, 1380.0)));
        // Past the right monitor's right edge.
        let parked = rect(5999.0, 0.0, 860.0, 1380.0);
        assert_eq!(rescued(parked, &screens), Some(rect(4290.0, 0.0, 860.0, 1380.0)));
        // Bigger than the monitor: shrunk to fit.
        let huge = rect(-9000.0, 0.0, 4000.0, 2000.0);
        assert_eq!(rescued(huge, &screens), Some(left));
    }

    #[test]
    fn windows_mostly_on_screen_stay_put() {
        let screens = [rect(0.0, 0.0, 1920.0, 1080.0)];
        assert_eq!(rescued(rect(100.0, 100.0, 800.0, 600.0), &screens), None);
        assert_eq!(
            rescued(rect(1500.0, 100.0, 800.0, 600.0), &screens),
            None,
            "half on"
        );
        assert!(rescued(rect(1700.0, 100.0, 800.0, 600.0), &screens).is_some());
        assert_eq!(rescued(rect(0.0, 0.0, 10.0, 10.0), &[]), None, "no monitors");
    }
}
