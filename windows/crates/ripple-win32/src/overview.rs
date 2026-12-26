//! The overview's window: every workspace of a display as a panel, with live pictures of its
//! windows that Windows' compositor keeps current, over a plain background. It takes focus
//! while open, so arrow keys, Enter and Escape reach it; what it hears goes to the event loop.

use std::cell::RefCell;
use std::sync::OnceLock;

use ripple_core::geometry::Rect;
use ripple_core::overview::Step;
use ripple_core::window::NativeId;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FW_NORMAL, FillRect, FrameRect,
    HDC, HGDIOBJ, InvalidateRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SW_SHOW, ShowWindow,
    WA_INACTIVE, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_SYSKEYUP, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BOOL, w};

use crate::events::{Event, push};
use crate::theme::{self, colorref};
use crate::window::px;

/// What the overview heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// An arrow key or Tab moved the selection.
    Step(Step),
    /// Enter or Space: go to what's selected.
    Choose,
    /// Escape or a right click: close, going nowhere.
    Dismiss,
    /// The left button went down, at this point on the screen in pixels.
    Press(i32, i32),
    /// The pointer moved with the left button down.
    Drag(i32, i32),
    /// The left button came up.
    Release(i32, i32),
    /// Another window took focus.
    Lost,
    /// All modifier keys were released while the overview had focus.
    ModifiersReleased,
}

/// A window in the overview.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    /// Where it's drawn, on the screen in pixels.
    pub frame: Rect,
    /// The window it shows.
    pub source: NativeId,
    /// Its title, shown when there's no picture.
    pub title: String,
}

/// A workspace in the overview.
#[derive(Clone, Debug, PartialEq)]
pub struct Panel {
    /// Where it's drawn, on the screen in pixels.
    pub frame: Rect,
    /// Its name, drawn above it.
    pub label: String,
    /// Whether it's the workspace showing.
    pub active: bool,
    /// Its windows, front first.
    pub shots: Vec<Shot>,
}

/// Everything the overview draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    /// The workspaces.
    pub panels: Vec<Panel>,
    /// What's selected, on the screen in pixels.
    pub selected: Option<Rect>,
    /// Whether windows show live pictures, or just their titles.
    pub previews: bool,
    /// Pixels to the point on the display it covers.
    pub scale: f64,
}

thread_local! {
    /// What the open overview draws, with its corner on the screen. One opens at a time.
    static SHOWN: RefCell<Option<(Picture, (i32, i32))>> = const { RefCell::new(None) };
}

/// `frame`, on the screen, in the coordinates of a window whose corner is at `origin`.
fn client(frame: Rect, (x, y): (i32, i32)) -> RECT {
    RECT {
        left: px(frame.origin.x) - x,
        top: px(frame.origin.y) - y,
        right: px(frame.origin.x + frame.size.width) - x,
        bottom: px(frame.origin.y + frame.size.height) - y,
    }
}

/// `rect` grown by `by` on every side.
const fn grown(rect: RECT, by: i32) -> RECT {
    RECT {
        left: rect.left - by,
        top: rect.top - by,
        right: rect.right + by,
        bottom: rect.bottom + by,
    }
}

/// Fills `rect` with `color`.
fn fill(dc: HDC, rect: RECT, color: (u8, u8, u8)) {
    // SAFETY: takes no pointers.
    let brush = unsafe { CreateSolidBrush(colorref(color)) };
    // SAFETY: the rect outlives the call; the brush was made above.
    let _ = unsafe { FillRect(dc, &raw const rect, brush) };
    // SAFETY: the brush was made above and is no longer selected anywhere.
    let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
}

/// Draws an edge `width` pixels wide just inside `rect`.
fn outline(dc: HDC, rect: RECT, color: (u8, u8, u8), width: i32) {
    // SAFETY: takes no pointers.
    let brush = unsafe { CreateSolidBrush(colorref(color)) };
    for inset in 0..width.max(1) {
        let ring = grown(rect, -inset);
        // SAFETY: the rect outlives the call; the brush was made above.
        let _ = unsafe { FrameRect(dc, &raw const ring, brush) };
    }
    // SAFETY: the brush was made above and is no longer selected anywhere.
    let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
}

/// Writes `text` in `rect`, in `color`, cut short with an ellipsis if it doesn't fit.
fn write(dc: HDC, text: &str, rect: RECT, color: (u8, u8, u8), format: DRAW_TEXT_FORMAT) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut rect = rect;
    // SAFETY: takes no pointers.
    let _ = unsafe { SetTextColor(dc, colorref(color)) };
    // SAFETY: the text and the rect outlive the call.
    let _ = unsafe {
        DrawTextW(
            dc,
            &mut wide,
            &raw mut rect,
            format | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        )
    };
}

/// Draws `picture` into `dc`, for a window whose corner is at `origin`. The live pictures of
/// windows are the compositor's, drawn over this.
fn draw(dc: HDC, area: RECT, picture: &Picture, origin: (i32, i32)) {
    let point = |points: f64| px(points * picture.scale).max(1);
    fill(dc, area, theme::colors().bg);
    // SAFETY: takes no pointers.
    let _ = unsafe { SetBkMode(dc, TRANSPARENT) };
    // SAFETY: the face name is a static string.
    let font = unsafe {
        CreateFontW(
            -point(13.0),
            0,
            0,
            0,
            i32::try_from(FW_NORMAL.0).unwrap_or(400),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("JetBrains Mono"),
        )
    };
    // SAFETY: the font was made above.
    let previous = unsafe { SelectObject(dc, HGDIOBJ(font.0)) };
    for panel in &picture.panels {
        let rect = client(panel.frame, origin);
        let label = RECT {
            top: rect.top - point(26.0),
            bottom: rect.top - point(6.0),
            ..rect
        };
        let (text, edge) = if panel.active {
            (theme::colors().title, theme::colors().title)
        } else {
            (theme::colors().muted, theme::colors().line)
        };
        write(dc, &panel.label, label, text, DT_LEFT | DT_VCENTER);
        fill(dc, rect, theme::colors().sunken);
        outline(dc, grown(rect, 1), edge, 1);
        for shot in panel.shots.iter().rev() {
            let rect = client(shot.frame, origin);
            fill(dc, rect, theme::colors().raised);
            outline(dc, rect, theme::colors().faint, 1);
            let inside = grown(rect, -point(6.0));
            write(
                dc,
                &shot.title,
                inside,
                theme::colors().muted,
                DT_CENTER | DT_VCENTER,
            );
        }
    }
    if let Some(selected) = picture.selected {
        let width = point(2.0);
        outline(
            dc,
            grown(client(selected, origin), width + point(2.0)),
            theme::colors().third,
            width,
        );
    }
    // SAFETY: puts back the font that was selected before.
    let _ = unsafe { SelectObject(dc, previous) };
    // SAFETY: the font was made above and is no longer selected.
    let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
}

/// `MK_LBUTTON`: the left button is down, in a mouse message's `wParam`.
const BUTTON_DOWN: usize = 0x0001;

/// `input` at where the pointer is now.
fn at_pointer(input: fn(i32, i32) -> Input) -> Option<Input> {
    crate::window::cursor().map(|point| input(px(point.x), px(point.y)))
}

/// The input a key press means, if any.
fn key_input(key: VIRTUAL_KEY) -> Option<Input> {
    Some(match key {
        VK_UP => Input::Step(Step::Up),
        VK_DOWN => Input::Step(Step::Down),
        VK_LEFT => Input::Step(Step::Left),
        VK_RIGHT | VK_TAB => Input::Step(Step::Right),
        VK_RETURN | VK_SPACE => Input::Choose,
        VK_ESCAPE => Input::Dismiss,
        _ => return None,
    })
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let input = match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: `paint` is a valid out pointer; this is the window's own WM_PAINT.
            let dc = unsafe { BeginPaint(window, &raw mut paint) };
            let mut area = RECT::default();
            // SAFETY: `area` is a valid out pointer.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetClientRect(window, &raw mut area)
            };
            SHOWN.with_borrow(|shown| {
                if let Some((picture, origin)) = shown {
                    draw(dc, area, picture, *origin);
                }
            });
            // SAFETY: ends the paint begun above.
            let _ = unsafe { EndPaint(window, &raw const paint) };
            return LRESULT(0);
        }
        // Painting covers everything, so erasing first would only flicker.
        WM_ERASEBKGND => return LRESULT(1),
        WM_KEYDOWN => u16::try_from(wparam.0).ok().map(VIRTUAL_KEY).and_then(key_input),
        WM_KEYUP | WM_SYSKEYUP => {
            (!crate::hyper::any_modifier_held()).then_some(Input::ModifiersReleased)
        }
        WM_LBUTTONDOWN => {
            // SAFETY: the window is this overview's own, on this thread.
            let _ = unsafe { SetCapture(window) };
            at_pointer(Input::Press)
        }
        WM_MOUSEMOVE if wparam.0 & BUTTON_DOWN != 0 => at_pointer(Input::Drag),
        WM_LBUTTONUP => {
            // SAFETY: takes no arguments.
            let _ = unsafe { ReleaseCapture() };
            at_pointer(Input::Release)
        }
        WM_RBUTTONDOWN => Some(Input::Dismiss),
        WM_ACTIVATE if u32::try_from(wparam.0 & 0xffff) == Ok(WA_INACTIVE) => Some(Input::Lost),
        _ => None,
    };
    if let Some(input) = input {
        push(Event::Overview(input));
        return LRESULT(0);
    }
    // SAFETY: passes Windows' own arguments on unchanged.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Registers the overview's window class once.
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
            lpszClassName: w!("ripple overview"),
            ..WNDCLASSW::default()
        };
        // SAFETY: the class names a static string and a plain function.
        let atom = unsafe { RegisterClassW(&raw const class) };
        atom != 0
    })
}

/// The overview, open over a display for as long as this lives. Make it on the thread that
/// runs [`crate::events::run`], which gets its input.
#[derive(Debug)]
pub struct OverviewWindow {
    window: HWND,
    /// Its corner on the screen.
    origin: (i32, i32),
    /// The live pictures of windows, as the compositor numbers them.
    thumbnails: Vec<(NativeId, isize)>,
}

impl OverviewWindow {
    /// Repaint the existing picture without replacing thumbnails or taking focus.
    pub fn repaint(&self) {
        // SAFETY: this overview owns its live window.
        let _ = unsafe { InvalidateRect(Some(self.window), None, false) };
    }

    /// Opens the overview over `area` of the screen, in pixels, empty, and gives it focus.
    /// `None` if Windows won't make its window.
    #[must_use]
    pub fn open(area: Rect) -> Option<Self> {
        if !class() {
            return None;
        }
        let origin = (px(area.origin.x), px(area.origin.y));
        let (width, height) = (px(area.size.width), px(area.size.height));
        // SAFETY: the class was registered above; the names are static strings; no parameter.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("ripple overview"),
                w!("ripple overview"),
                WS_POPUP,
                origin.0,
                origin.1,
                width,
                height,
                None,
                None,
                None,
                None,
            )
        }
        .ok()?;
        // SAFETY: the window was made above.
        let _ = unsafe { ShowWindow(window, SW_SHOW) };
        if let Some(own) = crate::window::native_id(window) {
            crate::window::focus(own);
        }
        Some(Self {
            window,
            origin,
            thumbnails: Vec::new(),
        })
    }

    /// Draws `picture`, unless it's what shows already.
    pub fn draw(&mut self, picture: Picture) {
        let same = SHOWN.with_borrow(|shown| {
            shown
                .as_ref()
                .is_some_and(|(shown, origin)| *shown == picture && *origin == self.origin)
        });
        if same {
            return;
        }
        let shots = picture.panels.iter().flat_map(|panel| panel.shots.iter().rev());
        // Preserve registration order (and therefore stacking) through camera movement.
        let reuse = picture.previews
            && shots
                .clone()
                .map(|shot| shot.source)
                .eq(self.thumbnails.iter().map(|(source, _)| *source));
        if !reuse {
            self.release();
            if picture.previews {
                for shot in shots.clone() {
                    if let Some(handle) = self.register(shot.source) {
                        self.thumbnails.push((shot.source, handle));
                    }
                }
            }
        }
        if picture.previews {
            let origin = self.origin;
            let mut remaining = shots;
            self.thumbnails.retain(|&(source, handle)| {
                let updated = remaining
                    .find(|shot| shot.source == source)
                    .is_some_and(|shot| Self::update(handle, shot, origin));
                if !updated {
                    // SAFETY: this registration is removed from the owner exactly once.
                    let _ = unsafe { DwmUnregisterThumbnail(handle) };
                }
                updated
            });
        }
        SHOWN.set(Some((picture, self.origin)));
        // SAFETY: the window is this overview's own.
        let _ = unsafe { InvalidateRect(Some(self.window), None, false) };
    }

    fn register(&self, native: NativeId) -> Option<isize> {
        let source = crate::window::hwnd(native)?;
        // SAFETY: the compositor validates both top-level handles.
        unsafe { DwmRegisterThumbnail(self.window, source) }.ok()
    }

    fn update(thumbnail: isize, shot: &Shot, origin: (i32, i32)) -> bool {
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            rcDestination: client(shot.frame, origin),
            opacity: 255,
            fVisible: BOOL::from(true),
            ..DWM_THUMBNAIL_PROPERTIES::default()
        };
        // SAFETY: the thumbnail was registered above; the properties outlive the call.
        let shown = unsafe { DwmUpdateThumbnailProperties(thumbnail, &raw const properties) };
        shown.is_ok()
    }

    /// Lets go of the live pictures.
    fn release(&mut self) {
        for (_, thumbnail) in self.thumbnails.drain(..) {
            // SAFETY: each thumbnail was registered by this overview and is released once.
            let _ = unsafe { DwmUnregisterThumbnail(thumbnail) };
        }
    }
}

impl Drop for OverviewWindow {
    fn drop(&mut self) {
        self.release();
        SHOWN.set(None);
        // SAFETY: the window was made by this overview and is destroyed once.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

#[cfg(test)]
mod tests {
    use ripple_core::geometry::{Point, Size};
    use windows::Win32::Foundation::COLORREF;

    use super::*;

    #[test]
    fn keys_move_choose_and_dismiss() {
        assert_eq!(key_input(VK_UP), Some(Input::Step(Step::Up)));
        assert_eq!(key_input(VK_TAB), Some(Input::Step(Step::Right)));
        assert_eq!(key_input(VK_RETURN), Some(Input::Choose));
        assert_eq!(key_input(VK_ESCAPE), Some(Input::Dismiss));
        assert_eq!(key_input(VIRTUAL_KEY(0x41)), None, "A does nothing");
    }

    #[test]
    fn screen_frames_become_the_windows_own_coordinates() {
        let frame = Rect::new(Point::new(110.0, 220.0), Size::new(50.0, 40.0));
        let rect = client(frame, (100, 200));
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (10, 20, 60, 60));
        assert_eq!(colorref((0x12, 0x34, 0x56)), COLORREF(0x0056_3412));
    }
}
