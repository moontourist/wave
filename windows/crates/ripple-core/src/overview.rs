//! The overview's geometry: every workspace of a display shrunk into a column of tiles, with
//! its windows where its layout puts them, and what's under the pointer.

use crate::common::collections::HashMap;
use crate::display::SpaceId;
use crate::geometry::{Point, Rect, Size};
use crate::layout_engine::LayoutEngine;
use crate::model::window_store::WindowStore;
use crate::query::Canvas;
use crate::window::WindowId;

/// How small the overview shows a workspace at most, as a share of the display, as in wave.
pub const ZOOM: f64 = 0.34;

/// How large the overview of just the active workspace shows it.
pub const CURRENT_ZOOM: f64 = 0.8;

/// Which workspaces the overview shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every workspace on the display.
    All,
    /// Only the one showing, larger.
    Current,
}

impl Scope {
    /// How large it shows a workspace at most, as a share of the display.
    #[must_use]
    pub const fn zoom(self) -> f64 {
        match self {
            Self::All => ZOOM,
            Self::Current => CURRENT_ZOOM,
        }
    }
}

/// The room between tiles, and above each for its name, as a share of the display's height.
const SPACING: f64 = 0.05;

/// One workspace in the overview.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceTile {
    /// Its position among the display's workspaces, counting from 0.
    pub index: usize,
    /// Its name.
    pub name: String,
    /// Whether it's the one showing.
    pub active: bool,
    /// Where its tile is drawn.
    pub frame: Rect,
    /// Its windows, where its layout puts them, shrunk into the tile; front first.
    pub windows: Vec<(WindowId, Rect)>,
}

/// The tiles for `count` workspaces on a display whose usable area is `screen`: a column down
/// its middle, as large as `zoom` allows while every one fits.
#[must_use]
pub fn tiles(screen: Rect, count: usize, zoom: f64) -> Vec<Rect> {
    let Ok(rows) = u32::try_from(count) else {
        return Vec::new();
    };
    if rows == 0 || screen.size.width <= 0.0 || screen.size.height <= 0.0 {
        return Vec::new();
    }
    let rows = f64::from(rows);
    let spacing = SPACING * screen.size.height;
    let fit = (screen.size.height - spacing * (rows + 1.0)) / (rows * screen.size.height);
    let zoom = zoom.min(fit).max(0.01);
    let size = Size::new(screen.size.width * zoom, screen.size.height * zoom);
    let total = rows * size.height + (rows - 1.0) * spacing;
    let left = screen.origin.x + (screen.size.width - size.width) / 2.0;
    let mut top = screen.origin.y + (screen.size.height - total) / 2.0;
    (0..count)
        .map(|_| {
            let tile = Rect::new(Point::new(left, top), size);
            top += size.height + spacing;
            tile
        })
        .collect()
}

/// Where a window at `frame` on `screen` is drawn in a workspace's `tile`.
#[must_use]
pub fn project(frame: Rect, screen: Rect, tile: Rect) -> Rect {
    let x = tile.size.width / screen.size.width;
    let y = tile.size.height / screen.size.height;
    Rect::new(
        Point::new(
            tile.origin.x + (frame.origin.x - screen.origin.x) * x,
            tile.origin.y + (frame.origin.y - screen.origin.y) * y,
        ),
        Size::new(frame.size.width * x, frame.size.height * y),
    )
}

/// Linearly interpolates between two rectangles at `t` (clamped to `0.0..=1.0`).
#[must_use]
pub fn lerp_rect(from: Rect, to: Rect, t: f64) -> Rect {
    let t = t.clamp(0.0, 1.0);
    Rect::new(
        Point::new(
            from.origin.x + (to.origin.x - from.origin.x) * t,
            from.origin.y + (to.origin.y - from.origin.y) * t,
        ),
        Size::new(
            from.size.width + (to.size.width - from.size.width) * t,
            from.size.height + (to.size.height - from.size.height) * t,
        ),
    )
}

/// Projects `tiles` at zoom progress `progress` (`0.0` = `focus_tile` fills `screen`, `1.0` = the
/// resting overview layout). Every tile and window scales proportionally around `focus_tile`, so
/// opening zooms out from the active workspace and closing zooms back into the chosen one.
#[must_use]
pub fn zoom_tiles(
    tiles: &[WorkspaceTile],
    screen: Rect,
    focus_tile: usize,
    progress: f64,
) -> Vec<WorkspaceTile> {
    let t = progress.clamp(0.0, 1.0);
    if t >= 1.0 {
        return tiles.to_vec();
    }
    let Some(focus) = tiles.get(focus_tile).or_else(|| tiles.first()) else {
        return Vec::new();
    };
    if focus.frame.size.width <= 0.0 || focus.frame.size.height <= 0.0 {
        return tiles.to_vec();
    }
    let scale_x = screen.size.width / focus.frame.size.width;
    let scale_y = screen.size.height / focus.frame.size.height;
    let expand = |rect: Rect| -> Rect {
        Rect::new(
            Point::new(
                screen.origin.x + (rect.origin.x - focus.frame.origin.x) * scale_x,
                screen.origin.y + (rect.origin.y - focus.frame.origin.y) * scale_y,
            ),
            Size::new(rect.size.width * scale_x, rect.size.height * scale_y),
        )
    };
    tiles
        .iter()
        .map(|tile| WorkspaceTile {
            index: tile.index,
            name: tile.name.clone(),
            active: tile.active,
            frame: lerp_rect(expand(tile.frame), tile.frame, t),
            windows: tile
                .windows
                .iter()
                .map(|&(id, frame)| (id, lerp_rect(expand(frame), frame, t)))
                .collect(),
        })
        .collect()
}

/// The overview of `space`'s workspaces on `canvas`, each with its windows where its layout
/// puts them. Floating windows show on the active workspace only, at `frame`, where they are;
/// the others' are parked out of sight. With `show_empty` off, workspaces without windows are
/// left out, unless one is showing.
pub fn workspace_tiles(
    engine: &LayoutEngine,
    store: &WindowStore,
    space: SpaceId,
    canvas: Canvas<'_>,
    scope: Scope,
    show_empty: bool,
    frame: impl Fn(WindowId) -> Option<Rect>,
) -> Vec<WorkspaceTile> {
    let workspaces = engine.workspaces();
    let active = workspaces.active_workspace(space);
    let shown: Vec<_> = workspaces
        .workspace_ids(space)
        .into_iter()
        .enumerate()
        .map(|(position, id)| (workspaces.workspace_index(space, id).unwrap_or(position), id))
        .filter(|&(_, id)| match scope {
            Scope::All => {
                show_empty || active == Some(id) || !store.workspace_windows(id).is_empty()
            }
            Scope::Current => active == Some(id),
        })
        .collect();
    let screen = canvas.frame;
    let places = tiles(screen, shown.len(), scope.zoom());
    shown
        .into_iter()
        .zip(places)
        .map(|((index, id), tile)| {
            let laid: HashMap<WindowId, Rect> = engine
                .calculate_workspace_layout(space, id, screen, canvas.gaps, canvas.stack_line)
                .into_iter()
                .collect();
            let is_active = active == Some(id);
            let (floating, tiled): (Vec<WindowId>, Vec<WindowId>) = store
                .workspace_windows(id)
                .into_iter()
                .partition(|&window| engine.is_window_floating(window));
            let floating = floating
                .into_iter()
                .filter(|_| is_active)
                .filter_map(|window| Some((window, frame(window)?)));
            let tiled = tiled.into_iter().filter_map(|window| Some((window, *laid.get(&window)?)));
            WorkspaceTile {
                index,
                name: workspaces[id].name.clone(),
                active: is_active,
                frame: tile,
                windows: floating
                    .chain(tiled)
                    .map(|(window, frame)| (window, project(frame, screen, tile)))
                    .collect(),
            }
        })
        .collect()
}

/// What's under the pointer in the overview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// A window, and the position of its workspace's tile.
    Window(usize, WindowId),
    /// A workspace's tile, by position, away from its windows.
    Workspace(usize),
}

impl Hit {
    /// The position of the tile it's in.
    #[must_use]
    pub const fn tile(self) -> usize {
        match self {
            Self::Window(tile, _) | Self::Workspace(tile) => tile,
        }
    }
}

/// What's under `point`: the frontmost window there, else the workspace, else nothing.
#[must_use]
pub fn hit(tiles: &[WorkspaceTile], point: Point) -> Option<Hit> {
    let (position, tile) = tiles.iter().enumerate().find(|(_, tile)| tile.frame.contains(point))?;
    Some(
        tile.windows
            .iter()
            .find(|(_, frame)| frame.contains(point))
            .map_or(Hit::Workspace(position), |&(window, _)| {
                Hit::Window(position, window)
            }),
    )
}

/// What's chosen in the overview: a workspace's tile, by position, and maybe one of its windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    /// The position of the tile.
    pub tile: usize,
    /// The window, if one is chosen rather than the whole workspace.
    pub window: Option<WindowId>,
}

impl From<Hit> for Selection {
    fn from(hit: Hit) -> Self {
        match hit {
            Hit::Window(tile, window) => Self { tile, window: Some(window) },
            Hit::Workspace(tile) => Self { tile, window: None },
        }
    }
}

/// A move of the selection, by arrow key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// To the workspace above.
    Up,
    /// To the workspace below.
    Down,
    /// To the window to the left, from left to right then top to bottom, wrapping around.
    Left,
    /// To the window to the right, wrapping around.
    Right,
}

/// What the overview chooses first: the focused window, on the active workspace.
#[must_use]
pub fn first_selection(tiles: &[WorkspaceTile], focused: Option<WindowId>) -> Selection {
    let tile = tiles.iter().position(|tile| tile.active).unwrap_or_default();
    let window = focused.filter(|focused| {
        tiles
            .get(tile)
            .is_some_and(|tile| tile.windows.iter().any(|(window, _)| window == focused))
    });
    Selection { tile, window }
}

/// The selection after `step` from `from`.
#[must_use]
pub fn step(tiles: &[WorkspaceTile], from: Selection, step: Step) -> Selection {
    let last = tiles.len().saturating_sub(1);
    match step {
        Step::Up => Selection {
            tile: from.tile.saturating_sub(1),
            window: None,
        },
        Step::Down => Selection {
            tile: (from.tile + 1).min(last),
            window: None,
        },
        Step::Left | Step::Right => {
            let Some(tile) = tiles.get(from.tile) else {
                return from;
            };
            let mut order: Vec<(WindowId, Rect)> = tile.windows.clone();
            order.sort_by(|a, b| {
                (a.1.origin.x, a.1.origin.y)
                    .partial_cmp(&(b.1.origin.x, b.1.origin.y))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let count = order.len();
            if count == 0 {
                return Selection { tile: from.tile, window: None };
            }
            let at = from.window.and_then(|window| order.iter().position(|(id, _)| *id == window));
            let next = match (step, at) {
                (Step::Right, Some(at)) => (at + 1) % count,
                (Step::Left, Some(at)) => (at + count - 1) % count,
                (Step::Left, None) => count - 1,
                (Step::Right | Step::Up | Step::Down, None) | (Step::Up | Step::Down, Some(_)) => 0,
            };
            Selection {
                tile: from.tile,
                window: order.get(next).map(|(id, _)| *id),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect::new(Point::new(x, y), Size::new(width, height))
    }

    #[test]
    fn workspaces_stack_down_the_middle_and_all_fit() {
        let screen = rect(0.0, 0.0, 2000.0, 1000.0);
        let one = tiles(screen, 1, ZOOM);
        assert_eq!(one[0].size, Size::new(680.0, 340.0), "one fits at the full zoom");
        assert!((one[0].origin.x - 660.0).abs() < 1e-9);
        let four = tiles(screen, 4, ZOOM);
        assert_eq!(four.len(), 4);
        assert!(
            four.windows(2)
                .all(|pair| pair[0].origin.y + pair[0].size.height < pair[1].origin.y)
        );
        let last = four[3];
        assert!(four[0].origin.y >= 0.0 && last.origin.y + last.size.height <= 1000.0);
        assert!(four[0].size.width < 680.0, "four shrink to fit");
        assert_eq!(tiles(screen, 0, ZOOM), Vec::<Rect>::new());
    }

    #[test]
    fn windows_shrink_into_their_workspaces_tile() {
        let screen = rect(0.0, 0.0, 2000.0, 1000.0);
        let tile = rect(500.0, 100.0, 500.0, 250.0);
        let right_half = project(rect(1000.0, 0.0, 1000.0, 1000.0), screen, tile);
        assert_eq!(right_half, rect(750.0, 100.0, 250.0, 250.0));
    }

    #[test]
    fn the_pointer_hits_a_window_before_its_workspace() {
        let window = WindowId::new(1, 1);
        let tiles = vec![
            WorkspaceTile {
                index: 0,
                name: "main".to_owned(),
                active: true,
                frame: rect(0.0, 0.0, 100.0, 50.0),
                windows: vec![(window, rect(0.0, 0.0, 50.0, 50.0))],
            },
            WorkspaceTile {
                index: 1,
                name: "other".to_owned(),
                active: false,
                frame: rect(0.0, 60.0, 100.0, 50.0),
                windows: Vec::new(),
            },
        ];
        assert_eq!(hit(&tiles, Point::new(10.0, 10.0)), Some(Hit::Window(0, window)));
        assert_eq!(hit(&tiles, Point::new(80.0, 10.0)), Some(Hit::Workspace(0)));
        assert_eq!(hit(&tiles, Point::new(50.0, 80.0)), Some(Hit::Workspace(1)));
        assert_eq!(hit(&tiles, Point::new(50.0, 55.0)), None);
    }

    #[test]
    fn arrows_move_between_workspaces_and_around_a_workspaces_windows() {
        let (left, right) = (WindowId::new(1, 1), WindowId::new(1, 2));
        let tiles = vec![
            WorkspaceTile {
                index: 0,
                name: "main".to_owned(),
                active: false,
                frame: rect(0.0, 0.0, 100.0, 50.0),
                windows: vec![
                    (right, rect(50.0, 0.0, 50.0, 50.0)),
                    (left, rect(0.0, 0.0, 50.0, 50.0)),
                ],
            },
            WorkspaceTile {
                index: 3,
                name: "other".to_owned(),
                active: true,
                frame: rect(0.0, 60.0, 100.0, 50.0),
                windows: Vec::new(),
            },
        ];
        let start = first_selection(&tiles, Some(left));
        assert_eq!(
            start,
            Selection { tile: 1, window: None },
            "the focused window isn't on it"
        );
        let up = step(&tiles, start, Step::Up);
        assert_eq!(up, Selection { tile: 0, window: None });
        let first = step(&tiles, up, Step::Right);
        assert_eq!(first.window, Some(left), "windows go left to right");
        assert_eq!(step(&tiles, first, Step::Right).window, Some(right));
        assert_eq!(
            step(&tiles, first, Step::Left).window,
            Some(right),
            "and wrap around"
        );
        assert_eq!(step(&tiles, up, Step::Up), up, "the top stays put");
        assert_eq!(step(&tiles, start, Step::Down), start, "and so does the bottom");
        assert_eq!(
            step(&tiles, start, Step::Right),
            start,
            "an empty workspace has no windows"
        );
    }

    #[test]
    fn zoom_starts_from_the_focused_workspace_filling_the_screen_and_lands_on_the_overview() {
        let screen = rect(0.0, 0.0, 2000.0, 1000.0);
        let places = tiles(screen, 2, ZOOM);
        let window = WindowId::new(1, 1);
        let desktop_window = rect(0.0, 0.0, 1000.0, 1000.0);
        let overview = vec![
            WorkspaceTile {
                index: 0,
                name: "one".to_owned(),
                active: true,
                frame: places[0],
                windows: vec![(window, project(desktop_window, screen, places[0]))],
            },
            WorkspaceTile {
                index: 1,
                name: "two".to_owned(),
                active: false,
                frame: places[1],
                windows: Vec::new(),
            },
        ];

        let at_start = zoom_tiles(&overview, screen, 0, 0.0);
        assert!((at_start[0].frame.origin.x - screen.origin.x).abs() < 1e-6);
        assert!((at_start[0].frame.origin.y - screen.origin.y).abs() < 1e-6);
        assert!((at_start[0].frame.size.width - screen.size.width).abs() < 1e-6);
        assert!((at_start[0].frame.size.height - screen.size.height).abs() < 1e-6);
        assert!((at_start[0].windows[0].1.size.width - desktop_window.size.width).abs() < 1e-6);
        assert!(
            at_start[1].frame.origin.y > screen.size.height,
            "sibling sits below screen"
        );

        let mid = zoom_tiles(&overview, screen, 0, 0.5);
        assert!(mid[0].frame.size.width < screen.size.width);
        assert!(mid[0].frame.size.width > overview[0].frame.size.width);

        let at_end = zoom_tiles(&overview, screen, 0, 1.0);
        assert_eq!(at_end, overview);
    }
}
