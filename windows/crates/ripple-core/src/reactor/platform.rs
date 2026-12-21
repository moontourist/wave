//! Platform abstraction for [`super::Reactor`].
//!
//! `ripple-core` never sees a Windows or macOS type. The platform layer implements [`Platform`] to
//! report displays, windows, pointer position and focus, and to apply the reactor's frame, focus,
//! border, and process requests. Tests drive [`super::Reactor`] with [`FakePlatform`].

use crate::commands::ExecCmd;
use crate::common::collections::HashMap;
use crate::geometry::{Point, Rect, Size};
use crate::window::{NativeId, Pid, WindowInfo};

/// A connected display as reported by the platform.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplaySnapshot {
    /// Stable device identifier (such as `\\.\DISPLAY1`).
    pub device: String,
    /// Full physical display rectangle, in pixels.
    pub bounds: Rect,
    /// Usable work area excluding the taskbar, in pixels.
    pub work_area: Rect,
    /// Refresh rate in hertz, or `0.0` when unknown.
    pub refresh: f64,
    /// Physical pixels per logical point (`1.25` at 125%).
    pub scale: f64,
    /// Whether this is the built-in or primary display.
    pub is_primary: bool,
}

/// A top-level window as inspected by the platform.
#[derive(Clone, Debug, PartialEq)]
pub struct PlatformWindow {
    /// Owning process identifier.
    pub pid: Pid,
    /// Window metadata (title, frame, exe, class, constraints).
    pub info: WindowInfo,
    /// Whether this window is eligible for tiling (visible, not a tool window or popup).
    pub manageable: bool,
    /// Whether this window currently fills its monitor borderless.
    pub fullscreen: bool,
}

/// Border presentation requested for a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    /// Leave the platform's default window border.
    Default,
    /// Hide the border.
    Hidden,
    /// Solid RGB border color.
    Color(u8, u8, u8),
}

/// Platform boundary used by [`super::Reactor`] to query the desktop and apply layout decisions.
pub trait Platform {
    /// Returns all currently connected displays.
    fn displays(&self) -> Vec<DisplaySnapshot>;

    /// Lists all top-level native windows in Z-order (frontmost first).
    fn all_windows(&self) -> Vec<NativeId>;

    /// Inspects a single window, or returns `None` if it has vanished.
    fn describe_window(&self, native: NativeId) -> Option<PlatformWindow>;

    /// Returns the window's current frame in screen pixels, or `None` if gone.
    fn window_frame(&self, native: NativeId) -> Option<Rect>;

    /// Returns whether the window is currently full screen.
    fn is_fullscreen(&self, native: NativeId) -> bool;

    /// Returns the currently focused top-level window, if any.
    fn foreground(&self) -> Option<NativeId>;

    /// Returns the current mouse pointer position in screen pixels.
    fn cursor(&self) -> Option<Point>;

    /// Returns the operating system's accent color, if available.
    fn accent_color(&self) -> Option<(u8, u8, u8)>;

    /// Moves and resizes `native` to `frame`. Returns `true` if the platform accepted the request.
    fn set_frame(&mut self, native: NativeId, frame: Rect) -> bool;

    /// Gives keyboard focus to `native`.
    fn focus(&mut self, native: NativeId);

    /// Raises `native` in the Z-order without necessarily changing focus.
    fn raise(&mut self, native: NativeId);

    /// Asks `native` to close gracefully.
    fn close(&mut self, native: NativeId);

    /// Moves the mouse pointer to `point` in screen pixels.
    fn move_cursor(&mut self, point: Point);

    /// Applies `border` to `native`. Returns `true` if the platform accepted it.
    fn set_border(&mut self, native: NativeId, border: BorderStyle) -> bool;

    /// Spawns an external program from an `exec` binding.
    fn exec(&mut self, command: &ExecCmd);

    /// Opens the settings UI.
    fn open_settings(&mut self);
}

/// Recorded side effects from [`FakePlatform`] for deterministic reactor testing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FakeRecord {
    /// Every `(native, frame)` passed to [`Platform::set_frame`].
    pub frame_writes: Vec<(NativeId, Rect)>,
    /// Every window passed to [`Platform::focus`].
    pub focuses: Vec<NativeId>,
    /// Every window passed to [`Platform::raise`].
    pub raises: Vec<NativeId>,
    /// Every window passed to [`Platform::close`].
    pub closes: Vec<NativeId>,
    /// Every point passed to [`Platform::move_cursor`].
    pub cursor_moves: Vec<Point>,
    /// Every `(native, border)` passed to [`Platform::set_border`].
    pub border_writes: Vec<(NativeId, BorderStyle)>,
    /// Every `exec` command invoked.
    pub execs: Vec<ExecCmd>,
    /// Number of times [`Platform::open_settings`] was called.
    pub settings_opens: usize,
}

/// Simulated window entry inside [`FakePlatform`].
#[derive(Clone, Debug)]
pub struct FakeWindow {
    /// Platform report returned by [`Platform::describe_window`].
    pub report: PlatformWindow,
    /// Optional minimum size the simulated app enforces (to simulate stubborn windows).
    pub clamp_min: Option<Size>,
    /// If true, [`Platform::set_frame`] refuses to move this window and returns `false`.
    pub refuse_moves: bool,
}

/// An in-memory [`Platform`] implementation for testing [`super::Reactor`] without a desktop.
#[derive(Clone, Debug, Default)]
pub struct FakePlatform {
    /// Connected simulated displays.
    pub displays: Vec<DisplaySnapshot>,
    /// Simulated windows keyed by [`NativeId`].
    pub windows: HashMap<NativeId, FakeWindow>,
    /// Explicit Z-order (frontmost first) for [`Platform::all_windows`].
    pub z_order: Vec<NativeId>,
    /// Currently focused window.
    pub foreground: Option<NativeId>,
    /// Current pointer coordinates.
    pub cursor: Option<Point>,
    /// Simulated OS accent color.
    pub accent_color: Option<(u8, u8, u8)>,
    /// Log of every platform call made by the reactor.
    pub record: FakeRecord,
}

impl FakePlatform {
    /// Creates a platform with a single 1920x1080 display at `(0, 0)`.
    #[must_use]
    pub fn single_display() -> Self {
        let mut platform = Self::default();
        platform.add_display(
            r"\\.\DISPLAY1",
            Rect::new(Point::new(0.0, 0.0), Size::new(1920.0, 1080.0)),
            1.0,
            60.0,
            true,
        );
        platform
    }

    /// Creates a platform with two side-by-side 1920x1080 displays (`DISPLAY1` left, `DISPLAY2`
    /// right).
    #[must_use]
    pub fn dual_displays() -> Self {
        let mut platform = Self::single_display();
        platform.add_display(
            r"\\.\DISPLAY2",
            Rect::new(Point::new(1920.0, 0.0), Size::new(1920.0, 1080.0)),
            1.25,
            144.0,
            false,
        );
        platform
    }

    /// Adds a display with matching `bounds` and `work_area`.
    pub fn add_display(
        &mut self,
        device: impl Into<String>,
        work_area: Rect,
        scale: f64,
        refresh: f64,
        is_primary: bool,
    ) {
        self.displays.push(DisplaySnapshot {
            device: device.into(),
            bounds: work_area,
            work_area,
            refresh,
            scale,
            is_primary,
        });
    }

    /// Adds a standard manageable window to the simulated desktop and returns its [`NativeId`].
    pub fn add_window(
        &mut self,
        native: u32,
        pid: Pid,
        exe: &str,
        title: &str,
        frame: Rect,
    ) -> NativeId {
        let id = NativeId::new(native);
        let report = PlatformWindow {
            pid,
            info: WindowInfo {
                is_standard: true,
                is_root: true,
                is_minimized: false,
                is_resizable: true,
                title: title.to_owned(),
                frame,
                native_id: Some(id),
                exe: Some(exe.to_owned()),
                path: None,
                class: None,
                min_size: None,
                max_size: None,
            },
            manageable: true,
            fullscreen: false,
        };
        self.windows.insert(id, FakeWindow {
            report,
            clamp_min: None,
            refuse_moves: false,
        });
        if !self.z_order.contains(&id) {
            self.z_order.insert(0, id);
        }
        id
    }

    /// Removes a window from the simulated desktop.
    pub fn remove_window(&mut self, native: NativeId) {
        self.windows.remove(&native);
        self.z_order.retain(|&id| id != native);
        if self.foreground == Some(native) {
            self.foreground = self.z_order.first().copied();
        }
    }

    /// Returns the simulated window's current frame.
    #[must_use]
    pub fn frame_of(&self, native: NativeId) -> Option<Rect> {
        self.windows.get(&native).map(|w| w.report.info.frame)
    }

    /// Clears recorded platform actions without changing desktop state.
    pub fn clear_record(&mut self) { self.record = FakeRecord::default(); }
}

impl Platform for FakePlatform {
    fn displays(&self) -> Vec<DisplaySnapshot> { self.displays.clone() }

    fn all_windows(&self) -> Vec<NativeId> { self.z_order.clone() }

    fn describe_window(&self, native: NativeId) -> Option<PlatformWindow> {
        self.windows.get(&native).map(|w| w.report.clone())
    }

    fn window_frame(&self, native: NativeId) -> Option<Rect> {
        self.windows.get(&native).map(|w| w.report.info.frame)
    }

    fn is_fullscreen(&self, native: NativeId) -> bool {
        self.windows.get(&native).is_some_and(|w| w.report.fullscreen)
    }

    fn foreground(&self) -> Option<NativeId> { self.foreground }

    fn cursor(&self) -> Option<Point> { self.cursor }

    fn accent_color(&self) -> Option<(u8, u8, u8)> { self.accent_color }

    fn set_frame(&mut self, native: NativeId, frame: Rect) -> bool {
        self.record.frame_writes.push((native, frame));
        let Some(win) = self.windows.get_mut(&native) else {
            return false;
        };
        if win.refuse_moves {
            return false;
        }
        let applied = match win.clamp_min {
            Some(min) => Rect::new(
                frame.origin,
                Size::new(
                    frame.size.width.max(min.width),
                    frame.size.height.max(min.height),
                ),
            ),
            None => frame,
        };
        win.report.info.frame = applied;
        true
    }

    fn focus(&mut self, native: NativeId) {
        self.record.focuses.push(native);
        if self.windows.contains_key(&native) {
            self.foreground = Some(native);
        }
    }

    fn raise(&mut self, native: NativeId) {
        self.record.raises.push(native);
        if let Some(pos) = self.z_order.iter().position(|&id| id == native) {
            self.z_order.remove(pos);
            self.z_order.insert(0, native);
        }
    }

    fn close(&mut self, native: NativeId) { self.record.closes.push(native); }

    fn move_cursor(&mut self, point: Point) {
        self.record.cursor_moves.push(point);
        self.cursor = Some(point);
    }

    fn set_border(&mut self, native: NativeId, border: BorderStyle) -> bool {
        self.record.border_writes.push((native, border));
        self.windows.contains_key(&native)
    }

    fn exec(&mut self, command: &ExecCmd) { self.record.execs.push(command.clone()); }

    fn open_settings(&mut self) { self.record.settings_opens += 1; }
}
