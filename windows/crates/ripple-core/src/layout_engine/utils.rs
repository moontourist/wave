use crate::geometry::Rect;

pub(crate) fn compute_tiling_area(screen: Rect, gaps: &crate::common::config::GapSettings) -> Rect {
    use crate::geometry::{Point, Size};

    if gaps.outer.top == 0.0
        && gaps.outer.left == 0.0
        && gaps.outer.bottom == 0.0
        && gaps.outer.right == 0.0
    {
        screen
    } else {
        Rect {
            origin: Point {
                x: screen.origin.x + gaps.outer.left,
                y: screen.origin.y + gaps.outer.top,
            },
            size: Size {
                width: (screen.size.width - gaps.outer.left - gaps.outer.right).max(0.0),
                height: (screen.size.height - gaps.outer.top - gaps.outer.bottom).max(0.0),
            },
        }
        .round()
    }
}
