//! Outlines around windows, in the style of Hyprland's borders.
//!
//! Every managed window on a visible workspace gets its own outline. The focused one is drawn in
//! the active color and the rest in the inactive color. When focus moves, nothing travels across
//! the screen: the old outline fades to the inactive color and the new one to the active color.
//!
//! Each outline lives in a wave-owned WindowServer window, a little larger than its window and
//! ordered just below it, so the window covers everything but the outline. Core Animation draws
//! the outline from the layer's border properties, with no bitmap, so it costs the same whatever
//! the window's size. Border windows are kept in a small pool and reused.
//!
//! The border thread samples WindowServer bounds after native move notifications
//! and app writes. An animation target can be several frames ahead of a slow app.
//! Only the worker reads geometry, so it cannot stall the presenter or the app.

use std::collections::hash_map::Entry;
use std::ptr::NonNull;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use cgs::compositor::{
    CgsWindow, CgsWindowError, G_CONNECTION, WindowSurface, WindowTransaction,
    with_disabled_actions,
};
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::{CFRetained, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGError};
use objc2_quartz_core::{CALayer, CAMediaTimingFunction, CATransaction, kCACornerCurveContinuous};
use parking_lot::Mutex;

use crate::actor::app::WindowId;
use crate::common::collections::{HashMap, HashSet};
use crate::common::config::BorderSettings;
use crate::sys::geometry::SameAs;
use crate::sys::skylight::{
    CGSNewRegionWithRect, SLSNewWindow, SLSReleaseWindow, SLSTransactionCommit,
    SLSTransactionCreate, SLSTransactionOrderWindow, SLSTransactionSetWindowLevel,
    SLSTransactionSetWindowSubLevel, SLSWindowTags,
};
use crate::sys::system_settings::{self, SystemSettings};
use crate::sys::window_server::{self, WindowServerId};

/// How far the outline reaches in under its window, in points. macOS draws a window's visible edge
/// a little inside its frame, so an outline that stopped at the frame would leave a thin line of
/// background between them. The window covers this part.
const OVERLAP: f64 = 1.0;

/// Hidden border windows kept for reuse. More than this are freed.
const SPARE_BORDERS: usize = 4;

/// One window that gets a border.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderedWindow {
    pub wid: WindowId,
    pub wsid: WindowServerId,
    /// Layout hint on receipt, replaced with observed bounds on the border thread.
    pub frame: CGRect,
}

/// The color fade's timing curve as cubic bezier control points: ease-out sine, which starts at
/// once and lands softly. Not the window easing: the spring is over in a fifth of its time, so a
/// fade on it looks like a cut.
const FADE_CURVE: [f32; 4] = [0.61, 1.0, 0.88, 1.0];

/// How much longer a color fade takes than `animation_duration`. A fade over the length of a
/// window move reads as abrupt next to it; a little longer reads as a glow moving over.
pub(crate) const FADE_STRETCH: f64 = 1.15;

/// Everything the borders show, sent from the reactor to the animation thread.
#[derive(Debug, Clone, PartialEq)]
pub struct BorderScene {
    pub windows: Vec<BorderedWindow>,
    pub focused: Option<WindowId>,
    pub settings: BorderSettings,
    /// How long a color change takes when focus moves.
    pub fade: Duration,
    /// The macOS colors and accessibility settings that `system` border colors follow.
    pub system: SystemSettings,
}

/// The parts of [`BorderSettings`] every outline shares.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Style {
    width: f64,
    radius: f64,
    active: [f64; 4],
    inactive: [f64; 4],
}

impl Style {
    /// `None` for settings that failed validation; the config loader reports those.
    fn new(settings: &BorderSettings, system: &SystemSettings) -> Option<Self> {
        let active = system.border_color(&settings.active_color, system.accent)?;
        let inactive = if settings.inactive {
            system.border_color(&settings.inactive_color, system.separator)?
        } else {
            // Fade out in the active color's own hue, so the fade doesn't pass through gray.
            let [r, g, b, _] = active;
            [r, g, b, 0.0]
        };
        Some(Self {
            width: settings.width,
            radius: settings.radius,
            active,
            inactive,
        })
    }

    /// The outline's outside corner radius: the window's, plus the width around it.
    fn outer_radius(self) -> f64 { self.radius + self.width }

    fn color(self, focused: bool) -> [f64; 4] { if focused { self.active } else { self.inactive } }
}

/// Draws the focused window's outline from `settings` on `layer`, for a picture that stands in for
/// a window while it opens or closes. The window's picture covers the part that reaches in under
/// it. Returns how far the outline reaches outside the window and the window's corner radius, or
/// `None` with borders off.
pub(crate) fn draw_focused_outline(
    layer: &CALayer,
    settings: &BorderSettings,
) -> Option<(f64, f64)> {
    if !settings.enabled {
        return None;
    }
    let style = Style::new(settings, &system_settings::current())?;
    let [r, g, b, a] = style.active;
    let color: Retained<CGColor> = CGColor::new_generic_rgb(r, g, b, a).into();
    with_disabled_actions(|| {
        layer.setContentsScale(2.0);
        round_like_windows(layer, style.outer_radius());
        layer.setBorderWidth(style.width + OVERLAP);
        layer.setBorderColor(Some(&color));
    });
    Some((style.width, style.radius))
}

/// A scene is a complete snapshot. Only the newest one and the set of windows
/// needing fresh bounds matter, even when many resize events arrive together.
#[derive(Debug, Default)]
struct Pending {
    scene: Option<Option<BorderScene>>,
    moved: HashSet<WindowServerId>,
}

#[derive(Clone, Debug)]
struct Inbox {
    pending: Arc<Mutex<Pending>>,
    wake: crossbeam_channel::Sender<()>,
}

impl Inbox {
    fn channel() -> (Self, crossbeam_channel::Receiver<()>) {
        let (wake, rx) = crossbeam_channel::bounded(1);
        (Self { pending: Arc::default(), wake }, rx)
    }

    fn moved(&self, id: WindowServerId) {
        if self.pending.lock().moved.insert(id) {
            let _ = self.wake.try_send(());
        }
    }
}

static MOVES_INBOX: Mutex<Option<Inbox>> = Mutex::new(None);

/// One dirty bit per window. Read its bounds after draining the batch so a late
/// notification cannot rewind the border to an earlier position.
pub fn window_moved(wsid: WindowServerId) {
    if let Some(inbox) = MOVES_INBOX.lock().as_ref() {
        inbox.moved(wsid);
    }
}

/// Dropping the handle ends the thread and releases every border window.
#[derive(Debug)]
pub struct BorderThread {
    inbox: Option<Inbox>,
}

impl BorderThread {
    pub fn spawn() -> Self {
        let (inbox, rx) = Inbox::channel();
        let pending = Arc::clone(&inbox.pending);
        let spawned = thread::Builder::new()
            .name("wave-borders".into())
            .spawn(move || run(&rx, &pending));
        if let Err(error) = spawned {
            tracing::warn!(%error, "border thread failed to start; no borders");
            return Self { inbox: None };
        }
        *MOVES_INBOX.lock() = Some(inbox.clone());
        Self { inbox: Some(inbox) }
    }

    pub fn set_scene(&self, scene: Option<BorderScene>) {
        if let Some(inbox) = &self.inbox {
            inbox.pending.lock().scene = Some(scene);
            let _ = inbox.wake.try_send(());
        }
    }

    /// Legacy frame hints only request a refresh. Requested positions may still
    /// be queued in the target app.
    pub fn follow(&mut self, frames: Vec<(WindowId, CGRect)>) {
        if let Some(inbox) = &self.inbox {
            for (wid, _) in frames {
                inbox.moved(wid.into());
            }
        }
    }
}

impl Drop for BorderThread {
    fn drop(&mut self) {
        let mut inbox = MOVES_INBOX.lock();
        if let (Some(ours), Some(registered)) = (&self.inbox, inbox.as_ref())
            && ours.wake.same_channel(&registered.wake)
        {
            *inbox = None;
        }
    }
}

fn run(rx: &crossbeam_channel::Receiver<()>, pending: &Mutex<Pending>) {
    let mut follower = BorderFollower::default();
    let mut batch = Pending::default();
    let mut changed = Vec::new();
    let read = |id| window_server::window_bounds(id).ok();
    while rx.recv().is_ok() {
        // Reuse both sets. Release the producer lock before calling WindowServer.
        std::mem::swap(&mut batch, &mut *pending.lock());
        if let Some(mut scene) = batch.scene.take() {
            if let Some(scene) = &mut scene {
                let previous =
                    follower.scene.as_ref().map_or(&[][..], |old| old.windows.as_slice());
                for window in &mut scene.windows {
                    window.refresh(previous, read);
                }
            }
            follower.set_scene(scene);
            follower.follow(None);
        } else if let Some(scene) = &mut follower.scene {
            changed.clear();
            for id in &batch.moved {
                if let Some(&index) = follower.by_server.get(id)
                    && let Some(window) = scene.windows.get_mut(index)
                    && window.refresh(&[], read)
                {
                    changed.push(index);
                }
            }
            if !changed.is_empty() {
                follower.follow(Some(&changed));
            }
        }
        batch.moved.clear();
    }
}

impl BorderedWindow {
    /// Keep the last observation through transient lookup failures, including
    /// when a new scene already contains the final destination.
    fn refresh(
        &mut self,
        previous: &[Self],
        read: impl FnOnce(WindowServerId) -> Option<CGRect>,
    ) -> bool {
        let observed = read(self.wsid)
            .filter(|frame| frame.size.width > 0. && frame.size.height > 0.)
            .or_else(|| {
                previous
                    .iter()
                    .find(|w| w.wid == self.wid && w.wsid == self.wsid)
                    .map(|w| w.frame)
            });
        if let Some(frame) = observed
            && frame != self.frame
        {
            self.frame = frame;
            return true;
        }
        false
    }
}

/// Owns the borders and keeps each on its window's current frame.
#[derive(Default)]
struct BorderFollower {
    by_server: HashMap<WindowServerId, usize>,
    borders: HashMap<WindowId, Border>,
    spare: Vec<Border>,
    scene: Option<BorderScene>,
}

impl BorderFollower {
    /// Shows `scene`, or with `None` releases every border window.
    fn set_scene(&mut self, scene: Option<BorderScene>) {
        self.by_server.clear();
        let Some(scene) = scene else {
            self.borders.clear();
            self.spare.clear();
            self.scene = None;
            return;
        };
        let Some(style) = Style::new(&scene.settings, &scene.system) else {
            self.set_scene(None);
            return;
        };
        self.by_server
            .extend(scene.windows.iter().enumerate().map(|(index, window)| (window.wsid, index)));
        let present: HashSet<_> = scene.windows.iter().map(|window| window.wid).collect();
        let focus_moved = self.scene.as_ref().is_none_or(|old| old.focused != scene.focused);
        let result = autoreleasepool(|_| -> Result<(), CgsWindowError> {
            // Windows that left the scene give their borders back to the pool.
            let gone: Vec<WindowId> =
                self.borders.keys().filter(|wid| !present.contains(*wid)).copied().collect();
            for wid in gone {
                if let Some(mut border) = self.borders.remove(&wid) {
                    border.hide();
                    if self.spare.len() < SPARE_BORDERS {
                        self.spare.push(border);
                    }
                }
            }
            for window in &scene.windows {
                let focused = scene.focused == Some(window.wid);
                match self.borders.entry(window.wid) {
                    Entry::Occupied(mut entry) => {
                        let border = entry.get_mut();
                        border.restyle(style);
                        border.set_color(style.color(focused), Some((scene.fade, FADE_CURVE)));
                        // A newly focused window is raised; keep its border just below it.
                        if focused && focus_moved {
                            border.order_below(window.wsid)?;
                        }
                    }
                    Entry::Vacant(entry) => {
                        let mut border = match self.spare.pop() {
                            Some(border) => border,
                            None => Border::new()?,
                        };
                        border.restyle(style);
                        border.set_color(style.color(focused), None);
                        // Placed before it's ordered in, so it never shows at its old spot.
                        let mut moves = Moves::default();
                        border.place(window.frame, style, &mut moves)?;
                        moves.commit();
                        border.order_below(window.wsid)?;
                        entry.insert(border);
                    }
                }
            }
            Ok(())
        });
        if let Err(error) = result {
            // Wait for the reactor's next scene rather than retrying on every tick.
            tracing::warn!(?error, "failed to update borders");
            self.set_scene(None);
            return;
        }
        self.scene = Some(scene);
    }

    /// Commit all observed positions and sizes together.
    fn follow(&mut self, changed: Option<&[usize]>) {
        let Some(scene) = &self.scene else { return };
        let Some(style) = Style::new(&scene.settings, &scene.system) else {
            return;
        };
        // One Core Animation commit and one WindowServer transaction for every border: per border,
        // the commits contend for Core Animation's lock and cost a frame with many windows.
        let result = autoreleasepool(|_| -> Result<(), CgsWindowError> {
            let mut moves = Moves::default();
            with_disabled_actions(|| -> Result<(), CgsWindowError> {
                let mut place = |window: &BorderedWindow| -> Result<(), CgsWindowError> {
                    if let Some(border) = self.borders.get_mut(&window.wid) {
                        border.place(window.frame, style, &mut moves)?;
                    }
                    Ok(())
                };
                match changed {
                    Some(indices) => indices
                        .iter()
                        .filter_map(|&i| scene.windows.get(i))
                        .try_for_each(&mut place),
                    None => scene.windows.iter().try_for_each(&mut place),
                }
            })?;
            moves.commit();
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(?error, "failed to move borders");
            self.set_scene(None);
        }
    }
}

/// One border window, hidden until it's ordered below a window.
struct Border {
    // The surface must be detached before its owning WindowServer window drops.
    surface: WindowSurface,
    window: PlainWindow,
    root: Retained<CALayer>,
    /// The border window's own frame: the target window's frame grown by the width on each side.
    frame: CGRect,
    style: Option<Style>,
    color: Option<[f64; 4]>,
}

impl Border {
    fn new() -> Result<Self, CgsWindowError> {
        let frame = CGRect::new(CGPoint::ZERO, CGSize::new(1., 1.));
        let window = PlainWindow::new(frame)?;
        window
            .set_tags(SLSWindowTags::FLOATING.bits() | SLSWindowTags::IGNORE_FOR_EVENTS.bits())?;
        window.set_resolution(2.0)?;
        window.set_opacity(false)?;
        window.clear_backing(frame.size)?;
        window.disable_shadow();
        window.set_tags(1 << 3)?;
        let root = CALayer::layer();
        with_disabled_actions(|| {
            root.setBounds(bounds(frame.size));
            root.setPosition(CGPoint::ZERO);
            root.setAnchorPoint(CGPoint::ZERO);
            root.setContentsScale(2.0);
            root.setOpaque(false);
        });
        let surface = WindowSurface::new(window.id(), bounds(frame.size), &root)?;
        surface.flush();
        Ok(Self {
            surface,
            window,
            root,
            frame,
            style: None,
            color: None,
        })
    }

    fn restyle(&mut self, style: Style) {
        if self.style == Some(style) {
            return;
        }
        with_disabled_actions(|| {
            round_like_windows(&self.root, style.outer_radius());
            self.root.setBorderWidth(style.width + OVERLAP);
        });
        // A new width or radius changes the window's shape, so `place` must redo it.
        self.frame = CGRect::ZERO;
        self.style = Some(style);
    }

    /// Changes the outline's color, fading over `fade` on its curve, or at once with `None`.
    fn set_color(&mut self, color: [f64; 4], fade: Option<(Duration, [f32; 4])>) {
        if self.color == Some(color) {
            return;
        }
        let [r, g, b, a] = color;
        let cg: Retained<CGColor> = CGColor::new_generic_rgb(r, g, b, a).into();
        match fade {
            Some((duration, [x1, y1, x2, y2])) if !duration.is_zero() => {
                CATransaction::begin();
                CATransaction::setAnimationDuration(duration.as_secs_f64());
                CATransaction::setAnimationTimingFunction(Some(
                    &CAMediaTimingFunction::functionWithControlPoints(x1, y1, x2, y2),
                ));
                self.root.setBorderColor(Some(&cg));
                CATransaction::commit();
            }
            _ => with_disabled_actions(|| self.root.setBorderColor(Some(&cg))),
        }
        self.surface.flush();
        self.color = Some(color);
    }

    /// Puts the outline around a window whose frame is `target`, once `moves` commits.
    fn place(
        &mut self,
        target: CGRect,
        style: Style,
        moves: &mut Moves,
    ) -> Result<(), CgsWindowError> {
        let w = style.width;
        let frame = CGRect::new(
            CGPoint::new(target.origin.x - w, target.origin.y - w),
            CGSize::new(target.size.width + 2. * w, target.size.height + 2. * w),
        );
        let resized = !self.frame.size.same_as(frame.size);
        if !resized && self.frame.origin.same_as(frame.origin) {
            return Ok(());
        }
        if resized {
            with_disabled_actions(|| self.root.setBounds(bounds(frame.size)));
        }
        let transaction = moves.transaction()?;
        if resized {
            // The shape is a circular rounded rect. One with the outline's own radius would shave
            // about a tenth of a pixel off the continuous curve; the window's smaller radius
            // never does, and the layer leaves the extra area clear.
            transaction.set_rounded_frame(&self.window, frame, style.radius)?;
            self.surface.set_bounds_in(transaction, bounds(frame.size));
            moves.resized = true;
        } else {
            transaction.move_window(&self.window, frame.origin);
        }
        self.frame = frame;
        Ok(())
    }

    fn order_below(&self, wsid: WindowServerId) -> Result<(), CgsWindowError> {
        self.window.set_alpha(1.0)?;
        order_just_below(self.window.id(), wsid);
        Ok(())
    }

    fn hide(&mut self) {
        if let Err(error) = self.window.order_out() {
            tracing::warn!(?error, "failed to hide a border");
        }
        // A reused border starts over: its old color must not fade into the new window's.
        self.color = None;
    }
}

/// Border moves gathered into one WindowServer transaction, opened on the first move.
#[derive(Default)]
struct Moves {
    transaction: Option<WindowTransaction>,
    /// A border changed size, so its layer's new bounds must be flushed too.
    resized: bool,
}

impl Moves {
    fn transaction(&mut self) -> Result<&WindowTransaction, CgsWindowError> {
        match &mut self.transaction {
            Some(transaction) => Ok(transaction),
            slot @ None => Ok(slot.insert(WindowTransaction::new()?)),
        }
    }

    fn commit(self) {
        if let Some(transaction) = self.transaction {
            transaction.commit();
            if self.resized {
                CATransaction::flush();
            }
        }
    }
}

fn bounds(size: CGSize) -> CGRect { CGRect::new(CGPoint::ZERO, size) }

/// Rounds `layer`'s corners to `radius` on Apple's continuous curve, the one macOS draws window
/// corners on. A circular arc of any radius leaves a sliver of background between the outline and
/// the window somewhere along the corner.
fn round_like_windows(layer: &CALayer, radius: f64) {
    // SAFETY: an immutable Core Animation string constant, initialized when the framework loads.
    let continuous = unsafe { kCACornerCurveContinuous };
    layer.setCornerRadius(radius);
    layer.setCornerCurve(continuous);
}

/// Puts border window `border` just under `target`. WindowServer orders a window against another
/// only within one level and sub-level, so the border takes its target's in the same transaction,
/// as JankyBorders does. A window kept above the normal level keeps its border just under it.
fn order_just_below(border: u32, target: WindowServerId) {
    let level = window_server::window_level(target.as_u32())
        .and_then(|level| i32::try_from(level).ok())
        .unwrap_or(0);
    let sub_level = window_server::window_sub_level(target.as_u32());
    // SAFETY: G_CONNECTION is this process's live SkyLight connection.
    let raw = unsafe { SLSTransactionCreate(*G_CONNECTION) };
    let Some(raw) = NonNull::new(raw) else {
        tracing::warn!("failed to start a transaction to order a border");
        return;
    };
    // SAFETY: SLSTransactionCreate follows the Create rule, so the transaction is ours to release.
    let transaction: CFRetained<CFType> = unsafe { CFRetained::from_raw(raw) };
    let tx = CFRetained::as_ptr(&transaction).as_ptr();
    // SAFETY: `tx` is a live transaction, and `border` is a window this connection owns.
    unsafe { SLSTransactionSetWindowLevel(tx, border, level) };
    // SAFETY: as above.
    unsafe { SLSTransactionSetWindowSubLevel(tx, border, sub_level) };
    // SAFETY: as above; `target` is only a reference point for the ordering.
    unsafe { SLSTransactionOrderWindow(tx, border, -1, target.as_u32()) };
    // SAFETY: `tx` is live until `transaction` drops after this call.
    unsafe { SLSTransactionCommit(tx, 0) };
}

/// A plain WindowServer window, released when dropped. JankyBorders makes its borders this way:
/// a compositor window from [`CgsWindow::new_compositor`] stays above every app window, so it
/// can't sit under the window it outlines.
struct PlainWindow(CgsWindow);

impl PlainWindow {
    fn new(frame: CGRect) -> Result<Self, CgsWindowError> {
        let mut region: *mut CFType = std::ptr::null_mut();
        // SAFETY: both pointers are valid for the call.
        let error = unsafe { CGSNewRegionWithRect(&frame, &mut region) };
        let region = NonNull::new(region)
            .filter(|_| error == CGError::Success)
            .ok_or(CgsWindowError::Window(error))?;
        // SAFETY: CGSNewRegionWithRect returns a region we own.
        let region: CFRetained<CFType> = unsafe { CFRetained::from_raw(region) };
        let mut wid = 0;
        // SAFETY: the region is live for the call, and `wid` is valid to write. 2 is
        // kCGBackingStoreBuffered; the window starts off screen until it's placed.
        let error = unsafe {
            SLSNewWindow(
                *G_CONNECTION,
                2,
                -9999.0,
                -9999.0,
                CFRetained::as_ptr(&region).as_ptr(),
                &mut wid,
            )
        };
        if error != CGError::Success {
            return Err(CgsWindowError::Window(error));
        }
        Ok(Self(CgsWindow::from_existing(wid)))
    }
}

impl std::ops::Deref for PlainWindow {
    type Target = CgsWindow;

    fn deref(&self) -> &CgsWindow { &self.0 }
}

impl Drop for PlainWindow {
    fn drop(&mut self) {
        // SAFETY: this connection created the window, and nothing uses it after this.
        let error = unsafe { SLSReleaseWindow(*G_CONNECTION, self.0.id()) };
        if error != CGError::Success {
            tracing::warn!(?error, "failed to release a border window");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64) -> CGRect { CGRect::new(CGPoint::new(x, 0.0), CGSize::new(100.0, 100.0)) }

    #[test]
    fn a_lagging_window_owns_its_border_through_the_last_frame() {
        let wid = WindowId::new(1, 1);
        let old = BorderedWindow {
            wid,
            wsid: wid.into(),
            frame: rect(10.),
        };
        let mut next = BorderedWindow { frame: rect(90.), ..old };
        next.refresh(&[old], |_| None);
        assert_eq!(next.frame, rect(10.));
        next.refresh(&[], |_| Some(rect(40.)));
        assert_eq!(next.frame, rect(40.));
        assert!(!next.refresh(&[], |_| None));
        assert_eq!(next.frame, rect(40.));
        let mut clamped = rect(90.);
        clamped.size.width = 98.;
        next.refresh(&[], |_| Some(clamped));
        assert_eq!(next.frame, clamped);
    }

    #[test]
    fn a_burst_of_frame_hints_needs_one_wake_and_one_read_per_window() {
        let (inbox, rx) = Inbox::channel();
        let mut worker = BorderThread { inbox: Some(inbox.clone()) };
        let wid = WindowId::new(1, 1);
        for _ in 0..240 {
            worker.follow(vec![(wid, rect(90.))]);
            inbox.moved(WindowServerId::new(2));
        }
        assert_eq!(rx.len(), 1);
        assert_eq!(inbox.pending.lock().moved.len(), 2);
        rx.recv().unwrap();
        inbox.pending.lock().moved.clear();
        inbox.moved(wid.into());
        assert_eq!(rx.len(), 1);
    }
}
