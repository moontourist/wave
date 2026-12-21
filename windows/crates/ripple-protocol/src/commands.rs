use std::path::PathBuf;

use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::{
    Direction, DisplaySelector, LayoutMode, ResizeOrientation, RestoreScope, RestoreSource,
    WindowId, WorkspaceSelector,
};

/// Editable argument types shared by command discovery and native settings.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandArgument {
    /// A direction.
    Direction(Direction),
    /// Which way to resize.
    Orientation(ResizeOrientation),
    /// A workspace, by position or name.
    Workspace(WorkspaceSelector),
    /// A workspace's position, counting from 0.
    WorkspaceIndex(usize),
    /// A display.
    Display(DisplaySelector),
    /// A layout.
    Layout(LayoutMode),
    /// A hotkey mode's name.
    Keymap(String),
    /// A number.
    Number(f64),
    /// A whole number.
    Integer(i32),
    /// Whether to go backward.
    Backwards(bool),
}

/// A size ripple picks for a window that starts floating.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FloatingWindowSizePreset {
    /// Its own size if it fits the display, or most of the display if not.
    Smart,
}

/// The size a window takes when it starts floating.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FloatingWindowSize {
    /// This width and height.
    Dimensions {
        /// Width in pixels.
        w: f64,
        /// Height in pixels.
        h: f64,
    },
    /// A size ripple picks.
    Preset(FloatingWindowSizePreset),
}

/// How a window is placed when it starts floating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToggleWindowFloatingOptions {
    /// Center it on its display.
    #[serde(default)]
    pub center: bool,
    /// Its size, or `None` to keep the one it has.
    #[serde(default)]
    pub size: Option<FloatingWindowSize>,
}

/// Commands for the layout: focus, moving and resizing windows, and workspaces.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ripple_config_derive::CommandCatalog)]
#[serde(rename_all = "snake_case")]
#[command(
    group = 0,
    defaults(
        Direction = "Direction::Left",
        ResizeOrientation = "ResizeOrientation::Smart",
        LayoutMode = "LayoutMode::Traditional"
    )
)]
pub enum LayoutCommand {
    /// Focus the next window.
    #[command(group = 1, label = "Focus next window", order = 13)]
    NextWindow,
    /// Focus the previous window.
    #[command(group = 1, label = "Focus previous window", order = 14)]
    PrevWindow,
    /// Focus the next window in a direction.
    #[command(group = 1, label = "Focus window", order = 12)]
    MoveFocus(#[serde(rename = "direction")] Direction),
    /// Select the container around the selection.
    #[command(group = 1, label = "Focus parent", order = 15)]
    Ascend,
    /// Select inside the selected container.
    #[command(group = 1, label = "Focus child", order = 16)]
    Descend,
    /// Move the selected window in a direction.
    #[command(label = "Move window", order = 0)]
    MoveNode(Direction),
    /// Join the selected window with its neighbor in a direction, in one container.
    #[command(order = 1)]
    JoinWindow(Direction),
    /// Pull the neighbor in a direction into the selected column, or push the window out of it.
    #[command(order = 2)]
    ConsumeOrExpelWindow(Direction),
    /// Turn the selected container into a stack, or back.
    #[command(group = 4, order = 17)]
    ToggleStack,
    /// Turn the selected container's row into a column, or back.
    #[command(group = 4, order = 18)]
    ToggleOrientation,
    /// Give every window in the workspace an equal share.
    #[command(group = 4, order = 19)]
    Balance,
    /// Split the selected container back into separate windows.
    #[command(group = 4, order = 20)]
    UnjoinWindows,
    /// Move focus between the floating and the tiled windows.
    #[command(order = 4)]
    ToggleFocusFloating,
    /// Float the selected window, or tile it again.
    #[command(label = "Toggle floating", order = 3)]
    ToggleWindowFloating,
    /// Float the selected window with these options, or tile it again.
    #[command(skip, alias = "ToggleWindowFloating")]
    ToggleWindowFloatingWithOptions(ToggleWindowFloatingOptions),
    /// Make the selected window fill the display, or put it back.
    #[command(order = 5)]
    ToggleFullscreen,
    /// Make the selected window fill the display inside the gaps, or put it back.
    #[command(label = "Fullscreen within gaps", order = 6)]
    ToggleFullscreenWithinGaps,
    /// Make the selected window bigger.
    #[command(label = "Grow window", order = 7)]
    ResizeWindowGrow(ResizeOrientation),
    /// Make the selected window smaller.
    #[command(label = "Shrink window", order = 8)]
    ResizeWindowShrink(ResizeOrientation),
    /// Resize the selected window by `amount` pixels; negative shrinks it.
    #[command(order = 9, sample = "Self::ResizeWindowBy { amount: 10.0 }")]
    ResizeWindowBy {
        /// Pixels to add; negative shrinks it.
        amount: f64,
    },
    /// Scroll the scrolling layout's strip by `delta` pixels.
    #[command(
        group = 4,
        label = "Scroll strip by",
        order = 22,
        sample = "Self::ScrollStrip { delta: 100.0 }"
    )]
    ScrollStrip {
        /// Pixels to scroll; negative scrolls left.
        delta: f64,
    },
    /// Snap the scrolling layout's strip to the nearest column.
    #[command(group = 4, order = 23)]
    SnapStrip,
    /// Give the selected column the next of the preset widths.
    #[command(group = 4, label = "Cycle preset width", order = 24)]
    SwitchPresetColumnWidth {
        /// Take the previous preset instead.
        #[serde(default)]
        backwards: bool,
    },
    /// Center the selected column on the display.
    #[command(order = 10)]
    CenterSelection,
    /// Show the next workspace; `Some(true)` wraps around at the end.
    #[command(skip)]
    NextWorkspace(Option<bool>),
    /// Show the previous workspace; `Some(true)` wraps around at the start.
    #[command(skip)]
    PrevWorkspace(Option<bool>),
    /// Show the workspace at this position, counting from 0.
    #[command(skip)]
    SwitchToWorkspace(usize),
    /// Move a window to another workspace.
    #[command(skip)]
    MoveWindowToWorkspace {
        /// The workspace to move it to.
        workspace: WorkspaceSelector,
        /// Show that workspace afterward.
        follow: bool,
        /// The window's handle, or `None` for the selected window.
        window_id: Option<u32>,
    },
    /// Change a workspace's layout.
    #[command(group = 4, label = "Set layout to", order = 21)]
    SetWorkspaceLayout {
        /// The workspace's position, or `None` for the active one.
        workspace: Option<usize>,
        /// The layout to use.
        mode: LayoutMode,
    },
    /// Add a workspace to the active display.
    #[command(skip)]
    CreateWorkspace,
    /// Show the workspace shown before this one.
    #[command(skip)]
    SwitchToLastWorkspace,
    /// Swap two windows' places.
    #[command(
        label = "Swap specific windows",
        order = 51,
        sample = "Self::SwapWindows(WindowId { pid: 0, idx: 1 }, WindowId { pid: 0, idx: 2 })"
    )]
    SwapWindows(WindowId, WindowId),
    /// Move `window`'s tab to where `target`'s tab sits in their shared stack,
    /// shifting the tabs between them toward the vacated slot.
    #[command(
        label = "Move a stack tab",
        order = 52,
        sample = "Self::MoveStackTab { window: WindowId { pid: 0, idx: 1 }, target: WindowId { pid: 0, idx: 2 } }"
    )]
    MoveStackTab {
        /// The window to move.
        window: WindowId,
        /// The window whose place it takes.
        target: WindowId,
    },
    /// Change the master area's share of the display by this fraction.
    #[command(
        group = 4,
        label = "Adjust master ratio by",
        order = 25,
        sample = "Self::AdjustMasterRatio(0.05)"
    )]
    AdjustMasterRatio(f64),
    /// Change how many windows the master area holds by `delta`.
    #[command(
        group = 4,
        label = "Adjust master count by",
        order = 26,
        sample = "Self::AdjustMasterCount { delta: 1 }"
    )]
    AdjustMasterCount {
        /// Windows to add to the master area; negative removes them.
        delta: i32,
    },
    /// Move the selected window into the master area.
    #[command(group = 4, order = 27)]
    PromoteToMaster,
    /// Swap the master window with the top of the stack.
    #[command(group = 4, label = "Swap master and stack", order = 28)]
    SwapMasterStack,
}

/// Commands for ripple itself: settings, saved layouts, displays and focus.
#[derive(
    Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ripple_config_derive::CommandCatalog,
)]
#[serde(rename_all = "snake_case")]
#[command(defaults(
    Direction = "Direction::Left",
    DisplaySelector = "DisplaySelector::Direction(Direction::Left)"
))]
pub enum ReactorCommand {
    /// Open the settings window.
    #[command(label = "Open Settings", order = 47)]
    OpenSettings,
    /// Switch to the named hotkey mode.
    #[command(skip)]
    BindingMode(String),
    /// Write the layout tree to the log.
    #[command(label = "Print layout tree", order = 48)]
    Debug,
    /// Write ripple's state to the log.
    #[command(label = "Serialize state", order = 49)]
    Serialize,
    /// Save every layout to a file.
    #[command(
        group = 4,
        label = "Save layout to file",
        order = 54,
        sample = "Self::SaveLayout { path: std::path::PathBuf::new() }"
    )]
    SaveLayout {
        /// The file.
        path: PathBuf,
    },
    /// Save the layouts and quit.
    #[command(order = 50)]
    SaveAndExit,
    /// Restore layouts from a file.
    #[command(
        group = 4,
        label = "Restore layout from file",
        order = 55,
        sample = "Self::RestoreLayout { path: std::path::PathBuf::new(), scope: RestoreScope::Workspace, source: RestoreSource::SavedActiveSpace }"
    )]
    RestoreLayout {
        /// The file.
        path: PathBuf,
        /// How much to restore.
        scope: RestoreScope,
        /// Which saved layout to read.
        #[serde(default)]
        source: RestoreSource,
    },
    /// Show the next space in a direction.
    #[command(group = 2, order = 39)]
    SwitchSpace(Direction),
    /// Turn ripple's management of the active space on or off.
    #[command(skip)]
    ToggleSpaceActivated,
    /// Focus a window.
    #[command(
        group = 1,
        label = "Focus specific window",
        order = 53,
        sample = "Self::FocusWindow { window_id: WindowId { pid: 0, idx: 1 }, native_id: None }"
    )]
    FocusWindow {
        /// The window.
        window_id: WindowId,
        /// Its handle, when the caller knows it.
        native_id: Option<u32>,
    },
    /// Open the overview with every display's workspaces.
    #[command(skip)]
    ShowMissionControlAll,
    /// Open the overview with the active display's workspaces.
    #[command(skip)]
    ShowMissionControlCurrent,
    /// Close the overview.
    #[command(skip)]
    DismissMissionControl,
    /// Move the pointer to the middle of a display.
    #[command(group = 3, label = "Move pointer to display", order = 38)]
    MoveMouseToDisplay(DisplaySelector),
    /// Focus a display's selected window.
    #[command(group = 3, order = 35)]
    FocusDisplay(DisplaySelector),
    /// Close a window, by handle, or the focused one.
    #[command(skip)]
    CloseWindow {
        /// The window's handle, or `None` for the focused window.
        native_id: Option<u32>,
    },
    /// Move a window to another display.
    #[command(group = 3, order = 36)]
    MoveWindowToDisplay {
        /// The display.
        selector: DisplaySelector,
        /// The window's handle, or `None` for the selected window.
        window_id: Option<u32>,
    },
    /// Move the active workspace to another display.
    ///
    /// ripple workspaces are display-local, so windows move into the destination
    /// display's workspace at the same ordinal and that workspace becomes active.
    #[command(group = 3, order = 37)]
    MoveWorkspaceToDisplay {
        /// The display.
        selector: DisplaySelector,
        /// Continue from the opposite edge when a directional selector has no
        /// display further in that direction.
        #[serde(default)]
        wrap_around: bool,
    },
}

/// Commands about ripple's own performance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricsCommand {
    /// Write timing measurements to the log.
    ShowTiming,
}

/// Commands that change the configuration while ripple runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigCommand {
    /// Turn window animation on or off.
    SetAnimate(bool),
    /// How long a window move takes, in seconds.
    SetAnimationDuration(f64),
    /// Frames per second for animation; 0 follows the destination display.
    SetAnimationFps(f64),
    /// The curve windows move on.
    SetAnimationEasing(AnimationEasing),
    /// Move the pointer to a window when it takes focus.
    SetMouseFollowsFocus(bool),
    /// Hide the pointer when focus moves by keyboard.
    SetMouseHidesOnFocus(bool),
    /// Focus the window under the pointer.
    SetFocusFollowsMouse(bool),
    /// How far apart a stack's windows sit, in pixels.
    SetStackOffset(f64),
    /// The space between windows and the display's edges, in pixels.
    SetOuterGaps {
        /// Above.
        top: f64,
        /// To the left.
        left: f64,
        /// Below.
        bottom: f64,
        /// To the right.
        right: f64,
    },
    /// The space between windows, in pixels.
    SetInnerGaps {
        /// Between side-by-side windows.
        horizontal: f64,
        /// Between stacked windows.
        vertical: f64,
    },
    /// Name the workspaces, in order.
    SetWorkspaceNames(Vec<String>),
    /// Set one setting by its key.
    Set {
        /// The setting's key, such as `settings.animate`.
        key: String,
        /// Its new value.
        value: Value,
    },
    /// Reply with the configuration in use.
    GetConfig,
    /// Write the configuration in use to the config file.
    SaveConfig,
    /// Read the config file again.
    ReloadConfig,
}

/// The curve a window moves along.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Serialize,
    Deserialize,
    ripple_config_derive::ConfigEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum AnimationEasing {
    /// A spring with no bounce, like macOS and iOS motion: windows settle within
    /// `animation_duration`, and a move that is interrupted keeps its speed into the next.
    #[default]
    Spring,
    /// Slow at both ends.
    EaseInOut,
    /// The same speed throughout.
    Linear,
    /// Sine curve, slow at the start.
    EaseInSine,
    /// Sine curve, slow at the end.
    EaseOutSine,
    /// Sine curve, slow at both ends.
    EaseInOutSine,
    /// Quadratic curve, slow at the start.
    EaseInQuad,
    /// Quadratic curve, slow at the end.
    EaseOutQuad,
    /// Quadratic curve, slow at both ends.
    EaseInOutQuad,
    /// Cubic curve, slow at the start.
    EaseInCubic,
    /// Cubic curve, slow at the end.
    EaseOutCubic,
    /// Cubic curve, slow at both ends.
    EaseInOutCubic,
    /// Quartic curve, slow at the start.
    EaseInQuart,
    /// Quartic curve, slow at the end.
    EaseOutQuart,
    /// Quartic curve, slow at both ends.
    EaseInOutQuart,
    /// Quintic curve, slow at the start.
    EaseInQuint,
    /// Quintic curve, slow at the end.
    EaseOutQuint,
    /// Quintic curve, slow at both ends.
    EaseInOutQuint,
    /// Exponential curve, slow at the start.
    EaseInExpo,
    /// Exponential curve, slow at the end.
    EaseOutExpo,
    /// Exponential curve, slow at both ends.
    EaseInOutExpo,
    /// Circular curve, slow at the start.
    EaseInCirc,
    /// Circular curve, slow at the end.
    EaseOutCirc,
    /// Circular curve, slow at both ends.
    EaseInOutCirc,
}

/// Any command ripple runs, from the CLI, a hotkey or another program.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RippleCommand {
    /// A layout command.
    Layout(LayoutCommand),
    /// A performance command.
    Metrics(MetricsCommand),
    /// A command for ripple itself.
    Reactor(ReactorCommand),
    /// A configuration command.
    Config(ConfigCommand),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum TypedRippleCommand {
    Layout(LayoutCommand),
    Metrics(MetricsCommand),
    Reactor(ReactorCommand),
    Config(ConfigCommand),
}

#[derive(Deserialize)]
enum LegacyCommand {
    #[serde(alias = "reactor")]
    Reactor(LegacyReactorCommand),
    #[serde(alias = "config")]
    Config(ConfigCommand),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LegacyReactorCommand {
    Layout(LayoutCommand),
    Metrics(MetricsCommand),
    Reactor(ReactorCommand),
}

impl From<TypedRippleCommand> for RippleCommand {
    fn from(command: TypedRippleCommand) -> Self {
        match command {
            TypedRippleCommand::Layout(command) => Self::Layout(command),
            TypedRippleCommand::Metrics(command) => Self::Metrics(command),
            TypedRippleCommand::Reactor(command) => Self::Reactor(command),
            TypedRippleCommand::Config(command) => Self::Config(command),
        }
    }
}

impl<'de> Deserialize<'de> for RippleCommand {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where D: Deserializer<'de> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum CommandInput {
            Typed(TypedRippleCommand),
            LegacyJson(String),
        }

        match CommandInput::deserialize(deserializer)? {
            CommandInput::Typed(command) => Ok(command.into()),
            CommandInput::LegacyJson(command) => decode_legacy_command(&command),
        }
    }
}

fn decode_legacy_command<E>(command: &str) -> Result<RippleCommand, E>
where E: DeError {
    match serde_json::from_str::<LegacyCommand>(command)
        .map_err(|error| E::custom(format!("invalid legacy command JSON: {error}")))?
    {
        LegacyCommand::Config(command) => Ok(RippleCommand::Config(command)),
        LegacyCommand::Reactor(LegacyReactorCommand::Layout(command)) => {
            Ok(RippleCommand::Layout(command))
        }
        LegacyCommand::Reactor(LegacyReactorCommand::Metrics(command)) => {
            Ok(RippleCommand::Metrics(command))
        }
        LegacyCommand::Reactor(LegacyReactorCommand::Reactor(command)) => {
            Ok(RippleCommand::Reactor(command))
        }
    }
}
