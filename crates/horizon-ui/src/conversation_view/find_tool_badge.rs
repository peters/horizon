//! Closed tool-run match badge cache, layout, and painting for Conversation find.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Color32, CornerRadius, FontId, Galley, Painter, Rect, Ui, Vec2, pos2, vec2};
use horizon_conversation::BlockId;
use horizon_core::{FindCounts, FindRole};

use crate::theme::{self, ResolvedTheme};

use super::find::{FindPaint, find_current_fill_color, find_current_text_color, find_match_wash_color};

const BADGE_GALLEY_CACHE_CAP: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct BadgeGalleyKey {
    count: u16,
    is_current: bool,
    zoom_bits: u32,
    theme: ResolvedTheme,
    ppp_bits: u32,
}

/// Cached badge text strings (rebuilt only when worker counts change) and
/// shaped badge galleys for closed tool-run rows.
#[derive(Default)]
pub struct ToolBadgeCache {
    entries: HashMap<BlockId, (u16, String)>,
    galleys: HashMap<BadgeGalleyKey, Arc<Galley>>,
}

impl ToolBadgeCache {
    /// Clear all cached badge texts and galleys.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.galleys.clear();
    }

    /// Clear shaped galleys only (e.g. after a font atlas reset or text size change).
    pub fn clear_galleys(&mut self) {
        self.galleys.clear();
    }

    /// Rebuild cached badge text strings from fresh worker counts.
    pub fn sync_counts(&mut self, counts: Option<&FindCounts>) {
        self.entries.clear();
        let Some(counts) = counts else {
            return;
        };
        let tool_idx = FindRole::Tool.index();
        for hit in &counts.blocks {
            let count = hit.by_role[tool_idx];
            if count > 0 {
                self.entries
                    .insert(hit.block_id, (count, format_tool_badge_text(count)));
            }
        }
    }

    /// Worker tool match count for `block_id`, if positive.
    #[must_use]
    pub fn count_for(&self, block_id: BlockId) -> Option<u16> {
        self.entries.get(&block_id).map(|(count, _)| *count)
    }

    fn badge_galley_for_block(
        &mut self,
        ui: &Ui,
        block_id: BlockId,
        is_current: bool,
        zoom: f32,
        resolved_theme: ResolvedTheme,
        text_color: Color32,
    ) -> Option<(u16, Arc<Galley>)> {
        let &(count, ref label) = self.entries.get(&block_id)?;
        let key = BadgeGalleyKey {
            count,
            is_current,
            zoom_bits: zoom.to_bits(),
            theme: resolved_theme,
            ppp_bits: ui.ctx().pixels_per_point().to_bits(),
        };
        if let Some(cached) = self.galleys.get(&key) {
            return Some((count, Arc::clone(cached)));
        }
        if self.galleys.len() >= BADGE_GALLEY_CACHE_CAP {
            self.galleys.clear();
        }
        let galley = ui
            .painter()
            .layout_no_wrap(label.clone(), FontId::monospace(11.0 * zoom), text_color);
        self.galleys.insert(key, Arc::clone(&galley));
        Some((count, galley))
    }
}

/// Format the closed tool-run match badge label (`"1 match"` or `"N matches"`).
#[must_use]
pub fn format_tool_badge_text(count: u16) -> String {
    if count == 1 {
        "1 match".to_owned()
    } else {
        format!("{count} matches")
    }
}

/// Measured closed tool-run badge ready to paint inside the summary row.
pub(super) struct ClosedToolBadge {
    pub(super) galley: Arc<Galley>,
    pub(super) size: Vec2,
    pub(super) fill: Color32,
    pub(super) text_color: Color32,
}

/// Measure the closed tool-run match badge for `block_id` if find is active,
/// the scope includes `Tools`, and worker counts report at least one match.
pub(super) fn measure_closed_tool_badge(
    ui: &Ui,
    block_id: BlockId,
    zoom: f32,
    resolved_theme: ResolvedTheme,
    find: Option<&mut FindPaint<'_>>,
) -> Option<ClosedToolBadge> {
    let find = find?;
    if !find.scope.matches_role(FindRole::Tool) {
        return None;
    }
    let is_current = find.current.is_some_and(|target| target.block_id == block_id);
    let (fill, text_color) = if is_current {
        (find_current_fill_color(), find_current_text_color())
    } else {
        (find_match_wash_color(), theme::FG())
    };
    let (count, galley) =
        find.tool_badges
            .badge_galley_for_block(ui, block_id, is_current, zoom, resolved_theme, text_color)?;
    #[cfg(not(test))]
    let _ = count;
    let pad_x = 8.0 * zoom;
    let pad_y = 2.0 * zoom;
    let size = vec2(galley.size().x + pad_x * 2.0, galley.size().y + pad_y * 2.0);
    #[cfg(test)]
    find.painted_tool_badges.push((block_id, count, is_current));
    Some(ClosedToolBadge {
        galley,
        size,
        fill,
        text_color,
    })
}

/// Paint a closed tool-run match badge pill centered vertically at `center_y`
/// with its right edge at `right_x`.
pub(super) fn paint_closed_tool_badge(painter: &Painter, right_x: f32, center_y: f32, badge: &ClosedToolBadge) {
    let rect = Rect::from_min_size(pos2(right_x - badge.size.x, center_y - badge.size.y * 0.5), badge.size);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped half pill height in [0.0, 255.0] fits u8"
    )]
    let radius = (rect.height() * 0.5).round().clamp(0.0, 255.0) as u8;
    painter.rect_filled(rect, CornerRadius::same(radius), badge.fill);
    let text_pos = pos2(
        rect.center().x - badge.galley.size().x * 0.5,
        rect.center().y - badge.galley.size().y * 0.5,
    );
    painter.galley(text_pos, Arc::clone(&badge.galley), badge.text_color);
}
