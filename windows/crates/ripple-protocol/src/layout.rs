use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Which way a row of windows runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// Side by side, left to right.
    #[default]
    Horizontal,
    /// Stacked, top to bottom.
    Vertical,
}

/// A direction on the screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Toward the left edge.
    Left,
    /// Toward the right edge.
    Right,
    /// Toward the top edge.
    Up,
    /// Toward the bottom edge.
    Down,
}

/// Directional distance in screen coordinates, where Y increases downward.
pub trait DirectionalDistance {
    /// How far `target` is from `self` going in `direction`, or `None` when it's the other way.
    fn distance_in_direction(self, target: Self, direction: Direction) -> Option<f64>;
}

impl DirectionalDistance for (f64, f64) {
    fn distance_in_direction(self, target: Self, direction: Direction) -> Option<f64> {
        let distance = match direction {
            Direction::Left => self.0 - target.0,
            Direction::Right => target.0 - self.0,
            Direction::Up => self.1 - target.1,
            Direction::Down => target.1 - self.1,
        };
        (distance >= 0.0).then_some(distance)
    }
}

impl Direction {
    /// Horizontal for left and right, vertical for up and down.
    pub fn orientation(self) -> Orientation {
        match self {
            Self::Left | Self::Right => Orientation::Horizontal,
            Self::Up | Self::Down => Orientation::Vertical,
        }
    }

    /// The direction pointing the other way.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }

    /// The position after `index` when moving this way through `len` items in a row, wrapping
    /// at the ends. Up and down go back to the first item; an empty row gives 0.
    pub fn step(self, index: usize, len: usize) -> usize {
        let Some(position) = index.checked_rem(len) else {
            return 0;
        };
        match self {
            Self::Left => position.checked_sub(1).unwrap_or(len - 1),
            Self::Right => (position + 1) % len,
            Self::Up | Self::Down => 0,
        }
    }
}

impl FromStr for Direction {
    type Err = ParseDirectionError;

    /// Parses the lowercase names used on the wire: `left`, `right`, `up`, `down`.
    ///
    /// # Errors
    ///
    /// Returns [`ParseDirectionError`] holding the input when it is not one of those names.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "up" => Ok(Self::Up),
            "down" => Ok(Self::Down),
            _ => Err(ParseDirectionError(value.to_owned())),
        }
    }
}

/// A string that names no [`Direction`]; holds the rejected input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseDirectionError(pub String);

impl fmt::Display for ParseDirectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid direction `{}`, expected left, right, up or down",
            self.0
        )
    }
}

impl std::error::Error for ParseDirectionError {}

/// Which way a resize grows or shrinks a window.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResizeOrientation {
    /// Its width.
    #[default]
    Horizontal,
    /// Its height.
    Vertical,
    /// Whichever side its container lets it change.
    Smart,
}

/// How a container arranges its children.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    /// Side by side.
    #[default]
    Horizontal,
    /// One above another.
    Vertical,
    /// Overlapping, each offset sideways so every one shows.
    HorizontalStack,
    /// Overlapping, each offset downward so every one shows.
    VerticalStack,
}

impl LayoutKind {
    /// The side-by-side or one-above-another kind for `orientation`.
    pub const fn from(orientation: Orientation) -> Self {
        match orientation {
            Orientation::Horizontal => Self::Horizontal,
            Orientation::Vertical => Self::Vertical,
        }
    }

    /// The stacked kind for `orientation`.
    pub const fn stack_with_offset(orientation: Orientation) -> Self {
        match orientation {
            Orientation::Horizontal => Self::HorizontalStack,
            Orientation::Vertical => Self::VerticalStack,
        }
    }

    /// Whether its children overlap.
    pub const fn is_stacked(self) -> bool {
        matches!(self, Self::HorizontalStack | Self::VerticalStack)
    }

    /// Which way its children run.
    pub const fn orientation(self) -> Orientation {
        match self {
            Self::Horizontal | Self::HorizontalStack => Orientation::Horizontal,
            Self::Vertical | Self::VerticalStack => Orientation::Vertical,
        }
    }

    /// Whether it groups windows into one tile: the stacked kinds.
    pub const fn is_group(self) -> bool { self.is_stacked() }
}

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
/// The layout a workspace uses.
pub enum LayoutMode {
    #[default]
    /// Arrange windows in adjustable rows and columns.
    Traditional,
    /// Split available space as windows are added.
    #[setting(label = "BSP")]
    Bsp,
    /// Overlap windows while keeping each one visible.
    Stack,
    /// Keep primary windows large with the rest beside them.
    MasterStack,
    /// Arrange windows in a horizontally scrolling strip.
    Scrolling,
    /// Move and resize windows without automatic tiling.
    Floating,
}

impl fmt::Display for LayoutMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Traditional => "traditional",
            Self::Bsp => "bsp",
            Self::Stack => "stack",
            Self::MasterStack => "master_stack",
            Self::Scrolling => "scrolling",
            Self::Floating => "floating",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cyclic_navigation_handles_large_indices() {
        assert_eq!(Direction::Left.step(usize::MAX, 0), 0);
        assert_eq!(Direction::Left.step(usize::MAX, usize::MAX), usize::MAX - 1);
        assert_eq!(Direction::Right.step(usize::MAX, usize::MAX), 1);
    }

    #[test]
    fn direction_parses_wire_names_and_rejects_others() {
        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            let name = serde_json::to_value(direction).unwrap();
            let name = name.as_str().unwrap();
            assert_eq!(name.parse::<Direction>(), Ok(direction), "input {name:?}");
        }
        assert_eq!(
            "north".parse::<Direction>(),
            Err(ParseDirectionError("north".to_owned()))
        );
    }
}
