//! Top-level windows: which ones exist, what they are, and moving, focusing and closing them.

use std::ffi::c_void;

use ripple_core::geometry::Rect;
use ripple_core::window::{NativeId, Pid, WindowInfo};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetColorizationColor,
    DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
    GetForegroundWindow, GetShellWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, HWND_TOP, IsIconic, IsWindow, IsWindowVisible,
    IsZoomed, PostMessageW, SET_WINDOW_POS_FLAGS, SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos,
    ShowWindow, WINDOW_EX_STYLE, WINDOW_LONG_PTR_INDEX, WINDOW_STYLE, WM_CLOSE, WS_CAPTION,
    WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_THICKFRAME,
};
use windows::core::BOOL;

use crate::monitor::rect;
use crate::{process, text};

/// Window classes that belong to the shell rather than to an app: the desktop, the taskbars and
/// the system's own overlays.
const SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "ForegroundStaging",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
];

/// The window with this id, if the id can be one.
pub(crate) fn hwnd(id: NativeId) -> Option<HWND> {
    let address = usize::try_from(id.get()).ok()?;
    Some(HWND(std::ptr::without_provenance_mut(address)))
}

/// The id of a window handle. Windows keeps handles to 32 significant bits so 32- and 64-bit
/// programs can share them.
pub fn native_id(handle: HWND) -> Option<NativeId> {
    u32::try_from(handle.0.addr()).ok().filter(|&id| id != 0).map(NativeId::new)
}

/// What ripple learns about a window when it looks at it.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// The window.
    pub id: NativeId,
    /// The process that owns it.
    pub pid: Pid,
    /// The facts ripple's layout needs.
    pub info: WindowInfo,
    /// Whether ripple should manage it: a visible, uncloaked app window that isn't ripple's own,
    /// the shell's, a tool window or popup, or an administrator's ripple can't move.
    pub manageable: bool,
    /// Whether it fills its whole monitor without a title bar, as games and full-screen videos
    /// do. ripple leaves such windows where they are.
    pub fullscreen: bool,
}

/// How far, in pixels, a full-screen window's edges may fall short of the monitor's.
const FULLSCREEN_SLACK: f64 = 1.0;

/// Whether a window at `frame`, with or without a title bar, is full screen on `monitor`.
fn fills(frame: Rect, monitor: Rect, has_caption: bool) -> bool {
    let grown = Rect::new(
        ripple_core::geometry::Point::new(
            frame.origin.x - FULLSCREEN_SLACK,
            frame.origin.y - FULLSCREEN_SLACK,
        ),
        ripple_core::geometry::Size::new(
            frame.size.width + 2.0 * FULLSCREEN_SLACK,
            frame.size.height + 2.0 * FULLSCREEN_SLACK,
        ),
    );
    !has_caption && !monitor.is_empty() && grown.contains_rect(monitor)
}

/// Whether the window fills its whole monitor without a title bar.
pub fn is_fullscreen(id: NativeId) -> bool {
    let Some(handle) = hwnd(id) else {
        return false;
    };
    let has_caption = has(long(handle, GWL_STYLE), WS_CAPTION);
    let monitor = crate::monitor::containing(id).map(|monitor| monitor.frame);
    match (visible_rect(handle).map(rect), monitor) {
        (Some(frame), Some(monitor)) => fills(frame, monitor, has_caption),
        _ => false,
    }
}

/// Every top-level window, front to back.
pub fn all() -> Vec<NativeId> {
    let mut found: Vec<NativeId> = Vec::new();
    let lparam =
        LPARAM(isize::try_from(std::ptr::from_mut(&mut found).expose_provenance()).unwrap_or(0));
    // SAFETY: the callback only runs during this call, while `found` is alive and borrowed by
    // nothing else; it gets the pointer back through `lparam`.
    let _ = unsafe { EnumWindows(Some(collect), lparam) };
    found
}

unsafe extern "system" fn collect(handle: HWND, lparam: LPARAM) -> BOOL {
    let Ok(address) = usize::try_from(lparam.0) else {
        return BOOL::from(false);
    };
    let found = std::ptr::with_exposed_provenance_mut::<Vec<NativeId>>(address);
    // SAFETY: `all` passed a pointer to its live, unaliased `Vec`, and this runs inside its
    // `EnumWindows` call.
    if let (Some(found), Some(id)) = (unsafe { found.as_mut() }, native_id(handle)) {
        found.push(id);
    }
    BOOL::from(true)
}

/// The class of a Store app's top-level window. Its process is `ApplicationFrameHost.exe`; the
/// app draws in a child window of its own process.
const STORE_APP_FRAME: &str = "ApplicationFrameWindow";

/// For a Store app's frame, the process of the app inside it: the first child window another
/// process owns. `None` when no other process has a window in it, as when the app is suspended.
fn hosted_app(handle: HWND, frame: Pid) -> Option<Pid> {
    let mut children: Vec<NativeId> = Vec::new();
    let lparam =
        LPARAM(isize::try_from(std::ptr::from_mut(&mut children).expose_provenance()).unwrap_or(0));
    // SAFETY: the callback only runs during this call, while `children` is alive and borrowed by
    // nothing else; it gets the pointer back through `lparam`.
    let _ = unsafe { EnumChildWindows(Some(handle), Some(collect), lparam) };
    children
        .into_iter()
        .filter_map(hwnd)
        .map(pid)
        .find(|&child| child != frame && child != 0)
}

/// A window's style bits.
fn long(handle: HWND, index: WINDOW_LONG_PTR_INDEX) -> u32 {
    // SAFETY: takes plain values; a stale handle gives 0.
    let value = unsafe { GetWindowLongPtrW(handle, index) };
    // Styles are 32 bits; the call may sign-extend them.
    u32::try_from(value & 0xffff_ffff).unwrap_or(0)
}

fn has(bits: u32, style: WINDOW_STYLE) -> bool { bits & style.0 == style.0 }

fn has_ex(bits: u32, style: WINDOW_EX_STYLE) -> bool { bits & style.0 == style.0 }

fn is_cloaked(handle: HWND) -> bool {
    let mut cloaked = 0_u32;
    let size = u32::try_from(size_of::<u32>()).unwrap_or(4);
    // SAFETY: `cloaked` is a u32, the size DWMWA_CLOAKED writes, and outlives the call.
    let result = unsafe {
        DwmGetWindowAttribute(
            handle,
            DWMWA_CLOAKED,
            std::ptr::from_mut(&mut cloaked).cast::<c_void>(),
            size,
        )
    };
    result.is_ok() && cloaked != 0
}

/// A window's title, or `None` if it's gone.
#[must_use]
pub fn title_of(id: NativeId) -> Option<String> { hwnd(id).map(title) }

fn title(handle: HWND) -> String {
    let mut buffer = [0_u16; 512];
    // SAFETY: the buffer outlives the call, which writes at most its length.
    let len = unsafe { GetWindowTextW(handle, &mut buffer) };
    text::from_wide(&buffer, text::count(len))
}

fn class(handle: HWND) -> String {
    let mut buffer = [0_u16; 256];
    // SAFETY: the buffer outlives the call, which writes at most its length.
    let len = unsafe { GetClassNameW(handle, &mut buffer) };
    text::from_wide(&buffer, text::count(len))
}

fn pid(handle: HWND) -> Pid {
    let mut pid = 0_u32;
    // SAFETY: `pid` is a valid out pointer for the call.
    let _ = unsafe { GetWindowThreadProcessId(handle, Some(&raw mut pid)) };
    pid
}

fn outer_frame(handle: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: `r` is a valid out pointer for the call.
    unsafe { GetWindowRect(handle, &raw mut r) }.ok()?;
    Some(r)
}

/// Where the window is drawn, without the invisible resize border Windows adds around it.
fn visible_rect(handle: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    let size = u32::try_from(size_of::<RECT>()).ok()?;
    // SAFETY: `r` is a RECT, the type DWMWA_EXTENDED_FRAME_BOUNDS writes, and outlives the call.
    let result = unsafe {
        DwmGetWindowAttribute(
            handle,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            std::ptr::from_mut(&mut r).cast::<c_void>(),
            size,
        )
    };
    match result {
        Ok(()) => Some(r),
        Err(_) => outer_frame(handle),
    }
}

/// The window's visible frame.
pub fn frame(id: NativeId) -> Option<Rect> { visible_rect(hwnd(id)?).map(rect) }

/// Whether the window still exists.
pub fn exists(id: NativeId) -> bool {
    // SAFETY: takes a plain value; any handle is safe to test.
    hwnd(id).is_some_and(|handle| unsafe { IsWindow(Some(handle)) }.as_bool())
}

/// Looks at a window, or `None` if it's gone.
pub fn report(id: NativeId) -> Option<Report> {
    let handle = hwnd(id)?;
    if !exists(id) {
        return None;
    }
    let style = long(handle, GWL_STYLE);
    let ex_style = long(handle, GWL_EXSTYLE);
    // SAFETY: takes a plain value.
    let has_owner = unsafe { GetWindow(handle, GW_OWNER) }.is_ok_and(|owner| !owner.is_invalid());
    // SAFETY: takes a plain value.
    let is_visible = unsafe { IsWindowVisible(handle) }.as_bool();
    // SAFETY: takes a plain value.
    let is_minimized = unsafe { IsIconic(handle) }.as_bool();
    let has_frame = has(style, WS_CAPTION) || has(style, WS_THICKFRAME);
    let is_tool = has_ex(ex_style, WS_EX_TOOLWINDOW) || has_ex(ex_style, WS_EX_NOACTIVATE);
    let pid = pid(handle);
    let class = class(handle);
    let title = title(handle);
    // A Store app's frame belongs to the frame host; rules match the app inside it.
    let app = if class == STORE_APP_FRAME {
        hosted_app(handle, pid).unwrap_or(pid)
    } else {
        pid
    };
    let path = process::executable(app);
    let exe = path.as_deref().and_then(process::exe_name);
    let frame = visible_rect(handle).map_or_else(Rect::default, rect);
    let fullscreen = crate::monitor::containing(id)
        .is_some_and(|monitor| fills(frame, monitor.frame, has(style, WS_CAPTION)));
    // A game or video gone full screen drops its frame; it's still an app's window, which ripple
    // leaves alone until it has its frame back.
    let is_standard = !has_owner && !is_tool && !has(style, WS_CHILD) && (has_frame || fullscreen);
    let manageable = is_standard
        && is_visible
        && !is_minimized
        && !is_cloaked(handle)
        && !title.is_empty()
        && !SHELL_CLASSES.contains(&class.as_str())
        && pid != process::current()
        && process::is_within_reach(pid);
    Some(Report {
        id,
        pid,
        manageable,
        fullscreen,
        info: WindowInfo {
            is_standard,
            is_root: !has_owner,
            is_minimized,
            is_resizable: has(style, WS_THICKFRAME),
            title,
            frame,
            min_size: None,
            max_size: None,
            native_id: Some(id),
            exe,
            path,
            class: Some(class),
        },
    })
}

/// Where the mouse pointer is, in physical pixels.
#[must_use]
pub fn cursor() -> Option<ripple_core::geometry::Point> {
    let mut at = windows::Win32::Foundation::POINT::default();
    // SAFETY: `at` is a valid out pointer.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&raw mut at) }.ok()?;
    Some(ripple_core::geometry::Point::new(
        f64::from(at.x),
        f64::from(at.y),
    ))
}

/// Moves the mouse pointer to `point`, in physical pixels.
pub fn move_cursor(point: ripple_core::geometry::Point) {
    // SAFETY: takes plain values.
    let _ =
        unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(px(point.x), px(point.y)) };
}

/// The window with keyboard focus, if any.
pub fn foreground() -> Option<NativeId> {
    // SAFETY: takes no arguments.
    let handle = unsafe { GetForegroundWindow() };
    native_id(handle)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "a desktop coordinate, rounded and clamped to the range Windows uses"
)]
pub(crate) fn px(value: f64) -> i32 { value.round().clamp(-1_000_000.0, 1_000_000.0) as i32 }

/// Moves and resizes a window so its visible frame is `target`, restoring it first if it's
/// maximized or minimized. Returns whether Windows accepted the move; it refuses for windows of
/// elevated apps unless ripple runs elevated too.
pub fn set_frame(id: NativeId, target: Rect) -> bool { place(id, target, true) }

/// Moves a window's visible part to `target`'s position, and to its size too when `resize`. A
/// move without a resize spares the app laying itself out again, which motion relies on between
/// size changes.
pub fn place(id: NativeId, target: Rect, resize: bool) -> bool {
    place_inner(id, target, resize, true, |_| {}).is_some()
}

/// Places a managed tile without undoing a user minimize while its event is still queued.
pub fn place_managed(id: NativeId, target: Rect, resize: bool) -> bool {
    place_inner(id, target, resize, false, |_| {}).is_some()
}

/// Returns the visible bounds and their sample time immediately before an accepted
/// placement. Reuses the DWM read needed to compensate for invisible borders.
pub fn place_managed_observed(
    id: NativeId,
    target: Rect,
    resize: bool,
) -> Option<(Rect, std::time::Instant)> {
    place_inner(id, target, resize, false, |bounds| {
        (bounds, std::time::Instant::now())
    })
}

fn place_inner<T>(
    id: NativeId,
    target: Rect,
    resize: bool,
    restore_minimized: bool,
    observe: impl FnOnce(Rect) -> T,
) -> Option<T> {
    let handle = hwnd(id)?;
    // SAFETY: takes a plain value.
    let is_zoomed = unsafe { IsZoomed(handle) }.as_bool();
    // SAFETY: takes a plain value.
    let is_minimized = unsafe { IsIconic(handle) }.as_bool();
    if !restore_minimized && is_minimized {
        return None;
    }
    if is_zoomed || is_minimized {
        // SAFETY: takes plain values.
        let _ = unsafe { ShowWindow(handle, SW_RESTORE) };
    }
    let outer = outer_frame(handle)?;
    let visible = visible_rect(handle)?;
    let sample = observe(rect(visible));
    // The invisible border on each side, to add back so the visible part lands on `target`.
    let left = visible.left - outer.left;
    let top = visible.top - outer.top;
    let right = outer.right - visible.right;
    let bottom = outer.bottom - visible.bottom;
    let mut flags: SET_WINDOW_POS_FLAGS =
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
    if !resize {
        flags |= SWP_NOSIZE;
    }
    // SAFETY: takes plain values; asynchronous, so a hung app can't stall ripple.
    let result = unsafe {
        SetWindowPos(
            handle,
            None,
            px(target.origin.x) - left,
            px(target.origin.y) - top,
            px(target.size.width) + left + right,
            px(target.size.height) + top + bottom,
            flags,
        )
    };
    result.ok().map(|()| sample)
}

/// The color of the thin border Windows 11 draws around a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Border {
    /// What Windows draws on its own.
    Default,
    /// No border.
    Hidden,
    /// This color, as red, green and blue.
    Color(u8, u8, u8),
}

impl Border {
    /// The value `DWMWA_BORDER_COLOR` takes: a `COLORREF`, `0x00bbggrr`, or one of two markers.
    fn colorref(self) -> u32 {
        match self {
            Self::Default => 0xffff_ffff,
            Self::Hidden => 0xffff_fffe,
            Self::Color(red, green, blue) => {
                u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16)
            }
        }
    }
}

/// Colors a window's border. Returns whether Windows took it; before Windows 11 it doesn't.
pub fn set_border(id: NativeId, border: Border) -> bool {
    let Some(handle) = hwnd(id) else {
        return false;
    };
    let color = border.colorref();
    let size = u32::try_from(size_of::<u32>()).unwrap_or(4);
    // SAFETY: `color` is a u32 alive for the call, and `size` is its size.
    let result = unsafe {
        DwmSetWindowAttribute(handle, DWMWA_BORDER_COLOR, (&raw const color).cast(), size)
    };
    result.is_ok()
}

/// The Windows accent color, as red, green and blue, if Windows says.
#[must_use]
pub fn accent_color() -> Option<(u8, u8, u8)> {
    let mut color = 0_u32;
    let mut opaque = windows::core::BOOL::default();
    // SAFETY: both are valid out pointers for the call.
    unsafe { DwmGetColorizationColor(&raw mut color, &raw mut opaque) }.ok()?;
    let [blue, green, red, _alpha] = color.to_le_bytes();
    Some((red, green, blue))
}

/// Gives a window keyboard focus and brings it to the front.
pub fn focus(id: NativeId) { let _ = request_focus(id); }

/// Reports whether Windows accepted the request. Confirm the foreground separately
/// before taking any action that depends on activation.
#[must_use]
pub fn request_focus(id: NativeId) -> bool {
    let Some(handle) = hwnd(id) else {
        return false;
    };
    // Windows lets a process take focus only right after it gets input. A mouse move of zero
    // counts as input and moves nothing.
    let nudge = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: crate::pointer::FOCUS_NUDGE,
            },
        },
    };
    let size = i32::try_from(size_of::<INPUT>()).unwrap_or(0);
    // SAFETY: one fully initialized INPUT, with its size.
    let _ = unsafe { SendInput(&[nudge], size) };
    // SAFETY: takes a plain value.
    unsafe { SetForegroundWindow(handle) }.as_bool()
}

/// Transfers input away from a parked window when the destination is empty.
pub fn focus_desktop() {
    // SAFETY: the shell owns the returned handle, which is only borrowed here.
    let desktop = unsafe { GetShellWindow() };
    if !desktop.is_invalid() {
        // SAFETY: Windows validates the borrowed shell handle.
        let _ = unsafe { SetForegroundWindow(desktop) };
    }
}

/// Brings a window to the front without focusing it.
pub fn raise(id: NativeId) {
    let Some(handle) = hwnd(id) else {
        return;
    };
    // SAFETY: takes plain values.
    let _ = unsafe {
        SetWindowPos(
            handle,
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    };
}

/// Asks a window to close, as its close button would.
pub fn close(id: NativeId) {
    let Some(handle) = hwnd(id) else {
        return;
    };
    // SAFETY: posts a message with no pointers in it.
    let _ = unsafe { PostMessageW(Some(handle), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_colors_are_colorrefs() {
        assert_eq!(Border::Color(0x12, 0x34, 0x56).colorref(), 0x0056_3412);
        assert_eq!(Border::Default.colorref(), 0xffff_ffff);
        assert_eq!(Border::Hidden.colorref(), 0xffff_fffe);
    }

    #[test]
    fn full_screen_means_the_whole_monitor_and_no_title_bar() {
        let r = |x, y, width, height| {
            Rect::new(
                ripple_core::geometry::Point::new(x, y),
                ripple_core::geometry::Size::new(width, height),
            )
        };
        let monitor = r(3440.0, 0.0, 2560.0, 1440.0);
        assert!(fills(monitor, monitor, false));
        assert!(fills(r(3440.5, 0.0, 2559.5, 1440.0), monitor, false), "rounding");
        assert!(fills(r(3400.0, -40.0, 2640.0, 1520.0), monitor, false), "bigger");
        assert!(
            !fills(monitor, monitor, true),
            "a maximized window with a title bar"
        );
        assert!(
            !fills(r(3440.0, 0.0, 2560.0, 1400.0), monitor, false),
            "the work area"
        );
        assert!(
            !fills(r(0.0, 0.0, 2560.0, 1440.0), monitor, false),
            "another monitor"
        );
    }

    #[test]
    fn ids_round_trip_through_handles() {
        let id = NativeId::new(0x0004_02a6);
        assert_eq!(hwnd(id).and_then(native_id), Some(id));
    }

    #[test]
    fn lists_windows_and_reports_on_them_without_failing() {
        for id in all() {
            if let Some(report) = report(id) {
                assert_eq!(report.info.native_id, Some(id));
            }
        }
    }
}
