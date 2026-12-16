use crate::layout_engine::LayoutKind;

type AxisSummary = (f64, Option<f64>, Option<f64>, bool);
// Both axes are prepared bottom-up; absent nodes do not participate.
pub(super) type ConstraintCache =
    crate::common::collections::HashMap<crate::model::tree::NodeId, [AxisSummary; 2]>;

/// Axis constraints of a node with no size limits: no minimum, no fixed or maximum
/// size, free to grow. The same tuple a window without reported constraints gets.
pub(super) const UNCONSTRAINED: AxisSummary = (0.0, None, None, true);

/// Picks the horizontal or vertical half of a per-axis pair (index 1 is horizontal).
pub(super) fn on_axis<T>(axes: [T; 2], horizontal: bool) -> T {
    let [vertical, horizontal_axis] = axes;
    if horizontal {
        horizontal_axis
    } else {
        vertical
    }
}

// Shared by Traditional containers and BSP splits. A sole child contributes
// exactly its own constraints; gaps and stack decorations belong to projections.
pub(super) fn container_axis_constraints(
    children: impl Iterator<Item = AxisSummary>,
    kind: LayoutKind,
    horizontal: bool,
    gap: f64,
    stack_offset: f64,
    reserve: f64,
) -> AxisSummary {
    let aligned =
        (kind.orientation() == crate::layout_engine::Orientation::Horizontal) == horizontal;
    let stacked = kind.is_stacked();
    let mut count = 0;
    let mut axis = AxisConstraints {
        fixed: Some(0.0),
        max: Some(0.0),
        ..Default::default()
    };
    let mut focused: f64 = 0.0;
    let combine = |a: f64, b: f64| {
        if aligned && !stacked {
            a + b.max(0.0)
        } else {
            a.max(b.max(0.0))
        }
    };
    for (min, fixed, max, grow) in children {
        count += 1;
        axis.min = combine(axis.min, min);
        axis.fixed = axis.fixed.zip(fixed).map(|(a, b)| combine(a, b));
        axis.max = axis.max.zip(max).map(|(a, b)| combine(a, b));
        axis.can_grow |= grow;
        focused = focused.max(fixed.unwrap_or(min));
    }
    if count == 0 {
        return (0.0, None, None, true);
    }
    let extra = if count == 1 {
        0.0
    } else if !aligned {
        reserve
    } else if stacked {
        stack_offset.max(0.0) * (count - 1) as f64 + reserve
    } else {
        gap * (count - 1) as f64
    };
    if count > 1 && stacked && aligned {
        axis.min = focused;
        axis.fixed = None;
    }
    (
        axis.min + extra,
        axis.fixed.map(|v| v + extra),
        axis.max.map(|v| v + extra),
        axis.can_grow,
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AxisConstraints {
    pub min: f64,
    pub fixed: Option<f64>,
    pub max: Option<f64>,
    pub weight: f64,
    pub can_grow: bool,
}

fn sanitize(v: f64) -> f64 { if v.is_finite() { v.max(0.0) } else { 0.0 } }

/// Solve 1D segment lengths for a container axis.
///
/// Rules:
/// - never negative
/// - `min` is a lower bound unless physically infeasible (then minima are scaled down proportionally)
/// - `fixed` values are enforced before distributing remainder
/// - `max` caps growth when positive
/// - growable nodes preserve their final weighted proportions whenever their bounds allow it
/// - zero-weight growable nodes share equally when no positive weights are present
/// - if nothing can grow, remainder becomes blank space
pub(crate) fn solve_axis_lengths(items: &[AxisConstraints], usable: f64) -> Vec<f64> {
    let mut lengths = vec![0.0; items.len()];
    solve(&mut items.to_vec(), usable, &mut lengths);
    lengths
}

/// A binary split fits entirely on the stack, including the solver's scratch space.
pub(super) fn solve_split(mut items: [AxisConstraints; 2], usable: f64) -> [f64; 2] {
    let mut lengths = [0.0; 2];
    solve(&mut items, usable, &mut lengths);
    lengths
}

// Both callers supply one zeroed length per item. Each pass removes clamped
// segments from consideration by clearing their growth flag in the scratch copy.
fn solve(items: &mut [AxisConstraints], usable: f64, lengths: &mut [f64]) {
    let usable = sanitize(usable);
    for item in items.iter_mut() {
        item.min = sanitize(item.min);
        item.max = item.max.map(sanitize).filter(|&v| v > 0.0);
        item.weight = sanitize(item.weight);
        if let Some(fixed) = &mut item.fixed {
            *fixed = sanitize(*fixed).max(item.min);
            if let Some(max) = item.max {
                *fixed = fixed.min(max);
            }
            item.can_grow = false;
        }
    }
    let fixed_sum: f64 = items.iter().filter_map(|item| item.fixed).sum();
    if fixed_sum > usable {
        let scale = usable / fixed_sum;
        for (item, length) in items.iter().zip(lengths) {
            if let Some(fixed) = item.fixed {
                *length = fixed * scale;
            }
        }
        return;
    }

    let min_sum: f64 = items.iter().filter(|i| i.fixed.is_none()).map(|i| i.min).sum();
    let remaining_for_mins = (usable - fixed_sum).max(0.0);
    if min_sum > remaining_for_mins {
        let scale = remaining_for_mins / min_sum;
        for item in items.iter_mut() {
            if item.fixed.is_none() {
                item.min *= scale;
            }
        }
    }

    let mut remaining = usable;
    for (item, length) in items.iter().zip(lengths.iter_mut()) {
        if let Some(fixed) = item.fixed {
            *length = fixed.min(remaining);
            remaining = (remaining - *length).max(0.0);
        }
    }
    for (item, length) in items.iter().zip(lengths.iter_mut()) {
        if item.fixed.is_none() && !item.can_grow {
            *length = item.min.min(remaining);
            remaining = (remaining - *length).max(0.0);
        }
    }

    // Recompute weighted sizes only after every violation in this pass has
    // been clamped. Seeding each segment with its minimum would skew equal splits.
    while remaining > f64::EPSILON {
        let mut total_weight = 0.0;
        let mut count = 0.0;
        for item in items.iter() {
            if item.can_grow {
                total_weight += item.weight;
                count += 1.0;
            }
        }
        if count == 0.0 {
            break;
        }
        let equal = total_weight <= f64::EPSILON;
        let divisor = if equal { count } else { total_weight };
        let mut clamped = false;
        let mut reserved = 0.0;
        for (item, length) in items.iter_mut().zip(lengths.iter_mut()) {
            if !item.can_grow {
                continue;
            }
            let weight = if equal { 1.0 } else { item.weight };
            let proposed = remaining * weight / divisor;
            if proposed + f64::EPSILON < item.min {
                *length = item.min.min(remaining);
            } else if let Some(max) = item.max.map(|max| max.max(item.min))
                && proposed > max + f64::EPSILON
            {
                *length = max.min(remaining);
            } else {
                continue;
            }
            item.can_grow = false;
            clamped = true;
            reserved += *length;
        }
        if !clamped {
            for (item, length) in items.iter().zip(lengths.iter_mut()) {
                if item.can_grow {
                    let weight = if equal { 1.0 } else { item.weight };
                    *length = remaining * weight / divisor;
                }
            }
            remaining = 0.0;
            break;
        }
        remaining = (remaining - reserved).max(0.0);
    }

    if remaining <= f64::EPSILON {
        let drift = usable - lengths.iter().sum::<f64>();
        if drift.abs() > f64::EPSILON
            && let Some(last) = lengths.iter_mut().rfind(|length| **length > 0.0)
        {
            *last = (*last + drift).max(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AxisConstraints, solve_axis_lengths};

    #[test]
    fn a_binding_minimum_can_exhaust_the_entire_split() {
        let child = AxisConstraints {
            can_grow: true,
            weight: 0.5,
            ..Default::default()
        };
        let large = AxisConstraints { min: 100.0, ..child };
        assert_eq!(super::solve_split([large, child], 80.0), [80.0, 0.0]);
        assert_eq!(solve_axis_lengths(&[child, large, child], 80.0), [
            0.0, 80.0, 0.0
        ]);
    }

    #[test]
    fn scales_non_fixed_minima_after_reserving_fixed_segments() {
        let solved = solve_axis_lengths(
            &[
                AxisConstraints {
                    min: 0.0,
                    fixed: Some(600.0),
                    max: None,
                    weight: 1.0,
                    can_grow: false,
                },
                AxisConstraints {
                    min: 300.0,
                    fixed: None,
                    max: None,
                    weight: 1.0,
                    can_grow: true,
                },
                AxisConstraints {
                    min: 300.0,
                    fixed: None,
                    max: None,
                    weight: 1.0,
                    can_grow: true,
                },
            ],
            1000.0,
        );

        assert_eq!(solved.len(), 3);
        assert!((solved[0] - 600.0).abs() < 0.001);
        assert!((solved[1] - 200.0).abs() < 0.001);
        assert!((solved[2] - 200.0).abs() < 0.001);
    }

    #[test]
    fn scales_overcommitted_fixed_segments_symmetrically() {
        let solved = solve_axis_lengths(
            &[
                AxisConstraints {
                    min: 0.0,
                    fixed: Some(900.0),
                    max: None,
                    weight: 1.0,
                    can_grow: false,
                },
                AxisConstraints {
                    min: 0.0,
                    fixed: Some(900.0),
                    max: None,
                    weight: 1.0,
                    can_grow: false,
                },
            ],
            1400.0,
        );

        assert_eq!(solved.len(), 2);
        assert!((solved[0] - 700.0).abs() < 0.001);
        assert!((solved[1] - 700.0).abs() < 0.001);
    }

    #[test]
    fn max_caps_participate_in_growth_distribution() {
        let solved = solve_axis_lengths(
            &[
                AxisConstraints {
                    min: 0.0,
                    fixed: None,
                    max: Some(600.0),
                    weight: 1.0,
                    can_grow: true,
                },
                AxisConstraints {
                    min: 0.0,
                    fixed: None,
                    max: None,
                    weight: 1.0,
                    can_grow: true,
                },
            ],
            1600.0,
        );

        assert_eq!(solved.len(), 2);
        assert!((solved[0] - 600.0).abs() < 0.001);
        assert!((solved[1] - 1000.0).abs() < 0.001);
    }

    #[test]
    fn non_binding_minima_do_not_skew_equal_weight_segments() {
        let solved = solve_axis_lengths(
            &[
                AxisConstraints {
                    min: 0.0,
                    fixed: None,
                    max: None,
                    weight: 1.0,
                    can_grow: true,
                },
                AxisConstraints {
                    min: 400.0,
                    fixed: None,
                    max: None,
                    weight: 1.0,
                    can_grow: true,
                },
            ],
            1200.0,
        );

        assert_eq!(solved.len(), 2);
        assert!((solved[0] - 600.0).abs() < 0.001);
        assert!((solved[1] - 600.0).abs() < 0.001);
    }
}
