use std::collections::BTreeMap;
use std::path::PathBuf;

use regex::RegexBuilder;
pub use ripple_protocol::{AnimationEasing, ConfigCommand, LayoutMode, WorkspaceSelector};
use serde::{Deserialize, Serialize};
use serde_with::{DeserializeFromStr, SerializeDisplay};

use super::{ConfigEnum, ConfigSchema};
use crate::commands::WmCommand;
use crate::common::collections::HashMap;
use crate::hotkey::{Hotkey, HotkeySpec, Modifiers, modifiers_from_str};

/// Maximum number of virtual workspaces supported.
pub const MAX_WORKSPACES: usize = 128;

// TODO: when to remove these?
pub(super) const DEPRECATED_MAP: &[(&str, &str)] = &[
    ("stack_windows", "toggle_stack"),
    ("unstack_windows", "toggle_stack"),
    ("toggle_tile_orientation", "toggle_orientation"),
];

/// Where ripple keeps its state: `%LOCALAPPDATA%\ripple`, or `.ripple` in the working folder
/// when Windows reports no such folder.
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir().map_or_else(|| PathBuf::from(".ripple"), |dir| dir.join("ripple"))
}
/// The layouts ripple saves when it quits and restores when it starts.
pub fn restore_file() -> PathBuf { data_dir().join("layout.ron") }
/// The config file: `~/.config/ripple/config.toml`, or `ripple.toml` in the working folder when
/// Windows reports no home folder.
pub fn config_file() -> PathBuf {
    dirs::home_dir().map_or_else(
        || PathBuf::from("ripple.toml"),
        |home| home.join(".config").join("ripple").join("config.toml"),
    )
}

/// Controls whether virtual workspaces are scoped per display or shared globally.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, Eq, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceMode {
    /// Each macOS desktop has its own set of workspaces, numbered independently.
    PerDisplay,
    /// One set of workspaces across all displays. Each workspace belongs to one display at a time.
    #[default]
    Global,
}

/// Configuration for virtual workspaces, workspace rules, and application rules.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "config section mirrors user-facing boolean virtual workspace settings"
)]
pub struct VirtualWorkspaceSettings {
    #[serde(default)]
    /// Each display has its own workspaces, numbered from 1. When off, workspaces are numbered
    /// across all displays, and each one stays on a single display.
    #[setting(
        label = "Displays have separate workspaces",
        aliases = "workspace mode global per display multiple monitors spaces",
        custom
    )]
    pub mode: WorkspaceMode,
    #[serde(default = "yes")]
    /// Organize windows into separate virtual workspaces.
    #[setting(ignore)]
    pub enabled: bool,
    #[serde(default = "default_workspace_count")]
    /// Number of virtual workspaces.
    #[setting(
        label = "Workspace count",
        custom,
        aliases = "workspace count number desktops spaces"
    )]
    pub default_workspace_count: usize,
    #[serde(default = "yes")]
    /// Automatically assign new windows to a workspace.
    // #[setting(
    //     label = "Auto-assign windows",
    //     aliases = "automatically assign apps workspaces"
    // )]
    #[setting(ignore)]
    pub auto_assign_windows: bool,
    #[serde(default = "yes")]
    /// Remember the focused window in each workspace.
    #[setting(label = "Preserve workspace focus", aliases = "remember active focus")]
    pub preserve_focus_per_workspace: bool,
    #[serde(default)]
    /// Return to the previous workspace when the active workspace is selected again.
    #[setting(
        label = "Switch back when selecting active workspace",
        aliases = "back and forth previous desktop"
    )]
    pub workspace_auto_back_and_forth: bool,
    #[serde(default, alias = "prevent_wrapping_around")]
    /// Stop workspace navigation at the first and last workspace.
    #[setting(label = "Prevent wrapping", aliases = "cycle last first workspace")]
    pub prevent_wrapping: bool,
    #[serde(default = "default_workspace_names")]
    /// Names assigned to virtual workspaces.
    #[setting(
        label = "Workspaces",
        custom,
        aliases = "names rename layout desktop space count number add remove"
    )]
    pub workspace_names: Vec<String>,
    #[serde(default)]
    /// Workspace used for new windows without another assignment.
    #[setting(label = "Default workspace", custom, aliases = "startup desktop space")]
    pub default_workspace: usize,
    #[serde(default)]
    /// Recheck workspace rules when a window title changes.
    #[setting(
        label = "Reapply rules when titles change",
        aliases = "application title updated match workspace"
    )]
    pub reapply_app_rules_on_title_change: bool,
    #[serde(default)]
    /// Assign matching applications and windows to workspaces.
    #[setting(label = "App rules", custom)]
    pub app_rules: Vec<AppWorkspaceRule>,
    #[serde(default)]
    /// Choose independent layouts and ordered display preferences for individual workspaces.
    #[setting(label = "Workspace rules", custom)]
    pub workspace_rules: Vec<WorkspaceLayoutRule>,
}

/// Per-workspace override for layout mode and preferred display assignment.
#[serde_with::serde_as]
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceLayoutRule {
    /// Target workspace matched by zero-based index or name.
    pub workspace: WorkspaceSelector,
    /// Optional layout mode override for this workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutMode>,
    /// Ordered display UUIDs, names, or builtin/left/right/top/bottom selectors.
    /// The first eligible preference wins. Only applies when
    /// `mode = "global"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde_as(as = "Option<serde_with::OneOrMany<_>>")]
    pub display: Option<Vec<String>>,
}

// Allow specifying a workspace by numeric index or by name in the config.
// This supports both `workspace = 2` and `workspace = "coding"` in app rules.
/// Rule matching windows by application, title, or class to control workspace and placement.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct AppWorkspaceRule {
    /// Application bundle identifier (e.g., "com.apple.Terminal")
    #[setting(custom)]
    pub app_id: Option<String>,
    /// Target workspace index (0 based) OR workspace name. If None, window goes to active workspace.
    #[setting(custom)]
    pub workspace: Option<WorkspaceSelector>,
    /// Float matching windows instead of tiling them.
    #[serde(default)]
    #[setting(custom)]
    pub floating: bool,
    /// Initial normalized position for a floating window. `(0, 0)` is the top-left
    /// and `(1, 1)` is the bottom-right of the available screen area.
    #[setting(custom)]
    pub position: Option<AppRulePosition>,
    /// Preferred window size in logical pixels.
    #[setting(custom)]
    pub size: Option<AppRuleSize>,
    /// Focus the window after applying this rule, switching virtual workspaces if needed.
    #[serde(default)]
    #[setting(custom)]
    pub focus: bool,
    /// An explicit management override. `false` makes the window invisible to Wave;
    /// `true` overrides normal manageability heuristics for a visible window. When
    /// omitted, the matching rule leaves Wave's normal manageability decision intact.
    #[serde(default)]
    #[setting(custom)]
    pub manage: Option<bool>,
    /// Optional application name to match.
    #[setting(custom)]
    pub app_name: Option<String>,
    /// Optional: Regular expression to match window title (applies to window.title)
    ///
    /// If present, this regex will be used when attempting to match a window by
    /// title.
    #[setting(custom)]
    pub title_regex: Option<String>,
    /// Optional: Substring to search for in window title (applies to window.title)
    ///
    /// If present, wave will internally treat this as a substring match and will
    /// construct a regex to match titles containing this substring. This allows
    /// people who don't want to write full regexes to match by a simple substring.
    #[setting(custom)]
    pub title_substring: Option<String>,

    /// Optional: the window class to match, such as `MozillaWindowClass`. If present, it must
    /// be a non-empty string and must equal the window's class name exactly.
    #[setting(custom)]
    pub class: Option<String>,
}

/// Normalized initial position for a floating window placed by an application rule.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct AppRulePosition {
    /// Normalized horizontal coordinate between `0.0` (left) and `1.0` (right).
    pub x: f64,
    /// Normalized vertical coordinate between `0.0` (top) and `1.0` (bottom).
    pub y: f64,
}

/// Preferred floating window dimensions in logical pixels for an application rule.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct AppRuleSize {
    /// Optional window width in logical pixels.
    pub w: Option<f64>,
    /// Optional window height in logical pixels.
    pub h: Option<f64>,
}

impl Default for VirtualWorkspaceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: WorkspaceMode::PerDisplay,
            default_workspace_count: default_workspace_count(),
            auto_assign_windows: true,
            preserve_focus_per_workspace: true,
            workspace_auto_back_and_forth: false,
            prevent_wrapping: false,
            workspace_names: default_workspace_names(),
            default_workspace: 0,
            reapply_app_rules_on_title_change: false,
            app_rules: Vec::new(),
            workspace_rules: Vec::new(),
        }
    }
}

impl VirtualWorkspaceSettings {
    /// Returns the configured name for workspace `index`, falling back to `"Workspace N"`.
    pub fn workspace_name(&self, index: usize) -> String {
        self.workspace_names
            .get(index)
            .filter(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Workspace {}", index + 1))
    }

    /// Updates the workspace count, truncating excess names and pruning rules for removed workspaces.
    pub fn resize(&mut self, count: usize) {
        self.default_workspace_count = count;
        // Invalid counts are left for the shared validator, without large allocations.
        if !(1..=MAX_WORKSPACES).contains(&count) {
            return;
        }
        let removed = self.workspace_names.iter().skip(count).cloned().collect::<Vec<_>>();
        self.workspace_names.truncate(count);
        self.default_workspace = self.default_workspace.min(count - 1);
        let removed_selector = |v: &WorkspaceSelector| match v {
            WorkspaceSelector::Index(i) => *i >= count,
            WorkspaceSelector::Name(n) => removed.contains(n),
        };
        self.workspace_rules.retain(|r| !removed_selector(&r.workspace));
        for r in &mut self.app_rules {
            if r.workspace.as_ref().is_some_and(removed_selector) {
                r.workspace = None;
            }
        }
    }

    /// Validates virtual workspace settings and returns any human-readable issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        if self.default_workspace_count == 0 {
            issues.push("default_workspace_count must be at least 1".to_string());
        }
        if self.default_workspace_count > MAX_WORKSPACES {
            issues.push(format!(
                "default_workspace_count should not exceed {MAX_WORKSPACES} for performance reasons"
            ));
        }

        if self.workspace_names.len() > self.default_workspace_count {
            issues.push("More workspace names provided than default_workspace_count".to_string());
        }

        if self.default_workspace >= self.default_workspace_count {
            issues.push(format!(
                "default_workspace ({}) must be less than default_workspace_count ({})",
                self.default_workspace, self.default_workspace_count
            ));
        }

        let mut names = crate::common::collections::HashMap::default();
        for index in 0..self.default_workspace_count.min(MAX_WORKSPACES) {
            let name = self.workspace_name(index);
            if let Some(first) = names.get(&name) {
                issues.push(format!(
                    "Duplicate workspace name {name:?} (workspaces {} and {}). Workspace names must be unique.",
                    first + 1, index + 1
                ));
            } else {
                names.insert(name, index);
            }
        }

        for (index, rule) in self.workspace_rules.iter().enumerate() {
            if rule.layout.is_none() && rule.display.is_none() {
                issues.push(format!("Workspace rule {index} has no layout or display"));
            }
            if let Some(preferences) = &rule.display
                && (preferences.is_empty()
                    || preferences.iter().any(|value| value.trim().is_empty()))
            {
                issues.push(format!("Workspace rule {index} display preferences must contain nonempty UUIDs, names, or keywords"));
            }
        }

        self.validate_app_rules(&mut issues);

        issues
    }

    fn validate_app_rules(&self, issues: &mut Vec<String>) {
        // Rules for different apps can share a title or AX role. A rule is only a duplicate
        // when it matches exactly the same windows as an earlier one, and since the earlier
        // rule wins a tie, the later one would never apply.
        let mut seen_matchers: HashMap<_, usize> = HashMap::default();

        for (index, rule) in self.app_rules.iter().enumerate() {
            fn field(value: Option<&str>) -> Option<&str> { value.filter(|v| !v.is_empty()) }
            let matcher = (
                field(rule.app_id.as_deref()).map(str::to_ascii_lowercase),
                field(rule.app_name.as_deref()).map(str::to_lowercase),
                field(rule.title_regex.as_deref()).map(str::to_owned),
                field(rule.title_substring.as_deref()).map(str::to_lowercase),
                field(rule.class.as_deref()).map(str::to_owned),
            );
            let first = *seen_matchers.entry(matcher).or_insert(index);
            if first != index {
                issues.push(format!(
                    "App rule {index} matches the same windows as rule {first}, so it never applies"
                ));
            }

            self.validate_single_app_rule(index, rule, issues);
        }
    }

    fn validate_single_app_rule(
        &self,
        index: usize,
        rule: &AppWorkspaceRule,
        issues: &mut Vec<String>,
    ) {
        let app_id_empty = rule.app_id.as_ref().is_none_or(std::string::String::is_empty);
        if app_id_empty
            && rule.app_name.is_none()
            && rule.title_regex.is_none()
            && rule.title_substring.is_none()
            && rule.class.is_none()
        {
            issues.push(format!(
                    "App rule {index} needs at least one matching condition (application, title or window class)"
                ));
        }

        if let Some(ref workspace) = rule.workspace
            && let WorkspaceSelector::Index(idx) = workspace
            && *idx >= self.default_workspace_count
        {
            issues.push(format!(
                "App rule {} references workspace {} but only {} workspaces will be created",
                index, idx, self.default_workspace_count
            ));
        }

        if let Some(position) = rule.position {
            if !position.x.is_finite()
                || !position.y.is_finite()
                || !(0.0..=1.0).contains(&position.x)
                || !(0.0..=1.0).contains(&position.y)
            {
                issues.push(format!(
                    "App rule {index} position x and y must be finite values between 0 and 1"
                ));
            }
            if !rule.floating {
                issues.push(format!(
                        "App rule {index} specifies position, but position only applies when floating = true"
                    ));
            }
        }

        if let Some(size) = rule.size {
            if size.w.is_none() && size.h.is_none() {
                issues.push(format!(
                    "App rule {index} size must specify at least one of w or h"
                ));
            }
            if size.w.is_some_and(|value| !value.is_finite() || value <= 0.0)
                || size.h.is_some_and(|value| !value.is_finite() || value <= 0.0)
            {
                issues.push(format!(
                    "App rule {index} size dimensions must be finite positive values"
                ));
            }
        }

        if let Some(ref app_id) = rule.app_id
            && !app_id.is_empty()
            && !app_id.contains('.')
        {
            issues.push(format!(
                        "App rule {index} has suspicious app_id '{app_id}' (should be bundle identifier like 'com.example.app')"
                    ));
        }

        if let Some(ref title_re) = rule.title_regex {
            if title_re.is_empty() {
                issues.push(format!("App rule {index} has empty title_regex"));
            } else if let Err(error) = RegexBuilder::new(title_re).case_insensitive(true).build() {
                issues.push(format!(
                    "App rule {index} has invalid title_regex '{title_re}': {error}"
                ));
            }
        }

        if rule.manage == Some(false)
            && (rule.workspace.is_some()
                || rule.floating
                || rule.position.is_some()
                || rule.size.is_some()
                || rule.focus)
        {
            issues.push(format!(
                    "App rule {index} sets manage = false, so its workspace, floating, position, size, and focus effects are ignored"
                ));
        }

        if rule.title_substring.as_deref() == Some("") {
            issues.push(format!("App rule {index} has empty title_substring"));
        }
        if rule.class.as_deref() == Some("") {
            issues.push(format!("App rule {index} has empty class"));
        }
    }
}

/// Editable configuration document representation before hotkey expansion.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ConfigSource {
    /// General, layout, UI, gesture, and input settings.
    pub settings: Settings,
    /// Key bindings active in the default binding mode.
    pub keys: std::collections::BTreeMap<String, WmCommand>,
    /// Named modal keymaps mapped from mode name to shortcut bindings.
    #[serde(default)]
    pub binding_modes:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, WmCommand>>,
    /// Virtual workspace counts, names, and matching rules.
    #[serde(default)]
    pub virtual_workspaces: VirtualWorkspaceSettings,
    /// Modifier combinations that can be reused in key bindings
    /// e.g., "comb1" = "Alt + Shift" allows using "comb1 + C" in keys
    #[serde(default)]
    pub modifier_combinations: std::collections::BTreeMap<String, String>,
}

/// Runtime configuration with expanded hotkeys and validated binding modes.
#[derive(Serialize, Clone, Debug)]
pub struct Config {
    /// General, layout, UI, gesture, and input settings.
    pub settings: Settings,
    /// Parsed default-mode hotkey bindings.
    pub keys: Vec<(Hotkey, WmCommand)>,
    /// Expanded key binding specifications for all modes, starting with `"default"`.
    #[serde(default)]
    pub binding_mode_specs: BindingModeSpecs,
    /// Virtual workspace counts, names, and matching rules.
    pub virtual_workspaces: VirtualWorkspaceSettings,
}

/// Ordered list of binding mode names paired with their expanded shortcut bindings.
pub type BindingModeSpecs = Vec<(String, Vec<(String, WmCommand)>)>;

/// Top-level window manager behavior, layout, UI, gesture, and input settings.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
#[setting(group = "general")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "config section mirrors user-facing boolean settings"
)]
pub struct Settings {
    #[serde(default = "default_animate")]
    /// Animate windows when their layout changes. On unless the config turns it off.
    #[setting(
        label = "Animate window changes",
        group = "general",
        aliases = "animation transitions motion"
    )]
    pub animate: bool,
    #[serde(default = "default_animation_duration")]
    /// Duration of a window animation, in seconds.
    // #[setting(
    //     label = "Duration (seconds)",
    //     group = "general",
    //     enabled_by = "animate",
    //     aliases = "animation speed seconds"
    // )]
    #[setting(ignore)]
    pub animation_duration: f64,
    #[serde(default = "default_animation_fps")]
    /// Frames per second during a window animation. Zero uses each destination display rate.
    // #[setting(
    //     label = "Frame rate",
    //     group = "general",
    //     enabled_by = "animate",
    //     aliases = "animation fps performance"
    // )]
    #[setting(ignore)]
    pub animation_fps: f64,
    #[serde(default)]
    /// The timing curve used for window animations.
    // #[setting(
    //     label = "Animation easing",
    //     group = "general",
    //     choices,
    //     enabled_by = "animate",
    //     aliases = "transition curve"
    // )]
    #[setting(ignore)]
    pub animation_easing: AnimationEasing,
    #[serde(default)]
    /// New tiled windows grow into their tile from a little smaller, in step with the layout's
    /// slide. Needs `animate`; without it new windows appear in their tile.
    #[setting(ignore)]
    pub window_open_close_animation: bool,
    #[serde(default = "yes")]
    /// Start Wave with automatic tiling turned off.
    #[setting(
        label = "Start with tiling disabled",
        group = "general",
        aliases = "floating startup automatic tiling"
    )]
    pub default_disable: bool,
    #[serde(default = "yes")]
    /// Move the pointer into the window when focus changes.
    #[setting(
        label = "Move pointer to focused window",
        group = "pointer",
        aliases = "mouse follows focus cursor warp"
    )]
    pub mouse_follows_focus: bool,
    #[serde(default = "yes")]
    /// Hide the pointer after moving it into the focused window.
    #[setting(
        label = "Hide pointer after focusing",
        group = "pointer",
        enabled_by = "mouse_follows_focus",
        aliases = "hide mouse cursor"
    )]
    pub mouse_hides_on_focus: bool,
    #[serde(default = "yes")]
    /// Focus a window when the pointer moves over it.
    #[setting(
        label = "Focus follows pointer",
        group = "pointer",
        order = 0,
        aliases = "ffm focus follows mouse hover autofocus"
    )]
    pub focus_follows_mouse: bool,
    /// Treat vertically stacked displays as a horizontal pointer chain.
    /// `top-to-bottom` maps higher displays to the left; `bottom-to-top` reverses it.
    #[serde(default)]
    #[setting(ignore)]
    pub horizontal_mouse_warp: Option<HorizontalMouseWarp>,
    /// Hotkey that disables focus-follows-mouse while held.
    /// Accepts either a full hotkey (e.g. "Ctrl + A") or a modifier-only spec (e.g. "Ctrl")
    #[serde(default)]
    #[setting(ignore)]
    pub focus_follows_mouse_disable_hotkey: Option<HotkeySpec>,
    /// Apps that should not trigger automatic workspace switching when activated.
    /// List of bundle identifiers (e.g., "com.apple.Spotlight") that often
    /// inappropriately steal focus and shouldn't cause workspace switches.
    #[serde(default)]
    #[setting(
        label = "Autofocus blacklist",
        group = "advanced",
        custom,
        aliases = "focus exclude ignore app"
    )]
    pub auto_focus_blacklist: Vec<String>,
    /// Tiling layout and gap configuration.
    #[serde(default)]
    #[setting(ignore)]
    pub layout: LayoutSettings,
    /// User interface configuration for borders, tab bars, overview, and menu bar.
    #[serde(default)]
    #[setting(ignore)]
    pub ui: UiSettings,
    /// Trackpad gesture settings
    #[serde(default)]
    #[setting(ignore)]
    pub gestures: GestureSettings,
    /// Modifier-assisted dragging and tiled-window drop settings.
    #[serde(default)]
    #[setting(ignore)]
    pub drag_drop: DragDropSettings,
    /// Caps Lock as the Hyper key.
    #[serde(default)]
    #[setting(ignore)]
    pub caps_lock: CapsLockSettings,

    /// Commands to run on startup (e.g., for subscribing to events)
    #[serde(default)]
    #[setting(
        label = "Startup commands",
        group = "advanced",
        custom,
        aliases = "launch run shell exec"
    )]
    pub run_on_start: Vec<String>,

    /// Enable hot-reloading of the config file when it changes
    #[serde(default = "yes")]
    /// Reload the configuration automatically when the file changes.
    #[setting(
        label = "Reload config when edited externally",
        group = "advanced",
        aliases = "configuration file automatic reload toml"
    )]
    pub hot_reload: bool,
}

/// Direction used when mapping vertically stacked displays into a horizontal pointer chain.
#[derive(Serialize, Deserialize, Debug, Copy, Clone, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum HorizontalMouseWarp {
    /// Maps higher displays to the left and lower displays to the right.
    TopToBottom,
    /// Maps lower displays to the left and higher displays to the right.
    BottomToTop,
}

/// Settings for visual overlays, indicators, and window borders.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct UiSettings {
    /// Menu bar workspace and status indicator settings.
    #[serde(default)]
    pub menu_bar: MenuBarSettings,
    /// Tab bar settings for stacked windows.
    #[serde(default)]
    pub stack_line: StackLineSettings,
    /// Workspace overview settings.
    #[serde(default)]
    pub mission_control: MissionControlSettings,
    /// Window outline border settings.
    #[serde(default)]
    pub borders: BorderSettings,
}

/// The outlines ripple draws around windows: one per window, in the active color on the focused
/// window and the inactive color on the rest, fading between them as focus moves.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
#[setting(group = "borders")]
pub struct BorderSettings {
    /// Draw the border.
    #[serde(default)]
    pub enabled: bool,
    /// Outline width, in points.
    #[serde(default = "default_border_width")]
    #[setting(enabled_by = "enabled", unit = "pt")]
    pub width: f64,
    /// The corner radius of the windows it outlines, in points.
    #[serde(default = "default_border_radius")]
    #[setting(enabled_by = "enabled", unit = "pt")]
    pub radius: f64,
    /// The focused window's outline color, as `#rrggbb` or `#rrggbbaa`, or `system` for the
    /// Windows accent color.
    #[serde(default = "default_border_active_color")]
    #[setting(enabled_by = "enabled")]
    pub active_color: String,
    /// The other windows' outline color, as `#rrggbb` or `#rrggbbaa`, or `system`.
    #[serde(default = "default_border_inactive_color")]
    #[setting(enabled_by = "enabled")]
    pub inactive_color: String,
    /// Outline unfocused windows too. When off, unfocused windows use the system border.
    #[serde(default = "yes")]
    #[setting(enabled_by = "enabled")]
    pub inactive: bool,
}

impl Default for BorderSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            width: default_border_width(),
            radius: default_border_radius(),
            active_color: default_border_active_color(),
            inactive_color: default_border_inactive_color(),
            inactive: true,
        }
    }
}

fn default_border_width() -> f64 { 2.0 }
fn default_border_radius() -> f64 { 16.4 }
fn default_border_active_color() -> String { crate::common::config::SYSTEM_COLOR.into() }
fn default_border_inactive_color() -> String { crate::common::config::SYSTEM_COLOR.into() }

impl BorderSettings {
    /// Validates border dimensions and color values, returning any issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();
        if !self.width.is_finite() || self.width <= 0.0 {
            issues.push(format!("ui.borders.width must be positive, got {}", self.width));
        }
        if !self.radius.is_finite() || self.radius < 0.0 {
            issues.push(format!(
                "ui.borders.radius must be non-negative, got {}",
                self.radius
            ));
        }
        for (key, color) in [
            ("active_color", &self.active_color),
            ("inactive_color", &self.inactive_color),
        ] {
            if key == "active_color" && color == "theme" {
                continue;
            }
            if color != crate::common::config::SYSTEM_COLOR && parse_hex_color(color).is_none() {
                let extra = if key == "active_color" { ", theme" } else { "" };
                issues.push(format!(
                    "ui.borders.{key} must be #rrggbb, #rrggbbaa{extra} or system, got {color:?}"
                ));
            }
        }
        issues
    }
}

/// Reads `#rrggbb` or `#rrggbbaa` as red, green, blue and alpha from 0 to 1.
pub fn parse_hex_color(hex: &str) -> Option<[f64; 4]> {
    Some(parse_hex_rgba(hex)?.map(|channel| f64::from(channel) / 255.0))
}

/// `#rrggbb` or `#rrggbbaa` as red, green, blue and alpha bytes; alpha is 255 when left out.
pub fn parse_hex_rgba(hex: &str) -> Option<[u8; 4]> {
    let digits = hex.strip_prefix('#')?;
    if !matches!(digits.len(), 6 | 8) || !digits.is_ascii() {
        return None;
    }
    let channel = |i: usize| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok();
    Some([
        channel(0)?,
        channel(2)?,
        channel(4)?,
        if digits.len() == 8 { channel(6)? } else { 255 },
    ])
}

/// Trackpad swipe gesture settings for switching virtual workspaces.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
#[setting(group = "main")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "config section mirrors user-facing boolean gesture settings"
)]
pub struct GestureSettings {
    /// Enable horizontal swipes to switch virtual workspaces
    #[serde(default)]
    #[setting(label = "Enabled", group = "main")]
    pub enabled: bool,
    /// If true, consume horizontal swipe events owned by Wave so macOS and the
    /// foreground app do not also handle them.
    #[serde(default = "yes")]
    #[setting(label = "Consume macOS workspace swipe", group = "main")]
    pub consume_dock_swipe: bool,
    /// Invert horizontal direction (swap next/prev)
    #[serde(default)]
    #[setting(label = "Invert direction", group = "main")]
    pub invert_horizontal_swipe: bool,
    /// Maximum absolute Y delta allowed for the gesture to count as horizontal
    #[serde(default = "default_swipe_vertical_tolerance")]
    #[setting(label = "Vertical tolerance", group = "advanced")]
    pub swipe_vertical_tolerance: f64,
    /// If true, attempt to skip empty workspaces on swipe (if supported)
    #[serde(default)]
    #[setting(label = "Skip empty workspaces", group = "main")]
    pub skip_empty: bool,
    /// Number of fingers required for swipe (default = 3)
    #[serde(default = "default_swipe_fingers")]
    #[setting(label = "Fingers", group = "main")]
    pub fingers: usize,
    /// Normalized horizontal distance (0..1) required to fire a swipe
    #[serde(default = "default_distance_pct")]
    #[setting(label = "Distance (%)", group = "advanced", scale = 100.0)]
    pub distance_pct: f64,
    /// Enable haptic feedback when a swipe commits
    #[serde(default = "yes")]
    #[setting(label = "Haptic feedback", group = "main")]
    pub haptics_enabled: bool,
    /// Haptic feedback pattern (generic | alignment | `level_change`)
    #[serde(default)]
    #[setting(label = "Haptic pattern", group = "advanced", choices)]
    pub haptic_pattern: HapticPattern,
}

impl Default for GestureSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            consume_dock_swipe: true,
            invert_horizontal_swipe: false,
            swipe_vertical_tolerance: default_swipe_vertical_tolerance(),
            skip_empty: true,
            fingers: default_swipe_fingers(),
            distance_pct: default_distance_pct(),
            haptics_enabled: true,
            haptic_pattern: HapticPattern::LevelChange,
        }
    }
}

///
/// Serialized values are `cmd`, `alt`, `shift`, `ctrl`, `fn`, or a combination in
/// key-binding syntax such as `Ctrl + Alt + Shift + Meta`.
#[derive(Debug, PartialEq, Clone, Copy, Default, Eq, SerializeDisplay, DeserializeFromStr)]
pub enum MouseModifier {
    /// Globe/Fn. This is the default because it rarely conflicts with apps.
    #[default]
    Fn,
    /// One or more modifier families. One family matches while held, two or more match exactly.
    Keys(Modifiers),
}

impl std::str::FromStr for MouseModifier {
    type Err = anyhow::Error;

    /// Parses a key binding's modifiers, such as `command` or `Ctrl + Alt`. Left/right
    /// spellings stand for either side.
    fn from_str(spec: &str) -> Result<Self, Self::Err> {
        if spec.trim().eq_ignore_ascii_case("fn") {
            return Ok(Self::Fn);
        }

        Ok(Self::Keys(modifiers_from_str(spec)?.families()))
    }
}

impl std::fmt::Display for MouseModifier {
    /// Use the legacy canonical names when serializing single modifiers.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fn => f.write_str("fn"),
            Self::Keys(Modifiers::META) => f.write_str("cmd"),
            Self::Keys(Modifiers::ALT) => f.write_str("alt"),
            Self::Keys(Modifiers::SHIFT) => f.write_str("shift"),
            Self::Keys(Modifiers::CONTROL) => f.write_str("ctrl"),
            Self::Keys(modifiers) => write!(f, "{modifiers}"),
        }
    }
}

/// Operation reserved for a modifier-plus-mouse-button gesture.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, Eq, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum MouseAction {
    /// Do not capture this button; the click is delivered normally.
    #[setting(label = "Pass through")]
    None,
    /// Move a window from anywhere inside it.
    #[default]
    #[setting(label = "Move window")]
    Move,
}

/// Action used when a tiled window is released in another tile's center zone.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, Eq, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum MouseDropAction {
    /// Exchange the source and target's logical layout positions.
    #[default]
    Swap,
    /// Move the source into the target's stack/group and select the source.
    Stack,
}

/// Caps Lock as ripple's Hyper key, as Raycast's Hyper Key does on macOS.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct CapsLockSettings {
    /// Holding Caps Lock is Hyper, for bindings such as `Hyper + H`. ripple catches those
    /// presses itself, so apps never see them.
    #[serde(default = "yes")]
    #[setting(label = "Caps Lock is Hyper", order = 0)]
    pub hyper: bool,
    /// What tapping Caps Lock on its own does.
    #[serde(default)]
    #[setting(label = "Tapping Caps Lock", choices, order = 1)]
    pub tap: CapsLockTap,
}

impl Default for CapsLockSettings {
    fn default() -> Self {
        Self {
            hyper: true,
            tap: CapsLockTap::default(),
        }
    }
}

/// What tapping Caps Lock does when it's the Hyper key.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, Eq, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum CapsLockTap {
    /// Turns Caps Lock on or off, as it always did.
    CapsLock,
    /// Presses Escape.
    Escape,
    /// Nothing.
    #[default]
    Nothing,
}

/// Modifier mouse actions and native tiled-window drop settings.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct DragDropSettings {
    /// Enable trackpad feedback after a successful window drop.
    #[serde(default = "yes")]
    #[setting(label = "Haptic feedback", order = 7)]
    pub haptics_enabled: bool,
    /// Enables native drag targeting and modifier mouse actions.
    #[serde(default = "yes")]
    #[setting(order = 0)]
    pub enabled: bool,
    /// Modifier held with `action1` or `action2`: `cmd`, `alt`, `shift`, `ctrl`, `fn`,
    /// or a combination such as `Ctrl + Alt + Shift + Meta` (`fn` can't be combined).
    /// Left/right spellings such as `AltRight` match either side. A single modifier works
    /// while held; a combination must be held exactly.
    #[serde(default)]
    #[setting(custom, order = 1)]
    pub modifier: MouseModifier,
    /// Left-button action while the configured modifier is held.
    #[serde(default)]
    #[setting(label = "Primary button", choices, order = 2)]
    pub action1: MouseAction,
    /// Right-button action while the configured modifier is held.
    #[serde(default = "default_mouse_action_none")]
    #[setting(label = "Secondary button", choices, order = 3)]
    pub action2: MouseAction,
    /// Center-zone action for tiled move drops.
    #[serde(default)]
    #[setting(label = "Drop in center", choices, order = 4)]
    pub drop_action: MouseDropAction,
    /// Depth of each edge zone as a fraction of the destination window's size.
    /// Valid values are `0.10..=0.45`; the default is `0.25`.
    #[serde(default = "default_drop_zone_fraction")]
    #[setting(label = "Center drop zone (%)", scale = 100.0, order = 5)]
    pub drop_zone_fraction: f64,
    /// While a tiled window is dragged, shows where it would land: a see-through, rounded tile
    /// in the accent color, repainted only when the target changes.
    #[serde(default = "yes")]
    #[setting(label = "Show drop preview", order = 6)]
    pub preview: bool,
}

impl Default for DragDropSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            haptics_enabled: true,
            modifier: MouseModifier::Fn,
            action1: MouseAction::Move,
            action2: MouseAction::None,
            drop_action: MouseDropAction::Swap,
            drop_zone_fraction: default_drop_zone_fraction(),
            preview: true,
        }
    }
}

/// Which workspaces are shown in the menu bar.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum MenuBarDisplayMode {
    /// Show all workspaces.
    #[default]
    All,
    /// Show only the active workspace.
    Active,
}

/// Text format used for workspace labels in the menu bar.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum ActiveWorkspaceLabel {
    /// Display workspace numbers.
    #[default]
    Index,
    /// Display workspace names.
    Name,
}

/// Visual representation of workspaces in the menu bar.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceDisplayStyle {
    /// Show icons representing each workspace's layout.
    #[default]
    Layout,
    /// Show text labels for each workspace.
    Label,
}

/// Settings controlling the menu bar workspace indicator.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "config section mirrors user-facing boolean menu bar settings"
)]
pub struct MenuBarSettings {
    #[serde(default = "yes")]
    /// Show Wave and workspace information in the menu bar.
    #[setting(label = "Show menu bar indicator")]
    pub enabled: bool,
    #[serde(default)]
    /// Include workspaces without windows in the menu bar.
    #[setting(label = "Show empty workspaces")]
    pub show_empty: bool,
    #[serde(default = "yes")]
    /// Show the active binding mode beside workspaces, except in default mode.
    #[setting(label = "Show binding mode", enabled_by = "enabled")]
    pub show_binding_mode: bool,
    #[serde(default)]
    /// Only show workspaces from the display currently hosting the active menu bar.
    #[setting(label = "Only show current display", enabled_by = "enabled")]
    pub current_display_only: bool,
    #[serde(default)]
    /// Choose whether to show all workspaces or only the active one.
    #[setting(label = "Workspaces to show", choices, enabled_by = "enabled")]
    pub mode: MenuBarDisplayMode,
    #[serde(default)]
    /// Choose workspace numbers or names when using the label display style.
    #[setting(label = "Workspace labels", choices, enabled_by = "enabled")]
    pub active_label: ActiveWorkspaceLabel,
    #[serde(default)]
    /// Show workspace labels or layout indicators.
    #[setting(label = "Display style", choices, enabled_by = "enabled")]
    pub display_style: WorkspaceDisplayStyle,
    #[serde(default)]
    /// Wrap workspace labels or layout indicators in brackets when a window is fullscreen.
    #[setting(label = "Show fullscreen indicator", enabled_by = "enabled")]
    pub show_fullscreen_indicator: bool,
    #[serde(default = "default_layout_folder")]
    /// Folder containing custom layout indicator images.
    #[setting(label = "Layout folder", custom, enabled_by = "enabled")]
    pub layout_folder: PathBuf,
}

impl MenuBarSettings {
    /// Returns `layout_folder` with a leading `~` expanded to the user's home directory.
    pub fn resolved_layout_folder(&self) -> PathBuf {
        let Ok(relative) = self.layout_folder.strip_prefix("~") else {
            return self.layout_folder.clone();
        };
        dirs::home_dir().map_or_else(|| self.layout_folder.clone(), |home| home.join(relative))
    }
}

impl Default for MenuBarSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_empty: false,
            show_binding_mode: true,
            current_display_only: false,
            mode: MenuBarDisplayMode::default(),
            active_label: ActiveWorkspaceLabel::default(),
            display_style: WorkspaceDisplayStyle::default(),
            show_fullscreen_indicator: false,
            layout_folder: default_layout_folder(),
        }
    }
}

/// Appearance and placement settings for stacked-window tab bars.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct StackLineSettings {
    /// Show native Liquid Glass tabs beside stacked windows.
    #[serde(default = "yes")]
    #[setting(label = "Enabled")]
    pub enabled: bool,
    #[serde(default)]
    /// What hovering a tab does: just highlight it, or select it as a click would.
    #[setting(label = "Interaction", choices, enabled_by = "enabled")]
    pub hover: StackLineHoverMode,
    #[serde(default)]
    /// Where the tabs sit for a horizontal stack.
    #[setting(label = "Horizontal placement", choices, enabled_by = "enabled")]
    pub horiz_placement: HorizontalPlacement,
    #[serde(default)]
    /// Where the tabs sit for a vertical stack; their titles run along the bar.
    #[setting(label = "Vertical placement", choices, enabled_by = "enabled")]
    pub vert_placement: VerticalPlacement,
    #[serde(default = "default_stack_line_thickness")]
    /// Thickness of the tab bar, in points (at least 20).
    #[setting(label = "Thickness (points)", enabled_by = "enabled")]
    pub thickness: f64,
    #[serde(default)]
    /// Space between the tab bar and its windows, in points.
    #[setting(label = "Spacing (points)", enabled_by = "enabled")]
    pub spacing: f64,
}

impl Default for StackLineSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            hover: StackLineHoverMode::default(),
            horiz_placement: HorizontalPlacement::default(),
            vert_placement: VerticalPlacement::default(),
            thickness: default_stack_line_thickness(),
            spacing: 0.0,
        }
    }
}

/// The height of a stack's tab bar, as wave drew it.
const STACK_TAB_BAR_HEIGHT: f64 = 28.0;
fn default_stack_line_thickness() -> f64 { STACK_TAB_BAR_HEIGHT }

impl StackLineSettings {
    /// The native tab bar is unusable below this thickness.
    pub const MIN_THICKNESS: f64 = 20.0;

    /// Validates tab bar thickness and spacing, returning any issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();
        if !self.thickness.is_finite() || self.thickness < Self::MIN_THICKNESS {
            issues.push(format!(
                "ui.stack_line.thickness must be at least {}, got {}",
                Self::MIN_THICKNESS,
                self.thickness
            ));
        }
        if !self.spacing.is_finite() || self.spacing < 0.0 {
            issues.push(format!(
                "ui.stack_line.spacing must be non-negative, got {}",
                self.spacing
            ));
        }
        issues
    }
}

/// Values keep their pre-native meanings so existing configs behave as before.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum StackLineHoverMode {
    /// Hovering a tab selects it, as a click would.
    #[setting(label = "Select on hover")]
    Click,
    /// Hovering only highlights a tab; click to select it.
    #[default]
    #[setting(label = "Click to select")]
    Hover,
}

impl StackLineHoverMode {
    /// Returns `true` when hovering a tab selects it without clicking.
    pub fn selects_on_hover(self) -> bool { self == Self::Click }
}

/// Edge where a horizontal stack's tab bar is placed.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum HorizontalPlacement {
    /// Place the tab bar along the top edge.
    #[default]
    Top,
    /// Place the tab bar along the bottom edge.
    Bottom,
}

/// Edge where a vertical stack's tab bar is placed.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum VerticalPlacement {
    /// Place the tab bar along the left edge.
    #[default]
    Left,
    /// Place the tab bar along the right edge.
    Right,
}

/// Space a stack gives up to its tab bar, and on which edge.
#[derive(Debug, PartialEq, Clone, Copy, Default)]
pub struct StackLineReserve {
    /// Tab bar thickness in points or pixels.
    pub thickness: f64,
    /// Gap between the tab bar and its windows.
    pub spacing: f64,
    /// Placement edge for horizontal stacks.
    pub horiz: HorizontalPlacement,
    /// Placement edge for vertical stacks.
    pub vert: VerticalPlacement,
}

impl StackLineReserve {
    /// The bar's thickness and spacing times `scale`, from points to a display's pixels.
    #[must_use]
    pub fn scaled(&self, scale: f64) -> StackLineReserve {
        StackLineReserve {
            thickness: (self.thickness * scale).round(),
            spacing: (self.spacing * scale).round(),
            ..*self
        }
    }

    /// Thickness plus spacing; nothing when the bar is absent.
    pub fn total(&self) -> f64 {
        if self.thickness > 0.0 {
            self.thickness + self.spacing
        } else {
            0.0
        }
    }

    /// The reservation along one axis of a node of `kind`. Horizontal stacks give up
    /// height for a bar above or below; vertical stacks give up width for one beside.
    pub fn on_axis(&self, kind: crate::layout_engine::LayoutKind, horizontal: bool) -> f64 {
        use crate::layout_engine::LayoutKind::{HorizontalStack, VerticalStack};
        match (kind, horizontal) {
            (HorizontalStack, false) | (VerticalStack, true) => self.total(),
            _ => 0.0,
        }
    }

    /// Shrinks a stack's frame to leave room for its bar.
    pub fn inset(
        &self,
        mut rect: crate::geometry::Rect,
        horizontal_stack: bool,
    ) -> crate::geometry::Rect {
        let reserve = self.total();
        if horizontal_stack {
            let reserve = reserve.min(rect.size.height);
            if self.horiz == HorizontalPlacement::Top {
                rect.origin.y += reserve;
            }
            rect.size.height -= reserve;
        } else {
            let reserve = reserve.min(rect.size.width);
            if self.vert == VerticalPlacement::Left {
                rect.origin.x += reserve;
            }
            rect.size.width -= reserve;
        }
        rect
    }

    /// The bar's own frame along the reserved edge of a stack's frame, never beyond it.
    pub fn bar(
        &self,
        rect: crate::geometry::Rect,
        horizontal_stack: bool,
    ) -> crate::geometry::Rect {
        use crate::geometry::{Point, Rect, Size};
        let (o, s) = (rect.origin, rect.size);
        let t = self.thickness.min(if horizontal_stack { s.height } else { s.width }).max(0.0);
        match (horizontal_stack, self.horiz, self.vert) {
            (true, HorizontalPlacement::Top, _) => Rect::new(o, Size::new(s.width, t)),
            (true, HorizontalPlacement::Bottom, _) => {
                Rect::new(Point::new(o.x, o.y + s.height - t), Size::new(s.width, t))
            }
            (false, _, VerticalPlacement::Left) => Rect::new(o, Size::new(t, s.height)),
            (false, _, VerticalPlacement::Right) => {
                Rect::new(Point::new(o.x + s.width - t, o.y), Size::new(t, s.height))
            }
        }
    }
}

/// Settings for the workspace overview UI.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default, ConfigSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "config section mirrors user-facing boolean overview settings"
)]
pub struct MissionControlSettings {
    #[serde(default)]
    /// Release the shortcut key and all modifier keys to switch to the selected window or workspace.
    /// When turned off, press Return or click to switch.
    #[setting(
        label = "Switch windows when shortcut keys are released",
        enabled_by = "enabled"
    )]
    pub activate_on_hotkey_release: bool,
    /// Include workspaces without windows in Overview.
    #[serde(default = "yes")]
    #[setting(label = "Show empty workspaces", enabled_by = "enabled")]
    pub show_empty_workspaces: bool,
    #[serde(default = "yes")]
    /// Show a preview of each window in Overview. Requires Screen Recording permission.
    #[setting(label = "Window previews", enabled_by = "enabled")]
    pub window_previews: bool,
    #[serde(default)]
    /// Enable the workspace Overview. Requires restarting Wave.
    #[setting(label = "Enabled", order = 0)]
    pub enabled: bool,
    #[serde(default)]
    /// Fade Overview labels and decorations in and out.
    #[setting(label = "Fade transitions", enabled_by = "enabled")]
    pub fade_enabled: bool,
    #[serde(default = "default_mission_control_fade_duration_ms")]
    /// Duration of Overview entry and camera navigation, in milliseconds.
    #[setting(label = "Animation duration", unit = "ms", enabled_by = "enabled")]
    pub fade_duration_ms: f64,
}

fn default_mission_control_fade_duration_ms() -> f64 { 180.0 }

fn default_drop_zone_fraction() -> f64 { 0.25 }

fn default_mouse_action_none() -> MouseAction { MouseAction::None }

fn default_master_stack_ratio() -> f64 { 0.6 }

fn default_master_stack_count() -> usize { 1 }

fn default_scrolling_column_width_ratio() -> f64 { 0.7 }
fn default_scrolling_preset_column_widths() -> Vec<f64> { vec![1.0 / 3.0, 0.5, 2.0 / 3.0] }

fn default_scrolling_min_column_width_ratio() -> f64 { 0.3 }

fn default_scrolling_max_column_width_ratio() -> f64 { 0.9 }

impl StackLineSettings {
    /// Computes the layout reservation for the tab bar, or zero thickness when disabled.
    pub fn reserve(&self) -> StackLineReserve {
        StackLineReserve {
            thickness: if self.enabled {
                self.thickness.max(0.0)
            } else {
                0.0
            },
            spacing: self.spacing,
            horiz: self.horiz_placement,
            vert: self.vert_placement,
        }
    }
}

/// Position where newly managed windows are inserted into a layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowInsertionPoint {
    /// Insert a new window immediately after the current selection.
    #[default]
    NextToSelection,
    /// Append a new window at the end of the layout tree.
    EndOfTree,
}

/// Options understood by every layout system.
///
/// These fields are flattened into both `[settings.layout]` and every
/// per-layout table. A per-layout value overrides the layout-wide value.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct BaseLayoutSettings {
    /// Where newly managed windows are inserted.
    #[serde(default)]
    #[setting(label = "New window position", custom)]
    pub window_insertion_point: Option<WindowInsertionPoint>,
}

/// Settings specific to the traditional tree tiling layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct TraditionalLayoutSettings {
    /// Shared layout options overriding `[settings.layout]` for traditional layout.
    #[serde(flatten)]
    #[setting(ignore)]
    pub base: BaseLayoutSettings,
    /// Use Sway-style sibling normalization when inserting nodes. New nodes receive the
    /// average sibling weight instead of splitting the selected node's share.
    #[serde(default = "yes")]
    #[setting(label = "Keep windows equally sized")]
    pub equalize_nodes: bool,
}

impl Default for TraditionalLayoutSettings {
    fn default() -> Self {
        Self {
            base: BaseLayoutSettings::default(),
            equalize_nodes: true,
        }
    }
}

/// Settings specific to the binary space partitioning (BSP) layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct BspLayoutSettings {
    /// Shared layout options overriding `[settings.layout]` for BSP layout.
    #[serde(flatten)]
    #[setting(ignore)]
    pub base: BaseLayoutSettings,
    /// Center a lone window at this width-to-height ratio.
    #[setting(label = "Single window aspect ratio", custom)]
    pub single_window_aspect_ratio: Option<f64>,
}

/// Configuration for the default layout mode, gaps, and per-layout options.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct LayoutSettings {
    /// Settings inherited by every layout type unless overridden by its table.
    #[serde(flatten)]
    #[setting(ignore)]
    pub base: BaseLayoutSettings,
    /// Layout used by workspaces without their own layout override.
    #[serde(default)]
    #[setting(label = "Default layout", choices)]
    pub mode: LayoutMode,
    /// Traditional layout configuration
    #[serde(default)]
    #[setting(ignore)]
    pub traditional: TraditionalLayoutSettings,
    /// BSP layout configuration
    #[serde(default)]
    #[setting(ignore)]
    pub bsp: BspLayoutSettings,
    /// Stack system configuration
    #[serde(default)]
    #[setting(ignore)]
    pub stack: StackSettings,
    /// Master/stack layout configuration
    #[serde(default)]
    #[setting(ignore)]
    pub master_stack: MasterStackSettings,
    /// Outer and inner window gap configuration.
    #[serde(default)]
    #[setting(ignore)]
    pub gaps: GapSettings,
    /// Scrolling layout configuration (niri-style columns)
    #[serde(default)]
    #[setting(ignore)]
    pub scrolling: ScrollingLayoutSettings,
}

/// Settings for the scrolling column layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct ScrollingLayoutSettings {
    /// Shared layout options overriding `[settings.layout]` for scrolling layout.
    #[serde(flatten)]
    #[setting(ignore)]
    pub base: BaseLayoutSettings,
    /// Whether to animate windows moving in the scrolling layout
    /// HIGHLY RECOMMENDED to leave this enabled.
    #[serde(default = "default_scrolling_animate")]
    #[setting(
        label = "Animate navigation",
        custom,
        aliases = "animation transitions motion"
    )]
    pub animate: Option<bool>,
    /// Default width of the active column, as a fraction of the screen width.
    #[serde(default = "default_scrolling_column_width_ratio")]
    #[setting(
        label = "Default column width",
        custom,
        aliases = "column width sizing percentages tiling"
    )]
    pub column_width_ratio: f64,
    /// Proportional column widths cycled in configured order.
    #[serde(default = "default_scrolling_preset_column_widths")]
    #[setting(
        label = "Width presets",
        custom,
        aliases = "column width presets cycle sizes"
    )]
    pub preset_column_widths: Vec<f64>,
    /// Keep a window's existing column width when it enters scrolling layout.
    #[serde(default = "yes")]
    #[setting(label = "Preserve window sizes")]
    pub preserve_window_sizes: bool,
    /// Fill the usable width when a workspace has only one scrolling column.
    /// The column's stored width is restored when another column is added.
    #[serde(default)]
    #[setting(label = "Expand single column", custom)]
    pub expand_single_column: bool,
    /// Minimum column width ratio allowed by resize commands.
    #[serde(default = "default_scrolling_min_column_width_ratio")]
    #[setting(
        label = "Minimum width",
        scale = 100.0,
        unit = "%",
        aliases = "minimum column width sizing percentages tiling"
    )]
    pub min_column_width_ratio: f64,
    /// Maximum column width ratio allowed by resize commands.
    #[serde(default = "default_scrolling_max_column_width_ratio")]
    #[setting(
        label = "Maximum width",
        scale = 100.0,
        unit = "%",
        aliases = "maximum column width sizing percentages tiling"
    )]
    pub max_column_width_ratio: f64,
    /// Sparse width overrides keyed by display UUID.
    #[serde(default)]
    #[setting(label = "Display settings", custom)]
    pub per_display: HashMap<String, ScrollingWidthOverride>,
    /// Alignment for the focused column (left, center, right).
    #[serde(default)]
    #[setting(label = "Alignment", choices)]
    pub alignment: ScrollingAlignment,
    /// Horizontal focus navigation behavior:
    /// - niri: reveal only as needed based on navigation direction.
    /// - anchored: always align focused column to `alignment`.
    ///   Gesture release pans freely in niri mode and snaps to alignment in anchored mode.
    #[serde(default)]
    #[setting(label = "Focus navigation", choices)]
    pub focus_navigation_style: ScrollingFocusNavigationStyle,
    /// Trackpad gestures for scrolling layout
    #[serde(default)]
    #[setting(ignore)]
    pub gestures: ScrollingGestureSettings,
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "serde default helper must return Option<bool> for the optional field"
)]
fn default_scrolling_animate() -> Option<bool> { Some(true) }

impl Default for ScrollingLayoutSettings {
    fn default() -> Self {
        Self {
            base: BaseLayoutSettings::default(),
            animate: Some(true),
            column_width_ratio: default_scrolling_column_width_ratio(),
            preset_column_widths: default_scrolling_preset_column_widths(),
            preserve_window_sizes: true,
            expand_single_column: false,
            min_column_width_ratio: default_scrolling_min_column_width_ratio(),
            max_column_width_ratio: default_scrolling_max_column_width_ratio(),
            per_display: HashMap::default(),
            alignment: ScrollingAlignment::default(),
            focus_navigation_style: ScrollingFocusNavigationStyle::default(),
            gestures: ScrollingGestureSettings::default(),
        }
    }
}

/// Per-display column width overrides for the scrolling layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct ScrollingWidthOverride {
    /// Optional default column width ratio override for this display.
    pub column_width_ratio: Option<f64>,
    /// Optional minimum column width ratio override for this display.
    pub min_column_width_ratio: Option<f64>,
    /// Optional maximum column width ratio override for this display.
    pub max_column_width_ratio: Option<f64>,
}

/// Screen edge occupied by the master area in the master/stack layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum MasterStackSide {
    /// Place the master area on the left side.
    #[default]
    Left,
    /// Place the master area on the right side.
    Right,
    /// Place the master area along the top edge.
    Top,
    /// Place the master area along the bottom edge.
    Bottom,
}

/// Horizontal alignment of the focused column in the scrolling layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum ScrollingAlignment {
    /// Align the focused column to the left edge.
    Left,
    /// Center the focused column on the screen.
    #[default]
    Center,
    /// Align the focused column to the right edge.
    Right,
}

/// Viewport scrolling strategy when moving focus horizontally.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum ScrollingFocusNavigationStyle {
    /// Scroll only as far as needed to reveal the newly focused column.
    #[default]
    Niri,
    /// Always align the focused column to the configured alignment.
    Anchored,
}

/// Settings specific to the master/stack tiling layout.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct MasterStackSettings {
    /// Shared layout options overriding `[settings.layout]` for master/stack layout.
    #[serde(flatten)]
    #[setting(ignore)]
    pub base: BaseLayoutSettings,
    /// Fraction of space reserved for the master area (0.05..0.95)
    #[serde(default = "default_master_stack_ratio")]
    #[setting(label = "Master width", custom)]
    pub master_ratio: f64,
    /// Number of windows kept in the master area (>= 1)
    #[serde(default = "default_master_stack_count")]
    #[setting(label = "Master windows")]
    pub master_count: usize,
    /// Edge of the screen where the master area is placed.
    #[serde(default)]
    #[setting(label = "Master side", choices)]
    pub master_side: MasterStackSide,
    /// Where new windows are inserted when the master area is already full
    #[serde(default = "default_master_stack_new_window_placement")]
    #[setting(label = "New windows", choices)]
    pub new_window_placement: MasterStackNewWindowPlacement,
    /// Orientation arrangement for the master area (override default derived from `master_side`)
    #[serde(default)]
    #[setting(label = "Master arrangement", custom)]
    pub master_arrangement: Option<crate::layout_engine::Orientation>,
    /// Orientation arrangement for the stack area (override default derived from `master_side`)
    #[serde(default)]
    #[setting(label = "Stack arrangement", custom)]
    pub stack_arrangement: Option<crate::layout_engine::Orientation>,
}

/// Target area for new windows when the master area is full.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum MasterStackNewWindowPlacement {
    /// Insert new windows into the master area.
    Master,
    /// Insert new windows into the stack area.
    Stack,
    /// Insert new windows into whichever area currently has focus.
    Focused,
}

/// Trackpad gesture settings for scrolling column viewports.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, ConfigSchema)]
#[serde(rename_all = "snake_case")]
pub struct ScrollingGestureSettings {
    /// Enable continuous horizontal viewport gestures
    #[serde(default)]
    #[setting(order = 0)]
    pub enabled: bool,
    /// Legacy value accepted for compatibility; scrolling animation controls gesture release.
    #[serde(default, skip_serializing)]
    #[setting(ignore)]
    pub animate: Option<bool>,
    /// Invert horizontal direction (swap left/right)
    #[serde(default)]
    #[setting(label = "Invert horizontal direction", order = 1)]
    pub invert_horizontal: bool,
    /// Maximum absolute Y delta allowed for the gesture to count as horizontal
    #[serde(default = "default_swipe_vertical_tolerance")]
    #[setting(order = 5)]
    pub vertical_tolerance: f64,
    /// Number of fingers required for scroll gesture
    #[serde(default = "default_swipe_fingers")]
    #[setting(order = 2)]
    pub fingers: usize,
    /// Retained for config compatibility; continuous scrolling uses a small intent dead zone
    #[deprecated(since = "0.6.3")]
    #[serde(default = "default_distance_pct")]
    #[setting(ignore)]
    pub distance_pct: f64,
    /// If true, scrolling past the end of the strip will trigger a workspace switch
    #[serde(default)]
    #[setting(label = "Continue into workspace swipe", order = 3)]
    pub propagate_to_workspace_swipe: bool,
    /// Edge travel in working-area widths required on release for one workspace switch.
    /// Measured directly as a fraction of the working-area width.
    #[serde(default = "default_overscroll_threshold")]
    #[setting(label = "Workspace switch threshold (%)", scale = 100.0, order = 6)]
    pub workspace_switch_threshold: f64,
}

impl Default for ScrollingGestureSettings {
    #[expect(
        deprecated,
        reason = "retains deprecated distance_pct field for config backwards compatibility"
    )]
    fn default() -> Self {
        Self {
            enabled: false,
            animate: None,
            invert_horizontal: false,
            vertical_tolerance: default_swipe_vertical_tolerance(),
            fingers: default_swipe_fingers(),
            distance_pct: default_distance_pct(),
            propagate_to_workspace_swipe: false,
            workspace_switch_threshold: default_overscroll_threshold(),
        }
    }
}

/// Default orientation chosen when creating a new window stack.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum StackDefaultOrientation {
    /// Orient the stack perpendicular to its parent container.
    Perpendicular,
    /// Use the same orientation as the parent container.
    Same,
    /// Always orient new stacks horizontally.
    Horizontal,
    /// Always orient new stacks vertically.
    Vertical,
}

/// Settings specific to window stacking.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct StackSettings {
    /// Shared layout options overriding `[settings.layout]` for stack layout.
    #[serde(flatten)]
    #[setting(ignore)]
    pub base: BaseLayoutSettings,
    /// Stack offset - how much each stacked window is offset (in pixels)
    /// With the enhanced stacking system, this creates meaningful visible edges
    /// for each window in the stack while the focused window remains fully visible.
    /// Recommended values: 30-50 pixels for good visibility.
    #[serde(default = "default_stack_offset")]
    #[setting(label = "Window offset (points)", aliases = "stack offset overlap")]
    pub stack_offset: f64,

    /// Default orientation behavior when stacking windows.
    /// Options:
    /// - "perpendicular" (default): choose the perpendicular orientation to the parent layout
    /// - "same": use the same orientation as the parent layout
    /// - "horizontal"/"vertical": explicitly use a specific orientation
    #[serde(default = "default_stack_orientation")]
    #[setting(label = "Orientation", choices)]
    pub default_orientation: StackDefaultOrientation,
}

/// Outer screen margins, inner window spacing, and per-display gap overrides.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct GapSettings {
    /// Space between tiled windows and screen edges, in points.
    #[serde(default)]
    pub outer: OuterGaps,
    /// Space between adjacent tiled windows, in points.
    #[serde(default)]
    pub inner: InnerGaps,
    /// Per-display gap overrides keyed by display UUID.
    #[serde(default)]
    pub per_display: HashMap<String, GapOverride>,
}

/// Margins between tiled windows and each edge of the display, in points.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct OuterGaps {
    /// Gap along the top edge of the display, in points.
    #[serde(default)]
    #[setting(label = "Top", custom)]
    pub top: f64,
    /// Gap along the left edge of the display, in points.
    #[serde(default)]
    #[setting(label = "Left", custom)]
    pub left: f64,
    /// Gap along the bottom edge of the display, in points.
    #[serde(default)]
    #[setting(label = "Bottom", custom)]
    pub bottom: f64,
    /// Gap along the right edge of the display, in points.
    #[serde(default)]
    #[setting(label = "Right", custom)]
    pub right: f64,
}

/// Spacing between adjacent tiled windows, in points.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default, ConfigSchema)]
#[serde(deny_unknown_fields)]
pub struct InnerGaps {
    /// Horizontal gap between side-by-side windows, in points.
    #[serde(default)]
    #[setting(label = "Horizontal", custom)]
    pub horizontal: f64,
    /// Vertical gap between stacked windows, in points.
    #[serde(default)]
    #[setting(label = "Vertical", custom)]
    pub vertical: f64,
}

/// Optional outer and inner gap overrides for a specific display.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct GapOverride {
    /// Optional outer gap override for this display.
    #[serde(default)]
    pub outer: Option<OuterGaps>,
    /// Optional inner gap override for this display.
    #[serde(default)]
    pub inner: Option<InnerGaps>,
}

impl Default for StackSettings {
    fn default() -> Self {
        Self {
            base: BaseLayoutSettings::default(),
            stack_offset: default_stack_offset(),
            default_orientation: default_stack_orientation(),
        }
    }
}

impl Default for MasterStackSettings {
    fn default() -> Self {
        Self {
            base: BaseLayoutSettings::default(),
            master_ratio: default_master_stack_ratio(),
            master_count: default_master_stack_count(),
            master_side: MasterStackSide::Left,
            new_window_placement: default_master_stack_new_window_placement(),
            master_arrangement: None,
            stack_arrangement: None,
        }
    }
}

impl Settings {
    /// Validates all settings sections and returns any human-readable issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        if std::time::Duration::try_from_secs_f64(self.animation_duration)
            .ok()
            .and_then(|duration| std::time::Instant::now().checked_add(duration))
            .is_none()
        {
            issues.push(format!(
                "animation_duration must be finite, representable and non-negative, got {}",
                self.animation_duration
            ));
        }

        if self.animation_fps != 0.0 && wave_motion::frame_interval(self.animation_fps).is_none() {
            issues.push(format!(
                "animation_fps must be 0 (auto) or yield a positive representable interval, got {}",
                self.animation_fps
            ));
        }

        issues.extend(self.layout.validate());
        issues.extend(self.ui.stack_line.validate());
        issues.extend(self.ui.borders.validate());

        if !(0.10..=0.45).contains(&self.drag_drop.drop_zone_fraction) {
            issues.push(format!(
                "drag_drop.drop_zone_fraction must be between 0.10 and 0.45, got {}",
                self.drag_drop.drop_zone_fraction
            ));
        }

        if self.gestures.swipe_vertical_tolerance < 0.0 {
            issues.push(format!(
                "gestures.swipe_vertical_tolerance must be non-negative, got {}",
                self.gestures.swipe_vertical_tolerance
            ));
        }

        issues
    }
}

impl LayoutSettings {
    /// Returns the per-layout [`BaseLayoutSettings`] override table for `mode`.
    pub fn base_for(&self, mode: LayoutMode) -> &BaseLayoutSettings {
        match mode {
            LayoutMode::Traditional => &self.traditional.base,
            LayoutMode::Bsp => &self.bsp.base,
            LayoutMode::Stack => &self.stack.base,
            LayoutMode::MasterStack => &self.master_stack.base,
            LayoutMode::Scrolling => &self.scrolling.base,
            LayoutMode::Floating => &self.base,
        }
    }

    /// Resolves the effective window insertion point for `mode`, falling back to global and default values.
    pub fn window_insertion_point_for(&self, mode: LayoutMode) -> WindowInsertionPoint {
        self.base_for(mode)
            .window_insertion_point
            .or(self.base.window_insertion_point)
            .unwrap_or_default()
    }

    /// Returns [`BaseLayoutSettings`] with all inherited options resolved for `mode`.
    pub fn resolved_base_for(&self, mode: LayoutMode) -> BaseLayoutSettings {
        BaseLayoutSettings {
            window_insertion_point: Some(self.window_insertion_point_for(mode)),
        }
    }

    /// Validates all layout subsections and returns any issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        issues.extend(self.stack.validate());

        issues.extend(self.master_stack.validate());

        issues.extend(self.gaps.validate());

        issues.extend(self.scrolling.validate());

        issues
    }
}

impl ScrollingLayoutSettings {
    /// Returns the effective `(default, min, max)` column width ratios for `display_id`.
    pub fn widths_for_display(&self, display_id: Option<&str>) -> (f64, f64, f64) {
        let override_ = display_id.and_then(|uuid| self.per_display.get(uuid));
        (
            override_.and_then(|o| o.column_width_ratio).unwrap_or(self.column_width_ratio),
            override_
                .and_then(|o| o.min_column_width_ratio)
                .unwrap_or(self.min_column_width_ratio),
            override_
                .and_then(|o| o.max_column_width_ratio)
                .unwrap_or(self.max_column_width_ratio),
        )
    }

    /// Returns a copy of these scrolling settings with per-display overrides applied for `display_id`.
    #[must_use]
    pub fn effective_for_display(&self, display_id: Option<&str>) -> Self {
        let mut resolved = self.clone();
        (
            resolved.column_width_ratio,
            resolved.min_column_width_ratio,
            resolved.max_column_width_ratio,
        ) = self.widths_for_display(display_id);
        resolved.per_display.clear();
        resolved
    }

    /// Validates scrolling column width ratios, per-display overrides, and gesture settings.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();
        Self::validate_widths("layout.scrolling", self.widths_for_display(None), &mut issues);
        for uuid in self.per_display.keys() {
            Self::validate_widths(
                &format!("layout.scrolling.per_display[{uuid}]"),
                self.widths_for_display(Some(uuid)),
                &mut issues,
            );
        }

        if self.gestures.vertical_tolerance < 0.0 {
            issues.push(format!(
                "layout.scrolling.gestures.vertical_tolerance must be non-negative, got {}",
                self.gestures.vertical_tolerance
            ));
        }

        issues
    }

    fn validate_widths(path: &str, (ratio, min, max): (f64, f64, f64), issues: &mut Vec<String>) {
        if !(0.0..=1.0).contains(&ratio) {
            issues.push(format!(
                "{path}.column_width_ratio must be between 0.0 and 1.0, got {ratio}",
            ));
        }
        if !(0.0..=1.0).contains(&min) {
            issues.push(format!(
                "{path}.min_column_width_ratio must be between 0.0 and 1.0, got {min}",
            ));
        }
        if !(0.0..=1.0).contains(&max) {
            issues.push(format!(
                "{path}.max_column_width_ratio must be between 0.0 and 1.0, got {max}",
            ));
        }
        if min > max {
            issues.push(format!(
                "{path}.min_column_width_ratio ({min}) must be <= max_column_width_ratio ({max})",
            ));
        }
        if !(min..=max).contains(&ratio) {
            issues.push(format!(
                "{path}.column_width_ratio ({ratio}) must be within min/max bounds",
            ));
        }
    }
}

impl StackSettings {
    /// Validates stack layout settings and returns any issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        if self.stack_offset < 0.0 {
            issues.push(format!(
                "stack_offset must be non-negative, got {}",
                self.stack_offset
            ));
        }

        issues
    }
}

impl MasterStackSettings {
    /// Validates master/stack layout settings and returns any issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        if !(0.05..=0.95).contains(&self.master_ratio) {
            issues.push(format!(
                "master_stack.master_ratio must be between 0.05 and 0.95, got {}",
                self.master_ratio
            ));
        }

        if self.master_count == 0 {
            issues.push("master_stack.master_count must be at least 1".to_string());
        }

        issues
    }
}

impl GapSettings {
    /// Validates outer, inner, and per-display gap settings and returns any issues found.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();

        issues.extend(self.outer.validate());

        issues.extend(self.inner.validate());

        for (uuid, overrides) in &self.per_display {
            if let Some(outer) = &overrides.outer {
                for issue in outer.validate() {
                    issues.push(format!("per_display[{uuid}] {issue}"));
                }
            }
            if let Some(inner) = &overrides.inner {
                for issue in inner.validate() {
                    issues.push(format!("per_display[{uuid}] {issue}"));
                }
            }
        }

        issues
    }

    /// These gaps in each display's pixels. Gaps are written in points, as on the Mac; a
    /// display at 125% has 1.25 pixels to the point. Each display gets its own override, its
    /// configured one scaled, so the layout engine finds it by display; others keep the points.
    #[must_use]
    pub fn scaled_for_displays<'a>(
        &self,
        displays: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> GapSettings {
        let mut scaled = GapSettings {
            outer: self.outer.clone(),
            inner: self.inner.clone(),
            per_display: HashMap::default(),
        };
        for (display, scale) in displays {
            let gaps = self.effective_for_display(Some(display));
            scaled.per_display.insert(display.to_owned(), GapOverride {
                outer: Some(gaps.outer.scaled(scale)),
                inner: Some(gaps.inner.scaled(scale)),
            });
        }
        scaled
    }

    /// Returns gap settings with any override for `display_id` merged in.
    #[must_use]
    pub fn effective_for_display(&self, display_id: Option<&str>) -> GapSettings {
        let mut resolved = GapSettings {
            outer: self.outer.clone(),
            inner: self.inner.clone(),
            per_display: HashMap::default(),
        };
        if let Some(uuid) = display_id
            && let Some(overrides) = self.per_display.get(uuid)
        {
            if let Some(outer_override) = &overrides.outer {
                resolved.outer = outer_override.clone();
            }
            if let Some(inner_override) = &overrides.inner {
                resolved.inner = inner_override.clone();
            }
        }
        resolved
    }
}

impl OuterGaps {
    /// Each gap times `scale`, to whole pixels.
    #[must_use]
    pub fn scaled(&self, scale: f64) -> OuterGaps {
        OuterGaps {
            top: (self.top * scale).round(),
            left: (self.left * scale).round(),
            bottom: (self.bottom * scale).round(),
            right: (self.right * scale).round(),
        }
    }

    /// Validates that all outer gaps are non-negative and returns any issues found.
    pub fn validate(&self) -> Vec<String> {
        [
            ("top", self.top),
            ("left", self.left),
            ("bottom", self.bottom),
            ("right", self.right),
        ]
        .into_iter()
        .filter(|(_, value)| *value < 0.0)
        .map(|(name, value)| format!("outer.{name} gap must be non-negative, got {value}"))
        .collect()
    }
}

impl InnerGaps {
    /// Each gap times `scale`, to whole pixels.
    #[must_use]
    pub fn scaled(&self, scale: f64) -> InnerGaps {
        InnerGaps {
            horizontal: (self.horizontal * scale).round(),
            vertical: (self.vertical * scale).round(),
        }
    }

    /// Validates that all inner gaps are non-negative and returns any issues found.
    pub fn validate(&self) -> Vec<String> {
        [("horizontal", self.horizontal), ("vertical", self.vertical)]
            .into_iter()
            .filter(|(_, value)| *value < 0.0)
            .map(|(name, value)| format!("inner.{name} gap must be non-negative, got {value}"))
            .collect()
    }
}

fn yes() -> bool { true }

fn default_stack_offset() -> f64 { 40.0 }

/// Returns the default stack orientation ([`StackDefaultOrientation::Perpendicular`]).
pub fn default_stack_orientation() -> StackDefaultOrientation {
    StackDefaultOrientation::Perpendicular
}

fn default_master_stack_new_window_placement() -> MasterStackNewWindowPlacement {
    MasterStackNewWindowPlacement::Master
}

fn default_animate() -> bool { true }

fn default_animation_duration() -> f64 { 0.22 }

fn default_animation_fps() -> f64 { 0.0 }

fn default_layout_folder() -> PathBuf { PathBuf::from("~/.config/ripple/layouts") }

fn default_workspace_count() -> usize { 4 }

fn default_workspace_names() -> Vec<String> {
    vec![
        "Main".to_string(),
        "Development".to_string(),
        "Communication".to_string(),
        "Utilities".to_string(),
    ]
}

// Interpreted as normalized fraction when <= 1.0. If > 1.0 and <= 100.0,
// it is treated as a percentage (e.g. 40.0 -> 0.40).
fn default_swipe_vertical_tolerance() -> f64 { 0.4 }
fn default_swipe_fingers() -> usize { 3 }
fn default_distance_pct() -> f64 { 0.08 }
fn default_overscroll_threshold() -> f64 { 0.55 }

/// Trackpad haptic feedback pattern played when a gesture commits.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy, Default, ConfigEnum)]
#[serde(rename_all = "snake_case")]
pub enum HapticPattern {
    /// Standard generic haptic feedback.
    Generic,
    /// Subtle alignment haptic feedback.
    Alignment,
    /// Crisp level-change haptic feedback.
    #[default]
    LevelChange,
}

impl ConfigSource {
    /// Returns the bindings table for `mode`, or `None` if the binding mode does not exist.
    pub fn keymap(&self, mode: &str) -> Option<&BTreeMap<String, WmCommand>> {
        if mode == "default" {
            Some(&self.keys)
        } else {
            self.binding_modes.get(mode)
        }
    }

    /// Returns a mutable reference to the bindings table for `mode`.
    ///
    /// # Errors
    ///
    /// Returns an error if `mode` is not `"default"` and does not exist in `binding_modes`.
    pub fn keymap_mut(&mut self, mode: &str) -> Result<&mut BTreeMap<String, WmCommand>, String> {
        if mode == "default" {
            Ok(&mut self.keys)
        } else {
            self.binding_modes.get_mut(mode).ok_or_else(|| "Keymap no longer exists".into())
        }
    }

    /// The hotkey a binding key triggers, with this source's modifier combinations.
    pub fn hotkey(&self, key: &str) -> Option<Hotkey> {
        Config::binding_hotkey(key, &self.modifier_combinations).map(|(_, hotkey)| hotkey)
    }

    /// The binding in `mode`, other than `except`, that the keys of `key` would also trigger.
    pub fn conflicting_binding(
        &self,
        mode: &str,
        key: &str,
        except: Option<&str>,
    ) -> Option<(&String, &WmCommand)> {
        let hotkey = self.hotkey(key)?;
        self.keymap(mode)?.iter().find(|(other, _)| {
            Some(other.as_str()) != except
                && self.hotkey(other).is_some_and(|other| other.overlaps(&hotkey))
        })
    }

    /// Binds `key` in `mode`, replacing the binding at `old`. Never overwrites another
    /// shortcut, and fails if `old` no longer holds `expected`, such as after a reload.
    ///
    /// # Errors
    ///
    /// Returns an error if `key` is invalid, overlaps another binding, `mode` does not exist, or
    /// `old` no longer matches `expected`.
    pub fn bind(
        &mut self,
        mode: &str,
        old: Option<(&str, &WmCommand)>,
        key: String,
        command: WmCommand,
    ) -> Result<(), String> {
        if self.hotkey(&key).is_none() {
            return Err(format!("“{key}” is not a valid shortcut"));
        }
        if let Some((other, _)) = self.conflicting_binding(mode, &key, old.map(|(old, _)| old)) {
            return Err(format!("“{other}” already uses this shortcut"));
        }
        let bindings = self.keymap_mut(mode)?;
        if let Some((old, expected)) = old {
            if bindings.get(old) != Some(expected) {
                return Err("This shortcut changed elsewhere; try again".into());
            }
            bindings.remove(old);
        }
        bindings.insert(key, command);
        Ok(())
    }

    /// Replace exactly the conflicts the user reviewed, as one source transaction.
    /// Validate the entire snapshot before touching any binding, including `old`.
    ///
    /// # Errors
    ///
    /// Returns an error if `key` is invalid, `mode` does not exist, `old` changed, or the set of
    /// conflicting bindings no longer matches `expected_conflicts`.
    pub fn bind_replacing(
        &mut self,
        mode: &str,
        old: Option<(&str, &WmCommand)>,
        key: String,
        command: WmCommand,
        expected_conflicts: &[(String, WmCommand)],
    ) -> Result<(), String> {
        let hotkey = self.hotkey(&key).ok_or_else(|| format!("“{key}” is not a valid shortcut"))?;
        let bindings = self.keymap(mode).ok_or("Shortcut mode no longer exists")?;
        if let Some((old, expected)) = old
            && bindings.get(old) != Some(expected)
        {
            return Err("This shortcut changed elsewhere; try again".into());
        }
        let conflicts: Vec<_> = bindings
            .iter()
            .filter(|(other, _)| {
                Some(other.as_str()) != old.map(|(old, _)| old)
                    && self.hotkey(other).is_some_and(|other| other.overlaps(&hotkey))
            })
            .map(|(key, command)| (key.clone(), command.clone()))
            .collect();
        if conflicts != expected_conflicts {
            return Err(
                "The conflicting shortcuts changed elsewhere. Record the keys again.".into(),
            );
        }
        let bindings = self.keymap_mut(mode)?;
        for (key, _) in expected_conflicts {
            bindings.remove(key);
        }
        if let Some((old, _)) = old {
            bindings.remove(old);
        }
        bindings.insert(key, command);
        Ok(())
    }

    fn check_keymap_name(&self, name: &str, old: Option<&str>) -> Result<(), String> {
        if name.is_empty()
            || name == "default"
            || self.binding_modes.contains_key(name) && old != Some(name)
        {
            Err("Choose a unique keymap name".into())
        } else {
            Ok(())
        }
    }

    /// Creates an empty binding mode named `name`.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is empty, `"default"`, or already exists.
    pub fn create_keymap(&mut self, name: String) -> Result<(), String> {
        self.check_keymap_name(&name, None)?;
        self.binding_modes.insert(name, BTreeMap::default());
        Ok(())
    }

    /// Renames binding mode `old` to `name` and rewrites binding references to it.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid/taken or `old` does not exist.
    pub fn rename_keymap(&mut self, old: &str, name: String) -> Result<(), String> {
        self.check_keymap_name(&name, Some(old))?;
        let bindings = self.binding_modes.remove(old).ok_or("Mode no longer exists")?;
        let target = name.clone();
        self.binding_modes.insert(name, bindings);
        self.rewrite_keymap_references(old, &target);
        Ok(())
    }

    /// Deletes binding mode `name` and rewrites references to `"default"`.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` does not exist.
    pub fn delete_keymap(&mut self, name: &str) -> Result<(), String> {
        self.binding_modes.remove(name).ok_or("Mode no longer exists")?;
        self.rewrite_keymap_references(name, "default");
        Ok(())
    }

    fn rewrite_keymap_references(&mut self, old: &str, target: &str) {
        use ripple_protocol::ReactorCommand;

        use crate::commands::WmCmd;
        use crate::model::reactor::Command;
        fn rewrite(command: &mut WmCommand, old: &str, target: &str) {
            match command {
                WmCommand::Wm(WmCmd::BindingMode(mode))
                | WmCommand::ReactorCommand(Command::Reactor(ReactorCommand::BindingMode(mode)))
                    if mode == old =>
                {
                    target.clone_into(mode);
                }
                WmCommand::Sequence(commands) => {
                    for command in commands.iter_mut() {
                        rewrite(command, old, target);
                    }
                }
                WmCommand::Wm(_)
                | WmCommand::ConfiguredLayout(_)
                | WmCommand::ReactorCommand(_) => {}
            }
        }
        for command in self
            .keys
            .values_mut()
            .chain(self.binding_modes.values_mut().flat_map(|map| map.values_mut()))
        {
            rewrite(command, old, target);
        }
    }
}
