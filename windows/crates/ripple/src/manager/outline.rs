//! The focused window's outline, for borders wider than the one pixel Windows draws: a ring in
//! the active color around the window, fading in smoothly on the newly focused window while
//! fading out on the previously focused window over an ease-out curve.

use std::time::{Duration, Instant};

use ripple_core::common::config::AnimationEasing;
use ripple_core::geometry::{Point, Rect, Size};
use ripple_core::motion::ease;
use ripple_core::window::NativeId;
use ripple_win32::overlay::{Look, Overlay};
use ripple_win32::window::{self, Border};

use super::Manager;

/// How round Windows 11 makes a window's corners, in points.
const WINDOW_RADIUS: f64 = 8.0;

/// Smooth opacity transition from `from` to `to` over `duration`, using `EaseOutCubic`.
#[derive(Clone, Copy, Debug)]
struct OpacityFade {
    from: f64,
    to: f64,
    started: Instant,
}

impl OpacityFade {
    /// Returns `(opacity, done)` at `now`.
    fn at(self, now: Instant, duration: Duration) -> (f64, bool) {
        if duration.is_zero() {
            return (self.to, true);
        }
        let t = (now.saturating_duration_since(self.started).as_secs_f64()
            / duration.as_secs_f64())
        .clamp(0.0, 1.0);
        if t >= 1.0 {
            return (self.to, true);
        }
        let eased = ease(AnimationEasing::EaseOutCubic, t);
        let value = (self.to - self.from).mul_add(eased, self.from).clamp(0.0, 1.0);
        (value, false)
    }
}

/// One active or fading-out outline attached to a window.
#[derive(Debug)]
struct Track {
    native: NativeId,
    frame: Rect,
    look: Look,
    outward: f64,
    fade: OpacityFade,
    overlay: Overlay,
}

impl Track {
    fn draw(&mut self, frame: Rect, opacity: f64, metrics: &mut super::metrics::Metrics) {
        let resizing = frame.size != self.frame.size && opacity > 0.;
        self.frame = frame;
        let started = resizing.then(Instant::now);
        self.overlay.show_with_opacity(frame, self.look, opacity);
        self.overlay.place_above(self.native);
        if let Some(start) = started {
            metrics.outline_resize(start.elapsed());
        }
    }
}

/// Manages the active focus outline and any previously focused outlines currently fading out,
/// pooling hidden Win32 overlay windows for reuse.
#[derive(Debug, Default)]
pub(super) struct OutlineState {
    /// Resolved with the native border on state changes. Motion only needs live bounds.
    pub(super) focus_color: Option<Border>,
    active: Option<Track>,
    fading_out: Vec<Track>,
    pool: Vec<Overlay>,
}

impl OutlineState {
    /// Hides every outline immediately and returns its overlay to the pool.
    pub(super) fn hide_all(&mut self) {
        if let Some(mut track) = self.active.take() {
            track.overlay.hide();
            self.pool.push(track.overlay);
        }
        self.clear_fading();
    }

    fn clear_fading(&mut self) {
        for mut track in self.fading_out.drain(..) {
            track.overlay.hide();
            if self.pool.len() < 4 {
                self.pool.push(track.overlay);
            }
        }
    }

    fn take_overlay(&mut self) -> Option<Overlay> { self.pool.pop().or_else(Overlay::new_normal) }

    fn recycle(&mut self, mut overlay: Overlay) {
        overlay.hide();
        if self.pool.len() < 4 {
            self.pool.push(overlay);
        }
    }
}

/// `frame` grown by `by` on every side.
fn grown(frame: Rect, by: f64) -> Rect {
    Rect::new(
        Point::new(frame.origin.x - by, frame.origin.y - by),
        Size::new(frame.size.width + 2.0 * by, frame.size.height + 2.0 * by),
    )
}

/// Maximum outward ring growth that still fits strictly inside half of the minimum tile gap so
/// adjacent tiles' focus outlines never intersect.
fn outward_margin(width: f64, inner_gap: f64) -> f64 {
    width.min((inner_gap * 0.5).floor().max(0.0))
}

/// Whether two axis-aligned screen rectangles overlap with positive area.
fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.origin.x < b.max().x
        && b.origin.x < a.max().x
        && a.origin.y < b.max().y
        && b.origin.y < a.max().y
}

impl Manager {
    /// Duration used for focus border and outline fades (slightly softer than window motion,
    /// matching wave).
    pub(super) fn border_fade_duration(&self) -> Duration {
        if !self.config.settings.animate || self.config.settings.animation_duration <= 0.0 {
            return Duration::ZERO;
        }
        let seconds = (self.config.settings.animation_duration * 1.15).max(0.18);
        Duration::try_from_secs_f64(seconds).unwrap_or_default()
    }

    /// Updates the focus outline and any fading-out outlines. Returns `true` while any outline fade
    /// is still animating so the frame clock stays running.
    pub(super) fn update_outline(&mut self, foreground: impl FnOnce() -> Option<NativeId>) -> bool {
        let now = Instant::now();
        let duration = self.border_fade_duration();
        let target = self.outline_target(foreground);

        // During window swap/layout slides or drags, clear fading outlines so borders never
        // overlap moving tiles.
        if self.motion.is_some() || !self.dragging.is_empty() {
            self.outlines.clear_fading();
        }

        // Transition active outline when the focused window changes or disappears.
        match (&self.outlines.active, target) {
            (Some(current), Some((native, _, _, _))) if current.native == native => {}
            _ => {
                if let Some(mut previous) = self.outlines.active.take() {
                    let (opacity, _) = previous.fade.at(now, duration);
                    let overlaps_next = target.is_some_and(|(_, next_frame, _, _)| {
                        rects_overlap(previous.frame, next_frame)
                    });
                    if !duration.is_zero()
                        && opacity > 0.01
                        && !overlaps_next
                        && self.motion.is_none()
                        && self.dragging.is_empty()
                    {
                        // Keep at most one fading-out outline so rapid switching never piles up
                        // multiple fading borders on screen.
                        self.outlines.clear_fading();
                        previous.fade = OpacityFade {
                            from: opacity,
                            to: 0.0,
                            started: now,
                        };
                        self.outlines.fading_out.push(previous);
                    } else {
                        self.outlines.recycle(previous.overlay);
                    }
                }
                if let Some((native, frame, look, outward)) = target {
                    // If this window was already fading out, smoothly reverse from its current
                    // opacity instead of snapping back to 0.
                    let existing = self
                        .outlines
                        .fading_out
                        .iter()
                        .position(|track| track.native == native)
                        .map(|idx| self.outlines.fading_out.remove(idx));
                    let (overlay, from_opacity) = if let Some(track) = existing {
                        let (opacity, _) = track.fade.at(now, duration);
                        (Some(track.overlay), opacity)
                    } else {
                        let start = if duration.is_zero() { 1.0 } else { 0.0 };
                        (self.outlines.take_overlay(), start)
                    };
                    if let Some(overlay) = overlay {
                        self.outlines.active = Some(Track {
                            native,
                            frame,
                            look,
                            outward,
                            fade: OpacityFade {
                                from: from_opacity,
                                to: 1.0,
                                started: now,
                            },
                            overlay,
                        });
                    }
                }
            }
        }

        let mut animating = false;
        let active_frame = target.map(|(_, frame, _, _)| frame);

        // Refresh geometry and opacity for the active outline.
        if let (Some(track), Some((_, frame, look, outward))) =
            (self.outlines.active.as_mut(), target)
        {
            track.look = look;
            track.outward = outward;
            let (opacity, done) = track.fade.at(now, duration);
            track.draw(frame, opacity, &mut self.metrics);
            animating = !done;
            if done
                && self.motion.is_none()
                && self.dragging.is_empty()
                && !ripple_win32::theme::moving()
            {
                track.overlay.release_pixels();
            }
        }

        // Step fading-out outlines, immediately retiring any that overlap the active outline.
        self.step_fading_outlines(now, duration, active_frame);
        animating || !self.outlines.fading_out.is_empty()
    }

    fn step_fading_outlines(
        &mut self,
        now: Instant,
        duration: Duration,
        active_frame: Option<Rect>,
    ) {
        let mut tracks = std::mem::take(&mut self.outlines.fading_out);
        let mut index = 0;
        while let Some(track) = tracks.get_mut(index) {
            let (opacity, done) = track.fade.at(now, duration);
            if !done
                && opacity > 0.01
                && self.can_outline(track.native)
                && let Some(live) = window::frame(track.native)
            {
                let ring = grown(live, track.outward);
                if active_frame.is_some_and(|active| rects_overlap(ring, active)) {
                    let retired = tracks.swap_remove(index);
                    self.outlines.recycle(retired.overlay);
                } else {
                    track.draw(ring, opacity, &mut self.metrics);
                    index += 1;
                }
            } else {
                let retired = tracks.swap_remove(index);
                self.outlines.recycle(retired.overlay);
            }
        }
        self.outlines.fading_out = tracks;
    }

    fn can_outline(&self, native: NativeId) -> bool {
        let Some(&id) = self.by_native.get(&native) else {
            return false;
        };
        self.windows.get(&id).is_some_and(|managed| {
            !self.inactive.contains(&managed.space)
                && !self.fullscreen.contains(&native)
                && self.engine.workspaces().is_window_in_active_workspace(
                    &self.store,
                    managed.space,
                    id,
                )
        })
    }

    /// Where the outline goes and how it looks, or `None` when there's none to show.
    fn outline_target(
        &self,
        foreground: impl FnOnce() -> Option<NativeId>,
    ) -> Option<(NativeId, Rect, Look, f64)> {
        let settings = &self.config.settings.ui.borders;
        if !settings.enabled || settings.width <= 1.0 || self.dry_run || self.overview.is_some() {
            return None;
        }
        let native = foreground()?;
        if !self.can_outline(native) {
            return None;
        }
        let Border::Color(red, green, blue) = self.outlines.focus_color? else {
            return None;
        };
        let frame = window::frame(native)?;
        let display = self.display_of(native);
        let scale = display.map_or(1.0, |d| d.scale);
        let inner_gap = display.map_or(0.0, |d| {
            let gaps = self
                .config
                .settings
                .layout
                .gaps
                .scaled_for_displays([(d.device.as_str(), d.scale)])
                .effective_for_display(Some(d.device.as_str()));
            gaps.inner.horizontal.min(gaps.inner.vertical)
        });
        let width = (settings.width * scale).round().max(1.0);
        let outward = outward_margin(width, inner_gap);
        let look = Look {
            color: (red, green, blue),
            fill: 0.0,
            edge: 1.0,
            edge_width: width,
            radius: (WINDOW_RADIUS * scale).round() + outward,
        };
        Some((native, grown(frame, outward), look, outward))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outline_sits_just_outside_its_window() {
        let frame = Rect::new(Point::new(100.0, 50.0), Size::new(800.0, 600.0));
        let ring = grown(frame, 3.0);
        assert_eq!((ring.origin.x, ring.origin.y), (97.0, 47.0));
        assert_eq!((ring.size.width, ring.size.height), (806.0, 606.0));
    }

    #[test]
    fn adjacent_tile_outlines_never_overlap_for_any_gap() {
        for (gap, width) in [(0.0, 4.0), (2.0, 4.0), (4.0, 4.0), (10.0, 3.0)] {
            let outward = outward_margin(width, gap);
            let left = Rect::new(Point::new(0.0, 0.0), Size::new(500.0, 600.0));
            let right = Rect::new(Point::new(500.0 + gap, 0.0), Size::new(500.0, 600.0));
            let left_ring = grown(left, outward);
            let right_ring = grown(right, outward);
            assert!(
                !rects_overlap(left_ring, right_ring),
                "gap={gap} width={width} outward={outward} overlapped"
            );
        }
    }

    #[test]
    fn opacity_fade_eases_out_smoothly_and_finishes_exactly() {
        let started = Instant::now();
        let duration = Duration::from_millis(200);
        let fade_in = OpacityFade { from: 0.0, to: 1.0, started };
        let (mid, done) = fade_in.at(started + Duration::from_millis(100), duration);
        assert!(!done);
        // EaseOutCubic leads linear (0.5) at midpoint (0.875).
        assert!(mid > 0.8 && mid < 0.95, "expected ease-out curve, got {mid}");
        assert_eq!(fade_in.at(started + duration, duration), (1.0, true));

        let fade_out = OpacityFade { from: 1.0, to: 0.0, started };
        let (mid_out, done_out) = fade_out.at(started + Duration::from_millis(100), duration);
        assert!(!done_out);
        assert!(
            mid_out > 0.05 && mid_out < 0.25,
            "expected ease-out curve, got {mid_out}"
        );
        assert_eq!(fade_out.at(started + duration, duration), (0.0, true));
    }
}
