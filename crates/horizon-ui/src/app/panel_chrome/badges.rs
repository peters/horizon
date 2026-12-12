//! Plain monospace history readout for the panel head tools cluster.

use egui::{Align2, FontId, Painter, Rect, pos2};

use crate::theme;

use super::super::util::format_compact_count;

pub(super) const HISTORY_FONT_SIZE: f32 = 10.5;

/// Formats the compact history count `"{history_size}/{scrollback_limit}"`.
pub(super) fn format_history_text(history_size: usize, scrollback_limit: usize) -> String {
    format!(
        "{}/{}",
        format_compact_count(history_size),
        format_compact_count(scrollback_limit)
    )
}

/// Paints plain monospace `HISTORY_FONT_SIZE * boost` `FG_DIM` history text inside `rect` (no capsule, no track).
#[profiling::function]
pub(super) fn paint_history_text(painter: &Painter, rect: Rect, text: &str, boost: f32) {
    painter.text(
        pos2(rect.min.x, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::monospace(HISTORY_FONT_SIZE * boost),
        theme::FG_DIM(),
    );
}
