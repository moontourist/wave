//! What happens on the desktop, as ripple's events: windows appearing, closing, minimizing and
//! taking focus, from `WinEvent` hooks; hotkeys from `RegisterHotKey`; and monitors changing,
//! from a hidden window of ripple's own, since Windows only tells top-level windows.
//!
//! Everything runs on the thread that calls [`run`]: the hooks and hotkeys report to that thread's
//! message queue, so ripple needs no locks.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

use ripple_core::hotkey::{Hotkey, Modifiers};
use ripple_core::window::NativeId;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE,
    EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_MOVESIZESTART, GetMessageW, KillTimer, MSG, OBJID_WINDOW, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, RegisterClassW, SetTimer, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_MSGFILTER, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WM_DISPLAYCHANGE, WM_HOTKEY, WM_QUIT, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::keys;
use crate::window::native_id;

/// Something that happened on the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A window became visible.
    Shown(NativeId),
    /// The overview heard a key or a click, or lost focus.
    Overview(crate::overview::Input),
    /// A window was hidden.
    Hidden(NativeId),
    /// A window was destroyed.
    Destroyed(NativeId),
    /// A window took keyboard focus.
    Focused(NativeId),
    /// A window was minimized.
    Minimized(NativeId),
    /// A minimized window was restored.
    Restored(NativeId),
    /// The user started moving or resizing a window by hand.
    MoveSizeStarted(NativeId),
    /// The user finished moving or resizing a window by hand.
    MoveSizeEnded(NativeId),
    /// Windows hid a window without hiding it, as it does for windows on other virtual desktops.
    Cloaked(NativeId),
    /// A cloaked window came back.
    Uncloaked(NativeId),
    /// A window's title changed.
    TitleChanged(NativeId),
    /// A window moved or changed size, reported only while a [`LocationWatch`] is on. A burst
    /// of moves of one window arrives as one event.
    Moved(NativeId),
    /// The hotkey registered under this id was pressed.
    Hotkey(i32),
    /// Monitors were connected, disconnected or rearranged, or a work area changed, as when the
    /// taskbar moves. Bursts of changes arrive as one event once they settle.
    DisplaysChanged,
    /// Another thread sent this code with a [`Signaller`].
    Signal(u32),
    /// The mouse pointer crossed into this top-level window, reported while a
    /// [`crate::pointer::PointerWatch`] is on.
    PointerOver(NativeId),
    /// The mouse pointer moved to `(x, y)` in screen pixels, reported only while stacked-display
    /// horizontal warping is enabled.
    PointerMoved(i32, i32),
    /// A tab in a stack bar overlay was clicked (or hovered when hover-to-select is enabled).
    StackTabSelected(NativeId),
}

/// The message a [`Signaller`] posts, with its code in `wParam`.
const WM_SIGNAL: u32 = WM_APP + 3;

/// Lets another thread, such as one watching a file, wake [`run`]'s loop with an
/// [`Event::Signal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signaller {
    thread: u32,
}

impl Signaller {
    /// A signaller for the loop the calling thread runs or will run.
    #[must_use]
    pub fn for_this_thread() -> Self {
        // A thread has no message queue until it first asks about messages, and signals posted
        // before then would be lost; peeking makes the queue.
        let mut message = MSG::default();
        // SAFETY: `message` is a valid out pointer; nothing is removed from the queue.
        let _ = unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_NOREMOVE) };
        // SAFETY: takes no arguments.
        let thread = unsafe { GetCurrentThreadId() };
        Self { thread }
    }

    /// Sends `code` to the loop. Returns whether Windows took the message; it doesn't once the
    /// thread has ended.
    pub fn signal(self, code: u32) -> bool {
        let code = usize::try_from(code).unwrap_or_default();
        // SAFETY: posts a message with no pointers in it.
        unsafe { PostThreadMessageW(self.thread, WM_SIGNAL, WPARAM(code), LPARAM(0)) }.is_ok()
    }
}

/// What the handler wants after an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Keep going.
    Continue,
    /// Stop the loop and return from [`run`].
    Quit,
}

thread_local! {
    static QUEUE: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
}

/// The thread running [`run`], so Ctrl+C can ask it to stop.
static LOOP_THREAD: AtomicU32 = AtomicU32::new(0);

/// The `WinEvent` ranges ripple listens to, each as its own hook so the noisy events between them
/// (like every window move) never reach ripple.
const HOOKED: &[(u32, u32)] = &[
    (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
    (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
    (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
    (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
    (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
    (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
];

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    handle: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 || child != i32::try_from(CHILDID_SELF).unwrap_or(0) {
        return;
    }
    let Some(id) = native_id(handle) else {
        return;
    };
    let event = match event {
        EVENT_OBJECT_SHOW => Event::Shown(id),
        EVENT_OBJECT_HIDE => Event::Hidden(id),
        EVENT_OBJECT_DESTROY => Event::Destroyed(id),
        EVENT_SYSTEM_FOREGROUND => Event::Focused(id),
        EVENT_SYSTEM_MINIMIZESTART => Event::Minimized(id),
        EVENT_SYSTEM_MINIMIZEEND => Event::Restored(id),
        EVENT_SYSTEM_MOVESIZESTART => Event::MoveSizeStarted(id),
        EVENT_SYSTEM_MOVESIZEEND => Event::MoveSizeEnded(id),
        EVENT_OBJECT_CLOAKED => Event::Cloaked(id),
        EVENT_OBJECT_UNCLOAKED => Event::Uncloaked(id),
        EVENT_OBJECT_NAMECHANGE => Event::TitleChanged(id),
        EVENT_OBJECT_LOCATIONCHANGE => Event::Moved(id),
        _ => return,
    };
    // A window being dragged reports every step; one waiting report is enough.
    if matches!(event, Event::Moved(_)) && QUEUE.with_borrow(|queue| queue.contains(&event)) {
        return;
    }
    push(event);
}

/// Reports [`Event::Moved`] while it's alive. Every window move on the desktop wakes ripple while
/// it's on, so it's for watching a few windows for a short time, as for one to leave full screen.
#[derive(Debug)]
pub struct LocationWatch {
    hook: HWINEVENTHOOK,
}

impl LocationWatch {
    /// Starts watching, on the thread that calls [`run`]. `None` if Windows won't.
    #[must_use]
    pub fn start() -> Option<Self> {
        // SAFETY: the callback is a plain function; out-of-context hooks run it on this thread
        // while it waits for messages.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_win_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        (!hook.is_invalid()).then_some(Self { hook })
    }
}

impl Drop for LocationWatch {
    fn drop(&mut self) {
        // SAFETY: the hook came from SetWinEventHook and is removed once.
        let _ = unsafe { UnhookWinEvent(self.hook) };
    }
}

/// The message that wakes [`run`]'s loop when a callback queues an event. Callbacks run inside
/// `GetMessageW`, which doesn't return for them, so without it the event would wait for some
/// unrelated message.
const WM_WAKE: u32 = WM_APP + 1;

/// The message the Caps Lock hook's thread posts to [`run`]'s thread when a Hyper binding fires,
/// with the binding's id in `wParam`.
pub(crate) const WM_HYPER: u32 = WM_APP + 2;

/// The message the pointer hook's thread posts when the pointer moved.
pub(crate) const WM_POINTER: u32 = WM_APP + 6;

/// Queues an event for [`run`] and wakes its loop. Call it on the loop's thread.
pub(crate) fn push(event: Event) {
    let was_empty = QUEUE.with_borrow_mut(|queue| {
        let was_empty = queue.is_empty();
        queue.push_back(event);
        was_empty
    });
    if was_empty {
        // SAFETY: takes no arguments.
        let thread = unsafe { GetCurrentThreadId() };
        // SAFETY: posts a message with no pointers in it to this thread.
        let _ = unsafe { PostThreadMessageW(thread, WM_WAKE, WPARAM(0), LPARAM(0)) };
    }
}

/// Queues the event a thread message carries, if it's one of ripple's: a signal, a hotkey or a
/// Hyper binding. Returns whether it was.
fn queue_thread_message(message: &MSG) -> bool {
    let event = match message.message {
        WM_SIGNAL => u32::try_from(message.wParam.0).ok().map(Event::Signal),
        WM_HOTKEY | WM_HYPER => i32::try_from(message.wParam.0).ok().map(Event::Hotkey),
        WM_POINTER => {
            let (entered, moved) = crate::pointer::sample();
            QUEUE.with_borrow_mut(|queue| {
                if let Some(window) = entered {
                    queue.push_back(Event::PointerOver(window));
                }
                if let Some((x, y)) = moved {
                    queue.push_back(Event::PointerMoved(x, y));
                }
            });
            return true;
        }
        _ => None,
    };
    if let Some(event) = event {
        QUEUE.with_borrow_mut(|queue| queue.push_back(event));
    }
    event.is_some()
}

unsafe extern "system" fn on_modal_message(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && let Ok(address) = usize::try_from(lparam.0)
    {
        let message = std::ptr::with_exposed_provenance::<MSG>(address);
        // SAFETY: for a message filter hook with a code of zero or more, `lParam` points to the
        // message the modal loop just took, valid for this call.
        let message = unsafe { message.as_ref() };
        if let Some(message) = message
            && message.hwnd.is_invalid()
            && queue_thread_message(message)
        {
            return LRESULT(1);
        }
    }
    // SAFETY: passes the hook's own arguments on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Runs `modal`, which runs a modal loop such as a popup menu's, without losing ripple's thread
/// messages. A modal loop takes the thread's messages itself and drops those posted to no
/// window, which would lose signals, hotkeys and frame ticks; a message filter hook queues them
/// as [`run`] would, and once the loop ends, the events wait no longer.
pub(crate) fn modal<T>(modal: impl FnOnce() -> T) -> T {
    // SAFETY: takes no arguments.
    let thread = unsafe { GetCurrentThreadId() };
    // SAFETY: the hook is a plain function, on this thread only, removed below.
    let hook = unsafe { SetWindowsHookExW(WH_MSGFILTER, Some(on_modal_message), None, thread) };
    let result = modal();
    if let Ok(hook) = hook {
        // SAFETY: the hook was set above and is removed once.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
    if QUEUE.with_borrow(|queue| !queue.is_empty()) {
        // SAFETY: posts a message with no pointers in it to this thread.
        let _ = unsafe { PostThreadMessageW(thread, WM_WAKE, WPARAM(0), LPARAM(0)) };
    }
    result
}

/// Takes everything queued on this thread, for tests that run no loop.
#[cfg(test)]
pub(crate) fn take_queued() -> Vec<Event> {
    QUEUE.with_borrow_mut(|queue| queue.drain(..).collect())
}

/// A hotkey Windows refused, usually because another program or Windows itself owns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The hotkey.
    pub hotkey: Hotkey,
    /// Why.
    pub reason: String,
}

/// Hotkeys registered for this thread, unregistered when dropped.
#[derive(Debug, Default)]
pub struct Hotkeys {
    ids: Vec<i32>,
}

impl Hotkeys {
    /// Registers each hotkey under its id, which [`Event::Hotkey`] reports back. Call it on the
    /// thread that will call [`run`].
    pub fn register(hotkeys: &[(i32, Hotkey)]) -> (Self, Vec<Refused>) {
        let mut registered = Self::default();
        let mut refused = Vec::new();
        for &(id, ref hotkey) in hotkeys {
            let refuse = |reason: &str| Refused {
                hotkey: hotkey.clone(),
                reason: reason.to_owned(),
            };
            if hotkey.modifiers.contains(Modifiers::HYPER) {
                refused.push(refuse(
                    "Hyper is Caps Lock, which only the Caps Lock hook can see",
                ));
                continue;
            }
            let Some(key) = keys::virtual_key(hotkey.key_code) else {
                refused.push(refuse("Windows has no code for this key"));
                continue;
            };
            let modifiers = keys::hotkey_modifiers(hotkey.modifiers);
            // SAFETY: takes plain values; a null window sends WM_HOTKEY to this thread's queue.
            match unsafe { RegisterHotKey(None, id, modifiers, u32::from(key)) } {
                Ok(()) => registered.ids.push(id),
                Err(error) => refused.push(refuse(&error.message())),
            }
        }
        (registered, refused)
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        for &id in &self.ids {
            // SAFETY: takes plain values; `id` was registered on this thread.
            let _ = unsafe { UnregisterHotKey(None, id) };
        }
    }
}

/// The class of the hidden window that hears about display changes.
const LISTENER_CLASS: PCWSTR = w!("ripple.listener");
/// The timer that waits for a burst of display changes to settle.
const SETTLE_TIMER: usize = 1;
/// How long display changes have to stop, in milliseconds, before ripple looks again. Windows
/// sends several while a monitor connects.
const SETTLE_MS: u32 = 300;
/// `WM_SETTINGCHANGE`'s `wParam` when a work area changed.
const SPI_SETWORKAREA: usize = 0x2f;
/// System power broadcast (sleep and resume).
const WM_POWERBROADCAST: u32 = 0x0218;
/// System resumed from sleep automatically or by user activity.
const PBT_APMRESUMESUSPEND: usize = 0x07;
/// System resumed from a low-power state.
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

unsafe extern "system" fn on_listener_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let _ = std::panic::catch_unwind(|| {
        let settle = || {
            // SAFETY: takes plain values; the window is this thread's own.
            let _ = unsafe { SetTimer(Some(window), SETTLE_TIMER, SETTLE_MS, None) };
        };
        match message {
            WM_DISPLAYCHANGE => settle(),
            WM_SETTINGCHANGE if wparam.0 == SPI_SETWORKAREA => settle(),
            WM_POWERBROADCAST
                if matches!(wparam.0, PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC) =>
            {
                tracing::info!("system resumed from sleep; refreshing displays");
                settle();
            }
            WM_TIMER if wparam.0 == SETTLE_TIMER => {
                // SAFETY: takes plain values; the timer is this window's.
                let _ = unsafe { KillTimer(Some(window), SETTLE_TIMER) };
                push(Event::DisplaysChanged);
            }
            _ => {}
        }
    });
    // SAFETY: passes the message's own arguments on unchanged.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Creates the hidden window that hears about display changes. It's never shown, and ripple
/// never manages its own windows.
fn listener() -> Option<HWND> {
    // SAFETY: takes no pointers; a null name is this program's own module.
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_listener_message),
        hInstance: instance.into(),
        lpszClassName: LISTENER_CLASS,
        ..WNDCLASSW::default()
    };
    // SAFETY: `class` is fully set up, and its name is a static string. Registering twice fails
    // harmlessly, leaving the first registration.
    let _ = unsafe { RegisterClassW(&raw const class) };
    // SAFETY: the class was registered above; the names are static strings, and no parameter is
    // passed.
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            LISTENER_CLASS,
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
    };
    window
        .inspect_err(|error| tracing::warn!(%error, "ripple won't notice monitors changing"))
        .ok()
}

/// Whether ripple has cleaned up after [`run`] returned, for the console handler to wait on.
static FINISHED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// How long the console handler holds off Windows, which ends the process as soon as the handler
/// returns from a close, log-off or shutdown. Windows itself gives up after about five seconds.
const CLEANUP_TIME: Duration = Duration::from_secs(4);

/// Says the cleanup after [`run`] is done, so a console closing can let the process end.
pub fn finished() {
    let (done, changed) = &FINISHED;
    *done.lock().unwrap_or_else(PoisonError::into_inner) = true;
    changed.notify_all();
}

unsafe extern "system" fn on_console_ctrl(kind: u32) -> BOOL {
    let thread = LOOP_THREAD.load(Ordering::Acquire);
    // SAFETY: posts a message with no pointers in it.
    let posted = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
    // Ctrl+C and Ctrl+Break leave the process running, so the loop cleans up in its own time.
    // Closing the console, logging off and shutting down end it when this returns, so wait for
    // the cleanup.
    if posted.is_ok() && ![CTRL_C_EVENT, CTRL_BREAK_EVENT].contains(&kind) {
        let (done, changed) = &FINISHED;
        let guard = done.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = changed
            .wait_timeout_while(guard, CLEANUP_TIME, |done| !*done)
            .map_err(PoisonError::into_inner);
    }
    BOOL::from(posted.is_ok())
}

/// Runs the message loop, handing each event to `handle` until it returns [`Flow::Quit`] or
/// Ctrl+C is pressed in ripple's console.
pub fn run(mut handle: impl FnMut(Event) -> Flow) {
    // SAFETY: takes no arguments.
    LOOP_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    // SAFETY: the handler is a plain function that only posts a message.
    if let Err(error) = unsafe { SetConsoleCtrlHandler(Some(on_console_ctrl), true) } {
        tracing::warn!(%error, "Ctrl+C won't stop ripple cleanly");
    }
    let hooks: Vec<HWINEVENTHOOK> = HOOKED
        .iter()
        .map(|&(min, max)| {
            // SAFETY: the callback is a plain function; out-of-context hooks run it on this
            // thread while it waits for messages below.
            unsafe {
                SetWinEventHook(
                    min,
                    max,
                    None,
                    Some(on_win_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            }
        })
        .filter(|hook| !hook.is_invalid())
        .collect();
    let listener = listener();

    'outer: loop {
        let mut message = MSG::default();
        // SAFETY: `message` is a valid out pointer; this thread owns its queue.
        let got = unsafe { GetMessageW(&raw mut message, None, 0, 0) };
        if got.0 <= 0 {
            break;
        }
        if message.hwnd.is_invalid() {
            let _ = queue_thread_message(&message);
        }
        // SAFETY: `message` came from GetMessageW just above.
        let _ = unsafe { TranslateMessage(&raw const message) };
        // SAFETY: `message` came from GetMessageW just above.
        let _ = unsafe { DispatchMessageW(&raw const message) };
        while let Some(event) = QUEUE.with_borrow_mut(VecDeque::pop_front) {
            if handle(event) == Flow::Quit {
                break 'outer;
            }
        }
    }

    for hook in hooks {
        // SAFETY: each hook came from SetWinEventHook above and is removed once.
        let _ = unsafe { UnhookWinEvent(hook) };
    }
    if let Some(window) = listener {
        // SAFETY: the window was created on this thread above and is destroyed once.
        let _ = unsafe { DestroyWindow(window) };
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    /// The listener window `thread`'s loop made, if it's still there.
    fn listener_of(thread: u32) -> Option<HWND> {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};
        let mut after = None;
        loop {
            // SAFETY: the class name is a static string; `after` is a window found here or none.
            let window = unsafe { FindWindowExW(None, after, LISTENER_CLASS, None) }.ok()?;
            // SAFETY: takes a plain value; no out pointer is passed.
            if unsafe { GetWindowThreadProcessId(window, None) } == thread {
                return Some(window);
            }
            after = Some(window);
        }
    }

    /// Runs a loop on a thread of its own, sending every event `keep` picks back, and returns
    /// the loop's thread, a signaller that ends it with code 0, the events and the thread.
    fn spawn_loop(
        keep: fn(Event) -> bool,
    ) -> (
        u32,
        Signaller,
        std::sync::mpsc::Receiver<Event>,
        std::thread::JoinHandle<()>,
    ) {
        let (ready, started) = std::sync::mpsc::channel();
        let (sender, events) = std::sync::mpsc::channel();
        let looping = std::thread::spawn(move || {
            let signaller = Signaller::for_this_thread();
            // SAFETY: takes no arguments.
            let _ = ready.send((unsafe { GetCurrentThreadId() }, signaller));
            run(|event| {
                if event == Event::Signal(0) {
                    return Flow::Quit;
                }
                if keep(event) {
                    let _ = sender.send(event);
                }
                Flow::Continue
            });
        });
        let (thread, signaller) = started.recv_timeout(Duration::from_secs(5)).unwrap();
        (thread, signaller, events, looping)
    }

    #[test]
    fn a_burst_of_display_changes_arrives_as_one_event() {
        use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
        let (thread, signaller, seen, looping) =
            spawn_loop(|event| event == Event::DisplaysChanged);
        let window = (0..200)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(10));
                listener_of(thread)
            })
            .unwrap();
        for _ in 0..3 {
            // SAFETY: plain values to a window of this process.
            let _ = unsafe { SendMessageW(window, WM_DISPLAYCHANGE, None, None) };
        }
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(5)),
            Ok(Event::DisplaysChanged)
        );
        // Long enough for a second settle timer, if the burst had started one.
        std::thread::sleep(Duration::from_millis(700));
        assert!(signaller.signal(0));
        looping.join().unwrap();
        assert!(seen.try_recv().is_err(), "the burst came as one event");
        assert!(
            listener_of(thread).is_none(),
            "the window goes when the loop ends"
        );
    }

    #[test]
    fn another_thread_can_signal_the_loop() {
        let (_, signaller, seen, looping) = spawn_loop(|event| matches!(event, Event::Signal(_)));
        assert!(signaller.signal(1));
        assert!(signaller.signal(2));
        let wait = || seen.recv_timeout(Duration::from_secs(5));
        assert_eq!(wait(), Ok(Event::Signal(1)));
        assert_eq!(wait(), Ok(Event::Signal(2)));
        assert!(signaller.signal(0));
        looping.join().unwrap();
        assert!(!signaller.signal(3), "the thread is gone");
    }

    #[test]
    fn registers_a_free_hotkey_and_reports_keys_windows_cant_name() {
        let free = Hotkey::from_str("Ctrl + Alt + Shift + F19").unwrap();
        let unnamed = Hotkey::from_str("Alt + Fn").unwrap();
        let hyper = Hotkey::from_str("Hyper + F19").unwrap();
        let (registered, refused) =
            Hotkeys::register(&[(4, free), (5, unnamed.clone()), (6, hyper.clone())]);
        assert_eq!(registered.ids, vec![4], "refusals: {refused:?}");
        let refused: Vec<Hotkey> = refused.into_iter().map(|refusal| refusal.hotkey).collect();
        assert_eq!(refused, vec![unnamed, hyper]);
    }
}
