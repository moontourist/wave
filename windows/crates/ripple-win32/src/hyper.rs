//! A configurable Hyper key. A low-level hook takes one physical key away from Windows: held,
//! it makes the next key a Hyper binding; tapped alone, it does what the config says.
//!
//! Every key on the system waits for a low-level hook, and Windows removes hooks that keep it
//! waiting, so the hook gets a thread of its own that does nothing else. It decides and posts a
//! message to the event loop's thread; the loop does the work.
//!
//! Bound keys never reach apps, and neither do unbound ones pressed with Caps Lock held, so a
//! missed binding can't type a stray letter. Modifiers pass through, and pick between bindings:
//! `Hyper + H` and `Hyper + Shift + H` are different. Windows doesn't send an elevated app's keys
//! to a hook in a normal process, so Hyper does nothing while one is focused, unless ripple runs
//! elevated too.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use ripple_core::hotkey::{Hotkey, Modifiers};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

use crate::events::WM_HYPER;
use crate::keys;

/// Caps Lock's virtual-key code.
const CAPS_LOCK: u32 = 0x14;

pub use moontourist_theme::session::{Hyper, ready as suite_ready};

fn source_code(source: Hyper) -> u32 {
    match source {
        Hyper::CapsLock => CAPS_LOCK,
        Hyper::Menu => 0x5d,
        Hyper::ScrollLock => 0x91,
        Hyper::F13 => 0x7c,
    }
}
/// Escape's virtual-key code.
const ESCAPE: u16 = 0x1b;
/// A key code Windows leaves unassigned. Pressing it while Alt or Win is held keeps their release
/// from opening an app's menu bar or the Start menu, since they no longer look tapped alone.
const MASK: u16 = 0xe8;
/// Marks key presses ripple sends itself, so the hook lets them through. Presses other programs
/// send, such as `AutoHotkey` scripts, still count.
const OWN_INPUT: usize = 0x5249_5050;
/// How long, in milliseconds, Caps Lock can look held with no key event at all before ripple
/// decides it missed the release, as happens across Ctrl+Alt+Del or the lock screen. Without it, a
/// missed release would keep every key from apps.
const STALE_AFTER: u32 = 5_000;

/// What tapping Caps Lock on its own does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    /// Turns Caps Lock on or off.
    CapsLock,
    /// Presses Escape.
    Escape,
    /// Nothing.
    Nothing,
}

/// What the hook does with one key event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    /// Let it through to apps.
    Pass,
    /// Keep it from apps.
    Swallow,
    /// Keep it from apps and run the binding with this id.
    Fire(i32),
    /// Keep it from apps and do the tap action.
    Tap,
}

/// Whether a key is a modifier, which passes through while Caps Lock is held.
fn is_modifier(vk: u32) -> bool { matches!(vk, 0x10..=0x12 | 0xa0..=0xa5 | 0x5b | 0x5c) }

/// The hook's state: which keys are bound, and what Caps Lock is doing.
#[derive(Debug, Default)]
struct Caps {
    source: Hyper,
    /// Binding ids by key and the modifier families held with Caps Lock.
    bindings: HashMap<(u32, Modifiers), i32>,
    tap: Option<Tap>,
    /// The event loop's thread, which bindings are posted to.
    target: u32,
    /// Caps Lock is down.
    held: bool,
    /// Another key was pressed while Caps Lock was down, so releasing it isn't a tap.
    used: bool,
    /// When the last key event came while Caps Lock was held, in the hook's milliseconds.
    last: u32,
    /// Keys whose press was kept from apps, so their release is too.
    swallowed: HashSet<u32>,
}

impl Caps {
    /// Decides one key event. `held` is the modifier families down at the time, and `now` the
    /// event's time in milliseconds.
    fn key(&mut self, vk: u32, down: bool, held: Modifiers, now: u32) -> Decision {
        if self.held && now.wrapping_sub(self.last) > STALE_AFTER {
            self.held = false;
        }
        if vk == source_code(self.source) {
            if down {
                if !self.held {
                    self.held = true;
                    self.used = false;
                }
                self.last = now;
                return Decision::Swallow;
            }
            let was_held = self.held;
            self.held = false;
            return if self.used || !was_held {
                Decision::Swallow
            } else {
                Decision::Tap
            };
        }
        if !down {
            return if self.swallowed.remove(&vk) {
                Decision::Swallow
            } else {
                Decision::Pass
            };
        }
        if !self.held || is_modifier(vk) {
            return Decision::Pass;
        }
        self.used = true;
        self.last = now;
        // A held key repeats; like the other hotkeys, a binding fires once per press.
        let first = self.swallowed.insert(vk);
        match self.bindings.get(&(vk, held)) {
            Some(&id) if first => Decision::Fire(id),
            Some(_) | None => Decision::Swallow,
        }
    }
}

thread_local! {
    static CAPS: RefCell<Option<Caps>> = const { RefCell::new(None) };
}

/// Presses and releases `vk`, marked as ripple's own so the hook passes it.
fn press(vk: u16) {
    let event = |flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OWN_INPUT,
            },
        },
    };
    let inputs = [event(KEYBD_EVENT_FLAGS(0)), event(KEYEVENTF_KEYUP)];
    let size = i32::try_from(size_of::<INPUT>()).unwrap_or(0);
    // SAFETY: two fully initialized INPUTs, with their size.
    let _ = unsafe { SendInput(&inputs, size) };
}

/// Whether Caps Lock is currently held as Hyper, visible across threads.
static HYPER_HELD: AtomicBool = AtomicBool::new(false);

/// Whether any modifier key (Shift, Ctrl, Alt, Win, or Caps Lock as Hyper) is currently held.
#[must_use]
pub fn any_modifier_held() -> bool {
    held_modifiers() != Modifiers::empty() || HYPER_HELD.load(Ordering::Acquire)
}

/// The modifier families down right now, Hyper aside. Inside the hook this is the state before
/// the event being decided, which is what a non-modifier key needs.
#[must_use]
pub fn held_modifiers() -> Modifiers {
    let down = |vk: i32| {
        // SAFETY: takes a plain value.
        let state = unsafe { GetAsyncKeyState(vk) };
        state < 0
    };
    let mut held = Modifiers::empty();
    for (vks, family) in [
        (&[0x10][..], Modifiers::SHIFT),
        (&[0x11][..], Modifiers::CONTROL),
        (&[0x12][..], Modifiers::ALT),
        (&[0x5b, 0x5c][..], Modifiers::META),
    ] {
        if vks.iter().any(|&vk| down(vk)) {
            held.insert(family);
        }
    }
    held
}

fn is_key_down(wparam: WPARAM) -> bool {
    [WM_KEYDOWN, WM_SYSKEYDOWN]
        .iter()
        .any(|&message| usize::try_from(message).is_ok_and(|m| m == wparam.0))
}

/// Decides a key event the hook was handed, doing whatever the decision needs. Returns whether
/// to keep the event from apps.
fn decide(info: &KBDLLHOOKSTRUCT, down: bool) -> bool {
    if info.dwExtraInfo == OWN_INPUT {
        return false;
    }
    let needs_modifiers = down
        && CAPS.with_borrow(|state| {
            state.as_ref().is_some_and(|caps| {
                caps.held && info.vkCode != source_code(caps.source) && !is_modifier(info.vkCode)
            })
        });
    let held = if needs_modifiers {
        held_modifiers()
    } else {
        Modifiers::empty()
    };
    let decided = CAPS.with_borrow_mut(|caps| {
        caps.as_mut().map(|caps| {
            let decision = caps.key(info.vkCode, down, held, info.time);
            HYPER_HELD.store(caps.held, Ordering::Release);
            (decision, caps.tap, caps.target)
        })
    });
    let Some((decision, tap, target)) = decided else {
        return false;
    };
    if down
        && matches!(decision, Decision::Fire(_) | Decision::Swallow)
        && (held.intersects(Modifiers::ALT) || held.intersects(Modifiers::META))
    {
        press(MASK);
    }
    match decision {
        Decision::Pass => false,
        Decision::Swallow => true,
        Decision::Fire(id) => {
            let id = usize::try_from(id).unwrap_or_default();
            // SAFETY: posts a message with no pointers in it.
            let _ = unsafe { PostThreadMessageW(target, WM_HYPER, WPARAM(id), LPARAM(0)) };
            true
        }
        Decision::Tap => {
            match tap {
                Some(Tap::CapsLock) => press(u16::try_from(CAPS_LOCK).unwrap_or_default()),
                Some(Tap::Escape) => press(ESCAPE),
                Some(Tap::Nothing) | None => {}
            }
            true
        }
    }
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if i32::try_from(HC_ACTION).is_ok_and(|action| action == code)
        && let Ok(address) = usize::try_from(lparam.0)
    {
        let info = std::ptr::with_exposed_provenance::<KBDLLHOOKSTRUCT>(address);
        // SAFETY: for HC_ACTION, Windows passes a valid KBDLLHOOKSTRUCT for the call's length.
        let info = unsafe { info.as_ref() };
        if info.is_some_and(|info| decide(info, is_key_down(wparam))) {
            return LRESULT(1);
        }
    }
    // SAFETY: passes the hook's own arguments on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Installs the hook on the calling thread and runs its messages until told to quit.
fn hook_thread(caps: Caps, ready: &mpsc::Sender<windows::core::Result<u32>>) {
    CAPS.set(Some(caps));
    // SAFETY: takes no pointers; a null name is this program's own module.
    let hook = unsafe { GetModuleHandleW(None) }.and_then(|module| {
        // SAFETY: the callback is a plain function; for a low-level hook, Windows calls it on
        // this thread while it waits for messages below.
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(module.into()), 0) }
    });
    let hook = match hook {
        Ok(hook) => hook,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    // SAFETY: takes no arguments.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    let mut message = MSG::default();
    // SAFETY: `message` is a valid out pointer; this thread owns its queue. Hook calls happen
    // inside the wait; the only message posted here is WM_QUIT.
    while unsafe { GetMessageW(&raw mut message, None, 0, 0) }.0 > 0 {}
    // SAFETY: the hook came from SetWindowsHookExW above and is removed once.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
}

/// The error for a hook thread that couldn't start or report back.
fn thread_error(message: &str) -> windows::core::Error {
    windows::core::Error::new(windows::core::HRESULT(-1), message)
}

/// Caps Lock as Hyper, for as long as this lives.
#[derive(Debug)]
pub struct HyperKey {
    thread: u32,
    handle: Option<JoinHandle<()>>,
}

impl HyperKey {
    /// Takes over Caps Lock. Each binding is a hotkey with `Hyper` among its modifiers. When its
    /// key is pressed with Caps Lock and exactly its other modifiers held, the thread calling this
    /// gets [`crate::events::Event::Hotkey`] with the binding's id, so call it on the thread that
    /// runs [`crate::events::run`]. Bindings for keys Windows has no code for are left out.
    ///
    /// # Errors
    ///
    /// When Windows won't install the hook, or its thread won't start.
    pub fn install(bindings: &[(i32, Hotkey)], tap: Tap) -> windows::core::Result<Self> {
        Self::install_source(bindings, tap, Hyper::CapsLock)
    }

    /// Capture a physical key for the lifetime of the existing hook.
    ///
    /// # Errors
    ///
    /// Returns the hook installation or thread startup error.
    pub fn install_source(
        bindings: &[(i32, Hotkey)],
        tap: Tap,
        source: Hyper,
    ) -> windows::core::Result<Self> {
        let bindings = bindings
            .iter()
            .filter_map(|(id, hotkey)| {
                let vk = keys::virtual_key(hotkey.key_code)?;
                Some(((u32::from(vk), hotkey.modifiers.families().without_hyper()), *id))
            })
            .collect();
        // SAFETY: takes no arguments.
        let target = unsafe { GetCurrentThreadId() };
        let caps = Caps {
            source,
            bindings,
            tap: Some(tap),
            target,
            ..Caps::default()
        };
        let (ready, started) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("ripple-hyper".to_owned())
            .spawn(move || hook_thread(caps, &ready))
            .map_err(|error| thread_error(&error.to_string()))?;
        let thread = started.recv().map_err(|_| thread_error("the hook thread stopped"))??;
        Ok(Self { thread, handle: Some(handle) })
    }
}

impl Drop for HyperKey {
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
    use std::str::FromStr;

    use super::*;

    const H: u32 = 0x48;
    const J: u32 = 0x4a;
    const SHIFT: u32 = 0xa0;

    fn none() -> Modifiers { Modifiers::empty() }

    fn caps(tap: Tap) -> Caps {
        Caps {
            bindings: HashMap::from([((H, none()), 7), ((H, Modifiers::SHIFT), 8)]),
            tap: Some(tap),
            ..Caps::default()
        }
    }

    #[test]
    fn suite_keys_only_take_over_the_selected_source() {
        for key in Hyper::ALL {
            let mut state = caps(Tap::Nothing);
            state.source = key;
            let vk = source_code(key);
            if key != Hyper::CapsLock {
                assert_eq!(state.key(CAPS_LOCK, true, none(), 0), Decision::Pass);
                assert_eq!(state.key(CAPS_LOCK, false, none(), 1), Decision::Pass);
            }
            assert_eq!(state.key(vk, true, none(), 2), Decision::Swallow);
            assert_eq!(state.key(H, true, none(), 3), Decision::Fire(7));
            assert_eq!(state.key(H, true, none(), 4), Decision::Swallow);
            assert_eq!(state.key(vk, false, none(), 5), Decision::Swallow);
            assert_eq!(state.key(H, false, none(), 6), Decision::Swallow);
            assert_eq!(state.key(H, true, none(), 7), Decision::Pass);
        }
    }

    #[test]
    fn a_held_caps_lock_fires_bindings_once_and_keeps_keys_from_apps() {
        let mut caps = caps(Tap::CapsLock);
        assert_eq!(caps.key(CAPS_LOCK, true, none(), 0), Decision::Swallow);
        assert_eq!(
            caps.key(CAPS_LOCK, true, none(), 30),
            Decision::Swallow,
            "repeat"
        );
        assert_eq!(caps.key(H, true, none(), 40), Decision::Fire(7));
        assert_eq!(caps.key(H, true, none(), 70), Decision::Swallow, "repeat");
        assert_eq!(caps.key(H, false, none(), 80), Decision::Swallow);
        assert_eq!(caps.key(J, true, none(), 90), Decision::Swallow, "unbound");
        assert_eq!(caps.key(J, false, none(), 95), Decision::Swallow);
        assert_eq!(caps.key(SHIFT, true, none(), 100), Decision::Pass);
        assert_eq!(caps.key(H, true, Modifiers::SHIFT, 110), Decision::Fire(8));
        assert_eq!(caps.key(H, false, none(), 120), Decision::Swallow);
        assert_eq!(caps.key(SHIFT, false, none(), 130), Decision::Pass);
        assert_eq!(
            caps.key(H, true, Modifiers::CONTROL, 140),
            Decision::Swallow,
            "no Hyper + Ctrl + H binding"
        );
        assert_eq!(caps.key(H, false, none(), 150), Decision::Swallow);
        assert_eq!(
            caps.key(CAPS_LOCK, false, none(), 160),
            Decision::Swallow,
            "not a tap"
        );
        assert_eq!(caps.key(H, true, none(), 170), Decision::Pass, "Caps Lock is up");
    }

    #[test]
    fn a_tap_alone_does_the_tap_action() {
        let mut caps = caps(Tap::Escape);
        assert_eq!(caps.key(CAPS_LOCK, true, none(), 0), Decision::Swallow);
        assert_eq!(caps.key(CAPS_LOCK, false, none(), 10), Decision::Tap);
        assert_eq!(caps.key(CAPS_LOCK, true, none(), 20), Decision::Swallow);
        assert_eq!(caps.key(SHIFT, true, none(), 30), Decision::Pass);
        assert_eq!(
            caps.key(CAPS_LOCK, false, none(), 40),
            Decision::Tap,
            "a modifier doesn't use it"
        );
    }

    #[test]
    fn a_missed_release_stops_counting_after_a_while() {
        let mut caps = caps(Tap::CapsLock);
        assert_eq!(
            caps.key(CAPS_LOCK, true, none(), u32::MAX - 10),
            Decision::Swallow
        );
        assert_eq!(
            caps.key(J, true, none(), 100),
            Decision::Swallow,
            "the clock wrapped, 111 ms on"
        );
        assert_eq!(caps.key(J, false, none(), 120), Decision::Swallow);
        // Locked out: the release went to the secure desktop.
        assert_eq!(caps.key(J, true, none(), 60_000), Decision::Pass);
        assert_eq!(
            caps.key(CAPS_LOCK, false, none(), 61_000),
            Decision::Swallow,
            "not a tap"
        );
    }

    #[test]
    fn a_key_held_before_caps_lock_is_released_normally() {
        let mut caps = caps(Tap::Nothing);
        assert_eq!(caps.key(J, true, none(), 0), Decision::Pass);
        assert_eq!(caps.key(CAPS_LOCK, true, none(), 10), Decision::Swallow);
        assert_eq!(caps.key(J, false, none(), 20), Decision::Pass);
    }

    /// Presses or releases `vk` as if typed: unmarked, so the hook treats it as the user's.
    fn type_key(vk: u16, up: bool) -> u32 {
        let flags = if up {
            KEYEVENTF_KEYUP
        } else {
            KEYBD_EVENT_FLAGS(0)
        };
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let size = i32::try_from(size_of::<INPUT>()).unwrap();
        // SAFETY: one fully initialized INPUT, with its size.
        unsafe { SendInput(&[input], size) }
    }

    fn caps_lock_is_on() -> bool {
        // SAFETY: takes a plain value.
        let state = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x14) };
        state & 1 == 1
    }

    /// Collects the bindings the hook's thread posts here over half a second.
    fn fired() -> Vec<usize> {
        use windows::Win32::UI::WindowsAndMessaging::{PM_REMOVE, PeekMessageW};
        let mut fired = Vec::new();
        for _ in 0..50 {
            let mut message = MSG::default();
            // SAFETY: `message` is a valid out pointer; this thread owns its queue.
            while unsafe { PeekMessageW(&raw mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                if message.message == WM_HYPER {
                    fired.push(message.wParam.0);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        fired
    }

    /// The real hook, fed real key presses. F19 is bound because no app uses it: if the hook
    /// failed, the presses would land somewhere harmless.
    #[test]
    fn the_hook_turns_caps_lock_and_a_key_into_a_binding() {
        const F19: u16 = 0x82;
        let before = caps_lock_is_on();
        let binding = Hotkey::from_str("Hyper + F19").unwrap();
        let hyper = HyperKey::install(&[(9, binding)], Tap::Nothing).unwrap();
        let sent: u32 = [(0x14, false), (F19, false), (F19, true), (0x14, true)]
            .into_iter()
            .map(|(vk, up)| type_key(vk, up))
            .sum();
        if sent == 0 {
            // No input desktop, as on some CI machines: nothing to test against.
            return;
        }
        let fired = fired();
        drop(hyper);
        if caps_lock_is_on() != before {
            // Put it back before failing, so the test leaves the keyboard as it found it.
            press(0x14);
        }
        assert_eq!(fired, vec![9]);
        assert_eq!(
            caps_lock_is_on(),
            before,
            "a tap with Tap::Nothing must not toggle Caps Lock"
        );
    }
}
