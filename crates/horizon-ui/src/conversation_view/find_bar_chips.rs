//! Scope chip measurement and all-or-nothing count-drop layout for the
//! Conversation find bar.

use egui::{FontId, Painter};
use horizon_core::FindCounts;

use crate::theme;

use super::find::FindScope;

/// Planned horizontal layout for the five scope chips in a single frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct ChipRowPlan {
    pub(super) show_counts: bool,
    pub(super) widths: [f32; 5],
    pub(super) total_width: f32,
}

/// Measure one scope chip's width in logical points.
#[must_use]
pub(super) fn measure_scope_chip_width(
    painter: &Painter,
    scope: FindScope,
    count: Option<u32>,
    chip_pad_x: f32,
) -> f32 {
    let label_galley = painter.layout_no_wrap(scope.label().to_owned(), FontId::proportional(12.5), theme::FG());
    let mut w = chip_pad_x * 2.0 + label_galley.size().x;
    if let Some(n) = count {
        let count_galley = painter.layout_no_wrap(n.to_string(), FontId::proportional(10.5), theme::FG_DIM());
        w += 6.0 + count_galley.size().x;
    }
    w.ceil()
}

/// Plan the five scope chips using an all-or-nothing count rule: when `counts`
/// is present and all five chips with their counts fit within `max_chips_width`,
/// every chip shows its count; otherwise all five show labels only.
#[must_use]
pub(super) fn plan_chip_row(
    painter: &Painter,
    counts: Option<&FindCounts>,
    max_chips_width: f32,
    chip_pad_x: f32,
    chip_gap: f32,
) -> ChipRowPlan {
    if let Some(c) = counts {
        let mut with_counts = [0.0_f32; 5];
        let mut total = 0.0_f32;
        for (idx, &scope) in FindScope::ALL.iter().enumerate() {
            let w = measure_scope_chip_width(painter, scope, Some(scope.total_count(c)), chip_pad_x);
            with_counts[idx] = w;
            total += if idx > 0 { w + chip_gap } else { w };
        }
        if total <= max_chips_width {
            return ChipRowPlan {
                show_counts: true,
                widths: with_counts,
                total_width: total,
            };
        }
    }

    let mut labels_only = [0.0_f32; 5];
    let mut total = 0.0_f32;
    for (idx, &scope) in FindScope::ALL.iter().enumerate() {
        let w = measure_scope_chip_width(painter, scope, None, chip_pad_x);
        labels_only[idx] = w;
        total += if idx > 0 { w + chip_gap } else { w };
    }
    ChipRowPlan {
        show_counts: false,
        widths: labels_only,
        total_width: total,
    }
}

/// Compute the combined width of the search well and Previous/Next pair in
/// either narrow (two-row) or wide (one-row) mode.
#[expect(
    clippy::too_many_arguments,
    reason = "pure horizontal budget calculation from find_bar layout constants"
)]
#[must_use]
pub(super) fn compute_well_and_nav_width(
    narrow: bool,
    available_row1: f32,
    min_well_and_nav_w: f32,
    max_well_and_nav_w: f32,
    nav_chips_gap: f32,
    chip_gap: f32,
    chips_total_width: f32,
    older_full_width: Option<f32>,
) -> f32 {
    if narrow {
        return available_row1;
    }
    let base_reserve = nav_chips_gap + chips_total_width;
    let older_w = older_full_width.map_or(0.0, |full_w| chip_gap + 6.0 + full_w);
    let reserve_right = if older_w > 0.0 && available_row1 - base_reserve - older_w >= min_well_and_nav_w {
        base_reserve + older_w
    } else {
        base_reserve
    };
    let preferred = (available_row1 - reserve_right).max(min_well_and_nav_w);
    available_row1.min(preferred).min(max_well_and_nav_w)
}
