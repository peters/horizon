//! Pure, stateless target-size planning and hysteresis rules for [`super::image_cache`].
//!
//! Given the set of visible image embeds and a GPU texture byte budget, computes a
//! deterministic, quantized target decode size for each visible image so that:
//! - Every image is sized from its actual drawn physical pixel size (never upscaled
//!   beyond intrinsic dimensions and clamped to [`MAX_IMAGE_TARGET_SIDE`]).
//! - When the visible set's combined texture memory exceeds the budget, all visible
//!   targets scale down together by one discrete common factor from [`BUDGET_SCALE_STEPS`]
//!   until the sum fits the budget (reaching a fixed point instead of evicting visible
//!   textures in a loop).
//! - Small zoom, scroll, or 1 px resize changes stay on the same quantized rung or
//!   within [`REDECODE_HYSTERESIS_RATIO`], avoiding per-frame re-decodes.

use std::time::Duration;

/// Maximum number of probe or decode requests submitted in a single frame.
pub const MAX_DECODE_REQUESTS_PER_FRAME: usize = 4;

/// Maximum number of decodes permitted for one image within [`REDECODE_WINDOW`].
pub const MAX_REDECODES_PER_IMAGE_PER_WINDOW: u32 = 3;

/// Time window over which [`MAX_REDECODES_PER_IMAGE_PER_WINDOW`] is enforced.
pub const REDECODE_WINDOW: Duration = Duration::from_secs(2);

/// Minimum target side length (pixels) used when shrinking visible images to fit budget.
pub const MIN_IMAGE_TARGET_SIDE: u32 = 32;

/// Maximum target side length (pixels) requested for any single conversation image.
pub const MAX_IMAGE_TARGET_SIDE: u32 = 4096;

/// Discrete quantized side-length ladder (pixels) so small zoom or resize changes
/// do not trigger a new decode every frame.
pub const TARGET_SIDE_STEPS: &[u32] = &[
    32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536, 2048, 3072, 4096,
];

/// Discrete common scale factors applied to all visible image targets when their
/// combined texture memory exceeds the cache byte budget.
pub const BUDGET_SCALE_STEPS: &[f64] = &[1.0, 0.75, 0.5, 0.375, 0.25, 0.1875, 0.125, 0.09375, 0.0625, 0.03125];

/// Hysteresis ratio: when within budget, an already-uploaded visible image is
/// re-decoded only when the wanted side differs from the held side by more than
/// this factor.
pub const REDECODE_HYSTERESIS_RATIO: f32 = 1.35;

/// Input demand for one visible image embed with known intrinsic dimensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleImageDemand {
    pub intrinsic_size: [u32; 2],
    pub drawn_physical_max_side: u32,
}

/// Planned target decode side and conservative texture byte estimate for one image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlannedImageTarget {
    pub target_max_side: u32,
    pub estimated_bytes: usize,
}

/// Conservative RGBA8 GPU texture byte estimate for decoding `intrinsic` with `max_side`.
///
/// Uses ceiling rounding on the scaled dimensions so the estimate is always greater
/// than or equal to the actual RGBA8 byte count returned by `horizon_core::picture::decode_preview`.
#[must_use]
pub fn estimated_texture_bytes(intrinsic: [u32; 2], max_side: u32) -> usize {
    let [w, h] = intrinsic;
    if w == 0 || h == 0 || max_side == 0 {
        return 0;
    }
    let max_dim = w.max(h);
    let (dw, dh) = if max_dim <= max_side {
        (w as usize, h as usize)
    } else {
        let scale = f64::from(max_side) / f64::from(max_dim);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let scaled_w = ((f64::from(w) * scale).ceil() as usize).clamp(1, max_side as usize);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let scaled_h = ((f64::from(h) * scale).ceil() as usize).clamp(1, max_side as usize);
        (scaled_w, scaled_h)
    };
    dw.saturating_mul(dh).saturating_mul(4)
}

/// Quantize `desired` upward onto [`TARGET_SIDE_STEPS`], clamped to `intrinsic_max`
/// and `max_side_cap` (at most [`MAX_IMAGE_TARGET_SIDE`]).
#[must_use]
pub fn quantize_target_side_up(desired: u32, intrinsic_max: u32, max_side_cap: u32) -> u32 {
    if intrinsic_max == 0 {
        return 0;
    }
    let cap = intrinsic_max.min(max_side_cap.min(MAX_IMAGE_TARGET_SIDE));
    if cap <= MIN_IMAGE_TARGET_SIDE {
        return cap;
    }
    let clamped = desired.clamp(MIN_IMAGE_TARGET_SIDE, cap);
    let stepped = TARGET_SIDE_STEPS
        .iter()
        .copied()
        .find(|&step| step >= clamped)
        .unwrap_or(cap);
    stepped.min(cap)
}

/// Quantize `scaled` downward onto [`TARGET_SIDE_STEPS`], clamped to `intrinsic_max`
/// and `max_side_cap`, and at least [`MIN_IMAGE_TARGET_SIDE`] (unless the image itself is smaller).
#[must_use]
pub fn quantize_target_side_down(scaled: u32, intrinsic_max: u32, max_side_cap: u32) -> u32 {
    if intrinsic_max == 0 {
        return 0;
    }
    let cap = intrinsic_max.min(max_side_cap.min(MAX_IMAGE_TARGET_SIDE));
    if cap <= MIN_IMAGE_TARGET_SIDE {
        return cap;
    }
    let stepped = TARGET_SIDE_STEPS
        .iter()
        .rev()
        .copied()
        .find(|&step| step <= scaled)
        .unwrap_or(MIN_IMAGE_TARGET_SIDE);
    stepped.min(cap)
}

/// Compute deterministic target decode sizes for all visible images so their
/// combined texture memory fits within `budget_bytes` whenever possible and no
/// texture exceeds `max_side_cap`.
#[must_use]
pub fn plan_visible_targets(
    demands: &[VisibleImageDemand],
    budget_bytes: usize,
    max_side_cap: u32,
) -> Vec<PlannedImageTarget> {
    if demands.is_empty() {
        return Vec::new();
    }
    let side_cap = max_side_cap.clamp(MIN_IMAGE_TARGET_SIDE, MAX_IMAGE_TARGET_SIDE);

    let base_sides: Vec<u32> = demands
        .iter()
        .map(|d| {
            let intrinsic_max = d.intrinsic_size[0].max(d.intrinsic_size[1]);
            quantize_target_side_up(d.drawn_physical_max_side, intrinsic_max, side_cap)
        })
        .collect();

    let mut plan = Vec::with_capacity(demands.len());
    for &scale in BUDGET_SCALE_STEPS {
        plan.clear();
        let mut total_bytes = 0usize;
        for (demand, &base_side) in demands.iter().zip(&base_sides) {
            let intrinsic_max = demand.intrinsic_size[0].max(demand.intrinsic_size[1]);
            let side = if scale >= 1.0 {
                base_side
            } else {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let scaled = (f64::from(base_side) * scale).floor() as u32;
                quantize_target_side_down(scaled, intrinsic_max, side_cap)
            };
            let est = estimated_texture_bytes(demand.intrinsic_size, side);
            total_bytes = total_bytes.saturating_add(est);
            plan.push(PlannedImageTarget {
                target_max_side: side,
                estimated_bytes: est,
            });
        }
        if total_bytes <= budget_bytes {
            return plan;
        }
    }

    // Even the smallest common scale step exceeded the budget; clamp every visible
    // target to `MIN_IMAGE_TARGET_SIDE` (or intrinsic size if smaller). The upload
    // layer will keep excess images as placeholders without evicting visible ones.
    plan.clear();
    for demand in demands {
        let intrinsic_max = demand.intrinsic_size[0].max(demand.intrinsic_size[1]);
        let side = intrinsic_max.min(MIN_IMAGE_TARGET_SIDE);
        plan.push(PlannedImageTarget {
            target_max_side: side,
            estimated_bytes: estimated_texture_bytes(demand.intrinsic_size, side),
        });
    }
    plan
}

/// Decide whether an already-uploaded visible image holding `held_side` should
/// be re-decoded to `wanted_side`.
///
/// Under `budget_pressure`, shrinking (`wanted_side < held_side`) is always allowed
/// so over-budget visible textures release memory for waiting peers, while growing
/// is suppressed. Outside budget pressure, re-decoding requires the ratio between
/// `wanted_side` and `held_side` to exceed [`REDECODE_HYSTERESIS_RATIO`].
#[must_use]
pub fn should_redecode_for_target(held_side: u32, wanted_side: u32, intrinsic_max: u32, budget_pressure: bool) -> bool {
    if wanted_side == 0 || held_side == 0 || held_side == wanted_side {
        return false;
    }
    if wanted_side < held_side {
        if budget_pressure {
            return true;
        }
        #[allow(clippy::cast_precision_loss)]
        {
            (held_side as f32) > (wanted_side as f32) * REDECODE_HYSTERESIS_RATIO
        }
    } else {
        if budget_pressure || held_side >= intrinsic_max.min(MAX_IMAGE_TARGET_SIDE) {
            return false;
        }
        #[allow(clippy::cast_precision_loss)]
        {
            (wanted_side as f32) > (held_side as f32) * REDECODE_HYSTERESIS_RATIO
        }
    }
}
