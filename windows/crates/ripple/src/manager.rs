//! The window manager: it keeps the layout engine told about windows and monitors, runs hotkey
//! commands, and moves windows where the engine says.
//!
//! The portable engine owns workspace selection. This adapter delivers its decisions to Windows.

use std::path::PathBuf;
use std::process::Command as Process;
use std::time::{Duration, Instant};

use ripple_core::commands::{ConfiguredLayoutCommand, ExecCmd, WmCmd, WmCommand};
use ripple_core::common::collections::{HashMap, HashSet};
use ripple_core::common::config::{
    AnimationEasing, BorderSettings, CapsLockSettings, Config, SYSTEM_COLOR, parse_hex_rgba,
};
use ripple_core::display::{
    ScreenId, ScreenInfo, SpaceId, resolve_display_preference, warp_horizontal_cursor,
};
use ripple_core::geometry::{Point, Rect};
use ripple_core::hotkey::Hotkey;
use ripple_core::layout_engine::{LayoutCommand, LayoutEngine, LayoutEvent, RestoreRequest};
use ripple_core::model::WindowStore;
use ripple_core::model::reactor::Command;
use ripple_core::motion::{Frame as MotionFrame, Motion, ease, slowest_refresh};
use ripple_core::overview::Scope;
use ripple_core::window::{NativeId, WindowId};
use ripple_protocol::{ReactorCommand, WorkspaceSelector};
use ripple_win32::events::{Event, Flow, LocationWatch, Signaller};
use ripple_win32::frame_clock::FrameClock;
use ripple_win32::monitor::{self, MonitorId};
use ripple_win32::window::{self, Border};

use crate::{hotkeys, rescue, settings};

mod displays;
mod focus;
mod metrics;
mod outline;
mod overview;
mod preview;
mod requests;
mod stack_bars;

pub(crate) use requests::PIPE;

/// How far a window may sit from its target, in pixels, before ripple moves it again.
const TOLERANCE: f64 = 1.0;

/// The signal code for a frame of motion, from the frame clock.
pub(crate) const FRAME: u32 = 2;

/// A monitor, as the engine sees it: one space.
#[derive(Debug)]
struct Display {
    monitor: MonitorId,
    space: SpaceId,
    /// Full physical monitor rectangle, in pixels (used for edge detection such as mouse warp).
    bounds: Rect,
    work_area: Rect,
    /// Refresh rate in hertz, or 0 when unknown.
    refresh: f64,
    /// Its device name, which config overrides per display use.
    device: String,
    /// Pixels to the point: 1.25 at 125%.
    scale: f64,
}

/// The space each monitor has had, by device name, so a monitor that's disconnected and
/// connected again gets its workspaces back.
#[derive(Debug, Default)]
struct Spaces {
    by_device: HashMap<String, SpaceId>,
}

impl Spaces {
    /// The space for the monitor named `device`, made the first time it's seen.
    fn of(&mut self, device: &str) -> SpaceId {
        let next =
            SpaceId::new(u64::try_from(self.by_device.len()).unwrap_or(u64::MAX).saturating_add(1));
        *self.by_device.entry(device.to_owned()).or_insert(next)
    }
}

/// A window ripple manages.
#[derive(Debug)]
struct Managed {
    native: NativeId,
    space: SpaceId,
}

/// The window manager.
pub(crate) struct Manager {
    config: Config,
    /// Path to the config file, for settings updates over the pipe.
    config_path: PathBuf,
    /// Log where windows would go instead of moving them.
    dry_run: bool,
    engine: LayoutEngine,
    store: WindowStore,
    displays: Vec<Display>,
    spaces: Spaces,
    /// The display last focused or switched on, used when no managed window has focus.
    last_active_space: Option<SpaceId>,
    windows: HashMap<WindowId, Managed>,
    by_native: HashMap<NativeId, WindowId>,
    /// Spaces `toggle_space_activated` turned off: their windows are left where they are.
    inactive: HashSet<SpaceId>,
    /// A `reload_config` binding ran; the caller reloads, since it owns the hotkeys.
    reload_requested: bool,
    /// Active hotkey binding mode (`"default"` unless switched via `binding_mode`).
    binding_mode: String,
    /// Pending hotkey re-registration after a binding mode switch.
    binding_mode_dirty: bool,
    /// Last layout target attempted per window, so apps that clamp or refuse their size are not
    /// re-animated endlessly on unrelated relayouts.
    last_targets: HashMap<WindowId, Rect>,
    /// One-shot post-landing verification for windows that just finished moving (catches async
    /// `WM_DPICHANGED` or cross-monitor border-inset drift without looping on stubborn apps).
    pending_verify: HashMap<WindowId, (Rect, Instant)>,
    /// Windows moving to their places, when `animate` is on.
    motion: Option<Motion>,
    tick: ripple_core::motion::Tick,
    metrics: metrics::Metrics,
    focus: focus::Focus,
    /// Ticks once per frame while something moves.
    clock: Option<FrameClock>,
    /// The border each window was last given, so only changes reach Windows.
    borders: HashMap<NativeId, Border>,
    /// The pipe programs such as `ripple-cli` talk to ripple through.
    pipe: Option<ripple_win32::pipe::PipeServer>,
    /// Programs listening for events.
    subscribers: Vec<requests::Subscriber>,
    /// Programs spawned when matching events happen.
    cli_subscriptions: Vec<requests::CliSubscription>,
    /// Windows excluded from ripple's layout while an external client holds a claim.
    claims: HashMap<NativeId, requests::Claim>,
    /// What subscribers have been told.
    published: requests::Published,
    /// Watches which window the pointer is over, while focus follows mouse is on.
    pointer: Option<ripple_win32::pointer::PointerWatch>,
    /// Windows that go straight to their next place rather than moving there: new windows,
    /// which appear in their tile, and windows on hidden workspaces, which leave and come back
    /// at once, as in wave.
    placed_directly: HashMap<WindowId, Direct>,
    /// The overview, while it's open.
    overview: Option<overview::Session>,
    /// The focused window's outline and any fading-out outlines, for borders wider than one pixel.
    outlines: outline::OutlineState,
    /// The preview of where a dragged window will land, made the first time it's needed.
    preview: Option<ripple_win32::overlay::Overlay>,
    /// Floating Poimandres stack tab bars, one per multi-window stack container.
    stack_bars: Vec<ripple_win32::stack_bar::StackBar>,
    /// Windows being moved or resized by hand, with their frames when it started.
    dragging: HashMap<NativeId, Rect>,
    /// Borders fading from one color to another, as focus moves.
    fades: HashMap<NativeId, Fade>,
    /// Windows left alone for being full screen, watched until they leave it.
    fullscreen: HashSet<NativeId>,
    /// Reports window moves while any window is full screen.
    watch: Option<LocationWatch>,
}

impl Manager {
    pub(crate) fn new(config: Config, config_path: PathBuf, dry_run: bool) -> Self {
        let engine = LayoutEngine::new(&config.virtual_workspaces, &config.settings.layout, None);
        Self {
            config,
            config_path,
            dry_run,
            engine,
            store: WindowStore::default(),
            displays: Vec::new(),
            spaces: Spaces::default(),
            last_active_space: None,
            windows: HashMap::default(),
            by_native: HashMap::default(),
            inactive: HashSet::default(),
            reload_requested: false,
            binding_mode: "default".to_owned(),
            binding_mode_dirty: false,
            last_targets: HashMap::default(),
            pending_verify: HashMap::default(),
            motion: None,
            tick: ripple_core::motion::Tick::default(),
            metrics: metrics::Metrics::default(),
            focus: focus::Focus::default(),
            clock: None,
            fullscreen: HashSet::default(),
            borders: HashMap::default(),
            fades: HashMap::default(),
            dragging: HashMap::default(),
            preview: None,
            stack_bars: Vec::new(),
            outlines: outline::OutlineState::default(),
            overview: None,
            placed_directly: HashMap::default(),
            pointer: None,
            pipe: None,
            subscribers: Vec::new(),
            cli_subscriptions: Vec::new(),
            claims: HashMap::default(),
            published: requests::Published::default(),
            watch: None,
        }
    }

    /// Finds the monitors and the windows already open, and tiles them.
    pub(crate) fn start(&mut self) {
        self.find_displays();
        // Back to front, so the window in front is admitted last and ends up focused.
        for native in window::all().into_iter().rev() {
            self.admit(native);
        }
        if let Some(native) = window::foreground() {
            let _ = self.focused(native);
        }
        self.relayout();
        self.paint_borders();
        self.watch_pointer();
        // What subscribers hear about is change from here.
        self.publish_changes();
    }

    /// Watches the pointer while focus follows mouse or stacked-display warp is on, and stops
    /// when both are off.
    fn watch_pointer(&mut self) {
        let warp = self.config.settings.horizontal_mouse_warp.is_some();
        let wanted = self.config.settings.focus_follows_mouse || warp;
        ripple_win32::pointer::set_warp_enabled(warp);
        if wanted && self.pointer.is_none() {
            self.pointer = ripple_win32::pointer::PointerWatch::start();
            if self.pointer.is_none() {
                tracing::warn!("couldn't watch the pointer; focus won't follow it");
            }
        } else if !wanted {
            self.pointer = None;
        }
    }

    /// Warps the pointer across vertically stacked displays when `horizontal_mouse_warp` is set.
    fn pointer_moved(&self, x: i32, y: i32) {
        let Some(mode) = self.config.settings.horizontal_mouse_warp else {
            return;
        };
        let bounds: Vec<Rect> = self.displays.iter().map(|display| display.bounds).collect();
        if let Some(target) =
            warp_horizontal_cursor(Point::new(f64::from(x), f64::from(y)), &bounds, mode)
        {
            if self.dry_run {
                tracing::debug!(?target, "would warp pointer across stacked displays");
            } else {
                window::move_cursor(target);
            }
        }
    }

    /// The pointer crossed into a window: with focus follows mouse on, focus it, unless the
    /// disable key is held, or the focused window isn't one ripple manages, such as a menu or a
    /// dialog it would be rude to take focus from.
    fn pointer_over(&mut self, native: NativeId) {
        let settings = &self.config.settings;
        if !settings.focus_follows_mouse
            || !self.by_native.get(&native).is_some_and(|&id| self.visible(id))
            || settings
                .focus_follows_mouse_disable_hotkey
                .as_ref()
                .is_some_and(ripple_win32::pointer::is_held)
        {
            return;
        }
        if let Some(focused) = window::foreground()
            && (focused == native || !self.by_native.contains_key(&focused))
        {
            return;
        }
        self.request_focus(native, false);
    }

    /// Switches to a reloaded config, keeping every window where it is.
    ///
    /// # Errors
    ///
    /// Why the engine refused the config's workspaces; the running config stays.
    pub(crate) fn reload(&mut self, config: Config) -> Result<(), String> {
        self.engine.apply_config(&self.store, &config)?;
        self.focus.cancel(&mut self.metrics);
        if self.config.settings.animation_fps.to_bits() == config.settings.animation_fps.to_bits() {
            self.metrics.cancel_all();
        } else {
            self.metrics.reset_display_history();
        }
        self.config = config;
        // If the reloaded config dropped the current binding mode, return to default.
        if self.binding_mode != "default"
            && hotkeys::mode_keys(&self.config, &self.binding_mode).is_none()
        {
            let previous = std::mem::replace(&mut self.binding_mode, "default".to_owned());
            self.publish_binding_mode(&previous);
        }
        self.last_targets.clear();
        self.pending_verify.clear();
        self.sync_visible_spaces();
        self.sync_window_spaces();
        self.scale_layout();
        // Reload can reassign workspaces. Never flush old destinations into the new layout.
        self.motion = None;
        self.relayout();
        self.paint_borders();
        self.watch_pointer();
        self.publish_config_change();
        Ok(())
    }

    /// The shared wake must be fast enough for the fastest connected display.
    fn wake_rate(&self) -> f64 {
        self.displays
            .iter()
            .map(|display| slowest_refresh([display.refresh]))
            .reduce(f64::max)
            .unwrap_or(60.)
    }

    fn motion_fps(&self) -> f64 {
        let fps = self.config.settings.animation_fps;
        if fps > 0. { fps } else { self.wake_rate() }
    }

    fn display_fps(&self, refresh: f64) -> f64 {
        let rate = slowest_refresh([refresh]);
        let cap = self.config.settings.animation_fps;
        if cap > 0. { cap.min(rate) } else { rate }
    }

    /// Places the frames due now, and stops the clock once the motion is done.
    pub(crate) fn frame(&mut self) {
        let now = Instant::now();
        if ripple_win32::theme::moving() {
            ripple_win32::theme::step(now);
            self.repaint_palette();
        }
        let slack = Duration::from_secs_f64(0.5 / self.wake_rate());
        if let Some(motion) = self.motion.as_mut() {
            let mut tick = std::mem::take(&mut self.tick);
            motion.tick_into(now, slack, &mut tick);
            self.place(&tick.frames, true);
            if tick.next.is_none() {
                self.motion = None;
            }
            self.tick = tick;
        }
        self.verify_landings(now);
        self.finish_focus(now);
        self.fade_borders();
        let had_overview = self.overview.is_some();
        let zooming = self.step_overview();
        if had_overview && self.overview.is_none() {
            self.paint_borders();
            self.publish_changes();
        }
        let previewing = self.update_drop_preview();
        // The outline follows its window as it moves, and fades in/out smoothly on focus changes.
        let outline_fading = self.update_outline(window::foreground);
        let dragging = !self.dragging.is_empty();
        if let Some(clock) = &self.clock {
            let continuous = self.motion.is_some()
                || ripple_win32::theme::moving()
                || !self.fades.is_empty()
                || outline_fading
                || zooming
                || previewing
                || dragging;
            let next_check = if continuous {
                None
            } else {
                self.pending_verify
                    .values()
                    .map(|&(_, due)| due)
                    .chain(self.focus.deadline())
                    .min()
            };
            if let Some(timing) = clock.finish_frame_with_timing(now, continuous, next_check) {
                self.metrics.wake(timing);
            }
        }
        self.metrics.frame(now);
    }

    /// Performs a one-shot landing check after a window finishes moving, correcting any async
    /// `WM_DPICHANGED` or cross-monitor border-inset drift without re-animating stubborn apps.
    fn verify_landings(&mut self, now: Instant) {
        if self.dry_run || self.pending_verify.is_empty() {
            return;
        }
        let due: Vec<(WindowId, Rect)> = self
            .pending_verify
            .iter()
            .filter_map(|(&id, &(target, deadline))| (now >= deadline).then_some((id, target)))
            .collect();
        for (id, target) in due {
            self.pending_verify.remove(&id);
            let Some(managed) = self.windows.get(&id) else {
                continue;
            };
            if self.dragging.contains_key(&managed.native)
                || self.fullscreen.contains(&managed.native)
                || self.inactive.contains(&managed.space)
                || self.last_targets.get(&id) != Some(&target)
                || !self.visible(id)
                || self.active_transition(id).is_some()
            {
                continue;
            }
            let correction = window::frame(managed.native)
                .is_some_and(|current| !current.is_within(TOLERANCE, target))
                && !window::is_fullscreen(managed.native);
            self.metrics.landing(id, managed.space, correction);
            if correction
                && !self
                    .metrics
                    .submit(true, || window::place_managed(managed.native, target, true))
            {
                self.last_targets.remove(&id);
            }
        }
    }

    fn active_transition(&self, id: WindowId) -> Option<&ripple_core::motion::Transition> {
        self.motion.as_ref()?.active_transition(id)
    }

    /// Cancels any active motion for `id` without moving other animating windows (used when the
    /// user grabs a window mid-flight).
    fn cancel_motion_for(&mut self, id: WindowId) {
        self.pending_verify.remove(&id);
        self.metrics.cancel(id);
        let Some(running) = self.motion.take().filter(|running| !running.is_complete()) else {
            return;
        };
        let mut next = Motion::new(
            self.motion_fps(),
            self.config.settings.animation_duration,
            self.config.settings.animation_easing,
        );
        next.mark_handled(id);
        let remaining = running.interrupt(next, Instant::now());
        if !remaining.is_empty() {
            self.motion = Some(remaining);
        }
    }

    fn ensure_clock(&mut self, interval: Duration) -> Option<&FrameClock> {
        if self.clock.is_none() {
            let interval = interval.min(Duration::from_secs_f64(self.wake_rate().recip()));
            self.clock = FrameClock::new(Signaller::for_this_thread(), FRAME, interval);
        }
        self.clock.as_ref()
    }

    /// Continuous wakes are reserved for motion, fades, Overview and direct manipulation.
    fn run_clock(&mut self, interval: Duration) -> bool {
        self.ensure_clock(interval).inspect(|clock| clock.run()).is_some()
    }

    /// Gives each fading border its color for now, and ends the fades that are done.
    fn fade_borders(&mut self) {
        let now = Instant::now();
        let duration = self.border_fade_duration();
        self.fades.retain(|&native, fade| {
            let (color, done) = fade.at(now, duration);
            let applied = if done {
                fade.final_border
            } else {
                let (red, green, blue) = color;
                Border::Color(red, green, blue)
            };
            let shown = window::set_border(native, applied);
            shown && !done
        });
    }

    /// Track successful landings independently, even when other windows are still moving.
    fn place(&mut self, frames: &[MotionFrame], verify: bool) {
        for frame in frames {
            let Some(managed) = self.windows.get(&frame.window) else {
                continue;
            };
            let target = frame.frame.round();
            if !frame.landed && self.last_targets.get(&frame.window) == Some(&target) {
                continue;
            }
            let Some((bounds, at)) = self.metrics.submit_with_sample(frame.set_size, || {
                window::place_managed_observed(managed.native, target, frame.set_size)
            }) else {
                self.metrics.cancel(frame.window);
                self.last_targets.remove(&frame.window);
                continue;
            };
            if verify {
                self.metrics.observe(frame.window, managed.space, at, bounds, frame.landed);
            } else {
                self.metrics.cancel(frame.window);
            }
            self.last_targets.insert(frame.window, target);
            if frame.landed && verify {
                self.pending_verify.insert(
                    frame.window,
                    (target, Instant::now() + Duration::from_millis(80)),
                );
            }
        }
    }

    /// Sets windows moving from where they are to their targets, continuing any motion already
    /// running.
    fn animate(&mut self, moves: Vec<(WindowId, Rect, Rect)>, handled: &[WindowId]) {
        let settings = &self.config.settings;
        let mut next = Motion::new(
            self.motion_fps(),
            settings.animation_duration,
            settings.animation_easing,
        );
        for (id, from, to) in moves {
            let rate = self
                .windows
                .get(&id)
                .and_then(|managed| self.display_on(managed.space))
                .map_or(60., |display| display.refresh);
            let fps = self.display_fps(rate);
            next.add_with_interval(id, from, to, Duration::from_secs_f64(fps.recip()));
        }
        for &id in handled {
            if self.active_transition(id).is_some() {
                next.mark_handled(id);
            }
            self.metrics.cancel(id);
        }
        let now = Instant::now();
        let next =
            if let Some(running) = self.motion.take().filter(|running| !running.is_complete()) {
                running.interrupt(next, now)
            } else {
                let mut next = next;
                next.start(now);
                next
            };
        if next.is_empty() {
            return;
        }
        if self.run_clock(next.interval()) {
            self.motion = Some(next);
        } else {
            // No clock: place everything at once.
            let mut next = next;
            let frames = next.finish(now);
            self.place(&frames, false);
        }
    }

    /// Whether a `reload_config` binding ran since the last call.
    pub(crate) fn take_reload_request(&mut self) -> bool {
        std::mem::take(&mut self.reload_requested)
    }

    /// Returns the new mode's hotkeys and caps lock settings when a `binding_mode` command ran.
    pub(crate) fn take_binding_mode_keys(
        &mut self,
    ) -> Option<(Vec<(Hotkey, WmCommand)>, CapsLockSettings)> {
        if !std::mem::take(&mut self.binding_mode_dirty) {
            return None;
        }
        let keys = hotkeys::mode_keys(&self.config, &self.binding_mode)?;
        Some((keys, self.config.settings.caps_lock))
    }

    /// Switches to the named hotkey binding mode if it exists in the current config.
    pub(super) fn switch_binding_mode(&mut self, mode: &str) {
        if hotkeys::mode_keys(&self.config, mode).is_none() {
            tracing::warn!(mode, "unknown binding mode");
            return;
        }
        if self.binding_mode == mode {
            return;
        }
        let previous = std::mem::replace(&mut self.binding_mode, mode.to_owned());
        self.binding_mode_dirty = true;
        tracing::info!(mode, "switched binding mode");
        self.publish_binding_mode(&previous);
    }

    /// Turns tiling off for the active space, leaving its windows where they are, or back on.
    fn toggle_space(&mut self) {
        let Some(space) = self.active_space() else {
            return;
        };
        if self.inactive.remove(&space) {
            tracing::info!(?space, "tiling again");
            self.relayout();
        } else {
            self.inactive.insert(space);
            self.focus.cancel(&mut self.metrics);
            let ids: Vec<_> = self
                .windows
                .iter()
                .filter_map(|(&id, managed)| (managed.space == space).then_some(id))
                .collect();
            for id in ids {
                self.cancel_motion_for(id);
                self.last_targets.remove(&id);
            }
            self.update_stack_bars();
            tracing::info!(?space, "tiling paused; windows stay where they are");
        }
    }

    /// Finds the monitors and tells the engine about each one's space.
    fn find_displays(&mut self) {
        let mut displays = Vec::new();
        for monitor in monitor::all() {
            let space = self.spaces.of(&monitor.device);
            tracing::info!(
                device = %monitor.device,
                scale = monitor.scale,
                work_area = ?monitor.work_area,
                "monitor"
            );
            self.engine.update_space_display(space, Some(monitor.device.clone()));
            displays.push(Display {
                monitor: monitor.id,
                space,
                bounds: monitor.frame,
                work_area: monitor.work_area,
                refresh: monitor.refresh,
                device: monitor.device,
                scale: monitor.scale,
            });
        }
        self.displays = displays;
        self.sync_visible_spaces();
        for display in &self.displays {
            let _ = self.engine.handle_event(
                &mut self.store,
                LayoutEvent::SpaceExposed(display.space, display.work_area.size),
            );
        }
        self.sync_window_spaces();
        self.scale_layout();
    }

    /// Seeds and aligns workspace ownership across all connected displays (for both per-display
    /// and global workspace modes, honoring `[virtual_workspaces.workspace_rules]` display
    /// preferences).
    fn sync_visible_spaces(&mut self) {
        let screens: Vec<ScreenInfo> = self
            .displays
            .iter()
            .enumerate()
            .map(|(index, display)| ScreenInfo {
                id: ScreenId::new(u32::try_from(index).unwrap_or(u32::MAX)),
                frame: display.work_area,
                scale: display.scale,
                is_builtin: index == 0,
                device_id: display.device.clone(),
                name: None,
                space: Some(display.space),
            })
            .collect();
        let spaces: Vec<SpaceId> = self.displays.iter().map(|display| display.space).collect();
        self.engine
            .workspaces_mut()
            .ensure_visible_spaces(&spaces, screens.len(), |preferences| {
                resolve_display_preference(preferences, &screens, |screen| screen.space.is_some())
                    .and_then(|screen| screen.space)
            });
    }

    /// Synchronizes each managed window's recorded display space with the workspace store after
    /// layout or workspace operations that may move windows across displays.
    pub(super) fn sync_window_spaces(&mut self) {
        for (&id, managed) in &mut self.windows {
            if let Some(workspace) = self.store.workspace_for_window(id) {
                let space = self.engine.workspaces()[workspace].space;
                if managed.space != space {
                    managed.space = space;
                    self.pending_verify.remove(&id);
                    self.last_targets.remove(&id);
                }
            }
        }
    }

    /// Gives the engine the layout settings in each display's pixels. The config's sizes are in
    /// points, as on the Mac, so gaps match what they were there at any scale.
    fn scale_layout(&mut self) {
        let mut layout = self.config.settings.layout.clone();
        layout.gaps = layout.gaps.scaled_for_displays(
            self.displays.iter().map(|display| (display.device.as_str(), display.scale)),
        );
        self.engine.set_layout_settings(&layout);
    }

    /// Catches up with monitors that came, went or moved. Windows left on a monitor that's gone
    /// were moved by Windows to one still here, so they're managed again where they are now.
    fn displays_changed(&mut self) {
        self.focus.cancel(&mut self.metrics);
        // Recompute deadlines and destinations after a mode change or monitor removal.
        self.motion = None;
        self.metrics.reset_display_history();
        self.pending_verify.clear();
        self.last_targets.clear();
        self.clock = None;
        self.find_displays();
        let homeless: Vec<NativeId> = self
            .windows
            .values()
            .filter(|managed| !self.displays.iter().any(|display| display.space == managed.space))
            .map(|managed| managed.native)
            .collect();
        if !homeless.is_empty() {
            tracing::info!(
                windows = homeless.len(),
                "rehoming windows from a monitor that's gone"
            );
        }
        for native in homeless {
            self.release(native);
            self.admit(native);
        }
        self.relayout();
    }

    /// The display a window is on.
    fn display_of(&self, native: NativeId) -> Option<&Display> {
        let monitor = monitor::of_window(native);
        self.displays
            .iter()
            .find(|display| Some(display.monitor) == monitor)
            .or_else(|| self.displays.first())
    }

    /// Starts managing a window if it's one ripple should tile. Returns whether it did.
    pub(super) fn admit(&mut self, native: NativeId) -> bool {
        if self.by_native.contains_key(&native) || self.claims.contains_key(&native) {
            return false;
        }
        let Some(report) = window::report(native) else {
            return false;
        };
        if !report.manageable {
            return false;
        }
        if report.fullscreen {
            tracing::debug!(title = %report.info.title, "left alone: full screen");
            self.watch_fullscreen(native);
            return false;
        }
        let Some(id) = WindowId::try_new(report.pid, native.get()) else {
            return false;
        };
        let Some(space) = self.display_of(native).map(|display| display.space) else {
            return false;
        };
        self.engine.admit_window(&mut self.store, space, id, report.info);
        self.windows.insert(id, Managed { native, space });
        self.by_native.insert(native, id);
        self.placed_directly.insert(id, Direct::Opened);
        true
    }

    /// Stops managing a window. Returns whether it was managed.
    pub(super) fn release(&mut self, native: NativeId) -> bool {
        if self.focus.target() == Some(native) {
            self.focus.cancel(&mut self.metrics);
        }
        self.unpaint(native);
        let Some(id) = self.by_native.remove(&native) else {
            return false;
        };
        self.cancel_motion_for(id);
        if self.dragging.remove(&native).is_some() {
            self.hide_drop_preview();
        }
        self.windows.remove(&id);
        self.placed_directly.remove(&id);
        self.last_targets.remove(&id);
        let _ = self.engine.release_window(&mut self.store, id);
        true
    }

    /// Reacts to a window taking focus. If the window belongs to an inactive workspace (such as
    /// after clicking it in the Windows taskbar or Alt+Tab), switches its display to that
    /// workspace so the window unparks onto the screen. Returns whether layout needs updating.
    fn focused(&mut self, native: NativeId) -> bool {
        let Some(&id) = self.by_native.get(&native) else {
            return false;
        };
        self.sync_window_spaces();
        let Some(space) = self.windows.get(&id).map(|managed| managed.space) else {
            return false;
        };
        self.last_active_space = Some(space);
        let blacklisted = !self.config.settings.auto_focus_blacklist.is_empty()
            && window::report(native).and_then(|report| report.info.exe).is_some_and(|exe| {
                self.config
                    .settings
                    .auto_focus_blacklist
                    .iter()
                    .any(|entry| entry.eq_ignore_ascii_case(&exe))
            });
        if blacklisted
            && !self.engine.workspaces().is_window_in_active_workspace(&self.store, space, id)
        {
            return false;
        }
        let switched = self.engine.reveal_window(&mut self.store, space, id);
        self.metrics.switches += u64::from(switched);
        let outcome =
            self.engine.handle_event(&mut self.store, LayoutEvent::WindowFocused(space, id));
        switched || outcome.response.changed
    }

    /// Leaves a full-screen window be, and watches for it to leave full screen.
    fn watch_fullscreen(&mut self, native: NativeId) {
        self.fullscreen.insert(native);
        if self.watch.is_none() {
            self.watch = LocationWatch::start();
        }
    }

    /// A window moved. One that was full screen and isn't anymore is tiled again, or for the
    /// first time if it opened full screen. Returns whether the layout changed.
    fn moved(&mut self, native: NativeId) -> bool {
        if !self.fullscreen.contains(&native) || window::is_fullscreen(native) {
            return false;
        }
        self.fullscreen.remove(&native);
        if self.fullscreen.is_empty() {
            self.watch = None;
        }
        tracing::debug!(?native, "left full screen");
        self.by_native.contains_key(&native) || self.admit(native)
    }

    /// Stops watching a window that's gone.
    fn forget_fullscreen(&mut self, native: NativeId) {
        if self.fullscreen.remove(&native) && self.fullscreen.is_empty() {
            self.watch = None;
        }
    }

    pub(crate) fn palette_visible(&self) -> bool {
        let settings = &self.config.settings;
        settings.animate
            && settings.animation_duration > 0.0
            && (self.overview.is_some()
                || !self.stack_bars.is_empty()
                || (settings.ui.borders.enabled
                    && settings.ui.borders.active_color == "theme"
                    && settings.ui.borders.width > 1.0
                    && !self.windows.is_empty()))
    }

    /// Palette changes never invoke layout, move windows or reset the overview.
    pub(crate) fn recolor(&mut self) {
        if self.config.settings.ui.borders.active_color == "theme" {
            // The native border already has a fade. Set its target once per selection.
            self.paint_borders();
        }
        if ripple_win32::theme::moving() {
            if self.run_clock(Duration::from_secs_f64(self.motion_fps().recip())) {
                return;
            }
            ripple_win32::theme::finish();
        }
        self.repaint_palette();
    }

    fn repaint_palette(&mut self) {
        if let Some(session) = &self.overview {
            session.window.repaint();
        }
        for bar in &self.stack_bars {
            bar.repaint();
        }
        if self.config.settings.ui.borders.active_color == "theme" {
            let (r, g, b) = ripple_win32::theme::accent();
            self.outlines.focus_color = Some(Border::Color(r, g, b));
        }
    }

    /// Colors each managed window's border for whether it has focus, as the config says.
    pub(super) fn paint_borders(&mut self) {
        if self.dry_run {
            return;
        }
        let (active, inactive) =
            border_palette(&self.config.settings.ui.borders, window::accent_color);
        self.outlines.focus_color = Some(active);
        let focused = window::foreground();
        let outline_fading = self.update_outline(|| focused);
        let duration = self.border_fade_duration();
        let fade = !duration.is_zero();
        let now = Instant::now();
        let mut fading = outline_fading;
        for managed in self.windows.values() {
            let native = managed.native;
            let wanted = if focused == Some(native) {
                active
            } else {
                inactive
            };
            // A window never painted that should look as Windows draws it is left untouched.
            let last = self.borders.get(&native).copied().unwrap_or(Border::Default);
            if last == wanted {
                continue;
            }
            // Fade smoothly whenever either endpoint is a colored border, using a neutral dark
            // fallback when transitioning to/from Windows' default or hidden border.
            if fade && (matches!(last, Border::Color(..)) || matches!(wanted, Border::Color(..))) {
                let from = self
                    .fades
                    .get(&native)
                    .map_or_else(|| border_rgb(last), |old| old.at(now, duration).0);
                let to = border_rgb(wanted);
                if from != to {
                    self.fades.insert(native, Fade {
                        from,
                        to,
                        final_border: wanted,
                        started: now,
                    });
                    self.borders.insert(native, wanted);
                    fading = true;
                    continue;
                }
            }
            if window::set_border(native, wanted) {
                self.fades.remove(&native);
                self.borders.insert(native, wanted);
            }
        }
        if fading && !self.run_clock(Duration::from_secs_f64(1.0 / self.motion_fps())) {
            // No clock: show the new colors at once.
            let fades: Vec<NativeId> = self.fades.keys().copied().collect();
            for native in fades {
                if let Some(fade) = self.fades.remove(&native) {
                    let _ = window::set_border(native, fade.final_border);
                }
            }
        }
    }

    /// Gives a window back the border Windows draws, when ripple stops managing it.
    fn unpaint(&mut self, native: NativeId) {
        self.fades.remove(&native);
        if self.borders.remove(&native).is_some_and(|border| border != Border::Default) {
            let _ = window::set_border(native, Border::Default);
        }
    }

    /// A window moved or resized by hand. A resize changes the split it's in. A move onto
    /// another tile swaps with it or goes beside it, as `[settings.drag_drop]` says; a move to
    /// another monitor joins that monitor's workspace; a floating window stays where it was
    /// dropped; anything else goes back in its place. Returns whether the layout changed.
    fn drag_ended(&mut self, native: NativeId) -> bool {
        let start = self.dragging.remove(&native);
        self.hide_drop_preview();
        let Some(&id) = self.by_native.get(&native) else {
            return false;
        };
        // After a manual move or resize, always allow re-placing the window on its tile.
        self.last_targets.remove(&id);
        self.pending_verify.remove(&id);
        let (Some(start), Some(end)) = (start, window::frame(native)) else {
            return true;
        };
        let cursor = window::cursor();
        let target_display = cursor
            .and_then(|pt| {
                self.displays
                    .iter()
                    .find(|display| display.work_area.contains(pt))
                    .or_else(|| self.displays.iter().find(|display| display.bounds.contains(pt)))
            })
            .or_else(|| self.display_of(native));
        let Some((space, area)) = target_display.map(|display| (display.space, display.work_area))
        else {
            return true;
        };
        let from_space = self.windows.get(&id).map(|managed| managed.space);
        let crossed_display = from_space.is_some_and(|from| from != space);
        if let Some(from) = from_space
            && crossed_display
        {
            tracing::debug!(?id, from_space = ?from, ?space, "dragged to another monitor");
            let _ = self.engine.move_window_to_space(&mut self.store, from, space, area.size, id);
            self.sync_window_spaces();
            self.last_active_space = Some(space);
        }
        if self.engine.is_window_floating(id) {
            if let Some(workspace) =
                self.engine.workspaces().workspace_for_window(&self.store, space, id)
            {
                self.engine.store_floating_position(workspace, id, end);
            }
            return true;
        }
        // Only treat size changes as a manual split resize when the window stayed on the same
        // monitor; crossing monitors with different DPI scales resizes the window automatically.
        let resized = (start.size.width - end.size.width).abs() > TOLERANCE
            || (start.size.height - end.size.height).abs() > TOLERANCE;
        if resized && !crossed_display {
            let screens: Vec<(SpaceId, Rect, Option<String>)> = self
                .displays
                .iter()
                .map(|display| (display.space, display.work_area, Some(display.device.clone())))
                .collect();
            let _ = self.engine.handle_event(&mut self.store, LayoutEvent::WindowResized {
                wid: id,
                old_frame: start,
                new_frame: end,
                screens: screens.into(),
            });
            return true;
        }
        let Some(cursor) = cursor else {
            return true;
        };
        let settings = self.config.settings.drag_drop;
        let dropped = self.engine.drop_window_at(
            space,
            id,
            cursor,
            |window| self.windows.get(&window).and_then(|managed| window::frame(managed.native)),
            &settings,
        );
        tracing::debug!(?id, dropped, "dragged by hand");
        true
    }

    /// Reacts to something that happened on the desktop.
    pub(crate) fn handle(&mut self, event: Event) {
        let changed = match event {
            Event::Shown(native) | Event::Uncloaked(native) | Event::Restored(native) => {
                self.admit(native)
            }
            Event::TitleChanged(native) => {
                self.refresh_title(native);
                let changed = self.admit(native);
                if !changed {
                    self.update_stack_bars();
                }
                changed
            }
            Event::Hidden(native)
            | Event::Destroyed(native)
            | Event::Cloaked(native)
            | Event::Minimized(native) => {
                self.forget_fullscreen(native);
                self.release(native)
            }
            Event::Moved(native) => self.moved(native),
            Event::Focused(native) => {
                // A window can become worth managing only once it has focus, like a new
                // window that set its title late.
                let admitted = self.admit(native);
                let current = window::foreground() == Some(native);
                self.metrics.stale_focus += u64::from(!current);
                if current {
                    self.confirm_focus(Instant::now(), Some(native));
                }
                let focus_changed = current && self.focused(native);
                admitted || focus_changed
            }
            Event::MoveSizeStarted(native) => {
                self.focus.cancel(&mut self.metrics);
                if let Some(&id) = self.by_native.get(&native) {
                    self.cancel_motion_for(id);
                }
                if let Some(frame) = window::frame(native) {
                    self.dragging.insert(native, frame);
                    self.start_drop_preview();
                }
                false
            }
            Event::MoveSizeEnded(native) => self.drag_ended(native),
            Event::PointerOver(native) => {
                self.pointer_over(native);
                false
            }
            Event::PointerMoved(x, y) => return self.pointer_moved(x, y),
            Event::Overview(input) => {
                self.overview_input(input);
                self.update_stack_bars();
                false
            }
            Event::StackTabSelected(native) => {
                let _ = self.select_stack_tab(native);
                false
            }
            Event::DisplaysChanged => {
                self.displays_changed();
                false
            }
            Event::Hotkey(_) | Event::Signal(_) => false,
        };
        if changed {
            self.relayout();
            self.refresh_overview();
        }
        self.paint_borders();
    }

    /// Routes commands through the same workspace policy as the portable reactor.
    fn active_space(&self) -> Option<SpaceId> {
        self.engine.command_space(
            &self.store,
            window::foreground().and_then(|native| self.by_native.get(&native).copied()),
            self.last_active_space,
            self.displays.iter().map(|d| (d.space, d.work_area)),
            window::cursor,
        )
    }

    /// Runs a hotkey's command.
    pub(crate) fn run(&mut self, command: WmCommand) -> Flow {
        tracing::debug!(?command, "running");
        match command {
            WmCommand::Sequence(commands) => {
                for command in commands {
                    if self.run(command) == Flow::Quit {
                        return Flow::Quit;
                    }
                }
            }
            WmCommand::Wm(command) => self.run_wm(command),
            WmCommand::ConfiguredLayout(ConfiguredLayoutCommand::ToggleWindowFloating(options)) => {
                self.layout(LayoutCommand::ToggleWindowFloatingWithOptions(options));
            }
            WmCommand::ConfiguredLayout(ConfiguredLayoutCommand::SwitchPresetColumnWidth) => {
                self.layout(LayoutCommand::SwitchPresetColumnWidth { backwards: false });
            }
            WmCommand::ReactorCommand(Command::Layout(command)) => self.layout(command),
            WmCommand::ReactorCommand(Command::Reactor(command)) => {
                return self.run_reactor(command);
            }
            WmCommand::ReactorCommand(Command::Metrics(command)) => {
                tracing::info!(?command, metrics=%self.metrics_snapshot());
            }
        }
        Flow::Continue
    }

    fn run_wm(&mut self, command: WmCmd) {
        match command {
            WmCmd::NextWorkspace => self.layout(LayoutCommand::NextWorkspace(None)),
            WmCmd::PrevWorkspace => self.layout(LayoutCommand::PrevWorkspace(None)),
            WmCmd::SwitchToWorkspace(selector) => {
                if let Some(index) = self.workspace_index(&selector) {
                    self.layout(LayoutCommand::SwitchToWorkspace(index));
                }
            }
            WmCmd::MoveWindowToWorkspace(workspace) => {
                self.layout(LayoutCommand::MoveWindowToWorkspace {
                    workspace,
                    follow: false,
                    window_id: None,
                });
            }
            WmCmd::CreateWorkspace => self.layout(LayoutCommand::CreateWorkspace),
            WmCmd::SwitchToLastWorkspace => self.layout(LayoutCommand::SwitchToLastWorkspace),
            WmCmd::CloseWindow => {
                if let Some(native) = window::foreground() {
                    self.close(native);
                }
            }
            WmCmd::Exec(command) => {
                if self.dry_run {
                    tracing::info!(?command, "would run");
                } else {
                    exec(&command);
                }
            }
            WmCmd::ToggleSpaceActivated => self.toggle_space(),
            WmCmd::ReloadConfig => self.reload_requested = true,
            WmCmd::ShowMissionControlAll => self.toggle_overview(Scope::All),
            WmCmd::ShowMissionControlCurrent => self.toggle_overview(Scope::Current),
            WmCmd::DismissMissionControl => self.dismiss_overview(),
            WmCmd::BindingMode(mode) => self.switch_binding_mode(&mode),
        }
    }

    fn run_reactor(&mut self, command: ReactorCommand) -> Flow {
        match command {
            ReactorCommand::SaveAndExit => return Flow::Quit,
            ReactorCommand::OpenSettings => settings::open_child(&self.config_path),
            ReactorCommand::BindingMode(mode) => self.switch_binding_mode(&mode),
            ReactorCommand::CloseWindow { native_id } => {
                if let Some(native) = native_id.map(NativeId::new).or_else(window::foreground) {
                    self.close(native);
                }
            }
            ReactorCommand::Debug => {
                if let Some(space) = self.active_space() {
                    self.engine.debug_tree_desc(space, "", true);
                }
            }
            ReactorCommand::Serialize => {
                let state = self.engine.serialize_to_string(&self.store);
                tracing::info!("layout state:\n{state}");
            }
            ReactorCommand::SaveLayout { path } => {
                self.engine.refresh_snapshot_windows(&mut self.store, |native| {
                    window::report(native).map(|report| report.info)
                });
                let active = self.active_space();
                match self.engine.save_current_layout(path.clone(), &self.store, active) {
                    Ok(()) => tracing::info!(path = %path.display(), "saved layout"),
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "couldn't save layout");
                    }
                }
            }
            ReactorCommand::RestoreLayout { path, scope, source } => {
                self.engine.refresh_snapshot_windows(&mut self.store, |native| {
                    window::report(native).map(|report| report.info)
                });
                if let Some(active_space) = self.active_space() {
                    let visible: Vec<SpaceId> = self.displays.iter().map(|d| d.space).collect();
                    let request = RestoreRequest { scope, active_space, source };
                    let layout = self.config.settings.layout.clone();
                    match self.engine.restore_layout(
                        path.clone(),
                        request,
                        &visible,
                        &mut self.store,
                        &layout,
                    ) {
                        Ok(report) => {
                            tracing::info!(path = %path.display(), summary = %report.summary(), "restored layout");
                            self.sync_window_spaces();
                            self.focus.cancel(&mut self.metrics);
                            self.motion = None;
                            self.metrics.cancel_all();
                            self.last_targets.clear();
                            self.pending_verify.clear();
                            self.relayout();
                        }
                        Err(error) => {
                            tracing::warn!(path = %path.display(), %error, "couldn't restore layout");
                        }
                    }
                }
            }
            ReactorCommand::SwitchSpace(direction) => {
                self.focus_display(&ripple_protocol::DisplaySelector::Direction(direction));
            }
            ReactorCommand::FocusWindow { window_id, native_id } => {
                self.focus_window(window_id, native_id);
            }
            ReactorCommand::MoveMouseToDisplay(selector) => {
                self.move_mouse_to_display(&selector);
            }
            ReactorCommand::FocusDisplay(selector) => self.focus_display(&selector),
            ReactorCommand::MoveWindowToDisplay { selector, window_id } => {
                self.move_window_to_display(&selector, window_id);
            }
            ReactorCommand::MoveWorkspaceToDisplay { selector, wrap_around } => {
                self.move_workspace_to_display(&selector, wrap_around);
            }
            ReactorCommand::ToggleSpaceActivated => self.toggle_space(),
            ReactorCommand::ShowMissionControlAll => self.toggle_overview(Scope::All),
            ReactorCommand::ShowMissionControlCurrent => self.toggle_overview(Scope::Current),
            ReactorCommand::DismissMissionControl => self.dismiss_overview(),
        }
        Flow::Continue
    }

    fn workspace_index(&self, selector: &WorkspaceSelector) -> Option<usize> {
        match selector {
            WorkspaceSelector::Index(index) => Some(*index),
            WorkspaceSelector::Name(name) => {
                let index =
                    self.config.virtual_workspaces.workspace_names.iter().position(|n| n == name);
                if index.is_none() {
                    tracing::warn!(%name, "no workspace has this name");
                }
                index
            }
        }
    }

    /// Whether this window belongs to a workspace currently on screen.
    fn visible(&self, id: WindowId) -> bool {
        self.windows.get(&id).is_some_and(|managed| {
            self.engine
                .workspaces()
                .is_window_in_active_workspace(&self.store, managed.space, id)
        })
    }

    fn layout(&mut self, command: LayoutCommand) {
        let Some(space) = self.active_space() else {
            return;
        };
        self.layout_on(space, command);
    }

    fn layout_on(&mut self, space: SpaceId, command: LayoutCommand) {
        let visible: Vec<SpaceId> = self.displays.iter().map(|display| display.space).collect();
        let frames: HashMap<SpaceId, Rect> =
            self.displays.iter().map(|display| (display.space, display.work_area)).collect();
        let response =
            self.engine
                .run_command(&mut self.store, Some(space), &visible, &frames, command);
        self.sync_window_spaces();
        self.metrics.switches += u64::from(response.workspace_space.is_some());
        let target_space = response.workspace_space.unwrap_or(space);
        self.last_active_space = Some(target_space);
        self.relayout();
        if self.overview.is_none() {
            self.apply_event_response(&response, target_space);
        }
    }

    /// Raises and focuses the windows named by a layout engine [`EventResponse`], falling back to
    /// the active workspace's top window when the previously focused window was parked away.
    pub(super) fn apply_event_response(
        &mut self,
        response: &ripple_core::layout_engine::EventResponse,
        target_space: SpaceId,
    ) {
        for id in &response.raise_windows {
            if let Some(managed) = self.windows.get(id) {
                if self.dry_run {
                    tracing::info!(?id, "would raise");
                } else {
                    window::raise(managed.native);
                }
            }
        }
        let fallback_focus = response.focus_window.or_else(|| {
            // If focus is currently on a hidden workspace (for example after switching workspaces
            // or moving the focused window away), focus the first window on the active workspace.
            let fg_hidden = window::foreground()
                .and_then(|native| self.by_native.get(&native).copied())
                .is_some_and(|id| {
                    self.windows.get(&id).is_some_and(|managed| {
                        !self.engine.workspaces().is_window_in_active_workspace(
                            &self.store,
                            managed.space,
                            id,
                        )
                    })
                });
            if !fg_hidden {
                return None;
            }
            self.engine
                .workspaces()
                .active_workspace(target_space)
                .and_then(|ws| self.store.workspace_windows(ws).into_iter().next())
        });
        if fallback_focus.is_none()
            && !self.dry_run
            && window::foreground()
                .and_then(|native| self.by_native.get(&native))
                .is_some_and(|&id| !self.visible(id))
        {
            self.focus.cancel(&mut self.metrics);
            window::focus_desktop();
        }
        if let Some(id) = fallback_focus.filter(|&id| self.visible(id))
            && let Some(managed) = self.windows.get(&id)
        {
            self.request_focus(managed.native, true);
        }
        self.paint_borders();
    }

    /// Asks a window to close, or in a dry run, says it would.
    fn close(&self, native: NativeId) {
        if self.dry_run {
            tracing::info!(?native, "would close");
        } else {
            window::close(native);
        }
    }

    /// Moves every managed window to the frame the engine gives it.
    pub(super) fn relayout(&mut self) {
        let screens: Vec<Rect> = self.displays.iter().map(|display| display.work_area).collect();
        let gaps = self.config.settings.layout.gaps.scaled_for_displays(
            self.displays.iter().map(|display| (display.device.as_str(), display.scale)),
        );
        let stack_line = self.config.settings.ui.stack_line.reserve();
        let natives: HashMap<WindowId, NativeId> =
            self.windows.iter().map(|(id, managed)| (*id, managed.native)).collect();
        let animate = self.config.settings.animate
            && self.config.settings.animation_duration > 0.0
            && !self.dry_run;
        let mut moves = Vec::new();
        let mut handled = Vec::new();
        let mut left_alone = Vec::new();
        for (space, work_area, device, scale) in self
            .displays
            .iter()
            .filter(|display| !self.inactive.contains(&display.space))
            .map(|display| {
                (
                    display.space,
                    display.work_area,
                    display.device.clone(),
                    display.scale,
                )
            })
            .collect::<Vec<_>>()
        {
            let frames = self.engine.calculate_layout_with_virtual_workspaces(
                &self.store,
                space,
                work_area,
                &gaps.effective_for_display(Some(&device)),
                stack_line.scaled(scale),
                |id| natives.get(&id).and_then(|&native| window::frame(native)),
                &screens,
            );
            for (id, target) in frames {
                let Some(&native) = natives.get(&id) else {
                    continue;
                };
                self.schedule_window_target(
                    space,
                    id,
                    native,
                    target,
                    animate,
                    &mut moves,
                    &mut handled,
                    &mut left_alone,
                );
            }
        }
        for native in left_alone {
            self.watch_fullscreen(native);
        }
        if animate {
            self.animate(moves, &handled);
        }
        self.update_stack_bars();
    }

    /// Windows can report the old bounds while a resize, hide or restore is still queued.
    fn prepare_placement(
        &mut self,
        id: WindowId,
        shown: bool,
        current: Option<Rect>,
        target: Rect,
    ) -> Placement {
        let was_hidden = self.placed_directly.get(&id) == Some(&Direct::Hidden);
        let visibility_changed = shown == was_hidden;
        if visibility_changed {
            if !shown
                && self
                    .focus
                    .target()
                    .is_some_and(|native| self.by_native.get(&native) == Some(&id))
            {
                self.focus.cancel(&mut self.metrics);
            }
            self.pending_verify.remove(&id);
            self.last_targets.remove(&id);
            return Placement::Now;
        }
        // A focus notification can request a second layout before the restore is delivered.
        // Keep the direct write and its correction instead of animating in from off-screen.
        if shown
            && self
                .pending_verify
                .get(&id)
                .is_some_and(|(pending, _)| pending.is_within(TOLERANCE, target))
        {
            return Placement::Keep;
        }
        let superseded = self.pending_verify.remove(&id).is_some();
        // A slow app can still show the original tile when a split reverses. Keep both
        // halves on the same timeline. Motion::interrupt carries the sampled velocity.
        if shown && let Some(active) = self.active_transition(id) {
            return Placement::From(active.frame());
        }
        if current.is_some_and(|frame| frame.is_within(TOLERANCE, target)) {
            // A final write can still undo the reversal. Queue its replacement immediately.
            if superseded {
                return Placement::Now;
            }
            self.last_targets.insert(id, target);
            if shown {
                self.placed_directly.remove(&id);
            }
            return Placement::Keep;
        }
        // Leave apps that clamp their size alone until their layout target changes.
        if !superseded
            && self.last_targets.get(&id).is_some_and(|last| last.is_within(TOLERANCE, target))
            && !self.placed_directly.contains_key(&id)
        {
            return Placement::Keep;
        }
        current.map_or(Placement::Now, Placement::From)
    }

    /// Decides whether `id` should continue gliding, stay put, start moving, or snap to `target`.
    #[expect(
        clippy::too_many_arguments,
        reason = "collects per-window actions into relayout's batch vectors"
    )]
    fn schedule_window_target(
        &mut self,
        space: SpaceId,
        id: WindowId,
        native: NativeId,
        target: Rect,
        animate: bool,
        moves: &mut Vec<(WindowId, Rect, Rect)>,
        handled: &mut Vec<WindowId>,
        left_alone: &mut Vec<NativeId>,
    ) {
        // Never interrupt a window already gliding smoothly toward this exact target:
        // leaving it out of `handled` lets `Motion::interrupt` carry its velocity through.
        let shown = self.engine.workspaces().is_window_in_active_workspace(&self.store, space, id);
        if animate
            && shown
            && !self.placed_directly.contains_key(&id)
            && self.active_transition(id).is_some_and(|t| t.to().is_within(TOLERANCE, target))
        {
            return;
        }
        handled.push(id);
        if self.dragging.contains_key(&native) {
            return;
        }
        let current = window::frame(native);
        let placement = self.prepare_placement(id, shown, current, target);
        if placement == Placement::Keep {
            return;
        }
        // A video or game gone full screen keeps the screen until it leaves.
        if window::is_fullscreen(native) {
            left_alone.push(native);
            return;
        }
        if self.dry_run {
            tracing::info!(?id, from = ?current, to = ?target, "would move");
            return;
        }
        let arrival = arrive(&mut self.placed_directly, id, shown);
        if animate
            && arrival == Arrival::Moving
            && let Placement::From(from) = placement
        {
            self.last_targets.remove(&id);
            self.pending_verify.remove(&id);
            moves.push((id, from, target));
            return;
        }
        // With open and close motion on, a new window grows into its tile from a little
        // smaller.
        if animate && arrival == Arrival::Opened && self.config.settings.window_open_close_animation
        {
            let start = popped(target);
            if self.metrics.submit(true, || window::place_managed(native, start, true)) {
                self.last_targets.remove(&id);
                self.pending_verify.remove(&id);
                moves.push((id, start, target));
                return;
            }
        }
        if !self.metrics.submit(true, || window::place_managed(native, target, true)) {
            self.last_targets.remove(&id);
            if shown && arrival == Arrival::AtOnce {
                self.placed_directly.insert(id, Direct::Hidden);
            }
            tracing::debug!(?id, "Windows refused to move the window");
            return;
        }
        self.last_targets.insert(id, target);
        if shown {
            let settle_at = Instant::now() + Duration::from_millis(80);
            let interval = Duration::from_secs_f64(1.0 / self.motion_fps());
            if let Some(clock) = self.ensure_clock(interval) {
                clock.wake_at(settle_at);
                self.pending_verify.insert(id, (target, settle_at));
            }
        }
    }

    /// Brings every managed window back on screen, for when ripple stops: windows on hidden
    /// workspaces are parked past a monitor's edge and would otherwise stay there.
    pub(crate) fn release_all(&mut self) {
        if self.dry_run {
            return;
        }
        if let Some(mut motion) = self.motion.take() {
            let frames = motion.finish(Instant::now());
            self.place(&frames, false);
        }
        self.clock = None;
        self.pending_verify.clear();
        self.outlines.hide_all();
        self.hide_stack_bars();
        for native in self.borders.keys().copied().collect::<Vec<_>>() {
            self.unpaint(native);
        }
        let moved = rescue::rescue(self.windows.values().map(|managed| managed.native));
        tracing::info!(moved, "brought parked windows back");
    }
}

/// A layout decision before window visibility and animation preferences are applied.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Placement {
    Keep,
    Now,
    From(Rect),
}

/// Why a window is waiting to go straight to its next place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direct {
    /// It just opened.
    Opened,
    /// Its workspace is hidden.
    Hidden,
}

/// How a window gets to its next place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    /// It moves there, on the spring.
    Moving,
    /// It just opened, so it appears there, or grows into it.
    Opened,
    /// It's leaving for a hidden workspace, or coming back from one, so it goes at once.
    AtOnce,
}

/// How a window gets to its next place, as in wave: a new window appears in its tile, and one
/// leaving for or coming back from a hidden workspace goes at once; anything else moves. `shown`
/// is whether its workspace is the active one.
fn arrive(placed_directly: &mut HashMap<WindowId, Direct>, id: WindowId, shown: bool) -> Arrival {
    if !shown {
        placed_directly.insert(id, Direct::Hidden);
        return Arrival::AtOnce;
    }
    match placed_directly.remove(&id) {
        None => Arrival::Moving,
        Some(Direct::Opened) => Arrival::Opened,
        Some(Direct::Hidden) => Arrival::AtOnce,
    }
}

/// How much of its tile a new window starts at when it grows into it.
const POP_SCALE: f64 = 0.85;

/// Where a new window starts when it grows into `tile`: a little smaller, about its center.
fn popped(tile: Rect) -> Rect {
    let size = ripple_core::geometry::Size::new(
        (tile.size.width * POP_SCALE).round(),
        (tile.size.height * POP_SCALE).round(),
    );
    let origin = ripple_core::geometry::Point::new(
        (tile.origin.x + (tile.size.width - size.width) / 2.0).round(),
        (tile.origin.y + (tile.size.height - size.height) / 2.0).round(),
    );
    Rect::new(origin, size)
}

/// Starts a program for an `exec` binding, without waiting for it.
fn exec(command: &ExecCmd) {
    let parts: Vec<String> = match command {
        ExecCmd::Array(parts) => parts.clone(),
        ExecCmd::String(line) => line.split_whitespace().map(str::to_owned).collect(),
    };
    let Some((program, args)) = parts.split_first() else {
        tracing::warn!("exec binding with nothing to run");
        return;
    };
    if let Err(error) = Process::new(program).args(args).spawn() {
        tracing::warn!(%program, %error, "couldn't start the program");
    }
}

/// Neutral dark border RGB used as the fade endpoint for `Border::Default` and `Border::Hidden`
/// (matches Windows 11 dark-mode inactive borders and Poimandres `LINE`).
const NEUTRAL_BORDER_RGB: (u8, u8, u8) = (0x41, 0x45, 0x55);

/// Converts a [`Border`] into an RGB color suitable for smooth interpolation.
fn border_rgb(border: Border) -> (u8, u8, u8) {
    match border {
        Border::Color(red, green, blue) => (red, green, blue),
        Border::Default | Border::Hidden => NEUTRAL_BORDER_RGB,
    }
}

/// A border fading smoothly between two colors using `EaseOutCubic`, settling on `final_border`.
#[derive(Clone, Copy, Debug)]
struct Fade {
    from: (u8, u8, u8),
    to: (u8, u8, u8),
    final_border: Border,
    started: Instant,
}

impl Fade {
    /// The color `now`, eased smoothly over `duration`, and whether the fade is done.
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "blended RGB channel is clamped to 0..=255 before casting to u8"
    )]
    fn at(&self, now: Instant, duration: Duration) -> ((u8, u8, u8), bool) {
        if duration.is_zero() {
            return (self.to, true);
        }
        let t = (now.saturating_duration_since(self.started).as_secs_f64()
            / duration.as_secs_f64())
        .clamp(0.0, 1.0);
        if t >= 1.0 {
            return (self.to, true);
        }
        let s = ease(AnimationEasing::EaseOutCubic, t);
        let blend = |from: u8, to: u8| -> u8 {
            let value = (f64::from(to) - f64::from(from)).mul_add(s, f64::from(from));
            value.round().clamp(0.0, 255.0) as u8
        };
        let ((r0, g0, b0), (r1, g1, b1)) = (self.from, self.to);
        ((blend(r0, r1), blend(g0, g1), blend(b0, b1)), false)
    }
}

/// Resolve both colors once per repaint. The inactive system border is owned by DWM.
fn border_palette(
    settings: &BorderSettings,
    accent: impl FnOnce() -> Option<(u8, u8, u8)>,
) -> (Border, Border) {
    let color = if settings.enabled && settings.active_color == "theme" {
        Some(ripple_win32::theme::accent())
    } else {
        (settings.enabled && settings.active_color == SYSTEM_COLOR)
            .then(accent)
            .flatten()
    };
    (border(settings, true, color), border(settings, false, None))
}

/// The border a window gets: the focused color or the other one, the accent color for `system`
/// when focused and Windows' own otherwise, none for unfocused windows when `inactive` is off,
/// and Windows' own everywhere when borders are off. DWM borders have no alpha, so a color with
/// none is no border.
fn border(settings: &BorderSettings, focused: bool, accent: Option<(u8, u8, u8)>) -> Border {
    if !settings.enabled {
        return Border::Default;
    }
    if !focused && !settings.inactive {
        return Border::Hidden;
    }
    let color = if focused {
        &settings.active_color
    } else {
        &settings.inactive_color
    };
    if color == SYSTEM_COLOR || (focused && color == "theme") {
        return match accent {
            Some((red, green, blue)) if focused => Border::Color(red, green, blue),
            Some(_) | None => Border::Default,
        };
    }
    match parse_hex_rgba(color) {
        Some([_, _, _, 0]) => Border::Hidden,
        Some([red, green, blue, _]) => Border::Color(red, green, blue),
        None => Border::Default,
    }
}

#[cfg(test)]
mod tests {
    use ripple_core::layout_engine::WindowLayoutInfo;
    use ripple_core::window::AppInfo;

    use super::*;

    #[test]
    fn a_fade_blends_from_one_color_to_the_other() {
        let started = Instant::now();
        let fade = Fade {
            from: (0, 200, 100),
            to: (100, 0, 100),
            final_border: Border::Color(100, 0, 100),
            started,
        };
        let duration = Duration::from_millis(200);
        assert_eq!(fade.at(started, duration), ((0, 200, 100), false));
        let ((r, g, b), done) = fade.at(started + Duration::from_millis(100), duration);
        assert!(!done);
        // EaseOutCubic at t=0.5 is 0.875: r ~ 88, g ~ 25, b == 100.
        assert!((85..=90).contains(&r), "unexpected red channel {r}");
        assert!((22..=28).contains(&g), "unexpected green channel {g}");
        assert_eq!(b, 100);
        assert_eq!(fade.at(started + duration, duration), ((100, 0, 100), true));
        assert_eq!(fade.at(started, Duration::ZERO), ((100, 0, 100), true));
    }

    #[test]
    fn mid_flight_motion_continues_when_window_is_not_marked_handled() {
        let now = Instant::now();
        let wid = WindowId::try_new(1, 1).unwrap();
        let from = Rect::new(
            ripple_core::geometry::Point::new(10.0, 10.0),
            ripple_core::geometry::Size::new(1000.0, 800.0),
        );
        let to = Rect::new(
            ripple_core::geometry::Point::new(3450.0, 10.0),
            ripple_core::geometry::Size::new(1200.0, 800.0),
        );
        let mut running = Motion::new(120.0, 0.3, AnimationEasing::Spring);
        running.add(wid, from, to);
        running.start(now);
        let _ = running.tick(now + Duration::from_millis(80), Duration::from_millis(4));

        // An unrelated relayout that skips `wid` (leaving it out of `handled`) must let `wid`
        // keep gliding to its destination on the other monitor.
        let next = Motion::new(120.0, 0.3, AnimationEasing::Spring);
        let continued = running.interrupt(next, now + Duration::from_millis(85));
        assert_eq!(continued.transitions().len(), 1);
        assert_eq!(continued.transitions()[0].window(), wid);
        assert_eq!(continued.transitions()[0].to(), to);
    }

    #[test]
    fn display_rate_respects_both_the_monitor_and_configured_limit() {
        let mut manager = Manager::new(Config::default(), PathBuf::new(), true);
        manager.config.settings.animation_fps = 0.;
        assert!((manager.display_fps(0.) - 60.).abs() < f64::EPSILON);
        assert!((manager.display_fps(240.) - 240.).abs() < f64::EPSILON);
        manager.config.settings.animation_fps = 100.;
        assert!((manager.display_fps(60.) - 60.).abs() < f64::EPSILON);
        assert!((manager.display_fps(240.) - 100.).abs() < f64::EPSILON);
    }

    #[test]
    fn palette_only_reads_the_accent_for_an_enabled_system_border() {
        let mut settings = BorderSettings {
            enabled: true,
            inactive: true,
            active_color: "#123456".to_owned(),
            inactive_color: SYSTEM_COLOR.to_owned(),
            ..BorderSettings::default()
        };
        let unexpected = || panic!("unnecessary accent lookup");
        let mut shared = settings.clone();
        shared.active_color = "theme".into();
        assert_eq!(shared.validate(), Vec::<String>::new());
        let (r, g, b) = ripple_win32::theme::accent();
        assert_eq!(
            border_palette(&shared, unexpected),
            (Border::Color(r, g, b), Border::Default)
        );
        shared.inactive_color = "theme".into();
        assert_eq!(shared.validate().len(), 1);
        assert_eq!(
            border_palette(&settings, unexpected),
            (Border::Color(0x12, 0x34, 0x56), Border::Default)
        );
        settings.active_color = SYSTEM_COLOR.to_owned();
        assert_eq!(
            border_palette(&settings, || Some((1, 2, 3))),
            (Border::Color(1, 2, 3), Border::Default)
        );
        settings.enabled = false;
        assert_eq!(
            border_palette(&settings, unexpected),
            (Border::Default, Border::Default)
        );
    }

    #[test]
    fn borders_follow_focus_and_the_config() {
        let mut settings = BorderSettings {
            enabled: true,
            active_color: "#7fb4ca".to_owned(),
            inactive_color: "#2a2a37".to_owned(),
            ..BorderSettings::default()
        };
        let accent = Some((1, 2, 3));
        assert_eq!(border(&settings, true, accent), Border::Color(0x7f, 0xb4, 0xca));
        assert_eq!(border(&settings, false, accent), Border::Color(0x2a, 0x2a, 0x37));
        settings.inactive = false;
        assert_eq!(border(&settings, false, accent), Border::Hidden);
        settings.active_color = SYSTEM_COLOR.to_owned();
        assert_eq!(border(&settings, true, accent), Border::Color(1, 2, 3));
        assert_eq!(border(&settings, true, None), Border::Default);
        settings.active_color = "#11223300".to_owned();
        assert_eq!(border(&settings, true, accent), Border::Hidden);
        settings.enabled = false;
        assert_eq!(border(&settings, true, accent), Border::Default);
    }

    /// Admits one window of `exe` titled `title` to a fresh engine with the default config, and
    /// says whether it floats.
    fn floats_by_default(exe: &str, title: &str) -> bool {
        let config = Config::default();
        let mut engine =
            LayoutEngine::new(&config.virtual_workspaces, &config.settings.layout, None);
        let mut store = WindowStore::default();
        let space = SpaceId::new(1);
        let size = ripple_core::geometry::Size::new(1920.0, 1080.0);
        let _ = engine.handle_event(&mut store, LayoutEvent::SpaceExposed(space, size));
        let window_id = WindowId::try_new(7, 1).unwrap();
        let info = WindowLayoutInfo {
            window_id,
            title: Some(title.to_owned()),
            class: None,
            is_resizable: true,
            current_size: size,
            min_size: None,
            max_size: None,
        };
        let app = AppInfo {
            exe: Some(exe.to_owned()),
            name: None,
        };
        let _ = engine.handle_event(
            &mut store,
            LayoutEvent::WindowsObserved(space, vec![info], Some(app)),
        );
        engine.is_window_floating(window_id)
    }

    #[test]
    fn games_and_picture_in_picture_float_and_the_rest_tile() {
        assert!(floats_by_default("dolphin.exe", "Dolphin 2412"));
        assert!(floats_by_default("slippi dolphin.exe", "Faster Melee - Slippi"));
        assert!(floats_by_default("chrome.exe", "Picture in picture"));
        assert!(floats_by_default("firefox.exe", "Picture-in-Picture"));
        assert!(!floats_by_default("chrome.exe", "ripple - Google Chrome"));
        assert!(!floats_by_default("windowsterminal.exe", "Terminal"));
    }

    #[test]
    fn dropping_a_window_on_another_tile_swaps_them() {
        let config = Config::default();
        let mut engine =
            LayoutEngine::new(&config.virtual_workspaces, &config.settings.layout, None);
        let mut store = WindowStore::default();
        let space = SpaceId::new(1);
        let size = ripple_core::geometry::Size::new(1920.0, 1080.0);
        let screen = Rect::new(ripple_core::geometry::Point::new(0.0, 0.0), size);
        let _ = engine.handle_event(&mut store, LayoutEvent::SpaceExposed(space, size));
        let windows: Vec<WindowId> =
            (1..=2).map(|index| WindowId::try_new(7, index).unwrap()).collect();
        let infos = windows
            .iter()
            .map(|&window_id| WindowLayoutInfo {
                window_id,
                title: Some("editor".to_owned()),
                class: None,
                is_resizable: true,
                current_size: size,
                min_size: None,
                max_size: None,
            })
            .collect();
        let app = AppInfo {
            exe: Some("editor.exe".to_owned()),
            name: None,
        };
        let _ =
            engine.handle_event(&mut store, LayoutEvent::WindowsObserved(space, infos, Some(app)));
        let layout = |engine: &mut LayoutEngine| -> HashMap<WindowId, Rect> {
            engine
                .calculate_layout_with_virtual_workspaces(
                    &store,
                    space,
                    screen,
                    &config.settings.layout.gaps,
                    config.settings.ui.stack_line.reserve(),
                    |_| None,
                    &[screen],
                )
                .into_iter()
                .collect()
        };
        let before = layout(&mut engine);
        let (first, second) = (windows[0], windows[1]);
        let target = before[&second];
        let middle = ripple_core::geometry::Point::new(
            target.origin.x + target.size.width / 2.0,
            target.origin.y + target.size.height / 2.0,
        );
        let frames = before.clone();
        let settings = config.settings.drag_drop;
        assert!(engine.drop_window_at(
            space,
            first,
            middle,
            |w| frames.get(&w).copied(),
            &settings
        ));
        let after = layout(&mut engine);
        assert_eq!(after[&first], before[&second]);
        assert_eq!(after[&second], before[&first]);
        // Over no tile, nothing changes.
        let outside = ripple_core::geometry::Point::new(5000.0, 5000.0);
        assert!(!engine.drop_window_at(
            space,
            first,
            outside,
            |w| frames.get(&w).copied(),
            &settings
        ));
    }

    #[test]
    fn switching_workspaces_changes_the_active_one() {
        let config = Config::default();
        let mut engine =
            LayoutEngine::new(&config.virtual_workspaces, &config.settings.layout, None);
        let mut store = WindowStore::default();
        let space = SpaceId::new(1);
        let size = ripple_core::geometry::Size::new(1920.0, 1080.0);
        let screen = Rect::new(ripple_core::geometry::Point::new(0.0, 0.0), size);
        let _ = engine.handle_event(&mut store, LayoutEvent::SpaceExposed(space, size));
        let before = engine.workspaces().active_workspace(space);
        let frames: HashMap<SpaceId, Rect> = [(space, screen)].into_iter().collect();
        let _ = engine.run_command(
            &mut store,
            Some(space),
            &[space],
            &frames,
            LayoutCommand::SwitchToWorkspace(2),
        );
        let after = engine.workspaces().active_workspace(space);
        assert_ne!(before, after);
    }

    #[test]
    fn reversal_supersedes_a_final_write_that_windows_has_not_applied_yet() {
        let mut manager = Manager::new(Config::default(), PathBuf::new(), true);
        let id = WindowId::try_new(7, 6).unwrap();
        let original = Rect::new(Point::ZERO, ripple_core::geometry::Size::new(800., 600.));
        let queued = Rect::new(Point::ZERO, ripple_core::geometry::Size::new(1200., 600.));
        manager.last_targets.insert(id, queued);
        manager
            .pending_verify
            .insert(id, (queued, Instant::now() + Duration::from_millis(80)));

        // The readback still matches the original tile. The queued resize can arrive later.
        assert_eq!(
            manager.prepare_placement(id, true, Some(original), original),
            Placement::Now
        );
        assert!(!manager.pending_verify.contains_key(&id));
        assert_eq!(manager.last_targets.get(&id), Some(&queued));
    }

    #[test]
    fn a_slow_half_of_a_split_still_reverses_with_its_neighbor() {
        let mut manager = Manager::new(Config::default(), PathBuf::new(), true);
        let left = WindowId::try_new(7, 1).unwrap();
        let right = WindowId::try_new(8, 1).unwrap();
        let tile =
            |x, width| Rect::new(Point::new(x, 0.), ripple_core::geometry::Size::new(width, 800.));
        let original = [tile(0., 1200.), tile(1200., 800.)];
        let mut motion = Motion::new(120., 0.22, AnimationEasing::Spring);
        motion.add(left, original[0], tile(0., 800.));
        motion.add(right, original[1], tile(800., 1200.));
        let start = Instant::now();
        motion.start(start);
        for n in 1..=6 {
            let tick = motion.tick(
                start + Duration::from_secs_f64(f64::from(n) / 120.),
                Duration::ZERO,
            );
            for frame in tick.frames {
                manager.last_targets.insert(frame.window, frame.frame.round());
            }
        }
        manager.motion = Some(motion);
        let fast = manager.last_targets[&right];
        assert_ne!(manager.last_targets[&left], original[0]);
        let Placement::From(slow_start) =
            manager.prepare_placement(left, true, Some(original[0]), original[0])
        else {
            panic!("the slow window must take part in the reversal");
        };
        let Placement::From(fast_start) =
            manager.prepare_placement(right, true, Some(fast), original[1])
        else {
            panic!("the fast window must take part in the reversal");
        };
        assert_eq!(slow_start.round(), manager.last_targets[&left]);
        assert_eq!(fast_start.round(), fast);
        assert_eq!(slow_start.round().max().x, fast_start.round().origin.x);
    }

    #[test]
    fn repeated_layout_does_not_retry_a_clamped_tile_after_verification() {
        let mut manager = Manager::new(Config::default(), PathBuf::new(), true);
        let id = WindowId::try_new(7, 6).unwrap();
        let clamped = Rect::new(Point::ZERO, ripple_core::geometry::Size::new(950., 600.));
        let tile = Rect::new(Point::ZERO, ripple_core::geometry::Size::new(800., 600.));
        manager.last_targets.insert(id, tile);
        assert_eq!(
            manager.prepare_placement(id, true, Some(clamped), tile),
            Placement::Keep
        );
        let next = Rect::new(Point::ZERO, ripple_core::geometry::Size::new(1100., 600.));
        assert_eq!(
            manager.prepare_placement(id, true, Some(clamped), next),
            Placement::From(clamped)
        );
    }

    #[test]
    fn rapid_workspace_return_overrides_an_undelivered_hide() {
        let mut manager = Manager::new(Config::default(), PathBuf::new(), true);
        let id = WindowId::try_new(7, 5).unwrap();
        let tile = Rect::new(Point::ZERO, ripple_core::geometry::Size::new(800., 600.));
        let parked = Rect::new(Point::new(1919., 1079.), tile.size);
        manager.last_targets.insert(id, tile);
        manager.pending_verify.insert(id, (tile, Instant::now()));
        assert_eq!(
            manager.prepare_placement(id, false, Some(tile), parked),
            Placement::Now
        );
        assert!(manager.pending_verify.is_empty());
        assert_eq!(arrive(&mut manager.placed_directly, id, false), Arrival::AtOnce);
        manager.last_targets.insert(id, parked);
        // Windows still reports the old visible rectangle. A fresh restore is required.
        assert_eq!(
            manager.prepare_placement(id, true, Some(tile), tile),
            Placement::Now
        );
        assert_eq!(arrive(&mut manager.placed_directly, id, true), Arrival::AtOnce);
        manager.last_targets.insert(id, tile);
        manager.pending_verify.insert(id, (tile, Instant::now()));
        assert_eq!(
            manager.prepare_placement(id, true, Some(parked), tile),
            Placement::Keep
        );
        assert_eq!(
            manager.prepare_placement(id, true, Some(tile), tile),
            Placement::Keep
        );
        // The same race in reverse must not leave the tile visible after switching away.
        assert_eq!(
            manager.prepare_placement(id, false, Some(parked), parked),
            Placement::Now
        );
    }

    #[test]
    fn new_and_hidden_windows_go_straight_to_their_place() {
        let id = WindowId::try_new(7, 1).unwrap();
        let mut direct = HashMap::default();
        direct.insert(id, Direct::Opened); // just admitted
        assert_eq!(
            arrive(&mut direct, id, true),
            Arrival::Opened,
            "a new window appears"
        );
        assert_eq!(arrive(&mut direct, id, true), Arrival::Moving, "then it moves");
        assert_eq!(
            arrive(&mut direct, id, false),
            Arrival::AtOnce,
            "it leaves at once"
        );
        assert_eq!(
            arrive(&mut direct, id, true),
            Arrival::AtOnce,
            "and comes back at once"
        );
        assert_eq!(
            arrive(&mut direct, id, true),
            Arrival::Moving,
            "then it moves again"
        );
        // A new window that opens on a hidden workspace comes back at once, not growing.
        let other = WindowId::try_new(7, 2).unwrap();
        direct.insert(other, Direct::Opened);
        assert_eq!(arrive(&mut direct, other, false), Arrival::AtOnce);
        assert_eq!(arrive(&mut direct, other, true), Arrival::AtOnce);
    }

    #[test]
    fn a_new_window_grows_from_a_little_smaller_about_its_tiles_center() {
        let tile = Rect::new(
            ripple_core::geometry::Point::new(100.0, 50.0),
            ripple_core::geometry::Size::new(1000.0, 800.0),
        );
        let start = popped(tile);
        assert_eq!((start.size.width, start.size.height), (850.0, 680.0));
        assert_eq!((start.origin.x, start.origin.y), (175.0, 110.0));
    }

    #[test]
    fn a_monitor_keeps_its_space_when_it_comes_back() {
        let mut spaces = Spaces::default();
        let primary = spaces.of(r"\\.\DISPLAY2");
        let side = spaces.of(r"\\.\DISPLAY1");
        assert_ne!(primary, side);
        assert_eq!(spaces.of(r"\\.\DISPLAY1"), side, "reconnected");
        assert_eq!(spaces.of(r"\\.\DISPLAY2"), primary);
        let third = spaces.of(r"\\.\DISPLAY3");
        assert!(third != primary && third != side);
    }

    #[test]
    fn global_mode_seeds_distinct_workspaces_across_displays_and_transfers_windows() {
        let (_, config) = ripple_core::common::config::ConfigDocument::load(
            r#"
            [settings]
            [keys]
            [virtual_workspaces]
            mode = "global"
            default_workspace_count = 4
            "#,
        )
        .unwrap();
        let mut manager = Manager::new(config, PathBuf::new(), true);
        let left_space = manager.spaces.of(r"\\.\DISPLAY2");
        let right_space = manager.spaces.of(r"\\.\DISPLAY1");
        let monitors = monitor::all();
        let fallback_monitor = monitors.first().map(|m| m.id);
        let Some(monitor_id) = fallback_monitor else {
            return;
        };
        manager.displays = vec![
            Display {
                monitor: monitor_id,
                space: left_space,
                bounds: Rect::new(
                    ripple_core::geometry::Point::new(0.0, 0.0),
                    ripple_core::geometry::Size::new(3440.0, 1440.0),
                ),
                work_area: Rect::new(
                    ripple_core::geometry::Point::new(0.0, 0.0),
                    ripple_core::geometry::Size::new(3440.0, 1380.0),
                ),
                refresh: 144.0,
                device: r"\\.\DISPLAY2".to_owned(),
                scale: 1.25,
            },
            Display {
                monitor: monitor_id,
                space: right_space,
                bounds: Rect::new(
                    ripple_core::geometry::Point::new(3440.0, 0.0),
                    ripple_core::geometry::Size::new(2560.0, 1440.0),
                ),
                work_area: Rect::new(
                    ripple_core::geometry::Point::new(3440.0, 0.0),
                    ripple_core::geometry::Size::new(2560.0, 1380.0),
                ),
                refresh: 144.0,
                device: r"\\.\DISPLAY1".to_owned(),
                scale: 1.25,
            },
        ];
        manager.sync_visible_spaces();
        for display in &manager.displays {
            let _ = manager.engine.handle_event(
                &mut manager.store,
                LayoutEvent::SpaceExposed(display.space, display.work_area.size),
            );
        }

        let left_ws = manager.engine.workspaces().active_workspace(left_space).unwrap();
        let right_ws = manager.engine.workspaces().active_workspace(right_space).unwrap();
        assert_ne!(
            left_ws, right_ws,
            "each display gets its own active global workspace"
        );

        // Admit a window on the left display, then move it to the right display via LayoutEngine
        // and verify sync_window_spaces updates its recorded display space.
        let id = WindowId::try_new(7, 1).unwrap();
        let native = NativeId::new(1);
        let info = WindowLayoutInfo {
            window_id: id,
            title: Some("editor".to_owned()),
            class: None,
            is_resizable: true,
            current_size: ripple_core::geometry::Size::new(1000.0, 800.0),
            min_size: None,
            max_size: None,
        };
        let _ = manager.engine.handle_event(
            &mut manager.store,
            LayoutEvent::WindowsObserved(left_space, vec![info], None),
        );
        manager.windows.insert(id, Managed { native, space: left_space });
        manager.by_native.insert(native, id);

        let _ = manager.engine.move_window_to_space(
            &mut manager.store,
            left_space,
            right_space,
            ripple_core::geometry::Size::new(2560.0, 1380.0),
            id,
        );
        manager.sync_window_spaces();
        assert_eq!(manager.windows[&id].space, right_space);
        assert_eq!(manager.store.workspace_for_window(id), Some(right_ws));
    }

    #[test]
    fn focusing_a_window_on_a_hidden_workspace_switches_its_display_to_it() {
        let mut manager = Manager::new(Config::default(), PathBuf::new(), true);
        let space = manager.spaces.of(r"\\.\DISPLAY1");
        let monitors = monitor::all();
        let Some(monitor_id) = monitors.first().map(|m| m.id) else {
            return;
        };
        let area = Rect::new(
            ripple_core::geometry::Point::new(0.0, 0.0),
            ripple_core::geometry::Size::new(1920.0, 1080.0),
        );
        manager.displays = vec![Display {
            monitor: monitor_id,
            space,
            bounds: area,
            work_area: area,
            refresh: 60.0,
            device: r"\\.\DISPLAY1".to_owned(),
            scale: 1.0,
        }];
        manager.sync_visible_spaces();
        let _ = manager
            .engine
            .handle_event(&mut manager.store, LayoutEvent::SpaceExposed(space, area.size));

        let id = WindowId::try_new(9, 10).unwrap();
        let native = NativeId::new(10);
        let info = WindowLayoutInfo {
            window_id: id,
            title: Some("browser".to_owned()),
            class: None,
            is_resizable: true,
            current_size: area.size,
            min_size: None,
            max_size: None,
        };
        let _ = manager.engine.handle_event(
            &mut manager.store,
            LayoutEvent::WindowsObserved(space, vec![info], None),
        );
        manager.windows.insert(id, Managed { native, space });
        manager.by_native.insert(native, id);
        let ws0 = manager.engine.workspaces().active_workspace(space).unwrap();

        // Switch away to workspace 1 so the window is parked on workspace 0.
        let frames: HashMap<SpaceId, Rect> = [(space, area)].into_iter().collect();
        let _ = manager.engine.run_command(
            &mut manager.store,
            Some(space),
            &[space],
            &frames,
            LayoutCommand::SwitchToWorkspace(1),
        );
        assert_ne!(manager.engine.workspaces().active_workspace(space), Some(ws0));

        // Focusing the window (as from the taskbar or Alt+Tab) switches back to workspace 0.
        assert!(manager.focused(native));
        assert_eq!(manager.engine.workspaces().active_workspace(space), Some(ws0));
    }
}
