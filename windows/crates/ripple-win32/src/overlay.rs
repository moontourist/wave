//! A see-through shape drawn over the desktop, such as the preview of where a dragged window
//! will land: a topmost window that clicks pass through, never takes focus and stays off the
//! taskbar, painted from a buffer of pixels with their own transparency.

use std::sync::OnceLock;

use ripple_core::geometry::Rect;
use ripple_core::window::NativeId;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GW_HWNDPREV, GWL_EXSTYLE, GetWindow,
    GetWindowLongPtrW, HWND_TOP, HWND_TOPMOST, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::window::px;
mod surface;
use surface::Surface;

/// How a shape looks: its color, and how opaque its fill and its edge are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Red, green and blue.
    pub color: (u8, u8, u8),
    /// The fill's opacity, from 0 to 1.
    pub fill: f64,
    /// The edge's opacity, from 0 to 1.
    pub edge: f64,
    /// The edge's width, in pixels.
    pub edge_width: f64,
    /// The corners' radius, in pixels.
    pub radius: f64,
}

/// A fraction from 0 to 1 as a byte from 0 to 255.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..=255 first"
)]
fn byte(fraction: f64) -> u8 { (fraction * 255.0).round().clamp(0.0, 255.0) as u8 }

/// How far a point is outside a rounded rectangle `width` by `height` at the origin, negative
/// inside.
fn outside(x: f64, y: f64, width: f64, height: f64, radius: f64) -> f64 {
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    let dx = (x - width / 2.0).abs() - (width / 2.0 - radius);
    let dy = (y - height / 2.0).abs() - (height / 2.0 - radius);
    let beyond = dx.max(0.0).hypot(dy.max(0.0));
    beyond + dx.max(dy).min(0.0) - radius
}

/// How much of the pixel whose center is `distance` outside an edge is covered, from 0 to 1.
fn coverage(distance: f64) -> f64 { (0.5 - distance).clamp(0.0, 1.0) }

/// The pixels of a rounded rectangle `width` by `height` in `look`, top row first, each as
/// blue, green, red and alpha with the color premultiplied, as layered windows take them.
#[must_use]
pub fn paint(width: u32, height: u32, look: Look) -> Vec<[u8; 4]> {
    let mut pixels =
        Vec::with_capacity(usize::try_from(u64::from(width) * u64::from(height)).unwrap_or(0));
    paint_rows(width, height, look, |row| pixels.extend_from_slice(row));
    pixels
}

fn pixel(x: f64, y: f64, w: f64, h: f64, look: Look) -> [u8; 4] {
    let shape = coverage(outside(x, y, w, h, look.radius));
    let inside = coverage(outside(
        x - look.edge_width,
        y - look.edge_width,
        w - 2.0 * look.edge_width,
        h - 2.0 * look.edge_width,
        (look.radius - look.edge_width).max(0.0),
    ));
    let alpha = look.fill * inside + look.edge * (shape - inside).max(0.0);
    let channel = |value: u8| byte(f64::from(value) / 255.0 * alpha);
    let (red, green, blue) = look.color;
    [channel(blue), channel(green), channel(red), byte(alpha)]
}

/// Keep a single scanline. Between the rounded corners both horizontal and vertical runs
/// have constant coverage, including the transparent interior of a focus ring.
fn paint_rows(width: u32, height: u32, look: Look, mut emit: impl FnMut(&[[u8; 4]])) {
    let (w, h) = (f64::from(width), f64::from(height));
    let guard = look.radius.max(look.edge_width) + 1.0;
    let mut line = Vec::with_capacity(usize::try_from(width).unwrap_or_default());
    for row in 0..height {
        let y = f64::from(row) + 0.5;
        if y - 1.0 <= guard || y >= h - guard || row == 0 {
            line.clear();
            let mut middle = None;
            for column in 0..width {
                let x = f64::from(column) + 0.5;
                let rgba = if x > guard && x < w - guard {
                    *middle.get_or_insert_with(|| pixel(x, y, w, h, look))
                } else {
                    pixel(x, y, w, h, look)
                };
                line.push(rgba);
            }
        }
        emit(&line);
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: passes Windows' own arguments on unchanged.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Registers the overlay's window class once.
fn class() -> bool {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    *REGISTERED.get_or_init(|| {
        // SAFETY: takes no pointers; a null name is this program's own module.
        let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
            return false;
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: module.into(),
            lpszClassName: w!("ripple overlay"),
            ..WNDCLASSW::default()
        };
        // SAFETY: the class names a static string and a plain function.
        let atom = unsafe { RegisterClassW(&raw const class) };
        atom != 0
    })
}

/// A shape over the desktop, hidden until shown, for as long as this lives. Make it on the
/// thread that runs [`crate::events::run`], which keeps its window responsive.
#[derive(Debug)]
pub struct Overlay {
    window: HWND,
    surface: Option<Surface>,
    /// What's showing (frame, look, and constant alpha byte), to skip repainting the same thing.
    showing: Option<(Rect, Look, u8)>,
}

impl Overlay {
    /// A new topmost overlay, hidden (used for drag-drop previews). `None` if Windows won't make
    /// its window.
    #[must_use]
    pub fn new() -> Option<Self> { Self::create(true) }

    /// A new non-topmost overlay, hidden (used for per-window focus outlines anchored in normal
    /// Z-order so background outlines never draw over higher windows or launchers).
    #[must_use]
    pub fn new_normal() -> Option<Self> { Self::create(false) }

    fn create(topmost: bool) -> Option<Self> {
        if !class() {
            return None;
        }
        let mut ex_style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if topmost {
            ex_style |= WS_EX_TOPMOST;
        }
        // SAFETY: the class was registered above; the names are static strings; no parameter.
        let window = unsafe {
            CreateWindowExW(
                ex_style,
                w!("ripple overlay"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )
        }
        .ok()?;
        Some(Self {
            window,
            surface: None,
            showing: None,
        })
    }

    /// Anchors this overlay immediately above `target` in the desktop Z-order without activating
    /// either window. Prevents an unfocused or fading border from drawing on top of higher windows.
    pub fn place_above(&self, target: NativeId) {
        let Some(target_hwnd) = crate::window::hwnd(target) else {
            return;
        };
        // SAFETY: read-only window list query on a valid handle; returns Err if none sits above.
        let prev = unsafe { GetWindow(target_hwnd, GW_HWNDPREV) }.ok();
        if prev == Some(self.window) {
            return;
        }
        let insert_after = match prev {
            Some(above) if !above.is_invalid() => above,
            _ => {
                // SAFETY: read-only extended style query on `target_hwnd`.
                let ex = unsafe { GetWindowLongPtrW(target_hwnd, GWL_EXSTYLE) };
                let is_topmost = (u32::try_from(ex).unwrap_or(0) & WS_EX_TOPMOST.0) != 0;
                if is_topmost { HWND_TOPMOST } else { HWND_TOP }
            }
        };
        // SAFETY: repositions only this overlay's Z-order without changing focus, size or bounds.
        let _ = unsafe {
            SetWindowPos(
                self.window,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
            )
        };
    }

    /// Shows a rounded rectangle in `look` filling `frame`, in physical pixels. The same shape
    /// somewhere else only moves, without painting it again.
    pub fn show(&mut self, frame: Rect, look: Look) { self.show_with_opacity(frame, look, 1.0); }

    /// Shows a rounded rectangle in `look` filling `frame`, scaled by overall `opacity` (`0.0` to
    /// `1.0`). Changing only position or opacity reuses DWM's retained pixels with zero bitmap
    /// reallocation or upload.
    pub fn show_with_opacity(&mut self, frame: Rect, look: Look, opacity: f64) {
        let alpha = byte(opacity);
        if alpha == 0 {
            self.hide();
            return;
        }
        if self.showing == Some((frame, look, alpha)) {
            return;
        }
        let (Ok(width), Ok(height)) = (
            u32::try_from(px(frame.size.width)),
            u32::try_from(px(frame.size.height)),
        ) else {
            self.hide();
            return;
        };
        if width == 0 || height == 0 {
            self.hide();
            return;
        }
        let at = POINT {
            x: px(frame.origin.x),
            y: px(frame.origin.y),
        };
        let reused = self.showing.is_some_and(|(shown, style, prev_alpha)| {
            if style != look || shown.size != frame.size {
                return false;
            }
            if prev_alpha == alpha {
                self.move_to(at)
            } else {
                self.realpha(at, alpha)
            }
        });
        if !reused && !self.draw(at, width, height, look, alpha) {
            self.hide();
            return;
        }
        if self.showing.replace((frame, look, alpha)).is_none() {
            // SAFETY: the window is this overlay's own.
            let _ = unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
        }
    }

    fn move_to(&self, at: POINT) -> bool {
        // SAFETY: only reposition the overlay, preserving focus, size and stacking.
        unsafe {
            SetWindowPos(
                self.window,
                None,
                at.x,
                at.y,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER,
            )
        }
        .is_ok()
    }

    /// Updates only position and constant opacity on an already-uploaded layered window without
    /// reallocating or re-uploading the DIB surface.
    fn realpha(&self, at: POINT, alpha: u8) -> bool {
        let blend = BLENDFUNCTION {
            BlendOp: u8::try_from(AC_SRC_OVER).unwrap_or(0),
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: u8::try_from(AC_SRC_ALPHA).unwrap_or(1),
        };
        // SAFETY: passing `hdcSrc = None` updates only position and constant alpha on the
        // existing layered window image; `at` and `blend` stay live for the synchronous call.
        unsafe {
            UpdateLayeredWindow(
                self.window,
                None,
                Some(&raw const at),
                None,
                None,
                None,
                COLORREF(0),
                Some(&raw const blend),
                ULW_ALPHA,
            )
        }
        .is_ok()
    }

    fn draw(&mut self, at: POINT, width: u32, height: u32, look: Look, alpha: u8) -> bool {
        let (Ok(w), Ok(h)) = (i32::try_from(width), i32::try_from(height)) else {
            return false;
        };
        if !self.surface.as_ref().is_some_and(|s| s.fits(width, height)) {
            self.surface = None;
            self.surface = Surface::new(width, height);
        }
        let Some(dc) = self.surface.as_mut().and_then(|s| s.render(width, height, look)) else {
            return false;
        };
        let blend = BLENDFUNCTION {
            BlendOp: u8::try_from(AC_SRC_OVER).unwrap_or(0),
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: u8::try_from(AC_SRC_ALPHA).unwrap_or(1),
        };
        let size = SIZE { cx: w, cy: h };
        let source = POINT::default();
        // SAFETY: only the painted rectangle is submitted, within the selected bitmap.
        // All arguments and the surface remain live through this synchronous call.
        unsafe {
            UpdateLayeredWindow(
                self.window,
                None,
                Some(&raw const at),
                Some(&raw const size),
                Some(dc),
                Some(&raw const source),
                COLORREF(0),
                Some(&raw const blend),
                ULW_ALPHA,
            )
        }
        .is_ok()
    }

    /// Release the drawing bitmap when motion settles. Windows retains the visible image.
    pub fn release_pixels(&mut self) { self.surface = None; }

    /// Hides the shape.
    pub fn hide(&mut self) {
        self.release_pixels();
        if self.showing.take().is_some() {
            // SAFETY: the window is this overlay's own.
            let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: the window is this overlay's own and is destroyed once.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: Look = Look {
        color: (255, 0, 0),
        fill: 0.2,
        edge: 1.0,
        edge_width: 2.0,
        radius: 8.0,
    };

    fn at(pixels: &[[u8; 4]], width: u32, x: u32, y: u32) -> [u8; 4] {
        pixels[usize::try_from(y * width + x).unwrap()]
    }

    #[test]
    fn the_edge_is_solid_the_middle_faint_and_the_corners_clear() {
        let pixels = paint(40, 30, LOOK);
        assert_eq!(pixels.len(), 40 * 30);
        assert_eq!(at(&pixels, 40, 20, 0), [0, 0, 255, 255], "top edge");
        assert_eq!(at(&pixels, 40, 20, 15), [0, 0, 51, 51], "middle, premultiplied");
        assert_eq!(at(&pixels, 40, 0, 0), [0, 0, 0, 0], "rounded corner");
        assert_eq!(at(&pixels, 40, 39, 15), [0, 0, 255, 255], "right edge");
    }

    #[test]
    fn streamed_scanlines_match_per_pixel_coverage() {
        for (w, h) in [(1, 1), (3, 20), (61, 5), (32, 33), (321, 152)] {
            for look in [
                LOOK,
                Look {
                    fill: 0.,
                    radius: 12.5,
                    edge_width: 3.5,
                    ..LOOK
                },
                Look {
                    fill: 0.35,
                    radius: 1.,
                    edge_width: 5.,
                    ..LOOK
                },
            ] {
                let pixels = paint(w, h, look);
                for y in 0..h {
                    for x in 0..w {
                        assert_eq!(
                            at(&pixels, w, x, y),
                            pixel(
                                f64::from(x) + 0.5,
                                f64::from(y) + 0.5,
                                f64::from(w),
                                f64::from(h),
                                look
                            ),
                            "pixel {x},{y} in {w}x{h}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn straight_rows_repeat_without_losing_bottom_corners() {
        let hollow = Look { fill: 0., ..LOOK };
        let pixels = paint(64, 120, hollow);
        assert_eq!(pixels.len(), 64 * 120);
        for y in 12..108 {
            assert_eq!(at(&pixels, 64, 0, y), [0, 0, 255, 255]);
            assert_eq!(at(&pixels, 64, 22, y), [0; 4]);
            assert_eq!(at(&pixels, 64, 63, y), [0, 0, 255, 255]);
        }
        for x in 0..64 {
            assert_eq!(at(&pixels, 64, x, 0), at(&pixels, 64, x, 119));
        }
    }

    #[test]
    fn moves_fades_and_resizes_preserve_the_visible_rectangle_and_release_on_hide() {
        use ripple_core::geometry::{Point, Size};
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

        let mut overlay = Overlay::new().unwrap();
        for (x, w, h, opacity) in [
            (30, 150, 80, 1.),
            (50, 150, 80, 1.),
            (50, 150, 80, 0.4),
            (40, 220, 110, 1.),
            (60, 260, 140, 1.),
            (70, 100, 80, 0.7),
        ] {
            let frame = Rect::new(
                Point::new(f64::from(x), 20.),
                Size::new(f64::from(w), f64::from(h)),
            );
            overlay.show_with_opacity(frame, LOOK, opacity);
            assert_eq!(overlay.showing, Some((frame, LOOK, byte(opacity))));
            let mut bounds = RECT::default();
            // SAFETY: the overlay is live and bounds is a valid output pointer.
            unsafe { GetWindowRect(overlay.window, &raw mut bounds) }.unwrap();
            assert_eq!(
                (bounds.left, bounds.top, bounds.right, bounds.bottom),
                (x, 20, x + w, 20 + h)
            );
        }
        overlay.show_with_opacity(Rect::ZERO, LOOK, 0.);
        assert!(overlay.surface.is_none());
        assert!(overlay.showing.is_none());
    }

    #[test]
    #[ignore = "runs a visible resize benchmark on an isolated test desktop"]
    fn benchmark_outline_resize() {
        use std::time::Instant;

        use ripple_core::geometry::{Point, Size};

        let mut overlay = Overlay::new().unwrap();
        let look = Look {
            fill: 0.,
            edge_width: 4.,
            radius: 14.,
            ..LOOK
        };
        let mut samples = Vec::with_capacity(240);
        // Grow and shrink across allocation boundaries at two common tile sizes.
        for width in [1280, 2560] {
            samples.clear();
            for n in 0_i32..260 {
                let delta = (n % 40 - 20).abs();
                let size = Size::new(f64::from(width - 9 * delta), f64::from(1400 - 3 * delta));
                let frame = Rect::new(Point::new(4., 4.), size);
                let start = Instant::now();
                overlay.show(frame, look);
                let elapsed = start.elapsed().as_micros();
                assert_eq!(overlay.showing, Some((frame, look, 255)));
                if n >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_unstable();
            report_samples(width, &samples);
        }
        overlay.hide();
        let before = gdi_objects();
        for n in 0..32 {
            overlay.show(
                Rect::new(Point::ZERO, Size::new(256. + f64::from(n), 192.)),
                look,
            );
            assert!(overlay.surface.is_some());
            overlay.hide();
        }
        assert_eq!(gdi_objects(), before, "GDI resource count after hide");
    }

    fn gdi_objects() -> u32 {
        use windows::Win32::System::Threading::{
            GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources,
        };
        // SAFETY: returns the current process pseudo-handle.
        let process = unsafe { GetCurrentProcess() };
        // SAFETY: read-only query on the current process.
        unsafe { GetGuiResources(process, GR_GDIOBJECTS) }
    }

    #[expect(clippy::print_stdout, reason = "manual release benchmark output")]
    fn report_samples(width: i32, samples: &[u128]) {
        println!(
            "width={width} n={} p50={}us p95={}us max={}us",
            samples.len(),
            samples[119],
            samples[227],
            samples[239]
        );
    }

    #[test]
    fn an_overlay_shows_and_hides_without_taking_focus() {
        let mut overlay = Overlay::new().unwrap();
        let frame = Rect::new(
            ripple_core::geometry::Point::new(10.0, 10.0),
            ripple_core::geometry::Size::new(120.0, 80.0),
        );
        overlay.show(frame, LOOK);
        assert!(overlay.showing.is_some());
        overlay.release_pixels();
        assert!(overlay.surface.is_none());
        assert!(overlay.showing.is_some());
        // Opacity-only fade reuses DWM's retained layered surface with zero DIB reallocation.
        overlay.show_with_opacity(frame, LOOK, 0.5);
        assert!(overlay.surface.is_none());
        assert_eq!(overlay.showing, Some((frame, LOOK, 128)));
        // Changing size allocates a new surface and redraws cleanly.
        let resized = Rect::new(
            ripple_core::geometry::Point::new(10.0, 10.0),
            ripple_core::geometry::Size::new(140.0, 90.0),
        );
        overlay.show_with_opacity(resized, LOOK, 0.5);
        assert!(overlay.surface.is_some());
        assert_eq!(overlay.showing, Some((resized, LOOK, 128)));
        // Other tests open windows at the same time, so focus may move; never to the overlay.
        let own = crate::window::native_id(overlay.window);
        assert!(own.is_some());
        assert_ne!(crate::window::foreground(), own);
        overlay.hide();
        assert!(overlay.showing.is_none());
    }
}
