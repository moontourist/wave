use serde::{Deserialize, Serialize};

use crate::layout_engine::LayoutId;
use crate::model::tree::{NodeId, NodeMap};

#[derive(Debug, Copy, Clone)]
pub(crate) enum TreeEvent {
    AddedToForest(NodeId),
    AddedToParent(NodeId),
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "handled in Selection::handle_event for layout cloning"
        )
    )]
    Copied {
        src: NodeId,
        dest: NodeId,
        dest_layout: LayoutId,
    },
    RemovingFromParent(NodeId),
    RemovedFromForest(NodeId),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Selection {
    nodes: slotmap::SecondaryMap<NodeId, SelectionInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SelectionInfo {
    selected_child: NodeId,
    stop_here: bool,
}

impl Selection {
    pub(crate) fn current_selection(&self, root: NodeId) -> NodeId {
        let mut node = root;
        while let Some(info) = self.nodes.get(node) {
            if info.stop_here {
                break;
            }
            node = info.selected_child;
        }
        node
    }

    pub(crate) fn last_selection(&self, _map: &NodeMap, node: NodeId) -> Option<NodeId> {
        self.nodes.get(node).map(|info| info.selected_child)
    }

    pub(crate) fn local_selection(&self, map: &NodeMap, node: NodeId) -> Option<NodeId> {
        let result = self.nodes.get(node);
        if let Some(result) = result {
            debug_assert_eq!(result.selected_child.parent(map), Some(node));
        }
        result.filter(|info| !info.stop_here).map(|info| info.selected_child)
    }

    pub(crate) fn select_locally(&mut self, map: &NodeMap, node: NodeId) -> bool {
        if let Some(parent) = node.parent(map) {
            self.nodes
                .insert(parent, SelectionInfo {
                    selected_child: node,
                    stop_here: false,
                })
                .is_none_or(|info| info.selected_child != node)
        } else {
            false
        }
    }

    pub(crate) fn select(&mut self, map: &NodeMap, selection: NodeId) {
        if let Some(info) = self.nodes.get_mut(selection) {
            info.stop_here = true;
        }
        let mut node = selection;
        while let Some(parent) = node.parent(map) {
            self.nodes.insert(parent, SelectionInfo {
                selected_child: node,
                stop_here: false,
            });
            node = parent;
        }
    }

    pub(crate) fn handle_event(&mut self, map: &NodeMap, event: TreeEvent) {
        use TreeEvent::{
            AddedToForest, AddedToParent, Copied, RemovedFromForest, RemovingFromParent,
        };
        match event {
            AddedToForest(_node) => {}
            AddedToParent(_node) => {}
            Copied { src, dest, .. } => {
                let Some(&SelectionInfo {
                    selected_child: selected,
                    stop_here,
                }) = self.nodes.get(src)
                else {
                    return;
                };
                let Some(selected_child) = std::iter::zip(src.children(map), dest.children(map))
                    .filter(|(src_child, _)| *src_child == selected)
                    .map(|(_, dest_child)| dest_child)
                    .next()
                else {
                    tracing::error!(
                        ?src,
                        ?dest,
                        "copied tree has a different shape, or the source selection is missing"
                    );
                    return;
                };
                self.nodes.insert(dest, SelectionInfo { selected_child, stop_here });
            }
            RemovingFromParent(node) => {
                let Some(parent) = node.parent(map) else {
                    return;
                };
                if self.nodes.get(parent).map(|n| n.selected_child) == Some(node) {
                    if let Some(new_selection) = node.next_sibling(map).or(node.prev_sibling(map))
                        && let Some(info) = self.nodes.get_mut(parent)
                    {
                        info.selected_child = new_selection;
                    } else {
                        self.nodes.remove(parent);
                    }
                }
            }
            RemovedFromForest(node) => {
                self.nodes.remove(node);
            }
        }
    }
}
