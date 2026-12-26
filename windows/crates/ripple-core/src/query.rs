//! Answers to what programs ask ripple over its pipe: which workspaces a display has, with which
//! windows, and what a workspace's layout looks like. The platform fills in what only it knows,
//! such as a window's title and frame.

use ripple_protocol as protocol;

use crate::common::collections::HashMap;
use crate::common::config::{GapSettings, StackLineReserve};
use crate::display::SpaceId;
use crate::geometry::Rect;
use crate::layout_engine::LayoutEngine;
use crate::model::server::protocol_rect;
use crate::model::virtual_workspace::WorkspaceTarget;
use crate::model::window_store::WindowStore;
use crate::window::WindowId;

/// The smallest rectangle holding both.
fn union(a: protocol::Rect, b: protocol::Rect) -> protocol::Rect {
    let x = a.origin.x.min(b.origin.x);
    let y = a.origin.y.min(b.origin.y);
    let right = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
    let bottom = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
    protocol::Rect {
        origin: protocol::Point { x, y },
        size: protocol::Size {
            width: right - x,
            height: bottom - y,
        },
    }
}

/// Gives each window in the tree its frame, and each container the frame around its children.
fn attach_frames(
    node: &mut protocol::ContainerTreeNode,
    frames: &HashMap<WindowId, protocol::Rect>,
) -> Option<protocol::Rect> {
    if let Some(window) = node.window_id {
        node.frame = *frames.get(&WindowId::try_new(window.pid, window.idx)?)?;
        return Some(node.frame);
    }
    node.frame = node
        .children
        .iter_mut()
        .filter_map(|child| attach_frames(child, frames))
        .reduce(union)?;
    Some(node.frame)
}

/// A container with one container in it gives it all its room.
fn share_single_child(node: &mut protocol::ContainerTreeNode) {
    if let [child] = node.children.as_mut_slice()
        && child.window_id.is_none()
    {
        child.frame = node.frame;
    }
    node.children.iter_mut().for_each(share_single_child);
}

/// Each window's column and row, for layouts made of columns.
fn positions(
    tree: &protocol::ContainerTreeNode,
) -> HashMap<WindowId, protocol::WindowLayoutPosition> {
    tree.children
        .iter()
        .enumerate()
        .filter(|(_, column)| column.role.as_deref() == Some("column"))
        .flat_map(|(column, node)| {
            node.children.iter().enumerate().filter_map(move |(row, node)| {
                let window = node.window_id?;
                Some((
                    WindowId::try_new(window.pid, window.idx)?,
                    protocol::WindowLayoutPosition { column, row },
                ))
            })
        })
        .collect()
}

/// The workspace at `index` on `space`, or the active one.
fn target(engine: &LayoutEngine, space: SpaceId, index: Option<usize>) -> Option<WorkspaceTarget> {
    let store = engine.workspaces();
    let id = match index {
        Some(index) => store
            .workspace_ids(space)
            .into_iter()
            .find(|&id| store.workspace_index(space, id) == Some(index))?,
        None => store.active_workspace(space)?,
    };
    Some(WorkspaceTarget { id, space })
}

/// The workspaces of `space`, in order, with their windows: tiled ones by column and row, then
/// floating ones. `window` describes a window, or `None` for one the platform no longer has.
/// `focused` is the focused window, if any.
pub fn workspaces(
    engine: &LayoutEngine,
    store: &WindowStore,
    space: SpaceId,
    display_id: Option<&str>,
    focused: Option<WindowId>,
    window: impl Fn(WindowId) -> Option<protocol::WindowData>,
) -> Vec<protocol::WorkspaceData> {
    let workspaces = engine.workspaces();
    let active = workspaces.active_workspace(space);
    workspaces
        .workspace_ids(space)
        .into_iter()
        .enumerate()
        .map(|(position, id)| {
            let index = workspaces.workspace_index(space, id).unwrap_or(position);
            let places = engine
                .query_workspace_layout(WorkspaceTarget { id, space })
                .map_or_else(HashMap::default, |layout| positions(&layout.container_tree));
            let mut windows: Vec<protocol::WindowData> = store
                .workspace_windows(id)
                .into_iter()
                .filter_map(|wid| {
                    let mut data = window(wid)?;
                    data.is_floating = engine.is_window_floating(wid);
                    data.is_focused = focused == Some(wid);
                    data.layout_position = places.get(&wid).copied();
                    Some(data)
                })
                .collect();
            windows.sort_by_key(|data| {
                data.layout_position
                    .map_or((1, usize::MAX, usize::MAX), |place| (0, place.column, place.row))
            });
            let is_active = active == Some(id);
            protocol::WorkspaceData {
                id: format!("{id:?}"),
                index,
                name: workspaces[id].name.clone(),
                layout_mode: workspaces[id].layout_mode().to_string(),
                is_active,
                display_id: display_id.map(str::to_owned),
                is_focused: is_active && windows.iter().any(|data| data.is_focused),
                window_count: windows.len(),
                windows,
            }
        })
        .collect()
}

/// Display-local workspace metadata for launchers. This skips window enumeration, geometry
/// queries and tree construction. Keep command indices even when the scope has gaps.
pub fn workspace_layouts(
    engine: &LayoutEngine,
    space: SpaceId,
    index: Option<usize>,
) -> Vec<protocol::WorkspaceLayoutData> {
    let store = engine.workspaces();
    let active = store.active_workspace(space);
    store
        .workspaces_on(space)
        .enumerate()
        .filter_map(|(position, id)| {
            let ordinal = store.workspace_index(space, id).unwrap_or(position);
            if index.is_some_and(|wanted| wanted != ordinal) {
                return None;
            }
            let workspace = store.workspaces.get(id)?;
            Some(protocol::WorkspaceLayoutData {
                id: format!("{id:?}"),
                index: ordinal,
                name: workspace.name.clone(),
                layout_mode: workspace.layout_mode().to_string(),
                is_active: active == Some(id),
            })
        })
        .collect()
}

/// Where a workspace sits among `space`'s, counting from 0, as workspace commands count.
#[must_use]
pub fn workspace_position(
    engine: &LayoutEngine,
    space: SpaceId,
    workspace: crate::model::VirtualWorkspaceId,
) -> Option<usize> {
    engine.workspaces().workspace_index(space, workspace)
}

/// Where a workspace's layout is drawn: its display's frame and gaps.
#[derive(Debug, Clone, Copy)]
pub struct Canvas<'a> {
    /// The display's usable area.
    pub frame: Rect,
    /// The display's gaps.
    pub gaps: &'a GapSettings,
    /// Room kept for stack lines.
    pub stack_line: StackLineReserve,
}

/// The layout of the workspace at `index` on `space`, or of the active one: its mode, its tiled
/// and floating windows, and its tree of containers with each one's frame on `canvas`.
pub fn layout_state(
    engine: &LayoutEngine,
    store: &WindowStore,
    space: SpaceId,
    index: Option<usize>,
    canvas: Canvas<'_>,
    focused: Option<WindowId>,
) -> Option<protocol::LayoutStateData> {
    let target = target(engine, space, index)?;
    let mut snapshot = engine.query_workspace_layout(target)?;
    let frames: HashMap<WindowId, protocol::Rect> = engine
        .calculate_workspace_layout(
            space,
            snapshot.workspace_id,
            canvas.frame,
            canvas.gaps,
            canvas.stack_line,
        )
        .into_iter()
        .map(|(window, frame)| (window, protocol_rect(frame)))
        .collect();
    let _ = attach_frames(&mut snapshot.container_tree, &frames);
    snapshot.container_tree.frame = protocol_rect(
        crate::layout_engine::utils::compute_tiling_area(canvas.frame, canvas.gaps),
    );
    share_single_child(&mut snapshot.container_tree);
    let windows = store.workspace_windows(snapshot.workspace_id);
    let (floating, tiled): (Vec<WindowId>, Vec<WindowId>) =
        windows.iter().partition(|&&window| engine.is_window_floating(window));
    Some(protocol::LayoutStateData {
        space_id: space.get(),
        workspace_id: snapshot.workspace_index,
        is_active_workspace: snapshot.is_active,
        mode: snapshot.mode.to_string(),
        floating_windows: floating.into_iter().map(Into::into).collect(),
        tiled_windows: tiled.into_iter().map(Into::into).collect(),
        focused_window: focused.filter(|window| windows.contains(window)).map(Into::into),
        selected_window: snapshot.selected_window.map(Into::into),
        container_tree: snapshot.container_tree,
    })
}
