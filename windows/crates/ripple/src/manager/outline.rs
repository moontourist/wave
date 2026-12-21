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

use super::{Manager, border};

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
    width: f64,
    fade: OpacityFade,
    overlay: Overlay,
}

/// Manages the active focus outline and any previously focused outlines currently fading out,
/// pooling hidden Win32 overlay windows for reuse.
#[derive(Debug, Default)]
pub(super) struct OutlineState {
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
        for mut track in self.fading_out.drain(..) {
            track.overlay.hide();
            self.pool.push(track.overlay);
        }
    }

    fn take_overlay(&mut self) -> Option<Overlay> { self.pool.pop().or_else(Overlay::new) }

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
    pub(super) fn update_outline(&mut self) -> bool {
        let now = Instant::now();
        let duration = self.border_fade_duration();
        let target = self.outline_target();

        // Transition active outline when the focused window changes or disappears.
        match (&self.outlines.active, target) {
            (Some(current), Some((native, _, _, _))) if current.native == native => {}
            _ => {
                if let Some(mut previous) = self.outlines.active.take() {
                    let (opacity, _) = previous.fade.at(now, duration);
                    if !duration.is_zero() && opacity > 0.01 {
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
                if let Some((native, frame, look, width)) = target {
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
                            width,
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

        // Refresh geometry and opacity for the active outline.
        if let (Some(track), Some((_, frame, look, width))) =
            (self.outlines.active.as_mut(), target)
        {
            track.frame = frame;
            track.look = look;
            track.width = width;
            let (opacity, done) = track.fade.at(now, duration);
            track.overlay.show_with_opacity(frame, look, opacity);
            if !done {
                animating = true;
            }
        }

        // Step fading-out outlines, keeping each ring aligned with its window if it is sliding.
        let fading_out = std::mem::take(&mut self.outlines.fading_out);
        let mut remaining = Vec::with_capacity(fading_out.len());
        for mut track in fading_out {
            let (opacity, done) = track.fade.at(now, duration);
            if done || opacity <= 0.01 {
                self.outlines.recycle(track.overlay);
                continue;
            }
            if let Some(live) = window::frame(track.native) {
                track.frame = grown(live, track.width);
            }
            track.overlay.show_with_opacity(track.frame, track.look, opacity);
            remaining.push(track);
            animating = true;
        }
        self.outlines.fading_out = remaining;
        animating
    }

    /// Where the outline goes and how it looks, or `None` when there's none to show.
    fn outline_target(&self) -> Option<(NativeId, Rect, Look, f64)> {
        let settings = &self.config.settings.ui.borders;
        if !settings.enabled || settings.width <= 1.0 || self.dry_run || self.overview.is_some() {
            return None;
        }
        let native = window::foreground()?;
        let &id = self.by_native.get(&native)?;
        let managed = self.windows.get(&id)?;
        if self.inactive.contains(&managed.space)
            || self.fullscreen.contains(&native)
            || !self.engine.workspaces().is_window_in_active_workspace(
                &self.store,
                managed.space,
                id,
            )
        {
            return None;
        }
        let Border::Color(red, green, blue) = border(settings, true, window::accent_color()) else {
            return None;
        };
        let frame = window::frame(native)?;
        let scale = self.display_of(native).map_or(1.0, |display| display.scale);
        let width = (settings.width * scale).round().max(1.0);
        let look = Look {
            color: (red, green, blue),
            fill: 0.0,
            edge: 1.0,
            edge_width: width,
            radius: (WINDOW_RADIUS * scale).round() + width,
        };
        Some((native, grown(frame, width), look, width))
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
