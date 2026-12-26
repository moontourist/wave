//! Shared desktop colors, validated v1 documents and embedded presets.
#![forbid(unsafe_code)]

#[cfg(feature = "selection")]
pub mod selection;

#[cfg(feature = "watch")]
pub mod watch;

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

pub mod metrics;
pub mod session;
pub mod transition;

/// A built-in theme, including its portable file for other apps.
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    /// Stable CLI identifier.
    pub id: &'static str,
    /// Label in the menu.
    pub name: &'static str,
    /// Complete v1 document, also used as a conformance fixture.
    pub document: &'static str,
}

/// Stable picker and cycling order for the three desktop apps.
pub const PRESETS: &[Preset] = &[
    Preset {
        id: "ayu-mirage",
        name: "Ayu Mirage",
        document: include_str!("../ayu-mirage.json"),
    },
    Preset {
        id: "one-dark-two",
        name: "One Dark Two",
        document: include_str!("../one-dark-two.json"),
    },
    Preset {
        id: "poimandres",
        name: "Poimandres",
        document: include_str!("../poimandres.json"),
    },
    Preset {
        id: "fjord",
        name: "fjord",
        document: include_str!("../fjord.json"),
    },
    Preset {
        id: "tokyo-night",
        name: "Tokyo Night",
        document: include_str!("../tokyo-night.json"),
    },
    Preset {
        id: "catppuccin-mocha",
        name: "Catppuccin Mocha",
        document: include_str!("../catppuccin-mocha.json"),
    },
    Preset {
        id: "gruvbox",
        name: "Gruvbox",
        document: include_str!("../gruvbox.json"),
    },
    Preset {
        id: "nord",
        name: "Nord",
        document: include_str!("../nord.json"),
    },
    Preset {
        id: "everforest",
        name: "Everforest",
        document: include_str!("../everforest.json"),
    },
    Preset {
        id: "kanagawa-wave",
        name: "Kanagawa Wave",
        document: include_str!("../kanagawa-wave.json"),
    },
    Preset {
        id: "dracula",
        name: "Dracula",
        document: include_str!("../dracula.json"),
    },
    Preset {
        id: "rose-pine",
        name: "Rosé Pine",
        document: include_str!("../rose-pine.json"),
    },
    Preset {
        id: "matte-black",
        name: "Matte Black",
        document: include_str!("../matte-black.json"),
    },
    Preset {
        id: "catppuccin-latte",
        name: "Catppuccin Latte",
        document: include_str!("../catppuccin-latte.json"),
    },
    Preset {
        id: "rose-pine-dawn",
        name: "Rosé Pine Dawn",
        document: include_str!("../rose-pine-dawn.json"),
    },
    Preset {
        id: "tokyo-night-day",
        name: "Tokyo Night Day",
        document: include_str!("../tokyo-night-day.json"),
    },
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    id: String,
    tokens: BTreeMap<String, String>,
}

/// A color as `0xrrggbb`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Color(pub u32);

impl Color {
    /// Red, green and blue channels in drawing order.
    pub const fn rgb(self) -> (u8, u8, u8) {
        let [_, r, g, b] = self.0.to_be_bytes();
        (r, g, b)
    }

    /// Reads `#rrggbb`.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok().map(Self)
    }
}

macro_rules! tokens {
    ($($(#[$doc:meta])* $field:ident, $name:literal, $r:literal $g:literal $b:literal;)*) => {
        /// All semantic colors and named accents for the shared desktop.
        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct Theme {
            $($(#[$doc])* pub $field: Color,)*
        }

        /// A complete snapshot of native RGB triples for paint callbacks.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct RgbTheme {
            $($(#[$doc])* pub $field: (u8, u8, u8),)*
        }

        impl From<&Theme> for RgbTheme {
            fn from(theme: &Theme) -> Self {
                Self { $($field: theme.$field.rgb(),)* }
            }
        }

        impl From<RgbTheme> for Theme {
            fn from(rgb: RgbTheme) -> Self {
                Self { $($field: {
                    let (r,g,b) = rgb.$field;
                    Color(u32::from_be_bytes([0,r,g,b]))
                },)* }
            }
        }

        impl RgbTheme {
            fn blend(self, to: Self, amount: u32) -> Self {
                Self { $($field: transition::mix(self.$field, to.$field, amount),)* }
            }
        }

        impl Default for Theme {
            fn default() -> Self { Self { $($field: Color(u32::from_be_bytes([0, $r, $g, $b])),)* } }
        }

        impl Theme {
            /// The names a config can use for a color.
            pub const NAMES: &[&str] = &[$($name,)*];

            /// The color a token name stands for.
            pub fn get(&self, name: &str) -> Option<Color> {
                match name { $($name => Some(self.$field),)* _ => None }
            }

            fn set(&mut self, name: &str, color: Color) -> bool {
                match name { $($name => { self.$field = color; true })* _ => false }
            }
        }
    };
}

tokens! {
    /// The bar's background.
    bg, "bg-primary", 0x1f 0x24 0x30;
    /// Wells, a step darker.
    sunken, "bg-sunken", 0x1b 0x1f 0x29;
    /// Hover and the highlight under the chosen workspace.
    raised, "bg-raised", 0x2e 0x33 0x3d;
    /// Body text.
    text, "text-primary", 0xcc 0xca 0xc2;
    /// Secondary text.
    subtle, "text-subtle", 0xaa 0xaa 0xa5;
    /// Labels and hints.
    muted, "text-muted", 0x90 0x91 0x8f;
    /// Frames and brackets.
    edge, "border-primary", 0x64 0x67 0x6a;
    /// Lines at rest.
    line, "border-muted", 0x47 0x4a 0x52;
    /// Fine rules.
    faint, "border-secondary", 0x33 0x37 0x40;
    /// Changed values.
    changed, "changed", 0xfa 0xcc 0x6e;
    /// The project's name.
    title, "accent-primary", 0xfa 0xcc 0x6e;
    /// The mark's letter and the chosen workspace.
    mark, "accent-secondary", 0xf3 0xa3 0x71;
    /// Links and hover borders.
    third, "accent-tertiary", 0x6d 0xcb 0xfa;
    /// Errors only.
    error, "color-error", 0xed 0x82 0x74;
    /// Connected, charging.
    ok, "color-success", 0x87 0xd9 0x6c;
    /// Close to a limit, or waiting.
    warn, "color-warning", 0xfa 0xcc 0x6e;
    /// The palette's red accent.
    red, "red", 0xed 0x82 0x74;
    /// An accent for a widget.
    green, "green", 0x87 0xd9 0x6c;
    /// An accent for a widget.
    cyan, "cyan", 0x90 0xe1 0xc6;
    /// An accent for a widget.
    blue, "blue", 0x6d 0xcb 0xfa;
    /// An accent for a widget.
    magenta, "magenta", 0xda 0xba 0xfa;
    /// An accent for a widget.
    orange, "orange", 0xf3 0xa3 0x71;
    /// An accent for a widget.
    yellow, "yellow", 0xfa 0xcc 0x6e;
}

impl Theme {
    /// Read a whole, versioned palette. App-specific overrides are applied separately.
    ///
    /// # Errors
    ///
    /// Rejects unsupported versions, malformed IDs, missing or invalid colors and unknown keys.
    pub fn shared(text: &str) -> Result<(String, Self)> {
        let doc: Document = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .context("reading the shared theme")?;
        ensure!(doc.version == 1, "unsupported theme version {}", doc.version);
        ensure!(
            (1..=64).contains(&doc.id.len())
                && doc
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "invalid theme id"
        );
        for name in Self::NAMES {
            ensure!(doc.tokens.contains_key(*name), "missing theme token {name}");
        }
        let (theme, notes) = Self::with_tokens(&doc.tokens);
        ensure!(notes.is_empty(), "invalid theme: {}", notes.join(", "));
        Ok((doc.id, theme))
    }

    /// The default theme with a config's `tokens` over it, and a note for each one it can't use.
    pub fn with_tokens(tokens: &BTreeMap<String, String>) -> (Self, Vec<String>) {
        Self::default().overridden(tokens)
    }

    /// Overlay local overrides on the current palette, collecting diagnostics.
    pub fn overridden(mut self, tokens: &BTreeMap<String, String>) -> (Self, Vec<String>) {
        let mut notes = Vec::new();
        for (name, value) in tokens {
            match Color::parse(value) {
                Some(color) if self.set(name, color) => {}
                Some(_) => notes.push(format!("tokens: there is no color named \"{name}\"")),
                None => notes.push(format!("tokens.{name}: \"{value}\" isn't a #rrggbb color")),
            }
        }
        (self, notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_ids_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for preset in PRESETS {
            assert!(seen.insert(preset.id), "duplicate {}", preset.id);
        }
    }

    #[test]
    fn shipped_files_are_complete_and_the_standalone_default_is_unchanged() {
        for preset in PRESETS {
            let (id, theme) = Theme::shared(preset.document).unwrap();
            assert_eq!(id, preset.id);
            if id == "ayu-mirage" {
                assert_eq!(theme, Theme::default());
            }
        }
    }

    #[test]
    fn presets_meet_the_brand_contrast_floors() {
        fn luminance(color: Color) -> f64 {
            let [_, r, g, b] = color.0.to_be_bytes().map(|channel| {
                let s = f64::from(channel) / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        for preset in PRESETS {
            let (id, theme) = Theme::shared(preset.document).unwrap();
            let bg = luminance(theme.bg);
            for name in Theme::NAMES {
                let floor = match *name {
                    "text-primary" => 7.0,
                    "text-subtle" => 6.0,
                    "border-primary" => 2.1,
                    "bg-primary" | "bg-sunken" | "bg-raised" | "border-muted"
                    | "border-secondary" => continue,
                    _ => 4.5,
                };
                let fg = luminance(theme.get(name).unwrap());
                let contrast = (bg.max(fg) + 0.05) / (bg.min(fg) + 0.05);
                assert!(contrast >= floor, "{id} {name}: {contrast} below {floor}");
            }
        }
    }

    #[test]
    fn bad_shared_documents_never_apply_partially() {
        let file = PRESETS[0].document;
        for invalid in [
            file.replace("version\": 1", "version\": 2"),
            file.replace("bg-primary", "mistake"),
            file.replace("#1f2430", "oops"),
            file.replace("ayu-mirage", "../script"),
            file.replace("\"tokens\": {", "\"tokens\": {\"extra\": \"#ffffff\","),
        ] {
            assert!(Theme::shared(&invalid).is_err());
        }
    }

    #[test]
    fn a_config_replaces_tokens_and_hears_about_mistakes() {
        let tokens = [
            ("text-primary", "#ffffff"),
            ("nope", "#000000"),
            ("blue", "blue"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        let (theme, notes) = Theme::with_tokens(&BTreeMap::from(tokens));
        assert_eq!(theme.text, Color(0x00ff_ffff));
        assert_eq!(theme.blue, Theme::default().blue);
        assert_eq!(notes.len(), 2);
    }

    #[test]
    fn odd_colors_are_refused() {
        for bad in ["fff", "#fff", "#12345g", "#+12345", "#éaaaa"] {
            assert_eq!(Color::parse(bad), None, "{bad}");
        }
    }
}
