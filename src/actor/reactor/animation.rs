use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGDisplayCopyDisplayMode, CGDisplayMode};
use parking_lot::Mutex;
use tracing::{debug, trace};

use super::TransactionId;
use super::pop_in::resize::Playback;
use crate::actor::app::{AppThreadHandle, FrameMode, FrameSource, Request, WindowId, pid_t};
use crate::actor::gesture::{Context, Control};
use crate::actor::reactor::Reactor;
use crate::common::collections::{HashMap, HashSet};
use crate::common::config::AnimationEasing;
use crate::layout_engine::systems::scrolling::{
    CameraSpring, PresentedViewport, ViewportPresentation,
};
use crate::layout_engine::{LayoutId, LayoutSystem, LayoutSystemKind, VirtualWorkspaceId};
use crate::model::tx_store::WindowTxStore;
use crate::sys::display_link::DisplayLink;
use crate::sys::geometry::{Round, SameAs};
use crate::sys::power;
use crate::sys::screen::SpaceId;
use crate::sys::window_server::WindowServerId;
use crate::ui::border::BorderThread;

#[derive(Debug)]
pub struct AnimationSender {
    tx: Sender<Message>,
    control: Arc<Mutex<PresenterControl>>,
}
impl AnimationSender {
    pub fn channel() -> (Self, AnimationReceiver) {
        let (tx, commands) = crossbeam_channel::unbounded();
        let control = Arc::default();
        (
            Self {
                tx,
                control: Arc::clone(&control),
            },
            AnimationReceiver { commands, control },
        )
    }

    pub fn send(&self, message: Message) -> Result<(), crossbeam_channel::SendError<Message>> {
        self.tx.send(message)
    }

    pub fn cancel(&self, windows: Vec<WindowId>) -> Vec<(WindowId, CGRect)> {
        let mut control = self.control.lock();
        let frames = windows
            .iter()
            .filter_map(|wid| {
                let (handle, frame) = control.frames.remove(wid)?;
                handle.cancel_window_animation(*wid);
                Some((*wid, frame))
            })
            .collect();
        control.cancelled.extend(windows.iter().copied());
        let _ = self.send(Message::Stop(windows));
        frames
    }
}

#[derive(Debug, Default)]
struct PresenterControl {
    frames: HashMap<WindowId, (AppThreadHandle, CGRect)>,
    cancelled: HashSet<WindowId>,
}
impl PresenterControl {
    fn frame(&self, wid: WindowId, fallback: CGRect) -> CGRect {
        self.frames.get(&wid).map_or(fallback, |(_, frame)| *frame)
    }
}

pub struct AnimationReceiver {
    pub(super) commands: Receiver<Message>,
    control: Arc<Mutex<PresenterControl>>,
}

#[derive(Debug)]
pub enum Message {
    Replace(Animation),
    SkipToEnd(Animation),
    /// The sender has already fenced the app queue under PresenterControl.
    /// Only remove presenter state. A drag may own the queue by now.
    Stop(Vec<WindowId>),
    Camera(Box<CameraAnimation>),
    StopCamera(SpaceId),
    Displays(Vec<u32>),
    /// The windows that get borders, or `None` for no borders.
    Border(Option<crate::ui::border::BorderScene>),
}

#[derive(Debug, Default)]
pub struct AnimationManager {
    motions: Vec<Motion>,
    frames: FrameBatch,
    /// The last native refresh period on this display, also used if callbacks stall.
    refresh_period: Option<Duration>,
}

/// Display scheduling, cancellation and retirement are shared by both motion
/// policies. A display may present a viewport alongside unrelated transitions.
#[derive(Debug)]
enum Motion {
    Transition(ActiveAnimation),
    Viewport(CameraAnimation),
}

type Frame = (WindowId, CGRect, bool, TransactionId, FrameSource);

/// Reusable presenter-local batches: all motions on a display publish through
/// one lock/wake per application, and terminal leases follow that publication.
#[derive(Debug, Default)]
struct FrameBatch(HashMap<(pid_t, bool), (AppThreadHandle, Vec<Frame>)>);
impl FrameBatch {
    fn pending(&mut self, handle: &AppThreadHandle, pid: pid_t) -> Option<&mut Vec<Frame>> {
        if !handle.can_write_frames() {
            return None;
        }
        let (actor, pending) = self
            .0
            .entry((pid, handle.constrains_scrolling()))
            .or_insert_with(|| (handle.clone(), Vec::new()));
        if !actor.same_actor(handle) || !actor.can_write_frames() {
            *actor = handle.clone();
        }
        Some(pending)
    }

    fn flush(&mut self) {
        for (handle, frames) in self.0.values_mut() {
            if !frames.is_empty() {
                handle.send_interactive_frames(frames.drain(..));
            }
        }
    }
}

struct DisplayPresenter {
    manager: AnimationManager,
    link: DisplayLink,
    fallback_deadline: Instant,
}

#[derive(Debug)]
struct ActiveAnimation {
    animation: Animation,
    started: Instant,
    progress: f64,
    next_sample: Instant,
    shared_resize: Option<ResizeClock>,
    ended: bool,
}

#[derive(Debug)]
pub struct Animation {
    interval: Option<Duration>,
    duration: Duration,
    easing: AnimationEasing,
    display: u32,
    windows: Vec<PresentedWindow>,
    handled_windows: HashSet<WindowId>,
    scale: Option<f64>,
    adaptive_resize: bool,
    overlay: Option<super::pop_in::resize::Resize>,
}

#[derive(Clone, Debug)]
pub(super) struct CameraIdentity {
    pub space: SpaceId,
    pub workspace: VirtualWorkspaceId,
    pub layout: LayoutId,
}

#[derive(Debug)]
pub(super) struct ViewportHandle {
    pub identity: CameraIdentity,
    // Headless execution uses the same renderer without a presenter thread.
    pub state: Arc<Mutex<PresentedCamera>>,
    windows: Vec<WindowId>,
    pub headless: Option<CameraAnimation>,
}

#[derive(Debug)]
pub(super) struct PresentedCamera {
    viewport: PresentedViewport,
    gesture: Option<(f64, Duration)>,
    active: bool,
    stopped: bool,
}

#[derive(Debug)]
pub struct CameraAnimation {
    pub(super) presentation: ViewportPresentation,
    windows: Vec<PresentedWindow>,
    // The scale converts normalized spring tolerance to the largest pixel offset.
    movement: Option<(CameraSpring, f64)>,
    pub(super) gesture: Option<(Context, Control, f64, Duration)>,
    pub(super) active: bool,
    identity: CameraIdentity,
    events: Option<super::Sender>,
    state: Arc<Mutex<PresentedCamera>>,
    display: u32,
    animate: bool,
    scale: f64,
    store: WindowTxStore,
    interval: Option<Duration>,
    bound: Option<super::managers::ScrollingDisplayBounds>,
}

#[derive(Debug)]
struct PresentedWindow {
    handle: AppThreadHandle,
    wid: WindowId,
    wsid: Option<WindowServerId>,
    // Transitions interpolate from/to screen frames. Viewport motion translates
    // the prepared world frame in `to`; `frame` is always the last publication.
    from: CGRect,
    to: CGRect,
    frame: CGRect,
    move_from: CGPoint,
    txid: TransactionId,
    fixed: bool,
    leased: bool,
    announced: bool,
    /// Spring motion's speed, carried into the next transition when this one is interrupted.
    velocity: Velocity,
    last_paced_resize: Option<Instant>,
}

/// Derivatives in points per second. Origin + extent gives the far edge's velocity.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Velocity {
    /// At the start of the current transition.
    start: CGPoint,
    /// At the last sample.
    now: CGPoint,
    size_start: CGSize,
    size_now: CGSize,
}

/// ω·T for spring motion: a critically damped spring with angular frequency ω has covered 99.9%
/// of its distance, from rest, after T, so a transition of duration T ends within a point of its
/// target before the last frame places it exactly.
const SPRING_SETTLE: f64 = 9.23;

/// All axes of a transition share one decay calculation per display tick.
#[derive(Clone, Copy, Debug)]
struct SpringSample {
    omega: f64,
    elapsed: f64,
    decay: f64,
}

impl SpringSample {
    fn new(omega: f64, elapsed: f64) -> Self {
        Self {
            omega,
            elapsed,
            decay: (-omega * elapsed).exp(),
        }
    }

    fn axis(self, from: f64, velocity: f64, to: f64) -> (f64, f64) {
        let offset = from - to;
        let slope = velocity + self.omega * offset;
        let displacement = offset + slope * self.elapsed;
        (
            to + displacement * self.decay,
            (slope - self.omega * displacement) * self.decay,
        )
    }
}

fn spring(from: f64, v0: f64, to: f64, omega: f64, t: f64) -> (f64, f64) {
    SpringSample::new(omega, t).axis(from, v0, to)
}

#[derive(Clone, Copy, Debug)]
enum ResizeTick {
    PerApp { target: Instant, period: Duration },
    Hold,
}

/// Keep coupled tiles on the same display ticks. After detecting sustained
/// load, keep the selected cadence until this transition ends or refresh changes.
#[derive(Debug, Default)]
struct ResizeClock {
    last: Option<Instant>,
    cadence: Option<(Duration, Duration)>,
}

impl ResizeClock {
    fn for_transition(animation: &Animation) -> Option<Self> {
        if !animation.adaptive_resize || animation.interval.is_some() {
            return None;
        }
        let reshapes = animation.windows.iter().any(|w| {
            let from = w.from.size;
            let to = w.to.size;
            (from.width < to.width && from.height > to.height)
                || (from.width > to.width && from.height < to.height)
        });
        let split = matches!(animation.windows.as_slice(), [a, b]
            if super::pop_in::resize::split_bounds([(a.wid, a.from, a.to), (b.wid, b.from, b.to)]).is_some());
        (reshapes || split).then(Self::default)
    }

    fn due(&mut self, windows: &[PresentedWindow], now: Instant, period: Duration) -> bool {
        if self.cadence.is_some_and(|(base, _)| base.abs_diff(period) > base / 8) {
            self.cadence = None;
            self.last = None;
        }
        if self.cadence.is_none() {
            // Avoid introducing a cadence below roughly 60 Hz on a fast display.
            let cost = windows
                .chunk_by(|a, b| a.wid.pid == b.wid.pid)
                .filter_map(|app| {
                    let tile = app.iter().find(|w| !w.from.size.same_as(w.to.size))?;
                    tile.handle.resize_spacing(period)
                })
                .max();
            if let Some(cost) = cost {
                let mut stride = 1;
                while stride < 4
                    && period.saturating_mul(stride) < cost
                    && period.saturating_mul(stride + 1) <= Duration::from_millis(17)
                {
                    stride += 1;
                }
                self.cadence = Some((period, period.saturating_mul(stride)));
            }
        }
        if let (Some(last), Some((base, spacing))) = (self.last, self.cadence)
            && now.saturating_duration_since(last).saturating_add(base / 2) < spacing
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

#[derive(Clone, Copy)]
enum Sample<'a> {
    Transition {
        progress: f64,
        eased: f64,
        scale: Option<f64>,
        pacing: Option<ResizeTick>,
        spring: Option<SpringSample>,
    },
    Viewport {
        presentation: &'a ViewportPresentation,
        offset: f64,
        scale: f64,
        bound: Option<super::managers::ScrollingDisplayBounds>,
        movement: f64,
    },
}

impl PresentedWindow {
    fn begin(&mut self) {
        // Reconcile size at the semantic boundary. Subsequent scrolling samples
        // move the accepted AX size without reading or resizing on display ticks.
        if self.handle.constrains_scrolling() && !self.from.size.same_as(self.to.size) {
            let _ = self.handle.send(Request::set_window_frame(
                self.wid,
                CGRect::new(self.from.origin, self.to.size),
                self.txid,
                true,
            ));
        }
        if !std::mem::replace(&mut self.leased, true) {
            let _ = self.handle.send(Request::BeginWindowAnimation(self.wid, Default::default()));
        }
    }

    fn end(&mut self) {
        if std::mem::replace(&mut self.leased, false) {
            let _ = self.handle.send(Request::EndWindowAnimation(self.wid, Default::default()));
        }
    }

    fn cancel(&mut self, store: Option<&WindowTxStore>) {
        self.handle.cancel_window_animation(self.wid);
        self.detach(store);
    }

    fn detach(&mut self, store: Option<&WindowTxStore>) {
        self.leased = false;
        if let Some(store) = store
            && let Some(wsid) = self.wsid
        {
            store.clear_target_if_current(&wsid, self.txid);
        }
    }

    fn sample(&mut self, sample: Sample<'_>) -> Option<Frame> {
        let (frame, set_size, source, force) = match sample {
            Sample::Transition {
                progress,
                eased,
                spring: motion,
                scale,
                ..
            } => {
                let mut frame = interpolate_frame(self.from, self.to, eased);
                if let Some(motion) = motion {
                    let (start, v0) = (self.from.origin, self.velocity.start);
                    let (x, vx) = motion.axis(start.x, v0.x, self.to.origin.x);
                    let (y, vy) = motion.axis(start.y, v0.y, self.to.origin.y);
                    frame.origin = if progress >= 1.0 {
                        self.to.origin
                    } else {
                        CGPoint::new(x, y)
                    };
                    self.velocity.now = CGPoint::new(vx, vy);
                    // Use the same spring for both ends of each split. Restarting
                    // the extent at rest separates adjacent edges on retarget.
                    let size = self.velocity.size_start;
                    let extent = |a: f64, b: f64, v: f64| {
                        if a == b {
                            return (a, 0.);
                        }
                        let (value, velocity) = motion.axis(a, v, b);
                        let bounded = value.clamp(a.min(b), a.max(b));
                        (bounded, if bounded == value { velocity } else { 0. })
                    };
                    let (width, vw) = extent(self.from.size.width, self.to.size.width, size.width);
                    let (height, vh) =
                        extent(self.from.size.height, self.to.size.height, size.height);
                    frame.size = CGSize::new(width, height);
                    self.velocity.size_now = CGSize::new(vw, vh);
                }
                // Keep shared tile edges together during reflow. Whole-point sizes
                // avoid relaying subpixel changes to the app as the spring settles.
                frame.size = if progress >= 1.0 || self.handle.constrains_scrolling() {
                    self.to.size
                } else if self.from.size.same_as(self.to.size) {
                    self.from.size
                } else {
                    frame.size.round()
                };
                // Sample continuously but only submit distinct backing pixels.
                // The final geometry is always the exact requested rectangle.
                if progress < 1.0
                    && let Some(scale) = scale
                {
                    frame.origin.x = (frame.origin.x * scale).round() / scale;
                    frame.origin.y = (frame.origin.y * scale).round() / scale;
                }
                let frame = contain_transition_frame(self.from, self.to, frame);
                let set_size = progress >= 1.0 || !frame.size.same_as(self.frame.size);
                (frame, set_size, FrameSource::Ordinary, set_size)
            }
            Sample::Viewport {
                presentation,
                offset,
                scale,
                bound,
                movement,
            } => {
                if self.fixed && self.announced {
                    return None;
                }
                let frame = presentation.frame_at_offset(self.to, self.fixed, scale, offset);
                let mut frame = bound.map_or(frame, |bounds| bounds.apply(frame));
                frame.origin.x += self.move_from.x * movement;
                frame.origin.y += self.move_from.y * movement;
                (
                    frame,
                    !frame.size.same_as(self.frame.size),
                    FrameSource::Viewport,
                    !self.announced,
                )
            }
        };
        let changed = frame != self.frame || force;
        self.frame = frame;
        self.announced = true;
        changed.then_some((self.wid, frame, set_size, self.txid, source))
    }
}

fn stage_windows(windows: &mut [PresentedWindow], sample: Sample<'_>, frames: &mut FrameBatch) {
    for group in windows.chunk_by_mut(|a, b| {
        a.wid.pid == b.wid.pid && a.handle.constrains_scrolling() == b.handle.constrains_scrolling()
    }) {
        // chunk_by_mut never yields an empty group.
        let Some(first) = group.first() else {
            continue;
        };
        let Some(pending) = frames.pending(&first.handle, first.wid.pid) else {
            continue;
        };
        let pacing = if let Sample::Transition {
            pacing: Some(ResizeTick::PerApp { target, period }),
            ..
        } = sample
            && group.iter().any(|w| !w.from.size.same_as(w.to.size))
        {
            first.handle.resize_spacing(period).map(|spacing| (target, spacing))
        } else {
            None
        };
        let hold = matches!(sample, Sample::Transition {
            pacing: Some(ResizeTick::Hold),
            ..
        });
        pending.extend(group.iter_mut().filter_map(|window| {
            if hold && !window.from.size.same_as(window.to.size) {
                return None;
            }
            if let Some((now, spacing)) = pacing
                && !window.from.size.same_as(window.to.size)
            {
                if window
                    .last_paced_resize
                    .is_some_and(|last| now.saturating_duration_since(last) < spacing)
                {
                    return None;
                }
                let frame = window.sample(sample)?;
                window.last_paced_resize = Some(now);
                return Some(frame);
            }
            window.last_paced_resize = None;
            window.sample(sample)
        }));
    }
}

impl CameraAnimation {
    pub(super) fn sample(&mut self, now: Instant) {
        let mut frames = FrameBatch::default();
        self.sample_into(now, &mut frames);
        frames.flush();
        if !self.active {
            self.end();
        }
    }

    fn sample_into(&mut self, now: Instant, frames: &mut FrameBatch) {
        let scale = self.scale;
        if self.state.lock().stopped {
            self.stop();
        }
        if !self.active {
            return;
        }
        if let Some((context, control, total, time)) = &mut self.gesture {
            if !control.valid(context.epoch) {
                self.stop();
                return;
            }
            if let Some(motion) = control.latest(context.session)
                && motion.timestamp > *time
            {
                self.presentation.update(motion.total_x - *total, motion.timestamp);
                *total = motion.total_x;
                *time = motion.timestamp;
            }
        }
        let ongoing = self.presentation.sample(now, scale);
        let movement = self.movement.as_mut().map_or(0.0, |(spring, distance)| {
            if spring.sample(now, scale * *distance) {
                0.0
            } else {
                spring.current()
            }
        });
        if movement == 0.0 {
            self.movement = None;
        }
        stage_windows(
            &mut self.windows,
            Sample::Viewport {
                presentation: &self.presentation,
                offset: self.presentation.offset(),
                scale,
                bound: self.bound,
                movement,
            },
            frames,
        );
        self.active = ongoing || self.movement.is_some();
        self.publish_state(now);
    }

    fn publish_state(&self, now: Instant) {
        let mut state = self.state.lock();
        state.viewport = self.presentation.snapshot(now);
        state.gesture = self.gesture.as_ref().map(|(_, _, total, time)| (*total, *time));
        state.active = self.active;
    }

    fn replace(&mut self, mut previous: Option<Self>) {
        if let Some(old) = &mut previous
            && (old.identity.workspace, old.identity.layout)
                != (self.identity.workspace, self.identity.layout)
        {
            old.stop();
            previous = None;
        }
        let now = Instant::now();
        if self.animate && self.gesture.is_none() && !self.presentation.animated() {
            let (from, velocity) = if let Some(old) = &previous {
                let (from, velocity) = old.presentation.position_velocity(now);
                // Continue in the semantic viewport's rebased coordinates.
                (
                    from + self.presentation.offset() - old.presentation.offset(),
                    velocity,
                )
            } else {
                // Native frames can be clamped after parking. The viewport
                // retains its own starting position when a target changes.
                (self.presentation.offset(), 0.0)
            };
            self.presentation.retarget(from, velocity, now);
        }
        if let Some(mut old) = previous {
            let mut incoming: HashMap<_, _> = self.windows.iter_mut().map(|w| (w.wid, w)).collect();
            old.windows.retain(|old| {
                let Some(window) = incoming.remove(&old.wid) else {
                    return true;
                };
                window.frame = old.frame;
                window.leased = old.leased;
                false
            });
            old.stop();
        }
        // Retired cameras start from the retained presenter publication.
        for window in &mut self.windows {
            if self.animate && !window.fixed {
                let frame = self.presentation.frame_at_offset(
                    window.to,
                    window.fixed,
                    self.scale,
                    self.presentation.offset(),
                );
                let frame = self.bound.map_or(frame, |bounds| bounds.apply(frame));
                window.move_from = CGPoint::new(
                    window.frame.origin.x - frame.origin.x,
                    window.frame.origin.y - frame.origin.y,
                );
            }
        }
        let distance = self.windows.iter().fold(0.0_f64, |distance, window| {
            distance.max(window.move_from.x.abs()).max(window.move_from.y.abs())
        });
        self.movement = (distance > 0.25 / self.scale)
            .then(|| (CameraSpring::new(1.0, 0.0, 0.0, now), distance));
    }

    fn begin(&mut self) {
        self.windows.sort_unstable_by_key(|w| w.wid.pid);
        for window in &mut self.windows {
            window.announced = false;
            window.txid = window.wsid.map_or_else(TransactionId::default, |wsid| {
                let txid = self.store.next_txid(wsid);
                if self.gesture.is_none() && !self.presentation.gesturing() {
                    let frame = self.presentation.target_frame(window.to, window.fixed, self.scale);
                    let frame = self.bound.map_or(frame, |bounds| bounds.apply(frame));
                    self.store.insert(wsid, txid, frame);
                }
                txid
            });
            window.begin();
        }
    }

    fn cancel_windows(&mut self, windows: &[WindowId]) {
        self.windows.retain_mut(|window| {
            if windows.binary_search(&window.wid).is_ok() {
                window.cancel(Some(&self.store));
                false
            } else {
                true
            }
        });
        if self.windows.is_empty() {
            self.active = false;
        }
    }

    fn end(&mut self) {
        self.active = false;
        for window in &mut self.windows {
            window.end();
        }
    }

    pub(super) fn stop(&mut self) {
        if std::mem::replace(&mut self.active, false) {
            for window in &mut self.windows {
                window.cancel(Some(&self.store));
            }
        }
    }
}

impl Reactor {
    pub(super) fn cancel_window_presentations(&mut self, mut windows: Vec<WindowId>) {
        if windows.is_empty() {
            return;
        }
        windows.sort_unstable();
        let mut frames = Vec::new();
        for camera in self.presentations.values_mut() {
            if let Some(state) = &mut camera.headless {
                frames.extend(
                    state
                        .windows
                        .iter()
                        .filter(|w| windows.binary_search(&w.wid).is_ok())
                        .map(|w| (w.wid, w.frame)),
                );
                state.cancel_windows(&windows);
                state.publish_state(Instant::now());
            }
        }
        if let Some(tx) = &self.animation_tx {
            frames.extend(tx.cancel(windows));
        }
        for (wid, frame) in frames {
            if let Some(window) = self.state.windows.window_mut(wid) {
                window.frame_monotonic = frame;
                if let Some(wsid) = window.info.sys_id {
                    self.transaction_manager.clear_target_for_window(wsid);
                }
            }
        }
        self.commit_presentations();
    }

    pub(super) fn commit_presentations(&mut self) {
        if self.refreshes_blocked() {
            return;
        }
        let control = self.animation_tx.as_ref().map(|tx| tx.control.clone());
        let control = control.as_ref().map(|c| c.lock());
        let mut completed = Vec::new();
        for (space, camera) in &self.presentations {
            let state = camera.state.lock();
            let identity = &camera.identity;
            if let Some(ws) = self
                .layout_manager
                .layout_engine
                .workspaces_mut()
                .workspaces
                .get_mut(identity.workspace)
                && let LayoutSystemKind::Scrolling(system) = &mut ws.layout_system
            {
                system.commit_presented_viewport(identity.layout, &state.viewport);
            }
            for &wid in &camera.windows {
                let frame = if let Some(control) = &control {
                    control.frames.get(&wid).map(|(_, frame)| *frame)
                } else {
                    camera
                        .headless
                        .as_ref()
                        .and_then(|c| c.windows.iter().find(|w| w.wid == wid))
                        .map(|w| w.frame)
                };
                if let Some(frame) = frame
                    && let Some(model) = self.state.windows.window_mut(wid)
                {
                    model.frame_monotonic = frame;
                }
            }
            if let Some(session) = &mut self.viewport_gesture
                && session.workspace == identity.workspace
                && session.layout == identity.layout
                && let Some((total, time)) = state.gesture
            {
                session.applied = total;
                session.timestamp = time;
            }
            if !state.active {
                completed.push(*space);
            }
        }
        for space in completed {
            self.presentations.remove(&space);
            if self
                .viewport_gesture
                .as_ref()
                .is_some_and(|s| s.released && s.context.space == space)
            {
                self.retire_viewport_session();
            }
        }
    }

    pub(super) fn stop_camera(&mut self, space: SpaceId) {
        if let Some(mut camera) = self.presentations.remove(&space) {
            camera.state.lock().stopped = true;
            let frames = if let Some(headless) = &mut camera.headless {
                let frames = headless.windows.iter().map(|w| (w.wid, w.frame)).collect();
                headless.stop();
                frames
            } else if let Some(tx) = &self.animation_tx {
                tx.cancel(camera.windows)
            } else {
                Vec::new()
            };
            for (wid, frame) in frames {
                if let Some(window) = self.state.windows.window_mut(wid) {
                    window.frame_monotonic = frame;
                }
            }
            if let Some(tx) = &self.animation_tx {
                let _ = tx.send(Message::StopCamera(space));
            }
        }
    }

    pub(super) fn retire_presentations(&mut self) {
        let invalid: Vec<_> = self.presentations.iter().filter_map(|(space, camera)| {
            let valid = self.layout_manager.layout_engine.workspaces().active_layout_for_space(*space)
                == Some((camera.identity.workspace, camera.identity.layout))
                && self.active_spaces.contains(space)
                && self.space_state.screen_by_space(*space).is_some()
                && self.layout_manager.layout_engine.workspaces().workspaces.get(camera.identity.workspace)
                    .is_some_and(|ws| matches!(&ws.layout_system, LayoutSystemKind::Scrolling(system) if system.contains_layout(camera.identity.layout)))
                && matches!(self.mission_control_manager.mission_control_state, super::MissionControlState::Inactive);
            (!valid).then_some(*space)
        }).collect();
        for space in invalid {
            self.stop_camera(space);
        }
    }

    pub(super) fn present_camera(
        &mut self,
        space: SpaceId,
        animate: bool,
        gesture: Option<(Context, Control, f64, Duration)>,
        skip: Option<WindowId>,
    ) -> Option<HashSet<WindowId>> {
        if self.animation_tx.is_none() && gesture.is_none() && self.viewport_gesture.is_none() {
            return None;
        }
        let screen = self.space_state.screen_by_space(space)?;
        let display = screen.id.as_u32();
        let scale = screen.backing_scale;
        let screen_frames: Vec<_> =
            self.space_state.screens.iter().map(|screen| screen.frame).collect();
        let bound =
            super::managers::ScrollingDisplayBounds::for_screen(screen.frame, &screen_frames);
        let (workspace, layout) =
            self.layout_manager.layout_engine.workspaces().active_layout_for_space(space)?;
        let LayoutSystemKind::Scrolling(system) =
            &self.layout_manager.layout_engine.workspaces()[workspace].layout_system
        else {
            return None;
        };
        let (mut presentation, frames) = system.presentation(layout)?;
        let previous = self.presentations.remove(&space).and_then(|p| p.headless);
        let gesture = gesture.or_else(|| {
            self.viewport_gesture
                .as_ref()
                .filter(|s| {
                    presentation.gesturing()
                        && !s.released
                        && s.workspace == workspace
                        && s.layout == layout
                })
                .map(|s| (s.context.clone(), s.control.clone(), s.applied, s.timestamp))
        });
        let now = Instant::now();
        let control = self.animation_tx.as_ref().map(|tx| tx.control.lock());
        let windows = frames
            .into_iter()
            .filter_map(|(wid, base_frame, fixed)| {
                if Some(wid) == skip {
                    return None;
                }
                let window = self.state.windows.window(wid)?;
                let app = self.app_manager.apps.get(&wid.pid)?;
                let frame = control.as_ref().map_or(window.frame_monotonic, |control| {
                    control.frame(wid, window.frame_monotonic)
                });
                Some(PresentedWindow {
                    velocity: Velocity::default(),
                    last_paced_resize: None,
                    handle: app.handle.with_scrolling_bounds(bound),
                    wid,
                    wsid: window.info.sys_id,
                    from: window.frame_monotonic,
                    to: base_frame,
                    fixed,
                    announced: false,
                    leased: false,
                    frame,
                    move_from: CGPoint::ZERO,
                    txid: TransactionId::default(),
                })
            })
            .collect();
        drop(control);
        if !animate {
            presentation.finish();
        }
        let identity = CameraIdentity { space, workspace, layout };
        let state = Arc::new(Mutex::new(PresentedCamera {
            viewport: presentation.snapshot(now),
            gesture: None,
            active: true,
            stopped: false,
        }));
        let mut next = CameraAnimation {
            presentation,
            movement: None,
            windows,
            gesture,
            active: true,
            identity: identity.clone(),
            events: self.communication_manager.events_tx.clone(),
            state: state.clone(),
            display,
            animate,
            scale,
            store: self.transaction_manager.store.clone(),
            interval: configured_interval(self.config.settings.animation_fps),
            bound,
        };
        let previous_was_absent = previous.is_none();
        if !previous_was_absent {
            next.replace(previous);
        }
        let windows = next.windows.iter().map(|w| w.wid).collect();
        let ids = next.windows.iter().map(|w| w.wid).collect();
        self.presentations.insert(space, ViewportHandle {
            identity,
            state,
            windows: ids,
            headless: None,
        });
        if let Some(tx) = &self.animation_tx {
            let _ = tx.send(Message::Camera(Box::new(next)));
        } else {
            if previous_was_absent {
                next.replace(None);
            }
            next.begin();
            next.sample(now);
            if let Some(presentation) = self.presentations.get_mut(&space) {
                presentation.headless = Some(next);
            }
            self.commit_presentations();
        }
        Some(windows)
    }
}

const DEFAULT_PERIOD: Duration = Duration::from_nanos(16_666_667);

/// Auto has no software rate limit. A fixed interval is only for an explicit override.
fn configured_interval(fps: f64) -> Option<Duration> {
    Duration::try_from_secs_f64(fps.recip())
        .ok()
        .filter(|interval| !interval.is_zero())
}

/// Nominal period for timer fallback and Core Animation overlays. The native
/// presentation timestamps take precedence as soon as callbacks arrive.
pub(super) fn display_period(display: u32) -> Option<Duration> {
    CGDisplayCopyDisplayMode(display)
        .and_then(|mode| configured_interval(CGDisplayMode::refresh_rate(Some(&mode))))
        .filter(|period| *period <= Duration::from_millis(250))
}

fn scrolling_bounds(
    reactor: &Reactor,
    space: SpaceId,
) -> Option<super::managers::ScrollingDisplayBounds> {
    if reactor.layout_manager.layout_engine.active_layout_mode_at(space)
        != crate::common::config::LayoutMode::Scrolling
    {
        return None;
    }
    let screen = reactor.space_state.screen_by_space(space)?;
    let screens: Vec<_> = reactor.space_state.screens.iter().map(|s| s.frame).collect();
    super::managers::ScrollingDisplayBounds::for_screen(screen.frame, &screens)
}

impl AnimationManager {
    pub fn new() -> Self { Self::default() }

    /// One runner for all displays. Commands are semantic work; display wakes
    /// are bounded to one permit and each link retains only its newest timing.
    pub fn run(receiver: AnimationReceiver) {
        let AnimationReceiver { commands: rx, control } = receiver;
        let (wake, ticks) = crossbeam_channel::bounded(1);
        let mut displays: HashMap<u32, DisplayPresenter> = HashMap::default();
        let mut border: Option<BorderThread> = None;
        loop {
            let deadline = displays
                .values()
                .filter(|d| d.manager.has_work())
                .map(|d| d.fallback_deadline)
                .min();
            let timeout =
                deadline.map_or(Duration::MAX, |t| t.saturating_duration_since(Instant::now()));
            crossbeam_channel::select! {
                recv(rx) -> message => {
                    let Ok(message) = message else { break };
                    match message {
                        Message::Border(Some(scene)) => {
                            border.get_or_insert_with(BorderThread::spawn).set_scene(Some(scene));
                        }
                        Message::Border(None) => {
                            if let Some(worker) = border.take() {
                                worker.set_scene(None);
                            }
                        }
                        Message::Displays(known) => {
                            displays.retain(|display, presenter| {
                                if known.contains(display) { return true; }
                                presenter.manager.stop_all();
                                false
                            });
                        }
                        Message::StopCamera(space) => {
                            for d in displays.values_mut() {
                                for motion in &mut d.manager.motions {
                                    if let Motion::Viewport(camera) = motion && camera.identity.space == space { camera.stop(); }
                                }
                                d.manager.retire();
                            }
                        }
                        Message::Stop(mut windows) => {
                            windows.sort_unstable();
                            for d in displays.values_mut() { d.manager.detach_windows(&windows); d.manager.retire(); }
                            let mut shared = control.lock();
                            for wid in &windows { shared.cancelled.remove(wid); shared.frames.remove(wid); }
                        }
                        mut message => {
                            let display = match &message {
                                Message::Replace(a) | Message::SkipToEnd(a) => a.display,
                                Message::Camera(c) => c.display,
                                // Handled by the arms above.
                                Message::Stop(..) | Message::StopCamera(..) | Message::Displays(..) | Message::Border(..) => continue,
                            };
                            let entry = displays.entry(display).or_insert_with(|| DisplayPresenter {
                                manager: Self { refresh_period: display_period(display), ..Self::new() },
                                link: DisplayLink::for_display(display, wake.clone()),
                                fallback_deadline: Instant::now(),
                            });
                            let was_idle = !entry.manager.has_work();
                            let mut shared = control.lock();
                            let mut cancelled: Vec<_> = shared.cancelled.iter().copied().collect();
                            cancelled.sort_unstable();
                            entry.manager.detach_windows(&cancelled);
                            entry.manager.retire();
                            // A command queued before cancellation cannot resurrect its
                            // windows or replay an obsolete instant-layout target.
                            match &mut message {
                                Message::Replace(a) | Message::SkipToEnd(a) => a.windows.retain(|w| !shared.cancelled.contains(&w.wid)),
                                Message::Camera(c) => {
                                    c.windows.retain(|w| !shared.cancelled.contains(&w.wid));
                                    c.active = !c.windows.is_empty();
                                }
                                Message::Stop(..) | Message::StopCamera(..) | Message::Displays(..) | Message::Border(..) => {}
                            }
                            entry.manager.handle_message(message);
                            entry.manager.publish_frames(&mut shared, true);
                            entry.manager.retire();
                            entry.link.set_paused(!entry.manager.has_work());
                            if was_idle {
                                // Give the link a chance to supply the first target. Retargeting
                                // must never inject an extra frame between native refreshes.
                                entry.fallback_deadline = Instant::now() + entry.manager.refresh_period.unwrap_or(DEFAULT_PERIOD);
                            }
                        }
                    }
                }
                recv(ticks) -> _ => {}
                default(timeout) => {}
            }
            let now = Instant::now();
            let mut shared = control.lock();
            let cancelled: Vec<_> = {
                let mut w: Vec<_> = shared.cancelled.iter().copied().collect();
                w.sort_unstable();
                w
            };
            for DisplayPresenter {
                manager,
                link,
                fallback_deadline: deadline,
            } in displays.values_mut()
            {
                manager.detach_windows(&cancelled);
                if !manager.has_work() {
                    manager.retire();
                    link.set_paused(true);
                    continue;
                }
                let native = link.latest();
                let sample =
                    native.map(|(_, target)| target).or_else(|| (now >= *deadline).then_some(now));
                if let Some(sample) = sample {
                    if let Some((tick, _)) = native
                        && let Ok(period) =
                            Duration::try_from_secs_f64(tick.target_timestamp - tick.timestamp)
                        && !period.is_zero()
                        && period <= Duration::from_millis(250)
                    {
                        manager.refresh_period = Some(period);
                    }
                    let period = manager.refresh_period.unwrap_or(DEFAULT_PERIOD);
                    let delay = manager.tick_at(sample).unwrap_or(period);
                    // Resume fallback after three missing native refreshes.
                    *deadline = if native.is_some() {
                        sample + (period * 3).min(Duration::from_millis(250))
                    } else {
                        now + delay
                    };
                }
                manager.publish_frames(&mut shared, false);
                manager.retire();
            }
            for d in displays.values() {
                d.link.set_paused(!d.manager.has_work());
            }
            drop(shared);
        }
        for d in displays.values_mut() {
            for motion in &mut d.manager.motions {
                match motion {
                    Motion::Transition(a) => a.animation.finish_all(),
                    Motion::Viewport(c) => c.stop(),
                }
                motion.complete();
            }
        }
    }

    fn retire(&mut self) {
        self.motions.retain_mut(|motion| {
            if motion.has_work() {
                return true;
            }
            motion.complete();
            false
        });
        // Cancellation can retire the last motion before another tick releases its app handles.
        if self.motions.is_empty() {
            self.frames.0.clear();
        }
    }

    fn stop_all(&mut self) {
        for motion in &mut self.motions {
            motion.stop();
        }
        self.retire();
    }

    fn publish_frames(&self, shared: &mut PresenterControl, initialize: bool) {
        for motion in &self.motions {
            // Completed transitions yield to the app's observed geometry. Retain
            // camera publications for commit_presentations and viewport rebasing.
            let finished = matches!(motion, Motion::Transition(a) if a.is_complete());
            for w in motion.windows() {
                if finished {
                    shared.frames.remove(&w.wid);
                    continue;
                }
                let (handle, frame) =
                    shared.frames.entry(w.wid).or_insert_with(|| (w.handle.clone(), w.frame));
                *frame = w.frame;
                if initialize {
                    *handle = w.handle.clone();
                }
            }
        }
    }

    fn has_work(&self) -> bool { self.motions.iter().any(Motion::has_work) }

    fn detach_windows(&mut self, windows: &[WindowId]) {
        self.remove_windows(windows, PresentedWindow::detach);
    }

    fn stop_windows(&mut self, windows: &[WindowId]) {
        self.remove_windows(windows, PresentedWindow::cancel);
    }

    fn remove_windows(
        &mut self,
        windows: &[WindowId],
        remove: fn(&mut PresentedWindow, Option<&WindowTxStore>),
    ) {
        if windows.is_empty() {
            return;
        }
        for motion in &mut self.motions {
            motion.remove_windows(windows, remove);
        }
    }

    pub fn handle_message(&mut self, message: Message) {
        self.retire();
        match message {
            Message::Camera(mut camera) => {
                let old = self
                    .motions
                    .iter()
                    .position(
                        |m| matches!(m, Motion::Viewport(c) if c.identity.space == camera.identity.space),
                    )
                    .map(|idx| self.motions.swap_remove(idx));
                camera.replace(old.and_then(|m| match m {
                    Motion::Viewport(c) => Some(c),
                    _ => None,
                }));
                let mut windows: Vec<_> = camera.windows.iter().map(|w| w.wid).collect();
                windows.sort_unstable();
                self.stop_windows(&windows);
                camera.begin();
                self.motions.push(Motion::Viewport(*camera));
            }
            Message::Stop(mut windows) => {
                windows.sort_unstable();
                self.detach_windows(&windows);
            }
            Message::Replace(animation) => {
                if let Some(next) = ActiveAnimation::start_replacing(animation, &mut self.motions) {
                    self.motions.push(Motion::Transition(next));
                }
                self.retire();
            }
            Message::SkipToEnd(animation) => {
                self.motions.retain_mut(|m| {
                    if let Motion::Transition(a) = m {
                        a.animation.finish_all();
                        false
                    } else {
                        true
                    }
                });
                animation.skip_to_end();
            }
            // The runner handles display control before dispatching here.
            Message::StopCamera(_) | Message::Displays(_) | Message::Border(_) => {}
        }
    }

    pub fn tick_at(&mut self, now: Instant) -> Option<Duration> {
        let delay = self
            .motions
            .iter_mut()
            .filter_map(|motion| motion.sample(now, self.refresh_period, &mut self.frames))
            .min();
        self.frames.flush();
        for motion in &mut self.motions {
            motion.finish_frame();
        }
        if !self.has_work() {
            self.frames.0.clear();
        }
        delay
    }

    pub fn animate_layout(
        reactor: &mut Reactor,
        space: SpaceId,
        layout: &[(WindowId, CGRect)],
        is_resize: bool,
        skip_wid: Option<WindowId>,
        allow_animation: bool,
    ) -> bool {
        reactor.retire_presentations();
        let setting = reactor.layout_manager.layout_engine.layout_specific_animate_settings(space);
        let animate_camera = allow_animation
            && !is_resize
            && setting.unwrap_or(reactor.config.settings.animate)
            && !(setting.is_none() && power::is_low_power_mode_enabled());
        let presentation = reactor.present_camera(space, animate_camera, None, skip_wid);
        let camera = presentation.is_some();
        let presented = presentation.unwrap_or_default();
        if !animate_camera {
            let windows = layout
                .iter()
                .map(|(wid, _)| *wid)
                .filter(|wid| !presented.contains(wid))
                .collect();
            reactor.cancel_window_presentations(windows);
        }
        let Some(active_ws) =
            reactor.layout_manager.layout_engine.workspaces().active_workspace(space)
        else {
            return false;
        };
        let mut anim = Animation::new(
            reactor.config.settings.animation_fps,
            reactor.config.settings.animation_duration,
            reactor.config.settings.animation_easing,
        );
        let Some(screen) = reactor.space_state.screen_by_space(space) else {
            return false;
        };
        anim.display = screen.id.as_u32();
        let tile_screen = screen.frame;
        anim.scale = (screen.backing_scale.is_finite() && screen.backing_scale >= 1.)
            .then_some(screen.backing_scale);
        anim.adaptive_resize = reactor.config.settings.adaptive_resize && anim.interval.is_none();
        let bounds = scrolling_bounds(reactor, space);
        let mut any_frame_changed = camera;

        for &(wid, target_frame) in layout {
            if presented.contains(&wid) {
                anim.mark_handled(wid);
                continue;
            }
            if skip_wid == Some(wid) {
                anim.mark_handled(wid);
                trace!(
                    ?wid,
                    "Skipping animated layout update for window currently being dragged"
                );
                continue;
            }
            if reactor.pop_ins.is_active(wid) {
                if reactor.state.windows.workspace_for_window(wid) == Some(active_ws) {
                    anim.mark_handled(wid);
                    continue;
                }
                // A send must park the window even if its original pop-in is still running.
                reactor.pop_ins.cancel(wid);
            }

            let target_frame = target_frame.round();
            let Some(window) = reactor.state.windows.window(wid) else {
                continue;
            };
            let current_frame = window.frame_monotonic;
            let window_server_id = window.info.sys_id;
            let pending = window_server_id
                .and_then(|wsid| reactor.transaction_manager.get_target_frame(wsid));
            // Matching the observed frame cannot cancel an older, different target.
            if pending.is_some_and(|frame| frame.same_as(target_frame))
                || (pending.is_none() && target_frame.same_as(current_frame))
            {
                continue;
            }
            any_frame_changed = true;
            let txid = window_server_id
                .map(|wsid| reactor.transaction_manager.generate_next_txid(wsid))
                .unwrap_or_default();

            if !reactor.app_manager.apps.contains_key(&wid.pid) {
                debug!(?wid, "Skipping for window - app no longer exists");
                continue;
            }

            let is_active = reactor.state.windows.workspace_for_window(wid) == Some(active_ws);
            // Sending the last tile away may produce no replacement animation.
            // Fence queued samples before writing its parking position.
            if !is_active
                && animate_camera
                && let Some(tx) = &reactor.animation_tx
            {
                tx.cancel(vec![wid]);
            }

            if let Some(wsid) = window_server_id {
                reactor.transaction_manager.update_txid_entries([(wsid, txid, target_frame)]);
            }
            // Scrolling layouts constrain frames per display tick, so they keep the slide.
            let opening = is_active
                && animate_camera
                && bounds.is_none()
                && reactor.pop_ins.take_candidate(wid);
            let popping_in =
                opening && super::pop_in::try_start(reactor, space, wid, txid, target_frame);
            let Some(app_state) = reactor.app_manager.apps.get(&wid.pid) else {
                continue;
            };
            if popping_in {
                anim.mark_handled(wid);
            } else if opening {
                // A new window appears in its tile rather than sliding over from where it opened.
                anim.mark_handled(wid);
                if let Err(e) =
                    app_state.handle.send(Request::set_window_frame(wid, target_frame, txid, true))
                {
                    debug!(?wid, ?e, "Failed to send frame request for new window");
                    continue;
                }
            } else if is_active {
                trace!(?wid, ?current_frame, ?target_frame, "Animating visible window");
                let handle = if let Some(bounds) = bounds {
                    app_state.handle.with_scrolling_bounds(
                        (!reactor.layout_manager.layout_engine.is_window_floating(wid))
                            .then_some(bounds),
                    )
                } else {
                    app_state.handle.with_tile_screen(tile_screen)
                };
                anim.add_window(&handle, wid, current_frame, target_frame, txid);
            } else {
                anim.mark_handled(wid);
                trace!(
                    ?wid,
                    ?current_frame,
                    ?target_frame,
                    "Direct positioning hidden window"
                );
                if let Err(e) =
                    app_state.handle.send(Request::set_window_frame(wid, target_frame, txid, true))
                {
                    debug!(?wid, ?e, "Failed to send frame request for hidden window");
                    continue;
                }
            }

            if let Some(window) = reactor.state.windows.window_mut(wid) {
                window.frame_monotonic = target_frame;
            }
        }

        if animate_camera
            && reactor.config.settings.composited_resize
            && reactor.animation_tx.is_some()
            && !camera
            && bounds.is_none()
            && anim.interval.is_none()
            && anim.duration > Duration::ZERO
            && let [a, b] = anim.windows.as_slice()
            && [a, b]
                .iter()
                .all(|w| !reactor.layout_manager.layout_engine.is_window_floating(w.wid))
        {
            anim.overlay = super::pop_in::resize::Resize::prepare(
                [(a.wid, a.from, a.to), (b.wid, b.from, b.to)],
                anim.easing,
            );
        }
        if !anim.is_empty() {
            Self::send(reactor, anim, animate_camera);
        }

        any_frame_changed
    }

    fn send(reactor: &Reactor, anim: Animation, animate: bool) {
        let Some(tx) = &reactor.animation_tx else {
            anim.skip_to_end();
            return;
        };
        let message = if animate {
            Message::Replace(anim)
        } else {
            Message::SkipToEnd(anim)
        };
        if let Err(err) = tx.send(message) {
            match err.0 {
                Message::Replace(animation) => animation.skip_to_end(),
                Message::SkipToEnd(animation) => animation.skip_to_end(),
                Message::Stop(..)
                | Message::Camera(_)
                | Message::StopCamera(_)
                | Message::Displays(_)
                | Message::Border(_) => {}
            }
        }
    }

    pub fn instant_layout(
        reactor: &mut Reactor,
        space: SpaceId,
        layout: &[(WindowId, CGRect)],
        skip_wid: Option<WindowId>,
    ) -> bool {
        Self::instant_layout_inner(reactor, space, layout, skip_wid, false, false)
    }

    /// Place both workspaces immediately, batching unchanged sizes as position-only moves.
    ///
    /// Keep this entry point separate from `instant_layout`: layouts merely suppressed
    /// while a switch is in progress may still change window sizes and must use the
    /// full-frame request.
    pub fn workspace_switch_layout(
        reactor: &mut Reactor,
        space: SpaceId,
        layout: &[(WindowId, CGRect)],
        skip_wid: Option<WindowId>,
    ) -> bool {
        Self::instant_layout_inner(reactor, space, layout, skip_wid, true, false)
    }

    /// Restore native geometry after a display change invalidated cached frames.
    pub fn reapply_layout(
        reactor: &mut Reactor,
        space: SpaceId,
        layout: &[(WindowId, CGRect)],
        skip_wid: Option<WindowId>,
    ) -> bool {
        Self::instant_layout_inner(reactor, space, layout, skip_wid, false, true)
    }

    fn instant_layout_inner(
        reactor: &mut Reactor,
        space: SpaceId,
        layout: &[(WindowId, CGRect)],
        skip_wid: Option<WindowId>,
        position_only: bool,
        force_frames: bool,
    ) -> bool {
        reactor.cancel_window_presentations(layout.iter().map(|(wid, _)| *wid).collect());
        let bounds = scrolling_bounds(reactor, space);
        let active = reactor.layout_manager.layout_engine.workspaces().active_workspace(space);
        let mut per_app: HashMap<(pid_t, bool), _> = HashMap::default();
        let mut any_frame_changed = false;

        for &(wid, target_frame) in layout {
            if skip_wid == Some(wid) {
                trace!(?wid, "Skipping layout update for window currently being dragged");
                continue;
            }
            if reactor.pop_ins.is_active(wid) {
                // Still popping into this tile: let it finish. Anywhere else (a workspace
                // switch hides it, a display change moves it) takes the window back now.
                if !force_frames && reactor.pop_ins.is_heading_to(wid, target_frame.round()) {
                    continue;
                }
                reactor.pop_ins.cancel(wid);
            }

            let constrained = bounds.is_some()
                && active.is_some()
                && reactor.state.windows.workspace_for_window(wid) == active
                && !reactor.layout_manager.layout_engine.is_window_floating(wid);
            let window_store = &mut reactor.state.windows;
            let Some(window) = window_store.window_mut(wid) else {
                debug!(?wid, "Skipping layout - window no longer exists");
                continue;
            };
            let target_frame = target_frame.round();
            let current_frame = window.frame_monotonic;
            if !force_frames && target_frame.same_as(current_frame) {
                continue;
            }
            if !force_frames
                && let Some(wsid) = window.info.sys_id
                && reactor
                    .transaction_manager
                    .get_target_frame(wsid)
                    .is_some_and(|pending| pending.same_as(target_frame))
            {
                trace!(?wid, ?target_frame, "Skipping redundant instant layout request");
                continue;
            }
            any_frame_changed = true;
            trace!(
                ?wid,
                ?current_frame,
                ?target_frame,
                "Instant workspace positioning"
            );

            let size_unchanged = !force_frames && current_frame.size.same_as(target_frame.size);
            window.frame_monotonic = target_frame;
            let (frames, positions, first_wsid) = per_app
                .entry((wid.pid, constrained))
                .or_insert_with(|| (Vec::new(), Vec::new(), None));
            *first_wsid = first_wsid.or(window.info.sys_id);
            if position_only && size_unchanged {
                positions.push((wid, target_frame));
            } else {
                frames.push((wid, target_frame));
            }
        }

        for ((pid, constrained), (frames, positions, first_wsid)) in per_app {
            let Some(app_state) = reactor.app_manager.apps.get(&pid) else {
                debug!(?pid, "Skipping layout update for app - app no longer exists");
                continue;
            };

            let handle = app_state.handle.with_scrolling_bounds(bounds.filter(|_| constrained));

            let txid = first_wsid
                .map(|wsid| reactor.transaction_manager.generate_next_txid(wsid))
                .unwrap_or_default();
            for wid in frames.iter().map(|(wid, _)| wid).chain(positions.iter().map(|(wid, _)| wid))
            {
                if let Some(window) = reactor.state.windows.window(*wid)
                    && let Some(wsid) = window.info.sys_id
                {
                    reactor.transaction_manager.store_txid(wsid, txid, window.frame_monotonic);
                }
            }
            let requests = [
                (!positions.is_empty()).then(|| {
                    Request::SetWindowFrames(
                        positions,
                        txid,
                        FrameMode::Position,
                        true,
                        Default::default(),
                    )
                }),
                (!frames.is_empty()).then(|| {
                    Request::SetWindowFrames(
                        frames,
                        txid,
                        FrameMode::Full,
                        true,
                        Default::default(),
                    )
                }),
            ];
            for request in requests.into_iter().flatten() {
                if let Err(e) = handle.send(request) {
                    debug!(
                        ?pid,
                        ?e,
                        "Failed to send instant layout request - app may have quit"
                    );
                    break;
                }
            }
        }

        any_frame_changed
    }
}

impl Motion {
    fn windows(&self) -> &[PresentedWindow] {
        match self {
            Self::Transition(a) => &a.animation.windows,
            Self::Viewport(c) => &c.windows,
        }
    }

    fn windows_mut(&mut self) -> &mut Vec<PresentedWindow> {
        match self {
            Self::Transition(a) => &mut a.animation.windows,
            Self::Viewport(c) => &mut c.windows,
        }
    }

    fn store(&self) -> Option<WindowTxStore> {
        match self {
            Self::Transition(_) => None,
            Self::Viewport(c) => Some(c.store.clone()),
        }
    }

    fn remove_windows(
        &mut self,
        windows: &[WindowId],
        remove: fn(&mut PresentedWindow, Option<&WindowTxStore>),
    ) {
        let store = self.store();
        let before = self.windows().len();
        self.windows_mut().retain_mut(|window| {
            if windows.binary_search(&window.wid).is_ok() {
                remove(window, store.as_ref());
                false
            } else {
                true
            }
        });
        if let Self::Transition(active) = self
            && active.animation.windows.len() != before
        {
            active.animation.overlay = None;
        }
        if let Self::Viewport(c) = self
            && c.windows.is_empty()
        {
            c.active = false;
        }
    }

    fn stop(&mut self) {
        let store = self.store();
        for window in self.windows_mut().iter_mut() {
            window.cancel(store.as_ref());
        }
        self.windows_mut().clear();
        if let Self::Viewport(c) = self {
            c.active = false;
        }
    }

    fn has_work(&self) -> bool {
        match self {
            Self::Transition(a) => !a.animation.is_empty() && !a.is_complete(),
            Self::Viewport(c) => c.active,
        }
    }

    fn sample(
        &mut self,
        now: Instant,
        refresh: Option<Duration>,
        frames: &mut FrameBatch,
    ) -> Option<Duration> {
        let period = refresh.unwrap_or(DEFAULT_PERIOD);
        match self {
            Self::Viewport(c) => {
                c.sample_into(now, frames);
                c.active.then_some(c.interval.unwrap_or(period))
            }
            Self::Transition(a) => {
                if a.animation.is_empty() || a.is_complete() {
                    return None;
                }
                let interval = a.animation.interval.unwrap_or(period);
                if let Some(cap) = a.animation.interval {
                    // Round a capped sample to the nearest native refresh. Advance past
                    // every missed deadline, including the one within half a tick.
                    let slack = refresh.map_or(Duration::from_micros(1), |d| d.min(cap) / 2);
                    let cutoff = now + slack;
                    if cutoff < a.next_sample
                        && now.saturating_duration_since(a.started) < a.animation.duration
                    {
                        return Some(a.next_sample - now);
                    }
                    let late = cutoff.saturating_duration_since(a.next_sample);
                    let steps = late.as_nanos() / cap.as_nanos() + 1;
                    a.next_sample = u32::try_from(steps)
                        .ok()
                        .and_then(|count| cap.checked_mul(count))
                        .and_then(|advance| a.next_sample.checked_add(advance))
                        .unwrap_or_else(|| now + cap);
                } else {
                    // Native callbacks already carry their presentation time. A second
                    // pacing grid here would drop samples as refresh rates change.
                    if now <= a.next_sample {
                        return Some(period);
                    }
                    a.next_sample = now;
                }
                a.send_frame(now, interval, frames);
                (!a.is_complete()).then_some(interval)
            }
        }
    }

    fn finish_frame(&mut self) {
        match self {
            Self::Transition(a) if a.is_complete() && !a.ended => {
                a.animation.end();
                if let Some(overlay) = a.animation.overlay.take() {
                    overlay.land();
                }
                a.ended = true;
            }
            Self::Viewport(c) if !c.active => c.end(),
            _ => {}
        }
    }

    fn complete(&mut self) {
        match self {
            Self::Transition(_) => {}
            Self::Viewport(c) => {
                c.publish_state(Instant::now());
                if let Some(events) = c.events.take() {
                    events.send(super::Event::CameraFinished);
                }
            }
        }
    }
}

impl ActiveAnimation {
    #[cfg(test)]
    fn start(animation: Animation) -> Option<Self> { Self::start_replacing(animation, &mut []) }

    // Keep untouched windows on their existing clocks, including any FPS
    // deadline. Only windows getting a new destination join the new group.
    fn start_replacing(mut animation: Animation, motions: &mut [Motion]) -> Option<Self> {
        if !motions.is_empty() {
            let mut unchanged = HashSet::default();
            let mut incoming: HashMap<_, _> =
                animation.windows.iter_mut().map(|w| (w.wid, w)).collect();
            for motion in motions {
                let Motion::Transition(active) = motion else { continue };
                let before = active.animation.windows.len();
                active.animation.windows.retain_mut(|old| {
                    if let Some(window) = incoming.remove(&old.wid) {
                        if old.to == window.to
                            && old.handle.same_actor(&window.handle)
                            && old.handle.can_write_frames()
                            && old.handle.constrains_scrolling()
                                == window.handle.constrains_scrolling()
                        {
                            old.txid = window.txid;
                            old.handle = window.handle.clone();
                            unchanged.insert(old.wid);
                            return true;
                        }
                        window.from = old.frame;
                        window.frame = old.frame;
                        window.leased = old.leased;
                        window.velocity = old.velocity;
                        window.velocity.start = old.velocity.now;
                        window.velocity.size_start = old.velocity.size_now;
                        false
                    } else if animation.handled_windows.contains(&old.wid) {
                        old.cancel(None);
                        false
                    } else {
                        true
                    }
                });
                if active.animation.windows.len() != before {
                    active.animation.overlay = None;
                    animation.overlay = None;
                }
            }
            if !unchanged.is_empty() {
                animation.windows.retain(|w| !unchanged.contains(&w.wid));
                animation.overlay = None;
            }
        }
        if animation.is_empty() {
            return None;
        }
        animation.windows.sort_unstable_by_key(|w| w.wid.pid);
        for window in &mut animation.windows {
            if !window.leased {
                window.begin();
            }
        }
        let started = Instant::now();
        let next_sample = started + animation.interval.unwrap_or_default();
        Some(Self {
            shared_resize: ResizeClock::for_transition(&animation),
            animation,
            started,
            progress: 0.0,
            next_sample,
            ended: false,
        })
    }

    fn send_frame(&mut self, now: Instant, interval: Duration, frames: &mut FrameBatch) {
        if let Some(overlay) = &self.animation.overlay {
            if self.progress == 0.0 {
                let elapsed = now.saturating_duration_since(self.started);
                match overlay.poll_start(self.animation.duration, elapsed, interval) {
                    Playback::Pending => return,
                    Playback::Live => self.animation.overlay = None,
                    Playback::Started => {}
                }
            } else if !overlay.running() {
                self.animation.overlay = None;
            }
        }
        // The clock starts one frame before the first frame, not when the move was asked for:
        // the first tick can come a frame or more later, and the first frame would then skip
        // the start of the curve and jump.
        if self.progress == 0.0 {
            self.started = now.checked_sub(interval).unwrap_or(now);
        }
        let t = if self.animation.duration.is_zero() {
            1.0
        } else {
            (now.saturating_duration_since(self.started).as_secs_f64()
                / self.animation.duration.as_secs_f64())
            .clamp(0.0, 1.0)
        };
        let t = t.max(self.progress);
        let pacing = if !self.animation.adaptive_resize
            || self.animation.interval.is_some()
            || t >= 1.0
            || self.animation.overlay.is_some()
        {
            None
        } else if let Some(clock) = &mut self.shared_resize {
            (!clock.due(&self.animation.windows, now, interval)).then_some(ResizeTick::Hold)
        } else {
            Some(ResizeTick::PerApp { target: now, period: interval })
        };
        self.animation.stage_with_budget(t, frames, pacing);
        self.progress = t;
    }

    fn is_complete(&self) -> bool { self.progress >= 1.0 }
}

impl Animation {
    pub(super) fn new(fps: f64, duration: f64, easing: AnimationEasing) -> Self {
        let interval = configured_interval(fps);
        Self {
            interval,
            duration: Duration::from_secs_f64(duration),
            easing,
            display: 0,
            windows: vec![],
            handled_windows: HashSet::default(),
            scale: None,
            adaptive_resize: false,
            overlay: None,
        }
    }

    fn add_window(
        &mut self,
        handle: &AppThreadHandle,
        wid: WindowId,
        start: CGRect,
        finish: CGRect,
        txid: TransactionId,
    ) {
        self.windows.push(PresentedWindow {
            velocity: Velocity::default(),
            last_paced_resize: None,
            handle: handle.clone(),
            wid,
            wsid: None,
            from: start,
            to: finish,
            fixed: false,
            announced: false,
            frame: start,
            move_from: CGPoint::ZERO,
            txid,
            leased: false,
        });
    }

    fn mark_handled(&mut self, wid: WindowId) { self.handled_windows.insert(wid); }

    pub fn skip_to_end(&self) {
        for window in &self.windows {
            _ = window.handle.send(Request::set_window_frame(
                window.wid,
                window.to,
                window.txid,
                true,
            ));
        }
    }

    fn is_empty(&self) -> bool { self.windows.is_empty() }

    fn finish_all(&mut self) {
        let mut frames = FrameBatch::default();
        self.stage_frame(1.0, &mut frames);
        frames.flush();
        self.end();
    }

    fn stage_frame(&mut self, t: f64, frames: &mut FrameBatch) {
        self.stage_with_budget(t, frames, None);
    }

    fn stage_with_budget(&mut self, t: f64, frames: &mut FrameBatch, pacing: Option<ResizeTick>) {
        let duration = self.duration.as_secs_f64();
        let spring = (self.easing == AnimationEasing::Spring && duration > 0.0)
            .then(|| SpringSample::new(SPRING_SETTLE / duration, t * duration));
        let sample = Sample::Transition {
            progress: t,
            eased: if spring.is_some() {
                t
            } else {
                ease(self.easing, t)
            },
            scale: self.scale,
            pacing,
            spring,
        };
        if t < 1.0 && self.overlay.is_some() {
            // Keep cancellation and retargeting anchored to the visual motion.
            // Only the final frame goes to AX while the snapshots are active.
            for window in &mut self.windows {
                window.sample(sample);
            }
        } else {
            stage_windows(&mut self.windows, sample, frames);
        }
    }

    fn end(&mut self) {
        for window in &mut self.windows {
            window.end();
        }
    }
}

#[cfg(test)]
fn get_frame(a: CGRect, b: CGRect, t: f64) -> CGRect {
    interpolate_frame(a, b, ease(AnimationEasing::EaseInOut, t))
}

fn interpolate_frame(a: CGRect, b: CGRect, s: f64) -> CGRect {
    CGRect {
        origin: CGPoint {
            x: blend(a.origin.x, b.origin.x, s),
            y: blend(a.origin.y, b.origin.y, s),
        },
        size: CGSize {
            width: blend(a.size.width, b.size.width, s),
            height: blend(a.size.height, b.size.height, s),
        },
    }
}

/// Keep interrupted springs inside the union of their endpoints. Otherwise AX can
/// clamp a transient overshoot at the screen edge and cause a visible jump.
fn contain_transition_frame(from: CGRect, to: CGRect, mut frame: CGRect) -> CGRect {
    let contain = |origin: f64, len: f64, a: f64, a_len: f64, b: f64, b_len: f64| {
        let max = (a + a_len).max(b + b_len) - len;
        origin.min(max).max(a.min(b))
    };
    frame.origin.x = contain(
        frame.origin.x,
        frame.size.width,
        from.origin.x,
        from.size.width,
        to.origin.x,
        to.size.width,
    );
    frame.origin.y = contain(
        frame.origin.y,
        frame.size.height,
        from.origin.y,
        from.size.height,
        to.origin.y,
        to.size.height,
    );
    frame
}

/// Maps time progress `t` (0..=1) to distance progress using the curves from
/// easings.net. Each family is defined once as its "in" curve; "out" and
/// "in-out" are derived from it. `EaseInOut` is wave's original curve.
pub(super) fn ease(easing: AnimationEasing, t: f64) -> f64 {
    use AnimationEasing::*;
    let t = t.clamp(0.0, 1.0);
    let ease_out = |ease_in: fn(f64) -> f64| 1.0 - ease_in(1.0 - t);
    let ease_in_out = |ease_in: fn(f64) -> f64| {
        if t < 0.5 {
            ease_in(2.0 * t) / 2.0
        } else {
            1.0 - ease_in(2.0 - 2.0 * t) / 2.0
        }
    };
    match easing {
        Spring => {
            let from_rest = |t: f64| spring(0.0, 0.0, 1.0, SPRING_SETTLE, t).0;
            from_rest(t) / from_rest(1.0)
        }
        Linear => t,
        EaseInSine => sine(t),
        EaseOutSine => ease_out(sine),
        EaseInOutSine => ease_in_out(sine),
        EaseInQuad => quad(t),
        EaseOutQuad => ease_out(quad),
        EaseInOutQuad => ease_in_out(quad),
        EaseInCubic => cubic(t),
        EaseOutCubic => ease_out(cubic),
        EaseInOutCubic => ease_in_out(cubic),
        EaseInQuart => quart(t),
        EaseOutQuart => ease_out(quart),
        EaseInOutQuart => ease_in_out(quart),
        EaseInQuint => quint(t),
        EaseOutQuint => ease_out(quint),
        EaseInOutQuint => ease_in_out(quint),
        EaseInExpo => expo(t),
        EaseOutExpo => ease_out(expo),
        EaseInOutExpo => ease_in_out(expo),
        EaseInCirc => circ(t),
        EaseOutCirc => ease_out(circ),
        EaseInOut | EaseInOutCirc => ease_in_out(circ),
    }
}

fn sine(t: f64) -> f64 { 1.0 - (t * std::f64::consts::FRAC_PI_2).cos() }
fn quad(t: f64) -> f64 { t.powi(2) }
fn cubic(t: f64) -> f64 { t.powi(3) }
fn quart(t: f64) -> f64 { t.powi(4) }
fn quint(t: f64) -> f64 { t.powi(5) }
// 2^(10t - 10) is 1/1024 at t = 0, so pin the start to exactly zero.
fn expo(t: f64) -> f64 {
    if t == 0.0 {
        0.0
    } else {
        2f64.powf(10.0 * t - 10.0)
    }
}
fn circ(t: f64) -> f64 { 1.0 - (1.0 - t * t).sqrt() }

fn blend(a: f64, b: f64, s: f64) -> f64 { (1.0 - s) * a + s * b }

#[cfg(test)]
mod tests {
    use objc2_core_foundation::{CGPoint, CGSize};

    use super::*;

    fn rect(origin_x: f64, origin_y: f64, width: f64, height: f64) -> CGRect {
        CGRect::new(CGPoint::new(origin_x, origin_y), CGSize::new(width, height))
    }

    mod interruption_tests {
        use super::*;

        #[test]
        fn modifier_drag_starts_at_the_interrupted_frame() {
            use crate::actor::drag::{DragMotion, MouseButton};
            use crate::actor::reactor::{Event, testing};
            use crate::common::config::MouseAction;
            use crate::sys::window_server::TEST_CURSOR_WINDOW;

            let (mut apps, mut reactor) = testing::test_context();
            let space = SpaceId::new(1);
            reactor.handle_event(testing::space_state_event(
                vec![rect(0., 0., 1800., 900.)],
                vec![Some(space)],
            ));
            apps.make_app_and_settle(&mut reactor, 1, testing::make_windows(1));
            let id = *apps.windows.keys().next().unwrap();
            let (tx, _rx) = AnimationSender::channel();
            let handle = reactor.app_manager.apps.get(&id.pid).unwrap().handle.clone();
            // Model the interval between scheduling a destination and reaching it.
            reactor.state.windows.window_mut(id).unwrap().frame_monotonic =
                rect(900., 0., 400., 500.);
            let presented = rect(300., 0., 400., 500.);
            tx.control.lock().frames.insert(id, (handle, presented));
            reactor.animation_tx = Some(tx);
            TEST_CURSOR_WINDOW.with(|w| w.set(Some(reactor.test_window_server_id(id))));
            reactor.handle_event(Event::ModifierMouseDown {
                button: MouseButton::Left,
                point: CGPoint::new(500., 100.),
                action: MouseAction::Move,
            });
            TEST_CURSOR_WINDOW.with(|w| w.set(None));
            reactor.drag_manager.actor.motion(DragMotion {
                point: CGPoint::new(502., 100.),
            });
            let (_, out) = reactor.drag_manager.actor.interactive_update().unwrap();
            assert_eq!(out.origin.x, presented.origin.x + 2.);
        }

        #[test]
        fn stop_delivered_after_drag_publication_preserves_the_drag() {
            let (handle, mut rx) = AppThreadHandle::channel();
            let (sender, commands) = AnimationSender::channel();
            let mut manager = AnimationManager::new();
            let id = WindowId::new(1, 1);
            let start = rect(300., 0., 400., 500.);
            manager.handle_message(Message::Replace(animation(
                &handle,
                id,
                start,
                rect(900., 0., 400., 500.),
            )));
            manager.publish_frames(&mut sender.control.lock(), true);
            sender.cancel(vec![id]);
            // The reactor can publish the drag before the presenter processes Stop.
            let drag = rect(302., 0., 400., 500.);
            handle.send_interactive_frame(
                id,
                drag,
                false,
                TransactionId::default(),
                FrameSource::Drag,
            );
            manager.handle_message(commands.commands.try_recv().unwrap());
            let messages = collect_requests(&mut rx);
            assert!(
                messages
                    .iter()
                    .any(|r| matches!(r,Observed::Frame{frame, ..} if *frame == drag)),
                "missing drag frame: {messages:?}"
            );
        }

        // At 120 Hz a 300 ms transition lasts 36 refreshes.
        #[test]
        fn retargeted_tiles_keep_their_shared_edge() {
            let (handle, _rx) = AppThreadHandle::channel();
            let pair = |a, b| {
                let mut anim = Animation::new(0., 0.3, AnimationEasing::Spring);
                anim.add_window(
                    &handle,
                    WindowId::new(1, 1),
                    rect(0., 0., a, 500.),
                    rect(0., 0., b, 500.),
                    TransactionId::default(),
                );
                anim.add_window(
                    &handle,
                    WindowId::new(1, 2),
                    rect(a, 0., 400., 500.),
                    rect(b, 0., 400., 500.),
                    TransactionId::default(),
                );
                anim
            };
            let mut first = ActiveAnimation::start(pair(400., 900.)).unwrap();
            let mut frames = FrameBatch::default();
            first.animation.stage_frame(4. / 36., &mut frames);
            frames.flush();
            let mut next =
                ActiveAnimation::start_replacing(pair(900., 1100.), &mut [Motion::Transition(
                    first,
                )])
                .unwrap();
            let mut peak = 0.0f64;
            for i in 1..=36 {
                next.animation.stage_frame(f64::from(i) / 36., &mut frames);
                let windows = &next.animation.windows;
                let left = windows.iter().find(|w| w.wid == WindowId::new(1, 1)).unwrap();
                let right = windows.iter().find(|w| w.wid == WindowId::new(1, 2)).unwrap();
                let gap = right.frame.origin.x - left.frame.max().x;
                peak = peak.max(gap.abs());
                frames.flush();
            }
            assert!(peak <= 1., "peak edge error {peak:.2} points");
            assert!(next.animation.windows.iter().all(|w| w.frame == w.to));
        }

        #[test]
        fn unrelated_command_preserves_resize_progress() {
            let (handle, _rx) = AppThreadHandle::channel();
            let tile = |id, y| {
                let mut anim = Animation::new(0., 0.3, AnimationEasing::Spring);
                anim.add_window(
                    &handle,
                    WindowId::new(1, id),
                    rect(0., y, 400., 500.),
                    rect(0., y, 900., 500.),
                    TransactionId::default(),
                );
                anim
            };
            let mut manager = AnimationManager::new();
            let period = Duration::from_secs_f64(1. / 120.);
            manager.refresh_period = Some(period);
            manager.handle_message(Message::Replace(tile(1, 0.)));
            let start = transition_state(&manager).unwrap().started;
            manager.tick_at(start + period);
            manager.tick_at(start + 4 * period);
            manager.handle_message(Message::Replace(tile(2, 500.)));
            manager.handle_message(Message::Replace(tile(1, 0.)));
            manager.tick_at(start + 5 * period);
            let original = transition_state(&manager).unwrap();
            assert_eq!(original.started, start);
            let actual = original.animation.windows[0].frame.size.width;
            let mut frames = FrameBatch::default();
            let mut baseline = tile(1, 0.);
            baseline.stage_frame(5. / 36., &mut frames);
            let expected = baseline.windows[0].frame.size.width;
            assert!(
                (actual - expected).abs() <= 1.,
                "width {actual}, uninterrupted {expected}"
            );
            let mut control = PresenterControl::default();
            manager.publish_frames(&mut control, true);
            manager.tick_at(start + Duration::from_millis(300));
            manager.publish_frames(&mut control, false);
            manager.retire();
            assert!(!control.frames.contains_key(&WindowId::new(1, 1)));
            assert!(animation_contains(&manager, WindowId::new(1, 2)));
            manager.tick_at(start + Duration::from_millis(340));
            assert!(!manager.has_work());
        }
    }

    #[test]
    fn pixel_aligned_moves_avoid_duplicates_and_land_at_every_refresh_rate() {
        for hz in [60., 120., 240.] {
            let (handle, mut rx) = AppThreadHandle::channel();
            let mut a = Animation::new(0., 0.22, AnimationEasing::Spring);
            a.scale = Some(2.);
            let start = rect(0., 0., 400., 300.);
            let dest = rect(3., 0., 400., 300.);
            a.add_window(
                &handle,
                WindowId::new(1, 1),
                start,
                dest,
                TransactionId::default(),
            );
            let mut batch = FrameBatch::default();
            let mut last = start;
            let mut count = 0;
            for tick in 1..=54 {
                let t = (f64::from(tick) / (0.22 * hz)).min(1.);
                a.stage_frame(t, &mut batch);
                batch.flush();
                for msg in collect_requests(&mut rx) {
                    let Observed::Frame { frame, .. } = msg else {
                        panic!("expected only frame updates")
                    };
                    assert_eq!((frame.origin.x * 2.).fract(), 0.);
                    if t < 1. {
                        assert_ne!(last, frame);
                    }
                    last = frame;
                    count += 1;
                }
                if t == 1. {
                    break;
                }
            }
            assert!(count <= 7);
            assert_eq!(last, dest);
        }
    }

    #[test]
    fn adaptive_sampling_skips_only_slow_intermediate_resizes_and_recovers() {
        let (slow, mut rx) = AppThreadHandle::channel();
        let (fast, mut other) = AppThreadHandle::channel();
        for _ in 0..3 {
            slow.record_test_resize(Duration::from_millis(12));
        }
        let mut a = Animation::new(0., 0.048, AnimationEasing::Linear);
        a.adaptive_resize = true;
        for (pid, handle) in [(1, &slow), (2, &fast)] {
            a.add_window(
                handle,
                WindowId::new(pid, 1),
                rect(0., 0., 100., 200.),
                rect(0., 0., 400., 200.),
                TransactionId::default(),
            );
        }
        let mut active = ActiveAnimation::start(a).unwrap();
        let start = active.started;
        let period = Duration::from_millis(8);
        let mut batch = FrameBatch::default();
        collect_requests(&mut rx);
        collect_requests(&mut other);
        for n in 1..=6 {
            if n == 4 {
                slow.record_test_resize(Duration::from_millis(1));
            }
            if n == 5 {
                for _ in 0..3 {
                    slow.record_test_resize(Duration::from_millis(12));
                }
            }
            active.send_frame(start + period * n, period, &mut batch);
            batch.flush();
            assert_eq!(collect_requests(&mut other).len(), 1);
            let slow_frames = collect_requests(&mut rx);
            assert_eq!(slow_frames.len(), usize::from(n != 2));
            if n == 6 {
                assert!(
                    matches!(slow_frames.as_slice(),[Observed::Frame { frame,.. }] if frame.size.width == 400.)
                );
            }
        }
    }

    #[test]
    fn sustained_resize_cost_never_throttles_same_app_translation() {
        let (handle, mut rx) = AppThreadHandle::channel();
        for _ in 0..3 {
            handle.record_test_resize(Duration::from_millis(21));
        }
        let mut a = Animation::new(0., 0.040, AnimationEasing::Linear);
        a.adaptive_resize = true;
        let resize = WindowId::new(1, 1);
        let moved = WindowId::new(1, 2);
        for (wid, target) in [
            (resize, rect(0., 0., 500., 200.)),
            (moved, rect(200., 0., 100., 200.)),
        ] {
            a.add_window(
                &handle,
                wid,
                rect(0., 0., 100., 200.),
                target,
                TransactionId::default(),
            );
        }
        let mut active = ActiveAnimation::start(a).unwrap();
        let start = active.started;
        let mut batch = FrameBatch::default();
        collect_requests(&mut rx);
        let mut resizes = Vec::new();
        for n in 1..=10 {
            let period = Duration::from_millis(4);
            active.send_frame(start + period * n, period, &mut batch);
            batch.flush();
            let frames = collect_requests(&mut rx);
            assert!(
                frames.iter().any(|f| matches!(f, Observed::Frame { wid, .. } if *wid == moved)),
                "missing move at {n}"
            );
            if frames
                .iter()
                .any(|f| matches!(f, Observed::Frame { wid, .. } if *wid == resize))
            {
                resizes.push(n);
            }
        }
        assert_eq!(resizes, [1, 5, 9, 10]);
    }

    #[test]
    fn adaptive_reshape_shares_a_steady_cadence_across_apps_and_lands_on_time() {
        let (slow, mut left) = AppThreadHandle::channel();
        let (fast, mut right) = AppThreadHandle::channel();
        let mut a = Animation::new(0., 0.048, AnimationEasing::Linear);
        a.adaptive_resize = true;
        for _ in 0..3 {
            slow.record_test_resize(Duration::from_millis(10));
            fast.record_test_resize(Duration::from_millis(1));
        }
        let first = rect(0., 0., 700., 300.);
        let last = rect(0., 0., 300., 700.);
        let other = rect(310., 0., 690., 700.);
        a.add_window(&slow, WindowId::new(1, 1), first, last, TransactionId::default());
        a.add_window(
            &fast,
            WindowId::new(2, 1),
            rect(710., 0., 290., 300.),
            other,
            TransactionId::default(),
        );
        let mut active = ActiveAnimation::start(a).unwrap();
        let start = active.started;
        let mut batch = FrameBatch::default();
        collect_requests(&mut left);
        collect_requests(&mut right);
        let mut sent = Vec::new();
        for n in 1..=12 {
            let period = Duration::from_millis(4);
            let jitter = if n % 2 == 1 {
                Duration::ZERO
            } else {
                Duration::from_micros(120)
            };
            if n == 5 {
                slow.record_test_resize(Duration::from_millis(1));
            }
            let now = start + period * n + jitter;
            active.send_frame(now, period, &mut batch);
            batch.flush();
            let a = collect_requests(&mut left);
            let b = collect_requests(&mut right);
            assert_eq!(a.len(), b.len(), "split advanced on only one side at tick {n}");
            if let ([Observed::Frame { frame: x, .. }], [Observed::Frame { frame: y, .. }]) =
                (a.as_slice(), b.as_slice())
            {
                assert!((y.origin.x - x.max().x - 10.).abs() <= 1.);
                sent.push(n);
                if n == 12 {
                    assert_eq!((*x, *y), (last, other));
                }
            }
        }
        assert_eq!(sent, [1, 4, 7, 10, 12]);
    }

    #[test]
    fn shared_split_tracks_display_changes_and_skips_missed_ticks() {
        let (handle, _rx) = AppThreadHandle::channel();
        for _ in 0..3 {
            handle.record_test_resize(Duration::from_millis(18));
        }
        let mut a = Animation::new(0., 0.22, AnimationEasing::Spring);
        a.add_window(
            &handle,
            WindowId::new(1, 1),
            rect(0., 0., 400., 500.),
            rect(0., 0., 700., 500.),
            TransactionId::default(),
        );
        a.add_window(
            &handle,
            WindowId::new(1, 2),
            rect(410., 0., 600., 500.),
            rect(710., 0., 300., 500.),
            TransactionId::default(),
        );
        assert!(ResizeClock::for_transition(&a).is_none());
        a.adaptive_resize = true;
        let mut clock = ResizeClock::for_transition(&a).unwrap();
        let start = Instant::now();
        let mut sent = Vec::new();
        for (n, hz) in [
            (1, 240),
            (2, 240),
            (3, 240),
            (4, 240),
            (5, 240),
            (12, 240),
            (13, 240),
            (15, 120),
            (17, 120),
            (19, 120),
            (23, 60),
            (27, 60),
        ] {
            let now = start + Duration::from_secs_f64(f64::from(n) / 240.);
            if clock.due(&a.windows, now, Duration::from_secs_f64(1. / f64::from(hz))) {
                sent.push(n);
            }
        }
        assert_eq!(sent, [1, 5, 12, 15, 19, 23, 27]);
        a.interval = Some(Duration::from_millis(10));
        assert!(ResizeClock::for_transition(&a).is_none());
    }

    #[test]
    fn shared_resize_leaves_plain_moves_on_every_tick() {
        let (handle, mut rx) = AppThreadHandle::channel();
        for _ in 0..3 {
            handle.record_test_resize(Duration::from_millis(14));
        }
        let mut a = Animation::new(0., 0.048, AnimationEasing::Spring);
        a.adaptive_resize = true;
        let moving = WindowId::new(1, 2);
        a.add_window(
            &handle,
            WindowId::new(1, 1),
            rect(0., 0., 600., 300.),
            rect(0., 0., 300., 600.),
            TransactionId::default(),
        );
        a.add_window(
            &handle,
            moving,
            rect(0., 0., 200., 200.),
            rect(500., 0., 200., 200.),
            TransactionId::default(),
        );
        let mut motion = ActiveAnimation::start(a).unwrap();
        let start = motion.started;
        collect_requests(&mut rx);
        let mut batch = FrameBatch::default();
        for tick in 1..=12 {
            let interval = Duration::from_millis(4);
            motion.send_frame(start + interval * tick, interval, &mut batch);
            batch.flush();
            let frames = collect_requests(&mut rx);
            assert!(
                frames
                    .iter()
                    .any(|f| matches!(f, Observed::Frame { wid, .. } if *wid == moving)),
                "tick {tick}"
            );
            assert_eq!(
                frames.len(),
                if matches!(tick, 1 | 5 | 9 | 12) { 2 } else { 1 },
                "tick {tick}"
            );
        }
    }

    fn empty_animation() -> Animation {
        Animation::new(
            100.0, // Fixed test clock, independent of connected displays.
            0.3,
            // The sampling and replacement tests check timing, not the curve.
            AnimationEasing::EaseInOut,
        )
    }

    const ALL_EASINGS: [AnimationEasing; 24] = {
        use AnimationEasing::*;
        [
            Spring,
            EaseInOut,
            Linear,
            EaseInSine,
            EaseOutSine,
            EaseInOutSine,
            EaseInQuad,
            EaseOutQuad,
            EaseInOutQuad,
            EaseInCubic,
            EaseOutCubic,
            EaseInOutCubic,
            EaseInQuart,
            EaseOutQuart,
            EaseInOutQuart,
            EaseInQuint,
            EaseOutQuint,
            EaseInOutQuint,
            EaseInExpo,
            EaseOutExpo,
            EaseInOutExpo,
            EaseInCirc,
            EaseOutCirc,
            EaseInOutCirc,
        ]
    };

    #[test]
    fn every_easing_starts_at_zero_ends_at_one_and_never_reverses() {
        for easing in ALL_EASINGS {
            assert!(ease(easing, 0.0).abs() < 1e-12, "{easing:?} start");
            assert!((ease(easing, 1.0) - 1.0).abs() < 1e-12, "{easing:?} end");
            let mut previous = 0.0;
            for step in 1..=100 {
                let eased = ease(easing, step as f64 / 100.0);
                assert!(eased >= previous - 1e-12, "{easing:?} reversed at step {step}");
                previous = eased;
            }
        }
    }

    #[test]
    fn ease_out_curves_lead_and_ease_in_curves_lag() {
        use AnimationEasing::*;
        for easing in [
            EaseOutSine,
            EaseOutQuad,
            EaseOutCubic,
            EaseOutQuint,
            EaseOutExpo,
        ] {
            assert!(ease(easing, 0.25) > 0.25, "{easing:?}");
        }
        for easing in [EaseInSine, EaseInQuad, EaseInCubic, EaseInQuint, EaseInExpo] {
            assert!(ease(easing, 0.25) < 0.25, "{easing:?}");
        }
        assert_eq!(ease(Linear, 0.25), 0.25);
        assert_eq!(ease(EaseOutCubic, 0.5), 0.875);
    }

    #[test]
    fn ease_in_out_is_the_original_circular_curve() {
        for step in 0..=20 {
            let t = step as f64 / 20.0;
            let original = if t < 0.5 {
                (1.0 - (1.0 - (2.0 * t).powi(2)).sqrt()) / 2.0
            } else {
                ((1.0 - (-2.0 * t + 2.0).powi(2)).sqrt() + 1.0) / 2.0
            };
            assert!((ease(AnimationEasing::EaseInOut, t) - original).abs() < 1e-12);
        }
    }

    #[test]
    fn spring_is_the_default_and_settles_on_its_target_without_bouncing() {
        assert_eq!(AnimationEasing::default(), AnimationEasing::Spring);
        let omega = SPRING_SETTLE / 0.25;
        let (end, speed) = spring(0.0, 0.0, 800.0, omega, 0.25);
        assert!((end - 800.0).abs() < 1.0, "{end}");
        assert!(speed.abs() < 30.0, "{speed}");
        let mut previous = 0.0;
        for step in 1..=100_u32 {
            let (x, _) = spring(0.0, 0.0, 800.0, omega, 0.25 * f64::from(step) / 100.0);
            assert!(x >= previous && x <= 800.0, "bounced at step {step}: {x}");
            previous = x;
        }
    }

    #[test]
    fn an_interrupted_spring_keeps_its_speed_and_place() {
        let omega = SPRING_SETTLE / 0.25;
        let (x, v) = spring(0.0, 0.0, 800.0, omega, 0.05);
        // Retarget the other way: the new spring starts where and as fast as the old one was.
        let (x2, v2) = spring(x, v, -400.0, omega, 0.0);
        assert!((x2 - x).abs() < 1e-9 && (v2 - v).abs() < 1e-9);
        // And still heads toward the old target for a moment, instead of reversing at once.
        let (x3, _) = spring(x, v, -400.0, omega, 0.004);
        assert!(x3 > x, "{x} -> {x3}");
    }

    #[test]
    fn dwindle_unequal_swap_keeps_the_spring_and_lands_on_both_tiles() {
        use crate::actor::reactor::testing;
        use crate::common::config::LayoutMode;
        use crate::layout_engine::LayoutCommand;

        let (mut apps, mut reactor) = testing::test_context();
        let space = SpaceId::new(1);
        let screen = rect(0., 0., 3840., 1080.);
        reactor.handle_event(testing::space_state_event(vec![screen], vec![Some(space)]));
        reactor.handle_test_layout_command(LayoutCommand::SetWorkspaceLayout {
            workspace: None,
            mode: LayoutMode::Bsp,
        });
        apps.make_app_and_settle(&mut reactor, 1, testing::make_windows(3));
        let mut tiles: Vec<_> = apps.windows.iter().map(|(&wid, w)| (wid, w.frame)).collect();
        tiles.sort_by(|a, b| a.1.size.width.total_cmp(&b.1.size.width));
        let (small, start) = tiles[0];
        let (large, end) = tiles[2];
        assert!(start.size.width < end.size.width);
        let (tx, rx) = AnimationSender::channel();
        reactor.animation_tx = Some(tx);
        reactor.config.settings.animate = true;
        reactor.config.settings.animation_easing = AnimationEasing::Spring;
        reactor.config.settings.animation_duration = 0.22;
        reactor.handle_test_layout_command(LayoutCommand::SwapWindows(small.into(), large.into()));
        let motion = rx
            .commands
            .try_iter()
            .find_map(|msg| {
                if let Message::Replace(a) = msg {
                    Some(a)
                } else {
                    None
                }
            })
            .expect("Dwindle swap should animate");
        let mut active = ActiveAnimation::start(motion).unwrap();
        assert_eq!(active.animation.windows.len(), 2);
        let mut frames = FrameBatch::default();
        // At 220 ms the original spring is more than halfway there by the
        // tenth 240 Hz refresh. The swap-specific cubic reached only 9%.
        for n in 1..=53 {
            let t = (f64::from(n) / (240.0 * 0.22)).min(1.);
            active.animation.stage_frame(t, &mut frames);
            for tile in &active.animation.windows {
                if n == 10 {
                    let distance = tile.to.origin.x - tile.from.origin.x;
                    let resized = tile.to.size.width - tile.from.size.width;
                    assert!((tile.frame.origin.x - tile.from.origin.x) / distance > 0.5);
                    assert!((tile.frame.size.width - tile.from.size.width) / resized > 0.5);
                }
                if n == 53 {
                    assert_eq!(tile.frame, if tile.wid == small { end } else { start });
                }
            }
            frames.flush();
        }
    }

    #[test]
    fn unequal_swap_reversal_starts_at_last_frame_and_settles_without_overshoot() {
        let (handle, _rx) = AppThreadHandle::channel();
        let a = rect(0., 0., 1200., 900.);
        let b = rect(1210., 460., 580., 440.);
        let swap = |from, to| {
            let mut animation = Animation::new(0., 0.22, AnimationEasing::Spring);
            animation.add_window(&handle, WindowId::new(1, 1), from, to, TransactionId::default());
            animation.add_window(&handle, WindowId::new(1, 2), to, from, TransactionId::default());
            animation
        };
        let mut active = ActiveAnimation::start(swap(a, b)).unwrap();
        let mut batch = FrameBatch::default();
        active.animation.stage_frame(0.4, &mut batch);
        let previous = active.animation.windows[0].frame;
        let speed = active.animation.windows[0].velocity.now;
        let mut reversed =
            ActiveAnimation::start_replacing(swap(b, a), &mut [Motion::Transition(active)])
                .unwrap();
        assert_eq!(reversed.animation.windows[0].from, previous);
        assert_eq!(reversed.animation.windows[0].velocity.start, speed);
        for n in 0..=52 {
            reversed.animation.stage_frame(f64::from(n) / 52., &mut batch);
            let frame = reversed.animation.windows[0].frame;
            if n == 0 {
                assert!(frame.same_as(previous));
            }
            assert!(frame.min().x >= a.min().x && frame.max().x <= b.max().x);
            assert!(frame.min().y >= a.min().y && frame.max().y <= a.max().y);
            batch.flush();
        }
        assert_eq!(reversed.animation.windows[0].frame, a);
        assert_eq!(reversed.animation.windows[1].frame, b);
    }

    #[test]
    fn unequal_swap_samples_match_the_same_move_on_its_own() {
        let (handle, _rx) = AppThreadHandle::channel();
        let a = rect(0., 0., 900., 600.);
        let b = rect(905., 0., 450., 600.);
        for easing in [
            AnimationEasing::Spring,
            AnimationEasing::Linear,
            AnimationEasing::EaseOutCubic,
        ] {
            let make = |swap| {
                let mut animation = Animation::new(0., 0.22, easing);
                animation.add_window(&handle, WindowId::new(1, 1), a, b, TransactionId::default());
                if swap {
                    animation.add_window(
                        &handle,
                        WindowId::new(1, 2),
                        b,
                        a,
                        TransactionId::default(),
                    );
                }
                ActiveAnimation::start(animation).unwrap().animation
            };
            let mut single = make(false);
            let mut pair = make(true);
            let mut frames = FrameBatch::default();
            for t in [0.04, 0.2, 0.5, 0.75, 1.] {
                single.stage_frame(t, &mut frames);
                pair.stage_frame(t, &mut frames);
                assert_eq!(
                    single.windows[0].frame, pair.windows[0].frame,
                    "{easing:?} at {t}"
                );
                assert_eq!(single.windows[0].velocity.now, pair.windows[0].velocity.now);
                frames.flush();
            }
        }
    }

    #[test]
    fn manual_workspace_switch_places_both_tiles_without_motion() {
        use crate::actor::reactor::testing;
        use crate::common::config::WorkspaceSelector;
        use crate::layout_engine::LayoutCommand;

        let (mut apps, mut reactor) = testing::test_context();
        let screen = rect(0., 0., 1000., 1000.);
        let space = SpaceId::new(1);
        apps.make_app_and_settle_on_screen(
            &mut reactor,
            screen,
            space,
            1,
            testing::make_windows(2),
        );
        reactor.handle_test_layout_command(LayoutCommand::MoveWindowToWorkspace {
            workspace: WorkspaceSelector::Index(1),
            follow: false,
            window_id: Some(2),
        });
        apps.simulate_until_quiet(&mut reactor);
        let (tx, rx) = AnimationSender::channel();
        reactor.animation_tx = Some(tx);
        reactor.config.settings.animate = true;
        reactor.handle_test_layout_command(LayoutCommand::SwitchToWorkspace(1));
        assert!(
            !rx.commands
                .try_iter()
                .any(|msg| matches!(msg, Message::Replace(_) | Message::Camera(_)))
        );
        let mut placed = Vec::new();
        for request in apps.requests() {
            if let Request::SetWindowFrames(frames, _, _, _, _) = request {
                for (wid, frame) in frames {
                    assert_eq!(frame, reactor.state.windows.window(wid).unwrap().frame_monotonic);
                    placed.push(wid);
                }
            }
        }
        placed.sort_unstable();
        assert_eq!(placed, [WindowId::new(1, 1), WindowId::new(1, 2)]);
    }

    #[test]
    fn auto_samples_each_refresh_even_when_the_display_changes_rate() {
        let (handle, mut rx) = AppThreadHandle::channel();
        let mut animation = Animation::new(0.0, 1.0, AnimationEasing::Linear);
        animation.add_window(
            &handle,
            WindowId::new(1, 1),
            rect(0., 0., 100., 100.),
            rect(1000., 0., 100., 100.),
            TransactionId::default(),
        );
        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(animation));
        collect_requests(&mut rx);
        let start = transition_state(&manager).unwrap().started;
        let mut now = start;
        for hz in [240., 120., 60., 144., 240.] {
            let period = Duration::from_secs_f64(1.0 / hz);
            manager.refresh_period = Some(period);
            for _ in 0..10 {
                now += period;
                manager.tick_at(now);
                let frames = collect_requests(&mut rx);
                let [Observed::Frame { frame, .. }] = frames.as_slice() else {
                    panic!("expected one frame at {hz} Hz, got {frames:?}");
                };
                let expected = (now - start).as_secs_f64() * 1000.;
                assert!((frame.origin.x - expected).abs() < 0.001);
                manager.tick_at(now);
                assert!(collect_requests(&mut rx).is_empty());
            }
        }
        // A missed burst advances straight to the current presentation time.
        let late = start + Duration::from_millis(800);
        manager.tick_at(late);
        assert!(matches!(
            collect_requests(&mut rx).as_slice(),
            [Observed::Frame { frame, .. }] if frame.origin.x == 800.
        ));
        manager.tick_at(now);
        assert!(
            collect_requests(&mut rx).is_empty(),
            "stale callback after fallback"
        );
        manager.tick_at(start + Duration::from_secs(1));
        assert!(!manager.has_work());
    }

    #[test]
    fn layout_motion_resizes_continuously_and_lands_exactly() {
        let (handle, _rx) = AppThreadHandle::channel();
        let wid = WindowId::new(1, 1);
        let start = rect(0., 0., 1000., 400.);
        let end = rect(0., 0., 500., 800.);
        for easing in [AnimationEasing::Spring, AnimationEasing::Linear] {
            let mut animation = Animation::new(120., 0.22, easing);
            animation.add_window(&handle, wid, start, end, TransactionId::default());
            let mut frames = FrameBatch::default();
            let mut previous = start;
            for t in [0.1, 0.2, 0.5, 1.0] {
                animation.stage_frame(t, &mut frames);
                let current = animation.windows[0].frame;
                assert!(current.size.width < previous.size.width, "{easing:?} at {t}");
                assert!(current.size.height > previous.size.height, "{easing:?} at {t}");
                assert_eq!(current.origin, start.origin);
                previous = current;
            }
            assert_eq!(previous, end);
        }
    }

    #[test]
    fn spring_transitions_carry_velocity_into_the_replacement() {
        let (handle, _rx) = AppThreadHandle::channel();
        let wid = WindowId::new(1, 1);
        let from = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(400.0, 300.0));
        let to = CGRect::new(CGPoint::new(800.0, 0.0), CGSize::new(400.0, 300.0));
        let mut first = Animation::new(60.0, 0.25, AnimationEasing::Spring);
        first.add_window(&handle, wid, from, to, TransactionId::default());
        let mut active = ActiveAnimation::start(first).expect("one window");
        let mut frames = FrameBatch::default();
        active.animation.stage_frame(0.2, &mut frames);
        let moving = active.animation.windows[0].velocity.now;
        assert!(moving.x > 0.0, "{moving:?}");

        let mut next = Animation::new(60.0, 0.25, AnimationEasing::Spring);
        next.add_window(&handle, wid, from, from, TransactionId::default());
        let replaced =
            ActiveAnimation::start_replacing(next, &mut [Motion::Transition(active)]).unwrap();
        assert_eq!(replaced.animation.windows[0].velocity.start, moving);
    }

    fn animation(handle: &AppThreadHandle, wid: WindowId, from: CGRect, to: CGRect) -> Animation {
        let mut animation = empty_animation();
        animation.add_window(handle, wid, from, to, TransactionId::default());
        animation
    }

    fn transition_state(manager: &AnimationManager) -> Option<&ActiveAnimation> {
        manager.motions.iter().find_map(|m| match m {
            Motion::Transition(a) if !a.is_complete() && !a.animation.is_empty() => Some(a),
            _ => None,
        })
    }
    fn active_mut(manager: &mut AnimationManager) -> Option<&mut ActiveAnimation> {
        manager.motions.iter_mut().find_map(|m| match m {
            Motion::Transition(a) => Some(a),
            _ => None,
        })
    }
    fn camera_mut(manager: &mut AnimationManager) -> Option<&mut CameraAnimation> {
        manager.motions.iter_mut().find_map(|m| match m {
            Motion::Viewport(c) => Some(c),
            _ => None,
        })
    }

    fn mixed_transition() -> (Animation, Vec<crate::actor::Receiver<Request>>) {
        let mut animation = Animation::new(0., 0.22, AnimationEasing::Spring);
        animation.scale = Some(2.);
        let mut receivers = Vec::new();
        for pid in 1..=16 {
            let (handle, rx) = AppThreadHandle::channel();
            receivers.push(rx);
            for index in 1..=4 {
                let offset = f64::from(pid) * 20.;
                let width = if index % 2 == 0 { 340. } else { 200. };
                animation.add_window(
                    &handle,
                    WindowId::new(pid, index),
                    rect(offset, 20., 200., 180.),
                    rect(400. + offset, 120., width, 180.),
                    TransactionId::default(),
                );
            }
        }
        (animation, receivers)
    }

    #[test]
    fn mixed_transition_lands_once_per_window_and_retires() {
        let (animation, mut receivers) = mixed_transition();
        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(animation));
        let start = transition_state(&manager).unwrap().started;
        for tick in 1..=56 {
            manager.tick_at(start + Duration::from_millis(4 * tick));
        }
        for rx in &mut receivers {
            let mut landed = HashSet::default();
            for request in collect_requests(rx) {
                if let Observed::Frame { wid, frame, .. } = request {
                    assert_eq!(frame.origin.x, 400. + f64::from(wid.pid) * 20.);
                    assert_eq!(frame.origin.y, 120.);
                    assert!(landed.insert(wid), "duplicate landing for {wid:?}");
                }
            }
            assert_eq!(landed.len(), 4);
        }
        manager.retire();
        assert!(manager.frames.0.is_empty());
        assert!(manager.motions.is_empty());
    }

    #[test]
    #[ignore = "headless presenter benchmark, run with --profile release-fast --ignored --nocapture"]
    fn benchmark_mixed_transition() {
        let (mut animation, _receivers) = mixed_transition();
        let mut batch = FrameBatch::default();
        for round in 0..6 {
            let start = Instant::now();
            for _ in 0..500 {
                for tick in 1..=53 {
                    animation.stage_frame(f64::from(tick) / 53., &mut batch);
                    for (_, frames) in batch.0.values_mut() {
                        std::hint::black_box(&*frames);
                        frames.clear();
                    }
                }
            }
            eprintln!(
                "round {round} ns per tick {}",
                start.elapsed().as_nanos() / 26500
            );
            assert!(animation.windows.iter().all(|w| w.frame == w.to));
        }
    }

    #[test]
    fn cancelling_the_last_motion_releases_the_batch_without_another_tick() {
        let (handle, _requests) = AppThreadHandle::channel();
        let wid = WindowId::new(1, 1);
        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(animation(
            &handle,
            wid,
            rect(0., 0., 100., 100.),
            rect(500., 0., 100., 100.),
        )));
        let first = transition_state(&manager).unwrap().next_sample;
        manager.tick_at(first);
        assert!(!manager.frames.0.is_empty());
        manager.stop_windows(&[wid]);
        manager.retire();
        assert!(manager.frames.0.is_empty());
    }

    #[test]
    fn retained_frame_batch_accepts_a_fresh_producer_for_the_same_app_actor() {
        let (events, _) = crate::actor::channel();
        let (wm, _) = crate::actor::channel();
        let (spaces, sender) = crate::actor::spaces::SpacesActor::new_for_tests(events, wm);
        let guard = spaces.topology_guard();
        let (mut handle, mut requests) = AppThreadHandle::channel();
        handle.set_topology_authority(&guard, 0);
        let old = handle.clone();
        let wid = WindowId::new(1, 1);
        let frame = rect(1., 2., 300., 400.);
        let mut batch = FrameBatch::default();
        let sample =
            || std::iter::once((wid, frame, true, Default::default(), FrameSource::Viewport));
        batch.pending(&old, wid.pid).unwrap().extend(sample());
        batch.flush();
        collect_requests(&mut requests);
        sender.send(crate::actor::spaces::Event::SystemWillSleep);
        let mut running = std::pin::pin!(spaces.run());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(std::future::Future::poll(running.as_mut(), &mut context).is_pending());
        handle.set_topology_authority(&guard, guard.invalidated_revision());
        assert!(old.same_actor(&handle));
        batch.pending(&handle, wid.pid).unwrap().extend(sample());
        // A late old motion must not replace or contaminate the new batch.
        assert!(batch.pending(&old, wid.pid).is_none());
        batch.flush();
        let frames = collect_requests(&mut requests);
        assert!(
            matches!(frames.as_slice(), [Observed::Frame { wid: id, frame: actual, .. }]
            if *id == wid && *actual == frame)
        );
    }

    #[derive(Debug)]
    enum Observed {
        Frame {
            wid: WindowId,
            frame: CGRect,
            set_size: bool,
            txid: TransactionId,
        },
        Request(Request),
    }
    fn collect_requests(rx: &mut crate::actor::Receiver<Request>) -> Vec<Observed> {
        let mut requests = Vec::new();
        while let Ok((_, request)) = rx.try_recv() {
            if let Request::InteractiveFramesPending(queue) = request {
                queue.drain_with(|wid, frame, set_size, txid, _, _, _| {
                    requests.push(Observed::Frame { wid, frame, set_size, txid })
                });
            } else {
                requests.push(Observed::Request(request));
            }
        }
        requests
    }

    fn assert_set_window_frame(request: &Observed, wid: WindowId, frame: CGRect) {
        match request {
            Observed::Request(Request::SetWindowFrames(frames, txid, FrameMode::Full, eui, _)) => {
                let (req_wid, req_frame) = frames[0];
                assert_eq!(req_wid, wid);
                assert_eq!(req_frame, frame);
                assert_eq!(*txid, TransactionId::default());
                assert!(*eui);
            }
            _ => panic!("expected SetWindowFrame, got {request:?}"),
        }
    }

    fn assert_animation_frame(request: &Observed, wid: WindowId, frame: CGRect) {
        match request {
            Observed::Frame {
                wid: req_wid,
                frame: req_frame,
                set_size,
                txid,
            } => {
                assert_eq!(*req_wid, wid);
                assert_eq!(*req_frame, frame);
                assert!(*set_size, "expected a set_size frame");
                assert_eq!(*txid, TransactionId::default());
            }
            _ => panic!("expected coalesced frame, got {request:?}"),
        }
    }

    fn assert_animation_pos(request: &Observed, wid: WindowId, pos: CGPoint) {
        match request {
            Observed::Frame {
                wid: req_wid,
                frame,
                set_size,
                txid,
            } => {
                assert_eq!(*req_wid, wid);
                assert_eq!(frame.origin, pos);
                assert!(!*set_size, "expected a position-only frame");
                assert_eq!(*txid, TransactionId::default());
            }
            _ => panic!("expected coalesced frame, got {request:?}"),
        }
    }

    #[test]
    fn native_and_fallback_sampling_use_elapsed_time_and_finish_exactly() {
        let start = Instant::now();
        let mut results = Vec::new();
        for fps in [60.0, 120.0] {
            let (tx, mut rx) = crate::actor::channel();
            let handle = AppThreadHandle::new_for_test(tx);
            let mut a = Animation::new(fps, 0.3, AnimationEasing::EaseInOut);
            a.add_window(
                &handle,
                WindowId::new(1, 1),
                rect(0.0, 0.0, 10.0, 10.0),
                rect(100.0, 50.0, 20.0, 30.0),
                TransactionId::default(),
            );
            let mut manager = AnimationManager::new();
            manager.handle_message(Message::Replace(a));
            let active = active_mut(&mut manager).unwrap();
            active.started = start;
            active.next_sample = start + active.animation.interval.unwrap();
            collect_requests(&mut rx);
            let mut frames = Vec::new();
            // The first tick lands one frame in, so the clock stays where it started.
            let first = Duration::from_secs_f64(1.0 / fps);
            for at in [
                first,
                Duration::from_millis(150),
                Duration::from_millis(300),
            ] {
                manager.tick_at(start + at);
                frames.extend(collect_requests(&mut rx).into_iter().filter_map(|r| match r {
                    Observed::Frame { frame, .. } => Some(frame),
                    _ => None,
                }));
                // A duplicate wake must not advance time or replay a frame.
                manager.tick_at(start + at);
                assert!(collect_requests(&mut rx).is_empty());
            }
            assert_eq!(frames.len(), 3);
            assert_eq!(frames[1].origin, CGPoint::new(50.0, 25.0));
            assert_eq!(frames[2], rect(100.0, 50.0, 20.0, 30.0));
            assert!(transition_state(&manager).is_none());
            results.push(frames.split_off(1));
        }
        assert_eq!(results[0], results[1]);
    }

    #[test]
    fn auto_has_no_software_cap_and_explicit_rates_preserve_their_period() {
        assert_eq!(configured_interval(0.0), None);
        assert_eq!(configured_interval(120.0), Some(Duration::from_nanos(8_333_333)));
        assert_eq!(configured_interval(240.0), Some(Duration::from_nanos(4_166_667)));
    }

    #[test]
    fn half_refresh_slack_keeps_120fps_even_on_jittery_240hz_ticks() {
        let start = Instant::now();
        let tick = 1.0 / 240.0;
        let (handle, mut rx) = AppThreadHandle::channel();
        let mut a = Animation::new(120.0, 1.0, AnimationEasing::default());
        a.add_window(
            &handle,
            WindowId::new(1, 1),
            rect(0.0, 0.0, 10.0, 10.0),
            rect(1000.0, 0.0, 10.0, 10.0),
            TransactionId::default(),
        );
        let mut manager = AnimationManager::new();
        manager.refresh_period = Some(Duration::from_secs_f64(tick));
        manager.handle_message(Message::Replace(a));
        let active = active_mut(&mut manager).unwrap();
        active.started = start;
        active.next_sample = start + active.animation.interval.unwrap();
        collect_requests(&mut rx);
        let mut sent = Vec::new();
        for n in 1..=200 {
            // Frames fall due right on a tick; real ticks land a hair early or late.
            let jitter = if n % 3 == 0 { -0.0002 } else { 0.0002 };
            manager.tick_at(start + Duration::from_secs_f64(n as f64 * tick + jitter));
            if collect_requests(&mut rx).iter().any(|r| matches!(r, Observed::Frame { .. })) {
                sent.push(n);
            }
        }
        assert!(sent.len() > 50);
        assert!(sent.windows(2).all(|w| w[1] - w[0] == 2), "{sent:?}");
    }

    #[test]
    fn native_ticks_gate_generic_fps_skip_missed_intervals_and_keep_displays_independent() {
        let start = Instant::now();
        for (fps, expected) in [(60.0, 60), (30.0, 30)] {
            let (handle, mut rx) = AppThreadHandle::channel();
            let mut a = Animation::new(fps, 1.0, AnimationEasing::default());
            let wid = WindowId::new(1, 1);
            a.add_window(
                &handle,
                wid,
                rect(0.0, 0.0, 10.0, 10.0),
                rect(1000.0, 0.0, 10.0, 10.0),
                TransactionId::default(),
            );
            let mut manager = AnimationManager::new();
            manager.handle_message(Message::Replace(a));
            let active = active_mut(&mut manager).unwrap();
            active.started = start;
            active.next_sample = start + active.animation.interval.unwrap();
            collect_requests(&mut rx);
            let mut count = 0;
            for tick in 1..=120 {
                manager.tick_at(start + Duration::from_secs_f64(tick as f64 / 120.0));
                count += collect_requests(&mut rx)
                    .iter()
                    .filter(|r| matches!(r, Observed::Frame { .. }))
                    .count();
            }
            assert_eq!(count, expected);
            assert!(!manager.has_work());
        }
        let (handle, mut rx) = AppThreadHandle::channel();
        let wid = WindowId::new(1, 1);
        let mut a = animation(
            &handle,
            wid,
            rect(0.0, 0.0, 10.0, 10.0),
            rect(1000.0, 0.0, 10.0, 10.0),
        );
        a.interval = Some(Duration::from_millis(20));
        a.duration = Duration::from_secs(1);
        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(a));
        let active = active_mut(&mut manager).unwrap();
        active.started = start;
        active.next_sample = start;
        collect_requests(&mut rx);
        manager.tick_at(start + Duration::from_millis(200));
        let frames = collect_requests(&mut rx);
        assert_eq!(frames.len(), 1, "missed frames must not replay");
        let Observed::Frame { frame: last, .. } = frames[0] else {
            panic!("frame");
        };
        manager.handle_message(Message::Replace(animation(
            &handle,
            wid,
            last,
            rect(2000.0, 0.0, 10.0, 10.0),
        )));
        assert_eq!(
            transition_state(&manager).unwrap().animation.windows[0].from,
            last
        );
        manager.tick_at(transition_state(&manager).unwrap().next_sample - Duration::from_millis(1));
        assert!(
            collect_requests(&mut rx).is_empty(),
            "old timestamps cannot sample a new transition"
        );
    }

    #[test]
    fn completed_camera_keeps_its_offset_after_native_window_clamping() {
        use crate::common::config::{ScrollingAlignment, ScrollingLayoutSettings};
        use crate::layout_engine::systems::ScrollingLayoutSystem;
        use crate::layout_engine::{Direction, ResizeOrientation};

        let (handle, _rx) = AppThreadHandle::channel();
        let hidden = WindowId::new(1, 1);
        let visible = WindowId::new(1, 2);
        let mut system = ScrollingLayoutSystem::new(&ScrollingLayoutSettings {
            column_width_ratio: 1.0,
            max_column_width_ratio: 1.0,
            alignment: ScrollingAlignment::Left,
            preserve_window_sizes: false,
            ..Default::default()
        });
        let layout = system.create_layout();
        system.add_window_after_selection(layout, hidden);
        system.add_window_after_selection(layout, visible);
        system.select_window(layout, hidden);
        system.prepare_layout(
            layout,
            rect(0.0, 0.0, 1000.0, 800.0),
            &Default::default(),
            &Default::default(),
        );
        let make_camera = |system: &ScrollingLayoutSystem,
                           native: &[(WindowId, CGRect)],
                           control: &PresenterControl| {
            let (presentation, frames) = system.presentation(layout).unwrap();
            let state = Arc::new(Mutex::new(PresentedCamera {
                viewport: presentation.snapshot(Instant::now()),
                gesture: None,
                active: true,
                stopped: false,
            }));
            CameraAnimation {
                presentation,
                movement: None,
                windows: frames
                    .into_iter()
                    .map(|(wid, world, fixed)| {
                        let frame =
                            control.frame(wid, native.iter().find(|(id, _)| *id == wid).unwrap().1);
                        PresentedWindow {
                            velocity: Velocity::default(),
                            last_paced_resize: None,
                            handle: handle.clone(),
                            wid,
                            wsid: None,
                            from: frame,
                            to: world,
                            fixed,
                            announced: false,
                            leased: false,
                            frame,
                            move_from: CGPoint::ZERO,
                            txid: TransactionId::default(),
                        }
                    })
                    .collect(),
                gesture: None,
                active: true,
                identity: CameraIdentity {
                    space: SpaceId::new(1),
                    workspace: VirtualWorkspaceId::default(),
                    layout,
                },
                events: None,
                state,
                display: 1,
                animate: true,
                scale: 1.0,
                store: WindowTxStore::new(),
                interval: Some(DEFAULT_PERIOD),
                bound: None,
            }
        };
        let mut control = PresenterControl::default();
        let native = vec![
            (hidden, rect(0.0, 0.0, 1000.0, 800.0)),
            (visible, rect(1000.0, 0.0, 1000.0, 800.0)),
        ];
        system.select_window(layout, visible);
        let mut manager = AnimationManager::new();
        let camera = make_camera(&system, &native, &control);
        let state = camera.state.clone();
        manager.handle_message(Message::Camera(Box::new(camera)));
        assert_eq!(camera_mut(&mut manager).unwrap().presentation.offset(), 0.0);
        let started = Instant::now();
        manager.tick_at(started + Duration::from_millis(50));
        let offset = camera_mut(&mut manager).unwrap().presentation.offset();
        assert!(
            offset > 0.0 && offset < 1000.0,
            "focus changes must still animate"
        );
        manager.tick_at(started + Duration::from_secs(2));
        system.commit_presented_viewport(layout, &state.lock().viewport);
        manager.publish_frames(&mut control, false);
        manager.retire();
        assert!(manager.motions.is_empty());

        // The completed animation parked the first window at -1000. macOS
        // reports it 40 points farther right. A click in the selected window
        // must not turn that native correction into a new viewport position.
        let native = vec![
            (hidden, rect(-960.0, 0.0, 1000.0, 800.0)),
            (visible, rect(0.0, 0.0, 1000.0, 800.0)),
        ];
        system.select_window(layout, visible);
        manager.handle_message(Message::Camera(Box::new(make_camera(
            &system, &native, &control,
        ))));
        assert_eq!(
            camera_mut(&mut manager).unwrap().presentation.offset(),
            1000.0,
            "an unchanged viewport must keep its completed offset"
        );
        manager.tick_at(Instant::now() + Duration::from_millis(16));
        let camera = camera_mut(&mut manager).unwrap();
        assert_eq!(
            camera.windows.iter().find(|w| w.wid == visible).unwrap().frame,
            rect(0.0, 0.0, 1000.0, 800.0)
        );
        assert_eq!(camera.presentation.offset(), 1000.0);
        assert!(!manager.has_work(), "a click must not start another scroll");

        // Reorders commit immediately, but both windows start at their last
        // publication, including when another reorder interrupts the swap.
        let Motion::Viewport(mut old) = manager.motions.pop().unwrap() else {
            panic!("viewport");
        };
        for direction in [Direction::Left, Direction::Right] {
            let before: Vec<_> = old.windows.iter().map(|w| (w.wid, w.frame)).collect();
            assert!(system.move_selection(layout, direction));
            let (_, targets) = system.presentation(layout).unwrap();
            let moved = targets.iter().find(|(wid, _, _)| *wid == visible).unwrap().1;
            let neighbor = targets.iter().find(|(wid, _, _)| *wid == hidden).unwrap().1;
            assert_eq!(moved.origin.x < neighbor.origin.x, direction == Direction::Left);
            let started = Instant::now();
            let mut next = make_camera(&system, &before, &control);
            next.replace(Some(old));
            next.begin();
            next.sample(started);
            for window in &next.windows {
                assert_eq!(
                    window.frame.origin,
                    before.iter().find(|(id, _)| *id == window.wid).unwrap().1.origin
                );
                assert_eq!(window.frame.size, window.to.size);
            }
            next.sample(started + Duration::from_millis(40));
            assert!(next.active);
            let neighbor = next.windows.iter().find(|window| window.wid == hidden).unwrap();
            assert_ne!(
                neighbor.frame.origin,
                before.iter().find(|(id, _)| *id == hidden).unwrap().1.origin
            );
            old = next;
        }
        old.sample(Instant::now() + Duration::from_secs(2));
        assert!(!old.active);
        for window in &old.windows {
            assert_eq!(
                window.frame,
                old.presentation.target_frame(window.to, window.fixed, old.scale)
            );
            assert!(!window.leased);
        }
        manager.motions.push(Motion::Viewport(old));
        manager.publish_frames(&mut control, false);
        manager.retire();
        assert!(manager.motions.is_empty());
        let before: Vec<_> =
            control.frames.iter().map(|(wid, (_, frame))| (*wid, *frame)).collect();
        assert!(system.move_selection(layout, Direction::Left));
        let started = Instant::now();
        let mut next = make_camera(&system, &before, &control);
        next.replace(None);
        next.sample(started);
        for window in &next.windows {
            assert_eq!(
                window.frame.origin,
                before.iter().find(|(id, _)| *id == window.wid).unwrap().1.origin
            );
        }

        // Unequal widths: move the first of three columns past its neighbor.
        next.sample(Instant::now() + Duration::from_secs(2));
        system.commit_presented_viewport(layout, &next.state.lock().viewport);
        system.resize_selection_by(layout, -0.4, ResizeOrientation::Horizontal);
        system.add_window_after_selection(layout, WindowId::new(1, 3));
        system.select_window(layout, visible);
        let before: Vec<_> =
            crate::layout_engine::systems::scrolling::tests::presented_frames(&system, layout)
                .collect();
        let mut old = make_camera(&system, &before, &PresenterControl::default());
        old.replace(None);
        old.sample(Instant::now() + Duration::from_secs(2));
        system.commit_presented_viewport(layout, &old.state.lock().viewport);
        let before: Vec<_> = old.windows.iter().map(|w| (w.wid, w.frame)).collect();
        assert!(system.move_selection(layout, Direction::Right));
        assert_eq!(system.window_slot(layout, visible), Some(vec![1, 0]));
        let started = Instant::now();
        let mut next = make_camera(&system, &before, &PresenterControl::default());
        next.replace(Some(old));
        next.sample(started);
        for window in &next.windows {
            assert_eq!(
                window.frame,
                before.iter().find(|(id, _)| *id == window.wid).unwrap().1
            );
        }
        next.sample(started + Duration::from_millis(40));
        let neighbor = next.windows.iter().find(|w| w.wid == WindowId::new(1, 3)).unwrap();
        assert!(
            neighbor.frame.origin.x
                < before.iter().find(|(id, _)| *id == neighbor.wid).unwrap().1.origin.x
        );

        // Removing a preceding column rebases an in-flight camera. Preserve
        // both its position in the new coordinates and its ongoing velocity.
        system.commit_presented_viewport(layout, &next.state.lock().viewport);
        system.remove_window(WindowId::new(1, 3));
        system.scroll_by_delta(layout, 0.1);
        let mut replacement = make_camera(&system, &before, &PresenterControl::default());
        assert!(!replacement.presentation.animated());
        let delta = replacement.presentation.offset() - next.presentation.offset();
        assert_eq!(delta, -1000.0);
        let (position, velocity) = next.presentation.position_velocity(started);
        assert_ne!(velocity, 0.0);
        replacement.replace(Some(next));
        let handoff = replacement.presentation.snapshot(started);
        assert!((handoff.offset - position - delta).abs() < 1e-9);
        assert!((handoff.velocity - velocity).abs() < 1e-9);
    }

    #[test]
    fn generic_camera_drag_handoffs_fence_old_frames_and_retire_work() {
        use crate::layout_engine::systems::ScrollingLayoutSystem;
        let (handle, mut rx) = AppThreadHandle::channel();
        let wid = WindowId::new(1, 1);
        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(animation(
            &handle,
            wid,
            rect(0.0, 0.0, 10.0, 10.0),
            rect(100.0, 0.0, 10.0, 10.0),
        )));
        collect_requests(&mut rx);
        let now = transition_state(&manager).unwrap().started + Duration::from_millis(100);
        manager.tick_at(now);
        let Request::InteractiveFramesPending(old_wake) = rx.try_recv().unwrap().1 else {
            panic!("wake");
        };
        let mut system = ScrollingLayoutSystem::new(&Default::default());
        let layout = system.create_layout();
        system.add_window_after_selection(layout, wid);
        system.prepare_layout(
            layout,
            rect(0.0, 0.0, 1000.0, 800.0),
            &Default::default(),
            &Default::default(),
        );
        system.begin_viewport_gesture(layout, now);
        let store = WindowTxStore::new();
        let wsid = WindowServerId::new(1);
        let camera = CameraAnimation {
            presentation: system.presentation(layout).unwrap().0,
            movement: None,
            windows: vec![PresentedWindow {
                velocity: Velocity::default(),
                last_paced_resize: None,
                handle: handle.clone(),
                wid,
                wsid: Some(wsid),
                from: rect(0.0, 0.0, 10.0, 10.0),
                to: system.presentation(layout).unwrap().1[0].1,
                fixed: false,
                announced: false,
                leased: false,
                frame: rect(0.0, 0.0, 10.0, 10.0),
                move_from: CGPoint::ZERO,
                txid: TransactionId::default(),
            }],
            gesture: None,
            active: true,
            identity: CameraIdentity {
                space: SpaceId::new(1),
                workspace: VirtualWorkspaceId::default(),
                layout,
            },
            events: None,
            state: Arc::new(Mutex::new(PresentedCamera {
                viewport: system.presentation(layout).unwrap().0.snapshot(now),
                gesture: None,
                active: true,
                stopped: false,
            })),
            display: 1,
            animate: false,
            scale: 2.0,
            store: store.clone(),
            interval: Some(DEFAULT_PERIOD),
            bound: None,
        };
        manager.handle_message(Message::Camera(Box::new(camera)));
        assert!(transition_state(&manager).is_none());
        let Request::CancelWindowAnimation(_, through, _) = rx.try_recv().unwrap().1 else {
            panic!("cancel");
        };
        assert!(
            matches!(rx.try_recv().unwrap().1, Request::BeginWindowAnimation(id, _) if id == wid)
        );
        // A native camera frame reuses the old outstanding generic wake.
        camera_mut(&mut manager).unwrap().windows[0].to.origin.x += 0.5;
        camera_mut(&mut manager).unwrap().sample(now);
        assert!(rx.try_recv().is_err());
        old_wake.drain_with(|id, frame, _, _, source, sequence, _| {
            assert_eq!(id, wid);
            assert_eq!(source, FrameSource::Viewport);
            assert!(sequence > through);
            assert_eq!(
                frame.origin.x.fract().abs(),
                0.5,
                "camera must use its cached 2x scale"
            );
        });
        let presentation_txid = store.last_txid(&wsid);
        // Camera work remains eligible on consecutive 120Hz input refreshes.
        for tick in 1..=2 {
            let camera = camera_mut(&mut manager).unwrap();
            camera.presentation.update(0.001, Duration::from_millis(tick * 8));
            camera.sample(now + Duration::from_secs_f64(tick as f64 / 120.0));
            assert_eq!(collect_requests(&mut rx).len(), 1);
            assert_eq!(
                store.last_txid(&wsid),
                presentation_txid,
                "display sampling cannot advance transactions"
            );
            assert_eq!(
                store.get(&wsid).unwrap().target,
                None,
                "free gestures have no semantic target"
            );
        }
        camera_mut(&mut manager)
            .unwrap()
            .presentation
            .update(0.001, Duration::from_millis(30));
        camera_mut(&mut manager).unwrap().sample(now + Duration::from_millis(30));
        let Request::InteractiveFramesPending(old_wake) = rx.try_recv().unwrap().1 else {
            panic!("wake");
        };
        let (sender, commands) = AnimationSender::channel();
        manager.publish_frames(&mut sender.control.lock(), true);
        sender.cancel(vec![wid]);
        manager.handle_message(commands.commands.try_recv().unwrap());
        let Request::CancelWindowAnimation(_, through, _) = rx.try_recv().unwrap().1 else {
            panic!("cancel");
        };
        let dragged = rect(12.0, 34.0, 10.0, 10.0);
        handle.send_interactive_frame(
            wid,
            dragged,
            false,
            TransactionId::default(),
            FrameSource::Drag,
        );
        camera_mut(&mut manager).unwrap().sample(now + Duration::from_secs(1));
        assert!(!manager.has_work());
        assert!(rx.try_recv().is_err());
        old_wake.drain_with(|_, frame, _, _, source, sequence, _| {
            assert_eq!(frame, dragged);
            assert_eq!(source, FrameSource::Drag);
            assert!(sequence > through);
        });
        system.cancel_viewport_gesture(layout);
        {
            let c = camera_mut(&mut manager).unwrap();
            let (presentation, frames) = system.presentation(layout).unwrap();
            c.presentation = presentation;
            let mut base_frame = frames[0].1;
            base_frame.origin.x += 0.5;
            c.windows.push(PresentedWindow {
                velocity: Velocity::default(),
                last_paced_resize: None,
                handle,
                wid,
                wsid: None,
                from: dragged,
                to: base_frame,
                fixed: false,
                announced: false,
                leased: false,
                frame: dragged,
                move_from: CGPoint::ZERO,
                txid: TransactionId::default(),
            });
            c.active = true;
            c.begin();
            collect_requests(&mut rx);
            c.sample(now);
            assert!(!c.active, "instant target must retire immediately");
        }
        let requests = collect_requests(&mut rx);
        let Observed::Frame { frame, .. } = requests[0] else {
            panic!("frame");
        };
        assert_eq!(frame.origin.x.fract().abs(), 0.5);
        assert!(
            matches!(requests[1], Observed::Request(Request::EndWindowAnimation(id, _)) if id == wid)
        );

        // A completed camera must wake semantic reconciliation and leave the
        // presenter even when no new reactor command arrives.
        let idx = manager.motions.iter().position(|m| matches!(m, Motion::Viewport(_))).unwrap();
        let Motion::Viewport(mut camera) = manager.motions.swap_remove(idx) else {
            panic!("viewport");
        };
        // Removing completed cameras must not make the next focus jump instant.
        system.scroll_by_delta(layout, 1.0);
        camera.presentation = system.presentation(layout).unwrap().0;
        camera.animate = true;
        camera.active = true;
        let before = camera.windows[0].frame;
        let restarted = Instant::now();
        camera.replace(None);
        assert_eq!(
            camera.presentation.frame_at_offset(
                camera.windows[0].to,
                false,
                2.0,
                camera.presentation.offset()
            ),
            before
        );
        let target = camera.presentation.target();
        let from = camera.presentation.offset();
        assert_ne!(from, target, "next camera must start at the displayed position");
        camera.sample(restarted + Duration::from_millis(50));
        let current = camera.presentation.offset();
        assert!(
            (current - from) * (target - from) > 0.0 && (target - current) * (target - from) > 0.0
        );
        camera.sample(restarted + Duration::from_secs(1));
        assert!(!camera.active);
        assert_eq!(camera.presentation.offset(), target);
        collect_requests(&mut rx);
        camera.animate = false;
        camera.active = true;
        let expected_final = camera.windows[0].frame;
        let (sender, commands_rx) = AnimationSender::channel();
        let (events, mut events_rx) = crate::actor::channel();
        camera.events = Some(events);
        let state = camera.state.clone();
        state.lock().active = true;
        let runner = std::thread::spawn(move || AnimationManager::run(commands_rx));
        sender.send(Message::Camera(Box::new(camera))).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while state.lock().active && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(
            !state.lock().active,
            "completion cannot depend on another reactor event"
        );
        assert_eq!(sender.control.lock().frames[&wid].1, expected_final);
        drop(sender);
        runner.join().unwrap();
        assert!(matches!(
            events_rx.try_recv().unwrap().1,
            super::super::Event::CameraFinished
        ));
        let terminal = collect_requests(&mut rx);
        assert!(matches!(terminal.as_slice(), [
            Observed::Request(Request::BeginWindowAnimation(_, _)),
            Observed::Frame { frame, .. },
            Observed::Request(Request::EndWindowAnimation(_, _))
        ] if *frame == expected_final));
    }

    #[test]
    fn display_transfer_resets_scrolling_frames_and_preserves_tiling() {
        use wave_protocol::DisplaySelector;

        use super::super::testing::*;
        use super::super::{Command, Event, ReactorCommand};
        use crate::common::config::LayoutMode;
        use crate::layout_engine::LayoutCommand;

        let (mut apps, mut reactor) = test_context();
        let spaces = [SpaceId::new(1), SpaceId::new(2)];
        let screens = [rect(0., 0., 1000., 800.), rect(0., -1000., 1000., 800.)];
        reactor.handle_event(space_state_event(screens.to_vec(), spaces.map(Some).to_vec()));
        apps.make_app_and_settle(&mut reactor, 1, make_windows(2));
        for space in spaces {
            reactor.space_state.command_space = Some(space);
            reactor.handle_test_layout_command(LayoutCommand::SetWorkspaceLayout {
                workspace: None,
                mode: LayoutMode::Scrolling,
            });
        }
        let wid = WindowId::new(1, 1);
        let (sender, mut receiver) = AnimationSender::channel();
        reactor.animation_tx = Some(sender);
        let handle = reactor.app_manager.apps[&1].handle.clone();
        for turn in 0..4 {
            let source = turn % 2;
            let target = 1 - source;
            reactor.space_state.command_space = Some(spaces[source]);
            let retained = rect(20., screens[source].origin.y + 30., 400., 500.);
            reactor
                .animation_tx
                .as_ref()
                .unwrap()
                .control
                .lock()
                .frames
                .insert(wid, (handle.clone(), retained));
            // Within a Space, a new camera must preserve the last publication.
            reactor.present_camera(spaces[source], true, None, None).unwrap();
            let Message::Camera(source_camera) = receiver.commands.try_recv().unwrap() else {
                panic!("expected source camera");
            };
            assert_eq!(
                source_camera.windows.iter().find(|w| w.wid == wid).unwrap().frame,
                retained
            );
            // Leave older work queued across the cancellation fence.
            reactor
                .animation_tx
                .as_ref()
                .unwrap()
                .send(Message::Camera(source_camera))
                .unwrap();
            let uuid = reactor
                .space_state
                .screen_by_space(spaces[target])
                .unwrap()
                .display_uuid
                .clone();
            reactor.handle_event(Event::Command(Command::Reactor(
                ReactorCommand::MoveWindowToDisplay {
                    selector: if turn % 2 == 0 {
                        DisplaySelector::Uuid(uuid)
                    } else {
                        DisplaySelector::Direction(wave_protocol::Direction::Down)
                    },
                    window_id: Some(1),
                },
            )));
            let queued: Vec<_> = receiver.commands.try_iter().collect();
            let stop = queued
                .iter()
                .position(|m| matches!(m, Message::Stop(ids) if ids == &[wid]))
                .expect("transfer must fence the source presentation");
            let destination = queued
                .iter()
                .position(|m| matches!(m, Message::Camera(c) if c.identity.space == spaces[target]))
                .expect("destination camera");
            assert!(stop < destination);
            let Message::Camera(camera) = &queued[destination] else {
                unreachable!()
            };
            let window = camera.windows.iter().find(|w| w.wid == wid).unwrap();
            assert_eq!(
                window.frame, window.from,
                "start from the destination transfer frame"
            );
            assert!(window.frame.origin.y >= screens[target].origin.y);
            assert!(window.frame.origin.y < screens[target].max().y);
            let wsid = reactor.state.windows.window(wid).unwrap().info.sys_id.unwrap();
            reactor.handle_event(Event::WindowServerAppeared(
                wsid,
                spaces[source],
                super::super::SpaceEventKind::User,
            ));
            assert_eq!(reactor.assigned_space_for_window_id(wid), Some(spaces[target]));
            for (index, space) in spaces.into_iter().enumerate() {
                let gaps = reactor.config.settings.layout.gaps.clone();
                let layout = reactor.layout_manager.layout_engine.calculate_layout(
                    space,
                    screens[index],
                    &gaps,
                    Default::default(),
                );
                assert_eq!(layout.iter().any(|(id, _)| *id == wid), index == target);
            }
            let state = camera.state.clone();
            for message in queued {
                reactor.animation_tx.as_ref().unwrap().send(message).unwrap();
            }
            let runner = std::thread::spawn(move || AnimationManager::run(receiver));
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.lock().active && Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert!(!state.lock().active, "destination camera must run after Stop");
            let control = reactor.animation_tx.as_ref().unwrap().control.lock();
            assert!(!control.cancelled.contains(&wid));
            assert!(control.frames[&wid].1.origin.y < screens[target].max().y);
            drop(control);
            reactor.animation_tx.take();
            runner.join().unwrap();
            let (sender, next_receiver) = AnimationSender::channel();
            reactor.animation_tx = Some(sender);
            receiver = next_receiver;
        }
    }

    #[test]
    fn space_snapshot_preserves_animation_until_presentation_changes() {
        use super::super::testing::*;
        use crate::actor::reactor::Event;

        let (mut apps, mut reactor) = test_context();
        let space = SpaceId::new(1);
        let Event::SpaceStateChanged(mut snapshot) =
            space_state_event(vec![rect(0., 0., 1000., 800.)], vec![Some(space)])
        else {
            unreachable!()
        };
        reactor.handle_event(Event::SpaceStateChanged(snapshot.clone()));
        apps.make_app_and_settle(&mut reactor, 1, make_windows(1));
        let wid = WindowId::new(1, 1);
        let (sender, receiver) = AnimationSender::channel();
        let frame = rect(10., 10., 500., 400.);
        sender
            .control
            .lock()
            .frames
            .insert(wid, (reactor.app_manager.apps[&1].handle.clone(), frame));
        let control = Arc::clone(&sender.control);
        reactor.animation_tx = Some(sender);
        for revision in [snapshot.revision, snapshot.revision.saturating_sub(1)] {
            let mut restated = snapshot.clone();
            restated.revision = revision;
            reactor.handle_event(Event::SpaceStateChanged(restated));
            assert!(control.lock().frames.contains_key(&wid));
            assert!(
                receiver.commands.try_iter().all(|message| !matches!(message, Message::Stop(_)))
            );
        }
        snapshot.revision += 1;
        reactor.handle_event(Event::SpaceStateChanged(snapshot.clone()));
        assert!(control.lock().frames.contains_key(&wid));
        assert!(receiver.commands.try_iter().all(|message| !matches!(message, Message::Stop(_))));

        snapshot.revision += 1;
        snapshot.destroyed_spaces.insert(space);
        reactor.handle_event(Event::SpaceStateChanged(snapshot));
        assert!(!control.lock().frames.contains_key(&wid));
        assert!(receiver.commands.try_iter().any(|message| matches!(message, Message::Stop(_))));
    }

    #[test]
    fn cancellation_discards_pending_frames_and_does_not_replay_the_target() {
        let (handle, mut rx) = AppThreadHandle::channel();
        let wid = WindowId::new(1, 1);
        let (sender, commands_rx) = AnimationSender::channel();
        let runner = std::thread::spawn(move || AnimationManager::run(commands_rx));
        sender
            .send(Message::Replace(animation(
                &handle,
                wid,
                rect(0.0, 0.0, 10.0, 10.0),
                rect(100.0, 50.0, 10.0, 10.0),
            )))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        // Leave the display wake outstanding so cancellation must discard it.
        while !sender
            .control
            .lock()
            .frames
            .get(&wid)
            .is_some_and(|(_, frame)| frame.origin.x > 0.0)
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        let frames = sender.cancel(vec![wid]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, wid);
        assert!(frames[0].1.origin.x > 0.0 && frames[0].1.origin.x < 100.0);
        drop(sender);
        runner.join().unwrap();
        let requests = collect_requests(&mut rx);
        assert!(requests.iter().any(
            |r| matches!(r, Observed::Request(Request::CancelWindowAnimation(id, _, _)) if *id == wid)
        ));
        assert!(
            requests.iter().all(|r| matches!(
                r,
                Observed::Request(
                    Request::BeginWindowAnimation(_, _) | Request::CancelWindowAnimation(..)
                )
            )),
            "cancelled frames and the target cannot be replayed: {requests:?}"
        );
    }

    #[test]
    fn replacement_uses_last_animated_frame_for_continuing_windows() {
        let (tx, mut rx) = crate::actor::channel();
        let handle = AppThreadHandle::new_for_test(tx);
        let wid = WindowId::new(1, 1);
        let first = animation(
            &handle,
            wid,
            rect(0.0, 0.0, 10.0, 10.0),
            rect(50.0, 60.0, 10.0, 10.0),
        );
        let second = animation(
            &handle,
            wid,
            rect(50.0, 60.0, 10.0, 10.0),
            rect(80.0, 90.0, 10.0, 10.0),
        );

        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(first));
        assert!(matches!(
            collect_requests(&mut rx).as_slice(),
            [Observed::Request(Request::BeginWindowAnimation(req_wid, _))] if *req_wid == wid
        ));

        manager.tick_at(transition_state(&manager).unwrap().started + Duration::from_millis(10));
        let active = transition_state(&manager).unwrap();
        let continuing_frame = active.animation.windows[0].frame;
        assert_animation_pos(&collect_requests(&mut rx)[0], wid, continuing_frame.origin);

        manager.handle_message(Message::Replace(second));
        assert!(collect_requests(&mut rx).is_empty());

        let resumed_start = transition_state(&manager).unwrap().animation.windows[0].from;
        assert_eq!(resumed_start, continuing_frame);

        // The presenter publishes immediately after a replacement, before the
        // next display tick. Queries and subsequent layouts must see the last
        // displayed frame rather than the new command's stale starting frame.
        let mut control = PresenterControl::default();
        manager.publish_frames(&mut control, true);
        assert_eq!(control.frame(wid, CGRect::ZERO), continuing_frame);

        manager.tick_at(transition_state(&manager).unwrap().started + Duration::from_millis(10));
        let expected_next = get_frame(resumed_start, rect(80.0, 90.0, 10.0, 10.0), 1.0 / 30.0);
        assert_animation_pos(&collect_requests(&mut rx)[0], wid, expected_next.origin);
    }

    fn animation_contains(manager: &AnimationManager, wid: WindowId) -> bool {
        manager.motions.iter().flat_map(Motion::windows).any(|w| w.wid == wid)
    }

    #[test]
    fn replacement_only_restarts_changed_windows() {
        let (tx, mut rx) = crate::actor::channel();
        let handle = AppThreadHandle::new_for_test(tx);
        let wid1 = WindowId::new(1, 1);
        let wid2 = WindowId::new(1, 2);
        let wid3 = WindowId::new(1, 3);
        let mut first = empty_animation();
        first.add_window(
            &handle,
            wid1,
            rect(0.0, 0.0, 10.0, 10.0),
            rect(50.0, 60.0, 10.0, 10.0),
            TransactionId::default(),
        );
        first.add_window(
            &handle,
            wid2,
            rect(10.0, 0.0, 10.0, 10.0),
            rect(60.0, 60.0, 10.0, 10.0),
            TransactionId::default(),
        );
        let mut second = empty_animation();
        second.add_window(
            &handle,
            wid1,
            rect(50.0, 60.0, 10.0, 10.0),
            rect(80.0, 90.0, 10.0, 10.0),
            TransactionId::default(),
        );
        second.add_window(
            &handle,
            wid3,
            rect(20.0, 0.0, 10.0, 10.0),
            rect(90.0, 90.0, 10.0, 10.0),
            TransactionId::default(),
        );

        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(first));
        assert_eq!(collect_requests(&mut rx).len(), 2);
        manager.handle_message(Message::Replace(second));

        let requests = collect_requests(&mut rx);
        assert_eq!(requests.len(), 1);
        assert!(
            matches!(requests[0], Observed::Request(Request::BeginWindowAnimation(req_wid, _)) if req_wid == wid3)
        );
        assert!(animation_contains(&manager, wid2));

        let carried = transition_state(&manager)
            .unwrap()
            .animation
            .windows
            .iter()
            .find(|w| w.wid == wid2)
            .unwrap();
        assert_eq!(carried.to, rect(60.0, 60.0, 10.0, 10.0));
    }

    #[test]
    fn replacement_does_not_carry_over_explicitly_handled_windows() {
        let (tx, mut rx) = crate::actor::channel();
        let handle = AppThreadHandle::new_for_test(tx);
        let wid1 = WindowId::new(1, 1);
        let wid2 = WindowId::new(1, 2);
        let mut first = empty_animation();
        first.add_window(
            &handle,
            wid1,
            rect(0.0, 0.0, 10.0, 10.0),
            rect(50.0, 60.0, 10.0, 10.0),
            TransactionId::default(),
        );
        first.add_window(
            &handle,
            wid2,
            rect(10.0, 0.0, 10.0, 10.0),
            rect(60.0, 60.0, 10.0, 10.0),
            TransactionId::default(),
        );
        let mut second = empty_animation();
        second.add_window(
            &handle,
            wid1,
            rect(50.0, 60.0, 10.0, 10.0),
            rect(80.0, 90.0, 10.0, 10.0),
            TransactionId::default(),
        );
        second.mark_handled(wid2);

        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(first));
        let _ = collect_requests(&mut rx);
        manager.handle_message(Message::Replace(second));

        assert!(!animation_contains(&manager, wid2));
    }

    #[test]
    fn skip_to_end_finishes_active_animation_and_applies_new_layout() {
        let (tx, mut rx) = crate::actor::channel();
        let handle = AppThreadHandle::new_for_test(tx);
        let wid = WindowId::new(1, 1);
        let first = animation(
            &handle,
            wid,
            rect(0.0, 0.0, 10.0, 10.0),
            rect(50.0, 60.0, 10.0, 10.0),
        );
        let second = animation(
            &handle,
            wid,
            rect(50.0, 60.0, 10.0, 10.0),
            rect(80.0, 90.0, 10.0, 10.0),
        );

        let mut manager = AnimationManager::new();
        manager.handle_message(Message::Replace(first));
        manager.handle_message(Message::SkipToEnd(second));

        let requests = collect_requests(&mut rx);
        assert_eq!(requests.len(), 4);
        assert!(
            matches!(requests[0], Observed::Request(Request::BeginWindowAnimation(req_wid, _)) if req_wid == wid)
        );
        assert_animation_frame(&requests[1], wid, rect(50.0, 60.0, 10.0, 10.0));
        assert!(
            matches!(requests[2], Observed::Request(Request::EndWindowAnimation(req_wid, _)) if req_wid == wid)
        );
        assert_set_window_frame(&requests[3], wid, rect(80.0, 90.0, 10.0, 10.0));
    }
}
