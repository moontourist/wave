//! Native Win32/GDI settings window in the Poimandres family look (`brand/theme.rs`).
//!
//! Runs in a short-lived `ripple --settings` process so the tiling daemon carries zero UI memory
//! when settings are closed. Every color comes from [`crate::theme`].

use std::cell::RefCell;

use ripple_core::settings_ui::{
    RowControl, SectionId, SettingRow, SettingsModel, StatusKind, format_number,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FillRect, FrameRect, GetTextExtentPoint32W, HDC, HGDIOBJ,
    IntersectClipRect, InvalidateRect, PAINTSTRUCT, SRCCOPY, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F5, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOW,
    SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_CHAR,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEWHEEL,
    WM_PAINT, WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
    WS_OVERLAPPED, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{BOOL, w};

use crate::theme::{self, colorref, mono_font};

/// Layout constants (in pixels at 100% scale).
const HEADER_H: i32 = 44;
const STATUS_H: i32 = 34;
const SIDEBAR_W: i32 = 172;
const ROW_H: i32 = 34;
const GROUP_HEADER_H: i32 = 28;
const GROUP_PAD: i32 = 10;
const PANE_PAD: i32 = 16;

/// Actions the settings window delegates to its caller (save and reload).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAction {
    /// Save edits to disk / running daemon.
    Save,
    /// Reload settings from disk / running daemon.
    Reload,
}

/// Interactive hit target recorded during each paint pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Save,
    Reload,
    Section(SectionId),
    Row(usize),
    Toggle(usize),
    Choice(usize, usize),
    Step(usize, isize),
}

struct HitBox {
    rect: RECT,
    target: Target,
}

type ActionCallback = Box<dyn FnMut(&mut SettingsModel, WindowAction)>;

struct WindowState {
    model: SettingsModel,
    on_action: ActionCallback,
    dpi: u32,
    scroll: i32,
    content_height: i32,
    hits: Vec<HitBox>,
}

/// Scales 96-DPI logical pixels to `dpi`.
fn sc(px: i32, dpi: u32) -> i32 {
    let dpi = i32::try_from(dpi).unwrap_or(96).max(96);
    (px * dpi + 48) / 96
}

thread_local! {
    static STATE: RefCell<Option<WindowState>> = const { RefCell::new(None) };
}

/// Opens the settings window and runs its message loop until closed.
pub fn run(
    model: SettingsModel,
    on_action: impl FnMut(&mut SettingsModel, WindowAction) + 'static,
) -> bool {
    // SAFETY: null requests this executable's own module handle.
    let instance = unsafe { GetModuleHandleW(None) };
    let Ok(instance) = instance else {
        return false;
    };
    // SAFETY: predefined cursor id.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    let class_name = w!("ripple.settings");
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        hInstance: instance.into(),
        hCursor: cursor,
        lpszClassName: class_name,
        ..WNDCLASSW::default()
    };
    // SAFETY: `class` has a static name; registering twice fails harmlessly.
    let _ = unsafe { RegisterClassW(&raw const class) };

    STATE.set(Some(WindowState {
        model,
        on_action: Box::new(on_action),
        dpi: 96,
        scroll: 0,
        content_height: 0,
        hits: Vec::new(),
    }));

    let style = WS_OVERLAPPED
        | WS_CAPTION
        | WS_SYSMENU
        | WS_THICKFRAME
        | WS_MINIMIZEBOX
        | WS_MAXIMIZEBOX
        | WS_CLIPCHILDREN;
    let is_fjord = std::env::current_exe()
        .is_ok_and(|path| path.file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case("fjord")));
    let title = if is_fjord {
        w!("[f] fjord settings")
    } else {
        w!("[w] wave settings")
    };
    // SAFETY: class is registered and all strings are static.
    let hwnd = unsafe {
        CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            class_name,
            title,
            style,
            140,
            100,
            920,
            640,
            None,
            None,
            Some(instance.into()),
            None,
        )
    };
    let Ok(hwnd) = hwnd else {
        STATE.set(None);
        return false;
    };

    let target = hwnd.0.addr();
    let changes = theme::Updates::start(move || {
        let hwnd = HWND(std::ptr::with_exposed_provenance_mut(target));
        // SAFETY: posts a wake with no pointers to our settings window.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0)) };
    });
    apply_chrome(hwnd);

    // Sync to the monitor's actual DPI and scale the initial window size.
    // SAFETY: `hwnd` is our newly created window.
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    STATE.with_borrow_mut(|slot| {
        if let Some(state) = slot {
            state.dpi = dpi;
        }
    });
    if dpi != 96 {
        // SAFETY: resizes our own window to match its monitor's DPI.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                sc(140, dpi),
                sc(100, dpi),
                sc(920, dpi),
                sc(640, dpi),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }

    // SAFETY: shows our newly created window.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };

    let mut msg = MSG::default();
    loop {
        // SAFETY: standard thread message pump until `WM_QUIT`.
        let status = unsafe { GetMessageW(&raw mut msg, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        if msg.message == WM_APP && msg.hwnd == hwnd {
            if changes.as_ref().is_some_and(theme::refresh) {
                apply_chrome(hwnd);
                invalidate(hwnd);
            }
            continue;
        }
        // SAFETY: translates virtual-key messages into character messages for text fields.
        let _ = unsafe { TranslateMessage(&raw const msg) };
        // SAFETY: dispatches the message to our window procedure.
        let _ = unsafe { DispatchMessageW(&raw const msg) };
    }

    STATE.set(None);
    true
}

/// Applies the current palette to the title bar and frame on Windows 11.
fn apply_chrome(hwnd: HWND) {
    let (r, g, b) = theme::colors().bg;
    let dark = BOOL(i32::from(
        299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000,
    ));
    // SAFETY: `dark` is a valid `BOOL` for `DWMWA_USE_IMMERSIVE_DARK_MODE`.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            u32::try_from(size_of::<BOOL>()).unwrap_or(0),
        )
    };
    let caption = colorref(theme::colors().sunken);
    // SAFETY: `caption` is a valid `COLORREF` for `DWMWA_CAPTION_COLOR`.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const caption).cast(),
            u32::try_from(size_of::<windows::Win32::Foundation::COLORREF>()).unwrap_or(0),
        )
    };
    let text = colorref(theme::colors().text);
    // SAFETY: `text` is a valid `COLORREF` for `DWMWA_TEXT_COLOR`.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            (&raw const text).cast(),
            u32::try_from(size_of::<windows::Win32::Foundation::COLORREF>()).unwrap_or(0),
        )
    };
    let border = colorref(theme::colors().line);
    // SAFETY: `border` is a valid `COLORREF` for `DWMWA_BORDER_COLOR`.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border).cast(),
            u32::try_from(size_of::<windows::Win32::Foundation::COLORREF>()).unwrap_or(0),
        )
    };
}

/// Returns whether a modifier key (such as Ctrl or Shift) is currently down.
fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: takes a plain virtual-key code.
    let state = unsafe { GetKeyState(i32::from(vk.0)) };
    (state.cast_unsigned() & 0x8000) != 0
}

/// Unpacks signed x/y coordinates from a mouse `LPARAM`.
fn mouse_point(lparam: LPARAM) -> POINT {
    let raw = u32::try_from(lparam.0 & 0xffff_ffff).unwrap_or(0);
    let x = i16::from_ne_bytes([
        u8::try_from(raw & 0xff).unwrap_or(0),
        u8::try_from((raw >> 8) & 0xff).unwrap_or(0),
    ]);
    let y = i16::from_ne_bytes([
        u8::try_from((raw >> 16) & 0xff).unwrap_or(0),
        u8::try_from((raw >> 24) & 0xff).unwrap_or(0),
    ]);
    POINT {
        x: i32::from(x),
        y: i32::from(y),
    }
}

/// Extracts the wheel delta from `WM_MOUSEWHEEL`'s `WPARAM`.
fn wheel_delta(wparam: WPARAM) -> i32 {
    let hi = (wparam.0 >> 16) & 0xffff;
    let delta = i16::from_ne_bytes([
        u8::try_from(hi & 0xff).unwrap_or(0),
        u8::try_from((hi >> 8) & 0xff).unwrap_or(0),
    ]);
    i32::from(delta)
}

fn contains(rect: RECT, pt: POINT) -> bool {
    pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
}

fn invalidate(hwnd: HWND) {
    // SAFETY: requests a repaint of our own window without erasing background.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

unsafe extern "system" fn on_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let handled = std::panic::catch_unwind(|| handle_message(hwnd, message, wparam, lparam));
    match handled {
        Ok(Some(result)) => result,
        Ok(None) => {
            // SAFETY: forwards unhandled messages to Windows unchanged.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        Err(_) => {
            tracing::error!(message, "panic inside settings window procedure");
            LRESULT(0)
        }
    }
}

fn handle_message(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    match message {
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_PAINT => {
            paint_window(hwnd);
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            on_click(hwnd, mouse_point(lparam));
            Some(LRESULT(0))
        }
        WM_MOUSEWHEEL => {
            let delta = wheel_delta(wparam);
            on_scroll(hwnd, -delta / 2);
            Some(LRESULT(0))
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(u16::try_from(wparam.0 & 0xffff).unwrap_or(0));
            on_key_down(hwnd, vk);
            Some(LRESULT(0))
        }
        WM_CHAR => {
            if let Ok(code) = u32::try_from(wparam.0)
                && let Some(ch) = char::from_u32(code)
                && !is_key_down(VK_CONTROL)
                && !ch.is_control()
            {
                STATE.with_borrow_mut(|slot| {
                    if let Some(state) = slot {
                        state.model.edit_text_char(ch);
                    }
                });
                invalidate(hwnd);
            }
            Some(LRESULT(0))
        }
        WM_DPICHANGED => {
            let next_dpi = u32::try_from(wparam.0 & 0xffff).unwrap_or(96).max(96);
            STATE.with_borrow_mut(|slot| {
                if let Some(state) = slot {
                    state.dpi = next_dpi;
                }
            });
            if let Ok(address) = usize::try_from(lparam.0)
                && let Some(suggested) =
                    // SAFETY: Windows passes a valid suggested `RECT` pointer in `lparam` for
                    // `WM_DPICHANGED`.
                    unsafe { std::ptr::with_exposed_provenance::<RECT>(address).as_ref() }
            {
                // SAFETY: moves and resizes our own window to Windows' DPI-adjusted rectangle.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            invalidate(hwnd);
            Some(LRESULT(0))
        }
        WM_CLOSE => {
            // SAFETY: destroys our own settings window.
            let _ = unsafe { DestroyWindow(hwnd) };
            Some(LRESULT(0))
        }
        WM_DESTROY => {
            // SAFETY: ends the settings window message loop.
            unsafe { PostQuitMessage(0) };
            Some(LRESULT(0))
        }
        _ => None,
    }
}

fn on_click(hwnd: HWND, pt: POINT) {
    STATE.with_borrow_mut(|slot| {
        let Some(state) = slot else {
            return;
        };
        // Search in reverse so inner controls (toggle, choice, +/-) beat their enclosing row.
        let target =
            state.hits.iter().rev().find(|hit| contains(hit.rect, pt)).map(|hit| hit.target);
        let Some(target) = target else {
            return;
        };
        match target {
            Target::Save => (state.on_action)(&mut state.model, WindowAction::Save),
            Target::Reload => (state.on_action)(&mut state.model, WindowAction::Reload),
            Target::Section(section) => {
                state.model.select_section(section);
                state.scroll = 0;
            }
            Target::Row(index) => state.model.focus_row(index),
            Target::Toggle(index) => state.model.activate_row(index),
            Target::Choice(index, choice) => state.model.set_choice(index, choice),
            Target::Step(index, delta) => {
                state.model.step_row(index, delta, is_key_down(VK_SHIFT));
            }
        }
    });
    invalidate(hwnd);
}

fn on_scroll(hwnd: HWND, delta: i32) {
    let mut client = RECT::default();
    // SAFETY: `client` is a valid out pointer for our own window.
    let _ = unsafe { GetClientRect(hwnd, &raw mut client) };
    STATE.with_borrow_mut(|slot| {
        let Some(state) = slot else {
            return;
        };
        let viewport = (client.bottom - sc(HEADER_H, state.dpi) - sc(STATUS_H, state.dpi)).max(1);
        let max_scroll = (state.content_height - viewport).max(0);
        state.scroll = (state.scroll + delta).clamp(0, max_scroll);
    });
    invalidate(hwnd);
}

fn on_key_down(hwnd: HWND, vk: VIRTUAL_KEY) {
    let ctrl = is_key_down(VK_CONTROL);
    let shift = is_key_down(VK_SHIFT);
    if vk == VK_ESCAPE {
        // SAFETY: closes our own window on Escape.
        let _ = unsafe { DestroyWindow(hwnd) };
        return;
    }
    if ctrl && vk == VIRTUAL_KEY(b'S'.into()) {
        STATE.with_borrow_mut(|slot| {
            if let Some(state) = slot {
                (state.on_action)(&mut state.model, WindowAction::Save);
            }
        });
        invalidate(hwnd);
        return;
    }
    if vk == VK_F5 || (ctrl && vk == VIRTUAL_KEY(b'R'.into())) {
        STATE.with_borrow_mut(|slot| {
            if let Some(state) = slot {
                (state.on_action)(&mut state.model, WindowAction::Reload);
            }
        });
        invalidate(hwnd);
        return;
    }

    STATE.with_borrow_mut(|slot| {
        let Some(state) = slot else {
            return;
        };
        match vk {
            VK_UP => state.model.move_focus(-1),
            VK_DOWN => state.model.move_focus(1),
            VK_LEFT => {
                let row = state.model.focused_row();
                state.model.step_row(row, -1, shift);
            }
            VK_RIGHT => {
                let row = state.model.focused_row();
                state.model.step_row(row, 1, shift);
            }
            VK_SPACE | VK_RETURN => {
                let row = state.model.focused_row();
                state.model.activate_row(row);
            }
            VK_BACK => state.model.backspace_text(),
            VK_TAB => {
                let sections = SectionId::ALL;
                let current = state.model.section().index();
                let next = if shift {
                    (current + sections.len() - 1) % sections.len()
                } else {
                    (current + 1) % sections.len()
                };
                if let Some(&(section, _)) = sections.get(next) {
                    state.model.select_section(section);
                    state.scroll = 0;
                }
            }
            _ => {}
        }
    });
    invalidate(hwnd);
}

fn fill(dc: HDC, rect: RECT, color: (u8, u8, u8)) {
    // SAFETY: creates a solid brush from a plain `COLORREF`.
    let brush = unsafe { CreateSolidBrush(colorref(color)) };
    // SAFETY: `rect` outlives the call and `dc` is our paint DC.
    let _ = unsafe { FillRect(dc, &raw const rect, brush) };
    // SAFETY: `brush` was created above and is not selected anywhere.
    let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
}

fn frame(dc: HDC, rect: RECT, color: (u8, u8, u8)) {
    // SAFETY: creates a solid brush from a plain `COLORREF`.
    let brush = unsafe { CreateSolidBrush(colorref(color)) };
    // SAFETY: `rect` outlives the call and `dc` is our paint DC.
    let _ = unsafe { FrameRect(dc, &raw const rect, brush) };
    // SAFETY: `brush` was created above and is not selected anywhere.
    let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
}

fn measure_text(dc: HDC, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut size = SIZE::default();
    // SAFETY: `wide` lives for the call and `size` is a valid out pointer.
    let _ = unsafe { GetTextExtentPoint32W(dc, &wide, &raw mut size) };
    size.cx
}

fn draw_text(dc: HDC, rect: RECT, text: &str, color: (u8, u8, u8)) {
    if text.is_empty() {
        return;
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: sets foreground text color on our paint DC.
    unsafe { SetTextColor(dc, colorref(color)) };
    let mut target = rect;
    // SAFETY: `wide` and `target` live for the call.
    let _ = unsafe {
        DrawTextW(
            dc,
            &mut wide,
            &raw mut target,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        )
    };
}

/// Paints the entire settings window into an off-screen bitmap and blits it atomically.
fn paint_window(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    // SAFETY: paired with `EndPaint` below for `WM_PAINT`.
    let screen_dc = unsafe { BeginPaint(hwnd, &raw mut paint) };
    let mut client = RECT::default();
    // SAFETY: `client` is a valid out pointer.
    let _ = unsafe { GetClientRect(hwnd, &raw mut client) };
    let width = (client.right - client.left).max(1);
    let height = (client.bottom - client.top).max(1);

    // Double buffer to eliminate flicker while scrolling or resizing.
    // SAFETY: creates a compatible memory DC for `screen_dc`.
    let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
    // SAFETY: creates a bitmap matching the window client area.
    let bitmap = unsafe { CreateCompatibleBitmap(screen_dc, width, height) };
    // SAFETY: selects our bitmap into `mem_dc`; restored before deletion.
    let old_bitmap = unsafe { SelectObject(mem_dc, HGDIOBJ(bitmap.0)) };
    // SAFETY: sets transparent text background on `mem_dc`.
    let _ = unsafe { SetBkMode(mem_dc, TRANSPARENT) };

    STATE.with_borrow_mut(|slot| {
        if let Some(state) = slot {
            draw_scene(mem_dc, width, height, state);
        }
    });

    // SAFETY: copies the finished frame onto the window DC.
    let _ = unsafe { BitBlt(screen_dc, 0, 0, width, height, Some(mem_dc), 0, 0, SRCCOPY) };
    // SAFETY: restores the original bitmap before deleting ours.
    let _ = unsafe { SelectObject(mem_dc, old_bitmap) };
    // SAFETY: deletes the bitmap created above.
    let _ = unsafe { DeleteObject(HGDIOBJ(bitmap.0)) };
    // SAFETY: deletes the memory DC created above.
    let _ = unsafe { DeleteDC(mem_dc) };
    // SAFETY: ends the `BeginPaint` started above.
    let _ = unsafe { EndPaint(hwnd, &raw const paint) };
}

fn draw_scene(dc: HDC, width: i32, height: i32, state: &mut WindowState) {
    state.hits.clear();
    let full = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    fill(dc, full, theme::colors().bg);

    let dpi = state.dpi;
    let font_regular = mono_font(sc(14, dpi), false);
    let font_bold = mono_font(sc(14, dpi), true);
    let font_small = mono_font(sc(12, dpi), false);

    // SAFETY: selects our font into `dc`; restored at the end of `draw_scene`.
    let old_font = unsafe { SelectObject(dc, HGDIOBJ(font_bold.0)) };

    draw_header(dc, width, state, font_bold, font_regular);
    draw_sidebar(dc, height, state, font_regular, font_bold);
    draw_content(dc, width, height, state, font_regular, font_bold);
    draw_status_bar(dc, width, height, state, font_small);

    // SAFETY: restores the DC's original font before deleting our fonts.
    let _ = unsafe { SelectObject(dc, old_font) };
    // SAFETY: deletes fonts created above.
    let _ = unsafe { DeleteObject(HGDIOBJ(font_regular.0)) };
    // SAFETY: deletes fonts created above.
    let _ = unsafe { DeleteObject(HGDIOBJ(font_bold.0)) };
    // SAFETY: deletes fonts created above.
    let _ = unsafe { DeleteObject(HGDIOBJ(font_small.0)) };
}

fn draw_header_button(
    dc: HDC,
    rect: RECT,
    label: &str,
    border: (u8, u8, u8),
    text_color: (u8, u8, u8),
    target: Target,
    hits: &mut Vec<HitBox>,
) {
    fill(dc, rect, theme::colors().bg);
    frame(dc, rect, border);
    draw_text(
        dc,
        RECT {
            left: rect.left + 8,
            top: rect.top,
            right: rect.right - 4,
            bottom: rect.bottom,
        },
        label,
        text_color,
    );
    hits.push(HitBox { rect, target });
}

fn is_fjord_exe() -> bool {
    std::env::current_exe()
        .is_ok_and(|path| path.file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case("fjord")))
}

fn brand_header() -> (&'static str, &'static str) {
    if is_fjord_exe() {
        ("f", " fjord")
    } else {
        ("w", " wave")
    }
}

fn draw_header(
    dc: HDC,
    width: i32,
    state: &mut WindowState,
    font_bold: windows::Win32::Graphics::Gdi::HFONT,
    font_regular: windows::Win32::Graphics::Gdi::HFONT,
) {
    let c = theme::colors();
    let dpi = state.dpi;
    let header_h = sc(HEADER_H, dpi);
    let pad = sc(16, dpi);
    let btn_pad = sc(8, dpi);
    fill(
        dc,
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: header_h,
        },
        c.sunken,
    );
    fill(
        dc,
        RECT {
            left: 0,
            top: header_h - 1,
            right: width,
            bottom: header_h,
        },
        c.line,
    );

    let (mark_letter, brand_name) = brand_header();
    // SAFETY: selects bold font for the brand header.
    let _ = unsafe { SelectObject(dc, HGDIOBJ(font_bold.0)) };
    let mut x = pad;
    for (part, color) in [
        ("[", c.title),
        (mark_letter, c.mark),
        ("]", c.title),
        (brand_name, c.title),
    ] {
        let w = measure_text(dc, part);
        draw_text(
            dc,
            RECT {
                left: x,
                top: 0,
                right: x + w + 4,
                bottom: header_h,
            },
            part,
            color,
        );
        x += w;
    }

    // SAFETY: switches to regular weight for subtitle and buttons.
    let _ = unsafe { SelectObject(dc, HGDIOBJ(font_regular.0)) };
    draw_text(
        dc,
        RECT {
            left: x + sc(12, dpi),
            top: 0,
            right: x + sc(140, dpi),
            bottom: header_h,
        },
        "settings",
        c.muted,
    );

    let reload_label = "[reload]";
    let dirty = state.model.is_dirty();
    let save_label = if dirty { "[save *]" } else { "[save]" };
    let reload_w = measure_text(dc, reload_label) + pad;
    let save_w = measure_text(dc, save_label) + pad;

    let save_rect = RECT {
        left: width - pad - save_w,
        top: btn_pad,
        right: width - pad,
        bottom: header_h - btn_pad,
    };
    let reload_rect = RECT {
        left: save_rect.left - sc(10, dpi) - reload_w,
        top: btn_pad,
        right: save_rect.left - sc(10, dpi),
        bottom: header_h - btn_pad,
    };
    draw_header_button(
        dc,
        reload_rect,
        reload_label,
        c.edge,
        c.third,
        Target::Reload,
        &mut state.hits,
    );
    draw_header_button(
        dc,
        save_rect,
        save_label,
        if dirty { c.changed } else { c.edge },
        if dirty { c.changed } else { c.title },
        Target::Save,
        &mut state.hits,
    );
}

fn draw_sidebar(
    dc: HDC,
    height: i32,
    state: &mut WindowState,
    font_regular: windows::Win32::Graphics::Gdi::HFONT,
    font_bold: windows::Win32::Graphics::Gdi::HFONT,
) {
    let dpi = state.dpi;
    let header_h = sc(HEADER_H, dpi);
    let status_h = sc(STATUS_H, dpi);
    let sidebar_w = sc(SIDEBAR_W, dpi);
    let sidebar = RECT {
        left: 0,
        top: header_h,
        right: sidebar_w,
        bottom: height - status_h,
    };
    fill(dc, sidebar, theme::colors().sunken);
    fill(
        dc,
        RECT {
            left: sidebar_w - 1,
            top: header_h,
            right: sidebar_w,
            bottom: height - status_h,
        },
        theme::colors().line,
    );

    let active = state.model.section();
    let mut y = header_h + sc(12, dpi);
    let tab_h = sc(32, dpi);
    let tab_step = sc(36, dpi);
    let inset = sc(8, dpi);
    for &(section, title) in SectionId::ALL {
        let row_rect = RECT {
            left: inset,
            top: y,
            right: sidebar_w - inset - 1,
            bottom: y + tab_h,
        };
        let is_active = section == active;
        if is_active {
            fill(dc, row_rect, theme::colors().raised);
            fill(
                dc,
                RECT {
                    left: row_rect.left,
                    top: row_rect.top,
                    right: row_rect.left + 2,
                    bottom: row_rect.bottom,
                },
                theme::colors().mark,
            );
            // SAFETY: selects bold font for the active tab.
            let _ = unsafe { SelectObject(dc, HGDIOBJ(font_bold.0)) };
        } else {
            // SAFETY: selects regular font for inactive tabs.
            let _ = unsafe { SelectObject(dc, HGDIOBJ(font_regular.0)) };
        }
        draw_text(
            dc,
            RECT {
                left: row_rect.left + sc(12, dpi),
                top: row_rect.top,
                right: row_rect.right - inset,
                bottom: row_rect.bottom,
            },
            title,
            if is_active {
                theme::colors().mark
            } else {
                theme::colors().subtle
            },
        );
        state.hits.push(HitBox {
            rect: row_rect,
            target: Target::Section(section),
        });
        y += tab_step;
    }
}

fn draw_group_chrome(
    dc: HDC,
    box_rect: RECT,
    group_header_h: i32,
    group_title: &str,
    accent: (u8, u8, u8),
    font_bold: windows::Win32::Graphics::Gdi::HFONT,
) {
    fill(dc, box_rect, theme::colors().sunken);
    frame(dc, box_rect, theme::colors().line);
    fill(
        dc,
        RECT {
            left: box_rect.left,
            top: box_rect.top,
            right: box_rect.right,
            bottom: box_rect.top + 2,
        },
        accent,
    );
    // SAFETY: selects bold font for the group box heading.
    let _ = unsafe { SelectObject(dc, HGDIOBJ(font_bold.0)) };
    draw_text(
        dc,
        RECT {
            left: box_rect.left + 12,
            top: box_rect.top + 4,
            right: box_rect.right - 12,
            bottom: box_rect.top + group_header_h,
        },
        group_title,
        accent,
    );
    fill(
        dc,
        RECT {
            left: box_rect.left + 1,
            top: box_rect.top + group_header_h,
            right: box_rect.right - 1,
            bottom: box_rect.top + group_header_h + 1,
        },
        theme::colors().faint,
    );
}

fn draw_setting_row(
    dc: HDC,
    row_rect: RECT,
    row_index: usize,
    row: &SettingRow,
    is_focused: bool,
    hits: &mut Vec<HitBox>,
) {
    if is_focused {
        fill(dc, row_rect, theme::colors().raised);
        fill(
            dc,
            RECT {
                left: row_rect.left,
                top: row_rect.top,
                right: row_rect.left + 2,
                bottom: row_rect.bottom,
            },
            theme::colors().third,
        );
    }
    let label_right = row_rect.left + ((row_rect.right - row_rect.left) * 48 / 100);
    let title_color = if !row.enabled {
        theme::colors().muted
    } else if is_focused {
        theme::colors().text
    } else {
        theme::colors().subtle
    };
    draw_text(
        dc,
        RECT {
            left: row_rect.left + 12,
            top: row_rect.top,
            right: label_right,
            bottom: row_rect.bottom,
        },
        &row.title,
        title_color,
    );
    hits.push(HitBox {
        rect: row_rect,
        target: Target::Row(row_index),
    });
    let ctrl_rect = RECT {
        left: label_right + 8,
        top: row_rect.top,
        right: row_rect.right - 10,
        bottom: row_rect.bottom,
    };
    draw_control(dc, ctrl_rect, row_index, row, is_focused, hits);
}

fn draw_content(
    dc: HDC,
    width: i32,
    height: i32,
    state: &mut WindowState,
    font_regular: windows::Win32::Graphics::Gdi::HFONT,
    font_bold: windows::Win32::Graphics::Gdi::HFONT,
) {
    let dpi = state.dpi;
    let sidebar_w = sc(SIDEBAR_W, dpi);
    let header_h = sc(HEADER_H, dpi);
    let status_h = sc(STATUS_H, dpi);
    let pane_pad = sc(PANE_PAD, dpi);
    let group_header_h = sc(GROUP_HEADER_H, dpi);
    let group_pad = sc(GROUP_PAD, dpi);
    let row_h = sc(ROW_H, dpi);
    let pane = RECT {
        left: sidebar_w,
        top: header_h,
        right: width,
        bottom: height - status_h,
    };
    let rows = state.model.rows();
    let focused = state.model.focused_row();
    let section_idx = state.model.section().index();
    let accents = theme::accents();
    let accent = accents
        .get(section_idx % accents.len())
        .copied()
        .unwrap_or(theme::colors().title);

    let mut groups: Vec<(String, Vec<(usize, SettingRow)>)> = Vec::new();
    for (idx, row) in rows.into_iter().enumerate() {
        if let Some(last) = groups.last_mut()
            && last.0 == row.group
        {
            last.1.push((idx, row));
        } else {
            groups.push((row.group.clone(), vec![(idx, row)]));
        }
    }

    // SAFETY: restricts drawing to `pane` inside `mem_dc`.
    let _ = unsafe { IntersectClipRect(dc, pane.left, pane.top, pane.right, pane.bottom) };

    let box_left = pane.left + pane_pad;
    let box_right = (pane.right - pane_pad).max(box_left + sc(200, dpi));
    let mut y = pane.top + pane_pad - state.scroll;
    let start_y = y;

    for (group_title, items) in &groups {
        let count = i32::try_from(items.len()).unwrap_or(0);
        let box_h = group_header_h + count * row_h + group_pad;
        let box_rect = RECT {
            left: box_left,
            top: y,
            right: box_right,
            bottom: y + box_h,
        };
        if box_rect.bottom >= pane.top && box_rect.top <= pane.bottom {
            draw_group_chrome(dc, box_rect, group_header_h, group_title, accent, font_bold);
        }
        // SAFETY: selects regular font for setting rows.
        let _ = unsafe { SelectObject(dc, HGDIOBJ(font_regular.0)) };
        let mut row_y = box_rect.top + group_header_h + 4;
        for (row_index, row) in items {
            let row_rect = RECT {
                left: box_rect.left + 2,
                top: row_y,
                right: box_rect.right - 2,
                bottom: row_y + row_h,
            };
            if row_rect.bottom >= pane.top && row_rect.top <= pane.bottom {
                draw_setting_row(
                    dc,
                    row_rect,
                    *row_index,
                    row,
                    *row_index == focused,
                    &mut state.hits,
                );
            }
            row_y += row_h;
        }
        y += box_h + pane_pad;
    }

    state.content_height = (y - start_y + pane_pad).max(0);
}

fn draw_stepper(
    dc: HDC,
    rect: RECT,
    row_index: usize,
    label: &str,
    val_color: (u8, u8, u8),
    enabled: bool,
    hits: &mut Vec<HitBox>,
) {
    let btn_w = measure_text(dc, "[-]") + 8;
    let minus_rect = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.left + btn_w,
        bottom: rect.bottom,
    };
    let val_w = measure_text(dc, label).max(52) + 12;
    let val_rect = RECT {
        left: minus_rect.right + 4,
        top: rect.top,
        right: minus_rect.right + 4 + val_w,
        bottom: rect.bottom,
    };
    let plus_rect = RECT {
        left: val_rect.right + 4,
        top: rect.top,
        right: val_rect.right + 4 + btn_w,
        bottom: rect.bottom,
    };
    let btn_color = if enabled {
        theme::colors().third
    } else {
        theme::colors().muted
    };
    draw_text(dc, minus_rect, "[-]", btn_color);
    draw_text(dc, val_rect, label, val_color);
    draw_text(dc, plus_rect, "[+]", btn_color);
    if enabled {
        hits.push(HitBox {
            rect: minus_rect,
            target: Target::Step(row_index, -1),
        });
        hits.push(HitBox {
            rect: plus_rect,
            target: Target::Step(row_index, 1),
        });
    }
}

fn draw_choice_control(
    dc: HDC,
    rect: RECT,
    row_index: usize,
    selected: usize,
    options: &[String],
    enabled: bool,
    hits: &mut Vec<HitBox>,
) {
    let total_w: i32 = options.iter().map(|opt| measure_text(dc, &format!("[{opt}]")) + 10).sum();
    if total_w <= rect.right - rect.left && !options.is_empty() {
        let mut x = rect.left;
        for (choice_idx, opt) in options.iter().enumerate() {
            let chosen = choice_idx == selected;
            let text = if chosen {
                format!("[{opt}]")
            } else {
                opt.clone()
            };
            let w = measure_text(dc, &text) + 10;
            let hit = RECT {
                left: x,
                top: rect.top,
                right: x + w,
                bottom: rect.bottom,
            };
            let color = if enabled && chosen {
                theme::colors().changed
            } else {
                theme::colors().muted
            };
            draw_text(dc, hit, &text, color);
            if enabled {
                hits.push(HitBox {
                    rect: hit,
                    target: Target::Choice(row_index, choice_idx),
                });
            }
            x += w;
        }
    } else {
        let chosen_label = options.get(selected).map_or("", String::as_str);
        let label = format!("[{chosen_label}]");
        let val_color = if enabled {
            theme::colors().changed
        } else {
            theme::colors().muted
        };
        draw_stepper(dc, rect, row_index, &label, val_color, enabled, hits);
    }
}

fn draw_control(
    dc: HDC,
    rect: RECT,
    row_index: usize,
    row: &SettingRow,
    is_focused: bool,
    hits: &mut Vec<HitBox>,
) {
    match &row.control {
        RowControl::Bool(on) => {
            let text = if *on { "[x]" } else { "[ ]" };
            let color = if !row.enabled {
                theme::colors().muted
            } else if *on {
                theme::colors().ok
            } else {
                theme::colors().edge
            };
            let w = measure_text(dc, text) + 12;
            let hit = RECT {
                left: rect.left,
                top: rect.top,
                right: rect.left + w,
                bottom: rect.bottom,
            };
            draw_text(dc, hit, text, color);
            if row.enabled {
                hits.push(HitBox {
                    rect: hit,
                    target: Target::Toggle(row_index),
                });
            }
        }
        RowControl::Choice { selected, options } => {
            draw_choice_control(dc, rect, row_index, *selected, options, row.enabled, hits);
        }
        RowControl::Number { value, integer, unit, .. } => {
            let formatted = format_number(*value, *integer, unit);
            let val_color = if row.enabled {
                theme::colors().text
            } else {
                theme::colors().muted
            };
            draw_stepper(dc, rect, row_index, &formatted, val_color, row.enabled, hits);
        }
        RowControl::Text(text) => {
            let field_rect = RECT {
                left: rect.left,
                top: rect.top + 4,
                right: (rect.left + 200).min(rect.right),
                bottom: rect.bottom - 4,
            };
            fill(dc, field_rect, theme::colors().bg);
            frame(
                dc,
                field_rect,
                if !row.enabled {
                    theme::colors().faint
                } else if is_focused {
                    theme::colors().third
                } else {
                    theme::colors().edge
                },
            );
            let shown = if is_focused && row.enabled {
                format!("{text}_")
            } else {
                text.clone()
            };
            draw_text(
                dc,
                RECT {
                    left: field_rect.left + 8,
                    top: field_rect.top,
                    right: field_rect.right - 6,
                    bottom: field_rect.bottom,
                },
                &shown,
                if row.enabled {
                    theme::colors().text
                } else {
                    theme::colors().muted
                },
            );
        }
    }
}

fn draw_status_bar(
    dc: HDC,
    width: i32,
    height: i32,
    state: &WindowState,
    font_small: windows::Win32::Graphics::Gdi::HFONT,
) {
    let status_h = sc(STATUS_H, state.dpi);
    let pad = sc(16, state.dpi);
    let bar = RECT {
        left: 0,
        top: height - status_h,
        right: width,
        bottom: height,
    };
    // Clears the content viewport clip so the status bar paints across the full width.
    // SAFETY: clears the clip region on `mem_dc`.
    let _ = unsafe { windows::Win32::Graphics::Gdi::SelectClipRgn(dc, None) };
    fill(dc, bar, theme::colors().sunken);
    fill(
        dc,
        RECT {
            left: 0,
            top: bar.top,
            right: width,
            bottom: bar.top + 1,
        },
        theme::colors().line,
    );
    // SAFETY: selects compact font for status text.
    let _ = unsafe { SelectObject(dc, HGDIOBJ(font_small.0)) };
    let status = state.model.status();
    let color = match status.kind {
        StatusKind::Info => theme::colors().muted,
        StatusKind::Ok => theme::colors().ok,
        StatusKind::Error => theme::colors().error,
    };
    draw_text(
        dc,
        RECT {
            left: pad,
            top: bar.top + 1,
            right: width - pad,
            bottom: bar.bottom,
        },
        &status.text,
        color,
    );
}
