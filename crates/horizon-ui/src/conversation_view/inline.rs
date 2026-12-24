//! Styled inline span layout, validated links, and cached galley painting.

use std::sync::Arc;

use egui::epaint::text::{Glyph, PlacedRow};
use egui::text::{ByteIndex, LayoutJob, TextFormat};
use egui::{Color32, CursorIcon, FontId, Galley, Rect, Response, Stroke, Ui, Vec2, pos2};
use horizon_conversation::links::{
    is_allowed_link_target, is_visible_address, visible_local_addresses, visible_markdown_address,
};
use horizon_conversation::{Inline, InlineStyle};

use crate::theme;
use crate::typeface::{self, Weight};

use super::cache::{CachedTextGalley, LayoutInputs, LinkSpan};
use super::line_parts;
use super::style::ConversationMetrics;
use crate::mono_text::reinforce_thin_mono_glyphs;

/// Provides pre-shaped galleys on a cache hit or builds and records them on a miss.
pub enum GalleyPool<'a> {
    Hit {
        galleys: &'a [CachedTextGalley],
        cursor: usize,
    },
    Miss {
        prev: Option<&'a [CachedTextGalley]>,
        verify_job: bool,
        galleys: Vec<CachedTextGalley>,
        shaped_count: usize,
        /// Entries that this layout has more than `prev` before the current one.
        /// Only [`Self::align_reuse_to_last`] sets it.
        added: usize,
    },
}

impl<'a> GalleyPool<'a> {
    #[must_use]
    pub const fn hit(galleys: &'a [CachedTextGalley]) -> Self {
        Self::Hit { galleys, cursor: 0 }
    }

    #[must_use]
    pub const fn miss() -> Self {
        Self::Miss {
            prev: None,
            verify_job: false,
            galleys: Vec::new(),
            shaped_count: 0,
            added: 0,
        }
    }

    /// Create a miss pool that reuses unchanged prefix galleys from a prior
    /// layout of the same block when `key_hash` matches.
    #[must_use]
    pub fn miss_with_reuse(prev: &'a [CachedTextGalley]) -> Self {
        Self::Miss {
            prev: Some(prev),
            verify_job: false,
            galleys: Vec::with_capacity(prev.len()),
            shaped_count: 0,
            added: 0,
        }
    }

    /// A different block ID can only supply glyphs for an identical current job.
    #[must_use]
    pub const fn miss_with_redraw(prev: &'a [CachedTextGalley]) -> Self {
        Self::Miss {
            prev: Some(prev),
            verify_job: true,
            galleys: Vec::new(),
            shaped_count: 0,
            added: 0,
        }
    }

    /// Number of galleys freshly shaped by `ui.painter().layout_job` in this pool.
    #[cfg(test)]
    #[must_use]
    pub const fn shaped_count(&self) -> usize {
        match self {
            Self::Hit { .. } => 0,
            Self::Miss { shaped_count, .. } => *shaped_count,
        }
    }

    /// If this pool is serving a cache hit and has a cached galley at the
    /// current cursor, return its logical paragraph chunk count without
    /// advancing the cursor.
    #[must_use]
    pub fn peek_hit_chunk_count(&self) -> Option<usize> {
        match self {
            Self::Hit { galleys, cursor } => galleys.get(*cursor).map(|entry| entry.chunk_count.max(1) as usize),
            Self::Miss { .. } => None,
        }
    }

    /// Pop the next cached galley when serving a cache hit.
    pub fn next_hit_galley(&mut self) -> Option<CachedTextGalley> {
        match self {
            Self::Hit { galleys, cursor } => {
                let entry = galleys.get(*cursor)?.clone();
                *cursor += 1;
                Some(entry)
            }
            Self::Miss { .. } => None,
        }
    }

    /// Current number of galleys recorded in a miss pool.
    #[must_use]
    pub fn miss_len(&self) -> usize {
        match self {
            Self::Hit { .. } => 0,
            Self::Miss { galleys, .. } => galleys.len(),
        }
    }

    /// Maximum galley width among the remaining cached galleys on a cache hit.
    #[must_use]
    pub fn hit_remaining_max_width(&self) -> Option<f32> {
        match self {
            Self::Hit { galleys, cursor } => Some(
                galleys
                    .get(*cursor..)
                    .unwrap_or(&[])
                    .iter()
                    .map(|entry| entry.galley.size().x)
                    .fold(0.0_f32, f32::max),
            ),
            Self::Miss { .. } => None,
        }
    }

    /// Slice of galleys recorded in a miss pool starting at `start`.
    #[must_use]
    pub fn miss_slice_from(&self, start: usize) -> Option<&[CachedTextGalley]> {
        match self {
            Self::Hit { .. } => None,
            Self::Miss { galleys, .. } => Some(galleys.get(start..).unwrap_or(&[])),
        }
    }

    /// Record the total chunk count on the first galley of a split paragraph
    /// in a miss pool so subsequent cache-hit frames skip rescanning the text.
    pub fn set_chunk_count_at(&mut self, index: usize, count: usize) {
        if let Self::Miss { galleys, .. } = self
            && let Some(entry) = galleys.get_mut(index)
        {
            entry.chunk_count = u32::try_from(count.max(1)).unwrap_or(u32::MAX);
        }
    }

    /// Return the next cached galley, or build and shape it when missing.
    pub fn next_or_layout(&mut self, ui: &Ui, build: impl FnOnce() -> (LayoutJob, Vec<LinkSpan>)) -> CachedTextGalley {
        self.next_or_layout_impl(ui, || None, build, false)
    }

    /// Return the next cached galley, reusing a matching [`LayoutInputs`] galley
    /// from a previous streaming revision of the same block when available.
    ///
    /// `make_inputs` is evaluated lazily only when the pool is not serving a
    /// block-cache hit, so idle frames perform zero content hashing.
    pub fn next_or_layout_keyed(
        &mut self,
        ui: &Ui,
        make_inputs: impl FnOnce() -> LayoutInputs,
        build: impl FnOnce() -> (LayoutJob, Vec<LinkSpan>),
    ) -> CachedTextGalley {
        self.next_or_layout_impl(ui, || Some(make_inputs()), build, false)
    }

    /// As [`Self::next_or_layout_keyed`], for a long text that never wraps. A
    /// changed text shapes only the parts of [`line_parts`] that changed.
    pub fn next_or_layout_lines(
        &mut self,
        ui: &Ui,
        make_inputs: impl FnOnce() -> LayoutInputs,
        build: impl FnOnce() -> LayoutJob,
    ) -> CachedTextGalley {
        self.next_or_layout_impl(ui, || Some(make_inputs()), || (build(), Vec::new()), true)
    }

    /// Continue the reuse after the earlier entry with the key of the last one,
    /// when this layout has more entries before it than the earlier layout.
    pub fn align_reuse_to_last(&mut self) {
        if let Self::Miss {
            prev: Some(prev),
            galleys,
            added,
            ..
        } = self
            && let Some(last) = galleys.len().checked_sub(1)
            && let Some(index) = prev
                .iter()
                .take(galleys.len())
                .rposition(|item| item.inputs.is_some() && item.inputs == galleys[last].inputs)
        {
            *added = last - index;
        }
    }

    fn next_or_layout_impl(
        &mut self,
        ui: &Ui,
        make_inputs: impl FnOnce() -> Option<LayoutInputs>,
        build: impl FnOnce() -> (LayoutJob, Vec<LinkSpan>),
        in_parts: bool,
    ) -> CachedTextGalley {
        match self {
            Self::Hit { galleys, cursor } => {
                if let Some(cached) = galleys.get(*cursor) {
                    *cursor += 1;
                    return cached.clone();
                }
                let inputs = make_inputs();
                let (job, links) = build();
                CachedTextGalley {
                    galley: ui.painter().layout_job(job),
                    links: (!links.is_empty()).then(|| Arc::from(links)),
                    inputs,
                    chunk_count: 1,
                    parts: None,
                }
            }
            Self::Miss {
                prev,
                verify_job,
                galleys,
                shaped_count,
                added,
            } => {
                let inputs = make_inputs();
                let earlier = prev.and_then(|items| items.get(galleys.len().saturating_sub(*added)));
                let candidate = earlier.filter(|item| inputs.is_some() && item.inputs == inputs);
                if !*verify_job && let Some(existing) = candidate {
                    galleys.push(existing.clone());
                    return existing.clone();
                }
                // Across IDs the hash is only a filter. Use the current links and chunk boundaries.
                let (job, links) = build();
                let (galley, parts) = if let Some(existing) = candidate
                    && existing.galley.job.as_ref() == &job
                {
                    (Arc::clone(&existing.galley), existing.parts.clone())
                } else if in_parts {
                    let earlier_parts = earlier.and_then(|item| item.parts.as_deref()).unwrap_or(&[]);
                    let joined = line_parts::layout_in_parts(ui, job, earlier_parts);
                    *shaped_count = shaped_count.saturating_add(joined.shaped);
                    (joined.galley, Some(joined.parts))
                } else {
                    *shaped_count = shaped_count.saturating_add(1);
                    (ui.painter().layout_job(job), None)
                };
                let entry = CachedTextGalley {
                    galley,
                    links: (!links.is_empty()).then(|| Arc::from(links)),
                    inputs,
                    chunk_count: 1,
                    parts,
                };
                galleys.push(entry.clone());
                entry
            }
        }
    }

    #[must_use]
    pub fn into_galleys(self) -> Option<Vec<CachedTextGalley>> {
        match self {
            Self::Hit { .. } => None,
            Self::Miss { galleys, .. } => Some(galleys),
        }
    }
}

/// Number of newline-delimited lines per layout chunk for very long paragraphs
/// so streaming into a single multi-line paragraph reuses all completed prefix
/// chunks without re-shaping them.
pub const PARAGRAPH_CHUNK_LINES: usize = 16;

/// Count newline characters across `inlines`.
#[must_use]
pub fn count_inline_newlines(inlines: &[Inline]) -> usize {
    inlines
        .iter()
        .map(|inline| inline.text.bytes().filter(|&b| b == b'\n').count())
        .sum()
}

/// Split a multi-line [`Inline`] sequence into chunks of at most `lines_per_chunk`
/// newline-separated lines, stripping the boundary `'\n'` between consecutive
/// chunks because each chunk paints as its own vertical row with zero spacing.
#[must_use]
pub fn split_inlines_into_line_chunks(inlines: &[Inline], lines_per_chunk: usize) -> Vec<Vec<Inline>> {
    let limit = lines_per_chunk.max(1);
    let mut chunks: Vec<Vec<Inline>> = Vec::new();
    let mut current: Vec<Inline> = Vec::new();
    let mut lines_in_current = 0usize;

    for inline in inlines {
        let mut rest = inline.text.as_str();
        while let Some(nl_pos) = rest.find('\n') {
            let before = &rest[..nl_pos];
            lines_in_current += 1;
            if lines_in_current >= limit {
                if !before.is_empty() {
                    current.push(Inline {
                        text: before.to_owned(),
                        style: inline.style,
                        link: inline.link.clone(),
                    });
                }
                chunks.push(std::mem::take(&mut current));
                lines_in_current = 0;
            } else {
                let mut piece = String::with_capacity(before.len() + 1);
                piece.push_str(before);
                piece.push('\n');
                current.push(Inline {
                    text: piece,
                    style: inline.style,
                    link: inline.link.clone(),
                });
            }
            rest = &rest[nl_pos + 1..];
        }
        if !rest.is_empty() {
            current.push(Inline {
                text: rest.to_owned(),
                style: inline.style,
                link: inline.link.clone(),
            });
        }
    }
    if !current.is_empty() || chunks.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Build an egui [`LayoutJob`] and clickable link spans for a sequence of [`Inline`]s.
#[must_use]
pub fn build_inlines_job(
    inlines: &[Inline],
    base_font: &FontId,
    base_color: Color32,
    base_weight: Weight,
    line_height: f32,
    wrap_width: f32,
    metrics: &ConversationMetrics,
) -> (LayoutJob, Vec<LinkSpan>) {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width.max(1.0);
    let mut links = Vec::new();
    let mut char_offset = 0usize;

    for inline in inlines {
        if inline.text.is_empty() {
            continue;
        }
        let safe_link = inline.link.as_deref().filter(|url| is_allowed_link_target(url));

        let format = text_format_for_inline(
            inline.style,
            safe_link.is_some(),
            base_font,
            base_color,
            base_weight,
            line_height,
            metrics,
        );

        let char_count = inline.text.chars().count();
        if let Some(url) = safe_link {
            links.push(LinkSpan {
                char_start: char_offset,
                char_end: char_offset + char_count,
                url: url.to_owned(),
                visible_address: false,
            });
        }

        job.append(&inline.text, 0.0, format);
        char_offset += char_count;
    }

    // Ensure empty paragraphs still reserve one line of height cleanly.
    if job.text.is_empty() {
        job.append(
            "",
            0.0,
            TextFormat {
                line_height: Some(line_height),
                ..typeface::format_optical(base_font, base_color, base_weight)
            },
        );
    }

    (job, links)
}

pub(super) fn with_reply_addresses(
    (mut job, mut links): (LayoutJob, Vec<LinkSpan>),
    inlines: &[Inline],
    role: horizon_core::FindRole,
    complete: bool,
) -> (LayoutJob, Vec<LinkSpan>) {
    if role == horizon_core::FindRole::Agent {
        mark_visible_addresses(&mut job, &mut links, inlines, complete);
    }
    (job, links)
}

// Match complete words after joining style runs. An explicit link always
// owns its label, including when its target failed document validation.
fn mark_visible_addresses(job: &mut LayoutJob, links: &mut Vec<LinkSpan>, inlines: &[Inline], complete: bool) {
    if !job.text.contains("://") {
        return;
    }
    let mut occupied = job
        .sections
        .iter()
        .zip(inlines.iter().filter(|inline| !inline.text.is_empty()))
        .filter_map(|(section, inline)| inline.link.as_ref().map(|_| &section.byte_range))
        .peekable();
    let literal = visible_markdown_address(&job.text)
        .filter(|_| complete && inlines.iter().all(|run| run.style.is_empty() && run.link.is_none()));
    let addresses: Vec<_> = visible_local_addresses(&job.text)
        .chain(literal)
        .filter(|range| {
            while occupied.peek().is_some_and(|other| other.end <= ByteIndex(range.start)) {
                occupied.next();
            }
            occupied.peek().is_none_or(|other| other.start >= ByteIndex(range.end))
        })
        .collect();
    if addresses.is_empty() {
        return;
    }
    let mut byte_offset = 0;
    let mut char_offset = 0;
    for range in &addresses {
        char_offset += job.text[byte_offset..range.start].chars().count();
        let end = char_offset + range.len(); // Visible addresses are ASCII.
        links.push(LinkSpan {
            char_start: char_offset,
            char_end: end,
            url: job.text[range.clone()].to_owned(),
            visible_address: true,
        });
        char_offset = end;
        byte_offset = range.end;
    }
    links.sort_unstable_by_key(|link| link.char_start);
    let mut ranges = addresses
        .into_iter()
        .map(|r| ByteIndex(r.start)..ByteIndex(r.end))
        .peekable();
    for mut section in std::mem::take(&mut job.sections) {
        while let Some(range) = ranges.peek() {
            if range.start >= section.byte_range.end {
                break;
            }
            if section.byte_range.start < range.start {
                let mut before = section.clone();
                before.byte_range.end = range.start;
                job.sections.push(before);
                section.byte_range.start = range.start;
            }
            let mut active = section.clone();
            active.byte_range.end = range.end.min(section.byte_range.end);
            active.format.color = theme::ACCENT();
            active.format.underline = Stroke::new(1.0, active.format.color);
            section.byte_range.start = active.byte_range.end;
            job.sections.push(active);
            if range.end > section.byte_range.end {
                break;
            }
            ranges.next();
        }
        if !section.byte_range.is_empty() {
            job.sections.push(section);
        }
    }
}

fn text_format_for_inline(
    style: InlineStyle,
    is_link: bool,
    base_font: &FontId,
    base_color: Color32,
    base_weight: Weight,
    line_height: f32,
    metrics: &ConversationMetrics,
) -> TextFormat {
    let weight = if style.is_bold() { Weight::Bold } else { base_weight };
    let font_id = if style.is_code() {
        metrics.inline_code_font()
    } else {
        base_font.clone()
    };
    let color = if is_link { theme::ACCENT() } else { base_color };

    let mut fmt = typeface::format_optical(&font_id, color, weight);
    fmt.line_height = Some(line_height);
    if style.is_italic() {
        typeface::set_italic(&mut fmt, metrics.italic_face);
    }
    if style.is_code() {
        fmt.background = theme::alpha(theme::FG_SOFT(), 28);
    }
    if style.is_strikethrough() {
        fmt.strikethrough = Stroke::new(1.0, color);
    }
    if is_link {
        fmt.underline = Stroke::new(1.0, color);
    }
    fmt
}

// A collapsed selection copies the entire label. Keep the extra reply
// width for drags, but let a plain click there clear the selection.
fn clicked_reply_margin(ui: &Ui, galley: &Galley, role: horizon_core::FindRole) -> bool {
    if role != horizon_core::FindRole::Agent
        || !ui.layout().cross_justify
        || !ui.input(|i| i.pointer.primary_clicked() && !i.modifiers.shift)
    {
        return false;
    }
    let mut margin = ui.available_rect_before_wrap();
    margin.set_height(galley.size().y);
    margin.min.x += galley.size().x;
    ui.rect_contains_pointer(margin)
}

/// Paint a cached text galley as a selectable label and return any clicked web address.
pub fn paint_selectable_galley(ui: &mut Ui, cached: &CachedTextGalley) -> (Response, Option<String>) {
    paint_selectable_galley_with_find(ui, cached, horizon_core::FindRole::Agent, None)
}

/// Paint a cached text galley as a selectable label with optional find
/// highlighting, returning the label response and any clicked web address.
pub fn paint_selectable_galley_with_find(
    ui: &mut Ui,
    cached: &CachedTextGalley,
    role: horizon_core::FindRole,
    find: Option<&mut super::find::FindPaint<'_>>,
) -> (Response, Option<String>) {
    paint_selectable_galley_with_find_reveal(ui, cached, role, super::find::HorizontalReveal::None, find)
}

/// [`paint_selectable_galley_with_find`] for a galley in a horizontal scroll area: Find pans
/// that area with `horizontal_reveal` to show the current match.
pub fn paint_selectable_galley_with_find_reveal(
    ui: &mut Ui,
    cached: &CachedTextGalley,
    role: horizon_core::FindRole,
    horizontal_reveal: super::find::HorizontalReveal,
    find: Option<&mut super::find::FindPaint<'_>>,
) -> (Response, Option<String>) {
    let response = super::find::paint_galley_with_find(ui, &cached.galley, role, horizontal_reveal, find, |ui| {
        let selectable = !clicked_reply_margin(ui, &cached.galley, role);
        let resp = super::selection::paint_label(ui, &cached.galley, selectable);
        if cached
            .galley
            .job
            .sections
            .iter()
            .any(|section| section.format.font_id.family == egui::FontFamily::Monospace)
        {
            let _ = reinforce_thin_mono_glyphs(ui, resp.rect.min, &cached.galley, theme::FG());
        }
        (resp.rect, resp)
    });

    if cached.links_slice().is_empty() {
        return (response, None);
    }

    let mut clicked_url = None;
    if let Some(pointer_pos) = response.hover_pos() {
        let local = pointer_pos - response.rect.min;
        if let Some(link) = link_at_local_pos(cached, local) {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if response.clicked() {
                clicked_url = Some(link.url.clone());
            }
        }
    } else if response.clicked()
        && let Some(press_pos) = ui.ctx().input(|input| input.pointer.interact_pos())
    {
        let local = press_pos - response.rect.min;
        if let Some(link) = link_at_local_pos(cached, local) {
            clicked_url = Some(link.url.clone());
        }
    }

    (response, clicked_url)
}

fn link_at_local_pos(cached: &CachedTextGalley, local: Vec2) -> Option<&LinkSpan> {
    let char_index = char_index_at_local_pos(&cached.galley, local)?;
    let link = link_at_char_index(cached.links_slice(), char_index)?;
    let allowed = if link.visible_address {
        is_visible_address(&link.url)
            && link.char_end.checked_sub(link.char_start) == Some(link.url.len())
            && cached
                .galley
                .text()
                .chars()
                .skip(link.char_start)
                .take(link.url.len())
                .eq(link.url.chars())
    } else {
        is_allowed_link_target(&link.url)
    };
    allowed.then_some(link)
}

/// Find the character index of the exact glyph whose rectangle contains `local`.
///
/// Outside every glyph (including in the leading gap between rows or past the
/// end of a row) returns `None`.
fn char_index_at_local_pos(galley: &Galley, local: Vec2) -> Option<usize> {
    let mut row_char_start = 0usize;
    for row in &galley.rows {
        let row_min_y = row.pos.y;
        let row_max_y = row_min_y + row.size.y;
        if local.y >= row_min_y && local.y < row_max_y {
            for (glyph_idx, glyph) in row.glyphs.iter().enumerate() {
                let rect = glyph_hit_rect(row, glyph);
                if local.x >= rect.min.x && local.x < rect.max.x && local.y >= rect.min.y && local.y < rect.max.y {
                    return Some(row_char_start + glyph_idx);
                }
            }
            return None;
        }
        row_char_start += usize::from(row.char_count_including_newline());
    }
    None
}

/// Compute the galley-local hit rectangle for one glyph using its font height
/// rather than the padded line height so line gaps never activate a link.
pub(super) fn glyph_hit_rect(row: &PlacedRow, glyph: &Glyph) -> Rect {
    let min_x = row.pos.x + glyph.pos.x;
    let max_x = min_x + glyph.advance_width;
    let row_min_y = row.pos.y;
    let row_max_y = row_min_y + row.size.y;
    let height = if glyph.font_height > 0.0 {
        glyph.font_height
    } else {
        glyph.line_height
    }
    .min(row.size.y);
    let top = (row_min_y + glyph.pos.y - glyph.font_ascent).clamp(row_min_y, row_max_y);
    let bottom = (top + height).min(row_max_y);
    Rect::from_min_max(pos2(min_x, top), pos2(max_x, bottom))
}

fn link_at_char_index(links: &[LinkSpan], index: usize) -> Option<&LinkSpan> {
    links
        .iter()
        .find(|span| index >= span.char_start && index < span.char_end)
}
