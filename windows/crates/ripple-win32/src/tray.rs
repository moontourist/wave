//! ripple's icon in the notification area, with a Poimandres-styled menu. Choosing an item sends
//! its code to [`run`](crate::events::run) as an [`Event::Signal`]. The icon comes back when
//! Explorer restarts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW,
    FillRect, GetTextExtentPoint32W, HDC, HGDIOBJ, SelectObject, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, EndMenu, GetCursorPos, GetSystemMetrics, HICON, MENUINFO,
    MF_DISABLED, MF_GRAYED, MF_OWNERDRAW, MIM_BACKGROUND, PostMessageW, RegisterClassW,
    RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, SetMenuInfo, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CONTEXTMENU, WM_DRAWITEM,
    WM_MEASUREITEM, WM_NULL, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::events::{self, Event};
use crate::theme::{self, bgra, colorref, mono_font};

/// The message the notification area sends about the icon.
const WM_TRAY: u32 = WM_APP + 4;
/// Closes an open menu, for tests.
const WM_CLOSE_MENU: u32 = WM_APP + 5;
/// The icon chosen with the keyboard: `NIN_SELECT | NINF_KEY`.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
/// The class of the tray's hidden window.
const TRAY_CLASS: PCWSTR = w!("ripple.tray");
/// The message Explorer broadcasts when the taskbar is created again, as after it crashes.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// The standalone 16×16 `[r]` mark, brackets in the title color and the letter in the mark color.
const ICON: [&str; 16] = [
    "................",
    "................",
    ".bb..........bb.",
    ".b............b.",
    ".b..rr.rrr....b.",
    ".b..rrr...r...b.",
    ".b..rr........b.",
    ".b..rr........b.",
    ".b..rr........b.",
    ".b..rr........b.",
    ".b..rr........b.",
    ".b..rr........b.",
    ".b............b.",
    ".bb..........bb.",
    "................",
    "................",
];

/// The unified 16×16 `[f]` fjord mark, matching `assets/mark.svg`: brackets in the title color
/// and offset-crossbar lowercase `f` in the mark color.
const FJORD_ICON: [&str; 16] = [
    "................",
    "................",
    ".bb....rrrr..bb.",
    ".b....rr......b.",
    ".b....rr......b.",
    ".b...rrrrrr...b.",
    ".b...rrrrrr...b.",
    ".b....rr......b.",
    ".b....rr......b.",
    ".b....rr......b.",
    ".b....rr......b.",
    ".b....rr......b.",
    ".b............b.",
    ".bb..........bb.",
    "................",
    "................",
];

/// A row rendered in the owner-drawn tray menu.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MenuRow {
    /// Branded header (for example `"[f] fjord"` or `"[r] ripple"`).
    Header(String),
    /// Horizontal rule.
    Separator,
    /// Actionable menu item.
    Item(String),
}

/// The icon's pixels at `size` by `size`, top row first, as BGRA.
fn icon_pixels(size: u32, fjord: bool) -> Vec<u8> {
    let grid = if fjord { &FJORD_ICON } else { &ICON };
    let bracket = bgra(theme::colors().title);
    let letter = bgra(theme::colors().mark);
    let size = size.max(1);
    let mut pixels = Vec::new();
    for y in 0..size {
        for x in 0..size {
            let cell = |at: u32| usize::try_from(at * 16 / size).unwrap_or(0);
            let pixel = grid.get(cell(y)).and_then(|row| row.as_bytes().get(cell(x))).map_or(
                [0; 4],
                |&kind| match kind {
                    b'b' => bracket,
                    b'r' => letter,
                    _ => [0; 4],
                },
            );
            pixels.extend_from_slice(&pixel);
        }
    }
    pixels
}

/// Makes the icon at the notification area's size.
fn make_icon(fjord: bool) -> Option<HICON> {
    // SAFETY: takes a plain value.
    let size = u32::try_from(unsafe { GetSystemMetrics(SM_CXSMICON) }).unwrap_or(16).max(16);
    let edge = i32::try_from(size).ok()?;
    let colors = icon_pixels(size, fjord);
    // The 1-bit mask, rows padded to 16 bits; all clear, so the colors' alpha decides.
    let mask = vec![0_u8; usize::try_from(size.div_ceil(16) * 2 * size).ok()?];
    // SAFETY: a null name is this program's own module.
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    // SAFETY: `mask` holds a 1-bit `edge` by `edge` bitmap and `colors` a 32-bit one, both alive
    // for the call.
    unsafe {
        CreateIcon(
            Some(instance.into()),
            edge,
            edge,
            1,
            32,
            mask.as_ptr(),
            colors.as_ptr(),
        )
    }
    .ok()
}

/// A tray's icon, tooltip and menu.
#[derive(Clone, Debug)]
struct State {
    icon: HICON,
    fjord: bool,
    tip: String,
    title: String,
    items: Vec<(u32, String)>,
}

thread_local! {
    static TRAYS: RefCell<HashMap<usize, State>> = RefCell::new(HashMap::new());
    /// Rows of the menu currently open on this thread, indexed by each item's `itemData`.
    static MENU_ROWS: RefCell<Vec<MenuRow>> = const { RefCell::new(Vec::new()) };
}

/// Splits a branded header like `"[f] fjord"` or `"[r] ripple"` into colored spans: `[` in
/// `TITLE`, the single-character mark in `MARK`, and the remainder in `TITLE`.
fn header_spans(title: &str) -> Vec<(&str, (u8, u8, u8))> {
    for (prefix, mark) in [("[f]", "f"), ("[~]", "~"), ("[w]", "w"), ("[r]", "r")] {
        if let Some(rest) = title.strip_prefix(prefix) {
            return vec![
                ("[", theme::colors().title),
                (mark, theme::colors().mark),
                ("]", theme::colors().title),
                (rest, theme::colors().title),
            ];
        }
    }
    vec![(title, theme::colors().title)]
}

/// Splits a toggle label (`"[x] ..."` or `"[ ] ..."`) into its colored checkbox prefix and text.
fn item_spans(label: &str, selected: bool) -> Vec<(&str, (u8, u8, u8))> {
    let text_color = if selected {
        theme::colors().third
    } else {
        theme::colors().text
    };
    if let Some(rest) = label.strip_prefix("[x]") {
        vec![("[x]", theme::colors().ok), (rest, text_color)]
    } else if let Some(rest) = label.strip_prefix("[ ]") {
        vec![("[ ]", theme::colors().edge), (rest, text_color)]
    } else {
        vec![(label, text_color)]
    }
}

/// Draws colored text spans sequentially left-to-right, vertically centered in `rect`.
fn draw_spans(dc: HDC, rect: RECT, spans: &[(&str, (u8, u8, u8))]) {
    let mut x = rect.left;
    for &(text, color) in spans {
        if text.is_empty() {
            continue;
        }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: `dc` is a valid device context for this paint message.
        unsafe { SetTextColor(dc, colorref(color)) };
        let mut span_rect = RECT {
            left: x,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        // SAFETY: `wide` lives for the call and its length is passed.
        let _ = unsafe {
            DrawTextW(
                dc,
                &mut wide,
                &raw mut span_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            )
        };
        let mut extent = SIZE::default();
        // SAFETY: `wide` lives for the call and `extent` is a valid out pointer.
        let _ = unsafe { GetTextExtentPoint32W(dc, &wide, &raw mut extent) };
        x = x.saturating_add(extent.cx);
    }
}

/// Fills `rect` with a solid Poimandres color.
fn fill_rect(dc: HDC, rect: RECT, color: (u8, u8, u8)) {
    // SAFETY: takes a plain `COLORREF`.
    let brush = unsafe { CreateSolidBrush(colorref(color)) };
    // SAFETY: `dc` and `brush` are valid and `rect` outlives the call.
    let _ = unsafe { FillRect(dc, &raw const rect, brush) };
    // SAFETY: `brush` was created above and is not selected into any DC.
    let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
}

/// Scales logical 96-DPI pixels to the system DPI.
fn scale_px(px: i32) -> i32 {
    // SAFETY: takes no arguments.
    let dpi = i32::try_from(unsafe { GetDpiForSystem() }).unwrap_or(96).max(96);
    (px * dpi + 48) / 96
}

/// Measures an owner-drawn tray menu row.
fn measure_item(measure: &mut MEASUREITEMSTRUCT) {
    let index = measure.itemData;
    let row = MENU_ROWS.with_borrow(|rows| rows.get(index).cloned());
    let Some(row) = row else {
        return;
    };
    let (width, height) = match row {
        MenuRow::Separator => (scale_px(220), scale_px(9)),
        MenuRow::Header(text) => {
            let chars = i32::try_from(text.chars().count()).unwrap_or(16);
            (
                scale_px(chars.saturating_mul(9).saturating_add(36).max(220)),
                scale_px(32),
            )
        }
        MenuRow::Item(text) => {
            let chars = i32::try_from(text.chars().count()).unwrap_or(16);
            (
                scale_px(chars.saturating_mul(9).saturating_add(36).max(220)),
                scale_px(28),
            )
        }
    };
    measure.itemWidth = u32::try_from(width.max(1)).unwrap_or(220);
    measure.itemHeight = u32::try_from(height.max(1)).unwrap_or(28);
}

/// Draws one owner-drawn tray menu row in the Poimandres family style.
fn draw_item(draw: &DRAWITEMSTRUCT) {
    let index = draw.itemData;
    let row = MENU_ROWS.with_borrow(|rows| rows.get(index).cloned());
    let Some(row) = row else {
        return;
    };
    let dc = draw.hDC;
    let rect = draw.rcItem;
    let selected = (draw.itemState.0 & ODS_SELECTED.0) != 0;

    // SAFETY: sets transparent background mode on this paint DC.
    let _ = unsafe { SetBkMode(dc, TRANSPARENT) };

    match row {
        MenuRow::Header(title) => {
            fill_rect(dc, rect, theme::colors().sunken);
            let rule = RECT {
                left: rect.left,
                top: rect.bottom - 1,
                right: rect.right,
                bottom: rect.bottom,
            };
            fill_rect(dc, rule, theme::colors().line);
            let font = mono_font(scale_px(14), true);
            // SAFETY: selects our font into `dc` and restores the previous one below.
            let old = unsafe { SelectObject(dc, HGDIOBJ(font.0)) };
            let pad = scale_px(12);
            let text_rect = RECT {
                left: rect.left + pad,
                top: rect.top,
                right: rect.right - pad,
                bottom: rect.bottom - 1,
            };
            draw_spans(dc, text_rect, &header_spans(&title));
            // SAFETY: restores the DC's original font before deleting ours.
            let _ = unsafe { SelectObject(dc, old) };
            // SAFETY: `font` was created above and is no longer selected.
            let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
        }
        MenuRow::Separator => {
            fill_rect(dc, rect, theme::colors().bg);
            let mid = rect.top + (rect.bottom - rect.top) / 2;
            let rule = RECT {
                left: rect.left + 8,
                top: mid,
                right: rect.right - 8,
                bottom: mid + 1,
            };
            fill_rect(dc, rule, theme::colors().line);
        }
        MenuRow::Item(label) => {
            let bg = if selected {
                theme::colors().raised
            } else {
                theme::colors().bg
            };
            fill_rect(dc, rect, bg);
            if selected {
                let accent = RECT {
                    left: rect.left,
                    top: rect.top,
                    right: rect.left + 2,
                    bottom: rect.bottom,
                };
                fill_rect(dc, accent, theme::colors().third);
            }
            let font = mono_font(scale_px(13), false);
            // SAFETY: selects our font into `dc` and restores the previous one below.
            let old = unsafe { SelectObject(dc, HGDIOBJ(font.0)) };
            let pad = scale_px(12);
            let text_rect = RECT {
                left: rect.left + pad,
                top: rect.top,
                right: rect.right - pad,
                bottom: rect.bottom,
            };
            draw_spans(dc, text_rect, &item_spans(&label, selected));
            // SAFETY: restores the DC's original font before deleting ours.
            let _ = unsafe { SelectObject(dc, old) };
            // SAFETY: `font` was created above and is no longer selected.
            let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
        }
    }
}

/// The notification area's record of the icon.
fn icon_data(window: HWND, state: Option<&State>) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(0),
        hWnd: window,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..NOTIFYICONDATAW::default()
    };
    if let Some(state) = state {
        data.hIcon = state.icon;
        // Leaves room for the NUL the zeroed tooltip already ends in.
        let limit = data.szTip.len().saturating_sub(1);
        for (slot, unit) in data.szTip.iter_mut().zip(state.tip.encode_utf16().take(limit)) {
            *slot = unit;
        }
    }
    data
}

/// Puts the icon in the notification area.
fn add_icon(window: HWND) -> bool {
    let state = TRAYS.with_borrow(|trays| trays.get(&window.0.addr()).cloned());
    let mut data = icon_data(window, state.as_ref());
    // SAFETY: `data` is a fully set up record for this window's icon.
    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &raw const data) }.as_bool();
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    // SAFETY: as above; asks for the current way of reporting clicks.
    let _ = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &raw const data) };
    added
}

/// Shows the menu at `at` and returns the code of the item chosen, if any.
fn choose(window: HWND, title: &str, items: &[(u32, String)], at: POINT) -> Option<u32> {
    // SAFETY: takes no arguments.
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    // Paint the menu gutter itself in `BG` so no light Windows chrome shows around the rows.
    // SAFETY: takes a plain `COLORREF`.
    let bg_brush = unsafe { CreateSolidBrush(colorref(theme::colors().bg)) };
    let info = MENUINFO {
        cbSize: u32::try_from(size_of::<MENUINFO>()).unwrap_or(0),
        fMask: MIM_BACKGROUND,
        hbrBack: bg_brush,
        ..MENUINFO::default()
    };
    // SAFETY: `menu` is valid and `info` outlives the call.
    let _ = unsafe { SetMenuInfo(menu, &raw const info) };

    let mut rows = Vec::with_capacity(items.len() + 2);
    rows.push(MenuRow::Header(title.to_owned()));
    rows.push(MenuRow::Separator);
    for (_, label) in items {
        rows.push(MenuRow::Item(label.clone()));
    }
    MENU_ROWS.with_borrow_mut(|slot| *slot = rows);

    // Owner-drawn header (index 0, disabled so it can't be clicked).
    // SAFETY: with `MF_OWNERDRAW`, Windows stores `lpsz` as `itemData`, not a string pointer.
    let _ = unsafe {
        AppendMenuW(
            menu,
            MF_OWNERDRAW | MF_GRAYED | MF_DISABLED,
            0,
            PCWSTR(std::ptr::null()),
        )
    };
    // Owner-drawn separator (index 1, disabled).
    // SAFETY: as above; index 1 is passed as `itemData`.
    let _ = unsafe {
        AppendMenuW(
            menu,
            MF_OWNERDRAW | MF_GRAYED | MF_DISABLED,
            0,
            PCWSTR(std::ptr::without_provenance(1)),
        )
    };
    for (offset, (code, _)) in items.iter().enumerate() {
        let id = usize::try_from(*code).unwrap_or(0);
        let row_index = offset + 2;
        // SAFETY: as above; `row_index` is passed as `itemData`.
        let _ = unsafe {
            AppendMenuW(
                menu,
                MF_OWNERDRAW,
                id,
                PCWSTR(std::ptr::without_provenance(row_index)),
            )
        };
    }

    // Without the foreground, clicking elsewhere wouldn't close the menu.
    // SAFETY: takes a plain value; the window is this thread's own.
    let _ = unsafe { SetForegroundWindow(window) };
    let chosen = events::modal(|| {
        // SAFETY: `menu` and `window` are this thread's own; with TPM_RETURNCMD the result is
        // the chosen item's id, or 0.
        unsafe {
            TrackPopupMenuEx(
                menu,
                (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0,
                at.x,
                at.y,
                window,
                None,
            )
        }
    });
    // Lets the menu close properly the next time, as the documentation for TrackPopupMenu says.
    // SAFETY: posts a message with no pointers in it to this thread's own window.
    let _ = unsafe { PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0)) };
    // SAFETY: the menu was made above and is destroyed once.
    let _ = unsafe { DestroyMenu(menu) };
    // SAFETY: `menu` is destroyed, so `bg_brush` is no longer referenced by Windows.
    let _ = unsafe { DeleteObject(HGDIOBJ(bg_brush.0)) };
    MENU_ROWS.with_borrow_mut(Vec::clear);
    u32::try_from(chosen.0).ok().filter(|&code| code != 0)
}

unsafe extern "system" fn on_tray_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = std::panic::catch_unwind(|| handle_tray_message(window, message, wparam, lparam));
    match result {
        Ok(Some(lresult)) => lresult,
        Ok(None) => {
            // SAFETY: passes the message's own arguments on unchanged.
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }
        Err(_) => {
            tracing::error!(message, "panic inside tray window procedure");
            LRESULT(0)
        }
    }
}

fn handle_tray_message(
    window: HWND,
    message: u32,
    _wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    if message == WM_MEASUREITEM {
        if let Ok(address) = usize::try_from(lparam.0)
            && let Some(measure) =
                // SAFETY: Windows passes a valid `MEASUREITEMSTRUCT` pointer in `lparam` for
                // `WM_MEASUREITEM`.
                unsafe {
                    std::ptr::with_exposed_provenance_mut::<MEASUREITEMSTRUCT>(address).as_mut()
                }
        {
            measure_item(measure);
        }
        return Some(LRESULT(1));
    }
    if message == WM_DRAWITEM {
        if let Ok(address) = usize::try_from(lparam.0)
            && let Some(draw) =
                // SAFETY: Windows passes a valid `DRAWITEMSTRUCT` pointer in `lparam` for
                // `WM_DRAWITEM`.
                unsafe {
                    std::ptr::with_exposed_provenance::<DRAWITEMSTRUCT>(address).as_ref()
                }
        {
            draw_item(draw);
        }
        return Some(LRESULT(1));
    }
    if message == WM_TRAY {
        // With version 4, the low word of `lParam` is what happened to the icon.
        let what = u32::try_from(lparam.0 & 0xffff).unwrap_or(0);
        if [WM_CONTEXTMENU, NIN_SELECT, NIN_KEYSELECT].contains(&what) {
            let state = TRAYS.with_borrow(|trays| trays.get(&window.0.addr()).cloned());
            let mut at = POINT::default();
            // SAFETY: `at` is a valid out pointer.
            let _ = unsafe { GetCursorPos(&raw mut at) };
            if let Some(state) = state
                && let Some(code) = choose(window, &state.title, &state.items, at)
            {
                events::push(Event::Signal(code));
            }
        }
        return Some(LRESULT(0));
    }
    if message == WM_CLOSE_MENU {
        // SAFETY: takes no arguments; closes this thread's open menu, if any.
        let _ = unsafe { EndMenu() };
        return Some(LRESULT(0));
    }
    if message != 0 && message == TASKBAR_CREATED.load(Ordering::Relaxed) {
        let _ = add_icon(window);
        return Some(LRESULT(0));
    }
    None
}

/// Creates the tray's hidden window.
fn tray_window() -> Option<HWND> {
    // SAFETY: a null name is this program's own module.
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_tray_message),
        hInstance: instance.into(),
        lpszClassName: TRAY_CLASS,
        ..WNDCLASSW::default()
    };
    // SAFETY: `class` is fully set up with a static name; registering twice fails harmlessly.
    let _ = unsafe { RegisterClassW(&raw const class) };
    // SAFETY: the name is a static string.
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    TASKBAR_CREATED.store(taskbar_created, Ordering::Relaxed);
    // SAFETY: the class is registered; the names are static strings; no parameter is passed.
    unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            TRAY_CLASS,
            w!("ripple"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
    .ok()
}

/// ripple's tray icon, gone when dropped. Make it on the thread that calls
/// [`run`](crate::events::run).
#[derive(Debug)]
pub struct Tray {
    window: HWND,
}

impl Tray {
    /// Shows the icon with `tip` as its tooltip. Its menu has `title`, branded, over `items`, each
    /// a code to send and its label; codes must not be zero. `None` if Windows won't show it.
    #[must_use]
    pub fn show(tip: &str, title: &str, items: &[(u32, &str)]) -> Option<Self> {
        let fjord = title.starts_with("[f]");
        let window = tray_window()?;
        let state = State {
            icon: make_icon(fjord)?,
            fjord,
            tip: tip.to_owned(),
            title: title.to_owned(),
            items: items.iter().map(|&(code, label)| (code, label.to_owned())).collect(),
        };
        TRAYS.with_borrow_mut(|trays| trays.insert(window.0.addr(), state));
        let tray = Self { window };
        add_icon(window).then_some(tray)
    }

    /// Update the icon in place. An open menu retains its own brushes until dismissal.
    pub fn recolor(&self) {
        let fjord = TRAYS
            .with_borrow(|trays| trays.get(&self.window.0.addr()).is_some_and(|state| state.fjord));
        let Some(next) = make_icon(fjord) else { return };
        let mut data = icon_data(self.window, None);
        data.uFlags = NIF_ICON;
        data.hIcon = next;
        // SAFETY: the new icon is owned and the identifier belongs to this tray.
        let updated = unsafe { Shell_NotifyIconW(NIM_MODIFY, &raw const data) }.as_bool();
        let unused = TRAYS.with_borrow_mut(|trays| {
            if updated && let Some(state) = trays.get_mut(&self.window.0.addr()) {
                return std::mem::replace(&mut state.icon, next);
            }
            next
        });
        // SAFETY: only destroy the icon not kept by the tray.
        let _ = unsafe { DestroyIcon(unused) };
    }

    /// Changes the label of the item with `code`, as for a toggle's `[ ]` and `[x]`.
    pub fn relabel(&self, code: u32, label: &str) {
        TRAYS.with_borrow_mut(|trays| {
            let item = trays
                .get_mut(&self.window.0.addr())
                .and_then(|state| state.items.iter_mut().find(|(item, _)| *item == code));
            if let Some((_, old)) = item {
                label.clone_into(old);
            }
        });
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let data = icon_data(self.window, None);
        // SAFETY: `data` names this tray's icon.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &raw const data) };
        if let Some(state) = TRAYS.with_borrow_mut(|trays| trays.remove(&self.window.0.addr())) {
            // SAFETY: the icon was made for this tray and is destroyed once.
            let _ = unsafe { DestroyIcon(state.icon) };
        }
        // SAFETY: the window is this thread's own and is destroyed once.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::events::Signaller;

    #[test]
    fn header_and_toggle_labels_split_into_brand_spans() {
        assert_eq!(header_spans("[f] fjord"), vec![
            ("[", theme::colors().title),
            ("f", theme::colors().mark),
            ("]", theme::colors().title),
            (" fjord", theme::colors().title),
        ]);
        assert_eq!(header_spans("[r] ripple"), vec![
            ("[", theme::colors().title),
            ("r", theme::colors().mark),
            ("]", theme::colors().title),
            (" ripple", theme::colors().title),
        ]);
        assert_eq!(item_spans("[x] start with windows", false), vec![
            ("[x]", theme::colors().ok),
            (" start with windows", theme::colors().text)
        ]);
        assert_eq!(item_spans("[ ] start with windows", true), vec![
            ("[ ]", theme::colors().edge),
            (" start with windows", theme::colors().third)
        ]);
        assert_eq!(item_spans("quit", false), vec![("quit", theme::colors().text)]);
    }

    #[test]
    fn the_icon_is_the_mark_at_any_size() {
        for size in [16, 20, 24, 32] {
            let pixels = icon_pixels(size, false);
            assert_eq!(pixels.len(), usize::try_from(size * size * 4).unwrap());
            let at = |x: u32, y: u32| {
                let start = usize::try_from((y * size + x) * 4).unwrap();
                pixels.get(start..start + 4).unwrap().to_vec()
            };
            // The first pixel of a cell of the 16 by 16 design.
            let cell = |n: u32| (n * size).div_ceil(16);
            // The corners are clear, the left bracket's top is green, the letter's stem is pink.
            assert_eq!(at(0, 0), [0; 4]);
            assert_eq!(at(cell(1), cell(2)), bgra(theme::colors().title));
            assert_eq!(at(cell(4), cell(8)), bgra(theme::colors().mark));
            assert_eq!(at(cell(8), cell(8)), [0; 4]);
        }
        assert_eq!(icon_pixels(16, true).len(), 16 * 16 * 4);
    }

    #[test]
    fn signals_sent_while_the_menu_is_open_arrive_after_it() {
        let window = tray_window().unwrap();
        let signaller = Signaller::for_this_thread();
        let address = window.0.addr();
        let poster = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            assert!(signaller.signal(42));
            std::thread::sleep(Duration::from_millis(200));
            let window = HWND(std::ptr::without_provenance_mut(address));
            // SAFETY: posts a message with no pointers in it.
            unsafe { PostMessageW(Some(window), WM_CLOSE_MENU, WPARAM(0), LPARAM(0)) }.unwrap();
        });
        let items = vec![(7, "reload".to_owned())];
        let chosen = choose(window, "ripple", &items, POINT { x: 10, y: 10 });
        poster.join().unwrap();
        assert_eq!(chosen, None);
        let queued = events::take_queued();
        assert_eq!(queued, vec![Event::Signal(42)]);
        // SAFETY: the window is this thread's own.
        unsafe { DestroyWindow(window) }.unwrap();
    }
}
