use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Axis along which a layout divides its children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// Children sit side by side.
    #[default]
    Horizontal,
    /// Children sit above one another.
    Vertical,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Directional distance in screen coordinates, where Y increases downward.
pub trait DirectionalDistance {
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
    pub fn orientation(self) -> Orientation {
        match self {
            Self::Left | Self::Right => Orientation::Horizontal,
            Self::Up | Self::Down => Orientation::Vertical,
        }
    }

    pub const fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }

    /// Steps cyclically through a row. Empty rows and vertical moves return zero.
    #[must_use]
    pub fn step(self, index: usize, len: usize) -> usize {
        let Some(index) = index.checked_rem(len) else { return 0 };
        match self {
            Self::Left if index == 0 => len - 1,
            Self::Left => index - 1,
            Self::Right => (index + 1) % len,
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResizeOrientation {
    #[default]
    Horizontal,
    Vertical,
    Smart,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    #[default]
    Horizontal,
    Vertical,
    HorizontalStack,
    VerticalStack,
}

impl LayoutKind {
    pub const fn from(orientation: Orientation) -> Self {
        match orientation {
            Orientation::Horizontal => Self::Horizontal,
            Orientation::Vertical => Self::Vertical,
        }
    }

    pub const fn stack_with_offset(orientation: Orientation) -> Self {
        match orientation {
            Orientation::Horizontal => Self::HorizontalStack,
            Orientation::Vertical => Self::VerticalStack,
        }
    }

    pub const fn is_stacked(self) -> bool {
        matches!(self, Self::HorizontalStack | Self::VerticalStack)
    }

    pub const fn orientation(self) -> Orientation {
        match self {
            Self::Horizontal | Self::HorizontalStack => Orientation::Horizontal,
            Self::Vertical | Self::VerticalStack => Orientation::Vertical,
        }
    }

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
    wave_config_derive::ConfigEnum,
)]
#[serde(rename_all = "snake_case")]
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
    fn cyclic_navigation_handles_empty_and_extreme_indices() {
        for direction in [Direction::Left, Direction::Right] {
            assert_eq!(direction.step(4, 0), 0, "{direction:?}");
            assert_eq!(direction.step(usize::MAX, 1), 0, "{direction:?}");
        }
        assert_eq!(Direction::Left.step(0, 4), 3);
        assert_eq!(Direction::Right.step(3, 4), 0);
        assert_eq!(Direction::Left.step(usize::MAX, 4), 2);
        assert_eq!(Direction::Right.step(usize::MAX, 4), 0);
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
