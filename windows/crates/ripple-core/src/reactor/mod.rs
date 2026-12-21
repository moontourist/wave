//! Platform-free window management reactor (Batch 1.12).
//!
//! [`Reactor`] connects desktop events, user commands, external window claims, display topology,
//! transactions, transient focus guards, and [`LayoutEngine`] behind the [`platform::Platform`]
//! trait. It never touches Windows or macOS APIs directly, so its full behavior is verified
//! deterministically against [`platform::FakePlatform`].

pub mod displays;
pub mod platform;
pub mod transaction;
pub mod transient;

#[cfg(test)]
mod tests;

use ripple_protocol::{
    DisplayData, DisplaySelector, ReactorCommand, RippleEvent, WindowClaimFlags, WindowData,
    WorkspaceData, WorkspaceSelector,
};

use crate::commands::{ConfiguredLayoutCommand, WmCmd, WmCommand};
use crate::common::collections::{HashMap, HashSet};
use crate::common::config::{BorderSettings, Config, SYSTEM_COLOR, parse_hex_rgba};
use crate::display::{
    ScreenId, ScreenInfo, SpaceId, resolve_display_preference, warp_horizontal_cursor,
};
use crate::geometry::{Point, Rect};
use crate::layout_engine::{
    EventResponse, LayoutCommand, LayoutEngine, LayoutEvent, RestoreRequest,
};
use crate::model::broadcast::protocol_workspace_id;
use crate::model::reactor::Command;
use crate::model::server::protocol_rect;
use crate::model::virtual_workspace::VirtualWorkspaceId;
use crate::model::window_store::{ClaimOwner, WindowStore};
use crate::query;
use crate::reactor::displays::{ReactorDisplay, rect_center, resolve_display};
use crate::reactor::platform::{BorderStyle, Platform};
use crate::reactor::transaction::TransactionManager;
use crate::reactor::transient::TransientFocusGuard;
use crate::window::{NativeId, WindowId};

/// Frame difference tolerance in pixels before the reactor re-places a window.
const TOLERANCE: f64 = 1.0;

/// Whether the event loop should keep running or exit cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReactorFlow {
    /// Continue processing desktop events.
    Continue,
    /// Stop managing windows and exit.
    Quit,
}

/// An input event delivered to [`Reactor::handle`].
#[derive(Clone, Debug, PartialEq)]
pub enum ReactorEvent {
    /// Monitors connected, disconnected, moved, or work areas changed.
    DisplaysChanged,
    /// A top-level window became visible.
    WindowShown(NativeId),
    /// A top-level window was hidden.
    WindowHidden(NativeId),
    /// A top-level window was destroyed.
    WindowDestroyed(NativeId),
    /// A top-level window gained keyboard focus.
    WindowFocused(NativeId),
    /// A top-level window was minimized.
    WindowMinimized(NativeId),
    /// A minimized window was restored.
    WindowRestored(NativeId),
    /// A window changed its title.
    WindowTitleChanged(NativeId),
    /// A watched window changed position or size (used to detect leaving full screen).
    WindowMoved(NativeId),
    /// The user started dragging or resizing a window by hand.
    MoveSizeStarted(NativeId),
    /// The user finished dragging or resizing a window by hand.
    MoveSizeEnded(NativeId),
    /// The mouse pointer crossed into this top-level window.
    PointerOver(NativeId),
    /// The mouse pointer moved to `point` in screen pixels.
    PointerMoved(Point),
    /// A hotkey or IPC command to execute.
    Command(WmCommand),
}

/// Stable mapping from monitor device identifiers to [`SpaceId`]s across disconnects/reconnects.
#[derive(Clone, Debug, Default)]
struct SpaceRegistry {
    by_device: HashMap<String, SpaceId>,
}

impl SpaceRegistry {
    fn space_for(&mut self, device: &str) -> SpaceId {
        let next =
            SpaceId::new(u64::try_from(self.by_device.len()).unwrap_or(u64::MAX).saturating_add(1));
        *self.by_device.entry(device.to_owned()).or_insert(next)
    }
}

/// Managed window metadata tracked by [`Reactor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ManagedWindow {
    native: NativeId,
    space: SpaceId,
}

/// External window claim record owned by an IPC client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveClaim {
    owner: ClaimOwner,
    window_id: WindowId,
    flags: WindowClaimFlags,
}

/// Snapshot of last published state so only genuine transitions emit [`RippleEvent`]s.
#[derive(Clone, Debug, Default)]
struct PublishedState {
    workspaces: HashMap<SpaceId, (VirtualWorkspaceId, Vec<WindowId>)>,
    focus: Option<WindowId>,
    revision: u64,
}

/// Platform-free window management decision engine.
pub struct Reactor {
    config: Config,
    engine: LayoutEngine,
    store: WindowStore,
    transactions: TransactionManager,
    transients: TransientFocusGuard,
    displays: Vec<ReactorDisplay>,
    spaces: SpaceRegistry,
    last_active_space: Option<SpaceId>,
    windows: HashMap<WindowId, ManagedWindow>,
    by_native: HashMap<NativeId, WindowId>,
    inactive_spaces: HashSet<SpaceId>,
    fullscreen: HashSet<NativeId>,
    dragging: HashMap<NativeId, Rect>,
    claims: HashMap<NativeId, ActiveClaim>,
    borders: HashMap<NativeId, BorderStyle>,
    binding_mode: String,
    published: PublishedState,
    events: Vec<RippleEvent>,
}

impl std::fmt::Debug for Reactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reactor")
            .field("displays", &self.displays.len())
            .field("windows", &self.windows.len())
            .field("claims", &self.claims.len())
            .field("binding_mode", &self.binding_mode)
            .finish_non_exhaustive()
    }
}

impl Reactor {
    /// Creates a new [`Reactor`] initialized with `config`.
    #[must_use]
    pub fn new(config: Config) -> Self {
        let engine = LayoutEngine::new(&config.virtual_workspaces, &config.settings.layout, None);
        Self {
            config,
            engine,
            store: WindowStore::default(),
            transactions: TransactionManager::default(),
            transients: TransientFocusGuard::default(),
            displays: Vec::new(),
            spaces: SpaceRegistry::default(),
            last_active_space: None,
            windows: HashMap::default(),
            by_native: HashMap::default(),
            inactive_spaces: HashSet::default(),
            fullscreen: HashSet::default(),
            dragging: HashMap::default(),
            claims: HashMap::default(),
            borders: HashMap::default(),
            binding_mode: "default".to_owned(),
            published: PublishedState::default(),
            events: Vec::new(),
        }
    }

    /// Returns the active [`Config`].
    #[must_use]
    pub fn config(&self) -> &Config { &self.config }

    /// Returns a reference to the underlying [`LayoutEngine`].
    #[must_use]
    pub fn engine(&self) -> &LayoutEngine { &self.engine }

    /// Returns a reference to the [`WindowStore`].
    #[must_use]
    pub fn window_store(&self) -> &WindowStore { &self.store }

    /// Returns the [`TransactionManager`].
    #[must_use]
    pub fn transactions(&self) -> &TransactionManager { &self.transactions }

    /// Returns the [`TransientFocusGuard`].
    #[must_use]
    pub fn transients(&self) -> &TransientFocusGuard { &self.transients }

    /// Returns the currently active hotkey binding mode name.
    #[must_use]
    pub fn binding_mode(&self) -> &str { &self.binding_mode }

    /// Returns connected displays currently tracked by the reactor.
    #[must_use]
    pub fn displays(&self) -> &[ReactorDisplay] { &self.displays }

    /// Returns the [`WindowId`] managed for `native`, if any.
    #[must_use]
    pub fn window_id_for(&self, native: NativeId) -> Option<WindowId> {
        self.by_native.get(&native).copied()
    }

    /// Returns the display [`SpaceId`] currently owning `native`, if managed.
    #[must_use]
    pub fn space_of_window(&self, native: NativeId) -> Option<SpaceId> {
        let id = self.by_native.get(&native)?;
        self.windows.get(id).map(|m| m.space)
    }

    /// Returns whether `native` is currently excluded under an external client claim.
    #[must_use]
    pub fn is_claimed(&self, native: NativeId) -> bool { self.claims.contains_key(&native) }

    /// Drains all [`RippleEvent`]s emitted since the last drain.
    pub fn drain_events(&mut self) -> Vec<RippleEvent> { std::mem::take(&mut self.events) }

    /// Discovers connected displays and existing windows on `platform` and applies the initial
    /// layout and borders.
    pub fn start(&mut self, platform: &mut impl Platform) {
        self.refresh_displays(platform);
        for native in platform.all_windows().into_iter().rev() {
            let _ = self.admit(platform, native);
        }
        if let Some(fg) = platform.foreground() {
            let _ = self.focused(platform, fg);
        }
        self.relayout(platform);
        self.paint_borders(platform);
        self.publish_changes();
    }

    /// Reloads configuration, re-syncing displays, binding mode, layout, and borders.
    ///
    /// # Errors
    ///
    /// Returns a message describing why the layout engine rejected the new config.
    pub fn reload_config(
        &mut self,
        platform: &mut impl Platform,
        config: Config,
    ) -> Result<(), String> {
        self.engine.apply_config(&self.store, &config)?;
        self.config = config;
        if self.binding_mode != "default"
            && !self
                .config
                .binding_mode_specs
                .iter()
                .any(|(name, _)| name == &self.binding_mode)
        {
            let previous = std::mem::replace(&mut self.binding_mode, "default".to_owned());
            self.events.push(RippleEvent::BindingModeChanged {
                mode: self.binding_mode.clone(),
                previous_mode: previous,
            });
        }
        self.clear_all_targets();
        self.sync_visible_spaces();
        self.sync_window_spaces();
        self.scale_layout();
        self.relayout(platform);
        self.paint_borders(platform);
        self.published.revision += 1;
        self.events.push(RippleEvent::ConfigChanged {
            revision: self.published.revision,
        });
        self.publish_changes();
        Ok(())
    }

    /// Handles one [`ReactorEvent`] against `platform`.
    pub fn handle(&mut self, platform: &mut impl Platform, event: ReactorEvent) -> ReactorFlow {
        let mut flow = ReactorFlow::Continue;
        let changed = match event {
            ReactorEvent::DisplaysChanged => {
                self.displays_changed(platform);
                false
            }
            ReactorEvent::WindowShown(native)
            | ReactorEvent::WindowRestored(native)
            | ReactorEvent::WindowTitleChanged(native) => self.admit(platform, native),
            ReactorEvent::WindowHidden(native)
            | ReactorEvent::WindowDestroyed(native)
            | ReactorEvent::WindowMinimized(native) => {
                self.fullscreen.remove(&native);
                self.transients.remove(native);
                self.release(platform, native)
            }
            ReactorEvent::WindowMoved(native) => self.window_moved(platform, native),
            ReactorEvent::WindowFocused(native) => {
                let admitted = self.admit(platform, native);
                let focus_changed =
                    platform.foreground() == Some(native) && self.focused(platform, native);
                admitted || focus_changed
            }
            ReactorEvent::MoveSizeStarted(native) => {
                if let Some(frame) = platform.window_frame(native) {
                    self.dragging.insert(native, frame);
                }
                false
            }
            ReactorEvent::MoveSizeEnded(native) => self.drag_ended(platform, native),
            ReactorEvent::PointerOver(native) => {
                self.pointer_over(platform, native);
                false
            }
            ReactorEvent::PointerMoved(point) => {
                self.pointer_moved(platform, point);
                false
            }
            ReactorEvent::Command(command) => {
                flow = self.run_command(platform, command);
                false
            }
        };
        if changed {
            self.relayout(platform);
        }
        self.paint_borders(platform);
        self.publish_changes();
        flow
    }

    /// Executes a [`WmCommand`] against `platform`.
    pub fn run_command(&mut self, platform: &mut impl Platform, command: WmCommand) -> ReactorFlow {
        match command {
            WmCommand::Sequence(commands) => {
                for step in commands {
                    if self.run_command(platform, step) == ReactorFlow::Quit {
                        return ReactorFlow::Quit;
                    }
                }
            }
            WmCommand::Wm(cmd) => self.run_wm(platform, cmd),
            WmCommand::ConfiguredLayout(ConfiguredLayoutCommand::ToggleWindowFloating(opts)) => {
                self.run_layout(platform, LayoutCommand::ToggleWindowFloatingWithOptions(opts));
            }
            WmCommand::ConfiguredLayout(ConfiguredLayoutCommand::SwitchPresetColumnWidth) => {
                self.run_layout(platform, LayoutCommand::SwitchPresetColumnWidth {
                    backwards: false,
                });
            }
            WmCommand::ReactorCommand(Command::Layout(cmd)) => self.run_layout(platform, cmd),
            WmCommand::ReactorCommand(Command::Reactor(cmd)) => {
                return self.run_reactor_cmd(platform, cmd);
            }
            WmCommand::ReactorCommand(Command::Metrics(_)) => {}
        }
        self.publish_changes();
        ReactorFlow::Continue
    }

    /// Claims a managed window on behalf of `owner`, excluding it from layout until released or
    /// `owner` disconnects.
    ///
    /// # Errors
    ///
    /// Returns an error if `flags` contains unsupported bits, the window is not managed, or
    /// another owner already holds a claim on it.
    pub fn claim_window(
        &mut self,
        platform: &mut impl Platform,
        owner: ClaimOwner,
        window_id: ripple_protocol::WindowId,
        flags: WindowClaimFlags,
    ) -> Result<(), String> {
        if !flags.is_supported() {
            return Err(format!("unsupported window claim flags: {}", flags.bits()));
        }
        let id = WindowId::try_new(window_id.pid, window_id.idx)
            .ok_or_else(|| "invalid window id".to_owned())?;
        if let Some((&native, existing)) =
            self.claims.iter().find(|(_, claim)| claim.window_id == id)
        {
            if existing.owner != owner {
                return Err("window owned by another external manager".to_owned());
            }
            self.claims.insert(native, ActiveClaim { owner, window_id: id, flags });
            return Ok(());
        }
        let native = self
            .windows
            .get(&id)
            .map(|m| m.native)
            .ok_or_else(|| "window not found".to_owned())?;
        self.claims.insert(native, ActiveClaim { owner, window_id: id, flags });
        self.transactions.clear_target_for_window(native);
        if self.release(platform, native) {
            self.relayout(platform);
            self.paint_borders(platform);
            self.publish_changes();
        }
        Ok(())
    }

    /// Releases a window claim held by `owner` and re-admits the window into layout.
    ///
    /// # Errors
    ///
    /// Returns an error if another owner holds the claim on `window_id`.
    pub fn release_window(
        &mut self,
        platform: &mut impl Platform,
        owner: ClaimOwner,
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
        let Some((native, current_owner)) = found else {
            return Ok(());
        };
        if current_owner != owner {
            return Err("window owned by another external manager".to_owned());
        }
        self.claims.remove(&native);
        if self.admit(platform, native) {
            self.relayout(platform);
            self.paint_borders(platform);
            self.publish_changes();
        }
        Ok(())
    }

    /// Releases every claim held by `owner` (such as when its IPC session closes).
    pub fn release_claims_for(&mut self, platform: &mut impl Platform, owner: ClaimOwner) {
        let released: Vec<NativeId> = self
            .claims
            .iter()
            .filter(|(_, claim)| claim.owner == owner)
            .map(|(&native, _)| native)
            .collect();
        if released.is_empty() {
            return;
        }
        let mut changed = false;
        for native in released {
            self.claims.remove(&native);
            if self.admit(platform, native) {
                changed = true;
            }
        }
        if changed {
            self.relayout(platform);
            self.paint_borders(platform);
            self.publish_changes();
        }
    }

    /// Returns the display space that commands should target right now.
    #[must_use]
    pub fn active_space(&self, platform: &impl Platform) -> Option<SpaceId> {
        self.engine.command_space(
            &self.store,
            platform.foreground().and_then(|native| self.by_native.get(&native).copied()),
            self.last_active_space,
            self.displays.iter().map(|d| (d.space, d.work_area)),
            || platform.cursor(),
        )
    }

    /// Returns protocol [`DisplayData`] for every connected display.
    #[must_use]
    pub fn displays_data(&self, platform: &impl Platform) -> Vec<DisplayData> {
        let active = self.active_space(platform);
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
                is_active_space: !self.inactive_spaces.contains(&display.space),
                is_active_context: active == Some(display.space),
                active_space_ids: vec![display.space.get()],
                inactive_space_ids: Vec::new(),
            })
            .collect()
    }

    /// Returns protocol [`WorkspaceData`] for `space`.
    #[must_use]
    pub fn workspaces_data(&self, platform: &impl Platform, space: SpaceId) -> Vec<WorkspaceData> {
        let device = self.display_on(space).map(|d| d.device.as_str());
        query::workspaces(
            &self.engine,
            &self.store,
            space,
            device,
            self.engine.focused_window(),
            |id| self.window_data(platform, id),
        )
    }

    /// Returns protocol [`WindowData`] for managed windows on `space` (or all spaces if `None`).
    #[must_use]
    pub fn windows_data(
        &self,
        platform: &impl Platform,
        space: Option<SpaceId>,
    ) -> Vec<WindowData> {
        let mut out: Vec<WindowData> = self
            .windows
            .iter()
            .filter(|(_, m)| space.is_none_or(|s| m.space == s))
            .filter_map(|(&id, _)| self.window_data(platform, id))
            .collect();
        out.sort_by_key(|w| (w.id.pid, w.id.idx));
        out
    }

    fn window_data(&self, platform: &impl Platform, id: WindowId) -> Option<WindowData> {
        let native = self.windows.get(&id)?.native;
        let report = platform.describe_window(native)?;
        Some(WindowData {
            id: id.into(),
            title: report.info.title,
            frame: protocol_rect(report.info.frame),
            is_floating: self.engine.is_window_floating(id),
            externally_managed: self.claims.contains_key(&native),
            is_focused: self.engine.focused_window() == Some(id),
            exe: report.info.exe,
            app_name: None,
            native_id: Some(native.get()),
            layout_position: None,
        })
    }

    fn display_on(&self, space: SpaceId) -> Option<&ReactorDisplay> {
        self.displays.iter().find(|d| d.space == space)
    }

    fn display_for_frame(&self, frame: Rect) -> Option<&ReactorDisplay> {
        let mid = rect_center(frame);
        self.displays
            .iter()
            .find(|d| d.work_area.contains(mid) || d.bounds.contains(mid))
            .or_else(|| self.displays.first())
    }

    fn refresh_displays(&mut self, platform: &impl Platform) {
        let mut displays = Vec::new();
        for snap in platform.displays() {
            let space = self.spaces.space_for(&snap.device);
            self.engine.update_space_display(space, Some(snap.device.clone()));
            displays.push(ReactorDisplay {
                space,
                bounds: snap.bounds,
                work_area: snap.work_area,
                refresh: snap.refresh,
                device: snap.device,
                scale: snap.scale,
                is_primary: snap.is_primary,
            });
        }
        self.displays = displays;
        self.sync_visible_spaces();
        for display in &self.displays {
            let _ = self.engine.handle_event(
                &mut self.store,
                LayoutEvent::SpaceExposed(display.space, display.work_area.size),
            );
        }
        self.sync_window_spaces();
        self.scale_layout();
    }

    fn sync_visible_spaces(&mut self) {
        let screens: Vec<ScreenInfo> = self
            .displays
            .iter()
            .enumerate()
            .map(|(index, d)| ScreenInfo {
                id: ScreenId::new(u32::try_from(index).unwrap_or(u32::MAX)),
                frame: d.work_area,
                scale: d.scale,
                is_builtin: d.is_primary,
                device_id: d.device.clone(),
                name: None,
                space: Some(d.space),
            })
            .collect();
        let spaces: Vec<SpaceId> = self.displays.iter().map(|d| d.space).collect();
        self.engine
            .workspaces_mut()
            .ensure_visible_spaces(&spaces, screens.len(), |prefs| {
                resolve_display_preference(prefs, &screens, |s| s.space.is_some())
                    .and_then(|s| s.space)
            });
    }

    fn sync_window_spaces(&mut self) {
        for (&id, managed) in &mut self.windows {
            if let Some(workspace) = self.store.workspace_for_window(id) {
                let space = self.engine.workspaces()[workspace].space;
                if managed.space != space {
                    managed.space = space;
                    self.transactions.clear_target_for_window(managed.native);
                }
            }
        }
    }

    fn clear_all_targets(&self) {
        for managed in self.windows.values() {
            self.transactions.clear_target_for_window(managed.native);
        }
    }

    fn scale_layout(&mut self) {
        let mut layout = self.config.settings.layout.clone();
        layout.gaps = layout
            .gaps
            .scaled_for_displays(self.displays.iter().map(|d| (d.device.as_str(), d.scale)));
        self.engine.set_layout_settings(&layout);
    }

    fn displays_changed(&mut self, platform: &mut impl Platform) {
        self.refresh_displays(platform);
        let homeless: Vec<NativeId> = self
            .windows
            .values()
            .filter(|m| !self.displays.iter().any(|d| d.space == m.space))
            .map(|m| m.native)
            .collect();
        for native in homeless {
            self.release(platform, native);
            let _ = self.admit(platform, native);
        }
        self.relayout(platform);
    }

    fn admit(&mut self, platform: &impl Platform, native: NativeId) -> bool {
        if self.by_native.contains_key(&native) || self.claims.contains_key(&native) {
            return false;
        }
        let Some(report) = platform.describe_window(native) else {
            return false;
        };
        let Some(space) = self.display_for_frame(report.info.frame).map(|d| d.space) else {
            return false;
        };
        self.transients.observe(native, report.pid, &report.info, space);
        if !report.manageable {
            return false;
        }
        if report.fullscreen {
            self.fullscreen.insert(native);
            return false;
        }
        let Some(id) = WindowId::try_new(report.pid, native.get()) else {
            return false;
        };
        self.engine.admit_window(&mut self.store, space, id, report.info);
        self.windows.insert(id, ManagedWindow { native, space });
        self.by_native.insert(native, id);
        true
    }

    fn release(&mut self, platform: &mut impl Platform, native: NativeId) -> bool {
        if self.borders.remove(&native).is_some_and(|b| b != BorderStyle::Default) {
            let _ = platform.set_border(native, BorderStyle::Default);
        }
        self.transactions.remove_for_window(native);
        let Some(id) = self.by_native.remove(&native) else {
            return false;
        };
        let was_foreground = platform.foreground() == Some(native);
        let space = self.windows.remove(&id).map(|m| m.space);
        let outcome = self.engine.release_window(&mut self.store, id);
        let fallback = outcome.response.focus_window.or_else(|| {
            if !was_foreground {
                return None;
            }
            let space = space?;
            self.engine
                .workspaces()
                .active_workspace(space)
                .and_then(|ws| self.store.workspace_windows(ws).into_iter().next())
        });
        if let Some(next_id) = fallback
            && let Some(managed) = self.windows.get(&next_id)
        {
            platform.focus(managed.native);
        }
        true
    }

    fn window_moved(&mut self, platform: &impl Platform, native: NativeId) -> bool {
        if !self.fullscreen.contains(&native) || platform.is_fullscreen(native) {
            return false;
        }
        self.fullscreen.remove(&native);
        self.by_native.contains_key(&native) || self.admit(platform, native)
    }

    fn focused(&mut self, platform: &impl Platform, native: NativeId) -> bool {
        let Some(&id) = self.by_native.get(&native) else {
            return false;
        };
        self.sync_window_spaces();
        let Some(space) = self.windows.get(&id).map(|m| m.space) else {
            return false;
        };
        self.last_active_space = Some(space);
        let blacklisted = !self.config.settings.auto_focus_blacklist.is_empty()
            && platform.describe_window(native).and_then(|r| r.info.exe).is_some_and(|exe| {
                self.config
                    .settings
                    .auto_focus_blacklist
                    .iter()
                    .any(|entry| entry.eq_ignore_ascii_case(&exe))
            });
        if blacklisted
            && !self.engine.workspaces().is_window_in_active_workspace(&self.store, space, id)
        {
            return false;
        }
        let switched = self.engine.reveal_window(&mut self.store, space, id);
        let outcome =
            self.engine.handle_event(&mut self.store, LayoutEvent::WindowFocused(space, id));
        switched || outcome.response.changed
    }

    fn drag_ended(&mut self, platform: &impl Platform, native: NativeId) -> bool {
        let start = self.dragging.remove(&native);
        let Some(&id) = self.by_native.get(&native) else {
            return false;
        };
        self.transactions.clear_target_for_window(native);
        let (Some(start), Some(end)) = (start, platform.window_frame(native)) else {
            return true;
        };
        let cursor = platform.cursor();
        let target_display = cursor
            .and_then(|pt| self.displays.iter().find(|d| d.work_area.contains(pt)))
            .or_else(|| self.display_for_frame(end));
        if self.engine.is_window_floating(id) {
            if let Some((space, area)) = target_display.map(|d| (d.space, d.work_area)) {
                if let Some(from_space) = self.windows.get(&id).map(|m| m.space)
                    && from_space != space
                {
                    let _ = self.engine.move_window_to_space(
                        &mut self.store,
                        from_space,
                        space,
                        area.size,
                        id,
                    );
                    self.sync_window_spaces();
                    self.last_active_space = Some(space);
                }
                if let Some(workspace) =
                    self.engine.workspaces().workspace_for_window(&self.store, space, id)
                {
                    self.engine.store_floating_position(workspace, id, end);
                }
            }
            return true;
        }
        let resized = (start.size.width - end.size.width).abs() > TOLERANCE
            || (start.size.height - end.size.height).abs() > TOLERANCE;
        if resized {
            let screens: Vec<(SpaceId, Rect, Option<String>)> = self
                .displays
                .iter()
                .map(|d| (d.space, d.work_area, Some(d.device.clone())))
                .collect();
            let _ = self.engine.handle_event(&mut self.store, LayoutEvent::WindowResized {
                wid: id,
                old_frame: start,
                new_frame: end,
                screens: screens.into(),
            });
            return true;
        }
        let Some((space, area)) = target_display.map(|d| (d.space, d.work_area)) else {
            return true;
        };
        if let Some(from_space) = self.windows.get(&id).map(|m| m.space)
            && from_space != space
        {
            let _ =
                self.engine
                    .move_window_to_space(&mut self.store, from_space, space, area.size, id);
            self.sync_window_spaces();
            self.last_active_space = Some(space);
        }
        let Some(cursor) = cursor else {
            return true;
        };
        let natives: HashMap<WindowId, NativeId> =
            self.windows.iter().map(|(&wid, m)| (wid, m.native)).collect();
        let settings = self.config.settings.drag_drop;
        let _ = self.engine.drop_window_at(
            space,
            id,
            cursor,
            |window| natives.get(&window).and_then(|&n| platform.window_frame(n)),
            &settings,
        );
        true
    }

    fn pointer_over(&self, platform: &mut impl Platform, native: NativeId) {
        if !self.config.settings.focus_follows_mouse || !self.by_native.contains_key(&native) {
            return;
        }
        if let Some(fg) = platform.foreground()
            && (fg == native
                || !self.by_native.contains_key(&fg)
                || self.transients.is_active_transient(fg)
                || self.claims.get(&fg).is_some_and(|c| {
                    c.flags.contains(WindowClaimFlags::SUPPRESS_FOCUS_FOLLOWS_MOUSE)
                }))
        {
            return;
        }
        platform.focus(native);
    }

    fn pointer_moved(&self, platform: &mut impl Platform, point: Point) {
        let Some(mode) = self.config.settings.horizontal_mouse_warp else {
            return;
        };
        let bounds: Vec<Rect> = self.displays.iter().map(|d| d.bounds).collect();
        if let Some(target) = warp_horizontal_cursor(point, &bounds, mode) {
            platform.move_cursor(target);
        }
    }

    fn bring_pointer(&self, platform: &mut impl Platform, native: NativeId) {
        if !self.config.settings.mouse_follows_focus {
            return;
        }
        let Some(frame) = platform.window_frame(native) else {
            return;
        };
        if let Some(cursor) = platform.cursor()
            && frame.contains(cursor)
        {
            return;
        }
        platform.move_cursor(rect_center(frame));
    }

    fn run_wm(&mut self, platform: &mut impl Platform, cmd: WmCmd) {
        match cmd {
            WmCmd::NextWorkspace => self.run_layout(platform, LayoutCommand::NextWorkspace(None)),
            WmCmd::PrevWorkspace => self.run_layout(platform, LayoutCommand::PrevWorkspace(None)),
            WmCmd::SwitchToWorkspace(selector) => {
                if let Some(index) = self.workspace_index(&selector) {
                    self.run_layout(platform, LayoutCommand::SwitchToWorkspace(index));
                }
            }
            WmCmd::MoveWindowToWorkspace(workspace) => {
                self.run_layout(platform, LayoutCommand::MoveWindowToWorkspace {
                    workspace,
                    follow: false,
                    window_id: None,
                });
            }
            WmCmd::CreateWorkspace => self.run_layout(platform, LayoutCommand::CreateWorkspace),
            WmCmd::SwitchToLastWorkspace => {
                self.run_layout(platform, LayoutCommand::SwitchToLastWorkspace);
            }
            WmCmd::CloseWindow => {
                if let Some(fg) = platform.foreground() {
                    platform.close(fg);
                }
            }
            WmCmd::Exec(exec) => platform.exec(&exec),
            WmCmd::ToggleSpaceActivated => self.toggle_space(platform),
            WmCmd::BindingMode(mode) => self.switch_binding_mode(&mode),
            WmCmd::ReloadConfig
            | WmCmd::ShowMissionControlAll
            | WmCmd::ShowMissionControlCurrent
            | WmCmd::DismissMissionControl => {}
        }
    }

    fn run_reactor_cmd(
        &mut self,
        platform: &mut impl Platform,
        cmd: ReactorCommand,
    ) -> ReactorFlow {
        match cmd {
            ReactorCommand::SaveAndExit => return ReactorFlow::Quit,
            ReactorCommand::OpenSettings => platform.open_settings(),
            ReactorCommand::BindingMode(mode) => self.switch_binding_mode(&mode),
            ReactorCommand::CloseWindow { native_id } => {
                if let Some(native) = native_id.map(NativeId::new).or_else(|| platform.foreground())
                {
                    platform.close(native);
                }
            }
            ReactorCommand::ToggleSpaceActivated => self.toggle_space(platform),
            ReactorCommand::SaveLayout { path } => {
                self.engine.refresh_snapshot_windows(&mut self.store, |native| {
                    platform.describe_window(native).map(|report| report.info)
                });
                let active = self.active_space(platform);
                let _ = self.engine.save_current_layout(path, &self.store, active);
            }
            ReactorCommand::RestoreLayout { path, scope, source } => {
                self.engine.refresh_snapshot_windows(&mut self.store, |native| {
                    platform.describe_window(native).map(|report| report.info)
                });
                if let Some(active_space) = self.active_space(platform) {
                    let visible: Vec<SpaceId> = self.displays.iter().map(|d| d.space).collect();
                    let request = RestoreRequest { scope, active_space, source };
                    let layout = self.config.settings.layout.clone();
                    if self
                        .engine
                        .restore_layout(path, request, &visible, &mut self.store, &layout)
                        .is_ok()
                    {
                        self.clear_all_targets();
                        self.sync_window_spaces();
                        self.relayout(platform);
                    }
                }
            }
            ReactorCommand::SwitchSpace(direction) => {
                self.focus_display(platform, &DisplaySelector::Direction(direction));
            }
            ReactorCommand::FocusWindow { window_id, native_id } => {
                self.focus_window(platform, window_id, native_id);
            }
            ReactorCommand::MoveMouseToDisplay(selector) => {
                self.move_mouse_to_display(platform, &selector);
            }
            ReactorCommand::FocusDisplay(selector) => self.focus_display(platform, &selector),
            ReactorCommand::MoveWindowToDisplay { selector, window_id } => {
                self.move_window_to_display(platform, &selector, window_id);
            }
            ReactorCommand::MoveWorkspaceToDisplay { selector, wrap_around } => {
                self.move_workspace_to_display(platform, &selector, wrap_around);
            }
            ReactorCommand::Debug
            | ReactorCommand::Serialize
            | ReactorCommand::ShowMissionControlAll
            | ReactorCommand::ShowMissionControlCurrent
            | ReactorCommand::DismissMissionControl => {}
        }
        ReactorFlow::Continue
    }

    fn toggle_space(&mut self, platform: &mut impl Platform) {
        let Some(space) = self.active_space(platform) else {
            return;
        };
        if self.inactive_spaces.remove(&space) {
            self.relayout(platform);
        } else {
            self.inactive_spaces.insert(space);
        }
    }

    fn switch_binding_mode(&mut self, mode: &str) {
        let valid = mode == "default"
            || self.config.binding_mode_specs.iter().any(|(name, _)| name == mode);
        if !valid || self.binding_mode == mode {
            return;
        }
        let previous = std::mem::replace(&mut self.binding_mode, mode.to_owned());
        self.events.push(RippleEvent::BindingModeChanged {
            mode: self.binding_mode.clone(),
            previous_mode: previous,
        });
    }

    fn workspace_index(&self, selector: &WorkspaceSelector) -> Option<usize> {
        match selector {
            WorkspaceSelector::Index(index) => Some(*index),
            WorkspaceSelector::Name(name) => {
                self.config.virtual_workspaces.workspace_names.iter().position(|n| n == name)
            }
        }
    }

    fn run_layout(&mut self, platform: &mut impl Platform, command: LayoutCommand) {
        let Some(space) = self.active_space(platform) else {
            return;
        };
        let visible: Vec<SpaceId> = self.displays.iter().map(|d| d.space).collect();
        let frames: HashMap<SpaceId, Rect> =
            self.displays.iter().map(|d| (d.space, d.work_area)).collect();
        let response =
            self.engine
                .run_command(&mut self.store, Some(space), &visible, &frames, command);
        self.sync_window_spaces();
        let target_space = response.workspace_space.unwrap_or(space);
        self.last_active_space = Some(target_space);
        self.relayout(platform);
        self.apply_response(platform, &response, target_space);
    }

    fn apply_response(
        &self,
        platform: &mut impl Platform,
        response: &EventResponse,
        target_space: SpaceId,
    ) {
        for id in &response.raise_windows {
            if let Some(managed) = self.windows.get(id) {
                platform.raise(managed.native);
            }
        }
        let focus_target = response.focus_window.or_else(|| {
            let fg_hidden = platform
                .foreground()
                .and_then(|n| self.by_native.get(&n).copied())
                .is_some_and(|id| {
                    self.windows.get(&id).is_some_and(|m| {
                        !self.engine.workspaces().is_window_in_active_workspace(
                            &self.store,
                            m.space,
                            id,
                        )
                    })
                });
            if !fg_hidden {
                return None;
            }
            self.engine
                .workspaces()
                .active_workspace(target_space)
                .and_then(|ws| self.store.workspace_windows(ws).into_iter().next())
        });
        if let Some(id) = focus_target
            && let Some(managed) = self.windows.get(&id)
        {
            platform.focus(managed.native);
            self.bring_pointer(platform, managed.native);
        }
    }

    fn focus_window(
        &mut self,
        platform: &mut impl Platform,
        window_id: ripple_protocol::WindowId,
        native_id: Option<u32>,
    ) {
        let found = WindowId::try_new(window_id.pid, window_id.idx)
            .filter(|id| self.windows.contains_key(id))
            .or_else(|| native_id.and_then(|raw| self.by_native.get(&NativeId::new(raw)).copied()));
        let Some(id) = found else {
            return;
        };
        let Some((native, space)) = self.windows.get(&id).map(|m| (m.native, m.space)) else {
            return;
        };
        self.last_active_space = Some(space);
        if self.engine.reveal_window(&mut self.store, space, id) {
            self.relayout(platform);
        }
        platform.focus(native);
        self.bring_pointer(platform, native);
    }

    fn move_mouse_to_display(&self, platform: &mut impl Platform, selector: &DisplaySelector) {
        let Some(index) =
            resolve_display(&self.displays, self.active_space(platform), selector, false)
        else {
            return;
        };
        if let Some(display) = self.displays.get(index) {
            platform.move_cursor(rect_center(display.work_area));
        }
    }

    fn focus_display(&mut self, platform: &mut impl Platform, selector: &DisplaySelector) {
        let Some(index) =
            resolve_display(&self.displays, self.active_space(platform), selector, false)
        else {
            return;
        };
        let Some((space, area)) = self.displays.get(index).map(|d| (d.space, d.work_area)) else {
            return;
        };
        self.last_active_space = Some(space);
        let candidate = self
            .engine
            .workspaces()
            .active_workspace(space)
            .and_then(|ws| self.store.workspace_windows(ws).into_iter().next())
            .and_then(|id| self.windows.get(&id).map(|m| m.native));
        if let Some(native) = candidate {
            platform.focus(native);
            self.bring_pointer(platform, native);
        } else {
            platform.move_cursor(rect_center(area));
        }
    }

    fn move_window_to_display(
        &mut self,
        platform: &mut impl Platform,
        selector: &DisplaySelector,
        window_id: Option<u32>,
    ) {
        let native = window_id.map(NativeId::new).or_else(|| platform.foreground());
        let Some(native) = native else {
            return;
        };
        let Some(&id) = self.by_native.get(&native) else {
            return;
        };
        let Some(from_space) = self.windows.get(&id).map(|m| m.space) else {
            return;
        };
        let Some(target_idx) = resolve_display(&self.displays, Some(from_space), selector, false)
        else {
            return;
        };
        let Some((target_space, target_area)) =
            self.displays.get(target_idx).map(|d| (d.space, d.work_area))
        else {
            return;
        };
        if from_space == target_space {
            return;
        }
        let response = self.engine.move_window_to_space(
            &mut self.store,
            from_space,
            target_space,
            target_area.size,
            id,
        );
        self.sync_window_spaces();
        self.last_active_space = Some(target_space);
        self.relayout(platform);
        self.apply_response(platform, &response, target_space);
    }

    fn move_workspace_to_display(
        &mut self,
        platform: &mut impl Platform,
        selector: &DisplaySelector,
        wrap: bool,
    ) {
        let Some(from_space) = self.active_space(platform) else {
            return;
        };
        let Some(target_idx) = resolve_display(&self.displays, Some(from_space), selector, wrap)
        else {
            return;
        };
        let Some((target_space, target_area)) =
            self.displays.get(target_idx).map(|d| (d.space, d.work_area))
        else {
            return;
        };
        if target_space == from_space {
            return;
        }
        let response = self.engine.move_active_workspace_to_space(
            &mut self.store,
            from_space,
            target_space,
            target_area.size,
        );
        self.sync_window_spaces();
        self.last_active_space = Some(target_space);
        self.relayout(platform);
        self.apply_response(platform, &response, target_space);
    }

    fn relayout(&mut self, platform: &mut impl Platform) {
        let screens: Vec<Rect> = self.displays.iter().map(|d| d.work_area).collect();
        let gaps = self
            .config
            .settings
            .layout
            .gaps
            .scaled_for_displays(self.displays.iter().map(|d| (d.device.as_str(), d.scale)));
        let stack_line = self.config.settings.ui.stack_line.reserve();
        let natives: HashMap<WindowId, NativeId> =
            self.windows.iter().map(|(&id, m)| (id, m.native)).collect();
        let active_displays: Vec<(SpaceId, Rect, String, f64)> = self
            .displays
            .iter()
            .filter(|d| !self.inactive_spaces.contains(&d.space))
            .map(|d| (d.space, d.work_area, d.device.clone(), d.scale))
            .collect();

        for (space, work_area, device, scale) in active_displays {
            let frames = self.engine.calculate_layout_with_virtual_workspaces(
                &self.store,
                space,
                work_area,
                &gaps.effective_for_display(Some(&device)),
                stack_line.scaled(scale),
                |id| natives.get(&id).and_then(|&n| platform.window_frame(n)),
                &screens,
            );
            for (id, target) in frames {
                let Some(&native) = natives.get(&id) else {
                    continue;
                };
                if platform.is_fullscreen(native) {
                    self.fullscreen.insert(native);
                    continue;
                }
                let current = platform.window_frame(native);
                if current.is_some_and(|frame| frame.is_within(TOLERANCE, target)) {
                    let _ = self.transactions.record_write(native, target);
                    continue;
                }
                // Skip re-sending the exact same target to a stubborn window that clamped its size.
                if self
                    .transactions
                    .target_frame(native)
                    .is_some_and(|last| last.is_within(TOLERANCE, target))
                {
                    continue;
                }
                let _ = self.transactions.record_write(native, target);
                let _ = platform.set_frame(native, target);
            }
        }
    }

    fn paint_borders(&mut self, platform: &mut impl Platform) {
        let settings = &self.config.settings.ui.borders;
        let focused = platform.foreground();
        let accent = platform.accent_color();
        let targets: Vec<(NativeId, BorderStyle)> = self
            .windows
            .values()
            .map(|m| {
                (
                    m.native,
                    border_style(settings, focused == Some(m.native), accent),
                )
            })
            .collect();
        for (native, style) in targets {
            let last = self.borders.get(&native).copied().unwrap_or(BorderStyle::Default);
            if last != style && platform.set_border(native, style) {
                self.borders.insert(native, style);
            }
        }
    }

    fn publish_changes(&mut self) {
        let spaces: Vec<SpaceId> = self.displays.iter().map(|d| d.space).collect();
        for space in spaces {
            let Some(active) = self.engine.workspaces().active_workspace(space) else {
                continue;
            };
            let windows = self.store.workspace_windows(active);
            let before = self.published.workspaces.insert(space, (active, windows.clone()));
            let name = self.engine.workspaces()[active].name.clone();
            let display_id = self.display_on(space).map(|d| d.device.clone());
            if before.as_ref().is_none_or(|(ws, _)| *ws != active) {
                self.events.push(RippleEvent::WorkspaceChanged {
                    space_id: space.get(),
                    workspace_id: protocol_workspace_id(active),
                    workspace_name: name.clone(),
                    display_id: display_id.clone(),
                });
            }
            if before.as_ref().is_none_or(|(_, seen)| *seen != windows) {
                self.events.push(RippleEvent::WindowsChanged {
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
            if let Some(id) = focus
                && let Some(space) = self.windows.get(&id).map(|m| m.space)
                && let Some(ws) = self.store.workspace_for_window(id)
            {
                self.events.push(RippleEvent::FocusedWindowChanged {
                    window_id: id.into(),
                    workspace_id: protocol_workspace_id(ws),
                    workspace_index: query::workspace_position(&self.engine, space, ws)
                        .and_then(|idx| u64::try_from(idx).ok()),
                    workspace_name: self.engine.workspaces()[ws].name.clone(),
                    space_id: space.get(),
                    display_id: self.display_on(space).map(|d| d.device.clone()),
                });
            }
        }
    }
}

/// Computes the [`BorderStyle`] for a window given `settings`, focus state, and OS accent color.
#[must_use]
pub fn border_style(
    settings: &BorderSettings,
    focused: bool,
    accent: Option<(u8, u8, u8)>,
) -> BorderStyle {
    if !settings.enabled {
        return BorderStyle::Default;
    }
    if !focused && !settings.inactive {
        return BorderStyle::Hidden;
    }
    let color = if focused {
        settings.active_color.as_str()
    } else {
        settings.inactive_color.as_str()
    };
    if color == SYSTEM_COLOR {
        return match accent {
            Some((r, g, b)) if focused => BorderStyle::Color(r, g, b),
            Some(_) | None => BorderStyle::Default,
        };
    }
    match parse_hex_rgba(color) {
        Some([_, _, _, 0]) => BorderStyle::Hidden,
        Some([r, g, b, _]) => BorderStyle::Color(r, g, b),
        None => BorderStyle::Default,
    }
}
