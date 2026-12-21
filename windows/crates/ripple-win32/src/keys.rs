//! ripple's key names as Windows virtual-key codes, and hotkey modifiers as `RegisterHotKey` flags.

use ripple_core::hotkey::{KeyCode, Modifiers};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};

/// The virtual-key code for a key, by its position on a US keyboard. `None` for keys Windows
/// has no code for, such as Apple's `Fn`.
#[expect(clippy::too_many_lines, reason = "one table row per key")]
pub fn virtual_key(key: KeyCode) -> Option<u16> {
    use KeyCode as K;
    let code = match key {
        K::KeyA => 0x41,
        K::KeyB => 0x42,
        K::KeyC => 0x43,
        K::KeyD => 0x44,
        K::KeyE => 0x45,
        K::KeyF => 0x46,
        K::KeyG => 0x47,
        K::KeyH => 0x48,
        K::KeyI => 0x49,
        K::KeyJ => 0x4a,
        K::KeyK => 0x4b,
        K::KeyL => 0x4c,
        K::KeyM => 0x4d,
        K::KeyN => 0x4e,
        K::KeyO => 0x4f,
        K::KeyP => 0x50,
        K::KeyQ => 0x51,
        K::KeyR => 0x52,
        K::KeyS => 0x53,
        K::KeyT => 0x54,
        K::KeyU => 0x55,
        K::KeyV => 0x56,
        K::KeyW => 0x57,
        K::KeyX => 0x58,
        K::KeyY => 0x59,
        K::KeyZ => 0x5a,
        K::Digit0 => 0x30,
        K::Digit1 => 0x31,
        K::Digit2 => 0x32,
        K::Digit3 => 0x33,
        K::Digit4 => 0x34,
        K::Digit5 => 0x35,
        K::Digit6 => 0x36,
        K::Digit7 => 0x37,
        K::Digit8 => 0x38,
        K::Digit9 => 0x39,
        K::Semicolon => 0xba,
        K::Equal => 0xbb,
        K::Comma => 0xbc,
        K::Minus => 0xbd,
        K::Period => 0xbe,
        K::Slash => 0xbf,
        K::Backquote => 0xc0,
        K::BracketLeft => 0xdb,
        K::Backslash => 0xdc,
        K::BracketRight => 0xdd,
        K::Quote => 0xde,
        K::IntlBackslash => 0xe2,
        K::Backspace => 0x08,
        K::Tab => 0x09,
        K::Enter | K::NumpadEnter => 0x0d,
        K::CapsLock => 0x14,
        K::Lang1 => 0x15,
        K::Lang2 => 0x19,
        K::Escape => 0x1b,
        K::Space => 0x20,
        K::PageUp => 0x21,
        K::PageDown => 0x22,
        K::End => 0x23,
        K::Home => 0x24,
        K::ArrowLeft => 0x25,
        K::ArrowUp => 0x26,
        K::ArrowRight => 0x27,
        K::ArrowDown => 0x28,
        K::Insert => 0x2d,
        K::Delete => 0x2e,
        K::MetaLeft => 0x5b,
        K::MetaRight => 0x5c,
        K::ContextMenu => 0x5d,
        K::Numpad0 => 0x60,
        K::Numpad1 => 0x61,
        K::Numpad2 => 0x62,
        K::Numpad3 => 0x63,
        K::Numpad4 => 0x64,
        K::Numpad5 => 0x65,
        K::Numpad6 => 0x66,
        K::Numpad7 => 0x67,
        K::Numpad8 => 0x68,
        K::Numpad9 => 0x69,
        K::NumpadMultiply => 0x6a,
        K::NumpadAdd => 0x6b,
        K::NumpadComma => 0x6c,
        K::NumpadSubtract => 0x6d,
        K::NumpadDecimal => 0x6e,
        K::NumpadDivide => 0x6f,
        K::F1 => 0x70,
        K::F2 => 0x71,
        K::F3 => 0x72,
        K::F4 => 0x73,
        K::F5 => 0x74,
        K::F6 => 0x75,
        K::F7 => 0x76,
        K::F8 => 0x77,
        K::F9 => 0x78,
        K::F10 => 0x79,
        K::F11 => 0x7a,
        K::F12 => 0x7b,
        K::F13 => 0x7c,
        K::F14 => 0x7d,
        K::F15 => 0x7e,
        K::F16 => 0x7f,
        K::F17 => 0x80,
        K::F18 => 0x81,
        K::F19 => 0x82,
        K::F20 => 0x83,
        K::NumLock => 0x90,
        K::ShiftLeft => 0xa0,
        K::ShiftRight => 0xa1,
        K::ControlLeft => 0xa2,
        K::ControlRight => 0xa3,
        K::AltLeft => 0xa4,
        K::AltRight => 0xa5,
        K::AudioVolumeMute => 0xad,
        K::AudioVolumeDown => 0xae,
        K::AudioVolumeUp => 0xaf,
        K::Fn | K::NumpadEqual | K::IntlYen | K::IntlRo => return None,
    };
    Some(code)
}

/// `RegisterHotKey`'s flags for a set of modifiers. It can't tell left from right, so `AltLeft`
/// registers as either Alt; held-down repeats don't fire again.
pub fn hotkey_modifiers(modifiers: Modifiers) -> HOT_KEY_MODIFIERS {
    let mut flags = MOD_NOREPEAT;
    for (family, flag) in [
        (Modifiers::ALT, MOD_ALT),
        (Modifiers::CONTROL, MOD_CONTROL),
        (Modifiers::SHIFT, MOD_SHIFT),
        (Modifiers::META, MOD_WIN),
    ] {
        if modifiers.intersects(family) {
            flags |= flag;
        }
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_and_digits_use_their_ascii_codes() {
        assert_eq!(virtual_key(KeyCode::KeyH), Some(u16::from(b'H')));
        assert_eq!(virtual_key(KeyCode::Digit3), Some(u16::from(b'3')));
        assert_eq!(virtual_key(KeyCode::Fn), None);
    }

    #[test]
    fn either_side_of_a_modifier_registers_the_modifier() {
        let mut modifiers = Modifiers::ALT_LEFT;
        modifiers.insert(Modifiers::SHIFT);
        assert_eq!(hotkey_modifiers(modifiers), MOD_NOREPEAT | MOD_ALT | MOD_SHIFT);
    }
}
