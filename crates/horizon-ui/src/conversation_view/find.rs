//! Conversation find highlight cache, galley match painting, and scrollbar marks.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use egui::epaint::{RectShape, TextShape};
use egui::{Color32, CornerRadius, Galley, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use horizon_conversation::BlockId;
use horizon_core::{BlockHits, FindCounts, FindQuery, FindRole, text_matches};

use crate::theme;

use super::find_tool_badge::ToolBadgeCache;

/// Maximum matches counted and highlighted in a single block (matches
/// `horizon_terminal::MAX_MATCHES`).
pub const FIND_MAX_BLOCK_MATCHES: u16 = 200;

/// Maximum cached galley match entries per panel.
const FIND_GALLEY_CACHE_CAP: usize = 512;

/// Role scope filter for the conversation find bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FindScope {
    #[default]
    All,
    Person,
    Agent,
    Code,
    Tools,
}

impl FindScope {
    /// All five scope choices in bar display order.
    pub const ALL: [Self; 5] = [Self::All, Self::Person, Self::Agent, Self::Code, Self::Tools];

    /// Display label for the chip.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Person => "You",
            Self::Agent => "Agent",
            Self::Code => "Code",
            Self::Tools => "Tools",
        }
    }

    /// Whether a match with `role` is included in this scope.
    #[must_use]
    pub const fn matches_role(self, role: FindRole) -> bool {
        match self {
            Self::All => true,
            Self::Person => matches!(role, FindRole::Person),
            Self::Agent => matches!(role, FindRole::Agent),
            Self::Code => matches!(role, FindRole::Code),
            Self::Tools => matches!(role, FindRole::Tool),
        }
    }

    /// Total match count for this scope from worker counts.
    #[must_use]
    pub const fn total_count(self, counts: &FindCounts) -> u32 {
        match self {
            Self::All => counts.by_role[0]
                .saturating_add(counts.by_role[1])
                .saturating_add(counts.by_role[2])
                .saturating_add(counts.by_role[3]),
            Self::Person => counts.by_role[FindRole::Person.index()],
            Self::Agent => counts.by_role[FindRole::Agent.index()],
            Self::Code => counts.by_role[FindRole::Code.index()],
            Self::Tools => counts.by_role[FindRole::Tool.index()],
        }
    }

    /// Match count for one block in this scope from worker counts.
    #[must_use]
    pub const fn block_count(self, hits: &BlockHits) -> u16 {
        match self {
            Self::All => hits.by_role[0]
                .saturating_add(hits.by_role[1])
                .saturating_add(hits.by_role[2])
                .saturating_add(hits.by_role[3]),
            Self::Person => hits.by_role[FindRole::Person.index()],
            Self::Agent => hits.by_role[FindRole::Agent.index()],
            Self::Code => hits.by_role[FindRole::Code.index()],
            Self::Tools => hits.by_role[FindRole::Tool.index()],
        }
    }
}

/// Occurrence index inside a block (`Last` resolves to `count - 1` when painted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Occurrence {
    Index(u16),
    Last,
}

/// Active match target inside a conversation document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FindMatchTarget {
    pub block_id: BlockId,
    pub occurrence: Occurrence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GalleyCacheKey {
    galley_ptr: usize,
    request_nr: u64,
}

struct CachedGalleyMatches {
    /// Kept alive only so the pointer key cannot be reused by a newer galley;
    /// never painted from.
    _keep_alive: Arc<Galley>,
    char_ranges: Vec<Range<usize>>,
}

/// Small bounded cache mapping painted galleys to their character match ranges
/// for the current query.
#[derive(Default)]
pub struct FindGalleyCache {
    entries: HashMap<GalleyCacheKey, CachedGalleyMatches>,
    order: VecDeque<GalleyCacheKey>,
}

impl FindGalleyCache {
    /// Remove all cached entries.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    /// Look up or compute character match ranges for `galley` under `query`.
    pub fn ranges_for(&mut self, galley: &Arc<Galley>, request_nr: u64, query: &FindQuery) -> &[Range<usize>] {
        let key = GalleyCacheKey {
            galley_ptr: Arc::as_ptr(galley) as usize,
            request_nr,
        };
        if !self.entries.contains_key(&key) {
            let text = galley.job.text.as_str();
            let byte_ranges = text_matches(text, query);
            let char_ranges = byte_ranges_to_char_ranges(text, &byte_ranges);
            while self.entries.len() >= FIND_GALLEY_CACHE_CAP {
                if let Some(evicted) = self.order.pop_front() {
                    self.entries.remove(&evicted);
                } else {
                    break;
                }
            }
            self.order.push_back(key);
            self.entries.insert(
                key,
                CachedGalleyMatches {
                    _keep_alive: Arc::clone(galley),
                    char_ranges,
                },
            );
        }
        self.entries.get(&key).map_or(&[], |entry| entry.char_ranges.as_slice())
    }
}

/// Convert sorted byte ranges in `text` into Unicode scalar (character) ranges.
fn byte_ranges_to_char_ranges(text: &str, byte_ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    if byte_ranges.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(byte_ranges.len());
    let mut byte_cursor = 0usize;
    let mut char_cursor = 0usize;
    for range in byte_ranges {
        if range.start < byte_cursor || range.end > text.len() || range.start > range.end {
            continue;
        }
        char_cursor += text[byte_cursor..range.start].chars().count();
        let start_char = char_cursor;
        char_cursor += text[range.start..range.end].chars().count();
        let end_char = char_cursor;
        byte_cursor = range.end;
        out.push(start_char..end_char);
    }
    out
}

/// Horizontal margin, in em, between a revealed match and the edge of its scroll area.
const FIND_REVEAL_MARGIN_EM: f32 = 3.0;

/// How a searchable galley pans its horizontal scroll area to show the current match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HorizontalReveal {
    /// The galley is not in a horizontal scroll area.
    None,
    /// Put the match in the middle of the scroll area (code blocks).
    Center,
    /// Pan the smallest distance that shows the whole match with a margin (tables).
    Nearest,
}

/// A resize only needs to recover a clipped match. Explicit navigation
/// also leaves room for context above and below the highlighted text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchVisibility {
    Clipped,
    InView,
    WithMargin,
}

/// Per-frame find highlight state threaded through [`super::blocks::BlockRenderCtx`].
pub struct FindPaint<'a> {
    pub query: &'a FindQuery,
    pub scope: FindScope,
    pub request_nr: u64,
    pub current: Option<FindMatchTarget>,
    pub reveal_active: bool,
    pub galley_cache: &'a mut FindGalleyCache,
    pub painted_counts: &'a mut HashMap<BlockId, u16>,
    pub tool_badges: &'a mut ToolBadgeCache,
    pub find_open: Option<BlockId>,
    pub list_viewport_rect: Rect,
    pub em_px: f32,
    active_block_id: Option<BlockId>,
    active_block_top_y: f32,
    block_running_count: u16,
    suppress_painted_count: bool,
    /// Screen rect of the current match if painted in this frame.
    pub current_match_rect: Option<Rect>,
    /// Clip rect that the current match was painted in (for tests).
    #[cfg(test)]
    pub current_match_clip_rect: Option<Rect>,
    pub current_match_visibility: MatchVisibility,
    /// Vertical offset of the current match center below the top of its block.
    pub current_match_offset_in_block: Option<f32>,
    /// Resolved occurrence index when `current` had `Occurrence::Last`.
    pub resolved_last_index: Option<u16>,
    /// Whether the current block was painted in this frame.
    pub current_block_painted: bool,
    /// Total highlights painted in this frame (for tests).
    pub painted_highlight_count: usize,
    /// Closed tool-run badges painted in this frame `(block_id, count, is_current)` (for tests).
    #[cfg(test)]
    pub painted_tool_badges: Vec<(BlockId, u16, bool)>,
}

impl<'a> FindPaint<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "per-frame find highlight context constructed once per conversation panel"
    )]
    #[must_use]
    pub fn new(
        query: &'a FindQuery,
        scope: FindScope,
        request_nr: u64,
        current: Option<FindMatchTarget>,
        reveal_active: bool,
        galley_cache: &'a mut FindGalleyCache,
        painted_counts: &'a mut HashMap<BlockId, u16>,
        tool_badges: &'a mut ToolBadgeCache,
        find_open: Option<BlockId>,
        list_viewport_rect: Rect,
        em_px: f32,
    ) -> Self {
        Self {
            query,
            scope,
            request_nr,
            current,
            reveal_active,
            galley_cache,
            painted_counts,
            tool_badges,
            find_open,
            list_viewport_rect,
            em_px,
            active_block_id: None,
            active_block_top_y: 0.0,
            block_running_count: 0,
            suppress_painted_count: false,
            current_match_rect: None,
            #[cfg(test)]
            current_match_clip_rect: None,
            current_match_visibility: MatchVisibility::Clipped,
            current_match_offset_in_block: None,
            resolved_last_index: None,
            current_block_painted: false,
            painted_highlight_count: 0,
            #[cfg(test)]
            painted_tool_badges: Vec::new(),
        }
    }

    /// Begin painting one rendered block.
    pub fn begin_block(&mut self, block_id: BlockId, block_top_y: f32) {
        self.active_block_id = Some(block_id);
        self.active_block_top_y = block_top_y;
        self.block_running_count = 0;
        self.suppress_painted_count = false;
        if self.current.is_some_and(|target| target.block_id == block_id) {
            self.current_block_painted = true;
        }
    }

    /// Mark the active block (a closed tool run) as not painting searchable text
    /// so [`Self::finish_block`] leaves the worker count as the authority.
    pub fn suppress_painted_count_for_active_block(&mut self) {
        self.suppress_painted_count = true;
    }

    /// Finish painting the active block and record its exact painted count.
    pub fn finish_block(&mut self) {
        let Some(block_id) = self.active_block_id.take() else {
            return;
        };
        if self.suppress_painted_count {
            self.suppress_painted_count = false;
            return;
        }
        let total = self.block_running_count;
        self.painted_counts.insert(block_id, total);
        if let Some(target) = self.current
            && target.block_id == block_id
            && target.occurrence == Occurrence::Last
            && total > 0
        {
            self.resolved_last_index = Some(total - 1);
        }
    }
}

/// Match wash colour for non-current hits (`alpha(PALETTE_YELLOW, 77)`).
#[must_use]
pub fn find_match_wash_color() -> Color32 {
    theme::alpha(theme::PALETTE_YELLOW(), 77)
}

/// Current match fill colour (solid `PALETTE_YELLOW`).
#[must_use]
pub fn find_current_fill_color() -> Color32 {
    theme::PALETTE_YELLOW()
}

/// Current match text override colour (`PANEL_BG`).
#[must_use]
pub fn find_current_text_color() -> Color32 {
    theme::PANEL_BG()
}

/// Compute screen rectangles for `char_range` inside `galley` painted at
/// `origin`, producing one font-box rectangle per row touched by the range.
#[must_use]
pub fn range_rects(galley: &Galley, char_range: Range<usize>, origin: Pos2) -> Vec<Rect> {
    if char_range.start >= char_range.end || galley.rows.is_empty() {
        return Vec::new();
    }
    let mut rects = Vec::new();
    let mut row_char_start = 0usize;
    for row in &galley.rows {
        let row_len = usize::from(row.char_count_including_newline());
        let row_char_end = row_char_start + row_len;
        let overlap_start = char_range.start.max(row_char_start);
        let overlap_end = char_range.end.min(row_char_start + row.glyphs.len());
        if overlap_start < overlap_end {
            let first_idx = overlap_start - row_char_start;
            let last_idx = overlap_end - row_char_start - 1;
            let first_glyph = &row.glyphs[first_idx];
            let last_glyph = &row.glyphs[last_idx];
            let min_x = origin.x + row.pos.x + first_glyph.pos.x;
            let max_x = origin.x + row.pos.x + last_glyph.pos.x + last_glyph.advance_width;
            let row_min_y = origin.y + row.pos.y;
            let row_max_y = row_min_y + row.size.y;
            let mut min_y = row_max_y;
            let mut max_y = row_min_y;
            for glyph in &row.glyphs[first_idx..=last_idx] {
                let height = if glyph.font_height > 0.0 {
                    glyph.font_height
                } else {
                    glyph.line_height
                }
                .min(row.size.y);
                let top = (row_min_y + glyph.pos.y - glyph.font_ascent).clamp(row_min_y, row_max_y);
                let bottom = (top + height).min(row_max_y);
                min_y = min_y.min(top);
                max_y = max_y.max(bottom);
            }
            if max_x > min_x && max_y > min_y {
                rects.push(Rect::from_min_max(pos2(min_x, min_y), pos2(max_x, max_y)));
            }
        }
        row_char_start = row_char_end;
        if row_char_start >= char_range.end {
            break;
        }
    }
    rects
}

/// Reserve a background shape slot before painting a searchable galley, paint
/// the label via `paint_label`, then fill the reserved slot with match washes
/// and repaint the current match glyphs in `PANEL_BG`.
///
/// Always computes and counts ranges before checking visibility so block counts
/// stay exact across multi-galley blocks, capped at [`FIND_MAX_BLOCK_MATCHES`].
pub fn paint_galley_with_find<R>(
    ui: &mut Ui,
    galley: &Arc<Galley>,
    role: FindRole,
    horizontal_reveal: HorizontalReveal,
    find: Option<&mut FindPaint<'_>>,
    paint_label: impl FnOnce(&mut Ui) -> (Rect, R),
) -> R {
    let Some(find) = find else {
        return paint_label(ui).1;
    };
    if !find.scope.matches_role(role) {
        return paint_label(ui).1;
    }

    let remaining = FIND_MAX_BLOCK_MATCHES.saturating_sub(find.block_running_count);
    let base_index = find.block_running_count;
    let total_in_galley = if remaining > 0 {
        let ranges = find.galley_cache.ranges_for(galley, find.request_nr, find.query);
        let take = ranges.len().min(usize::from(remaining));
        #[expect(
            clippy::cast_possible_truncation,
            reason = "take is bounded by FIND_MAX_BLOCK_MATCHES (200) which fits in u16"
        )]
        {
            find.block_running_count = find.block_running_count.saturating_add(take as u16);
        }
        take
    } else {
        0
    };

    if total_in_galley == 0 {
        return paint_label(ui).1;
    }

    let bg_slot = ui.painter().add(Shape::Noop);
    let (label_rect, result) = paint_label(ui);

    let is_current_block = find.current.is_some_and(|t| Some(t.block_id) == find.active_block_id);
    let current_target_idx = if is_current_block {
        match find.current.map(|t| t.occurrence) {
            Some(Occurrence::Index(idx)) => Some(idx),
            // Occurrence::Last is resolved once the whole block finishes; if
            // painted count was already known from the previous frame we can
            // highlight it immediately.
            Some(Occurrence::Last) => find
                .active_block_id
                .and_then(|id| {
                    find.painted_counts
                        .get(&id)
                        .copied()
                        .or_else(|| find.tool_badges.count_for(id))
                })
                .and_then(|n| n.checked_sub(1)),
            None => None,
        }
    } else {
        None
    };

    let holds_current = current_target_idx.is_some_and(|idx| {
        let local_end = base_index.saturating_add(u16::try_from(total_in_galley).unwrap_or(u16::MAX));
        idx >= base_index && idx < local_end
    });

    if !holds_current && !ui.is_rect_visible(label_rect) {
        return result;
    }

    let ranges = find.galley_cache.ranges_for(galley, find.request_nr, find.query);
    let origin = label_rect.min;
    let wash_color = find_match_wash_color();
    let current_fill = find_current_fill_color();
    let mut bg_shapes = Vec::with_capacity(total_in_galley + 2);
    let mut current_rects: Vec<Rect> = Vec::new();

    for (offset, char_range) in ranges.iter().take(total_in_galley).enumerate() {
        let occ_idx = base_index.saturating_add(u16::try_from(offset).unwrap_or(u16::MAX));
        let is_current = current_target_idx == Some(occ_idx);
        let rects = range_rects(galley, char_range.clone(), origin);
        if rects.is_empty() {
            continue;
        }
        find.painted_highlight_count = find.painted_highlight_count.saturating_add(1);
        for rect in rects {
            if is_current {
                bg_shapes.push(Shape::Rect(RectShape::filled(
                    rect,
                    CornerRadius::same(3),
                    current_fill,
                )));
                bg_shapes.push(Shape::Rect(RectShape::stroke(
                    rect.expand(1.5),
                    CornerRadius::same(4),
                    Stroke::new(1.5, current_fill),
                    StrokeKind::Middle,
                )));
                current_rects.push(rect);
            } else {
                bg_shapes.push(Shape::Rect(RectShape::filled(rect, CornerRadius::same(3), wash_color)));
            }
        }
    }

    if !bg_shapes.is_empty() {
        ui.painter().set(bg_slot, Shape::Vec(bg_shapes));
    }
    if !current_rects.is_empty() {
        paint_current_match_overlay(ui, galley, origin, &current_rects, horizontal_reveal, find);
    }

    result
}

fn paint_current_match_overlay(
    ui: &mut Ui,
    galley: &Arc<Galley>,
    origin: Pos2,
    current_rects: &[Rect],
    horizontal_reveal: HorizontalReveal,
    find: &mut FindPaint<'_>,
) {
    let current_text = find_current_text_color();
    let clip = ui.clip_rect();
    for rect in current_rects {
        let clipped = rect.intersect(clip);
        if clipped.is_positive() {
            let text_shape =
                TextShape::new(origin, Arc::clone(galley), current_text).with_override_text_color(current_text);
            ui.painter().with_clip_rect(clipped).add(Shape::Text(text_shape));
        }
    }
    let mut union = current_rects[0];
    for r in &current_rects[1..] {
        union = union.union(*r);
    }
    let margin_y = 3.0 * find.em_px;
    let inner_vp = Rect::from_min_max(
        pos2(find.list_viewport_rect.min.x, find.list_viewport_rect.min.y + margin_y),
        pos2(find.list_viewport_rect.max.x, find.list_viewport_rect.max.y - margin_y),
    );
    let visible_y = union.min.y >= inner_vp.min.y && union.max.y <= inner_vp.max.y;
    find.current_match_rect = Some(union);
    find.current_match_visibility = if !clip.contains_rect(union) {
        MatchVisibility::Clipped
    } else if visible_y {
        MatchVisibility::WithMargin
    } else {
        MatchVisibility::InView
    };
    find.current_match_offset_in_block = Some((union.center().y - find.active_block_top_y).max(0.0));

    #[cfg(test)]
    {
        find.current_match_clip_rect = Some(clip);
    }

    if find.reveal_active {
        reveal_match_horizontally(ui, union, clip, horizontal_reveal, find.em_px);
    }
}

/// Pan the horizontal scroll area that contains the current match. A match that is fully in the
/// clip rect does not move the scroll area.
fn reveal_match_horizontally(ui: &Ui, union: Rect, clip: Rect, mode: HorizontalReveal, em_px: f32) {
    let x_visible = union.min.x >= clip.min.x && union.max.x <= clip.max.x;
    if x_visible {
        return;
    }
    let (margin, align) = match mode {
        HorizontalReveal::None => return,
        HorizontalReveal::Center => (FIND_REVEAL_MARGIN_EM * em_px, Some(egui::Align::Center)),
        // The margin must not make the target wider than the clip rect, or the match could not
        // be fully in view.
        HorizontalReveal::Nearest => (
            (FIND_REVEAL_MARGIN_EM * em_px).min(((clip.width() - union.width()) * 0.5).max(0.0)),
            None,
        ),
    };
    ui.scroll_to_rect_animation(
        union.expand2(vec2(margin, 0.0)),
        align,
        egui::style::ScrollAnimation::none(),
    );
}

/// Inputs for painting find match marks beside the vertical scrollbar track.
#[derive(Clone, Copy)]
pub struct ScrollbarFindMarks<'a> {
    pub counts: &'a FindCounts,
    pub scope: FindScope,
    pub current_block: Option<BlockId>,
}

/// Compute normalized vertical mark positions `(fraction, is_current)` for
/// blocks in `counts` filtered by `scope`, using the exact content origin and
/// content height of the drawn frame.
#[must_use]
pub fn compute_scrollbar_mark_fractions(
    marks: ScrollbarFindMarks<'_>,
    loaded_origin_y: f64,
    content_height: f32,
    mut slot_y_start: impl FnMut(BlockId) -> Option<f32>,
) -> Vec<(f32, bool)> {
    if content_height <= 0.0 || !content_height.is_finite() {
        return Vec::new();
    }
    let denom = f64::from(content_height);
    let mut out = Vec::new();
    for hit in &marks.counts.blocks {
        if marks.scope.block_count(hit) == 0 {
            continue;
        }
        let Some(y_start) = slot_y_start(hit.block_id) else {
            continue;
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped normalized scrollbar fraction [0.0, 1.0] fits in f32"
        )]
        let fraction = ((loaded_origin_y + f64::from(y_start)) / denom).clamp(0.0, 1.0) as f32;
        out.push((fraction, marks.current_block == Some(hit.block_id)));
    }
    out
}

/// Paint 3 pt high `PALETTE_YELLOW` marks beside the scrollbar track (paint
/// only, no pointer input).
pub fn paint_scrollbar_find_marks(
    ui: &Ui,
    scroll_rect: Rect,
    marks: ScrollbarFindMarks<'_>,
    loaded_origin_y: f64,
    content_height: f32,
    slot_y_start: impl FnMut(BlockId) -> Option<f32>,
) {
    let fractions = compute_scrollbar_mark_fractions(marks, loaded_origin_y, content_height, slot_y_start);
    if fractions.is_empty() {
        return;
    }
    let painter = ui.painter_at(scroll_rect);
    let mark_h = 3.0_f32;
    let mark_w = 5.0_f32;
    let x_max = scroll_rect.max.x - 2.0;
    let x_min = (x_max - mark_w).max(scroll_rect.min.x);
    let track_h = (scroll_rect.height() - mark_h).max(0.0);
    let base_yellow = theme::PALETTE_YELLOW();
    let other_yellow = theme::alpha(base_yellow, 140);

    // Paint non-current marks first so the solid current mark always sits on top.
    for &(fraction, is_current) in &fractions {
        if !is_current {
            let y = scroll_rect.min.y + fraction * track_h;
            let rect = Rect::from_min_max(pos2(x_min, y), pos2(x_max, y + mark_h));
            painter.rect_filled(rect, CornerRadius::same(1), other_yellow);
        }
    }
    for &(fraction, is_current) in &fractions {
        if is_current {
            let y = scroll_rect.min.y + fraction * track_h;
            let rect = Rect::from_min_max(pos2(x_min, y), pos2(x_max, y + mark_h));
            painter.rect_filled(rect, CornerRadius::same(1), base_yellow);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::test_egui::with_theme;
    use crate::theme::{self, ResolvedTheme};

    use super::{find_current_fill_color, find_current_text_color, find_match_wash_color};

    #[test]
    fn find_highlight_colors_meet_contrast_floor_in_both_themes() {
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(resolved);
            let current_ratio = theme::contrast_ratio(find_current_text_color(), find_current_fill_color());
            assert!(
                current_ratio >= 4.5,
                "current match PANEL_BG on PALETTE_YELLOW contrast in {resolved:?} must be >= 4.5:1, got {current_ratio:.2}"
            );
            let wash = find_match_wash_color();
            let blended_bg = theme::blend(theme::PANEL_BG(), theme::PALETTE_YELLOW(), f32::from(wash.a()) / 255.0);
            let wash_ratio = theme::contrast_ratio(theme::FG(), blended_bg);
            assert!(
                wash_ratio >= 4.5,
                "non-current match FG on yellow wash contrast in {resolved:?} must be >= 4.5:1, got {wash_ratio:.2}"
            );
        }
    }
}
