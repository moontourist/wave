//! Points, sizes and rectangles on the desktop.
//!
//! Coordinates are the platform's desktop coordinates as `f64`: the origin is the top-left corner
//! of the primary display and `y` grows downward. The types keep the field names and rules of the
//! Core Graphics types wave used, so ported code reads the same.

use serde::{Deserialize, Serialize};

/// How far apart two coordinates can be and still count as the same place.
const SAME_TOLERANCE: f64 = 0.1;

/// A position on the desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Distance from the left edge of the primary display.
    pub x: f64,
    /// Distance from the top edge of the primary display.
    pub y: f64,
}

/// A width and a height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    /// The extent along `x`.
    pub width: f64,
    /// The extent along `y`.
    pub height: f64,
}

/// A rectangle: its top-left corner and its size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    /// The top-left corner.
    pub origin: Point,
    /// The width and height.
    pub size: Size,
}

/// Whether `a` and `b` differ by less than `tolerance`.
pub fn is_within(a: f64, b: f64, tolerance: f64) -> bool { (a - b).abs() < tolerance }

impl Point {
    /// The origin of the desktop.
    pub const ZERO: Self = Self::new(0., 0.);

    /// A point at `x`, `y`.
    pub const fn new(x: f64, y: f64) -> Self { Self { x, y } }

    /// The point with each coordinate rounded to the nearest whole number.
    #[must_use]
    pub fn round(self) -> Self { Self::new(self.x.round(), self.y.round()) }

    /// Whether each coordinate is within `tolerance` of `other`'s.
    pub fn is_within(self, tolerance: f64, other: Self) -> bool {
        is_within(self.x, other.x, tolerance) && is_within(self.y, other.y, tolerance)
    }

    /// Whether `other` is the same place, allowing for rounding.
    pub fn same_as(self, other: Self) -> bool { self.is_within(SAME_TOLERANCE, other) }
}

impl Size {
    /// No width and no height.
    pub const ZERO: Self = Self::new(0., 0.);

    /// A size of `width` by `height`.
    pub const fn new(width: f64, height: f64) -> Self { Self { width, height } }

    /// The size with each side rounded to the nearest whole number.
    #[must_use]
    pub fn round(self) -> Self { Self::new(self.width.round(), self.height.round()) }

    /// Whether each side is within `tolerance` of `other`'s.
    pub fn is_within(self, tolerance: f64, other: Self) -> bool {
        is_within(self.width, other.width, tolerance)
            && is_within(self.height, other.height, tolerance)
    }

    /// Whether `other` is the same size, allowing for rounding.
    pub fn same_as(self, other: Self) -> bool { self.is_within(SAME_TOLERANCE, other) }
}

impl Rect {
    /// An empty rectangle at the origin.
    pub const ZERO: Self = Self::new(Point::ZERO, Size::ZERO);

    /// A rectangle with its top-left corner at `origin`.
    pub const fn new(origin: Point, size: Size) -> Self { Self { origin, size } }

    /// The top-left corner.
    pub fn min(self) -> Point { self.origin }

    /// The center.
    pub fn mid(self) -> Point {
        Point::new(
            self.origin.x + self.size.width * 0.5,
            self.origin.y + self.size.height * 0.5,
        )
    }

    /// The bottom-right corner.
    pub fn max(self) -> Point {
        Point::new(self.origin.x + self.size.width, self.origin.y + self.size.height)
    }

    /// Whether the rectangle covers no area. A negative or NaN side counts as empty.
    pub fn is_empty(self) -> bool { !(self.size.width > 0. && self.size.height > 0.) }

    /// The rectangle with its corners rounded to whole numbers. Rounding the corners rather than
    /// the size keeps neighbors that share an edge sharing it after rounding.
    #[must_use]
    pub fn round(self) -> Self {
        let min = self.min().round();
        let max = self.max().round();
        Self::new(min, Size::new(max.x - min.x, max.y - min.y))
    }

    /// Whether the origin and size are each within `tolerance` of `other`'s.
    pub fn is_within(self, tolerance: f64, other: Self) -> bool {
        self.origin.is_within(tolerance, other.origin) && self.size.is_within(tolerance, other.size)
    }

    /// Whether `other` is the same rectangle, allowing for rounding.
    pub fn same_as(self, other: Self) -> bool { self.is_within(SAME_TOLERANCE, other) }

    /// The area both rectangles cover. Rectangles that don't overlap give an empty rectangle,
    /// placed where they would meet.
    #[must_use]
    pub fn intersection(self, other: Self) -> Self {
        let min_x = self.min().x.max(other.min().x);
        let max_x = self.max().x.min(other.max().x);
        let min_y = self.min().y.max(other.min().y);
        let max_y = self.max().y.min(other.max().y);
        Self::new(
            Point::new(min_x, min_y),
            Size::new((max_x - min_x).max(0.), (max_y - min_y).max(0.)),
        )
    }

    /// Whether `point` is inside the rectangle or on its edge.
    pub fn contains(self, point: Point) -> bool {
        (self.min().x..=self.max().x).contains(&point.x)
            && (self.min().y..=self.max().y).contains(&point.y)
    }

    /// Whether `other` lies wholly inside the rectangle, edges included.
    pub fn contains_rect(self, other: Self) -> bool {
        self.min().x <= other.min().x
            && self.min().y <= other.min().y
            && self.max().x >= other.max().x
            && self.max().y >= other.max().y
    }

    /// Width times height.
    pub fn area(self) -> f64 { self.size.width * self.size.height }
}

/// Places a floating window's `frame` on the display `target`, keeping its title bar reachable.
///
/// The frame shrinks to fit the display, but never below `minimum`, the smallest size its app
/// allows. Coming from the display `source`, it keeps its relative position; with no usable
/// source, it's centered. Either way it's then pushed inside `target`, favoring the top-left
/// corner when it's larger than the display.
pub fn frame_on_display(
    mut frame: Rect,
    source: Option<Rect>,
    target: Rect,
    minimum: Size,
) -> Rect {
    frame.size.width = frame.size.width.min(target.size.width).max(minimum.width);
    frame.size.height = frame.size.height.min(target.size.height).max(minimum.height);
    if let Some(source) = source.filter(|s| s.size.width > 0. && s.size.height > 0.) {
        frame.origin.x = target.origin.x
            + (frame.origin.x - source.origin.x) * target.size.width / source.size.width;
        frame.origin.y = target.origin.y
            + (frame.origin.y - source.origin.y) * target.size.height / source.size.height;
    } else {
        frame.origin.x = target.mid().x - frame.size.width / 2.;
        frame.origin.y = target.mid().y - frame.size.height / 2.;
    }
    frame.origin.x = frame.origin.x.clamp(
        target.origin.x,
        (target.max().x - frame.size.width).max(target.origin.x),
    );
    frame.origin.y = frame.origin.y.clamp(
        target.origin.y,
        (target.max().y - frame.size.height).max(target.origin.y),
    );
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect { Rect::new(Point::new(x, y), Size::new(w, h)) }

    #[test]
    fn corners_and_center() {
        let r = rect(10., 20., 100., 50.);
        assert_eq!(r.min(), Point::new(10., 20.));
        assert_eq!(r.mid(), Point::new(60., 45.));
        assert_eq!(r.max(), Point::new(110., 70.));
        assert!((r.area() - 5000.).abs() < f64::EPSILON);
    }

    #[test]
    fn empty_means_no_positive_area() {
        assert!(Rect::ZERO.is_empty());
        assert!(rect(0., 0., 10., 0.).is_empty());
        assert!(rect(0., 0., -10., 10.).is_empty());
        assert!(rect(0., 0., f64::NAN, 10.).is_empty());
        assert!(!rect(-5., -5., 1., 1.).is_empty());
    }

    #[test]
    fn round_keeps_shared_edges() {
        let left = rect(0.4, 0., 99.7, 10.);
        let right = rect(100.1, 0., 50., 10.);
        assert_eq!(left.round().max().x, right.round().min().x);
        assert_eq!(rect(0.6, 0.4, 10.2, 10.2).round(), rect(1., 0., 10., 11.));
        assert_eq!(Point::new(1.5, -1.5).round(), Point::new(2., -2.));
        assert_eq!(Size::new(2.4, 2.6).round(), Size::new(2., 3.));
    }

    #[test]
    fn same_as_allows_rounding() {
        assert!(rect(0., 0., 100., 100.).same_as(rect(0.05, 0., 100., 99.95)));
        assert!(!rect(0., 0., 100., 100.).same_as(rect(0.2, 0., 100., 100.)));
        assert!(Point::new(1., 1.).is_within(1.5, Point::new(2., 2.)));
        assert!(!Size::new(1., 1.).is_within(0.5, Size::new(1., 2.)));
        assert!(is_within(1., 1.05, 0.1));
    }

    #[test]
    fn intersection_of_overlapping_and_apart() {
        let a = rect(0., 0., 100., 100.);
        assert_eq!(
            a.intersection(rect(50., 25., 100., 50.)),
            rect(50., 25., 50., 50.)
        );
        let apart = a.intersection(rect(200., 200., 10., 10.));
        assert!(apart.is_empty());
        assert_eq!(apart.origin, Point::new(200., 200.));
    }

    #[test]
    fn contains_includes_edges() {
        let r = rect(0., 0., 10., 10.);
        assert!(r.contains(Point::new(0., 0.)));
        assert!(r.contains(Point::new(10., 10.)));
        assert!(!r.contains(Point::new(10.01, 5.)));
        assert!(r.contains_rect(r));
        assert!(r.contains_rect(rect(2., 2., 3., 3.)));
        assert!(!r.contains_rect(rect(8., 8., 3., 3.)));
    }

    #[test]
    fn serializes_like_wave() {
        let json = serde_json::to_string(&rect(1., 2., 3., 4.)).unwrap();
        assert_eq!(
            json,
            r#"{"origin":{"x":1.0,"y":2.0},"size":{"width":3.0,"height":4.0}}"#
        );
        let back: Rect = serde_json::from_str(&json).unwrap();
        assert_eq!(back, rect(1., 2., 3., 4.));
    }

    #[test]
    fn floating_frame_centers_without_a_source() {
        let target = rect(0., 0., 1000., 800.);
        let placed = frame_on_display(rect(5000., 5000., 400., 300.), None, target, Size::ZERO);
        assert_eq!(placed, rect(300., 250., 400., 300.));
    }

    #[test]
    fn floating_frame_keeps_its_relative_place() {
        let source = rect(0., 0., 1000., 1000.);
        let target = rect(1000., 0., 2000., 500.);
        let placed =
            frame_on_display(rect(100., 100., 200., 200.), Some(source), target, Size::ZERO);
        assert_eq!(placed, rect(1200., 50., 200., 200.));
    }

    #[test]
    fn floating_frame_shrinks_to_fit_but_not_below_its_minimum() {
        let target = rect(0., 0., 800., 600.);
        let shrunk = frame_on_display(rect(0., 0., 2000., 2000.), None, target, Size::ZERO);
        assert_eq!(shrunk, target);
        let stubborn =
            frame_on_display(rect(0., 0., 2000., 2000.), None, target, Size::new(1000., 700.));
        assert_eq!(stubborn, rect(0., 0., 1000., 700.));
    }

    #[test]
    fn floating_frame_ignores_an_empty_source() {
        let target = rect(0., 0., 1000., 800.);
        let placed =
            frame_on_display(rect(10., 10., 400., 300.), Some(Rect::ZERO), target, Size::ZERO);
        assert_eq!(placed, rect(300., 250., 400., 300.));
    }
}
