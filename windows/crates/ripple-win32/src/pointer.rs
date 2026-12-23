//! Which window the mouse pointer is over, for focus follows mouse. A low-level mouse hook on a
//! thread of its own only notes that the pointer moved, at most one note waiting at a time, so it
//! never slows the mouse. The loop's thread then looks up the window under the pointer, without
//! sending any window a message, and reports [`crate::events::Event::PointerOver`] each time it
//! crosses into another top-level window, but not while a button is held, as when dragging.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use ripple_core::window::NativeId;
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, CallNextHookEx, ChildWindowFromPointEx, GetCursorPos,
    GetDesktopWindow, GetMessageW, HC_ACTION, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_MOUSEMOVE, WM_QUIT,
};

use crate::events::WM_POINTER;
use crate::window::native_id;

/// Tag for the zero-distance input sent by the foreground request. It must not
/// cause focus-follows-mouse to select the window under the stationary cursor.
pub(crate) const FOCUS_NUDGE: usize = 0x5741_5645;

fn is_focus_nudge(event: &MSLLHOOKSTRUCT) -> bool {
    event.flags & LLMHF_INJECTED != 0 && event.dwExtraInfo == FOCUS_NUDGE
}

/// A note that the pointer moved is waiting for the loop.
static NOTED: AtomicBool = AtomicBool::new(false);
/// Whether pointer coordinates should also be reported for stacked-display edge warping.
static WARP_ENABLED: AtomicBool = AtomicBool::new(false);

/// Enables or disables reporting pointer coordinates for stacked-display horizontal warping.
pub fn set_warp_enabled(enabled: bool) { WARP_ENABLED.store(enabled, Ordering::Release); }

thread_local! {
    /// On the hook's thread, the thread to tell.
    static TARGET: Cell<u32> = const { Cell::new(0) };
    /// On the loop's thread, the window the pointer was last over.
    static LAST: Cell<u32> = const { Cell::new(0) };
}

/// Whether `spec` is held right now: its modifiers, and its key if it has one. Hyper can't be
/// told from here, so a spec of Hyper alone is never held.
#[must_use]
pub fn is_held(spec: &ripple_core::hotkey::HotkeySpec) -> bool {
    use ripple_core::hotkey::HotkeySpec;
    let (modifiers, key) = match spec {
        HotkeySpec::Hotkey(hotkey) => (hotkey.modifiers, crate::keys::virtual_key(hotkey.key_code)),
        HotkeySpec::ModifiersOnly { modifiers } => (*modifiers, None),
    };
    let modifiers = modifiers.families().without_hyper();
    let key_down = key.is_none_or(|vk| {
        // SAFETY: takes a plain value.
        let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
        state < 0
    });
    !(modifiers == ripple_core::hotkey::Modifiers::empty() && key.is_none())
        && crate::hyper::held_modifiers().contains(modifiers)
        && key_down
}

/// Whether any mouse button is down.
pub fn button_held() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].into_iter().any(|button| {
        // SAFETY: takes a plain value.
        let state = unsafe { GetAsyncKeyState(i32::from(button.0)) };
        state < 0
    })
}

unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == i32::try_from(HC_ACTION).unwrap_or(0)
        && u32::try_from(wparam.0).ok() == Some(WM_MOUSEMOVE)
        && let Ok(address) = usize::try_from(lparam.0)
    {
        let info = std::ptr::with_exposed_provenance::<MSLLHOOKSTRUCT>(address);
        // SAFETY: for HC_ACTION the mouse hook receives a valid MSLLHOOKSTRUCT for this call.
        let info = unsafe { info.as_ref() };
        if !info.is_some_and(is_focus_nudge) && !NOTED.swap(true, Ordering::AcqRel) {
            // SAFETY: posts a message with no pointers in it.
            let posted =
                unsafe { PostThreadMessageW(TARGET.get(), WM_POINTER, WPARAM(0), LPARAM(0)) };
            if posted.is_err() {
                NOTED.store(false, Ordering::Release);
            }
        }
    }
    // SAFETY: passes the hook's own arguments on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The top-level window under `point`, found from the windows' frames alone: no window is sent
/// a message, so a hung app can't stall ripple.
fn top_level_at(point: POINT) -> Option<NativeId> {
    // SAFETY: takes no arguments.
    let desktop = unsafe { GetDesktopWindow() };
    // SAFETY: takes plain values; the desktop's client area is the screen.
    let under =
        unsafe { ChildWindowFromPointEx(desktop, point, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT) };
    native_id(under).filter(|&id| native_id(desktop) != Some(id))
}

/// On the loop's thread, after the pointer moved: the window it crossed into (if it changed and
/// no button is held), and optionally the pointer's coordinates when stacked-display warping is on.
pub(crate) fn sample() -> (Option<NativeId>, Option<(i32, i32)>) {
    NOTED.store(false, Ordering::Release);
    let mut point = POINT::default();
    // SAFETY: `point` is a valid out pointer.
    if unsafe { GetCursorPos(&raw mut point) }.is_err() {
        return (None, None);
    }
    let warp_pos = WARP_ENABLED.load(Ordering::Acquire).then_some((point.x, point.y));
    let entered = top_level_at(point).and_then(|under| {
        if LAST.get() == under.get() || button_held() {
            return None;
        }
        LAST.set(under.get());
        Some(under)
    });
    (entered, warp_pos)
}

/// Installs the hook on the calling thread and runs its messages until told to quit.
fn hook_thread(target: u32, ready: &mpsc::Sender<Option<u32>>) {
    TARGET.set(target);
    // SAFETY: takes no pointers; a null name is this program's own module.
    let hook = unsafe { GetModuleHandleW(None) }.and_then(|module| {
        // SAFETY: the callback is a plain function; for a low-level hook, Windows calls it on
        // this thread while it waits for messages below.
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), Some(module.into()), 0) }
    });
    let Ok(hook) = hook else {
        let _ = ready.send(None);
        return;
    };
    // SAFETY: takes no arguments.
    let _ = ready.send(Some(unsafe { GetCurrentThreadId() }));
    let mut message = MSG::default();
    // SAFETY: `message` is a valid out pointer; this thread owns its queue. Hook calls happen
    // inside the wait; the only message posted here is WM_QUIT.
    while unsafe { GetMessageW(&raw mut message, None, 0, 0) }.0 > 0 {}
    // SAFETY: the hook came from SetWindowsHookExW above and is removed once.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
}

/// Watches the pointer for as long as it lives.
#[derive(Debug)]
pub struct PointerWatch {
    thread: u32,
    handle: Option<JoinHandle<()>>,
}

impl PointerWatch {
    /// Starts watching. Reports go to the calling thread, so call it on the thread that runs
    /// [`crate::events::run`]. `None` if Windows won't install the hook.
    #[must_use]
    pub fn start() -> Option<Self> {
        // SAFETY: takes no arguments.
        let target = unsafe { GetCurrentThreadId() };
        let (ready, started) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("ripple-pointer".to_owned())
            .spawn(move || hook_thread(target, &ready))
            .ok()?;
        let thread = started.recv().ok().flatten()?;
        Some(Self { thread, handle: Some(handle) })
    }
}

impl Drop for PointerWatch {
    fn drop(&mut self) {
        // SAFETY: posts a message with no pointers in it.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, GetSystemMetrics, PM_REMOVE,
        PeekMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
        WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::w;

    use super::*;

    #[test]
    fn focus_nudges_leave_physical_and_other_injected_mouse_moves_alone() {
        let mut event = MSLLHOOKSTRUCT {
            dwExtraInfo: FOCUS_NUDGE,
            ..MSLLHOOKSTRUCT::default()
        };
        assert!(!is_focus_nudge(&event));
        event.flags = LLMHF_INJECTED;
        assert!(is_focus_nudge(&event));
        event.dwExtraInfo = 0;
        assert!(!is_focus_nudge(&event));
    }

    /// Moves the real pointer to `point`, as a mouse would.
    fn move_pointer(point: POINT) {
        let metric = |index| {
            // SAFETY: takes a plain value.
            unsafe { GetSystemMetrics(index) }
        };
        let (left, top) = (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN));
        let (width, height) = (
            metric(SM_CXVIRTUALSCREEN).max(1),
            metric(SM_CYVIRTUALSCREEN).max(1),
        );
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: (point.x - left) * 65535 / width,
                    dy: (point.y - top) * 65535 / height,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    ..MOUSEINPUT::default()
                },
            },
        };
        let size = i32::try_from(size_of::<INPUT>()).unwrap();
        // SAFETY: one fully set up input, and its size.
        let _ = unsafe { SendInput(&[input], size) };
    }

    #[test]
    fn crossing_into_a_window_reports_it() {
        // SAFETY: a built-in class; the names are static strings; no parameter is passed.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST,
                w!("STATIC"),
                w!("ripple pointer test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                100,
                100,
                300,
                300,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let watch = PointerWatch::start().unwrap();
        move_pointer(POINT { x: 20, y: 20 });
        std::thread::sleep(Duration::from_millis(100));
        move_pointer(POINT { x: 250, y: 250 });
        let wanted = native_id(window).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut seen = false;
        while Instant::now() < deadline && !seen {
            let mut message = MSG::default();
            // SAFETY: `message` is a valid out pointer; this thread owns its queue.
            while unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                seen |= message.message == WM_POINTER && sample().0 == Some(wanted);
                // SAFETY: a message this thread just took from its own queue.
                let _ = unsafe { DispatchMessageW(&raw const message) };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(watch);
        // SAFETY: the window is this thread's own.
        unsafe { DestroyWindow(window) }.unwrap();
        assert!(seen, "no report of the window under the pointer");
    }
}
