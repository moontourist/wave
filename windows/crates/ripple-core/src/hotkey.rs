//! Hotkeys: modifiers, key names and the text form config files use, such as `Alt + H`.
//!
//! Keys are named by their position on a US keyboard, like the web's `KeyboardEvent.code`. The
//! platform maps them to its own key codes and fills in the keyboard layout's characters.

use std::collections::HashMap as StdHashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::{LazyLock, RwLock};

use anyhow::anyhow;
use serde::{Deserialize, Serialize};

/// Bitmask of keyboard modifier keys, distinguishing left/right sides as well as generic families
/// and [`Modifiers::HYPER`].
#[derive(Serialize, Deserialize, Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub struct Modifiers(u16);

impl Modifiers {
    /// Either Alt / Option key.
    pub const ALT: Modifiers = Modifiers(0b0011_0000);
    /// Left Alt / Option key.
    pub const ALT_LEFT: Modifiers = Modifiers(0b0001_0000);
    /// Right Alt / Option key.
    pub const ALT_RIGHT: Modifiers = Modifiers(0b0010_0000);
    /// Either Control key.
    pub const CONTROL: Modifiers = Modifiers(0b0000_1100);
    /// Left Control key.
    pub const CONTROL_LEFT: Modifiers = Modifiers(0b0000_0100);
    /// Right Control key.
    pub const CONTROL_RIGHT: Modifiers = Modifiers(0b0000_1000);
    /// A modifier of its own, beside the four: holding Caps Lock. No app's shortcut uses it, so
    /// `Hyper + H` can't collide with one, and `Hyper + Shift + H` is a different binding.
    pub const HYPER: Modifiers = Modifiers(0b1_0000_0000);
    /// Either Meta / Windows / Command key.
    pub const META: Modifiers = Modifiers(0b1100_0000);
    /// Left Meta / Windows / Command key.
    pub const META_LEFT: Modifiers = Modifiers(0b0100_0000);
    /// Right Meta / Windows / Command key.
    pub const META_RIGHT: Modifiers = Modifiers(0b1000_0000);
    /// Either Shift key.
    pub const SHIFT: Modifiers = Modifiers(0b0000_0011);
    /// Left Shift key.
    pub const SHIFT_LEFT: Modifiers = Modifiers(0b0000_0001);
    /// Right Shift key.
    pub const SHIFT_RIGHT: Modifiers = Modifiers(0b0000_0010);

    /// Returns a bitmask with no modifiers set.
    #[must_use]
    pub fn empty() -> Self { Modifiers(0) }

    /// Returns whether all modifier bits in `other` are present in `self`.
    #[must_use]
    pub fn contains(&self, other: Modifiers) -> bool { (self.0 & other.0) == other.0 }

    /// Returns whether any modifier bit in `other` is present in `self`.
    #[must_use]
    pub fn intersects(&self, other: Modifiers) -> bool { (self.0 & other.0) != 0 }

    /// Adds all modifier bits in `other` to `self`.
    pub fn insert(&mut self, other: Modifiers) { self.0 |= other.0; }

    /// Clears all modifier bits in `other` from `self`.
    pub fn remove(&mut self, other: Modifiers) { self.0 &= !other.0; }

    /// Returns whether `self` includes any generic (both-sides) modifier family.
    #[must_use]
    pub fn has_generic_modifiers(&self) -> bool {
        MOD_FAMILIES.iter().any(|m| self.contains(m.generic))
    }

    /// Widens each left/right modifier to its whole family, so `AltRight` becomes `Alt`.
    #[must_use]
    pub fn families(&self) -> Modifiers {
        let bits = MOD_FAMILIES
            .iter()
            .filter(|m| self.intersects(m.generic))
            .fold(self.0 & Modifiers::HYPER.0, |bits, m| bits | m.generic.0);

        Modifiers(bits)
    }

    /// Number of modifier families present, counting left and right as one.
    pub fn family_count(&self) -> usize {
        MOD_FAMILIES.iter().filter(|m| self.intersects(m.generic)).count()
            + usize::from(self.contains(Modifiers::HYPER))
    }

    /// The same modifiers without Hyper.
    #[must_use]
    pub fn without_hyper(&self) -> Modifiers { Modifiers(self.0 & !Modifiers::HYPER.0) }

    /// Expands generic modifier families into every concrete left/right combination they match.
    #[must_use]
    pub fn expand_to_specific(&self) -> Vec<Modifiers> {
        let mut variants = vec![Modifiers(self.0 & Modifiers::HYPER.0)];

        for m in MOD_FAMILIES {
            let has_generic = self.contains(m.generic);
            let has_left = self.contains(m.left);
            let has_right = self.contains(m.right);

            let left_allowed = has_left || has_generic;
            let right_allowed = has_right || has_generic;

            if left_allowed && right_allowed {
                let mut new_variants = Vec::with_capacity(variants.len() * 3);
                for v in &variants {
                    let mut vl = *v;
                    vl.insert(m.left);
                    new_variants.push(vl);

                    let mut vr = *v;
                    vr.insert(m.right);
                    new_variants.push(vr);

                    let mut vboth = *v;
                    vboth.insert(m.left);
                    vboth.insert(m.right);
                    new_variants.push(vboth);
                }
                variants = new_variants;
            } else if left_allowed {
                for v in &mut variants {
                    v.insert(m.left);
                }
            } else if right_allowed {
                for v in &mut variants {
                    v.insert(m.right);
                }
            }
        }

        variants
    }

    /// Parses a single modifier token (such as `"Alt"` or `"LShift"`) and inserts it into `self`,
    /// returning `true` when recognized.
    pub fn insert_from_token(&mut self, token: &str) -> bool {
        if let Some(mods) = modifier_from_token(token) {
            self.insert(mods);
            return true;
        }
        false
    }
}

impl fmt::Display for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<&str> = Vec::new();
        if self.contains(Modifiers::HYPER) {
            parts.push("Hyper");
        }

        for m in MOD_FAMILIES {
            let l = self.contains(m.left);
            let r = self.contains(m.right);

            match (l, r) {
                (true, true) => parts.push(m.name),
                (true, false) => parts.push(m.left_name),
                (false, true) => parts.push(m.right_name),
                (false, false) => {}
            }
        }

        write!(f, "{}", parts.join(" + "))
    }
}

#[derive(Clone, Copy)]
struct ModFamily {
    name: &'static str,
    left_name: &'static str,
    right_name: &'static str,

    generic: Modifiers,
    left: Modifiers,
    right: Modifiers,

    left_key: KeyCode,
    right_key: KeyCode,
}

const MOD_FAMILIES: &[ModFamily] = &[
    ModFamily {
        name: "Ctrl",
        left_name: "CtrlLeft",
        right_name: "CtrlRight",
        generic: Modifiers::CONTROL,
        left: Modifiers::CONTROL_LEFT,
        right: Modifiers::CONTROL_RIGHT,
        left_key: KeyCode::ControlLeft,
        right_key: KeyCode::ControlRight,
    },
    ModFamily {
        name: "Alt",
        left_name: "AltLeft",
        right_name: "AltRight",
        generic: Modifiers::ALT,
        left: Modifiers::ALT_LEFT,
        right: Modifiers::ALT_RIGHT,
        left_key: KeyCode::AltLeft,
        right_key: KeyCode::AltRight,
    },
    ModFamily {
        name: "Shift",
        left_name: "ShiftLeft",
        right_name: "ShiftRight",
        generic: Modifiers::SHIFT,
        left: Modifiers::SHIFT_LEFT,
        right: Modifiers::SHIFT_RIGHT,
        left_key: KeyCode::ShiftLeft,
        right_key: KeyCode::ShiftRight,
    },
    ModFamily {
        name: "Meta",
        left_name: "MetaLeft",
        right_name: "MetaRight",
        generic: Modifiers::META,
        left: Modifiers::META_LEFT,
        right: Modifiers::META_RIGHT,
        left_key: KeyCode::MetaLeft,
        right_key: KeyCode::MetaRight,
    },
];

fn normalize_token(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[derive(Copy, Clone)]
enum Side {
    Left,
    Right,
}

fn split_side(token: &str) -> (Option<Side>, &str) {
    if let Some(rest) = token.strip_prefix("left") {
        return (Some(Side::Left), rest);
    }
    if let Some(rest) = token.strip_prefix("right") {
        return (Some(Side::Right), rest);
    }
    if let Some(rest) = token.strip_suffix("left") {
        return (Some(Side::Left), rest);
    }
    if let Some(rest) = token.strip_suffix("right") {
        return (Some(Side::Right), rest);
    }
    if let Some(rest) = token.strip_prefix('l') {
        return (Some(Side::Left), rest);
    }
    if let Some(rest) = token.strip_prefix('r') {
        return (Some(Side::Right), rest);
    }
    (None, token)
}

fn modifier_from_token(token: &str) -> Option<Modifiers> {
    let t = normalize_token(token);
    if t == "hyper" {
        return Some(Modifiers::HYPER);
    }
    let (side, base) = split_side(&t);
    let family = match base {
        "alt" | "option" => MOD_FAMILIES.get(1)?,
        "ctrl" | "control" => MOD_FAMILIES.first()?,
        "shift" => MOD_FAMILIES.get(2)?,
        "meta" | "win" | "windows" | "super" | "cmd" | "command" => MOD_FAMILIES.get(3)?,
        _ => return None,
    };

    match side {
        None => Some(family.generic),
        Some(Side::Left) => Some(family.left),
        Some(Side::Right) => Some(family.right),
    }
}

/// Physical key identifier named by its US keyboard position (matching Web `KeyboardEvent.code`).
#[derive(Serialize, Deserialize, Debug, Copy, Clone, PartialEq, Eq, Hash)]
#[expect(
    missing_docs,
    reason = "121 self-descriptive W3C KeyboardEvent.code physical key variants"
)]
pub enum KeyCode {
    KeyA,
    KeyS,
    KeyD,
    KeyF,
    KeyH,
    KeyG,
    KeyZ,
    KeyX,
    KeyC,
    KeyV,
    IntlBackslash,
    KeyB,
    KeyQ,
    KeyW,
    KeyE,
    KeyR,
    KeyY,
    KeyT,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit6,
    Digit5,
    Equal,
    Digit9,
    Digit7,
    Minus,
    Digit8,
    Digit0,
    BracketRight,
    KeyO,
    KeyU,
    BracketLeft,
    KeyI,
    KeyP,
    Enter,
    KeyL,
    KeyJ,
    Quote,
    KeyK,
    Semicolon,
    Backslash,
    Comma,
    Slash,
    KeyN,
    KeyM,
    Period,
    Tab,
    Space,
    Backquote,
    Backspace,
    NumpadEnter,
    NumpadSubtract,
    Escape,
    MetaRight,
    MetaLeft,
    ShiftLeft,
    CapsLock,
    AltLeft,
    ControlLeft,
    ShiftRight,
    AltRight,
    ControlRight,
    Fn,
    F17,
    NumpadDecimal,
    NumpadMultiply,
    NumpadAdd,
    NumLock,
    AudioVolumeUp,
    AudioVolumeDown,
    AudioVolumeMute,
    NumpadDivide,
    F18,
    F19,
    NumpadEqual,
    Numpad0,
    Numpad1,
    Numpad2,
    Numpad3,
    Numpad4,
    Numpad5,
    Numpad6,
    Numpad7,
    F20,
    Numpad8,
    Numpad9,
    IntlYen,
    IntlRo,
    NumpadComma,
    F5,
    F6,
    F7,
    F3,
    F8,
    F9,
    Lang2,
    F11,
    Lang1,
    F13,
    F16,
    F14,
    F10,
    ContextMenu,
    F12,
    F15,
    Insert,
    Home,
    PageUp,
    Delete,
    F4,
    End,
    F2,
    PageDown,
    F1,
    ArrowLeft,
    ArrowRight,
    ArrowDown,
    ArrowUp,
}

impl fmt::Display for KeyCode {
    #[expect(
        clippy::too_many_lines,
        reason = "exhaustive Display table over every physical KeyCode variant"
    )]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use KeyCode::{
            AltLeft, AltRight, ArrowDown, ArrowLeft, ArrowRight, ArrowUp, AudioVolumeDown,
            AudioVolumeMute, AudioVolumeUp, Backquote, Backslash, Backspace, BracketLeft,
            BracketRight, CapsLock, Comma, ContextMenu, ControlLeft, ControlRight, Delete, Digit0,
            Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, End, Enter,
            Equal, Escape, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16,
            F17, F18, F19, F20, Fn, Home, Insert, IntlBackslash, IntlRo, IntlYen, KeyA, KeyB, KeyC,
            KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ,
            KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ, Lang1, Lang2, MetaLeft,
            MetaRight, Minus, NumLock, Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5,
            Numpad6, Numpad7, Numpad8, Numpad9, NumpadAdd, NumpadComma, NumpadDecimal,
            NumpadDivide, NumpadEnter, NumpadEqual, NumpadMultiply, NumpadSubtract, PageDown,
            PageUp, Period, Quote, Semicolon, ShiftLeft, ShiftRight, Slash, Space, Tab,
        };
        let s = match self {
            KeyA => "A",
            KeyS => "S",
            KeyD => "D",
            KeyF => "F",
            KeyH => "H",
            KeyG => "G",
            KeyZ => "Z",
            KeyX => "X",
            KeyC => "C",
            KeyV => "V",
            KeyB => "B",
            KeyQ => "Q",
            KeyW => "W",
            KeyE => "E",
            KeyR => "R",
            KeyY => "Y",
            KeyT => "T",
            Digit1 => "1",
            Digit2 => "2",
            Digit3 => "3",
            Digit4 => "4",
            Digit5 => "5",
            Digit6 => "6",
            Digit7 => "7",
            Digit8 => "8",
            Digit9 => "9",
            Digit0 => "0",
            ArrowLeft => "Left",
            ArrowRight => "Right",
            ArrowUp => "Up",
            ArrowDown => "Down",
            Tab => "Tab",
            Space => "Space",
            Enter => "Enter",
            Escape => "Escape",

            IntlBackslash => "IntlBackslash",
            Equal => "Equal",
            Minus => "Minus",
            BracketRight => "BracketRight",
            KeyO => "O",
            KeyU => "U",
            BracketLeft => "BracketLeft",
            KeyI => "I",
            KeyP => "P",
            KeyL => "L",
            KeyJ => "J",
            Quote => "Quote",
            KeyK => "K",
            Semicolon => "Semicolon",
            Backslash => "Backslash",
            Comma => "Comma",
            Slash => "Slash",
            KeyN => "N",
            KeyM => "M",
            Period => "Period",
            Backquote => "Backquote",
            Backspace => "Backspace",
            NumpadEnter => "NumpadEnter",
            NumpadSubtract => "NumpadSubtract",
            MetaRight => "MetaRight",
            MetaLeft => "MetaLeft",
            ShiftLeft => "ShiftLeft",
            CapsLock => "CapsLock",
            AltLeft => "AltLeft",
            ControlLeft => "ControlLeft",
            ShiftRight => "ShiftRight",
            AltRight => "AltRight",
            ControlRight => "ControlRight",
            Fn => "Fn",
            F17 => "F17",
            NumpadDecimal => "NumpadDecimal",
            NumpadMultiply => "NumpadMultiply",
            NumpadAdd => "NumpadAdd",
            NumLock => "NumLock",
            AudioVolumeUp => "VolumeUp",
            AudioVolumeDown => "VolumeDown",
            AudioVolumeMute => "Mute",
            NumpadDivide => "NumpadDivide",
            F18 => "F18",
            F19 => "F19",
            NumpadEqual => "NumpadEqual",
            Numpad0 => "Numpad0",
            Numpad1 => "Numpad1",
            Numpad2 => "Numpad2",
            Numpad3 => "Numpad3",
            Numpad4 => "Numpad4",
            Numpad5 => "Numpad5",
            Numpad6 => "Numpad6",
            Numpad7 => "Numpad7",
            F20 => "F20",
            Numpad8 => "Numpad8",
            Numpad9 => "Numpad9",
            IntlYen => "IntlYen",
            IntlRo => "IntlRo",
            NumpadComma => "NumpadComma",
            F5 => "F5",
            F6 => "F6",
            F7 => "F7",
            F3 => "F3",
            F8 => "F8",
            F9 => "F9",
            Lang2 => "Lang2",
            F11 => "F11",
            Lang1 => "Lang1",
            F13 => "F13",
            F16 => "F16",
            F14 => "F14",
            F10 => "F10",
            ContextMenu => "ContextMenu",
            F12 => "F12",
            F15 => "F15",
            Insert => "Insert",
            Home => "Home",
            PageUp => "PageUp",
            Delete => "Delete",
            F4 => "F4",
            End => "End",
            F2 => "F2",
            PageDown => "PageDown",
            F1 => "F1",
        };
        write!(f, "{s}")
    }
}

const F_KEYS: [KeyCode; 20] = [
    KeyCode::F1,
    KeyCode::F2,
    KeyCode::F3,
    KeyCode::F4,
    KeyCode::F5,
    KeyCode::F6,
    KeyCode::F7,
    KeyCode::F8,
    KeyCode::F9,
    KeyCode::F10,
    KeyCode::F11,
    KeyCode::F12,
    KeyCode::F13,
    KeyCode::F14,
    KeyCode::F15,
    KeyCode::F16,
    KeyCode::F17,
    KeyCode::F18,
    KeyCode::F19,
    KeyCode::F20,
];

impl KeyCode {
    /// Every key code, for exhaustive checks.
    ///
    /// Kept next to the enum so a new variant added without a `Display` arm is
    /// caught by `every_key_code_survives_a_display_round_trip` rather than by
    /// a user whose binding stopped working.
    pub const ALL: &'static [KeyCode] = &[
        KeyCode::KeyA,
        KeyCode::KeyS,
        KeyCode::KeyD,
        KeyCode::KeyF,
        KeyCode::KeyH,
        KeyCode::KeyG,
        KeyCode::KeyZ,
        KeyCode::KeyX,
        KeyCode::KeyC,
        KeyCode::KeyV,
        KeyCode::IntlBackslash,
        KeyCode::KeyB,
        KeyCode::KeyQ,
        KeyCode::KeyW,
        KeyCode::KeyE,
        KeyCode::KeyR,
        KeyCode::KeyY,
        KeyCode::KeyT,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit6,
        KeyCode::Digit5,
        KeyCode::Equal,
        KeyCode::Digit9,
        KeyCode::Digit7,
        KeyCode::Minus,
        KeyCode::Digit8,
        KeyCode::Digit0,
        KeyCode::BracketRight,
        KeyCode::KeyO,
        KeyCode::KeyU,
        KeyCode::BracketLeft,
        KeyCode::KeyI,
        KeyCode::KeyP,
        KeyCode::Enter,
        KeyCode::KeyL,
        KeyCode::KeyJ,
        KeyCode::Quote,
        KeyCode::KeyK,
        KeyCode::Semicolon,
        KeyCode::Backslash,
        KeyCode::Comma,
        KeyCode::Slash,
        KeyCode::KeyN,
        KeyCode::KeyM,
        KeyCode::Period,
        KeyCode::Tab,
        KeyCode::Space,
        KeyCode::Backquote,
        KeyCode::Backspace,
        KeyCode::NumpadEnter,
        KeyCode::NumpadSubtract,
        KeyCode::Escape,
        KeyCode::MetaRight,
        KeyCode::MetaLeft,
        KeyCode::ShiftLeft,
        KeyCode::CapsLock,
        KeyCode::AltLeft,
        KeyCode::ControlLeft,
        KeyCode::ShiftRight,
        KeyCode::AltRight,
        KeyCode::ControlRight,
        KeyCode::Fn,
        KeyCode::F17,
        KeyCode::NumpadDecimal,
        KeyCode::NumpadMultiply,
        KeyCode::NumpadAdd,
        KeyCode::NumLock,
        KeyCode::AudioVolumeUp,
        KeyCode::AudioVolumeDown,
        KeyCode::AudioVolumeMute,
        KeyCode::NumpadDivide,
        KeyCode::F18,
        KeyCode::F19,
        KeyCode::NumpadEqual,
        KeyCode::Numpad0,
        KeyCode::Numpad1,
        KeyCode::Numpad2,
        KeyCode::Numpad3,
        KeyCode::Numpad4,
        KeyCode::Numpad5,
        KeyCode::Numpad6,
        KeyCode::Numpad7,
        KeyCode::F20,
        KeyCode::Numpad8,
        KeyCode::Numpad9,
        KeyCode::IntlYen,
        KeyCode::IntlRo,
        KeyCode::NumpadComma,
        KeyCode::F5,
        KeyCode::F6,
        KeyCode::F7,
        KeyCode::F3,
        KeyCode::F8,
        KeyCode::F9,
        KeyCode::Lang2,
        KeyCode::F11,
        KeyCode::Lang1,
        KeyCode::F13,
        KeyCode::F16,
        KeyCode::F14,
        KeyCode::F10,
        KeyCode::ContextMenu,
        KeyCode::F12,
        KeyCode::F15,
        KeyCode::Insert,
        KeyCode::Home,
        KeyCode::PageUp,
        KeyCode::Delete,
        KeyCode::F4,
        KeyCode::End,
        KeyCode::F2,
        KeyCode::PageDown,
        KeyCode::F1,
        KeyCode::ArrowLeft,
        KeyCode::ArrowRight,
        KeyCode::ArrowDown,
        KeyCode::ArrowUp,
    ];
}

impl FromStr for KeyCode {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() {
            return Err(anyhow!("Unrecognized key token: <empty>"));
        }

        if s.chars().count() == 1 {
            if let Some(k) = keycode_from_char(s) {
                return Ok(k);
            }

            return Err(anyhow!("Unrecognized key token: {s}"));
        }

        let t = normalize_token(s);

        // function keys
        if let Some(rest) = t.strip_prefix('f')
            && let Ok(n) = rest.parse::<u8>()
            && let Some(&key) = usize::from(n).checked_sub(1).and_then(|i| F_KEYS.get(i))
        {
            return Ok(key);
        }

        let key = match t.as_str() {
            "left" | "arrowleft" => KeyCode::ArrowLeft,
            "right" | "arrowright" => KeyCode::ArrowRight,
            "up" | "arrowup" => KeyCode::ArrowUp,
            "down" | "arrowdown" => KeyCode::ArrowDown,

            "tab" => KeyCode::Tab,
            "space" => KeyCode::Space,
            "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Escape,
            "fn" => KeyCode::Fn,

            "backspace" | "backwarddelete" => KeyCode::Backspace,
            "capslock" => KeyCode::CapsLock,

            "shiftleft" => KeyCode::ShiftLeft,
            "shiftright" => KeyCode::ShiftRight,
            "controlleft" => KeyCode::ControlLeft,
            "controlright" => KeyCode::ControlRight,
            "altleft" => KeyCode::AltLeft,
            "altright" => KeyCode::AltRight,
            "metaleft" => KeyCode::MetaLeft,
            "metaright" => KeyCode::MetaRight,
            "intlbackslash" => KeyCode::IntlBackslash,
            "intlyen" => KeyCode::IntlYen,
            "intlro" => KeyCode::IntlRo,
            "lang1" => KeyCode::Lang1,
            "lang2" => KeyCode::Lang2,
            "contextmenu" | "menu" => KeyCode::ContextMenu,

            "volumeup" | "audiovolumeup" => KeyCode::AudioVolumeUp,
            "volumedown" | "audiovolumedown" => KeyCode::AudioVolumeDown,
            "mute" | "audiovolumemute" => KeyCode::AudioVolumeMute,

            "numpad0" | "kp0" => KeyCode::Numpad0,
            "numpad1" | "kp1" => KeyCode::Numpad1,
            "numpad2" | "kp2" => KeyCode::Numpad2,
            "numpad3" | "kp3" => KeyCode::Numpad3,
            "numpad4" | "kp4" => KeyCode::Numpad4,
            "numpad5" | "kp5" => KeyCode::Numpad5,
            "numpad6" | "kp6" => KeyCode::Numpad6,
            "numpad7" | "kp7" => KeyCode::Numpad7,
            "numpad8" | "kp8" => KeyCode::Numpad8,
            "numpad9" | "kp9" => KeyCode::Numpad9,
            "numpadenter" | "kpenter" => KeyCode::NumpadEnter,
            "numpadadd" | "kpplus" => KeyCode::NumpadAdd,
            "numpadsubtract" | "kpminus" => KeyCode::NumpadSubtract,
            "numpadmultiply" | "kpmultiply" => KeyCode::NumpadMultiply,
            "numpaddivide" | "kpdivide" => KeyCode::NumpadDivide,
            "numpaddecimal" | "kpdecimal" => KeyCode::NumpadDecimal,
            "numpadequal" | "kpequal" => KeyCode::NumpadEqual,
            "numpadcomma" | "kpcomma" => KeyCode::NumpadComma,
            "numlock" | "numpadclear" => KeyCode::NumLock,

            "pageup" => KeyCode::PageUp,
            "pagedown" => KeyCode::PageDown,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "insert" => KeyCode::Insert,
            "delete" | "del" => KeyCode::Delete,

            "minus" | "hyphen" => layout_char_keycode("-", KeyCode::Minus),
            "equal" | "equals" => layout_char_keycode("=", KeyCode::Equal),
            "comma" => layout_char_keycode(",", KeyCode::Comma),
            "period" | "dot" => layout_char_keycode(".", KeyCode::Period),
            "slash" | "forwardslash" => layout_char_keycode("/", KeyCode::Slash),
            "semicolon" => layout_char_keycode(";", KeyCode::Semicolon),
            "quote" | "apostrophe" => layout_char_keycode("'", KeyCode::Quote),
            "backquote" | "grave" | "tilde" => layout_char_keycode("`", KeyCode::Backquote),
            "backslash" => layout_char_keycode("\\", KeyCode::Backslash),
            "bracketleft" | "leftbracket" | "leftsquarebracket" => {
                layout_char_keycode("[", KeyCode::BracketLeft)
            }
            "bracketright" | "rightbracket" | "rightsquarebracket" => {
                layout_char_keycode("]", KeyCode::BracketRight)
            }

            other => return Err(anyhow!("Unrecognized key token: {other}")),
        };

        Ok(key)
    }
}

fn layout_char_keycode(ch: &str, fallback: KeyCode) -> KeyCode {
    keycode_from_char(ch).unwrap_or(fallback)
}

/// A key chord combining [`Modifiers`] with a trigger [`KeyCode`].
#[derive(Serialize, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hotkey {
    /// Required modifier keys.
    pub modifiers: Modifiers,
    /// Trigger key code.
    pub key_code: KeyCode,
}

impl Hotkey {
    /// Builds a hotkey from `modifiers` and `key_code`.
    #[must_use]
    pub fn new(modifiers: Modifiers, key_code: KeyCode) -> Self { Self { modifiers, key_code } }

    /// Whether some keypress triggers both, such as `Alt + H` and `AltLeft + H`.
    pub fn overlaps(&self, other: &Hotkey) -> bool {
        let specific = self.modifiers.expand_to_specific();
        self.key_code == other.key_code
            && other.modifiers.expand_to_specific().iter().any(|m| specific.contains(m))
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers == Modifiers::empty() {
            write!(f, "{}", self.key_code)
        } else {
            write!(f, "{} + {}", self.modifiers, self.key_code)
        }
    }
}

fn parse_mods_and_optional_key(s: &str) -> Result<(Modifiers, Option<KeyCode>), anyhow::Error> {
    let parts: Vec<&str> = s.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();

    let mut mods = Modifiers::empty();
    let mut key_opt: Option<KeyCode> = None;

    for part in parts {
        if mods.insert_from_token(part) {
            continue;
        }
        let code = KeyCode::from_str(part)?;
        key_opt = Some(code);
    }

    Ok((mods, key_opt))
}

/// Parses a modifier-only spec such as "Alt" or "Ctrl + Alt".
///
/// Rejects specs that name a non-modifier key, so a config that says
/// `modifier = "Alt + T"` fails loudly instead of silently binding Alt.
///
/// # Errors
///
/// Returns an error when `s` contains an unknown token, includes a non-modifier key, or specifies
/// no modifiers.
pub fn modifiers_from_str(s: &str) -> Result<Modifiers, anyhow::Error> {
    let (mods, key) = parse_mods_and_optional_key(s)?;
    if key.is_some() {
        return Err(anyhow!("Expected modifiers only, but found a key in: {s}"));
    }
    if mods == Modifiers::empty() {
        return Err(anyhow!("No modifiers specified in: {s}"));
    }
    Ok(mods)
}

impl FromStr for Hotkey {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (mods, key_opt) = parse_mods_and_optional_key(s)?;
        let key_code = key_opt.ok_or_else(|| anyhow!("No key specified in hotkey: {s}"))?;
        Ok(Hotkey::new(mods, key_code))
    }
}

impl<'de> Deserialize<'de> for Hotkey {
    fn deserialize<D>(deserializer: D) -> Result<Hotkey, D::Error>
    where D: serde::Deserializer<'de> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum HotkeyRepr {
            Str(String),
            Map {
                modifiers: Modifiers,
                key_code: KeyCode,
            },
        }

        let repr = HotkeyRepr::deserialize(deserializer)?;
        match repr {
            HotkeyRepr::Str(s) => Hotkey::from_str(&s).map_err(serde::de::Error::custom),
            HotkeyRepr::Map { modifiers, key_code } => Ok(Hotkey::new(modifiers, key_code)),
        }
    }
}

/// A hotkey specification that accepts either a full key chord or a modifier-only chord.
///
/// Serialized untagged so it reads back through the `Map` form below.
#[derive(Serialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(untagged)]
pub enum HotkeySpec {
    /// A full modifier-plus-key binding.
    Hotkey(Hotkey),
    /// A modifier-only binding without an additional trigger key.
    ModifiersOnly {
        /// Modifier keys that activate this binding.
        modifiers: Modifiers,
    },
}

impl<'de> serde::de::Deserialize<'de> for HotkeySpec {
    fn deserialize<D>(deserializer: D) -> Result<HotkeySpec, D::Error>
    where D: serde::Deserializer<'de> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum HotkeyRepr {
            Str(String),
            Map {
                modifiers: Option<Modifiers>,
                key_code: Option<KeyCode>,
            },
        }

        let repr = HotkeyRepr::deserialize(deserializer)?;
        match repr {
            HotkeyRepr::Str(s) => {
                let (mods, key_opt) =
                    parse_mods_and_optional_key(&s).map_err(serde::de::Error::custom)?;
                if let Some(k) = key_opt {
                    Ok(HotkeySpec::Hotkey(Hotkey::new(mods, k)))
                } else if mods != Modifiers::empty() {
                    Ok(HotkeySpec::ModifiersOnly { modifiers: mods })
                } else {
                    Err(serde::de::Error::custom(format!(
                        "No key specified in hotkey: {s}"
                    )))
                }
            }
            HotkeyRepr::Map { modifiers, key_code } => {
                let m = modifiers.unwrap_or(Modifiers::empty());
                if let Some(k) = key_code {
                    Ok(HotkeySpec::Hotkey(Hotkey::new(m, k)))
                } else if m != Modifiers::empty() {
                    Ok(HotkeySpec::ModifiersOnly { modifiers: m })
                } else {
                    Err(serde::de::Error::custom("No key specified in hotkey map"))
                }
            }
        }
    }
}

fn default_key_for_modifiers(mods: Modifiers) -> Option<KeyCode> {
    for m in MOD_FAMILIES {
        if !mods.intersects(m.generic) {
            continue;
        }
        if mods.contains(m.right) && !mods.contains(m.left) {
            return Some(m.right_key);
        }
        return Some(m.left_key);
    }
    None
}

impl HotkeySpec {
    /// Converts this specification into a concrete [`Hotkey`], picking a default modifier key when
    /// only modifiers were specified.
    #[must_use]
    pub fn to_hotkey(&self) -> Option<Hotkey> {
        match self {
            HotkeySpec::Hotkey(h) => Some(h.clone()),
            HotkeySpec::ModifiersOnly { modifiers } => {
                default_key_for_modifiers(*modifiers).map(|k| Hotkey::new(*modifiers, k))
            }
        }
    }
}

impl From<HotkeySpec> for Hotkey {
    fn from(spec: HotkeySpec) -> Hotkey {
        match spec {
            HotkeySpec::Hotkey(h) => h,
            HotkeySpec::ModifiersOnly { modifiers } => {
                if let Some(k) = default_key_for_modifiers(modifiers) {
                    Hotkey::new(modifiers, k)
                } else {
                    Hotkey::new(modifiers, KeyCode::ShiftLeft)
                }
            }
        }
    }
}

/// The keyboard layout's characters and the keys that type them, as the platform last read
/// them.
static VIRTUAL_KEYMAP: LazyLock<RwLock<StdHashMap<String, KeyCode>>> =
    LazyLock::new(|| RwLock::new(StdHashMap::new()));

/// Acquire native layout state only on the main thread, then publish it to actors.
pub fn replace_virtual_keymap<S: std::hash::BuildHasher>(keymap: StdHashMap<String, KeyCode, S>) {
    // A transient native failure must not erase the last working layout.
    if !keymap.is_empty() {
        *VIRTUAL_KEYMAP.write().unwrap_or_else(std::sync::PoisonError::into_inner) =
            keymap.into_iter().collect();
    }
}

/// Looks up the physical [`KeyCode`] that produces `ch` under the current keyboard layout, falling
/// back to a US QWERTY mapping.
#[must_use]
pub fn keycode_from_char(ch: &str) -> Option<KeyCode> {
    VIRTUAL_KEYMAP
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&ch.to_lowercase())
        .copied()
        .or_else(|| fallback_keycode_from_char(ch))
}

fn fallback_keycode_from_char(ch: &str) -> Option<KeyCode> {
    use KeyCode::{
        Backquote, Backslash, BracketLeft, BracketRight, Comma, Digit0, Digit1, Digit2, Digit3,
        Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Equal, KeyA, KeyB, KeyC, KeyD, KeyE, KeyF,
        KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU,
        KeyV, KeyW, KeyX, KeyY, KeyZ, Minus, Period, Quote, Semicolon, Slash,
    };

    let mut chars = ch.chars();
    let first = chars.next()?.to_ascii_lowercase();
    if chars.next().is_some() {
        return None;
    }

    let code = match first {
        'a' => KeyA,
        'b' => KeyB,
        'c' => KeyC,
        'd' => KeyD,
        'e' => KeyE,
        'f' => KeyF,
        'g' => KeyG,
        'h' => KeyH,
        'i' => KeyI,
        'j' => KeyJ,
        'k' => KeyK,
        'l' => KeyL,
        'm' => KeyM,
        'n' => KeyN,
        'o' => KeyO,
        'p' => KeyP,
        'q' => KeyQ,
        'r' => KeyR,
        's' => KeyS,
        't' => KeyT,
        'u' => KeyU,
        'v' => KeyV,
        'w' => KeyW,
        'x' => KeyX,
        'y' => KeyY,
        'z' => KeyZ,
        '0' => Digit0,
        '1' => Digit1,
        '2' => Digit2,
        '3' => Digit3,
        '4' => Digit4,
        '5' => Digit5,
        '6' => Digit6,
        '7' => Digit7,
        '8' => Digit8,
        '9' => Digit9,
        '`' => Backquote,
        '-' => Minus,
        '=' => Equal,
        '[' => BracketLeft,
        ']' => BracketRight,
        '\\' => Backslash,
        ';' => Semicolon,
        '\'' => Quote,
        ',' => Comma,
        '.' => Period,
        '/' => Slash,
        _ => return None,
    };
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `KeyCode` must survive `Display` -> `FromStr`.
    ///
    /// A binding is stored as this string and re-parsed whenever the keyboard
    /// layout changes; a variant that renders as a placeholder stops parsing
    /// and its binding is dropped without the user being told. Nine letters
    /// (I J K L M N O P U) rendered as "Other", which silently disabled every
    /// binding using them.
    #[test]
    fn every_key_code_survives_a_display_round_trip() {
        let mut broken = Vec::new();
        for &key in KeyCode::ALL {
            let rendered = key.to_string();
            match KeyCode::from_str(&rendered) {
                Ok(parsed) if parsed == key => {}
                Ok(parsed) => broken.push(format!("{key:?} -> {rendered:?} -> {parsed:?}")),
                Err(_) => broken.push(format!("{key:?} -> {rendered:?} -> parse error")),
            }
        }
        assert!(
            broken.is_empty(),
            "key codes that do not round-trip: {broken:#?}"
        );
    }

    #[test]
    fn letter_hotkeys_round_trip_through_their_spec_string() {
        // How a binding actually reaches the event tap: parsed from the config,
        // rendered to a spec string, parsed again.
        for spec in [
            "Alt + N",
            "Alt + P",
            "Alt + Shift + J",
            "Ctrl + Alt + Backspace",
        ] {
            let hotkey = Hotkey::from_str(spec).expect("config spec should parse");
            let reparsed =
                Hotkey::from_str(&hotkey.to_string()).expect("spec string should parse back");
            assert_eq!(hotkey, reparsed, "{spec} did not survive the round trip");
        }
    }

    #[test]
    fn parser_names_the_keys_that_have_no_character() {
        // Backspace in particular had no token at all, which made
        // "Ctrl + Alt + Backspace" unbindable.
        assert_eq!(KeyCode::from_str("Backspace").unwrap(), KeyCode::Backspace);
        assert_eq!(KeyCode::from_str("backspace").unwrap(), KeyCode::Backspace);
        assert_eq!(KeyCode::from_str("Numpad5").unwrap(), KeyCode::Numpad5);
        assert_eq!(KeyCode::from_str("CapsLock").unwrap(), KeyCode::CapsLock);
        assert_eq!(KeyCode::from_str("Delete").unwrap(), KeyCode::Delete);
        for (name, key) in [
            ("ArrowLeft", KeyCode::ArrowLeft),
            ("F1", KeyCode::F1),
            ("IntlYen", KeyCode::IntlYen),
            ("Lang1", KeyCode::Lang1),
            ("Comma", KeyCode::Comma),
            ("Slash", KeyCode::Slash),
            ("Equal", KeyCode::Equal),
            ("Minus", KeyCode::Minus),
        ] {
            assert_eq!(KeyCode::from_str(name).unwrap(), key);
        }

        let hotkey = Hotkey::from_str("Ctrl + Alt + Backspace").unwrap();
        assert_eq!(hotkey.key_code, KeyCode::Backspace);
        assert!(hotkey.modifiers.contains(Modifiers::CONTROL));
        assert!(hotkey.modifiers.contains(Modifiers::ALT));
    }

    #[test]
    fn modifiers_from_str_rejects_specs_that_name_a_key() {
        assert_eq!(modifiers_from_str("Alt").unwrap(), Modifiers::ALT);
        assert!(modifiers_from_str("Ctrl + Alt").unwrap().contains(Modifiers::CONTROL));
        assert!(modifiers_from_str("Alt + T").is_err());
        assert!(modifiers_from_str("").is_err());
    }

    #[test]
    fn cached_layout_remaps_worker_parsing_and_retains_last_good_map() {
        // Use a character absent from other fixtures so parallel parser tests
        // keep their fallback mappings. No test calls the native generator.
        let original = VIRTUAL_KEYMAP.read().unwrap().clone();
        for key in [KeyCode::KeyH, KeyCode::KeyJ] {
            replace_virtual_keymap(StdHashMap::from([("§".into(), key)]));
            std::thread::spawn(move || {
                let hotkey = Hotkey::from_str("Alt + §").unwrap();
                assert_eq!(hotkey.key_code, key);
                assert_eq!(hotkey.modifiers.expand_to_specific(), vec![
                    Modifiers::ALT_LEFT,
                    Modifiers::ALT_RIGHT,
                    Modifiers::ALT,
                ]);
                let config = crate::common::config::Config::parse(
                    "[settings]\n[keys]\n\"Alt + §\" = { move_focus = \"left\" }\n\"Ctrl + Shift + J\" = { move_focus = \"right\" }",
                ).unwrap();
                assert!(config.keys.iter().any(|(binding, _)| binding.key_code == key
                    && binding.modifiers == Modifiers::ALT));
                let variants = Hotkey::from_str("Ctrl + Shift + J").unwrap()
                    .modifiers.expand_to_specific();
                assert_eq!(variants.len(), 9);
                assert!(variants.contains(&Modifiers(Modifiers::CONTROL_LEFT.0 | Modifiers::SHIFT_RIGHT.0)));
            })
            .join()
            .unwrap();
        }
        replace_virtual_keymap(StdHashMap::new());
        assert_eq!(Hotkey::from_str("Alt + §").unwrap().key_code, KeyCode::KeyJ);
        *VIRTUAL_KEYMAP.write().unwrap() = original;
    }

    #[test]
    fn hyper_is_its_own_modifier_and_reads_back() {
        let hotkey = Hotkey::from_str("Hyper + H").unwrap();
        assert_eq!(hotkey.modifiers, Modifiers::HYPER);
        assert_eq!(hotkey.modifiers.families(), Modifiers::HYPER);
        assert_eq!(hotkey.modifiers.family_count(), 1);
        assert_eq!(hotkey.to_string(), "Hyper + H");
        assert_eq!(Hotkey::from_str(&hotkey.to_string()).unwrap(), hotkey);

        let shifted = Hotkey::from_str("Hyper + ShiftLeft + H").unwrap();
        assert_ne!(shifted, hotkey);
        assert_eq!(shifted.modifiers.without_hyper(), Modifiers::SHIFT_LEFT);
        assert_eq!(shifted.modifiers.families().without_hyper(), Modifiers::SHIFT);
        assert_eq!(shifted.to_string(), "Hyper + ShiftLeft + H");
        assert!(
            shifted
                .modifiers
                .expand_to_specific()
                .iter()
                .all(|m| m.contains(Modifiers::HYPER))
        );
        let every = Hotkey::from_str("Ctrl + Alt + Shift + Meta + H").unwrap();
        assert_ne!(
            every.modifiers,
            Modifiers::HYPER,
            "Hyper isn't the four held together"
        );
    }

    #[test]
    fn test_fallback_keycode_from_char_basic() {
        assert_eq!(fallback_keycode_from_char("h"), Some(KeyCode::KeyH));
        assert_eq!(fallback_keycode_from_char("1"), Some(KeyCode::Digit1));
        assert_eq!(fallback_keycode_from_char("Z"), Some(KeyCode::KeyZ));
    }

    #[test]
    fn test_from_str_uses_virtual_keymap() {
        let result = KeyCode::from_str("h");
        assert!(result.is_ok(), "Should parse single character 'h'");
    }

    #[test]
    fn test_named_punctuation_uses_layout_map() {
        assert_eq!(
            KeyCode::from_str("comma").unwrap(),
            keycode_from_char(",").unwrap_or(KeyCode::Comma)
        );
        assert_eq!(
            KeyCode::from_str("period").unwrap(),
            keycode_from_char(".").unwrap_or(KeyCode::Period)
        );
        assert_eq!(
            KeyCode::from_str("slash").unwrap(),
            keycode_from_char("/").unwrap_or(KeyCode::Slash)
        );
    }
}
