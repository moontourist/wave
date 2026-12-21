//! The overview: a display's workspaces side by side, with live pictures of their windows, to
//! pick one with the arrow keys or a click and go there.

use std::time::{Duration, Instant};

use ripple_core::common::config::AnimationEasing;
use ripple_core::display::SpaceId;
use ripple_core::geometry::{Point, Rect};
use ripple_core::layout_engine::LayoutCommand;
use ripple_core::motion::ease;
use ripple_core::overview::{self, Hit, Scope, Selection, WorkspaceTile};
use ripple_core::query::Canvas;
use ripple_core::window::{NativeId, WindowId};
use ripple_protocol::WorkspaceSelector;
use ripple_win32::overview::{Input, OverviewWindow, Panel, Picture, Shot};
use ripple_win32::window;

use super::Manager;

/// Whether the overview is zooming open or zooming closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomKind {
    /// Zooming out from the active workspace into the overview panels.
    Opening,
    /// Zooming back into the chosen workspace (or the one showing on dismiss).
    Closing(Option<Selection>),
}

/// Active zoom animation for the overview.
#[derive(Clone, Copy, Debug)]
struct Zoom {
    kind: ZoomKind,
    /// Index of the tile that starts/ends filling the display.
    focus_tile: usize,
    /// Progress at `started` (`0.0` = full screen, `1.0` = resting overview).
    from: f64,
    /// Target progress (`1.0` when opening, `0.0` when closing).
    to: f64,
    started: Instant,
    duration: Duration,
    easing: AnimationEasing,
}

impl Zoom {
    /// Current zoom progress (`0.0..=1.0`) and whether the zoom has finished.
    fn at(&self, now: Instant) -> (f64, bool) {
        if self.duration.is_zero() {
            return (self.to, true);
        }
        let elapsed = now.saturating_duration_since(self.started).as_secs_f64();
        let total = self.duration.as_secs_f64();
        let raw = (elapsed / total).clamp(0.0, 1.0);
        let curved = ease(self.easing, raw);
        let progress = self.from + (self.to - self.from) * curved;
        (progress.clamp(0.0, 1.0), raw >= 1.0)
    }
}

/// What the left button went down on in the overview.
#[derive(Clone, Copy, Debug)]
enum Pressed {
    /// The background.
    Nothing,
    /// A window or a workspace.
    On(Hit),
}

/// The open overview.
#[derive(Debug)]
pub(super) struct Session {
    window: OverviewWindow,
    space: SpaceId,
    area: Rect,
    scope: Scope,
    tiles: Vec<WorkspaceTile>,
    titles: ripple_core::common::collections::HashMap<NativeId, String>,
    selection: Selection,
    /// What the left button went down on, while it's down.
    pressed: Option<Pressed>,
    /// The window that had focus when it opened, which gets it back if it closes going nowhere.
    before: Option<NativeId>,
    /// Active zoom in or out, if animating.
    zoom: Option<Zoom>,
    /// When `activate_on_hotkey_release` is on and a modifier was held on open, releasing all
    /// modifiers activates the current selection.
    await_release: bool,
}

/// A point on the screen, in pixels.
fn at(x: i32, y: i32) -> Point { Point::new(f64::from(x), f64::from(y)) }

/// A workspace's name as the overview writes it: its number, then its name if it has its own.
fn label(tile: &WorkspaceTile) -> String {
    let number = tile.index + 1;
    if tile.name.is_empty() || tile.name == number.to_string() {
        number.to_string()
    } else {
        format!("{number}  {}", tile.name.to_lowercase())
    }
}

impl Manager {
    /// Opens the overview of the active display, or closes it if it's open.
    pub(super) fn toggle_overview(&mut self, scope: Scope) {
        if self.overview.is_some() {
            self.dismiss_overview();
            return;
        }
        if !self.config.settings.ui.mission_control.enabled {
            tracing::info!(
                "the overview is off; [settings.ui.mission_control] enabled = true turns it on"
            );
            return;
        }
        let Some(space) = self.active_space() else {
            return;
        };
        let Some(area) = self.display_on(space).map(|display| display.work_area) else {
            return;
        };
        let before = window::foreground();
        let tiles = self.overview_tiles(space, scope);
        let focused = before.and_then(|native| self.by_native.get(&native).copied());
        let selection = overview::first_selection(&tiles, focused);
        let Some(window) = OverviewWindow::open(area) else {
            tracing::warn!("couldn't open the overview");
            return;
        };
        let zoom = self.zoom_duration().map(|duration| Zoom {
            kind: ZoomKind::Opening,
            focus_tile: selection.tile,
            from: 0.0,
            to: 1.0,
            started: Instant::now(),
            duration,
            easing: self.config.settings.animation_easing,
        });
        let await_release = self.config.settings.ui.mission_control.activate_on_hotkey_release
            && ripple_win32::hyper::any_modifier_held();
        let animating = zoom.is_some();
        self.overview = Some(Session {
            window,
            space,
            area,
            scope,
            tiles,
            titles: ripple_core::common::collections::HashMap::default(),
            selection,
            pressed: None,
            before,
            zoom,
            await_release,
        });
        if (animating || await_release)
            && !self.run_clock(Duration::from_secs_f64(1.0 / self.motion_fps()))
            && let Some(session) = &mut self.overview
        {
            session.zoom = None;
        }
        self.hide_stack_bars();
        self.draw_overview();
    }

    /// How long the overview zooms, or `None` when motion is off.
    fn zoom_duration(&self) -> Option<Duration> {
        let settings = &self.config.settings;
        if !settings.animate || settings.animation_duration <= 0.0 || self.dry_run {
            return None;
        }
        let duration =
            Duration::try_from_secs_f64(settings.ui.mission_control.fade_duration_ms / 1000.)
                .ok()?;
        (!duration.is_zero()).then_some(duration)
    }

    /// Closes the overview, if it's open, giving focus back to the window that had it.
    pub(super) fn dismiss_overview(&mut self) {
        if self.begin_close_zoom(None) {
            return;
        }
        self.finish_dismiss();
    }

    /// Starts zooming closed toward `chosen` (or the active workspace when `None`). Returns `true`
    /// if the close animation started and closing should wait for it.
    fn begin_close_zoom(&mut self, chosen: Option<Selection>) -> bool {
        let Some(duration) = self.zoom_duration() else {
            return false;
        };
        let easing = self.config.settings.animation_easing;
        let now = Instant::now();
        let Some(session) = &mut self.overview else {
            return false;
        };
        if matches!(session.zoom, Some(Zoom { kind: ZoomKind::Closing(_), .. })) {
            return true;
        }
        let from = session.zoom.map_or(1.0, |zoom| zoom.at(now).0);
        let focus_tile = chosen
            .map(|selection| selection.tile)
            .or_else(|| session.tiles.iter().position(|tile| tile.active))
            .unwrap_or(session.selection.tile);
        session.zoom = Some(Zoom {
            kind: ZoomKind::Closing(chosen),
            focus_tile,
            from,
            to: 0.0,
            started: now,
            duration,
            easing,
        });
        if !self.run_clock(Duration::from_secs_f64(1.0 / self.motion_fps())) {
            if let Some(session) = &mut self.overview {
                session.zoom = None;
            }
            return false;
        }
        self.draw_overview();
        true
    }

    /// Advances the overview's zoom animation by one frame and checks for hotkey release when
    /// `activate_on_hotkey_release` is active. Returns whether the clock should keep running.
    pub(super) fn step_overview(&mut self) -> bool {
        let released = self
            .overview
            .as_ref()
            .filter(|session| session.await_release)
            .filter(|_| !ripple_win32::hyper::any_modifier_held())
            .map(|session| session.selection);
        if let Some(selection) = released {
            if let Some(session) = &mut self.overview {
                session.await_release = false;
            }
            self.choose(selection);
            return self.overview.as_ref().is_some_and(|session| session.zoom.is_some());
        }
        let now = Instant::now();
        let state = self
            .overview
            .as_ref()
            .and_then(|session| session.zoom)
            .map(|zoom| (zoom.kind, zoom.at(now).1));
        let Some((kind, done)) = state else {
            return self.overview.as_ref().is_some_and(|session| session.await_release);
        };
        if !done {
            self.draw_overview();
            return true;
        }
        match kind {
            ZoomKind::Opening => {
                if let Some(session) = &mut self.overview {
                    session.zoom = None;
                }
                self.draw_overview();
            }
            ZoomKind::Closing(Some(selection)) => self.finish_choose(selection),
            ZoomKind::Closing(None) => self.finish_dismiss(),
        }
        self.overview.as_ref().is_some_and(|session| session.await_release)
    }

    /// Closes the overview window immediately and returns focus to the window that had it.
    fn finish_dismiss(&mut self) {
        let Some(session) = self.overview.take() else {
            return;
        };
        drop(session.window);
        if let Some(before) = session.before {
            self.focus_native(before);
        }
        self.update_stack_bars();
    }

    /// Acts on what the overview heard.
    pub(super) fn overview_input(&mut self, input: Input) {
        let Some(session) = &mut self.overview else {
            return;
        };
        match input {
            Input::Step(step) => {
                session.selection = overview::step(&session.tiles, session.selection, step);
                self.draw_overview();
            }
            Input::Choose => {
                let selection = session.selection;
                self.choose(selection);
            }
            Input::Press(x, y) => {
                session.pressed = Some(
                    overview::hit(&session.tiles, at(x, y)).map_or(Pressed::Nothing, Pressed::On),
                );
            }
            Input::Drag(x, y) => {
                // A window dragged lights up the workspace it would go to.
                if let Some(Pressed::On(Hit::Window(..))) = session.pressed
                    && let Some(hit) = overview::hit(&session.tiles, at(x, y))
                {
                    session.selection = Selection { tile: hit.tile(), window: None };
                    self.draw_overview();
                }
            }
            Input::Release(x, y) => {
                let released = overview::hit(&session.tiles, at(x, y));
                let pressed = match session.pressed.take() {
                    Some(Pressed::On(hit)) => Some(hit),
                    Some(Pressed::Nothing) | None => None,
                };
                match (pressed, released) {
                    (Some(Hit::Window(from, window)), Some(to)) if to.tile() != from => {
                        self.move_to_workspace(window, to.tile());
                    }
                    (Some(pressed), Some(_)) => self.choose(pressed.into()),
                    (None, _) | (Some(_), None) => self.dismiss_overview(),
                }
            }
            Input::Dismiss => self.dismiss_overview(),
            // Something else took focus; it keeps it.
            Input::Lost => self.overview = None,
            Input::ModifiersReleased => {
                if session.await_release {
                    session.await_release = false;
                    let selection = session.selection;
                    self.choose(selection);
                }
            }
        }
    }

    /// Redraws the open overview after windows came, went or moved, keeping the selection
    /// where it can.
    pub(super) fn refresh_overview(&mut self) {
        let Some((space, scope)) =
            self.overview.as_ref().map(|session| (session.space, session.scope))
        else {
            return;
        };
        let tiles = self.overview_tiles(space, scope);
        if let Some(session) = &mut self.overview {
            let last = tiles.len().saturating_sub(1);
            let tile = session.selection.tile.min(last);
            let window = session.selection.window.filter(|window| {
                tiles
                    .get(tile)
                    .is_some_and(|tile| tile.windows.iter().any(|(id, _)| id == window))
            });
            session.selection = Selection { tile, window };
            session.tiles = tiles;
            session.titles.clear();
        }
        self.draw_overview();
    }

    /// Moves `window` to the workspace whose tile is at `tile`, keeping the overview open with
    /// that workspace selected.
    fn move_to_workspace(&mut self, window: WindowId, tile: usize) {
        let index = self
            .overview
            .as_ref()
            .and_then(|session| session.tiles.get(tile))
            .map(|tile| tile.index);
        let Some(index) = index else {
            return;
        };
        let Some(space) = self.overview.as_ref().map(|session| session.space) else {
            return;
        };
        self.layout_on(space, LayoutCommand::MoveWindowToWorkspace {
            workspace: WorkspaceSelector::Index(index),
            follow: false,
            window_id: Some(window.idx.get()),
        });
        if let Some(session) = &mut self.overview {
            session.selection = Selection { tile, window: Some(window) };
        }
        self.refresh_overview();
    }

    /// Closes the overview and goes to `selection`: its workspace, and its window if one.
    fn choose(&mut self, selection: Selection) {
        if self.begin_close_zoom(Some(selection)) {
            return;
        }
        self.finish_choose(selection);
    }

    /// Completes choosing `selection` once any close zoom has finished.
    fn finish_choose(&mut self, selection: Selection) {
        let Some(session) = self.overview.take() else {
            return;
        };
        drop(session.window);
        let Some(tile) = session.tiles.get(selection.tile) else {
            return;
        };
        if !tile.active {
            self.layout_on(session.space, LayoutCommand::SwitchToWorkspace(tile.index));
        }
        let chosen = selection
            .window
            .and_then(|id| self.windows.get(&id))
            .map(|managed| managed.native);
        match chosen {
            Some(native) => self.focus_native(native),
            None if tile.active => {
                if let Some(before) = session.before {
                    self.focus_native(before);
                }
            }
            None => {}
        }
    }

    /// Gives `native` focus, or in a dry run, says it would.
    fn focus_native(&self, native: NativeId) {
        if self.by_native.get(&native).is_some_and(|&id| !self.visible(id)) {
            return;
        }
        if self.dry_run {
            tracing::info!(?native, "would focus");
        } else {
            window::focus(native);
        }
    }

    /// The overview's workspaces on `space`, laid out on its display.
    fn overview_tiles(&self, space: SpaceId, scope: Scope) -> Vec<WorkspaceTile> {
        let Some(display) = self.display_on(space) else {
            return Vec::new();
        };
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
        overview::workspace_tiles(
            &self.engine,
            &self.store,
            space,
            canvas,
            scope,
            self.config.settings.ui.mission_control.show_empty_workspaces,
            |id| self.windows.get(&id).and_then(|managed| window::frame(managed.native)),
        )
    }

    pub(super) fn refresh_title(&mut self, native: NativeId) {
        if let Some(session) = &mut self.overview
            && session.titles.remove(&native).is_some()
        {
            self.draw_overview();
        }
    }

    /// Draws the open overview as it stands.
    fn draw_overview(&mut self) {
        let Some(session) = &self.overview else {
            return;
        };
        let scale = self.display_on(session.space).map_or(1.0, |display| display.scale);
        let displayed = match session.zoom {
            Some(zoom) => {
                let (progress, _) = zoom.at(Instant::now());
                overview::zoom_tiles(&session.tiles, session.area, zoom.focus_tile, progress)
            }
            None => session.tiles.clone(),
        };
        let Some(session) = &mut self.overview else { return };
        let panels = displayed
            .iter()
            .map(|tile| Panel {
                frame: tile.frame,
                label: label(tile),
                active: tile.active,
                shots: tile
                    .windows
                    .iter()
                    .filter_map(|&(id, frame)| {
                        let native = self.windows.get(&id)?.native;
                        Some(Shot {
                            frame,
                            source: native,
                            title: session
                                .titles
                                .entry(native)
                                .or_insert_with(|| window::title_of(native).unwrap_or_default())
                                .clone(),
                        })
                    })
                    .collect(),
            })
            .collect();
        let selected = if session.zoom.is_some() {
            None
        } else {
            displayed.get(session.selection.tile).map(|tile| {
                session
                    .selection
                    .window
                    .and_then(|chosen| tile.windows.iter().find(|(id, _)| *id == chosen))
                    .map_or(tile.frame, |&(_, frame)| frame)
            })
        };
        let picture = Picture {
            panels,
            selected,
            previews: self.config.settings.ui.mission_control.window_previews,
            scale,
        };
        session.window.draw(picture);
    }
}

#[cfg(test)]
mod tests {
    use ripple_core::geometry::{Point, Rect, Size};

    use super::*;

    fn tile(index: usize, name: &str) -> WorkspaceTile {
        WorkspaceTile {
            index,
            name: name.to_owned(),
            active: false,
            frame: Rect::new(Point::new(0.0, 0.0), Size::new(1.0, 1.0)),
            windows: Vec::new(),
        }
    }

    #[test]
    fn workspaces_are_numbered_and_named_once() {
        assert_eq!(label(&tile(0, "1")), "1");
        assert_eq!(label(&tile(2, "")), "3");
        assert_eq!(label(&tile(1, "Code")), "2  code");
    }

    #[test]
    fn zoom_tracks_open_and_close_progress_and_completes() {
        let started = Instant::now();
        let open = Zoom {
            kind: ZoomKind::Opening,
            focus_tile: 0,
            from: 0.0,
            to: 1.0,
            started,
            duration: Duration::from_millis(200),
            easing: AnimationEasing::Linear,
        };
        assert_eq!(open.at(started), (0.0, false));
        assert_eq!(open.at(started + Duration::from_millis(100)), (0.5, false));
        assert_eq!(open.at(started + Duration::from_millis(200)), (1.0, true));

        let close = Zoom {
            kind: ZoomKind::Closing(None),
            focus_tile: 0,
            from: 0.5,
            to: 0.0,
            started,
            duration: Duration::from_millis(200),
            easing: AnimationEasing::Linear,
        };
        assert_eq!(close.at(started + Duration::from_millis(100)), (0.25, false));
        assert_eq!(close.at(started + Duration::from_millis(200)), (0.0, true));
    }
}
