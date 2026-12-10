//! Pure pipeline from terminal lines (or a reader [`RawDocument`]) to a
//! validated [`ConversationDocument`].
//!
//! Runs on a worker thread with no UI or I/O:
//! `TerminalLines -> reader::read -> Horizon Markdown -> typed Blocks`.

mod incremental;
mod paged;
mod prose;
mod question;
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
    AgentKind, Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, DocumentLimits, Embed,
    Node, PermissionPrompt, StatusLine, ToolCall,
};
use crate::reader::layout::CODE_MARK;
use crate::reader::{RawBlockContent, RawDocument, ReaderStability, TerminalLines, read, read_with_stability};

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
    build_from_raw_with_kind(kind, &raw, previous)
}

#[must_use]
pub(crate) fn build_with_stability(
    kind: AgentKind,
    input: &TerminalLines,
    previous: Option<&ConversationDocument>,
) -> (ConversationDocument, ReaderStability) {
    let (raw, stability) = read_with_stability(kind, input);
    (build_from_raw_with_kind(kind, &raw, previous), stability)
}

/// Convert a reader [`RawDocument`] into a validated [`ConversationDocument`].
///
/// Every limit in [`DocumentLimits`] is enforced by cutting, so validation
/// never fails and this function never panics.
#[must_use]
pub fn build_from_raw(raw: &RawDocument, previous: Option<&ConversationDocument>) -> ConversationDocument {
    build_from_raw_with_kind(AgentKind::Claude, raw, previous)
}

fn build_from_raw_with_kind(
    kind: AgentKind,
    raw: &RawDocument,
    previous: Option<&ConversationDocument>,
) -> ConversationDocument {
    if !raw.has_conversation_form {
        let revision = next_revision(previous, false, &[], None, &[], None);
        return ConversationDocumentBuilder::new(revision)
            .has_conversation_form(false)
            .build();
    }

    let blocks = convert_blocks(kind, raw);
    let agent_sent_files = embeds::collect_agent_sent_files(raw);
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
            return ConversationDocumentBuilder::new(revision)
                .has_conversation_form(true)
                .build();
        }
    }
    if let Some(prompt) = permission_prompt {
        if let Ok(updated) = builder.permission_prompt(prompt) {
            builder = updated;
        } else {
            debug_assert!(false, "clamped permission prompt must satisfy DocumentLimits");
            return ConversationDocumentBuilder::new(revision)
                .has_conversation_form(true)
                .build();
        }
    }

    for block in blocks {
        let push_result = builder.push_block(block);
        debug_assert!(
            push_result.is_ok(),
            "bounded block must satisfy DocumentLimits: {push_result:?}"
        );
    }

    builder.build()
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

fn push_unique_block(
    blocks: &mut Vec<Block>,
    seen_ids: &mut HashSet<BlockId>,
    max_seen_id: &mut u64,
    raw_id: u64,
    body: BlockBody,
) {
    if blocks.len() >= DocumentLimits::MAX_BLOCKS {
        return;
    }
    let mut id = BlockId::new(raw_id);
    if seen_ids.contains(&id) {
        let Some(next) = max_seen_id.checked_add(1) else {
            return;
        };
        id = BlockId::new(next);
    }
    seen_ids.insert(id);
    *max_seen_id = (*max_seen_id).max(id.line());
    blocks.push(Block { id, body });
}

fn convert_blocks(kind: AgentKind, raw: &RawDocument) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::with_capacity(raw.blocks.len().min(DocumentLimits::MAX_BLOCKS));
    let mut seen_ids: HashSet<BlockId> = HashSet::with_capacity(raw.blocks.len().min(DocumentLimits::MAX_BLOCKS));
    let mut max_seen_id: u64 = 0;
    let mut remaining_doc_embeds: usize = DocumentLimits::MAX_EMBEDS_PER_DOCUMENT;

    let mut idx = 0usize;
    while idx < raw.blocks.len() && blocks.len() < DocumentLimits::MAX_BLOCKS {
        let raw_block = &raw.blocks[idx];
        match &raw_block.content {
            RawBlockContent::Person { paragraphs } => {
                let mut nodes = prose::person_nodes(kind, paragraphs, remaining_doc_embeds);
                trim_embeds_to_budget(&mut nodes, &mut remaining_doc_embeds);
                if !nodes.is_empty() {
                    push_unique_block(
                        &mut blocks,
                        &mut seen_ids,
                        &mut max_seen_id,
                        raw_block.id,
                        BlockBody::Person(nodes),
                    );
                }
                idx += 1;
            }
            RawBlockContent::Agent {
                paragraphs,
                is_monospace,
            } => {
                let mut nodes = prose::agent_nodes(paragraphs, *is_monospace);
                trim_embeds_to_budget(&mut nodes, &mut remaining_doc_embeds);
                if !nodes.is_empty() {
                    push_unique_block(
                        &mut blocks,
                        &mut seen_ids,
                        &mut max_seen_id,
                        raw_block.id,
                        BlockBody::Agent(nodes),
                    );
                }
                idx += 1;
            }
            RawBlockContent::Tool { .. } | RawBlockContent::Result { .. } => {
                let first_id = raw_block.id;
                let (calls, last_tool_id) = collect_tool_run(&raw.blocks, &mut idx);
                if !calls.is_empty() {
                    let tool_embeds = collect_tool_run_embeds(&calls, &mut remaining_doc_embeds);
                    push_unique_block(
                        &mut blocks,
                        &mut seen_ids,
                        &mut max_seen_id,
                        first_id,
                        BlockBody::ToolRun(calls),
                    );
                    if !tool_embeds.is_empty() {
                        let embed_nodes = tool_embeds.into_iter().map(Node::Embed).collect();
                        push_unique_block(
                            &mut blocks,
                            &mut seen_ids,
                            &mut max_seen_id,
                            last_tool_id,
                            BlockBody::Agent(embed_nodes),
                        );
                    }
                }
            }
            RawBlockContent::Question(state) => {
                let q = question::convert_question(state);
                push_unique_block(
                    &mut blocks,
                    &mut seen_ids,
                    &mut max_seen_id,
                    raw_block.id,
                    BlockBody::Question(q),
                );
                idx += 1;
            }
            RawBlockContent::Divider(label) => {
                let bounded = truncate_utf8(label.trim(), DocumentLimits::MAX_STATUS_BYTES).to_owned();
                if !bounded.is_empty() {
                    push_unique_block(
                        &mut blocks,
                        &mut seen_ids,
                        &mut max_seen_id,
                        raw_block.id,
                        BlockBody::Divider(bounded),
                    );
                }
                idx += 1;
            }
        }
    }

    blocks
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

fn collect_tool_run_embeds(calls: &[ToolCall], remaining_doc_embeds: &mut usize) -> Vec<Embed> {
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

fn trim_embeds_recursive(nodes: &mut Vec<Node>, block_remaining: &mut usize, doc_remaining: &mut usize) {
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
