//! Clickable Poimandres-styled tab strip overlays for stacked window containers.
//!
//! Each bar sits in the space `ripple-core` reserves beside a stacked container (top/bottom for a
//! horizontal stack, left/right for a vertical stack), stays out of Alt+Tab and the taskbar, and
//! never takes keyboard focus when clicked. Clicking a tab (or hovering when `select_on_hover` is
//! enabled) queues [`crate::events::Event::StackTabSelected`] on the main event loop.

use std::sync::OnceLock;

use ripple_core::geometry::Rect;
use ripple_core::window::NativeId;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect, HBRUSH, HGDIOBJ, InvalidateRect,
    PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
    GetWindowLongPtrW, HWND_TOPMOST, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::w;

use crate::events::{self, Event};
use crate::theme::{self, colorref};
use crate::window::px;

/// One tab shown inside a [`StackBar`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackTab {
    /// Window represented by this tab.
    pub native: NativeId,
    /// Display title rendered inside the tab cell.
    pub label: String,
    /// Whether this tab is currently active in the stack.
    pub selected: bool,
}

/// Complete visual and geometric description of a [`StackBar`].
#[derive(Clone, Debug, PartialEq)]
pub struct StackBarSpec {
    /// Screen-space rectangle of the bar in physical pixels.
    pub frame: Rect,
    /// `true` for a horizontal strip (tabs laid out left-to-right), `false` for vertical.
    pub horizontal: bool,
    /// Display DPI scale factor used for font and accent sizing.
    pub scale: f64,
    /// When `true`, moving the pointer over a tab selects it immediately.
    pub select_on_hover: bool,
    /// Ordered tabs in this stack.
    pub tabs: Vec<StackTab>,
}

/// Live state owned by the window procedure via `GWLP_USERDATA`.
struct Inner {
    spec: StackBarSpec,
    hovered: Option<usize>,
    tracking_leave: bool,
}

/// Computes the pixel rectangle `(left, top, right, bottom)` for each tab inside a bar of size
/// `(width, height)`.
#[must_use]
pub fn tab_rects(
    width: i32,
    height: i32,
    count: usize,
    horizontal: bool,
) -> Vec<(i32, i32, i32, i32)> {
    if count == 0 || width <= 0 || height <= 0 {
        return Vec::new();
    }
    let count_i64 = i64::try_from(count).unwrap_or(1).max(1);
    let mut rects = Vec::with_capacity(count);
    for index in 0..count {
        let idx = i64::try_from(index).unwrap_or(0);
        if horizontal {
            let span = i64::from(width);
            let left = i32::try_from(span * idx / count_i64).unwrap_or(0);
            let right = i32::try_from(span * (idx + 1) / count_i64).unwrap_or(width);
            rects.push((left, 0, right, height));
        } else {
            let span = i64::from(height);
            let top = i32::try_from(span * idx / count_i64).unwrap_or(0);
            let bottom = i32::try_from(span * (idx + 1) / count_i64).unwrap_or(height);
            rects.push((0, top, width, bottom));
        }
    }
    rects
}

/// Returns the index of the tab containing client pixel `(x, y)`, if any.
#[must_use]
pub fn hit_test(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    count: usize,
    horizontal: bool,
) -> Option<usize> {
    tab_rects(width, height, count, horizontal)
        .into_iter()
        .position(|(left, top, right, bottom)| x >= left && x < right && y >= top && y < bottom)
}

/// Extracts signed 16-bit client coordinates `(x, y)` from a mouse message `LPARAM`.
fn mouse_point(lparam: LPARAM) -> (i32, i32) {
    let raw = usize::try_from(lparam.0).unwrap_or_default();
    let x_bits = u16::try_from(raw & 0xffff).unwrap_or_default();
    let y_bits = u16::try_from((raw >> 16) & 0xffff).unwrap_or_default();
    (
        i32::from(i16::from_ne_bytes(x_bits.to_ne_bytes())),
        i32::from(i16::from_ne_bytes(y_bits.to_ne_bytes())),
    )
}

/// Scales a point dimension by `scale`, clamped to at least `min`.
fn scaled(points: f64, scale: f64, min: i32) -> i32 {
    px((points * scale.max(0.5)).round()).max(min)
}

/// Shared GDI resources used while painting one frame of a stack bar.
struct Palette {
    raised: HBRUSH,
    line: HBRUSH,
    accent: HBRUSH,
    hover: HBRUSH,
    regular: windows::Win32::Graphics::Gdi::HFONT,
    bold: windows::Win32::Graphics::Gdi::HFONT,
    pad_x: i32,
    accent_thick: i32,
    horizontal: bool,
}

/// Paints a single tab cell, its indicator strip, divider, and clipped title.
fn paint_tab(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    palette: &Palette,
    index: usize,
    tab: &StackTab,
    is_hovered: bool,
    (left, top, right, bottom): (i32, i32, i32, i32),
) {
    let cell = RECT { left, top, right, bottom };
    if tab.selected || is_hovered {
        // SAFETY: fills the tab cell with a valid solid brush.
        let _ = unsafe { FillRect(hdc, &raw const cell, palette.raised) };
        let indicator = if palette.horizontal {
            RECT {
                left,
                top: (bottom - palette.accent_thick).max(top),
                right,
                bottom,
            }
        } else {
            RECT {
                left,
                top,
                right: (left + palette.accent_thick).min(right),
                bottom,
            }
        };
        let brush = if tab.selected {
            palette.accent
        } else {
            palette.hover
        };
        // SAFETY: fills the active or hovered tab indicator rect.
        let _ = unsafe { FillRect(hdc, &raw const indicator, brush) };
    }
    if index > 0 {
        let divider = if palette.horizontal {
            RECT {
                left,
                top: top + 2,
                right: (left + 1).min(right),
                bottom: (bottom - 2).max(top + 2),
            }
        } else {
            RECT {
                left: left + 2,
                top,
                right: (right - 2).max(left + 2),
                bottom: (top + 1).min(bottom),
            }
        };
        // SAFETY: draws a 1px divider between adjacent tabs.
        let _ = unsafe { FillRect(hdc, &raw const divider, palette.line) };
    }
    let font = if tab.selected {
        palette.bold
    } else {
        palette.regular
    };
    // SAFETY: selects our font into `hdc` and restores the previous one after drawing.
    let prev_font = unsafe { SelectObject(hdc, HGDIOBJ(font.0)) };
    let color = if tab.selected {
        theme::colors().text
    } else if is_hovered {
        theme::colors().third
    } else {
        theme::colors().subtle
    };
    // SAFETY: sets text foreground color on `hdc`.
    let _ = unsafe { SetTextColor(hdc, colorref(color)) };
    let mut text_rect = RECT {
        left: (left + palette.pad_x).min(right),
        top,
        right: (right - palette.pad_x).max(left),
        bottom,
    };
    let mut wide: Vec<u16> = tab.label.encode_utf16().collect();
    // SAFETY: `wide` is a valid UTF-16 slice and `text_rect` is writable.
    let _ = unsafe {
        DrawTextW(
            hdc,
            &mut wide,
            &raw mut text_rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        )
    };
    // SAFETY: restores the prior font before deleting our GDI objects.
    let _ = unsafe { SelectObject(hdc, prev_font) };
}

/// Paints the stack bar using Poimandres theme tokens and JetBrains Mono.
fn paint_bar(hwnd: HWND, inner: &Inner) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: `hwnd` is a valid window owned by this thread and `ps` is valid for writes.
    let hdc = unsafe { BeginPaint(hwnd, &raw mut ps) };
    if hdc.is_invalid() {
        return;
    }

    let mut client = RECT::default();
    // SAFETY: `hwnd` is valid and `client` is writable.
    let _ = unsafe { GetClientRect(hwnd, &raw mut client) };
    let width = client.right - client.left;
    let height = client.bottom - client.top;

    // SAFETY: creates plain solid GDI brushes with constant colors.
    let bg_brush = unsafe { CreateSolidBrush(colorref(theme::colors().sunken)) };
    let font_px = scaled(12.0, inner.spec.scale, 10);
    let palette = Palette {
        // SAFETY: creates plain solid GDI brushes with constant colors.
        raised: unsafe { CreateSolidBrush(colorref(theme::colors().raised)) },
        // SAFETY: creates plain solid GDI brushes with constant colors.
        line: unsafe { CreateSolidBrush(colorref(theme::colors().line)) },
        // SAFETY: creates plain solid GDI brushes with constant colors.
        accent: unsafe { CreateSolidBrush(colorref(theme::colors().title)) },
        // SAFETY: creates plain solid GDI brushes with constant colors.
        hover: unsafe { CreateSolidBrush(colorref(theme::colors().third)) },
        regular: theme::mono_font(font_px, false),
        bold: theme::mono_font(font_px, true),
        pad_x: scaled(8.0, inner.spec.scale, 4),
        accent_thick: scaled(2.0, inner.spec.scale, 2),
        horizontal: inner.spec.horizontal,
    };

    // SAFETY: fills the valid client rect on `hdc`.
    let _ = unsafe { FillRect(hdc, &raw const client, bg_brush) };
    // SAFETY: sets transparent background mode on `hdc`.
    let _ = unsafe { SetBkMode(hdc, TRANSPARENT) };

    let rects = tab_rects(width, height, inner.spec.tabs.len(), inner.spec.horizontal);
    for (index, (tab, rect)) in inner.spec.tabs.iter().zip(rects).enumerate() {
        paint_tab(hdc, &palette, index, tab, inner.hovered == Some(index), rect);
    }

    // SAFETY: draws the outer border using a valid solid brush.
    let _ = unsafe { FrameRect(hdc, &raw const client, palette.line) };

    for obj in [
        HGDIOBJ(palette.regular.0),
        HGDIOBJ(palette.bold.0),
        HGDIOBJ(bg_brush.0),
        HGDIOBJ(palette.raised.0),
        HGDIOBJ(palette.line.0),
        HGDIOBJ(palette.accent.0),
        HGDIOBJ(palette.hover.0),
    ] {
        // SAFETY: deletes GDI objects created in this function and no longer selected in `hdc`.
        let _ = unsafe { DeleteObject(obj) };
    }
    // SAFETY: matches `BeginPaint` above.
    let _ = unsafe { EndPaint(hwnd, &raw const ps) };
}

/// Reads the raw pointer stored in `GWLP_USERDATA` as `&mut Inner` when non-null.
///
/// # Safety
/// Must only be called on the UI thread that owns `hwnd` and never aliased simultaneously.
unsafe fn inner_mut<'a>(hwnd: HWND) -> Option<&'a mut Inner> {
    #[expect(
        clippy::as_conversions,
        reason = "Win32 GetWindowLongPtrW returns a pointer-sized isize stored by SetWindowLongPtrW"
    )]
    // SAFETY: reading `GWLP_USERDATA` on a valid window owned by this thread.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Inner;
    // SAFETY: pointer was created via `Box::into_raw` in `StackBar::new` and freed on `WM_NCDESTROY`.
    unsafe { ptr.as_mut() }
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = std::panic::catch_unwind(|| match message {
        WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
        WM_PAINT => {
            // SAFETY: called on the UI thread with exclusive access to `Inner`.
            if let Some(inner) = unsafe { inner_mut(hwnd) } {
                paint_bar(hwnd, inner);
                LRESULT(0)
            } else {
                // SAFETY: delegates to default window procedure.
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_point(lparam);
            let mut client = RECT::default();
            // SAFETY: `hwnd` is valid and `client` is writable.
            let _ = unsafe { GetClientRect(hwnd, &raw mut client) };
            // SAFETY: called on the UI thread with exclusive access to `Inner`.
            if let Some(inner) = unsafe { inner_mut(hwnd) } {
                if !inner.tracking_leave {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: u32::try_from(std::mem::size_of::<TRACKMOUSEEVENT>()).unwrap_or(0),
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: `track` is initialized with `cbSize` and valid `hwnd`.
                    let _ = unsafe { TrackMouseEvent(&raw mut track) };
                    inner.tracking_leave = true;
                }
                let next = hit_test(
                    x,
                    y,
                    client.right - client.left,
                    client.bottom - client.top,
                    inner.spec.tabs.len(),
                    inner.spec.horizontal,
                );
                if next != inner.hovered {
                    inner.hovered = next;
                    // SAFETY: invalidates our own window for repaint.
                    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                    if inner.spec.select_on_hover
                        && let Some(idx) = next
                        && let Some(tab) = inner.spec.tabs.get(idx)
                        && !tab.selected
                    {
                        events::push(Event::StackTabSelected(tab.native));
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            // SAFETY: called on the UI thread with exclusive access to `Inner`.
            if let Some(inner) = unsafe { inner_mut(hwnd) } {
                inner.tracking_leave = false;
                if inner.hovered.take().is_some() {
                    // SAFETY: invalidates our own window for repaint.
                    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_point(lparam);
            let mut client = RECT::default();
            // SAFETY: `hwnd` is valid and `client` is writable.
            let _ = unsafe { GetClientRect(hwnd, &raw mut client) };
            // SAFETY: called on the UI thread with exclusive access to `Inner`.
            if let Some(inner) = unsafe { inner_mut(hwnd) }
                && let Some(idx) = hit_test(
                    x,
                    y,
                    client.right - client.left,
                    client.bottom - client.top,
                    inner.spec.tabs.len(),
                    inner.spec.horizontal,
                )
                && let Some(tab) = inner.spec.tabs.get(idx)
            {
                events::push(Event::StackTabSelected(tab.native));
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            #[expect(
                clippy::as_conversions,
                reason = "Win32 SetWindowLongPtrW returns the prior pointer-sized isize"
            )]
            // SAFETY: clears `GWLP_USERDATA` and reclaims the `Box<Inner>` allocated in `new`.
            let ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut Inner;
            if !ptr.is_null() {
                // SAFETY: `ptr` was allocated with `Box::into_raw` and is freed once here.
                drop(unsafe { Box::from_raw(ptr) });
            }
            // SAFETY: delegates final non-client teardown to Windows.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        // SAFETY: passes unhandled messages straight through to Windows.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    });
    if let Ok(value) = result {
        value
    } else {
        tracing::error!("stack bar window procedure panicked");
        LRESULT(0)
    }
}

/// Registers the stack bar window class once.
fn class() -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| {
        // SAFETY: null name retrieves this executable's module handle.
        let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
            return false;
        };
        // SAFETY: loads the standard arrow cursor with a predefined resource identifier.
        let cursor =
            unsafe { LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW) }
                .unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: module.into(),
            hCursor: cursor,
            lpszClassName: w!("ripple stack bar"),
            ..WNDCLASSW::default()
        };
        // SAFETY: `wc` references a static wide class name and plain function pointer.
        let atom = unsafe { RegisterClassW(&raw const wc) };
        atom != 0
    })
}

/// One floating, clickable stack tab bar overlay window.
#[derive(Debug)]
pub struct StackBar {
    hwnd: HWND,
    shown: bool,
    last: Option<StackBarSpec>,
}

impl StackBar {
    /// Repaint the existing tabs without changing geometry or hover state.
    pub fn repaint(&self) {
        if self.shown {
            // SAFETY: invalidates only this bar's own window.
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
    }

    /// Creates a hidden stack bar window. Returns `None` if Win32 window creation fails.
    #[must_use]
    pub fn new() -> Option<Self> {
        if !class() {
            return None;
        }
        // SAFETY: retrieves the current module handle.
        let module = unsafe { GetModuleHandleW(None) }.ok()?;
        let ex_style = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        // SAFETY: creates a hidden popup window with our registered class name.
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                w!("ripple stack bar"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )
        }
        .ok()?;
        let inner = Box::new(Inner {
            spec: StackBarSpec {
                frame: Rect::default(),
                horizontal: true,
                scale: 1.0,
                select_on_hover: false,
                tabs: Vec::new(),
            },
            hovered: None,
            tracking_leave: false,
        });
        let raw = Box::into_raw(inner);
        #[expect(
            clippy::as_conversions,
            reason = "Win32 SetWindowLongPtrW stores a pointer as an isize in GWLP_USERDATA"
        )]
        // SAFETY: stores owned `Box<Inner>` pointer freed in `WM_NCDESTROY`.
        let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize) };
        Some(Self { hwnd, shown: false, last: None })
    }

    /// Shows or updates the bar to match `spec`, avoiding redundant repaints when unchanged.
    pub fn show(&mut self, spec: StackBarSpec) {
        if self.shown && self.last.as_ref() == Some(&spec) {
            return;
        }
        let width = px(spec.frame.size.width).max(1);
        let height = px(spec.frame.size.height).max(1);
        let x = px(spec.frame.origin.x);
        let y = px(spec.frame.origin.y);

        // SAFETY: called on the UI thread that owns `self.hwnd`.
        if let Some(inner) = unsafe { inner_mut(self.hwnd) } {
            inner.spec = spec.clone();
            if inner.hovered.is_some_and(|idx| idx >= inner.spec.tabs.len()) {
                inner.hovered = None;
            }
        }
        // SAFETY: moves and shows our own window without activating it.
        let _ = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
        if !self.shown {
            // SAFETY: displays our own window without taking keyboard focus.
            let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
            self.shown = true;
        }
        // SAFETY: schedules a repaint of our own window.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        self.last = Some(spec);
    }

    /// Hides the bar without destroying its Win32 window.
    pub fn hide(&mut self) {
        if !self.shown {
            return;
        }
        // SAFETY: hides our own window.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        self.shown = false;
    }
}

impl Drop for StackBar {
    fn drop(&mut self) {
        // SAFETY: destroys the Win32 window created in `new`, triggering `WM_NCDESTROY`.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_tabs_partition_width_and_hit_test() {
        let rects = tab_rects(300, 28, 3, true);
        assert_eq!(rects, vec![
            (0, 0, 100, 28),
            (100, 0, 200, 28),
            (200, 0, 300, 28)
        ]);
        assert_eq!(hit_test(0, 10, 300, 28, 3, true), Some(0));
        assert_eq!(hit_test(150, 10, 300, 28, 3, true), Some(1));
        assert_eq!(hit_test(299, 27, 300, 28, 3, true), Some(2));
        assert_eq!(hit_test(300, 10, 300, 28, 3, true), None);
    }

    #[test]
    fn vertical_tabs_partition_height_and_hit_test() {
        let rects = tab_rects(28, 120, 2, false);
        assert_eq!(rects, vec![(0, 0, 28, 60), (0, 60, 28, 120)]);
        assert_eq!(hit_test(14, 10, 28, 120, 2, false), Some(0));
        assert_eq!(hit_test(14, 90, 28, 120, 2, false), Some(1));
        assert_eq!(hit_test(14, -1, 28, 120, 2, false), None);
    }
}
