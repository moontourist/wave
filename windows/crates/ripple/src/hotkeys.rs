//! The config's hotkeys, registered with Windows, and the command each one runs.

use std::str::FromStr;

use ripple_core::commands::WmCommand;
use ripple_core::common::config::{CapsLockSettings, CapsLockTap, Config};
use ripple_core::hotkey::{Hotkey, KeyCode, Modifiers};
use ripple_win32::events::Hotkeys;
use ripple_win32::hyper::{Hyper, HyperKey, Tap};

// Set exactly once before registering keys. Binding mode changes and reloads keep
// using the same source without ever writing to the standalone configuration.
pub(crate) static SUITE_KEY: std::sync::OnceLock<Hyper> = std::sync::OnceLock::new();

pub(crate) fn suite_config(mut config: Config, key: Option<Hyper>) -> Config {
    if key.is_some() {
        config.settings.caps_lock.hyper = true;
        config.settings.caps_lock.tap = CapsLockTap::Nothing;
        let border = &mut config.settings.ui.borders;
        if border.enabled && border.active_color == "system" {
            border.active_color = "theme".into();
        }
    }
    config
}

/// Shortcuts Windows needs for itself. Taking them would leave no way to switch apps (Alt+Tab, in
/// either direction), close one, or lock the PC, so ripple skips any binding that asks for them.
fn is_reserved(hotkey: &Hotkey) -> bool {
    let families = hotkey.modifiers.families();
    let alt_only = families == Modifiers::ALT;
    let win_only = families == Modifiers::META;
    (families.intersects(Modifiers::ALT) && hotkey.key_code == KeyCode::Tab)
        || (alt_only && matches!(hotkey.key_code, KeyCode::F4 | KeyCode::Escape))
        || (win_only && hotkey.key_code == KeyCode::KeyL)
}

/// The registered hotkeys and their commands, by registration id.
#[derive(Debug)]
pub(crate) struct Bindings {
    commands: Vec<WmCommand>,
    _registered: Hotkeys,
    hyper: Option<HyperKey>,
}

/// The Caps Lock setting's tap, as the hook takes it.
fn tap(tap: CapsLockTap) -> Tap {
    match tap {
        CapsLockTap::CapsLock => Tap::CapsLock,
        CapsLockTap::Escape => Tap::Escape,
        CapsLockTap::Nothing => Tap::Nothing,
    }
}

/// Where a binding goes.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// To Windows, with `RegisterHotKey`.
    Native,
    /// To the Caps Lock hook, as this Hyper hotkey.
    Hyper(Hotkey),
    /// Nowhere, for this reason.
    Skip(&'static str),
}

/// Ctrl + Alt + Shift + Meta: what Raycast's Hyper key holds on macOS, so a wave config's Hyper
/// bindings are spelled with it.
fn four_modifiers() -> Modifiers {
    let mut four = Modifiers::CONTROL;
    for family in [Modifiers::ALT, Modifiers::SHIFT, Modifiers::META] {
        four.insert(family);
    }
    four
}

/// Decides where a binding goes. With Caps Lock as Hyper, Hyper bindings go to its hook, and so do
/// bindings holding all four modifiers: those are a wave config's Hyper bindings, and Windows
/// gives Ctrl + Alt + Shift + Win to the Office key.
fn route(hotkey: &Hotkey, caps_lock: CapsLockSettings) -> Route {
    let families = hotkey.modifiers.families();
    if families.contains(Modifiers::HYPER) {
        return if caps_lock.hyper {
            Route::Hyper(hotkey.clone())
        } else {
            Route::Skip("Hyper needs [settings.caps_lock] hyper = true")
        };
    }
    if caps_lock.hyper && families == four_modifiers() {
        return Route::Hyper(Hotkey::new(Modifiers::HYPER, hotkey.key_code));
    }
    if is_reserved(hotkey) {
        return Route::Skip("Windows needs this shortcut");
    }
    Route::Native
}

impl Bindings {
    /// Registers every binding Windows allows, logging the ones it doesn't. With Caps Lock as
    /// Hyper, Hyper bindings go to the Caps Lock hook and the rest to Windows.
    pub(crate) fn register(keys: &[(Hotkey, WmCommand)], caps_lock: CapsLockSettings) -> Self {
        let mut native = Vec::new();
        let mut hyper = Vec::new();
        let mut commands = Vec::new();
        for (hotkey, command) in keys {
            let route = route(hotkey, caps_lock);
            if let Route::Skip(reason) = route {
                tracing::warn!(%hotkey, "skipped: {reason}");
                continue;
            }
            let Ok(id) = i32::try_from(commands.len()) else {
                tracing::warn!(%hotkey, "skipped: too many hotkeys");
                continue;
            };
            match route {
                Route::Hyper(hotkey) => hyper.push((id, hotkey)),
                Route::Native | Route::Skip(_) => native.push((id, hotkey.clone())),
            }
            commands.push(command.clone());
        }
        let (registered, refused) = Hotkeys::register(&native);
        for refusal in &refused {
            tracing::warn!(hotkey = %refusal.hotkey, "Windows refused the hotkey: {}", refusal.reason);
        }
        let hyper_key = if hyper.is_empty() {
            None
        } else {
            let source = SUITE_KEY.get().copied().unwrap_or_default();
            match HyperKey::install_source(&hyper, tap(caps_lock.tap), source) {
                Ok(key) => Some(key),
                Err(error) => {
                    tracing::warn!(%error, ?source, "couldn't take over the Hyper key");
                    None
                }
            }
        };
        tracing::info!(
            registered = native.len() - refused.len(),
            hyper = if hyper_key.is_some() { hyper.len() } else { 0 },
            "hotkeys ready"
        );
        Self {
            commands,
            _registered: registered,
            hyper: hyper_key,
        }
    }

    pub(crate) fn owns_hyper(&self) -> bool { self.hyper.is_some() }

    /// The command for the hotkey registered under `id`.
    pub(crate) fn command(&self, id: i32) -> Option<WmCommand> {
        usize::try_from(id).ok().and_then(|index| self.commands.get(index)).cloned()
    }
}

/// Resolves the hotkey list for `mode` in `config`. `"default"` uses `config.keys`; custom modes
/// parse their specs from `config.binding_mode_specs`.
pub(crate) fn mode_keys(config: &Config, mode: &str) -> Option<Vec<(Hotkey, WmCommand)>> {
    if mode == "default" {
        return Some(config.keys.clone());
    }
    let (_, specs) = config.binding_mode_specs.iter().find(|(name, _)| name == mode)?;
    let mut keys = Vec::with_capacity(specs.len());
    for (spec, command) in specs {
        match Hotkey::from_str(spec) {
            Ok(hotkey) => keys.push((hotkey, command.clone())),
            Err(error) => tracing::warn!(mode, %spec, %error, "skipped unparseable mode hotkey"),
        }
    }
    Some(keys)
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    #[test]
    fn keeps_windows_own_shortcuts_and_allows_the_rest() {
        let reserved = |text: &str| is_reserved(&Hotkey::from_str(text).unwrap());
        assert!(reserved("Alt + Tab"));
        assert!(reserved("Alt + F4"));
        assert!(reserved("Meta + L"));
        assert!(reserved("Alt + Shift + Tab"));
        assert!(!reserved("Ctrl + Tab"));
        assert!(!reserved("Alt + H"));
    }

    #[test]
    fn suite_overrides_are_selective() {
        let mut config = Config::default();
        config.settings.caps_lock.hyper = false;
        assert!(!suite_config(config.clone(), None).settings.caps_lock.hyper);
        let mut config = suite_config(config, Some(Hyper::Menu));
        assert!(config.settings.caps_lock.hyper);
        assert!(matches!(config.settings.caps_lock.tap, CapsLockTap::Nothing));
        assert_eq!(config.settings.ui.borders.active_color, "theme");
        config.settings.ui.borders.active_color = "#123456".into();
        assert_eq!(
            suite_config(config, Some(Hyper::F13)).settings.ui.borders.active_color,
            "#123456"
        );
    }

    #[test]
    fn every_default_binding_is_a_caps_lock_binding() {
        let config = ripple_core::common::config::Config::default();
        assert!(config.keys.len() > 30);
        for (hotkey, _) in &config.keys {
            assert!(
                matches!(route(hotkey, config.settings.caps_lock), Route::Hyper(_)),
                "{hotkey} would go to Windows"
            );
        }
    }

    #[test]
    fn hyper_bindings_go_to_caps_lock_only_while_it_is_hyper() {
        let on = CapsLockSettings::default();
        let off = CapsLockSettings { hyper: false, ..on };
        let hotkey = |text: &str| Hotkey::from_str(text).unwrap();
        assert_eq!(
            route(&hotkey("Hyper + H"), on),
            Route::Hyper(hotkey("Hyper + H"))
        );
        assert_eq!(
            route(&hotkey("Hyper + Shift + H"), on),
            Route::Hyper(hotkey("Hyper + Shift + H"))
        );
        assert_eq!(
            route(&hotkey("Hyper + Alt + Tab"), on),
            Route::Hyper(hotkey("Hyper + Alt + Tab")),
            "Caps Lock holds it, so Alt + Tab still works"
        );
        assert_eq!(
            route(&hotkey("Ctrl + Alt + Shift + Meta + H"), on),
            Route::Hyper(hotkey("Hyper + H")),
            "a wave config's Hyper"
        );
        assert!(matches!(route(&hotkey("Hyper + H"), off), Route::Skip(_)));
        assert_eq!(
            route(&hotkey("Ctrl + Alt + Shift + Meta + H"), off),
            Route::Native
        );
        assert_eq!(route(&hotkey("Alt + H"), on), Route::Native);
        assert!(matches!(route(&hotkey("Alt + Tab"), on), Route::Skip(_)));
    }

    #[test]
    fn resolves_default_and_custom_binding_mode_keys() {
        let (_, config) = ripple_core::common::config::ConfigDocument::load(
            r#"
            [settings]
            [keys]
            "Hyper + R" = { binding_mode = "resize" }
            [binding_modes.resize]
            "Escape" = { binding_mode = "default" }
            "H" = { resize_window_shrink = "horizontal" }
            "#,
        )
        .unwrap();
        assert_eq!(mode_keys(&config, "default").unwrap().len(), config.keys.len());
        let resize = mode_keys(&config, "resize").unwrap();
        assert_eq!(resize.len(), 2);
        assert!(mode_keys(&config, "nonexistent").is_none());
    }
}
