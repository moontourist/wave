use serde::{Deserialize, Serialize};

use crate::Direction;

/// Which workspace a command means: by its position or by its name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkspaceSelector {
    /// The workspace at this position, counting from 0.
    Index(usize),
    /// The workspace with this name.
    Name(String),
}

/// How much of a saved layout to restore.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ripple_config_derive::ConfigEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum RestoreScope {
    /// The active workspace only.
    Workspace,
    /// Every workspace on the active display.
    Space,
    /// The current space of every connected display.
    Displays,
}

/// Which saved layout a restore reads.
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
pub enum RestoreSource {
    /// The layout saved for the space that was active when it was saved.
    #[default]
    SavedActiveSpace,
    /// The layout saved for the space that's active now.
    CurrentSpace,
}

/// Which display a command means.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DisplaySelector {
    /// The next display in this direction from the active one.
    Direction(Direction),
    /// The display at this position, counting from 0.
    Index(usize),
    /// The display with this device id.
    Id(String),
}
