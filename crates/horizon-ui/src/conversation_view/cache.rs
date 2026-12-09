//! Bounded per-block layout cache and deterministic content hashing.
//!
//! Each block's shaped `egui::Galley`s are keyed by `(BlockId, content_hash,
//! width_px, zoom_key, theme, expanded)` so unchanged blocks pay zero text
//! layout work across frames and streaming updates only re-layout the changed
//! tail block.

use std::collections::HashMap;
use std::sync::Arc;

use egui::Galley;
use horizon_conversation::{
    BlockBody, BlockId, CodeToken, Embed, EmbedKind, Inline, ListItem, Node, Question, QuestionOption, ToolCall,
};

use crate::theme::ResolvedTheme;

/// Default maximum number of block layout entries kept in memory.
pub const DEFAULT_CACHE_CAPACITY: usize = 256;

/// Character-index range of an `https` hyperlink inside a laid-out galley.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub char_start: usize,
    pub char_end: usize,
    pub url: String,
}

/// One cached text galley plus its clickable `https` link spans.
#[derive(Clone)]
pub struct CachedTextGalley {
    pub galley: Arc<Galley>,
    pub links: Vec<LinkSpan>,
}

/// Cache key identifying one shaped block at a specific width, zoom, theme,
/// and expansion state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutCacheKey {
    pub block_id: BlockId,
    pub content_hash: u64,
    pub width_px: u32,
    pub zoom_key: u32,
    pub theme: ResolvedTheme,
    pub expanded: bool,
}

/// Cached per-block shaped galleys, indexed in deterministic traversal order.
///
/// A block's render pass walks its nodes in the same order every frame, so
/// storing galleys in a flat `Vec` avoids nested `HashMap` lookups per node.
#[derive(Clone, Default)]
pub struct CachedBlockLayout {
    pub galleys: Vec<CachedTextGalley>,
    pub last_used_frame: u64,
}

/// Hit/miss counters for tests and performance diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Bounded LRU-evicting layout cache for conversation blocks.
pub struct BlockLayoutCache {
    capacity: usize,
    atlas_epoch: u64,
    entries: HashMap<LayoutCacheKey, CachedBlockLayout>,
    stats: LayoutCacheStats,
}

impl Default for BlockLayoutCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_CACHE_CAPACITY)
    }
}

impl BlockLayoutCache {
    /// Create a cache with at most `capacity` entries (clamped to at least 1).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            atlas_epoch: 0,
            entries: HashMap::with_capacity(cap.min(256)),
            stats: LayoutCacheStats::default(),
        }
    }

    /// Drop cached galleys if the underlying font atlas has been reset since
    /// the last frame.
    pub fn sync_atlas_epoch(&mut self, epoch: u64) {
        if self.atlas_epoch != epoch {
            self.entries.clear();
            self.atlas_epoch = epoch;
        }
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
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

    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Look up a cached block layout, touching its LRU frame counter on hit.
    pub fn get(&mut self, key: &LayoutCacheKey, frame: u64) -> Option<&CachedBlockLayout> {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used_frame = frame;
            self.stats.hits = self.stats.hits.saturating_add(1);
            return Some(entry);
        }
        None
    }

    /// Record a cache miss and insert the freshly built layout, evicting the
    /// least-recently-used entry if at capacity.
    pub fn insert(&mut self, key: LayoutCacheKey, mut layout: CachedBlockLayout, frame: u64) {
        self.stats.misses = self.stats.misses.saturating_add(1);
        layout.last_used_frame = frame;

        if !self.entries.contains_key(&key)
            && self.entries.len() >= self.capacity
            && let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, value)| value.last_used_frame)
                .map(|(k, _)| *k)
        {
            self.entries.remove(&oldest_key);
            self.stats.evictions = self.stats.evictions.saturating_add(1);
        }
        self.entries.insert(key, layout);
    }
}

/// Compute a fast, deterministic 64-bit FNV-1a hash of a [`BlockBody`].
#[must_use]
pub fn hash_block_body(body: &BlockBody) -> u64 {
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
    }
    hasher.finish()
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

struct Fnv64(u64);

impl Fnv64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    const fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.write_bytes(&[value]);
    }

    fn write_u32(&mut self, value: u32) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn write_str(&mut self, value: &str) {
        self.write_usize(value.len());
        self.write_bytes(value.as_bytes());
    }

    const fn finish(self) -> u64 {
        self.0
    }
}
