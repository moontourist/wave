//! Multi-monitor commands: resolving displays by index, device id or direction, focusing a
//! display or window, moving the pointer across displays, and moving windows between displays.

use ripple_core::display::SpaceId;
use ripple_core::geometry::{Point, Rect};
use ripple_core::window::{NativeId, WindowId};
use ripple_protocol::{Direction, DisplaySelector};
use ripple_win32::window;

use super::Manager;

/// Minimal geometry of a display needed for selector resolution.
#[derive(Clone, Copy, Debug)]
pub(super) struct DisplayGeo<'a> {
    pub(super) space: SpaceId,
    pub(super) device: &'a str,
    pub(super) work_area: Rect,
}

/// The center point of `rect`.
fn center(rect: Rect) -> Point {
    Point::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + rect.size.height / 2.0,
    )
}

/// Resolves `selector` to an index in `displays` relative to `active`.
///
/// For directional selectors, chooses the nearest display whose center lies in that direction
/// from the active display. When `wrap` is true and no display lies further in that direction,
/// wraps to the farthest display in the opposite direction.
pub(super) fn resolve_display(
    displays: &[DisplayGeo<'_>],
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
            let origin = center(displays.get(from)?.work_area);
            let directional = displays
                .iter()
                .enumerate()
                .filter(|&(index, _)| index != from)
                .filter_map(|(index, display)| {
                    let pt = center(display.work_area);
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
            // Wrap to the opposite extreme along the requested axis.
            displays
                .iter()
                .enumerate()
                .filter(|&(index, _)| index != from)
                .max_by(|(_, a), (_, b)| {
                    let ca = center(a.work_area);
                    let cb = center(b.work_area);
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

impl Manager {
    /// Focuses a specific managed window by protocol id or native handle, switching to its
    /// workspace if needed.
    pub(super) fn focus_window(
        &mut self,
        window_id: ripple_protocol::WindowId,
        native_id: Option<u32>,
    ) {
        let found = WindowId::try_new(window_id.pid, window_id.idx)
            .filter(|id| self.windows.contains_key(id))
            .or_else(|| native_id.and_then(|raw| self.by_native.get(&NativeId::new(raw)).copied()));
        let Some(id) = found else {
            tracing::debug!(?window_id, ?native_id, "focus_window: window not managed");
            return;
        };
        let Some((native, space)) =
            self.windows.get(&id).map(|managed| (managed.native, managed.space))
        else {
            return;
        };
        self.last_active_space = Some(space);
        if self.engine.reveal_window(&mut self.store, space, id) {
            self.metrics.switches += 1;
            self.relayout();
        }
        if self.dry_run {
            tracing::info!(?id, "would focus window");
        } else {
            window::focus(native);
            if window::foreground() == Some(native) && !self.pending_verify.contains_key(&id) {
                self.bring_pointer(native);
            }
        }
    }

    /// Resolves `selector` against the connected displays.
    fn resolve(
        &self,
        from: Option<SpaceId>,
        selector: &DisplaySelector,
        wrap: bool,
    ) -> Option<usize> {
        let geos: Vec<DisplayGeo<'_>> = self
            .displays
            .iter()
            .map(|display| DisplayGeo {
                space: display.space,
                device: display.device.as_str(),
                work_area: display.work_area,
            })
            .collect();
        resolve_display(&geos, from, selector, wrap)
    }

    /// Moves the pointer to the center of the selected display.
    pub(super) fn move_mouse_to_display(&self, selector: &DisplaySelector) {
        let Some(index) = self.resolve(self.active_space(), selector, false) else {
            return;
        };
        let Some(target_display) = self.displays.get(index) else {
            return;
        };
        let target = center(target_display.work_area);
        if self.dry_run {
            tracing::info!(device = %target_display.device, ?target, "would move mouse to display");
        } else {
            window::move_cursor(target);
        }
    }

    /// Focuses the active window on the selected display (or moves the cursor there if empty).
    pub(super) fn focus_display(&mut self, selector: &DisplaySelector) {
        let Some(index) = self.resolve(self.active_space(), selector, false) else {
            return;
        };
        let Some((space, area, device)) = self
            .displays
            .get(index)
            .map(|display| (display.space, display.work_area, display.device.clone()))
        else {
            return;
        };
        self.last_active_space = Some(space);
        let candidate = self
            .engine
            .workspaces()
            .active_workspace(space)
            .and_then(|ws| self.store.workspace_windows(ws).into_iter().next())
            .and_then(|id| self.windows.get(&id).map(|managed| managed.native));
        if let Some(native) = candidate {
            if self.dry_run {
                tracing::info!(%device, ?native, "would focus display");
            } else {
                window::focus(native);
                if window::foreground() == Some(native)
                    && self
                        .by_native
                        .get(&native)
                        .is_some_and(|id| !self.pending_verify.contains_key(id))
                {
                    self.bring_pointer(native);
                }
            }
        } else {
            let target = center(area);
            if self.dry_run {
                tracing::info!(%device, ?target, "would move mouse to empty display");
            } else {
                window::move_cursor(target);
            }
        }
    }

    /// Moves the focused window (or the one identified by `window_id`) to another display's active
    /// workspace via `LayoutEngine::move_window_to_space`, preserving floating state and layout
    /// identity across displays.
    pub(super) fn move_window_to_display(
        &mut self,
        selector: &DisplaySelector,
        window_id: Option<u32>,
    ) {
        let native = window_id.map(NativeId::new).or_else(window::foreground);
        let Some(native) = native else {
            return;
        };
        let Some(&id) = self.by_native.get(&native) else {
            return;
        };
        let Some(from_space) = self.windows.get(&id).map(|managed| managed.space) else {
            return;
        };
        let Some(target_idx) = self.resolve(Some(from_space), selector, false) else {
            return;
        };
        let Some((target_space, target_area)) =
            self.displays.get(target_idx).map(|d| (d.space, d.work_area))
        else {
            return;
        };
        if from_space == target_space {
            return;
        }
        if self.dry_run {
            tracing::info!(?id, ?target_space, "would move window to display");
            return;
        }
        let response = self.engine.move_window_to_space(
            &mut self.store,
            from_space,
            target_space,
            target_area.size,
            id,
        );
        self.sync_window_spaces();
        self.last_active_space = Some(target_space);
        self.relayout();
        self.apply_event_response(&response, target_space);
    }

    /// Moves the active workspace (or its windows in per-display mode) to the selected display via
    /// `LayoutEngine::move_active_workspace_to_space`.
    pub(super) fn move_workspace_to_display(&mut self, selector: &DisplaySelector, wrap: bool) {
        let Some(from_space) = self.active_space() else {
            return;
        };
        let Some(target_idx) = self.resolve(Some(from_space), selector, wrap) else {
            return;
        };
        let Some((target_space, target_area)) =
            self.displays.get(target_idx).map(|d| (d.space, d.work_area))
        else {
            return;
        };
        if target_space == from_space {
            return;
        }
        if self.dry_run {
            tracing::info!(?from_space, ?target_space, "would move workspace to display");
            return;
        }
        let response = self.engine.move_active_workspace_to_space(
            &mut self.store,
            from_space,
            target_space,
            target_area.size,
        );
        self.sync_window_spaces();
        self.last_active_space = Some(target_space);
        self.relayout();
        self.apply_event_response(&response, target_space);
    }
}

#[cfg(test)]
mod tests {
    use ripple_core::geometry::Size;

    use super::*;

    fn make_display(id: u64, device: &str, x: f64, y: f64) -> DisplayGeo<'_> {
        DisplayGeo {
            space: SpaceId::new(id),
            device,
            work_area: Rect::new(Point::new(x, y), Size::new(1920.0, 1080.0)),
        }
    }

    #[test]
    fn resolves_displays_by_index_id_direction_and_wrap() {
        let displays = vec![
            make_display(1, r"\\.\DISPLAY1", 0.0, 0.0),
            make_display(2, r"\\.\DISPLAY2", 1920.0, 0.0),
            make_display(3, r"\\.\DISPLAY3", 0.0, -1080.0),
        ];

        assert_eq!(
            resolve_display(&displays, None, &DisplaySelector::Index(1), false),
            Some(1)
        );
        assert_eq!(
            resolve_display(&displays, None, &DisplaySelector::Index(9), false),
            None
        );
        assert_eq!(
            resolve_display(
                &displays,
                None,
                &DisplaySelector::Id(r"\\.\display3".to_owned()),
                false
            ),
            Some(2)
        );
        assert_eq!(
            resolve_display(
                &displays,
                Some(SpaceId::new(1)),
                &DisplaySelector::Direction(Direction::Right),
                false
            ),
            Some(1)
        );
        assert_eq!(
            resolve_display(
                &displays,
                Some(SpaceId::new(1)),
                &DisplaySelector::Direction(Direction::Up),
                false
            ),
            Some(2)
        );
        assert_eq!(
            resolve_display(
                &displays,
                Some(SpaceId::new(1)),
                &DisplaySelector::Direction(Direction::Left),
                false
            ),
            None
        );
        assert_eq!(
            resolve_display(
                &displays,
                Some(SpaceId::new(1)),
                &DisplaySelector::Direction(Direction::Left),
                true
            ),
            Some(1),
            "wrapping left from leftmost goes to rightmost"
        );
    }
}
