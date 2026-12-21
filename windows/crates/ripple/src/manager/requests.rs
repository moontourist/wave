//! Answers to programs talking to ripple over its pipe, such as `ripple-cli`: questions about
//! windows, workspaces and displays, commands to run, and subscriptions to events.

use std::process::Command as Process;
use std::sync::mpsc;

use ripple_core::common::collections::{BTreeMap, HashMap};
use ripple_core::common::config::{ConfigDocument, ConfigSource};
use ripple_core::display::SpaceId;
use ripple_core::model::broadcast::protocol_workspace_id;
use ripple_core::model::server::protocol_rect;
use ripple_core::model::virtual_workspace::VirtualWorkspaceId;
use ripple_core::query::{self, Canvas};
use ripple_core::window::{NativeId, WindowId};
use ripple_protocol::{
    ApplicationData, ConfigCommand, DisplayData, EventKind, RippleCommand, RippleEvent,
    RippleRequest, WindowClaimFlags, WindowData, WorkspaceLayoutData,
};
use ripple_win32::events::Flow;
use ripple_win32::pipe::{Incoming, PipeMessage, PipeServer};
use ripple_win32::window;
use serde_json::{Value, json};

use super::{Display, Manager};

/// The signal the pipe sends when a request comes in.
pub(crate) const PIPE: u32 = 7;

/// What's been told to subscribers, to tell only what changed.
#[derive(Debug, Default)]
pub(super) struct Published {
    /// Each space's active workspace and its windows.
    workspaces: HashMap<SpaceId, (VirtualWorkspaceId, Vec<WindowId>)>,
    /// The focused window.
    focus: Option<WindowId>,
    /// How many times the config has changed.
    revision: u64,
}

/// A program listening for events of a kind.
#[derive(Debug)]
pub(super) struct Subscriber {
    kind: EventKind,
    lines: mpsc::Sender<String>,
}

/// A program spawned when events of `kind` occur.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CliSubscription {
    pub(super) kind: EventKind,
    pub(super) command: String,
    pub(super) args: Vec<String>,
}

/// A window excluded from ripple's layout while an external client holds a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Claim {
    /// The pipe connection that owns this claim.
    pub(super) owner: u64,
    /// The window id the client claimed it by.
    pub(super) window_id: WindowId,
    /// Requested behavior while claimed.
    pub(super) flags: WindowClaimFlags,
}

/// A line saying the request worked.
fn success(data: &Value) -> String { json!({ "data": data }).to_string() }

/// A line saying why the request failed.
fn failure(error: impl Into<String>) -> String { json!({ "error": error.into() }).to_string() }

/// The reply to a request ripple can't answer on Windows yet.
fn not_yet(what: &str) -> Result<Value, String> { Err(format!("{what} isn't on Windows yet")) }

/// Serializes a reply.
fn reply(data: &impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(data).map_err(|error| error.to_string())
}

impl Manager {
    /// Opens the pipe called `name`, so programs can talk to ripple. Requests then arrive as
    /// [`PIPE`] signals, for [`Self::answer_requests`].
    pub(crate) fn open_pipe(&mut self, name: &str) {
        self.pipe = PipeServer::start(name, PIPE);
        if self.pipe.is_none() {
            tracing::warn!(
                name,
                "couldn't open the pipe; ripple-cli won't reach this ripple"
            );
        }
    }

    /// Yields to the Windows message loop after eight requests or disconnects.
    pub(crate) fn answer_requests(&mut self) -> Flow {
        let messages = self.pipe.as_ref().map_or_else(Vec::new, |pipe| pipe.take_batch(8));
        self.metrics.pipe_batch(messages.len());
        let mut flow = Flow::Continue;
        for message in messages {
            match message {
                PipeMessage::Request(request) => {
                    if self.answer(request) == Flow::Quit {
                        flow = Flow::Quit;
                    }
                }
                PipeMessage::Disconnected(connection) => {
                    self.release_claims_for(connection);
                }
            }
        }
        flow
    }

    fn answer(&mut self, incoming: Incoming) -> Flow {
        let connection = incoming.connection;
        let request = match serde_json::from_str::<RippleRequest>(&incoming.line) {
            Ok(request) => request,
            Err(error) => {
                incoming.reply(failure(format!("not a request ripple knows: {error}")));
                return Flow::Continue;
            }
        };
        tracing::debug!(?request, "request");
        match request {
            RippleRequest::Subscribe { event } => {
                let lines = incoming.stream(success(&json!({ "subscribed": event.as_str() })));
                self.subscribers.push(Subscriber { kind: event, lines });
                Flow::Continue
            }
            RippleRequest::ExecuteCommand { command } => {
                let (flow, answer) = self.execute(command);
                incoming.reply(match answer {
                    Ok(data) => success(&data),
                    Err(error) => failure(error),
                });
                flow
            }
            RippleRequest::ClaimWindow { window_id, flags } => {
                incoming.reply(match self.claim_window(connection, window_id, flags) {
                    Ok(()) => success(&Value::Null),
                    Err(error) => failure(error),
                });
                Flow::Continue
            }
            RippleRequest::ReleaseWindow { window_id } => {
                incoming.reply(match self.release_window(connection, window_id) {
                    Ok(()) => success(&Value::Null),
                    Err(error) => failure(error),
                });
                Flow::Continue
            }
            RippleRequest::SubscribeCli { event, command, args } => {
                incoming.reply(match self.subscribe_cli(event, command, args) {
                    Ok(data) => success(&data),
                    Err(error) => failure(error),
                });
                Flow::Continue
            }
            RippleRequest::UnsubscribeCli { event } => {
                incoming.reply(success(&self.unsubscribe_cli(event)));
                Flow::Continue
            }
            RippleRequest::ApplySettingsSource { expected_revision, source } => {
                incoming.reply(match self.apply_settings_source(expected_revision, source) {
                    Ok(data) => success(&data),
                    Err(error) => failure(error),
                });
                Flow::Continue
            }
            RippleRequest::ReloadSettingsSource => {
                incoming.reply(match self.reload_settings_source() {
                    Ok(data) => success(&data),
                    Err(error) => failure(error),
                });
                Flow::Continue
            }
            other @ (RippleRequest::GetWorkspaces { .. }
            | RippleRequest::GetWorkspacesForDisplay { .. }
            | RippleRequest::GetDisplays
            | RippleRequest::GetWindows { .. }
            | RippleRequest::GetWindowsForDisplay { .. }
            | RippleRequest::GetWindowInfo { .. }
            | RippleRequest::GetLayoutState { .. }
            | RippleRequest::GetLayoutStateForDisplay { .. }
            | RippleRequest::GetWorkspaceLayouts { .. }
            | RippleRequest::GetWorkspaceLayoutsForDisplay { .. }
            | RippleRequest::GetApplications
            | RippleRequest::GetBindingMode
            | RippleRequest::GetConfig
            | RippleRequest::Unsubscribe { .. }
            | RippleRequest::GetMetrics
            | RippleRequest::SetShortcutRecording { .. }
            | RippleRequest::GetSettingsSource
            | RippleRequest::InitializeSettings
            | RippleRequest::ListCliSubscriptions
            | _) => {
                incoming.reply(match self.query(other) {
                    Ok(data) => success(&data),
                    Err(error) => failure(error),
                });
                Flow::Continue
            }
        }
    }

    /// Excludes a window from ripple's management while `connection` holds the claim.
    fn claim_window(
        &mut self,
        connection: u64,
        window_id: ripple_protocol::WindowId,
        flags: WindowClaimFlags,
    ) -> Result<(), String> {
        if !flags.is_supported() {
            return Err(format!("unsupported window claim flags: {}", flags.bits()));
        }
        let id = WindowId::try_new(window_id.pid, window_id.idx)
            .ok_or_else(|| "invalid window id".to_owned())?;
        if let Some((&native, claim)) = self.claims.iter().find(|(_, claim)| claim.window_id == id)
        {
            if claim.owner != connection {
                return Err("another client already claims that window".to_owned());
            }
            self.claims.insert(native, Claim {
                owner: connection,
                window_id: id,
                flags,
            });
            return Ok(());
        }
        let native = self
            .windows
            .get(&id)
            .map(|managed| managed.native)
            .ok_or_else(|| "ripple doesn't manage that window".to_owned())?;
        self.claims.insert(native, Claim {
            owner: connection,
            window_id: id,
            flags,
        });
        if self.release(native) {
            self.relayout();
            self.refresh_overview();
            self.paint_borders();
        }
        Ok(())
    }

    /// Returns a claimed window to ripple. Releasing an unclaimed window succeeds.
    fn release_window(
        &mut self,
        connection: u64,
        window_id: ripple_protocol::WindowId,
    ) -> Result<(), String> {
        let Some(id) = WindowId::try_new(window_id.pid, window_id.idx) else {
            return Ok(());
        };
        let found = self
            .claims
            .iter()
            .find(|(_, claim)| claim.window_id == id)
            .map(|(&native, claim)| (native, claim.owner));
        let Some((native, owner)) = found else {
            return Ok(());
        };
        if owner != connection {
            return Err("another client owns that window claim".to_owned());
        }
        self.claims.remove(&native);
        if self.admit(native) {
            self.relayout();
            self.refresh_overview();
            self.paint_borders();
        }
        Ok(())
    }

    /// Releases every window claimed by `connection` after it closed.
    fn release_claims_for(&mut self, connection: u64) {
        let released: Vec<NativeId> = self
            .claims
            .iter()
            .filter(|(_, claim)| claim.owner == connection)
            .map(|(&native, _)| native)
            .collect();
        if released.is_empty() {
            return;
        }
        let mut changed = false;
        for native in released {
            self.claims.remove(&native);
            if self.admit(native) {
                changed = true;
            }
        }
        if changed {
            self.relayout();
            self.refresh_overview();
            self.paint_borders();
        }
    }

    /// Registers a program to spawn on matching events.
    fn subscribe_cli(
        &mut self,
        kind: EventKind,
        command: String,
        args: Vec<String>,
    ) -> Result<Value, String> {
        if command.trim().is_empty() {
            return Err("command must not be empty".to_owned());
        }
        let entry = CliSubscription { kind, command, args };
        if !self.cli_subscriptions.contains(&entry) {
            self.cli_subscriptions.push(entry);
        }
        Ok(json!({ "subscribed": kind.as_str(), "count": self.cli_subscriptions.len() }))
    }

    /// Removes CLI subscriptions for `kind`.
    fn unsubscribe_cli(&mut self, kind: EventKind) -> Value {
        let before = self.cli_subscriptions.len();
        self.cli_subscriptions.retain(|sub| sub.kind != kind);
        let removed = before.saturating_sub(self.cli_subscriptions.len());
        json!({ "unsubscribed": kind.as_str(), "removed": removed })
    }

    /// Reads the current config document (or defaults if none exists yet).
    fn load_config_document(&self) -> Result<ConfigDocument, String> {
        if self.config_path.exists() {
            ConfigDocument::read(&self.config_path).map_err(|error| format!("{error:#}"))
        } else {
            Ok(ConfigDocument::default())
        }
    }

    /// Returns the editable settings source and current config revision.
    fn settings_source_snapshot(&self) -> Result<Value, String> {
        let document = self.load_config_document()?;
        let source = document.source().map_err(|error| format!("{error:#}"))?;
        let source_value = serde_json::to_value(&source).map_err(|error| error.to_string())?;
        Ok(json!({
            "revision": self.published.revision,
            "source": source_value,
        }))
    }

    /// Applies an edited settings source, saves the config file, and triggers live reload.
    fn apply_settings_source(
        &mut self,
        expected_revision: u64,
        source: Value,
    ) -> Result<Value, String> {
        if expected_revision != self.published.revision {
            return Err(format!(
                "config changed while editing (expected revision {expected_revision}, current {})",
                self.published.revision
            ));
        }
        let next_source: ConfigSource =
            serde_json::from_value(source).map_err(|error| format!("invalid settings: {error}"))?;
        let mut document = self.load_config_document()?;
        let config = document
            .update(|current| *current = next_source)
            .map_err(|error| format!("{error:#}"))?;
        if !self.dry_run {
            document.save(&self.config_path).map_err(|error| format!("{error:#}"))?;
        }
        self.reload(config)?;
        self.reload_requested = true;
        self.settings_source_snapshot()
    }

    /// Reloads the config file from disk and returns the updated settings snapshot.
    fn reload_settings_source(&mut self) -> Result<Value, String> {
        let document = self.load_config_document()?;
        let config = document.runtime().map_err(|error| format!("{error:#}"))?;
        let issues = config.validate();
        if !issues.is_empty() {
            return Err(issues.join("; "));
        }
        self.reload(config)?;
        self.reload_requested = true;
        self.settings_source_snapshot()
    }

    fn execute(&mut self, command: RippleCommand) -> (Flow, Result<Value, String>) {
        match command {
            RippleCommand::Layout(command) => {
                self.layout(command);
                (Flow::Continue, Ok(Value::Null))
            }
            RippleCommand::Reactor(command) => (self.run_reactor(command), Ok(Value::Null)),
            RippleCommand::Config(ConfigCommand::GetConfig) => {
                (Flow::Continue, reply(&self.config))
            }
            RippleCommand::Config(ConfigCommand::ReloadConfig) => {
                self.reload_requested = true;
                (Flow::Continue, Ok(Value::Null))
            }
            RippleCommand::Config(_) => (
                Flow::Continue,
                not_yet("changing settings over the pipe; edit the config file"),
            ),
            RippleCommand::Metrics(_) => {
                let metrics = self.metrics.snapshot();
                tracing::info!(%metrics);
                (Flow::Continue, Ok(metrics))
            }
        }
    }

    fn query(&self, request: RippleRequest) -> Result<Value, String> {
        match request {
            RippleRequest::GetDisplays => reply(&self.display_data()),
            RippleRequest::GetWorkspaces { space_id } => {
                reply(&self.workspace_data(self.space_or_active(space_id)?))
            }
            RippleRequest::GetWorkspacesForDisplay { display_id } => {
                reply(&self.workspace_data(self.space_of_device(&display_id)?))
            }
            RippleRequest::GetWorkspaceLayouts { space_id, workspace_id } => {
                reply(&self.workspace_layouts(self.space_or_active(space_id)?, workspace_id))
            }
            RippleRequest::GetWorkspaceLayoutsForDisplay { display_id, workspace_id } => {
                reply(&self.workspace_layouts(self.space_of_device(&display_id)?, workspace_id))
            }
            RippleRequest::GetWindows { space_id } => {
                reply(&self.windows_on(self.space_or_active(space_id)?))
            }
            RippleRequest::GetWindowsForDisplay { display_id } => {
                reply(&self.windows_on(self.space_of_device(&display_id)?))
            }
            RippleRequest::GetWindowInfo { window_id } => {
                let id = WindowId::try_new(window_id.pid, window_id.idx)
                    .filter(|id| self.windows.contains_key(id))
                    .ok_or("ripple doesn't manage that window")?;
                reply(&self.window_data(id))
            }
            RippleRequest::GetLayoutState { space_id, workspace_id } => {
                self.layout_state(self.space_or_active(space_id)?, workspace_id)
            }
            RippleRequest::GetLayoutStateForDisplay { display_id, workspace_id } => {
                self.layout_state(self.space_of_device(&display_id)?, workspace_id)
            }
            RippleRequest::GetApplications => reply(&self.applications()),
            RippleRequest::GetConfig => reply(&self.config),
            RippleRequest::GetBindingMode => Ok(json!({ "mode": self.binding_mode })),
            RippleRequest::GetSettingsSource => self.settings_source_snapshot(),
            RippleRequest::ListCliSubscriptions => {
                let items: Vec<Value> = self
                    .cli_subscriptions
                    .iter()
                    .map(|sub| {
                        json!({
                            "event": sub.kind.as_str(),
                            "command": sub.command,
                            "args": sub.args,
                        })
                    })
                    .collect();
                Ok(Value::Array(items))
            }
            RippleRequest::Unsubscribe { .. } => {
                Err("close the subscribed connection to stop its events".to_owned())
            }
            RippleRequest::Subscribe { .. }
            | RippleRequest::ExecuteCommand { .. }
            | RippleRequest::ClaimWindow { .. }
            | RippleRequest::ReleaseWindow { .. }
            | RippleRequest::SubscribeCli { .. }
            | RippleRequest::UnsubscribeCli { .. }
            | RippleRequest::ApplySettingsSource { .. }
            | RippleRequest::ReloadSettingsSource => Err("answered elsewhere".to_owned()),
            RippleRequest::GetMetrics => Ok(self.metrics.snapshot()),
            other @ (RippleRequest::SetShortcutRecording { .. }
            | RippleRequest::InitializeSettings
            | _) => not_yet(&format!("{other:?}")),
        }
    }

    /// The space asked for, or the one with focus.
    fn space_or_active(&self, space: Option<u64>) -> Result<SpaceId, String> {
        match space {
            Some(space) => self
                .displays
                .iter()
                .map(|display| display.space)
                .find(|candidate| candidate.get() == space)
                .ok_or_else(|| format!("no display shows space {space}")),
            None => self.active_space().ok_or_else(|| "no display is active".to_owned()),
        }
    }

    /// The space of the display with this device name.
    fn space_of_device(&self, device: &str) -> Result<SpaceId, String> {
        self.displays
            .iter()
            .find(|display| display.device.eq_ignore_ascii_case(device))
            .map(|display| display.space)
            .ok_or_else(|| format!("no display is called {device}"))
    }

    pub(super) fn display_on(&self, space: SpaceId) -> Option<&Display> {
        self.displays.iter().find(|display| display.space == space)
    }

    fn display_data(&self) -> Vec<DisplayData> {
        let active = self.active_space();
        self.displays
            .iter()
            .enumerate()
            .map(|(index, display)| DisplayData {
                device_id: display.device.clone(),
                name: None,
                screen_id: u32::try_from(index).unwrap_or(u32::MAX),
                frame: protocol_rect(display.work_area),
                scale: display.scale,
                space: Some(display.space.get()),
                is_visible_space: true,
                is_active_space: !self.inactive.contains(&display.space),
                is_active_context: active == Some(display.space),
                active_space_ids: vec![display.space.get()],
                inactive_space_ids: Vec::new(),
            })
            .collect()
    }

    /// What a program is told about a managed window.
    fn window_data(&self, id: WindowId) -> Option<WindowData> {
        let native = self.windows.get(&id)?.native;
        let report = window::report(native)?;
        let exe = report.info.exe.clone();
        Some(WindowData {
            id: id.into(),
            title: report.info.title,
            frame: protocol_rect(report.info.frame),
            is_floating: self.engine.is_window_floating(id),
            externally_managed: false,
            is_focused: self.engine.focused_window() == Some(id),
            exe,
            app_name: None,
            native_id: Some(native.get()),
            layout_position: None,
        })
    }

    fn workspace_data(&self, space: SpaceId) -> Vec<ripple_protocol::WorkspaceData> {
        let device = self.display_on(space).map(|display| display.device.as_str());
        query::workspaces(
            &self.engine,
            &self.store,
            space,
            device,
            self.engine.focused_window(),
            |id| self.window_data(id),
        )
    }

    fn workspace_layouts(&self, space: SpaceId, index: Option<usize>) -> Vec<WorkspaceLayoutData> {
        self.workspace_data(space)
            .into_iter()
            .filter(|workspace| index.is_none_or(|index| workspace.index == index))
            .map(|workspace| WorkspaceLayoutData {
                id: workspace.id,
                index: workspace.index,
                name: workspace.name,
                layout_mode: workspace.layout_mode,
                is_active: workspace.is_active,
            })
            .collect()
    }

    fn windows_on(&self, space: SpaceId) -> Vec<WindowData> {
        self.workspace_data(space)
            .into_iter()
            .flat_map(|workspace| workspace.windows)
            .collect()
    }

    fn layout_state(&self, space: SpaceId, index: Option<usize>) -> Result<Value, String> {
        let display = self.display_on(space).ok_or("no display shows that space")?;
        let gaps = self
            .config
            .settings
            .layout
            .gaps
            .scaled_for_displays([(display.device.as_str(), display.scale)])
            .effective_for_display(Some(display.device.as_str()));
        let canvas = Canvas {
            frame: display.work_area,
            gaps: &gaps,
            stack_line: self.config.settings.ui.stack_line.reserve().scaled(display.scale),
        };
        let state = query::layout_state(
            &self.engine,
            &self.store,
            space,
            index,
            canvas,
            self.engine.focused_window(),
        )
        .ok_or("no such workspace")?;
        reply(&state)
    }

    fn applications(&self) -> Vec<ApplicationData> {
        let focused = window::foreground();
        let mut apps: BTreeMap<u32, (Vec<NativeId>, Option<String>)> = BTreeMap::default();
        for managed in self.windows.values() {
            let Some(report) = window::report(managed.native) else {
                continue;
            };
            let entry = apps.entry(report.pid).or_default();
            entry.0.push(managed.native);
            if entry.1.is_none() {
                entry.1 = report.info.exe;
            }
        }
        apps.into_iter()
            .map(|(pid, (windows, exe))| ApplicationData {
                pid,
                name: exe.clone().unwrap_or_default(),
                exe,
                is_frontmost: focused.is_some_and(|focused| windows.contains(&focused)),
                window_count: windows.len(),
            })
            .collect()
    }

    /// Sends `event` to every program subscribed to its kind, forgetting the ones that left,
    /// and spawns any CLI subscriptions registered for that kind.
    fn publish(&mut self, event: &RippleEvent) {
        let Ok(line) = serde_json::to_string(event) else {
            return;
        };
        let kind = event.kind();
        self.subscribers.retain(|subscriber| {
            !(subscriber.kind == kind || subscriber.kind == EventKind::All)
                || subscriber.lines.send(line.clone()).is_ok()
        });
        for subscription in &self.cli_subscriptions {
            if subscription.kind != kind && subscription.kind != EventKind::All {
                continue;
            }
            if self.dry_run {
                tracing::info!(
                    command = %subscription.command,
                    event = kind.as_str(),
                    "would run cli subscription"
                );
                continue;
            }
            if let Err(error) = Process::new(&subscription.command)
                .args(&subscription.args)
                .env("RIPPLE_EVENT", kind.as_str())
                .env("RIPPLE_EVENT_JSON", &line)
                .spawn()
            {
                tracing::warn!(
                    command = %subscription.command,
                    %error,
                    "couldn't run cli subscription"
                );
            }
        }
    }

    /// Tells subscribers what changed since the last call: active workspaces, their windows, and
    /// focus. It keeps track with or without subscribers, so a new one hears only changes.
    pub(crate) fn publish_changes(&mut self) {
        let spaces: Vec<SpaceId> = self.displays.iter().map(|display| display.space).collect();
        for space in spaces {
            let Some(active) = self.engine.workspaces().active_workspace(space) else {
                continue;
            };
            let windows = self.store.workspace_windows(active);
            if self
                .published
                .workspaces
                .get(&space)
                .is_some_and(|(ws, seen)| *ws == active && *seen == windows)
            {
                continue;
            }
            let before = self.published.workspaces.insert(space, (active, windows.clone()));
            let name = self.engine.workspaces()[active].name.clone();
            let display_id = self.display_on(space).map(|display| display.device.clone());
            if before.as_ref().is_none_or(|(workspace, _)| *workspace != active) {
                self.publish(&RippleEvent::WorkspaceChanged {
                    space_id: space.get(),
                    workspace_id: protocol_workspace_id(active),
                    workspace_name: name.clone(),
                    display_id: display_id.clone(),
                });
            }
            if before.as_ref().is_none_or(|(_, seen)| *seen != windows) {
                self.publish(&RippleEvent::WindowsChanged {
                    workspace_id: protocol_workspace_id(active),
                    workspace_name: name,
                    windows: windows
                        .iter()
                        .map(|&id| ripple_protocol::WindowId::from(id).to_debug_string())
                        .collect(),
                    space_id: space.get(),
                    display_id,
                });
            }
        }
        let focus = self.engine.focused_window();
        if focus != self.published.focus {
            self.published.focus = focus;
            if let Some(event) = focus.and_then(|id| self.focus_event(id)) {
                self.publish(&event);
            }
        }
    }

    fn focus_event(&self, id: WindowId) -> Option<RippleEvent> {
        let space = self.windows.get(&id)?.space;
        let workspace = self.store.workspace_for_window(id)?;
        Some(RippleEvent::FocusedWindowChanged {
            window_id: id.into(),
            workspace_id: protocol_workspace_id(workspace),
            workspace_index: query::workspace_position(&self.engine, space, workspace)
                .and_then(|index| u64::try_from(index).ok()),
            workspace_name: self.engine.workspaces()[workspace].name.clone(),
            space_id: space.get(),
            display_id: self.display_on(space).map(|display| display.device.clone()),
        })
    }

    /// Tells subscribers the config changed.
    pub(super) fn publish_config_change(&mut self) {
        self.published.revision += 1;
        let revision = self.published.revision;
        self.publish(&RippleEvent::ConfigChanged { revision });
    }

    /// Tells subscribers the active hotkey binding mode changed.
    pub(super) fn publish_binding_mode(&mut self, previous_mode: &str) {
        let mode = self.binding_mode.clone();
        let previous_mode = previous_mode.to_owned();
        self.publish(&RippleEvent::BindingModeChanged { mode, previous_mode });
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ripple_core::common::config::Config;

    use super::*;
    use crate::manager::Managed;

    fn test_manager() -> Manager { Manager::new(Config::default(), PathBuf::new(), true) }

    #[test]
    fn diagnostics_are_available_without_a_desktop() {
        let snapshot = test_manager().query(RippleRequest::GetMetrics).unwrap();
        assert_eq!(snapshot["workspace_switches"], 0);
        assert_eq!(snapshot["placement_failures"], 0);
    }

    #[test]
    fn claiming_a_window_excludes_it_and_disconnect_releases_it() {
        let mut manager = test_manager();
        let native = NativeId::new(100);
        let id = WindowId::try_new(42, 100).unwrap();
        let wire_id: ripple_protocol::WindowId = id.into();
        manager.windows.insert(id, Managed { native, space: SpaceId::new(1) });
        manager.by_native.insert(native, id);

        // Unsupported flag bits are rejected.
        let bad = WindowClaimFlags::from_bits_retain(0x8000_0000);
        assert!(manager.claim_window(1, wire_id, bad).is_err());

        // Claiming succeeds, releases it from management, and blocks another connection.
        manager
            .claim_window(1, wire_id, WindowClaimFlags::SUPPRESS_FOCUS_FOLLOWS_MOUSE)
            .unwrap();
        assert!(manager.claims.contains_key(&native));
        assert!(!manager.by_native.contains_key(&native));
        assert!(manager.claim_window(2, wire_id, WindowClaimFlags::empty()).is_err());
        assert!(manager.release_window(2, wire_id).is_err());

        // Re-claiming by the same connection updates flags idempotently.
        manager.claim_window(1, wire_id, WindowClaimFlags::empty()).unwrap();
        assert_eq!(manager.claims[&native].flags, WindowClaimFlags::empty());

        // Disconnecting releases every claim held by that connection.
        manager.release_claims_for(1);
        assert!(!manager.claims.contains_key(&native));

        // Releasing an unclaimed window is idempotent.
        manager.release_window(1, wire_id).unwrap();
    }

    #[test]
    fn cli_subscriptions_register_deduplicate_and_unsubscribe() {
        let mut manager = test_manager();
        assert!(manager.subscribe_cli(EventKind::All, "   ".to_owned(), vec![]).is_err());
        manager
            .subscribe_cli(EventKind::WorkspaceChanged, "cmd.exe".to_owned(), vec![
                "/c".to_owned(),
                "echo".to_owned(),
            ])
            .unwrap();
        // Duplicate is ignored.
        manager
            .subscribe_cli(EventKind::WorkspaceChanged, "cmd.exe".to_owned(), vec![
                "/c".to_owned(),
                "echo".to_owned(),
            ])
            .unwrap();
        assert_eq!(manager.cli_subscriptions.len(), 1);

        let removed = manager.unsubscribe_cli(EventKind::WorkspaceChanged);
        assert_eq!(removed["removed"], 1);
        assert_eq!(manager.cli_subscriptions.len(), 0);
    }
}
