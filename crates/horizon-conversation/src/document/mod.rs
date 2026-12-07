//! Pure pipeline from terminal lines (or a reader [`RawDocument`]) to a
//! validated [`ConversationDocument`].
//!
//! Runs on a worker thread with no UI or I/O:
//! `TerminalLines -> reader::read -> Horizon Markdown -> typed Blocks`.

mod prose;
mod question;
mod table;

use std::collections::HashSet;

use crate::markdown::parse::truncate_utf8;
use crate::model::{
    AgentKind, Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, DocumentLimits,
    StatusLine, ToolCall,
};
use crate::reader::layout::CODE_MARK;
use crate::reader::{RawBlockContent, RawDocument, TerminalLines, read};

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
    build_from_raw(&raw, previous)
}

/// Convert a reader [`RawDocument`] into a validated [`ConversationDocument`].
///
/// Every limit in [`DocumentLimits`] is enforced by cutting, so validation
/// never fails and this function never panics.
#[must_use]
pub fn build_from_raw(raw: &RawDocument, previous: Option<&ConversationDocument>) -> ConversationDocument {
    if !raw.has_conversation_form {
        let revision = next_revision(previous, false, &[], None);
        return ConversationDocumentBuilder::new(revision)
            .has_conversation_form(false)
            .build();
    }

    let blocks = convert_blocks(raw);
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

    let revision = next_revision(previous, true, &blocks, status.as_ref());
    let mut builder = ConversationDocumentBuilder::new(revision).has_conversation_form(true);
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
) -> u64 {
    match previous {
        None => 1,
        Some(prev) => {
            let unchanged = prev.has_conversation_form == has_conversation_form
                && prev.blocks == blocks
                && prev.status.as_ref() == status;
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

fn convert_blocks(raw: &RawDocument) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::with_capacity(raw.blocks.len().min(DocumentLimits::MAX_BLOCKS));
    let mut seen_ids: HashSet<BlockId> = HashSet::with_capacity(raw.blocks.len().min(DocumentLimits::MAX_BLOCKS));
    let mut max_seen_id: u64 = 0;

    let mut idx = 0usize;
    while idx < raw.blocks.len() && blocks.len() < DocumentLimits::MAX_BLOCKS {
        let raw_block = &raw.blocks[idx];
        match &raw_block.content {
            RawBlockContent::Person { paragraphs } => {
                let nodes = prose::person_nodes(paragraphs);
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
                let nodes = prose::agent_nodes(paragraphs, *is_monospace);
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
                let mut calls: Vec<ToolCall> = Vec::new();
                while idx < raw.blocks.len() {
                    match &raw.blocks[idx].content {
                        RawBlockContent::Tool { name, argument, .. } => {
                            if calls.len() < DocumentLimits::MAX_TOOL_CALLS_PER_RUN {
                                calls.push(ToolCall {
                                    name: truncate_utf8(name, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
                                    argument: truncate_utf8(argument, DocumentLimits::MAX_TEXT_BYTES).to_owned(),
                                    preview: Vec::new(),
                                });
                            }
                            idx += 1;
                        }
                        RawBlockContent::Result { plain_lines, .. } => {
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
                            idx += 1;
                        }
                        _ => break,
                    }
                }
                if !calls.is_empty() {
                    push_unique_block(
                        &mut blocks,
                        &mut seen_ids,
                        &mut max_seen_id,
                        first_id,
                        BlockBody::ToolRun(calls),
                    );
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
        }
    }

    blocks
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
