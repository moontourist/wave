//! The preview of where a tiled window dragged by hand will land: a see-through tile in the
//! accent color, drawn over the desktop on each frame of the drag.

use std::time::Duration;

use ripple_core::window::{NativeId, WindowId};
use ripple_win32::overlay::{Look, Overlay};
use ripple_win32::window;

use super::Manager;

/// The preview's color when Windows won't say its accent color: ripple's own.
const FALLBACK: (u8, u8, u8) = (0x5d, 0xe4, 0xc7);

impl Manager {
    /// A window started moving or resizing by hand: keeps the frame clock running until it
    /// stops, so each frame can show where it would land and move the outline with it.
    pub(super) fn start_drop_preview(&mut self) {
        let interval = Duration::try_from_secs_f64(1.0 / self.motion_fps())
            .unwrap_or(Duration::from_millis(16));
        let _ = self.run_clock(interval);
    }

    /// Shows where the window being dragged would land if dropped now, or hides the preview
    /// when it would land nowhere new. Returns whether a drag is still being watched, so the
    /// frame clock keeps running.
    pub(super) fn update_drop_preview(&mut self) -> bool {
        let settings = self.config.settings.drag_drop;
        let dragged = self.dragging.iter().next().map(|(&native, &start)| (native, start));
        let Some((native, start)) = dragged.filter(|_| settings.enabled && settings.preview) else {
            self.hide_drop_preview();
            return false;
        };
        let Some(&id) = self.by_native.get(&native) else {
            self.hide_drop_preview();
            return false;
        };
        let (Some(now), Some(cursor)) = (window::frame(native), window::cursor()) else {
            self.hide_drop_preview();
            return true;
        };
        let resizing = !now.size.is_within(super::TOLERANCE, start.size);
        if self.engine.is_window_floating(id) || resizing {
            self.hide_drop_preview();
            return false;
        }
        match self.preview_frame(native, id, cursor) {
            Some((frame, scale)) => {
                let look = Look {
                    color: window::accent_color().unwrap_or(FALLBACK),
                    fill: 0.18,
                    edge: 0.95,
                    edge_width: (2.0 * scale).round(),
                    radius: (8.0 * scale).round(),
                };
                if self.preview.is_none() {
                    self.preview = Overlay::new();
                }
                if let Some(preview) = &mut self.preview {
                    preview.show(frame, look);
                }
            }
            None => self.hide_drop_preview(),
        }
        true
    }

    /// Where `id` would land if dropped at `cursor`, and the scale of the display it's on.
    /// Over another display, previews that display's usable area so cross-monitor drops show
    /// where the window will go.
    fn preview_frame(
        &self,
        native: NativeId,
        id: WindowId,
        cursor: ripple_core::geometry::Point,
    ) -> Option<(ripple_core::geometry::Rect, f64)> {
        let display = self.displays.iter().find(|display| display.work_area.contains(cursor))?;
        if self.windows.get(&id).map(|managed| managed.space) != Some(display.space) {
            let gaps = self
                .config
                .settings
                .layout
                .gaps
                .scaled_for_displays([(display.device.as_str(), display.scale)])
                .effective_for_display(Some(display.device.as_str()));
            let frame = ripple_core::geometry::Rect::new(
                ripple_core::geometry::Point::new(
                    display.work_area.origin.x + gaps.outer.left,
                    display.work_area.origin.y + gaps.outer.top,
                ),
                ripple_core::geometry::Size::new(
                    (display.work_area.size.width - gaps.outer.left - gaps.outer.right).max(1.0),
                    (display.work_area.size.height - gaps.outer.top - gaps.outer.bottom).max(1.0),
                ),
            );
            return Some((frame, display.scale));
        }
        let frame = self.engine.drop_preview_at(
            display.space,
            id,
            cursor,
            |window| {
                self.windows
                    .get(&window)
                    .filter(|other| other.native != native)
                    .and_then(|other| window::frame(other.native))
            },
            &self.config.settings.drag_drop,
            display.work_area,
            Some(display.device.as_str()),
            &self.config.settings.ui.stack_line,
        )?;
        Some((frame, display.scale))
    }

    /// Hides the drop preview, if it shows.
    pub(super) fn hide_drop_preview(&mut self) {
        if let Some(preview) = &mut self.preview {
            preview.hide();
        }
    }
}
