//! Monitors: where they are, the part the taskbar leaves free, and their scale.

use ripple_core::geometry::Rect;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, PCWSTR};

use crate::text;
use crate::window::hwnd;

/// A monitor's handle, valid while the monitor stays connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MonitorId(usize);

/// A connected monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// Its handle.
    pub id: MonitorId,
    /// Its device name, such as `\\.\DISPLAY1`.
    pub device: String,
    /// The whole monitor, in physical pixels.
    pub frame: Rect,
    /// The part the taskbar and docked bars leave free, in physical pixels.
    pub work_area: Rect,
    /// Physical pixels per logical pixel: 1.0 at 96 DPI.
    pub scale: f64,
    /// Whether it's the primary monitor.
    pub is_primary: bool,
    /// Its refresh rate in hertz, or 0 when Windows doesn't say.
    pub refresh: f64,
}

/// The refresh rate of the display named `device`, such as `\.\DISPLAY1`, or 0.
fn refresh_rate(device: &[u16]) -> f64 {
    let mut mode = DEVMODEW {
        dmSize: u16::try_from(size_of::<DEVMODEW>()).unwrap_or(0),
        ..DEVMODEW::default()
    };
    // SAFETY: `device` is the NUL-terminated name Windows gave this monitor, and `mode` is a
    // DEVMODEW with its size set.
    let found = unsafe {
        EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &raw mut mode)
    };
    // Windows reports 0 or 1 for "the hardware's default", which isn't a rate.
    if found.as_bool() && mode.dmDisplayFrequency > 1 {
        f64::from(mode.dmDisplayFrequency)
    } else {
        0.0
    }
}

/// A Win32 rectangle as a [`Rect`].
pub(crate) fn rect(r: RECT) -> Rect {
    Rect::new(
        ripple_core::geometry::Point::new(f64::from(r.left), f64::from(r.top)),
        ripple_core::geometry::Size::new(f64::from(r.right - r.left), f64::from(r.bottom - r.top)),
    )
}

/// Every connected monitor, primary first.
pub fn all() -> Vec<Monitor> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    let lparam =
        LPARAM(isize::try_from(std::ptr::from_mut(&mut handles).expose_provenance()).unwrap_or(0));
    // SAFETY: the callback only runs during this call, while `handles` is alive and borrowed by
    // nothing else; it gets the pointer back through `lparam`.
    let _ = unsafe { EnumDisplayMonitors(Some(HDC::default()), None, Some(collect), lparam) };
    let mut monitors: Vec<Monitor> = handles.into_iter().filter_map(describe).collect();
    monitors.sort_by_key(|monitor| !monitor.is_primary);
    monitors
}

unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
    let Ok(address) = usize::try_from(lparam.0) else {
        return BOOL::from(false);
    };
    let handles = std::ptr::with_exposed_provenance_mut::<Vec<HMONITOR>>(address);
    // SAFETY: `all` passed a pointer to its live, unaliased `Vec`, and this runs inside its
    // `EnumDisplayMonitors` call.
    if let Some(handles) = unsafe { handles.as_mut() } {
        handles.push(monitor);
    }
    BOOL::from(true)
}

fn describe(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = u32::try_from(size_of::<MONITORINFOEXW>()).ok()?;
    // SAFETY: `info` is a MONITORINFOEXW with `cbSize` set, which GetMonitorInfoW accepts in place
    // of a MONITORINFO.
    let ok =
        unsafe { GetMonitorInfoW(handle, std::ptr::from_mut(&mut info).cast::<MONITORINFO>()) };
    if !ok.as_bool() {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (96_u32, 96_u32);
    // SAFETY: both out pointers are valid for the call.
    let dpi =
        unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y) };
    if dpi.is_err() {
        dpi_x = 96;
    }
    Some(Monitor {
        id: MonitorId(handle.0.addr()),
        device: text::from_wide(&info.szDevice, info.szDevice.len()),
        frame: rect(info.monitorInfo.rcMonitor),
        work_area: rect(info.monitorInfo.rcWork),
        scale: f64::from(dpi_x) / 96.0,
        is_primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        refresh: refresh_rate(&info.szDevice),
    })
}

/// The monitor that holds most of the window, or the nearest one, described.
pub fn containing(window: ripple_core::window::NativeId) -> Option<Monitor> {
    let handle = hwnd(window)?;
    // SAFETY: takes plain values; a stale window handle gives the nearest monitor or null.
    let monitor = unsafe { MonitorFromWindow(handle, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_invalid() {
        return None;
    }
    describe(monitor)
}

/// The monitor that holds most of the window, or the nearest one.
pub fn of_window(window: ripple_core::window::NativeId) -> Option<MonitorId> {
    let handle = hwnd(window)?;
    // SAFETY: takes plain values; a stale window handle gives the nearest monitor or null.
    let monitor = unsafe { MonitorFromWindow(handle, MONITOR_DEFAULTTONEAREST) };
    (!monitor.is_invalid()).then(|| MonitorId(monitor.0.addr()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_a_primary_monitor_with_a_work_area_inside_it() {
        let monitors = all();
        let primary = monitors.first().unwrap();
        assert!(primary.is_primary);
        assert!(primary.frame.contains_rect(primary.work_area));
        assert!(primary.scale >= 1.0);
        assert!(
            primary.refresh == 0.0 || primary.refresh >= 23.0,
            "{}",
            primary.refresh
        );
    }
}
