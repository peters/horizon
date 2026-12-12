//! Pure pipeline from terminal lines (or a reader [`RawDocument`]) to a
//! validated [`ConversationDocument`].
//!
//! Runs on a worker thread with no UI or I/O:
//! `TerminalLines -> reader::read -> Horizon Markdown -> typed Blocks`.

mod incremental;
mod paged;
mod prose;
mod question;
mod reply_memory;
mod table;

pub use incremental::IncrementalDocumentBuilder;
pub use paged::{
    CONVERSATION_HISTORY_PAGE_LINES, HistoryPage, LineRange, MAX_HISTORY_PAGE_LINES, MAX_LOADED_HISTORY_PAGES,
    PageWindowEntry, PagedDocument, ReparseReason, build_paged_document, build_paged_history, check_page_join,
    evict_blocks_before, first_turn_boundary_line, parse_older_history_page, parse_tail_history_page,
    select_pages_to_release,
};

use std::collections::HashSet;

use crate::embeds;
use crate::markdown::parse::truncate_utf8;
use crate::model::{
    AgentKind, AssetRef, Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, DocumentLimits,
    Embed, Node, PERSON_SHELL_TOOL_NAME, PermissionPrompt, StatusLine, ToolCall,
};
use crate::reader::layout::CODE_MARK;
use crate::reader::{
    OpenReply, RawBlockContent, RawDocument, ReaderStability, TerminalLines, read, read_with_stability,
    read_with_stability_for_older_page, read_with_stability_with_min_width,
};

pub(crate) type SentFilesByBlock = Vec<(BlockId, Vec<AssetRef>)>;

/// Read `input` for `kind`, format structured Markdown, and build a validated
/// [`ConversationDocument`].
///
/// When `previous` is provided, [`ConversationDocument::revision`] increments
/// by one if the document content changed and stays the same otherwise.
/// Unchanged blocks above the first changed line keep their [`BlockId`] and
/// equal content.
#[must_use]
pub fn build(kind: AgentKind, input: &TerminalLines, previous: Option<&ConversationDocument>) -> ConversationDocument {
    let raw = read(kind, input);
    build_from_raw_with_kind(kind, &raw, previous).0
}

#[must_use]
pub(crate) fn build_with_stability(
    kind: AgentKind,
    input: &TerminalLines,
    previous: Option<&ConversationDocument>,
) -> (ConversationDocument, ReaderStability) {
    let (doc, stability, _) = build_with_stability_and_sent_files(kind, input, previous);
    (doc, stability)
}

#[must_use]
pub(crate) fn build_with_stability_min_width(
    kind: AgentKind,
    input: &TerminalLines,
    min_window_width: usize,
) -> (ConversationDocument, ReaderStability) {
    let (raw, stability) = read_with_stability_with_min_width(kind, input, false, min_window_width, None);
    let (doc, _) = build_from_raw_with_kind(kind, &raw, None);
    (doc, stability)
}

/// Build with the reply that continues from above the parse window.
#[must_use]
pub(crate) fn build_with_open_reply(
    kind: AgentKind,
    input: &TerminalLines,
    previous: Option<&ConversationDocument>,
    open_reply: OpenReply,
) -> (ConversationDocument, ReaderStability) {
    let (raw, stability) = read_with_stability_with_min_width(kind, input, false, 0, Some(open_reply));
    let (doc, _) = build_from_raw_with_kind(kind, &raw, previous);
    (doc, stability)
}

#[must_use]
pub(crate) fn build_with_stability_and_sent_files(
    kind: AgentKind,
    input: &TerminalLines,
    previous: Option<&ConversationDocument>,
) -> (ConversationDocument, ReaderStability, SentFilesByBlock) {
    let (raw, stability) = read_with_stability(kind, input);
    let (doc, sent_files_by_block) = build_from_raw_with_kind(kind, &raw, previous);
    (doc, stability, sent_files_by_block)
}

#[must_use]
pub(crate) fn build_older_page_with_stability_and_sent_files(
    kind: AgentKind,
    input: &TerminalLines,
    has_trailing_sentinel: bool,
) -> (ConversationDocument, ReaderStability, SentFilesByBlock) {
    let (raw, stability) = read_with_stability_for_older_page(kind, input, has_trailing_sentinel);
    let (doc, sent_files_by_block) = build_from_raw_with_kind(kind, &raw, None);
    (doc, stability, sent_files_by_block)
}

/// Convert a reader [`RawDocument`] into a validated [`ConversationDocument`].
///
/// Every limit in [`DocumentLimits`] is enforced by cutting, so validation
/// never fails and this function never panics.
#[must_use]
pub fn build_from_raw(raw: &RawDocument, previous: Option<&ConversationDocument>) -> ConversationDocument {
    build_from_raw_with_kind(AgentKind::Claude, raw, previous).0
}

#[must_use]
pub(crate) fn collect_agent_sent_files(raw: &RawDocument) -> Vec<AssetRef> {
    if !raw.has_conversation_form {
        return Vec::new();
    }
    convert_blocks_with_sent_files(AgentKind::Claude, raw).agent_sent_files
}

fn build_from_raw_with_kind(
    kind: AgentKind,
    raw: &RawDocument,
    previous: Option<&ConversationDocument>,
) -> (ConversationDocument, SentFilesByBlock) {
    if !raw.has_conversation_form {
        let revision = next_revision(previous, false, &[], None, &[], None);
        return (
            ConversationDocumentBuilder::new(revision)
                .has_conversation_form(false)
                .build(),
            Vec::new(),
        );
    }

    let converted = convert_blocks_with_sent_files(kind, raw);
    let blocks = converted.blocks;
    let agent_sent_files = converted.agent_sent_files;
    let sent_files_by_block = converted.sent_files_by_block;
    let status = raw.status.as_ref().and_then(|st| {
        let trimmed = st.text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(StatusLine {
                text: truncate_utf8(trimmed, DocumentLimits::MAX_STATUS_BYTES).to_owned(),
            })
        }
    });
    let permission_prompt = raw.permission_prompt.clone();

    let revision = next_revision(
        previous,
        true,
        &blocks,
        status.as_ref(),
        &agent_sent_files,
        permission_prompt.as_ref(),
    );
    let mut builder = ConversationDocumentBuilder::new(revision)
        .has_conversation_form(true)
        .agent_sent_files(agent_sent_files);
    if let Some(status_line) = status {
        if let Ok(updated) = builder.status(status_line) {
            builder = updated;
        } else {
            debug_assert!(false, "clamped status line must satisfy DocumentLimits");
            return (
                ConversationDocumentBuilder::new(revision)
                    .has_conversation_form(true)
                    .build(),
                Vec::new(),
            );
        }
    }
    if let Some(prompt) = permission_prompt {
        if let Ok(updated) = builder.permission_prompt(prompt) {
            builder = updated;
        } else {
            debug_assert!(false, "clamped permission prompt must satisfy DocumentLimits");
            return (
                ConversationDocumentBuilder::new(revision)
                    .has_conversation_form(true)
                    .build(),
                Vec::new(),
            );
        }
    }

    for block in blocks {
        let push_result = builder.push_block(block);
        debug_assert!(
            push_result.is_ok(),
            "bounded block must satisfy DocumentLimits: {push_result:?}"
        );
    }

    (builder.build(), sent_files_by_block)
}

fn next_revision(
    previous: Option<&ConversationDocument>,
    has_conversation_form: bool,
    blocks: &[Block],
    status: Option<&StatusLine>,
    agent_sent_files: &[crate::model::AssetRef],
    permission_prompt: Option<&PermissionPrompt>,
) -> u64 {
    match previous {
        None => 1,
        Some(prev) => {
            let unchanged = prev.has_conversation_form == has_conversation_form
                && prev.blocks == blocks
                && prev.status.as_ref() == status
                && prev.agent_sent_files == agent_sent_files
                && prev.permission_prompt.as_ref() == permission_prompt;
            if unchanged {
                prev.revision
            } else {
                prev.revision.saturating_add(1)
            }
        }
    }
}

struct ConvertedBlocks {
    blocks: Vec<Block>,
    agent_sent_files: Vec<AssetRef>,
    sent_files_by_block: SentFilesByBlock,
}

struct BlockCollector {
    blocks: Vec<Block>,
    seen_ids: HashSet<BlockId>,
    max_seen_id: u64,
    remaining_doc_embeds: usize,
    agent_sent_files: Vec<AssetRef>,
    seen_sent_files: HashSet<String>,
    sent_files_by_block: SentFilesByBlock,
}

impl BlockCollector {
    fn with_capacity(cap: usize) -> Self {
        let bounded = cap.min(DocumentLimits::MAX_BLOCKS);
        Self {
            blocks: Vec::with_capacity(bounded),
            seen_ids: HashSet::with_capacity(bounded),
            max_seen_id: 0,
            remaining_doc_embeds: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            agent_sent_files: Vec::new(),
            seen_sent_files: HashSet::new(),
            sent_files_by_block: Vec::new(),
        }
    }

    fn push_block(&mut self, raw_id: u64, body: BlockBody) -> Option<BlockId> {
        if self.blocks.len() >= DocumentLimits::MAX_BLOCKS {
            return None;
        }
        let mut id = BlockId::new(raw_id);
        if self.seen_ids.contains(&id) {
            let next = self.max_seen_id.checked_add(1)?;
            id = BlockId::new(next);
        }
        self.seen_ids.insert(id);
        self.max_seen_id = self.max_seen_id.max(id.line());
        self.blocks.push(Block { id, body });
        Some(id)
    }

    fn record_sent_files(&mut self, block_id: BlockId, files: Vec<AssetRef>) {
        if files.is_empty() {
            return;
        }
        for asset in &files {
            if self.seen_sent_files.insert(asset.as_str().to_owned()) {
                self.agent_sent_files.push(asset.clone());
            }
        }
        self.sent_files_by_block.push((block_id, files));
    }

    fn finish(self) -> ConvertedBlocks {
        ConvertedBlocks {
            blocks: self.blocks,
            agent_sent_files: self.agent_sent_files,
            sent_files_by_block: self.sent_files_by_block,
        }
    }
}

fn convert_blocks_with_sent_files(kind: AgentKind, raw: &RawDocument) -> ConvertedBlocks {
    let mut out = BlockCollector::with_capacity(raw.blocks.len());
    let mut idx = 0usize;

    while idx < raw.blocks.len() && out.blocks.len() < DocumentLimits::MAX_BLOCKS {
        let raw_block = &raw.blocks[idx];
        match &raw_block.content {
            RawBlockContent::Person { paragraphs } => {
                let mut nodes = prose::person_nodes(kind, paragraphs, out.remaining_doc_embeds);
                trim_embeds_to_budget(&mut nodes, &mut out.remaining_doc_embeds);
                if !nodes.is_empty() {
                    let _ = out.push_block(raw_block.id, BlockBody::Person(nodes));
                }
                idx += 1;
            }
            RawBlockContent::Agent {
                paragraphs,
                is_monospace,
            } => {
                let agent = prose::agent_nodes(paragraphs, *is_monospace, &mut out.remaining_doc_embeds);
                if !agent.nodes.is_empty()
                    && let Some(block_id) = out.push_block(raw_block.id, BlockBody::Agent(agent.nodes))
                {
                    out.record_sent_files(block_id, agent.sent_files);
                }
                idx += 1;
            }
            RawBlockContent::Tool { .. } | RawBlockContent::Result { .. } => {
                let first_id = raw_block.id;
                let (calls, last_tool_id) = collect_tool_run(&raw.blocks, &mut idx);
                if !calls.is_empty() {
                    let tool_embeds = collect_tool_run_embeds(kind, &calls, &mut out.remaining_doc_embeds);
                    let _ = out.push_block(first_id, BlockBody::ToolRun(calls));
                    if !tool_embeds.is_empty() {
                        let embed_nodes = tool_embeds.into_iter().map(Node::Embed).collect();
                        let _ = out.push_block(last_tool_id, BlockBody::Agent(embed_nodes));
                    }
                }
            }
            RawBlockContent::Question(state) => {
                let q = question::convert_question(state);
                let _ = out.push_block(raw_block.id, BlockBody::Question(q));
                idx += 1;
            }
            RawBlockContent::Divider(label) => {
                let bounded = truncate_utf8(label.trim(), DocumentLimits::MAX_STATUS_BYTES).to_owned();
                if !bounded.is_empty() {
                    let _ = out.push_block(raw_block.id, BlockBody::Divider(bounded));
                }
                idx += 1;
            }
        }
    }

    out.finish()
}

fn collect_tool_run(raw_blocks: &[crate::reader::RawBlock], idx: &mut usize) -> (Vec<ToolCall>, u64) {
    let mut last_tool_id = raw_blocks[*idx].id;
    let mut calls: Vec<ToolCall> = Vec::new();
    while *idx < raw_blocks.len() {
        match &raw_blocks[*idx].content {
            RawBlockContent::Tool { name, argument, .. } => {
                last_tool_id = raw_blocks[*idx].id;
                if calls.len() < DocumentLimits::MAX_TOOL_CALLS_PER_RUN {
                    calls.push(ToolCall {
                        name: truncate_utf8(name, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
                        argument: truncate_utf8(argument, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
                        preview: Vec::new(),
                    });
                }
                *idx += 1;
            }
            RawBlockContent::Result { plain_lines, .. } => {
                last_tool_id = raw_blocks[*idx].id;
                if calls.is_empty() && calls.len() < DocumentLimits::MAX_TOOL_CALLS_PER_RUN {
                    calls.push(ToolCall {
                        name: String::new(),
                        argument: String::new(),
                        preview: Vec::new(),
                    });
                }
                if let Some(last_call) = calls.last_mut() {
                    append_preview_lines(&mut last_call.preview, plain_lines);
                }
                *idx += 1;
            }
            _ => break,
        }
    }
    (calls, last_tool_id)
}

fn append_preview_lines(preview: &mut Vec<String>, plain_lines: &[String]) {
    for line in plain_lines {
        if preview.len() >= DocumentLimits::MAX_TOOL_PREVIEW_LINES {
            break;
        }
        let cleaned = strip_code_mark(line);
        preview.push(truncate_utf8(&cleaned, DocumentLimits::MAX_TEXT_BYTES).to_owned());
    }
}

fn strip_code_mark(line: &str) -> String {
    if !line.contains(CODE_MARK) {
        return line.to_owned();
    }
    line.chars().filter(|&ch| ch != CODE_MARK).collect()
}

fn collect_tool_run_embeds(kind: AgentKind, calls: &[ToolCall], remaining_doc_embeds: &mut usize) -> Vec<Embed> {
    let block_budget = (*remaining_doc_embeds).min(DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    if block_budget == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for call in calls {
        if out.len() >= block_budget {
            break;
        }
        // Image paths in the person's shell session do not belong to an agent reply.
        if kind == AgentKind::Claude && call.name == PERSON_SHELL_TOOL_NAME {
            continue;
        }
        for embed in embeds::find_embeds_in_tool_call(call, block_budget - out.len()) {
            if seen.insert(embed.asset.as_str().to_owned()) {
                out.push(embed);
                if out.len() >= block_budget {
                    break;
                }
            }
        }
    }
    *remaining_doc_embeds = remaining_doc_embeds.saturating_sub(out.len());
    out
}

fn trim_embeds_to_budget(nodes: &mut Vec<Node>, remaining_doc_embeds: &mut usize) {
    let mut block_remaining = (*remaining_doc_embeds).min(DocumentLimits::MAX_EMBEDS_PER_BLOCK);
    trim_embeds_recursive(nodes, &mut block_remaining, remaining_doc_embeds);
}

pub(super) fn trim_embeds_recursive(nodes: &mut Vec<Node>, block_remaining: &mut usize, doc_remaining: &mut usize) {
    nodes.retain_mut(|node| match node {
        Node::Embed(_) => {
            if *block_remaining > 0 && *doc_remaining > 0 {
                *block_remaining -= 1;
                *doc_remaining -= 1;
                true
            } else {
                false
            }
        }
        Node::Quote(children) => {
            trim_embeds_recursive(children, block_remaining, doc_remaining);
            true
        }
        Node::List { items, .. } => {
            for item in items {
                trim_embeds_recursive(&mut item.nodes, block_remaining, doc_remaining);
            }
            true
        }
        Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => true,
    });
}
