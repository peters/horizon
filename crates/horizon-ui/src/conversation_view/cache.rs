//! Bounded per-block layout cache and deterministic content hashing.
//!
//! Each block's shaped `egui::Galley`s are keyed by `(BlockId, content_hash,
//! width_px, zoom_key, theme, expanded)` so unchanged blocks pay zero text
//! layout work across frames and streaming updates only re-layout the changed
//! tail block.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Color32, FontFamily, FontId, Galley};
use horizon_conversation::{
    BlockBody, BlockId, CodeToken, Embed, EmbedKind, Inline, ListItem, Node, Question, QuestionOption, ToolCall,
};

use crate::theme::ResolvedTheme;
use crate::typeface::Weight;

/// Default maximum number of block layout entries kept in memory per panel.
pub const DEFAULT_CACHE_CAPACITY: usize = 256;

/// Default maximum estimated memory retained by one panel's block layout cache (8 MiB).
pub const DEFAULT_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Character-index range of a clickable address inside a laid-out galley.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub char_start: usize,
    pub char_end: usize,
    pub url: String,
    /// A target inferred from the text must still equal the displayed characters at click time.
    pub visible_address: bool,
}

/// Cache tag constants distinguishing each layout consumer that builds a [`LayoutInputs`] key.
pub const TAG_BLOCK_LAYOUT: u8 = 1;
pub const TAG_STATUS_LINE: u8 = 2;
pub const TAG_LOADING_ROW: u8 = 3;
pub const TAG_PARAGRAPH: u8 = 10;
pub const TAG_HEADING: u8 = 11;
pub const TAG_LANE_ROW: u8 = 12;
pub const TAG_CODE_BODY: u8 = 14;
pub const TAG_TABLE_CELL: u8 = 15;
pub const TAG_LIST_MARKER_ORDERED: u8 = 20;
pub const TAG_LIST_MARKER_UNORDERED: u8 = 21;
pub const TAG_ORDERED_MARKER_MAX: u8 = 22;
pub const TAG_ORDERED_MARKER_ZERO: u8 = 23;
pub const TAG_TOOL_COUNT: u8 = 30;
pub const TAG_TOOL_ROW_NAME: u8 = 31;
pub const TAG_TOOL_ROW_ARGUMENT: u8 = 32;
pub const TAG_TOOL_ROW_PREVIEW: u8 = 33;
pub const TAG_CODE_LANG: u8 = 41;
pub const TAG_CODE_COPY: u8 = 42;

/// Style bit flags encoded into [`LayoutInputs::style_flags`].
#[cfg_attr(not(test), allow(dead_code))]
pub const STYLE_FLAG_ITALIC: u32 = 1 << 3;
pub const STYLE_FLAG_SINGLE_LINE_ELIDE: u32 = 1 << 4;
pub const STYLE_FLAG_EXPANDED: u32 = 1 << 5;
pub const STYLE_FLAG_ORDERED_LIST: u32 = 1 << 6;
pub const STYLE_FLAG_LANE_ROWS: u32 = 1 << 7;

/// Identical text in a prompt, a chunk and a complete reply can have different click areas.
pub fn address_style_bits(role: horizon_core::FindRole, complete: bool) -> u32 {
    (u32::from(role != horizon_core::FindRole::Agent) << 24) | (u32::from(complete) << 25)
}

/// Encode a typeface [`Weight`] into the low 3 bits of `style_flags`.
#[must_use]
pub const fn weight_style_bits(weight: Weight) -> u32 {
    match weight {
        Weight::Regular => 0,
        Weight::Medium => 1,
        Weight::Semibold => 2,
        Weight::Bold => 3,
        Weight::Black => 4,
    }
}

/// Encode a heading level (`1..=6`) into bits `8..=15` of `style_flags`.
#[must_use]
pub const fn heading_level_style_bits(level: u8) -> u32 {
    (level as u32) << 8
}

/// Encode a list nesting depth marker cycle into bits `16..=23` of `style_flags`.
#[must_use]
pub const fn list_depth_style_bits(depth: usize) -> u32 {
    match depth % 3 {
        0 => 0,
        1 => 1 << 16,
        _ => 2 << 16,
    }
}

/// Unquantized inputs passed to [`LayoutInputs::from_params`] to construct a
/// layout cache or prefix-galley reuse key.
///
/// Intentionally does not implement `Default` so every call site must supply
/// every input that can change the laid-out result.
#[derive(Clone, Copy, Debug)]
pub struct LayoutKeyParams<'a> {
    pub tag: u8,
    pub content_hash: u64,
    pub wrap_width: f32,
    pub font: &'a FontId,
    pub line_height: f32,
    pub text_color: Color32,
    pub bg_color: Color32,
    pub theme: ResolvedTheme,
    pub zoom: f32,
    pub pixels_per_point: f32,
    pub indent: f32,
    pub marker_width: f32,
    pub style_flags: u32,
}

/// Canonical, `Eq + Hash` key capturing every input that can change a shaped
/// galley or cached block layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutInputs {
    pub tag: u8,
    pub content_hash: u64,
    pub wrap_width_bits: u32,
    pub font_family_hash: u64,
    pub font_size_bits: u32,
    pub line_height_bits: u32,
    pub text_color: [u8; 4],
    pub bg_color: [u8; 4],
    pub theme: ResolvedTheme,
    pub zoom_bits: u32,
    pub pixels_per_point_bits: u32,
    pub indent_bits: u32,
    pub marker_width_bits: u32,
    pub style_flags: u32,
}

impl LayoutInputs {
    /// Build a canonical [`LayoutInputs`] key from every layout-affecting input.
    #[must_use]
    pub fn from_params(params: LayoutKeyParams<'_>) -> Self {
        Self {
            tag: params.tag,
            content_hash: params.content_hash,
            wrap_width_bits: canonical_f32_bits(params.wrap_width),
            font_family_hash: hash_font_family(&params.font.family),
            font_size_bits: canonical_f32_bits(params.font.size),
            line_height_bits: canonical_f32_bits(params.line_height),
            text_color: params.text_color.to_array(),
            bg_color: params.bg_color.to_array(),
            theme: params.theme,
            zoom_bits: canonical_f32_bits(params.zoom),
            pixels_per_point_bits: canonical_f32_bits(params.pixels_per_point),
            indent_bits: canonical_f32_bits(params.indent),
            marker_width_bits: canonical_f32_bits(params.marker_width),
            style_flags: params.style_flags,
        }
    }

    /// Return `true` when every layout context field except `content_hash`
    /// matches, allowing streaming updates to attempt prefix-galley reuse.
    #[must_use]
    pub const fn same_layout_context(&self, other: &Self) -> bool {
        self.tag == other.tag
            && self.wrap_width_bits == other.wrap_width_bits
            && self.font_family_hash == other.font_family_hash
            && self.font_size_bits == other.font_size_bits
            && self.line_height_bits == other.line_height_bits
            && self.text_color[0] == other.text_color[0]
            && self.text_color[1] == other.text_color[1]
            && self.text_color[2] == other.text_color[2]
            && self.text_color[3] == other.text_color[3]
            && self.bg_color[0] == other.bg_color[0]
            && self.bg_color[1] == other.bg_color[1]
            && self.bg_color[2] == other.bg_color[2]
            && self.bg_color[3] == other.bg_color[3]
            && self.theme as u8 == other.theme as u8
            && self.zoom_bits == other.zoom_bits
            && self.pixels_per_point_bits == other.pixels_per_point_bits
            && self.indent_bits == other.indent_bits
            && self.marker_width_bits == other.marker_width_bits
            && self.style_flags == other.style_flags
    }
}

#[must_use]
fn canonical_f32_bits(value: f32) -> u32 {
    if value.is_nan() {
        f32::NAN.to_bits()
    } else if value == 0.0 {
        0.0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

#[must_use]
fn hash_font_family(family: &FontFamily) -> u64 {
    let mut h = Fnv64::new();
    match family {
        FontFamily::Proportional => h.write_u8(1),
        FontFamily::Monospace => h.write_u8(2),
        FontFamily::Name(name) => {
            h.write_u8(3);
            h.write_str(name);
        }
    }
    h.finish()
}

/// One cached text galley plus its optional clickable `https` link spans and
/// the exact [`LayoutInputs`] used to shape it.
#[derive(Clone)]
pub struct CachedTextGalley {
    pub galley: Arc<Galley>,
    pub links: Option<Arc<[LinkSpan]>>,
    pub inputs: Option<LayoutInputs>,
    /// Number of consecutive galleys belonging to this logical paragraph node
    /// (`1` for ordinary single-galley entries, `> 1` on the first chunk of a
    /// line-chunked paragraph so cache hits skip newline scanning and splitting).
    pub chunk_count: u32,
    /// The parts of [`super::line_parts`] that `galley` was joined from.
    /// The rows belong to both, so the parts add only their text to the memory.
    pub parts: Option<Arc<[Arc<Galley>]>>,
}

impl CachedTextGalley {
    #[must_use]
    pub fn links_slice(&self) -> &[LinkSpan] {
        self.links.as_deref().unwrap_or(&[])
    }

    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>() + std::mem::size_of::<Galley>();
        bytes = bytes.saturating_add(self.galley.job.text.capacity());
        bytes = bytes.saturating_add(
            self.galley
                .job
                .sections
                .capacity()
                .saturating_mul(std::mem::size_of::<egui::text::LayoutSection>()),
        );
        bytes = bytes.saturating_add(
            self.galley
                .rows
                .capacity()
                .saturating_mul(std::mem::size_of::<egui::epaint::text::PlacedRow>()),
        );
        for row in &self.galley.rows {
            bytes = bytes.saturating_add(
                row.glyphs
                    .capacity()
                    .saturating_mul(std::mem::size_of::<egui::epaint::text::Glyph>()),
            );
            bytes = bytes.saturating_add(
                row.visuals
                    .mesh
                    .vertices
                    .capacity()
                    .saturating_mul(std::mem::size_of::<egui::epaint::Vertex>()),
            );
            bytes = bytes.saturating_add(
                row.visuals
                    .mesh
                    .indices
                    .capacity()
                    .saturating_mul(std::mem::size_of::<u32>()),
            );
        }
        if let Some(links) = &self.links {
            bytes = bytes.saturating_add(links.len().saturating_mul(std::mem::size_of::<LinkSpan>()));
            for link in links.iter() {
                bytes = bytes.saturating_add(link.url.capacity());
            }
        }
        for part in self.parts.iter().flat_map(|parts| parts.iter()) {
            bytes = bytes
                .saturating_add(std::mem::size_of::<Galley>())
                .saturating_add(part.job.text.capacity())
                .saturating_add(std::mem::size_of_val(part.job.sections.as_slice()))
                .saturating_add(std::mem::size_of_val(part.rows.as_slice()));
        }
        bytes
    }
}

/// Cache key identifying one shaped block by its [`BlockId`] and full [`LayoutInputs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutCacheKey {
    pub block_id: BlockId,
    pub inputs: LayoutInputs,
}

/// Cached per-block shaped galleys, indexed in deterministic traversal order.
///
/// A block's render pass walks its nodes in the same order every frame, so
/// storing galleys in a flat `Vec` avoids nested `HashMap` lookups per node.
#[derive(Clone, Default)]
pub struct CachedBlockLayout {
    pub galleys: Vec<CachedTextGalley>,
}

impl CachedBlockLayout {
    #[must_use]
    pub fn estimated_bytes(&self) -> usize {
        let base = std::mem::size_of::<Self>().saturating_add(
            self.galleys
                .capacity()
                .saturating_mul(std::mem::size_of::<CachedTextGalley>()),
        );
        self.galleys
            .iter()
            .fold(base, |acc, entry| acc.saturating_add(entry.estimated_bytes()))
    }
}

/// Hit/miss counters for tests and performance diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

struct CacheEntry {
    key: LayoutCacheKey,
    layout: Arc<CachedBlockLayout>,
    approx_bytes: usize,
    last_used_frame: u64,
}

/// Bounded LRU-evicting layout cache for conversation blocks.
///
/// Keyed by [`BlockId`] so updating a streaming block or changing width, zoom,
/// or theme replaces that block's stale entry immediately instead of retaining
/// obsolete revisions in the cache. Enforces both an entry-count limit and an
/// estimated byte budget.
pub struct BlockLayoutCache {
    capacity: usize,
    max_bytes: usize,
    approx_bytes_used: usize,
    atlas_epoch: u64,
    entries: HashMap<BlockId, CacheEntry>,
    measured_reply_tail: Option<BlockId>,
    stats: LayoutCacheStats,
}

impl Default for BlockLayoutCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_CACHE_CAPACITY)
    }
}

impl BlockLayoutCache {
    /// Create a cache with at most `capacity` entries (clamped to at least 1)
    /// and [`DEFAULT_CACHE_MAX_BYTES`] byte budget.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::with_limits(capacity, DEFAULT_CACHE_MAX_BYTES)
    }

    /// Create a cache with explicit entry-count and estimated-byte bounds.
    #[must_use]
    pub fn with_limits(capacity: usize, max_bytes: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            max_bytes: max_bytes.max(1),
            approx_bytes_used: 0,
            atlas_epoch: 0,
            entries: HashMap::with_capacity(cap.min(256)),
            measured_reply_tail: None,
            stats: LayoutCacheStats::default(),
        }
    }

    /// Drop cached galleys if the underlying font atlas has been reset since
    /// the last frame. Returns `true` when existing cached entries were cleared.
    pub fn sync_atlas_epoch(&mut self, epoch: u64) -> bool {
        if self.atlas_epoch != epoch {
            let had_entries = !self.entries.is_empty();
            self.clear();
            self.atlas_epoch = epoch;
            return had_entries;
        }
        false
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn approx_bytes_used(&self) -> usize {
        self.approx_bytes_used
    }

    #[allow(dead_code)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(dead_code)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn stats(&self) -> LayoutCacheStats {
        self.stats
    }

    #[allow(dead_code)]
    pub fn reset_stats(&mut self) {
        self.stats = LayoutCacheStats::default();
    }

    /// Drop all cached block layouts and reclaim their memory.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.measured_reply_tail = None;
        self.approx_bytes_used = 0;
    }

    /// Look up a cached block layout, touching its LRU frame counter on hit.
    ///
    /// A lookup in the same frame that already inserted or hit this entry
    /// (for example pre-measurement followed by viewport paint) returns the
    /// cached layout without double-counting `stats.hits`.
    pub fn get(&mut self, key: &LayoutCacheKey, frame: u64) -> Option<Arc<CachedBlockLayout>> {
        if let Some(entry) = self.entries.get_mut(&key.block_id)
            && entry.key == *key
        {
            if entry.last_used_frame < frame {
                entry.last_used_frame = frame;
                self.stats.hits = self.stats.hits.saturating_add(1);
            }
            return Some(Arc::clone(&entry.layout));
        }
        None
    }

    /// Return the previous layout for `key.block_id` when only `content_hash`
    /// changed (all other [`LayoutInputs`] match), allowing a streaming block
    /// update to reuse unchanged prefix galleys without re-shaping them.
    #[must_use]
    pub fn get_for_streaming_reuse(&self, key: &LayoutCacheKey) -> Option<Arc<CachedBlockLayout>> {
        let entry = self.entries.get(&key.block_id)?;
        if entry.key.inputs.same_layout_context(&key.inputs) {
            Some(Arc::clone(&entry.layout))
        } else {
            None
        }
    }

    /// A terminal repaint can move a growing reply to a different absolute line.
    /// Keep one ID, without pinning its layout or treating it as a block hit.
    pub(super) fn note_reply_tail(&mut self, key: &LayoutCacheKey) -> Option<Arc<CachedBlockLayout>> {
        let block_id = self.measured_reply_tail.replace(key.block_id)?;
        if block_id == key.block_id {
            return None;
        }
        self.get_for_streaming_reuse(&LayoutCacheKey { block_id, ..*key })
    }

    /// Inspect the cached layout for `block_id` without touching LRU counters.
    #[cfg(test)]
    #[must_use]
    pub fn peek(&self, block_id: BlockId) -> Option<Arc<CachedBlockLayout>> {
        self.entries.get(&block_id).map(|entry| Arc::clone(&entry.layout))
    }

    /// Record a cache miss and insert the freshly built layout, replacing any
    /// previous entry for `key.block_id` immediately and evicting LRU entries
    /// from earlier frames until both entry-count and estimated-byte bounds are
    /// satisfied (or no earlier-frame entries remain).
    ///
    /// Entries used in `frame` are never evicted, so a visible set that exceeds
    /// the entry-count or byte budget stays warm across frames instead of
    /// thrashing.
    pub fn insert(&mut self, key: LayoutCacheKey, layout: CachedBlockLayout, frame: u64) {
        self.stats.misses = self.stats.misses.saturating_add(1);
        let new_bytes = layout.estimated_bytes();

        if let Some(old) = self.entries.remove(&key.block_id) {
            self.approx_bytes_used = self.approx_bytes_used.saturating_sub(old.approx_bytes);
        }

        self.evict_older_than(frame, 1, new_bytes);

        self.approx_bytes_used = self.approx_bytes_used.saturating_add(new_bytes);
        self.entries.insert(
            key.block_id,
            CacheEntry {
                key,
                layout: Arc::new(layout),
                approx_bytes: new_bytes,
                last_used_frame: frame,
            },
        );
    }

    /// Evict LRU entries not used in `frame` so the cache returns within its
    /// entry-count and byte budgets once an oversized visible set shrinks.
    pub fn trim_to_budget(&mut self, frame: u64) {
        self.evict_older_than(frame, 0, 0);
    }

    fn evict_older_than(&mut self, frame: u64, extra_entries: usize, extra_bytes: usize) {
        while !self.entries.is_empty()
            && (self.entries.len().saturating_add(extra_entries) > self.capacity
                || self.approx_bytes_used.saturating_add(extra_bytes) > self.max_bytes)
        {
            let Some(oldest_id) = self
                .entries
                .iter()
                .filter(|(_, value)| value.last_used_frame < frame)
                .min_by_key(|(_, value)| value.last_used_frame)
                .map(|(id, _)| *id)
            else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest_id) {
                self.approx_bytes_used = self.approx_bytes_used.saturating_sub(evicted.approx_bytes);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
            }
        }
    }
}

#[cfg(test)]
std::thread_local! {
    static CONTENT_HASH_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static CONTENT_HASH_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
fn record_content_hash(bytes: u64) {
    #[cfg(test)]
    {
        CONTENT_HASH_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
        CONTENT_HASH_BYTES.with(|total| total.set(total.get().saturating_add(bytes)));
    }
    #[cfg(not(test))]
    let _ = bytes;
}

#[cfg(test)]
pub fn reset_content_hash_count() {
    CONTENT_HASH_CALLS.with(|calls| calls.set(0));
    CONTENT_HASH_BYTES.with(|total| total.set(0));
}

#[cfg(test)]
#[must_use]
pub fn content_hash_count() -> u64 {
    CONTENT_HASH_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
#[must_use]
pub fn content_hash_bytes() -> u64 {
    CONTENT_HASH_BYTES.with(std::cell::Cell::get)
}

/// Compute a fast, deterministic 64-bit hash of an [`Inline`] slice.
#[must_use]
pub fn hash_inline_slice(tag: u8, inlines: &[Inline]) -> u64 {
    let mut h = Fnv64::new();
    h.write_u8(tag);
    hash_inlines(&mut h, inlines);
    h.finish_content()
}

/// Compute a fast, deterministic 64-bit hash of a code block's text and tokens.
#[must_use]
pub fn hash_code_content(text: &str, tokens: &[CodeToken]) -> u64 {
    let mut h = Fnv64::new();
    h.write_u8(14);
    h.write_str(text);
    h.write_usize(tokens.len());
    for token in tokens {
        hash_code_token(&mut h, token);
    }
    h.finish_content()
}

/// Compute a fast, deterministic 64-bit hash of a tagged string.
#[must_use]
pub fn hash_tagged_str(tag: u8, value: &str) -> u64 {
    let mut h = Fnv64::new();
    h.write_u8(tag);
    h.write_str(value);
    h.finish_content()
}

/// Compute a fast, deterministic 64-bit hash of a tagged `u64`.
#[must_use]
pub fn hash_tagged_u64(tag: u8, value: u64) -> u64 {
    let mut h = Fnv64::new();
    h.write_u8(tag);
    h.write_u64(value);
    h.finish_content()
}

/// Compute a fast, deterministic 64-bit hash of a [`BlockBody`].
#[cfg(test)]
#[must_use]
pub fn hash_block_body(body: &BlockBody) -> u64 {
    hash_block_body_meta(body).0
}

/// Compute a fast, deterministic 64-bit hash of a [`BlockBody`] together with
/// whether the block contains any [`Embed`] node, in a single pass.
#[must_use]
pub fn hash_block_body_meta(body: &BlockBody) -> (u64, bool) {
    let mut hasher = Fnv64::new();
    match body {
        BlockBody::Person(nodes) => {
            hasher.write_u8(1);
            hash_nodes(&mut hasher, nodes);
        }
        BlockBody::Agent(nodes) => {
            hasher.write_u8(2);
            hash_nodes(&mut hasher, nodes);
        }
        BlockBody::ToolRun(calls) => {
            hasher.write_u8(3);
            hasher.write_usize(calls.len());
            for call in calls {
                hash_tool_call(&mut hasher, call);
            }
        }
        BlockBody::Question(question) => {
            hasher.write_u8(4);
            hash_question(&mut hasher, question);
        }
        BlockBody::Divider(label) => {
            hasher.write_u8(5);
            hasher.write_str(label);
        }
        BlockBody::QuestionsWaiting(count) => {
            hasher.write_u8(6);
            hasher.write_u8(*count);
        }
    }
    let has_embed = hasher.has_embed;
    (hasher.finish_content(), has_embed)
}

fn hash_nodes(h: &mut Fnv64, nodes: &[Node]) {
    h.write_usize(nodes.len());
    for node in nodes {
        hash_node(h, node);
    }
}

fn hash_node(h: &mut Fnv64, node: &Node) {
    match node {
        Node::Paragraph(inlines) => {
            h.write_u8(10);
            hash_inlines(h, inlines);
        }
        Node::Heading { level, text } => {
            h.write_u8(11);
            h.write_u8(*level);
            hash_inlines(h, text);
        }
        Node::List { ordered, start, items } => {
            h.write_u8(12);
            h.write_u8(u8::from(*ordered));
            h.write_u64(*start);
            h.write_usize(items.len());
            for item in items {
                hash_list_item(h, item);
            }
        }
        Node::Quote(children) => {
            h.write_u8(13);
            hash_nodes(h, children);
        }
        Node::Code { language, text, tokens } => {
            h.write_u8(14);
            hash_opt_str(h, language.as_deref());
            h.write_str(text);
            h.write_usize(tokens.len());
            for token in tokens {
                hash_code_token(h, token);
            }
        }
        Node::Table { head, rows } => {
            h.write_u8(15);
            h.write_usize(head.len());
            for cell in head {
                hash_inlines(h, cell);
            }
            h.write_usize(rows.len());
            for row in rows {
                h.write_usize(row.len());
                for cell in row {
                    hash_inlines(h, cell);
                }
            }
        }
        Node::Embed(embed) => {
            h.has_embed = true;
            h.write_u8(16);
            hash_embed(h, embed);
        }
    }
}

fn hash_list_item(h: &mut Fnv64, item: &ListItem) {
    let task_tag = match item.task {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    h.write_u8(task_tag);
    hash_nodes(h, &item.nodes);
}

fn hash_inlines(h: &mut Fnv64, inlines: &[Inline]) {
    h.write_usize(inlines.len());
    for inline in inlines {
        h.write_str(&inline.text);
        h.write_u8(inline.style.bits());
        hash_opt_str(h, inline.link.as_deref());
    }
}

fn hash_code_token(h: &mut Fnv64, token: &CodeToken) {
    h.write_u32(token.range.start);
    h.write_u32(token.range.end);
    h.write_u8(token.class as u8);
}

fn hash_embed(h: &mut Fnv64, embed: &Embed) {
    match &embed.kind {
        EmbedKind::Image => h.write_u8(1),
        EmbedKind::Other(kind) => {
            h.write_u8(2);
            h.write_str(kind);
        }
    }
    h.write_str(embed.asset.as_str());
    h.write_u32(embed.width);
    h.write_u32(embed.height);
    h.write_str(&embed.fallback);
}

fn hash_tool_call(h: &mut Fnv64, call: &ToolCall) {
    h.write_str(&call.name);
    h.write_str(&call.argument);
    h.write_usize(call.preview.len());
    for line in &call.preview {
        h.write_str(line);
    }
}

fn hash_question(h: &mut Fnv64, question: &Question) {
    h.write_str(&question.title);
    hash_opt_str(h, question.prompt.as_deref());
    h.write_u8(u8::from(question.multi_select));
    h.write_u8(u8::from(question.allow_free_text));
    h.write_usize(question.tabs.len());
    for tab in &question.tabs {
        h.write_str(&tab.title);
        h.write_u8(u8::from(tab.answered));
    }
    match question.active_tab {
        None => h.write_u8(0),
        Some(idx) => {
            h.write_u8(1);
            h.write_usize(idx);
        }
    }
    h.write_u8(question.focus as u8);
    h.write_usize(question.review.len());
    for item in &question.review {
        h.write_str(&item.question);
        h.write_str(&item.answer);
    }
    h.write_usize(question.options.len());
    for option in &question.options {
        hash_question_option(h, option);
    }
}

fn hash_question_option(h: &mut Fnv64, option: &QuestionOption) {
    h.write_str(&option.label);
    hash_opt_str(h, option.description.as_deref());
    h.write_u8(u8::from(option.selected));
}

fn hash_opt_str(h: &mut Fnv64, value: Option<&str>) {
    match value {
        None => h.write_u8(0),
        Some(s) => {
            h.write_u8(1);
            h.write_str(s);
        }
    }
}

struct Fnv64 {
    state: u64,
    has_embed: bool,
    #[cfg(test)]
    bytes_written: u64,
}

impl Fnv64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    const WORD_MIX: u64 = 0x517c_c1b7_2722_0a95;

    const fn new() -> Self {
        Self {
            state: Self::OFFSET_BASIS,
            has_embed: false,
            #[cfg(test)]
            bytes_written: 0,
        }
    }

    #[cfg(test)]
    #[inline]
    fn record_bytes(&mut self, count: u64) {
        self.bytes_written = self.bytes_written.saturating_add(count);
    }

    #[inline]
    fn write_word(&mut self, word: u64) {
        self.state = (self.state.rotate_left(5) ^ word).wrapping_mul(Self::WORD_MIX);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        #[cfg(test)]
        self.record_bytes(bytes.len() as u64);
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.write_word(u64::from_le_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut tail = 0u64;
            for (i, &byte) in rem.iter().enumerate() {
                tail |= u64::from(byte) << (i * 8);
            }
            self.write_word(tail ^ ((rem.len() as u64) << 56));
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        #[cfg(test)]
        self.record_bytes(1);
        self.state ^= u64::from(value);
        self.state = self.state.wrapping_mul(Self::PRIME);
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        #[cfg(test)]
        self.record_bytes(4);
        self.write_word(u64::from(value));
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        #[cfg(test)]
        self.record_bytes(8);
        self.write_word(value);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        #[cfg(test)]
        self.record_bytes(8);
        self.write_word(value as u64);
    }

    #[inline]
    fn write_str(&mut self, value: &str) {
        self.write_usize(value.len());
        self.write_bytes(value.as_bytes());
    }

    const fn finish(self) -> u64 {
        self.state
    }

    fn finish_content(self) -> u64 {
        #[cfg(test)]
        record_content_hash(self.bytes_written);
        #[cfg(not(test))]
        record_content_hash(0);
        self.state
    }
}
