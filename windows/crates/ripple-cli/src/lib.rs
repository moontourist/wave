//! `ripple-cli` asks a running ripple about its windows, workspaces and displays, tells it what
//! to do, and prints its events as they happen. It talks to ripple over its named pipe,
//! `\\.\pipe\ripple`, one line of JSON each way.

#![forbid(unsafe_code)]

use std::io::Write;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use ripple_client::{ClientError, DEFAULT_PIPE, DRY_RUN_PIPE, RippleClient};
use ripple_protocol::{
    ConfigCommand, Direction, DisplaySelector, EventKind, LayoutCommand, LayoutMode,
    ReactorCommand, ResizeOrientation, RestoreScope, RestoreSource, RippleCommand, RippleRequest,
    WindowId, WorkspaceSelector,
};
use serde_json::Value;

#[derive(Parser)]
#[command(
    name = cli_name(),
    version,
    about = "Control Wave or Ripple on Windows"
)]
struct Cli {
    /// Talk to a dry run (`ripple --dry-run`) instead of the ripple that's tiling.
    #[arg(long, global = true)]
    dry_run: bool,
    /// The pipe's name, for talking to a ripple started with another one.
    #[arg(long, global = true, value_name = "NAME", conflicts_with = "dry_run")]
    pipe: Option<String>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Ask ripple something; prints the answer as JSON.
    Query {
        #[command(subcommand)]
        query: Query,
    },
    /// Tell ripple to do something.
    Execute {
        #[command(subcommand)]
        command: Execute,
    },
    /// Print ripple's events as they happen, one line of JSON each, until stopped.
    Subscribe {
        /// `workspace_changed`, `windows_changed`, `focused_window_changed`, `config_changed`,
        /// or `*` for every kind.
        event: String,
    },
    /// Run a program whenever a matching event occurs.
    SubscribeCli {
        /// `workspace_changed`, `windows_changed`, `focused_window_changed`, `config_changed`,
        /// or `*` for every kind.
        event: String,
        /// The program to run.
        command: String,
        /// Arguments passed to the program.
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
    /// Stop running programs for a kind of event.
    UnsubscribeCli {
        /// `workspace_changed`, `windows_changed`, `focused_window_changed`, `config_changed`,
        /// or `*` for every kind.
        event: String,
    },
    /// List programs registered to run on events.
    ListCliSubscriptions,
    /// Open the settings window.
    Settings,
    /// Bring back every window ripple moved off screen, as after a crash.
    Restore,
}

#[derive(Args)]
#[group(multiple = false)]
struct Scope {
    /// The space (one per display) to ask about; the active display's by default.
    #[arg(long)]
    space_id: Option<u64>,
    /// The display to ask about, by device name, such as `\\.\DISPLAY1`.
    #[arg(long, value_name = "DEVICE")]
    display: Option<String>,
}

#[derive(Subcommand)]
enum Query {
    /// The workspaces of a display, with their windows.
    Workspaces {
        #[command(flatten)]
        scope: Scope,
    },
    /// The windows on a display.
    Windows {
        #[command(flatten)]
        scope: Scope,
    },
    /// The connected displays.
    Displays,
    /// One window, by id: `{"pid":123,"idx":456}` or `WindowId { pid: 123, idx: 456 }`.
    Window { window_id: String },
    /// The apps with windows ripple manages.
    Applications,
    /// A workspace's layout and its tree of containers.
    Layout {
        #[command(flatten)]
        scope: Scope,
        /// The workspace, counting from 0; the active one by default.
        #[arg(long)]
        workspace_id: Option<usize>,
    },
    /// The layout mode of a display's workspaces.
    WorkspaceLayout {
        #[command(flatten)]
        scope: Scope,
        /// The workspace, counting from 0; every one by default.
        #[arg(long)]
        workspace_id: Option<usize>,
    },
    /// The hotkey mode.
    BindingMode,
    /// The configuration in use.
    Config,
    /// Frame timings, placement results and workspace counters.
    Metrics,
}

#[derive(Subcommand)]
enum Execute {
    /// Commands for the focused window.
    Window {
        #[command(subcommand)]
        command: WindowCommand,
    },
    /// Commands for workspaces.
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// Commands for the layout.
    Layout {
        #[command(subcommand)]
        command: LayoutCommandArg,
    },
    /// Commands for monitors.
    Display {
        #[command(subcommand)]
        command: DisplayCommand,
    },
    /// Switch to the named hotkey binding mode (or `default`).
    BindingMode { mode: String },
    /// Save the current layout snapshot to a file.
    SaveLayout { path: std::path::PathBuf },
    /// Restore a saved layout snapshot from a file.
    RestoreLayout {
        path: std::path::PathBuf,
        /// `workspace`, `space`, or `displays`.
        #[arg(long, default_value = "space")]
        scope: String,
    },
    /// Ask the running ripple daemon to open the settings window.
    OpenSettings,
    /// Read the config file again.
    ReloadConfig,
    /// Turn tiling off or on for the active display.
    ToggleActivated,
    /// Print the active display's layout tree in ripple's log.
    Debug,
    /// Open the overview of the active display's workspaces, or close it if it's open.
    Overview {
        /// Show only the workspace showing, larger.
        #[arg(long)]
        current: bool,
    },
    /// Close the overview.
    DismissOverview,
    /// Quit ripple, putting every window back.
    Quit,
    /// Run a command written as JSON, such as `{"layout":"toggle_stack"}`.
    Raw { json: String },
}

#[derive(Clone, Subcommand)]
enum DisplayCommand {
    /// Focus a monitor (`left`, `right`, `up`, `down`, an index, or a device id).
    Focus { selector: String },
    /// Move the pointer to a monitor's center.
    MoveMouse { selector: String },
    /// Move the focused window (or `--window-id`) to another monitor.
    MoveWindow {
        selector: String,
        #[arg(long)]
        window_id: Option<u32>,
    },
    /// Move all windows of the active workspace to another monitor.
    MoveWorkspace {
        selector: String,
        #[arg(long)]
        wrap: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Orientation {
    Horizontal,
    Vertical,
    Smart,
}

impl From<Orientation> for ResizeOrientation {
    fn from(value: Orientation) -> Self {
        match value {
            Orientation::Horizontal => Self::Horizontal,
            Orientation::Vertical => Self::Vertical,
            Orientation::Smart => Self::Smart,
        }
    }
}

#[derive(Clone, Copy, Subcommand)]
enum WindowCommand {
    /// Focus the next window.
    Next,
    /// Focus the previous window.
    Prev,
    /// Focus the window to the left, right, up or down.
    Focus {
        #[arg(value_parser = parse_direction)]
        direction: Direction,
    },
    /// Float the window, or tile it again.
    ToggleFloat,
    /// Fill the whole display, or stop.
    ToggleFullscreen,
    /// Fill the display inside its outer gaps, or stop.
    ToggleFullscreenWithinGaps,
    /// Grow the window by about 5%.
    ResizeGrow {
        #[arg(long, value_enum, default_value_t = Orientation::Horizontal)]
        orientation: Orientation,
    },
    /// Shrink the window by about 5%.
    ResizeShrink {
        #[arg(long, value_enum, default_value_t = Orientation::Horizontal)]
        orientation: Orientation,
    },
    /// Grow (positive) or shrink (negative) the window by a fraction of its size, such as 0.05.
    ResizeBy {
        #[arg(long, allow_negative_numbers = true)]
        amount: f64,
    },
    /// Ask the window to close, as its close button would.
    Close {
        /// The window's handle; the focused window by default.
        #[arg(long)]
        native_id: Option<u32>,
    },
}

#[derive(Clone, Copy, Subcommand)]
enum WorkspaceCommand {
    /// Switch to the next workspace.
    Next {
        /// Skip workspaces with no windows.
        #[arg(long)]
        skip_empty: bool,
    },
    /// Switch to the previous workspace.
    Prev {
        /// Skip workspaces with no windows.
        #[arg(long)]
        skip_empty: bool,
    },
    /// Switch to a workspace, counting from 0.
    Switch { workspace_id: usize },
    /// Move the focused window, or another, to a workspace, counting from 0.
    MoveWindow {
        workspace_id: usize,
        /// Switch to the workspace too.
        #[arg(long)]
        follow: bool,
        /// The window's handle; the focused window by default.
        #[arg(long)]
        window_id: Option<u32>,
    },
    /// Make a new workspace.
    Create,
    /// Switch back to the workspace before this one.
    Last,
    /// Set a workspace's layout: `traditional`, `bsp`, `stack`, `master_stack`, `scrolling` or
    /// `floating`.
    SetLayout {
        /// The workspace, counting from 0; the active one by default.
        #[arg(long)]
        workspace_id: Option<usize>,
        #[arg(value_parser = parse_layout_mode)]
        mode: LayoutMode,
    },
}

#[derive(Clone, Copy, Subcommand)]
enum LayoutCommandArg {
    /// Select the container around the selection.
    Ascend,
    /// Select inside the selected container.
    Descend,
    /// Move the selection left, right, up or down.
    MoveNode {
        #[arg(value_parser = parse_direction)]
        direction: Direction,
    },
    /// Join the window with its neighbor in a direction.
    JoinWindow {
        #[arg(value_parser = parse_direction)]
        direction: Direction,
    },
    /// Join with a neighbor, or leave a group the window is already in.
    ConsumeOrExpelWindow {
        #[arg(value_parser = parse_direction)]
        direction: Direction,
    },
    /// Stack the selected container, or unstack it.
    ToggleStack,
    /// Switch the selected container between side by side and above and below.
    ToggleOrientation,
    /// Even out split sizes.
    Balance,
    /// Split joined windows apart.
    Unjoin,
    /// Move focus between the floating and the tiled windows.
    ToggleFocusFloat,
    /// Change the master area's share by a fraction (master and stack layout).
    AdjustMasterRatio {
        #[arg(allow_negative_numbers = true)]
        delta: f64,
    },
    /// Change how many windows the master area holds (master and stack layout).
    AdjustMasterCount {
        #[arg(allow_negative_numbers = true)]
        delta: i32,
    },
    /// Move the window into the master area (master and stack layout).
    PromoteToMaster,
    /// Swap the first master and stack windows (master and stack layout).
    SwapMasterStack,
    /// Swap two windows, by id.
    SwapWindows {
        #[arg(value_parser = parse_window_id)]
        a: WindowId,
        #[arg(value_parser = parse_window_id)]
        b: WindowId,
    },
    /// Scroll the strip by a fraction of the display (scrolling layout).
    ScrollStrip {
        #[arg(allow_negative_numbers = true)]
        delta: f64,
    },
    /// Line the strip up with the nearest column (scrolling layout).
    SnapStrip,
    /// Switch the column to the next preset width (scrolling layout).
    SwitchPresetColumnWidth {
        /// Go to the previous preset instead.
        #[arg(long)]
        backwards: bool,
    },
    /// Center the selected column (scrolling layout).
    CenterSelection,
}

fn parse_direction(text: &str) -> Result<Direction, String> {
    text.parse::<Direction>().map_err(|error| error.to_string())
}

fn parse_layout_mode(text: &str) -> Result<LayoutMode, String> {
    serde_json::from_value(Value::String(text.to_owned()))
        .map_err(|_| format!("{text} isn't a layout mode"))
}

fn parse_window_id(text: &str) -> Result<WindowId, String> {
    serde_json::from_str(text)
        .or_else(|_| serde_json::from_value(Value::String(text.to_owned())))
        .map_err(|_| format!("{text} isn't a window id"))
}

fn parse_event(text: &str) -> Result<EventKind, String> {
    serde_json::from_value(Value::String(text.to_owned()))
        .map_err(|_| format!("{text} isn't a kind of event"))
}

/// The space, or display, a query is about.
fn scoped(
    scope: Scope,
    by_space: impl FnOnce(Option<u64>) -> RippleRequest,
    by_display: impl FnOnce(String) -> RippleRequest,
) -> RippleRequest {
    match scope.display {
        Some(display) => by_display(display),
        None => by_space(scope.space_id),
    }
}

fn query_request(query: Query) -> Result<RippleRequest, String> {
    Ok(match query {
        Query::Workspaces { scope } => scoped(
            scope,
            |space_id| RippleRequest::GetWorkspaces { space_id },
            |display_id| RippleRequest::GetWorkspacesForDisplay { display_id },
        ),
        Query::Windows { scope } => scoped(
            scope,
            |space_id| RippleRequest::GetWindows { space_id },
            |display_id| RippleRequest::GetWindowsForDisplay { display_id },
        ),
        Query::Displays => RippleRequest::GetDisplays,
        Query::Window { window_id } => RippleRequest::GetWindowInfo {
            window_id: parse_window_id(&window_id)?,
        },
        Query::Applications => RippleRequest::GetApplications,
        Query::Layout { scope, workspace_id } => scoped(
            scope,
            |space_id| RippleRequest::GetLayoutState { space_id, workspace_id },
            |display_id| RippleRequest::GetLayoutStateForDisplay { display_id, workspace_id },
        ),
        Query::WorkspaceLayout { scope, workspace_id } => scoped(
            scope,
            |space_id| RippleRequest::GetWorkspaceLayouts { space_id, workspace_id },
            |display_id| RippleRequest::GetWorkspaceLayoutsForDisplay { display_id, workspace_id },
        ),
        Query::BindingMode => RippleRequest::GetBindingMode,
        Query::Metrics => RippleRequest::GetMetrics,
        Query::Config => RippleRequest::GetConfig,
    })
}

fn window_command(command: WindowCommand) -> RippleCommand {
    let layout = match command {
        WindowCommand::Next => LayoutCommand::NextWindow,
        WindowCommand::Prev => LayoutCommand::PrevWindow,
        WindowCommand::Focus { direction } => LayoutCommand::MoveFocus(direction),
        WindowCommand::ToggleFloat => LayoutCommand::ToggleWindowFloating,
        WindowCommand::ToggleFullscreen => LayoutCommand::ToggleFullscreen,
        WindowCommand::ToggleFullscreenWithinGaps => LayoutCommand::ToggleFullscreenWithinGaps,
        WindowCommand::ResizeGrow { orientation } => {
            LayoutCommand::ResizeWindowGrow(orientation.into())
        }
        WindowCommand::ResizeShrink { orientation } => {
            LayoutCommand::ResizeWindowShrink(orientation.into())
        }
        WindowCommand::ResizeBy { amount } => LayoutCommand::ResizeWindowBy { amount },
        WindowCommand::Close { native_id } => {
            return RippleCommand::Reactor(ReactorCommand::CloseWindow { native_id });
        }
    };
    RippleCommand::Layout(layout)
}

fn workspace_command(command: WorkspaceCommand) -> LayoutCommand {
    match command {
        WorkspaceCommand::Next { skip_empty } => LayoutCommand::NextWorkspace(Some(skip_empty)),
        WorkspaceCommand::Prev { skip_empty } => LayoutCommand::PrevWorkspace(Some(skip_empty)),
        WorkspaceCommand::Switch { workspace_id } => LayoutCommand::SwitchToWorkspace(workspace_id),
        WorkspaceCommand::MoveWindow {
            workspace_id,
            follow,
            window_id,
        } => LayoutCommand::MoveWindowToWorkspace {
            workspace: WorkspaceSelector::Index(workspace_id),
            follow,
            window_id,
        },
        WorkspaceCommand::Create => LayoutCommand::CreateWorkspace,
        WorkspaceCommand::Last => LayoutCommand::SwitchToLastWorkspace,
        WorkspaceCommand::SetLayout { workspace_id, mode } => {
            LayoutCommand::SetWorkspaceLayout { workspace: workspace_id, mode }
        }
    }
}

fn layout_command(command: LayoutCommandArg) -> LayoutCommand {
    match command {
        LayoutCommandArg::Ascend => LayoutCommand::Ascend,
        LayoutCommandArg::Descend => LayoutCommand::Descend,
        LayoutCommandArg::MoveNode { direction } => LayoutCommand::MoveNode(direction),
        LayoutCommandArg::JoinWindow { direction } => LayoutCommand::JoinWindow(direction),
        LayoutCommandArg::ConsumeOrExpelWindow { direction } => {
            LayoutCommand::ConsumeOrExpelWindow(direction)
        }
        LayoutCommandArg::ToggleStack => LayoutCommand::ToggleStack,
        LayoutCommandArg::ToggleOrientation => LayoutCommand::ToggleOrientation,
        LayoutCommandArg::Balance => LayoutCommand::Balance,
        LayoutCommandArg::Unjoin => LayoutCommand::UnjoinWindows,
        LayoutCommandArg::ToggleFocusFloat => LayoutCommand::ToggleFocusFloating,
        LayoutCommandArg::AdjustMasterRatio { delta } => LayoutCommand::AdjustMasterRatio(delta),
        LayoutCommandArg::AdjustMasterCount { delta } => LayoutCommand::AdjustMasterCount { delta },
        LayoutCommandArg::PromoteToMaster => LayoutCommand::PromoteToMaster,
        LayoutCommandArg::SwapMasterStack => LayoutCommand::SwapMasterStack,
        LayoutCommandArg::SwapWindows { a, b } => LayoutCommand::SwapWindows(a, b),
        LayoutCommandArg::ScrollStrip { delta } => LayoutCommand::ScrollStrip { delta },
        LayoutCommandArg::SnapStrip => LayoutCommand::SnapStrip,
        LayoutCommandArg::SwitchPresetColumnWidth { backwards } => {
            LayoutCommand::SwitchPresetColumnWidth { backwards }
        }
        LayoutCommandArg::CenterSelection => LayoutCommand::CenterSelection,
    }
}

fn parse_display_selector(text: &str) -> DisplaySelector {
    if let Ok(direction) = text.parse::<Direction>() {
        DisplaySelector::Direction(direction)
    } else if let Ok(index) = text.parse::<usize>() {
        DisplaySelector::Index(index)
    } else {
        DisplaySelector::Id(text.to_owned())
    }
}

fn parse_restore_scope(text: &str) -> Result<RestoreScope, String> {
    match text.to_ascii_lowercase().as_str() {
        "workspace" => Ok(RestoreScope::Workspace),
        "space" => Ok(RestoreScope::Space),
        "displays" => Ok(RestoreScope::Displays),
        _ => Err(format!(
            "unknown restore scope '{text}' (expected workspace, space, or displays)"
        )),
    }
}

fn display_command(command: DisplayCommand) -> RippleCommand {
    let reactor = match command {
        DisplayCommand::Focus { selector } => {
            ReactorCommand::FocusDisplay(parse_display_selector(&selector))
        }
        DisplayCommand::MoveMouse { selector } => {
            ReactorCommand::MoveMouseToDisplay(parse_display_selector(&selector))
        }
        DisplayCommand::MoveWindow { selector, window_id } => ReactorCommand::MoveWindowToDisplay {
            selector: parse_display_selector(&selector),
            window_id,
        },
        DisplayCommand::MoveWorkspace { selector, wrap } => {
            ReactorCommand::MoveWorkspaceToDisplay {
                selector: parse_display_selector(&selector),
                wrap_around: wrap,
            }
        }
    };
    RippleCommand::Reactor(reactor)
}

fn execute_request(command: Execute) -> Result<RippleRequest, String> {
    let command = match command {
        Execute::Window { command } => window_command(command),
        Execute::Workspace { command } => RippleCommand::Layout(workspace_command(command)),
        Execute::Layout { command } => RippleCommand::Layout(layout_command(command)),
        Execute::Display { command } => display_command(command),
        Execute::BindingMode { mode } => RippleCommand::Reactor(ReactorCommand::BindingMode(mode)),
        Execute::SaveLayout { path } => RippleCommand::Reactor(ReactorCommand::SaveLayout { path }),
        Execute::RestoreLayout { path, scope } => {
            RippleCommand::Reactor(ReactorCommand::RestoreLayout {
                path,
                scope: parse_restore_scope(&scope)?,
                source: RestoreSource::SavedActiveSpace,
            })
        }
        Execute::OpenSettings => RippleCommand::Reactor(ReactorCommand::OpenSettings),
        Execute::ReloadConfig => RippleCommand::Config(ConfigCommand::ReloadConfig),
        Execute::ToggleActivated => RippleCommand::Reactor(ReactorCommand::ToggleSpaceActivated),
        Execute::Debug => RippleCommand::Reactor(ReactorCommand::Debug),
        Execute::Overview { current: false } => {
            RippleCommand::Reactor(ReactorCommand::ShowMissionControlAll)
        }
        Execute::Overview { current: true } => {
            RippleCommand::Reactor(ReactorCommand::ShowMissionControlCurrent)
        }
        Execute::DismissOverview => RippleCommand::Reactor(ReactorCommand::DismissMissionControl),
        Execute::Quit => RippleCommand::Reactor(ReactorCommand::SaveAndExit),
        Execute::Raw { json } => serde_json::from_str(&json)
            .map_err(|error| format!("that isn't a command ripple knows: {error}"))?,
    };
    Ok(RippleRequest::ExecuteCommand { command })
}

/// Turns a `ripple-client` error into a concise message for the user.
fn format_client_error(client: &RippleClient, error: ClientError) -> String {
    match error {
        ClientError::ServiceUnavailable => {
            format!(
                "ripple isn't running (nothing at {})",
                ripple_client::pipe_path(client.pipe_name())
            )
        }
        ClientError::Server(Value::String(text))
        | ClientError::SubscriptionRejected(Value::String(text)) => text,
        other @ (ClientError::Io(_)
        | ClientError::EmptyResponse
        | ClientError::Encode(_)
        | ClientError::Decode { .. }
        | ClientError::SubscriptionRejected(_)
        | ClientError::Server(_)
        | ClientError::UnknownResponse) => other.to_string(),
    }
}

/// Sends a request over `client` and unwraps ripple's JSON payload.
fn ask(client: &RippleClient, request: &RippleRequest) -> Result<Value, String> {
    let response = client
        .send_request(request)
        .map_err(|error| format_client_error(client, error))?;
    response.into_result().map_err(|error| match error {
        Value::String(text) => text,
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::Array(_)
        | Value::Object(_)) => other.to_string(),
    })
}

fn print(value: &Value) -> Result<(), String> {
    if !value.is_null() {
        let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
        writeln!(std::io::stdout(), "{text}").map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Prints events until ripple or the user ends it.
fn subscribe(client: &RippleClient, event: &str) -> Result<(), String> {
    let event = parse_event(event)?;
    let mut subscription =
        client.subscribe(event).map_err(|error| format_client_error(client, error))?;
    let mut stdout = std::io::stdout();
    while let Some(line) =
        subscription.recv_raw().map_err(|error| format_client_error(client, error))?
    {
        if writeln!(stdout, "{line}").and_then(|()| stdout.flush()).is_err() {
            break;
        }
    }
    Ok(())
}

fn cli_name() -> &'static str {
    if std::env::current_exe().is_ok_and(|path| {
        path.file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case("wave-cli"))
    }) {
        "wave-cli"
    } else {
        "ripple-cli"
    }
}

fn manager_binary() -> &'static str {
    if cli_name() == "wave-cli" {
        "wave.exe"
    } else {
        "ripple.exe"
    }
}

fn is_fjord_exe() -> bool {
    std::env::current_exe()
        .is_ok_and(|path| path.file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case("fjord")))
}

fn manager_command() -> Result<std::process::Command, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    if is_fjord_exe() {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--internal-wm");
        Ok(cmd)
    } else {
        Ok(std::process::Command::new(exe.with_file_name(manager_binary())))
    }
}

/// Runs `ripple --settings` (or `fjord --internal-wm --settings` in single-exe mode).
fn open_settings() -> Result<(), String> {
    manager_command()?
        .arg("--settings")
        .spawn()
        .map_err(|error| format!("couldn't open settings: {error}"))?;
    Ok(())
}

/// Runs `ripple --restore` (or `fjord --internal-wm --restore` in single-exe mode).
fn restore() -> Result<(), String> {
    let status = manager_command()?
        .arg("--restore")
        .status()
        .map_err(|error| format!("couldn't restore windows: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("restore failed: {status}"))
    }
}

fn run(cli: Cli) -> Result<(), String> {
    let name = cli.pipe.unwrap_or_else(|| {
        if cli.dry_run {
            DRY_RUN_PIPE
        } else {
            DEFAULT_PIPE
        }
        .to_owned()
    });
    let client = RippleClient::for_pipe(name);
    match cli.command {
        Commands::Query { query } => print(&ask(&client, &query_request(query)?)?),
        Commands::Execute { command } => print(&ask(&client, &execute_request(command)?)?),
        Commands::Subscribe { event } => subscribe(&client, &event),
        Commands::SubscribeCli { event, command, args } => {
            let event = parse_event(&event)?;
            let data = client
                .subscribe_cli(event, command, args)
                .map_err(|error| format_client_error(&client, error))?;
            print(&data)
        }
        Commands::UnsubscribeCli { event } => {
            let event = parse_event(&event)?;
            let data = client
                .unsubscribe_cli(event)
                .map_err(|error| format_client_error(&client, error))?;
            print(&data)
        }
        Commands::ListCliSubscriptions => {
            let data = client
                .list_cli_subscriptions()
                .map_err(|error| format_client_error(&client, error))?;
            print(&data)
        }
        Commands::Settings => open_settings(),
        Commands::Restore => restore(),
    }
}

/// Runs the Windows entry point with the current process arguments.
pub fn launch() -> ExitCode { launch_with_args(std::env::args_os()) }

/// Runs the Windows CLI entry point with explicit arguments (`argv[0]` included).
pub fn launch_with_args<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone, {
    match run(Cli::parse_from(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{}: {error}", cli_name());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("ripple-cli").chain(args.iter().copied())).unwrap()
    }

    fn request(args: &[&str]) -> Value {
        let request = match parse(args).command {
            Commands::Query { query } => query_request(query).ok(),
            Commands::Execute { command } => execute_request(command).ok(),
            Commands::Subscribe { .. }
            | Commands::SubscribeCli { .. }
            | Commands::UnsubscribeCli { .. }
            | Commands::ListCliSubscriptions
            | Commands::Settings
            | Commands::Restore => None,
        };
        serde_json::to_value(request.unwrap()).unwrap()
    }

    #[test]
    fn queries_become_the_requests_ripple_reads() {
        assert_eq!(request(&["query", "metrics"]), "get_metrics");
        assert_eq!(request(&["query", "displays"]), "get_displays");
        assert_eq!(
            request(&["query", "workspaces", "--display", r"\\.\DISPLAY1"]),
            serde_json::json!({ "get_workspaces_for_display": { "display_id": r"\\.\DISPLAY1" } })
        );
        assert_eq!(
            request(&["query", "window", "WindowId { pid: 7, idx: 3 }"]),
            serde_json::json!({ "get_window_info": { "window_id": { "pid": 7, "idx": 3 } } })
        );
    }

    #[test]
    fn commands_become_typed_protocol_commands() {
        assert_eq!(
            request(&["execute", "window", "focus", "left"]),
            serde_json::json!({ "execute_command": { "command": { "layout": { "move_focus": "left" } } } })
        );
        assert_eq!(
            request(&["execute", "window", "resize-by", "--amount", "-0.1"]),
            serde_json::json!({ "execute_command": { "command": { "layout": { "resize_window_by": { "amount": -0.1 } } } } })
        );
        assert_eq!(
            request(&["execute", "workspace", "set-layout", "scrolling"]),
            serde_json::json!({ "execute_command": { "command": { "layout": { "set_workspace_layout": { "workspace": null, "mode": "scrolling" } } } } })
        );
        assert_eq!(
            request(&["execute", "raw", r#"{"layout":"toggle_stack"}"#]),
            serde_json::json!({ "execute_command": { "command": { "layout": "toggle_stack" } } })
        );
    }

    #[test]
    fn the_dry_run_has_its_own_pipe() {
        assert!(parse(&["--dry-run", "query", "displays"]).dry_run);
        assert!(
            Cli::try_parse_from([
                "ripple-cli",
                "--dry-run",
                "--pipe",
                "x",
                "query",
                "displays"
            ])
            .is_err()
        );
        assert!(parse_event("*").is_ok() && parse_event("nonsense").is_err());
    }
}
