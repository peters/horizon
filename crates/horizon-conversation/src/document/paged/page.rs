//! Individual parsed history page representation, page-level parsing, and
//! prefix eviction helpers.

use std::collections::HashSet;

use crate::model::{AgentKind, AssetRef, Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Node};
use crate::reader::{
    RawBlockContent, RawDocument, ReaderLimits, ReaderStability, TerminalLine, TerminalLines, read_with_stability,
    read_with_stability_for_older_page,
};

use super::{CONVERSATION_CLEARED_LABEL, LineRange, MAX_HISTORY_PAGE_LINES, PageWindowEntry};
use crate::document::{SentFilesByBlock, build_from_raw_with_kind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageRole {
    Older { sentinel_matched_person: bool },
    Tail,
}

/// One parsed page of a [`super::PagedDocument`], carrying its line range,
/// blocks, stability metadata, and boundary flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryPage {
    pub(crate) range: LineRange,
    pub(crate) doc: ConversationDocument,
    pub(crate) role: PageRole,
    pub(crate) truncated_turn: bool,
    pub(crate) embed_count: usize,
    pub(crate) clear_divider_line: Option<u64>,
    pub(crate) stability: ReaderStability,
    pub(crate) sent_files_by_block: SentFilesByBlock,
    tool_lines: Vec<u64>,
}

impl HistoryPage {
    /// Absolute terminal line range covered by this page.
    #[must_use]
    pub const fn range(&self) -> LineRange {
        self.range
    }

    /// Whether this page is the live tail page.
    #[must_use]
    pub const fn is_tail(&self) -> bool {
        matches!(self.role, PageRole::Tail)
    }

    /// Whether a single turn or cross-edge reparse exceeded
    /// [`MAX_HISTORY_PAGE_LINES`] and was split at the line bound.
    #[must_use]
    pub const fn truncated_turn(&self) -> bool {
        self.truncated_turn
    }

    /// Whether this page contains a proved `Conversation cleared` divider.
    #[must_use]
    pub const fn has_clear_divider(&self) -> bool {
        self.clear_divider_line.is_some()
    }

    pub(crate) const fn clear_divider_line(&self) -> Option<u64> {
        self.clear_divider_line
    }

    /// Whether an older page's trailing boundary sentinel parsed cleanly as a
    /// `BlockBody::Person` block at `range().end_line` (`false` when no
    /// trailing sentinel was supplied or on a tail page).
    #[must_use]
    pub const fn sentinel_matched_person(&self) -> bool {
        match self.role {
            PageRole::Older {
                sentinel_matched_person,
            } => sentinel_matched_person,
            PageRole::Tail => false,
        }
    }

    /// Blocks belonging to this page, in strictly ascending [`crate::BlockId`] order.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.doc.blocks
    }

    /// Absolute command header lines in this page, excluding any trimmed rows.
    /// The shared document groups calls and keeps only each group's first line.
    pub fn tool_lines(&self) -> impl Iterator<Item = u64> + '_ {
        self.tool_lines
            .iter()
            .copied()
            .filter(|&line| self.range.contains_line(line))
    }

    /// Underlying parsed [`ConversationDocument`] for this page.
    #[must_use]
    pub const fn document(&self) -> &ConversationDocument {
        &self.doc
    }

    /// Consume this page and return its [`ConversationDocument`].
    #[must_use]
    pub fn into_document(self) -> ConversationDocument {
        self.doc
    }

    /// Return the absolute line of the first `BlockBody::Person` block in this
    /// page, if any.
    #[must_use]
    pub fn first_turn_boundary_line(&self) -> Option<u64> {
        first_turn_boundary_line(&self.doc)
    }

    /// Window descriptor for [`super::select_pages_to_release`].
    #[must_use]
    pub const fn window_entry(&self) -> PageWindowEntry {
        PageWindowEntry {
            range: self.range,
            is_tail: self.is_tail(),
        }
    }

    pub(crate) fn mark_as_older(&mut self) {
        if matches!(self.role, PageRole::Tail) {
            self.role = PageRole::Older {
                sentinel_matched_person: false,
            };
        }
    }

    pub(crate) const fn mark_as_tail(&mut self) {
        self.role = PageRole::Tail;
    }

    pub(crate) fn has_person_at(&self, line: u64) -> bool {
        self.doc
            .blocks
            .binary_search_by_key(&line, |block| block.id.line())
            .is_ok_and(|idx| matches!(self.doc.blocks[idx].body, BlockBody::Person(_)))
    }

    /// Whether the lines before `line` can move to the page on the left without
    /// the loss of a row that only this page shows.
    pub(crate) fn can_start_at(&self, line: u64) -> bool {
        let next = self.doc.blocks.partition_point(|block| block.id.line() < line);
        next == 0 || self.doc.blocks.get(next).is_some_and(|block| block.id.line() == line)
    }

    pub(crate) fn trim_blocks_before(&mut self, min_line: u64) -> bool {
        let first_keep = self.doc.blocks.partition_point(|block| block.id.line() < min_line);
        let range_moved = min_line > self.range.start_line;
        if range_moved && self.has_person_at(min_line) {
            self.stability.layout.has_table_at_start = false;
        }
        if first_keep == 0 {
            if range_moved {
                self.range = LineRange::new(min_line.min(self.range.end_line), self.range.end_line);
            }
            return false;
        }
        let dropped_agent = self.doc.blocks[..first_keep]
            .iter()
            .any(|block| matches!(block.body, BlockBody::Agent(_)));
        self.doc.blocks.drain(..first_keep);
        self.range = LineRange::new(min_line.min(self.range.end_line), self.range.end_line);
        if dropped_agent {
            self.sent_files_by_block.retain(|(id, _)| id.line() >= min_line);
            rebuild_sent_files_from_blocks(&mut self.doc.agent_sent_files, &self.sent_files_by_block);
        }
        self.embed_count = count_doc_embeds(&self.doc);
        if self.is_tail() {
            self.doc.has_conversation_form = retains_conversation(&self.doc, &self.doc.blocks);
        } else {
            self.doc.has_conversation_form = !self.doc.blocks.is_empty();
        }
        self.clear_divider_line = find_clear_divider_line(&self.doc.blocks);
        self.stability.turn_keys.retain(|key| key.start_line >= min_line);
        true
    }

    pub(crate) fn trim_blocks_at_or_after(&mut self, max_line_excl: u64) -> bool {
        let keep_len = self.doc.blocks.partition_point(|block| block.id.line() < max_line_excl);
        let range_moved = max_line_excl < self.range.end_line;
        if keep_len == self.doc.blocks.len() {
            if range_moved {
                self.range = LineRange::new(self.range.start_line, max_line_excl.max(self.range.start_line));
            }
            return false;
        }
        let dropped_agent = self.doc.blocks[keep_len..]
            .iter()
            .any(|block| matches!(block.body, BlockBody::Agent(_)));
        self.doc.blocks.truncate(keep_len);
        self.range = LineRange::new(self.range.start_line, max_line_excl.max(self.range.start_line));
        if dropped_agent {
            self.sent_files_by_block.retain(|(id, _)| id.line() < max_line_excl);
            rebuild_sent_files_from_blocks(&mut self.doc.agent_sent_files, &self.sent_files_by_block);
        }
        self.embed_count = count_doc_embeds(&self.doc);
        if self.is_tail() {
            self.doc.has_conversation_form = retains_conversation(&self.doc, &self.doc.blocks);
        } else {
            self.doc.has_conversation_form = !self.doc.blocks.is_empty();
        }
        self.clear_divider_line = find_clear_divider_line(&self.doc.blocks);
        self.stability.turn_keys.retain(|key| key.start_line < max_line_excl);
        true
    }
}

/// Return the absolute terminal line of the first `BlockBody::Person` turn
/// boundary in `doc`, if any.
#[must_use]
pub fn first_turn_boundary_line(doc: &ConversationDocument) -> Option<u64> {
    doc.blocks
        .iter()
        .find(|block| matches!(block.body, BlockBody::Person(_)))
        .map(|block| block.id.line())
}

fn tool_lines(raw: &RawDocument) -> Vec<u64> {
    raw.blocks
        .iter()
        .filter_map(|block| matches!(block.content, RawBlockContent::Tool { .. }).then_some(block.id))
        .collect()
}

/// Parse the live tail slice `tail_lines` into a [`HistoryPage`] carrying its
/// [`ReaderStability`] metadata.
#[must_use]
pub fn parse_tail_history_page(kind: AgentKind, tail_lines: &TerminalLines) -> HistoryPage {
    let slice_start = tail_lines.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
    let window_base = tail_lines.base_line.saturating_add(slice_start as u64);
    let window_end = tail_lines.base_line.saturating_add(tail_lines.lines.len() as u64);
    let (raw, stability) = read_with_stability(kind, tail_lines);
    let (doc, sent_files_by_block) = build_from_raw_with_kind(kind, &raw, Some(tail_lines), None);
    let clear_divider_line = find_clear_divider_line(&doc.blocks);
    let embed_count = count_doc_embeds(&doc);
    HistoryPage {
        range: LineRange::new(window_base, window_end),
        doc,
        role: PageRole::Tail,
        truncated_turn: false,
        embed_count,
        clear_divider_line,
        stability,
        sent_files_by_block,
        tool_lines: tool_lines(&raw),
    }
}

/// Parse one older slice of terminal lines ending immediately before
/// `join_before_line`.
///
/// When `trailing_sentinel` is provided (the `BlockBody::Person` line at
/// `join_before_line`), it is appended as a sentinel during parsing so agent
/// tail-trimming rules do not strip the end of the preceding turn. Every block
/// at or after `join_before_line` is dropped from the returned page, and
/// [`HistoryPage::sentinel_matched_person`] records whether the sentinel parsed
/// cleanly as a `BlockBody::Person` block at `join_before_line`.
#[must_use]
pub fn parse_older_history_page(
    kind: AgentKind,
    older_lines: &TerminalLines,
    trailing_sentinel: Option<&TerminalLine>,
    join_before_line: u64,
) -> HistoryPage {
    let clamped_len = older_lines.lines.len().min(MAX_HISTORY_PAGE_LINES);
    let drop_prefix = older_lines.lines.len().saturating_sub(clamped_len);
    let page_base = older_lines.base_line.saturating_add(drop_prefix as u64);

    let mut combined_lines = Vec::with_capacity(clamped_len + usize::from(trailing_sentinel.is_some()));
    combined_lines.extend(older_lines.lines[drop_prefix..].iter().cloned());
    if drop_prefix > 0
        && let Some(first) = combined_lines.first_mut()
    {
        first.mark_preceded();
    }
    if let Some(sentinel) = trailing_sentinel {
        combined_lines.push(sentinel.clone());
    }

    let input = TerminalLines {
        base_line: page_base,
        lines: combined_lines,
    };
    let (mut raw, stability) = read_with_stability_for_older_page(kind, &input, trailing_sentinel.is_some());
    // At the read limit the lookahead row can be a command instead of a
    // person. Drop it before grouping. Its group can start on this page.
    if trailing_sentinel.is_some()
        && let Some(index) = raw
            .blocks
            .iter()
            .position(|block| block.id == join_before_line && matches!(block.content, RawBlockContent::Tool { .. }))
    {
        raw.blocks.truncate(index);
    }
    let (mut doc, mut sent_files_by_block) = build_from_raw_with_kind(kind, &raw, Some(&input), None);

    let sentinel_matched_person = trailing_sentinel.is_some()
        && doc
            .blocks
            .last()
            .is_some_and(|block| block.id.line() == join_before_line && matches!(block.body, BlockBody::Person(_)));

    let end_line = page_base
        .saturating_add(clamped_len as u64)
        .min(join_before_line)
        .max(page_base);

    let had_agent_after = doc
        .blocks
        .iter()
        .any(|block| block.id.line() >= end_line && matches!(block.body, BlockBody::Agent(_)));
    doc.blocks.retain(|block| block.id.line() < end_line);
    if had_agent_after {
        sent_files_by_block.retain(|(id, _)| id.line() < end_line);
        rebuild_sent_files_from_blocks(&mut doc.agent_sent_files, &sent_files_by_block);
    }
    doc.status = None;
    doc.queued_previews.clear();
    doc.permission_prompt = None;
    doc.has_conversation_form = !doc.blocks.is_empty();

    let clear_divider_line = find_clear_divider_line(&doc.blocks);
    let embed_count = count_doc_embeds(&doc);

    HistoryPage {
        range: LineRange::new(page_base, end_line),
        doc,
        role: PageRole::Older {
            sentinel_matched_person,
        },
        truncated_turn: false,
        embed_count,
        clear_divider_line,
        stability,
        sent_files_by_block,
        tool_lines: tool_lines(&raw),
    }
}

/// Remove blocks whose starting line is strictly older than `min_surviving_line`
/// (for example when terminal scrollback evicts the oldest lines).
///
/// Returns `Some(updated)` with an incremented revision if at least one block
/// was removed, or `None` if all blocks survived.
#[must_use]
pub fn evict_blocks_before(doc: &ConversationDocument, min_surviving_line: u64) -> Option<ConversationDocument> {
    let first_keep = doc.blocks.partition_point(|block| block.id.line() < min_surviving_line);
    if first_keep == 0 {
        return None;
    }
    let dropped_agent = doc.blocks[..first_keep]
        .iter()
        .any(|block| matches!(block.body, BlockBody::Agent(_)));
    let blocks = doc.blocks[first_keep..].to_vec();
    let mut agent_sent_files = doc.agent_sent_files.clone();
    if dropped_agent {
        prune_sent_files_to_blocks(&mut agent_sent_files, &blocks);
    }
    Some(ConversationDocument {
        has_conversation_form: retains_conversation(doc, &blocks),
        blocks,
        status: doc.status.clone(),
        queued_previews: doc.queued_previews.clone(),
        revision: doc.revision.saturating_add(1),
        agent_sent_files,
        permission_prompt: doc.permission_prompt.clone(),
    })
}

fn retains_conversation(doc: &ConversationDocument, blocks: &[Block]) -> bool {
    doc.has_conversation_form
        && (!blocks.is_empty()
            || doc.status.is_some()
            || doc.permission_prompt.is_some()
            || !doc.queued_previews.is_empty())
}

fn find_clear_divider_line(blocks: &[Block]) -> Option<u64> {
    blocks
        .iter()
        .rev()
        .find(|block| matches!(&block.body, BlockBody::Divider(label) if label == CONVERSATION_CLEARED_LABEL))
        .map(|block| block.id.line())
}

fn rebuild_sent_files_from_blocks(out: &mut Vec<AssetRef>, by_block: &[(BlockId, Vec<AssetRef>)]) {
    out.clear();
    let mut seen: HashSet<&str> = HashSet::new();
    for (_, files) in by_block {
        for asset in files {
            if out.len() >= DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
                return;
            }
            if seen.insert(asset.as_str()) {
                out.push(asset.clone());
            }
        }
    }
}

fn prune_sent_files_to_blocks(sent_files: &mut Vec<AssetRef>, blocks: &[Block]) {
    if sent_files.is_empty() {
        return;
    }
    let mut present: HashSet<&str> = HashSet::new();
    for block in blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            collect_node_embed_assets(nodes, &mut present);
        }
    }
    sent_files.retain(|asset| present.contains(asset.as_str()));
}

fn collect_node_embed_assets<'a>(nodes: &'a [Node], out: &mut HashSet<&'a str>) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                out.insert(embed.asset.as_str());
            }
            Node::Quote(children) => collect_node_embed_assets(children, out),
            Node::List { items, .. } => {
                for item in items {
                    collect_node_embed_assets(&item.nodes, out);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

fn count_doc_embeds(doc: &ConversationDocument) -> usize {
    doc.blocks.iter().map(count_block_embeds).sum()
}

fn count_block_embeds(block: &Block) -> usize {
    match &block.body {
        BlockBody::Person(nodes) | BlockBody::Agent(nodes) => count_nodes_embeds(nodes),
        BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => 0,
    }
}

fn count_nodes_embeds(nodes: &[Node]) -> usize {
    let mut total = 0usize;
    for node in nodes {
        match node {
            Node::Embed(_) => total = total.saturating_add(1),
            Node::Quote(children) => total = total.saturating_add(count_nodes_embeds(children)),
            Node::List { items, .. } => {
                for item in items {
                    total = total.saturating_add(count_nodes_embeds(&item.nodes));
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BlockId, Inline, InlineStyle, StatusLine};

    #[test]
    fn evict_blocks_before_drops_only_evicted_prefix_and_bumps_revision() {
        let make_block = |id: u64| Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: format!("Block {id}"),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        };
        let doc = ConversationDocument::from_stream_parts(
            true,
            (10..20).map(make_block).collect(),
            Some(StatusLine {
                text: "Worked for 2s".to_owned(),
            }),
            3,
            Vec::new(),
            vec!["next".into()],
        );
        assert!(evict_blocks_before(&doc, 10).is_none());
        let evicted = evict_blocks_before(&doc, 14).expect("prefix should be evicted");
        assert_eq!(evicted.revision, 4);
        assert_eq!(evicted.blocks.len(), 6);
        assert_eq!(evicted.blocks[0].id, BlockId::new(14));
        assert_eq!(evicted.status, doc.status);
        assert_eq!(evicted.queued_previews, doc.queued_previews);
    }
}
