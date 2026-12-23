//! Foreground confirmation and cursor handoff for the latest focus request.

use std::time::{Duration, Instant};

use ripple_core::geometry::{Point, Rect};
use ripple_core::window::NativeId;
use ripple_win32::{pointer, window};

use super::Manager;
use super::metrics::Metrics;

/// Covers the default 220 ms spring and 80 ms landing check. An old request must
/// never pull the pointer back when a slow application finally responds.
const HANDOFF_LIMIT: Duration = Duration::from_millis(400);

#[derive(Debug)]
struct Request {
    target: NativeId,
    started: Instant,
    cursor: Option<Point>,
    confirmed: bool,
}

#[derive(Debug, Default)]
pub(super) struct Focus(Option<Request>);

impl Focus {
    fn begin(
        &mut self,
        target: NativeId,
        started: Instant,
        cursor: Option<Point>,
        accepted: bool,
        stats: &mut Metrics,
    ) {
        self.cancel(stats);
        stats.focus_requests += 1;
        if accepted {
            self.0 = Some(Request {
                target,
                started,
                cursor,
                confirmed: false,
            });
        } else {
            stats.focus_denied += 1;
        }
    }

    pub(super) fn cancel(&mut self, stats: &mut Metrics) {
        if self.0.take().is_some() {
            stats.focus_cancelled += 1;
        }
    }

    pub(super) fn target(&self) -> Option<NativeId> {
        self.0.as_ref().map(|request| request.target)
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.0.as_ref().map(|request| request.started + HANDOFF_LIMIT)
    }

    /// Consume permission to move the pointer at most once. Foreground events
    /// have already been checked against the current foreground window.
    fn observe(
        &mut self,
        now: Instant,
        foreground: Option<NativeId>,
        settling: bool,
        stats: &mut Metrics,
    ) -> Option<Point> {
        let request = self.0.as_mut()?;
        let elapsed = now.saturating_duration_since(request.started);
        if elapsed >= HANDOFF_LIMIT {
            stats.focus_timeouts += 1;
            self.0 = None;
            return None;
        }
        if foreground != Some(request.target) {
            self.cancel(stats);
            return None;
        }
        if !request.confirmed {
            stats.confirmed_focus(elapsed);
            request.confirmed = true;
        }
        if settling && request.cursor.is_some() {
            return None;
        }
        self.0.take()?.cursor
    }
}

fn destination(
    original: Point,
    cursor: Point,
    button_held: bool,
    tile: Rect,
    display: Rect,
) -> Option<Point> {
    let inside = |rect: Rect, p: Point| {
        (rect.origin.x..rect.max().x).contains(&p.x) && (rect.origin.y..rect.max().y).contains(&p.y)
    };
    (cursor == original
        && !button_held
        && !tile.is_empty()
        && !inside(tile, cursor)
        && inside(display, tile.mid()))
    .then(|| tile.mid())
}

impl Manager {
    /// Only keyboard and explicit window or display commands can move the pointer.
    pub(super) fn request_focus(&mut self, native: NativeId, follow: bool) {
        if self.dry_run {
            tracing::info!(?native, "would focus");
            return;
        }
        let cursor =
            (follow && self.config.settings.mouse_follows_focus && !pointer::button_held())
                .then(window::cursor)
                .flatten();
        let started = Instant::now();
        let accepted = window::request_focus(native);
        self.focus.begin(native, started, cursor, accepted, &mut self.metrics);
        if accepted && window::foreground() == Some(native) {
            self.confirm_focus(Instant::now(), Some(native));
        }
        if let Some(deadline) = self.focus.deadline() {
            let interval = Duration::from_secs_f64(self.motion_fps().recip());
            if let Some(clock) = self.ensure_clock(interval) {
                clock.wake_at(deadline);
            } else {
                self.focus.cancel(&mut self.metrics);
            }
        }
    }

    fn settling(&self, native: NativeId) -> bool {
        self.by_native.get(&native).is_some_and(|&id| {
            self.pending_verify.contains_key(&id) || self.active_transition(id).is_some()
        })
    }

    /// Foreground events confirm asynchronous activation. While a confirmed tile
    /// is moving, reuse the motion clock and landing check without polling Windows.
    pub(super) fn finish_focus(&mut self, now: Instant) {
        let Some(request) = &self.focus.0 else { return };
        if now.saturating_duration_since(request.started) >= HANDOFF_LIMIT {
            self.focus.observe(now, None, false, &mut self.metrics);
        } else if request.confirmed && !self.settling(request.target) {
            self.confirm_focus(now, window::foreground());
        }
    }

    pub(super) fn confirm_focus(&mut self, now: Instant, foreground: Option<NativeId>) {
        let Some(native) = self.focus.target() else { return };
        let Some(original) =
            self.focus.observe(now, foreground, self.settling(native), &mut self.metrics)
        else {
            return;
        };
        let Some(&id) = self.by_native.get(&native) else { return };
        let Some(managed) = self.windows.get(&id) else { return };
        if !self.visible(id)
            || self.inactive.contains(&managed.space)
            || self.overview.is_some()
            || !self.dragging.is_empty()
            || self.fullscreen.contains(&native)
        {
            return;
        }
        let Some(display) = self.display_on(managed.space) else {
            return;
        };
        if let (Some(tile), Some(cursor)) = (window::frame(native), window::cursor())
            && let Some(point) =
                destination(original, cursor, pointer::button_held(), tile, display.bounds)
            && window::foreground() == Some(native)
        {
            window::move_cursor(point);
        }
    }
}

#[cfg(test)]
mod tests {
    use ripple_core::geometry::Size;

    use super::*;

    const A: NativeId = NativeId::new(1);
    const B: NativeId = NativeId::new(2);
    const CURSOR: Point = Point::new(4., 5.);

    #[test]
    fn activation_and_landing_can_arrive_in_either_order() {
        for landing_first in [true, false] {
            let start = Instant::now();
            let mut focus = Focus::default();
            let mut stats = Metrics::default();
            focus.begin(A, start, Some(CURSOR), true, &mut stats);
            let confirmed = start + Duration::from_millis(12);
            let mut result = focus.observe(confirmed, Some(A), !landing_first, &mut stats);
            if !landing_first {
                assert_eq!(result, None);
                result =
                    focus.observe(start + Duration::from_millis(80), Some(A), false, &mut stats);
            }
            assert_eq!(result, Some(CURSOR));
            assert_eq!(focus.observe(confirmed, Some(A), false, &mut stats), None);
            assert_eq!(focus.deadline(), None);
            assert_eq!(stats.snapshot()["focus_confirmation"]["count"], 1);
            assert_eq!(stats.snapshot()["focus_confirmation"]["p50_us"], 12000);
        }
    }

    #[test]
    fn denial_and_timeout_never_warp_the_pointer() {
        let start = Instant::now();
        let mut focus = Focus::default();
        let mut stats = Metrics::default();
        focus.begin(A, start, Some(CURSOR), false, &mut stats);
        assert_eq!(focus.observe(start, Some(A), false, &mut stats), None);
        focus.begin(B, start, Some(CURSOR), true, &mut stats);
        let deadline = focus.deadline().unwrap();
        assert_eq!(focus.observe(deadline, Some(B), false, &mut stats), None);
        assert_eq!(focus.deadline(), None);
        assert_eq!(stats.snapshot()["focus_denied"], 1);
        assert_eq!(stats.snapshot()["focus_timeouts"], 1);
        assert_eq!(stats.snapshot()["focus_confirmation"]["count"], 0);
    }

    #[test]
    fn new_requests_and_foreground_changes_cancel_pending_handoffs() {
        let now = Instant::now();
        let mut focus = Focus::default();
        let mut stats = Metrics::default();
        focus.begin(A, now, Some(CURSOR), true, &mut stats);
        focus.begin(B, now, Some(CURSOR), true, &mut stats);
        assert_eq!(focus.target(), Some(B));
        assert_eq!(focus.observe(now, Some(B), true, &mut stats), None);
        assert_eq!(focus.observe(now, Some(A), false, &mut stats), None);
        assert_eq!(focus.observe(now, Some(B), false, &mut stats), None);
        assert_eq!(focus.deadline(), None);
        assert_eq!(stats.snapshot()["focus_cancelled"], 2);
    }

    #[test]
    fn manager_cancels_a_waiting_handoff_on_hide_release_and_handle_reuse() {
        use ripple_core::common::config::Config;
        use ripple_core::window::WindowId;

        let mut manager = Manager::new(Config::default(), std::path::PathBuf::new(), true);
        let now = Instant::now();
        let id = WindowId::try_new(4, 1).unwrap();
        manager.by_native.insert(A, id);
        manager.pending_verify.insert(id, (Rect::ZERO, now + Duration::from_millis(80)));
        manager.focus.begin(A, now, Some(CURSOR), true, &mut manager.metrics);
        manager.confirm_focus(now, Some(A));
        assert_eq!(manager.focus.target(), Some(A));
        manager.prepare_placement(id, false, Some(Rect::ZERO), Rect::ZERO);
        assert_eq!(manager.focus.target(), None);
        assert!(!manager.pending_verify.contains_key(&id));
        manager.focus.begin(A, now, Some(CURSOR), true, &mut manager.metrics);
        assert!(manager.release(A));
        manager.by_native.insert(A, WindowId::try_new(5, 1).unwrap());
        manager.confirm_focus(now, Some(A));
        assert_eq!(manager.focus.target(), None);
        assert_eq!(manager.metrics.snapshot()["focus_cancelled"], 2);
        assert_eq!(manager.metrics.snapshot()["focus_confirmation"]["count"], 1);
    }

    #[test]
    fn pointer_driven_focus_confirms_without_waiting_for_geometry() {
        let mut focus = Focus::default();
        let mut stats = Metrics::default();
        let now = Instant::now();
        focus.begin(A, now, None, true, &mut stats);
        assert_eq!(focus.observe(now, Some(A), true, &mut stats), None);
        assert_eq!(focus.deadline(), None);
        assert_eq!(stats.snapshot()["focus_confirmation"]["count"], 1);
    }

    #[test]
    fn user_movement_buttons_and_parked_bounds_prevent_a_warp() {
        let display = Rect::new(Point::ZERO, Size::new(1920., 1080.));
        let tile = Rect::new(Point::new(800., 0.), Size::new(800., 600.));
        let parked = Rect::new(Point::new(1919., 1079.), tile.size);
        assert_eq!(
            destination(CURSOR, CURSOR, false, tile, display),
            Some(tile.mid())
        );
        assert_eq!(destination(CURSOR, Point::ZERO, false, tile, display), None);
        assert_eq!(destination(CURSOR, CURSOR, true, tile, display), None);
        assert_eq!(destination(CURSOR, CURSOR, false, parked, display), None);
        assert_eq!(destination(tile.mid(), tile.mid(), false, tile, display), None);
    }
}
