//! Pure literal find engine for [`horizon_conversation::ConversationDocument`].
//!
//! Performs no I/O, spawns no threads, and logs neither queries nor document
//! text.

use std::ops::Range;

use horizon_conversation::lane::lane_row_at;
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Inline, Node, questions_waiting_label,
};
use horizon_terminal::{SearchOptions, search_lines};
use thiserror::Error;

/// Maximum number of Unicode scalar values allowed in a [`FindQuery`].
pub const FIND_QUERY_MAX_CHARS: usize = 256;

/// Role of a searchable line inside a conversation block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FindRole {
    Person,
    Agent,
    Code,
    Tool,
}

impl FindRole {
    /// The worker and the renderer group program notices with agent text for Find only.
    pub const DIVIDER_LABEL: Self = Self::Agent;

    /// Fixed array index for this role in `by_role` tables.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Person => 0,
            Self::Agent => 1,
            Self::Code => 2,
            Self::Tool => 3,
        }
    }
}

/// Validation error returned by [`FindQuery::new`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum FindQueryError {
    #[error("find query must not be empty")]
    Empty,
    #[error("find query must not exceed {FIND_QUERY_MAX_CHARS} characters")]
    TooLong,
    #[error("find query must not contain a line break")]
    LineBreak,
}

/// Validated literal find query (1..=256 characters, no line breaks).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindQuery {
    text: String,
    match_case: bool,
}

impl FindQuery {
    /// Validate and construct a literal [`FindQuery`].
    ///
    /// # Errors
    ///
    /// Returns [`FindQueryError::Empty`] if `text` is empty,
    /// [`FindQueryError::LineBreak`] if `text` contains `\n` or `\r`, or
    /// [`FindQueryError::TooLong`] if `text` has more than
    /// [`FIND_QUERY_MAX_CHARS`] characters.
    pub fn new(text: &str, match_case: bool) -> Result<Self, FindQueryError> {
        if text.is_empty() {
            return Err(FindQueryError::Empty);
        }
        if text.contains(['\n', '\r']) {
            return Err(FindQueryError::LineBreak);
        }
        if text.chars().count() > FIND_QUERY_MAX_CHARS {
            return Err(FindQueryError::TooLong);
        }
        Ok(Self {
            text: text.to_owned(),
            match_case,
        })
    }

    /// Borrow the validated query text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether matching is case-sensitive.
    #[must_use]
    pub const fn match_case(&self) -> bool {
        self.match_case
    }
}

/// Searchable lines extracted from a single [`Block`] together with each line's
/// [`FindRole`]. Both vectors always have the same length in document order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockLines {
    pub lines: Vec<String>,
    pub roles: Vec<FindRole>,
}

/// Match counts for one [`Block`] that has at least one hit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockHits {
    pub block_id: BlockId,
    pub by_role: [u16; 4],
}

/// Per-block and total match counts for a [`ConversationDocument`].
///
/// `blocks` contains only blocks with at least one match, in document order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindCounts {
    pub revision: u64,
    pub blocks: Vec<BlockHits>,
    pub by_role: [u32; 4],
}

/// Each searchable line of `block` with its role.
///
/// When `lane_rows` is `true`, a trailing agent lane-row paragraph contributes
/// its drawn [`horizon_conversation::LaneLine::row_text`] instead of its raw
/// markdown text.
pub fn block_lines(block: &Block, lane_rows: bool, out: &mut BlockLines) {
    out.lines.clear();
    out.roles.clear();

    match &block.body {
        BlockBody::Person(nodes) => collect_nodes(nodes, FindRole::Person, 0, false, out),
        BlockBody::Agent(nodes) => collect_nodes(nodes, FindRole::Agent, 0, lane_rows, out),
        BlockBody::ToolRun(calls) => {
            for call in calls {
                push_split_lines(&call.name, FindRole::Tool, out);
                if !call.argument.is_empty() {
                    push_split_lines(&call.argument, FindRole::Tool, out);
                }
                for line in &call.preview {
                    push_split_lines(line, FindRole::Tool, out);
                }
            }
        }
        BlockBody::Divider(label) => push_split_lines(label, FindRole::DIVIDER_LABEL, out),
        BlockBody::QuestionsWaiting(count) => {
            push_split_lines(&questions_waiting_label(*count), FindRole::DIVIDER_LABEL, out);
        }
        BlockBody::Question(_) => {}
    }
}

/// Count literal matches of `query` across `doc`, capped at
/// [`horizon_terminal::MAX_MATCHES`] (200) matches per block.
#[must_use]
pub fn count_matches(doc: &ConversationDocument, query: &FindQuery, lane_rows: bool) -> FindCounts {
    let options = SearchOptions {
        case_sensitive: query.match_case,
        regex: false,
    };
    let mut buf = BlockLines::default();
    let mut blocks = Vec::new();
    let mut total_by_role = [0u32; 4];

    for block in &doc.blocks {
        block_lines(block, lane_rows, &mut buf);
        if buf.lines.is_empty() {
            continue;
        }
        let matches = search_lines(&buf.lines, &query.text, &options);
        if matches.is_empty() {
            continue;
        }

        let mut block_by_role = [0u16; 4];
        for hit in matches {
            if let Some(&role) = buf.roles.get(hit.line_index) {
                let idx = role.index();
                block_by_role[idx] = block_by_role[idx].saturating_add(1);
            }
        }
        for (total, count) in total_by_role.iter_mut().zip(block_by_role) {
            *total = total.saturating_add(u32::from(count));
        }
        blocks.push(BlockHits {
            block_id: block.id,
            by_role: block_by_role,
        });
    }

    FindCounts {
        revision: doc.revision,
        blocks,
        by_role: total_by_role,
    }
}

/// Byte ranges of the matches in `text`, line by line, at most 200. For the view.
#[must_use]
pub fn text_matches(text: &str, query: &FindQuery) -> Vec<Range<usize>> {
    if text.is_empty() {
        return Vec::new();
    }

    let mut lines = Vec::new();
    let mut line_starts = Vec::new();
    let mut offset = 0usize;
    for segment in text.split('\n') {
        line_starts.push(offset);
        lines.push(segment.to_owned());
        offset += segment.len() + 1;
    }

    let options = SearchOptions {
        case_sensitive: query.match_case,
        regex: false,
    };
    let raw = search_lines(&lines, &query.text, &options);
    let mut ranges = Vec::with_capacity(raw.len());
    for hit in raw {
        if let Some(&line_start) = line_starts.get(hit.line_index) {
            let start = line_start + hit.byte_offset;
            let end = start + hit.byte_len;
            if end <= text.len() && text.is_char_boundary(start) && text.is_char_boundary(end) {
                ranges.push(start..end);
            }
        }
    }
    ranges
}

fn collect_nodes(nodes: &[Node], text_role: FindRole, depth: usize, allow_lane_rows: bool, out: &mut BlockLines) {
    if depth > DocumentLimits::MAX_NESTING_DEPTH {
        return;
    }
    for (idx, node) in nodes.iter().enumerate() {
        match node {
            Node::Paragraph(inlines) => {
                if allow_lane_rows
                    && depth == 0
                    && let Some(line) = lane_row_at(nodes, idx)
                {
                    out.lines.push(line.row_text());
                    out.roles.push(text_role);
                } else {
                    push_inlines(inlines, text_role, out);
                }
            }
            Node::Heading { text, .. } => push_inlines(text, text_role, out),
            Node::List { items, .. } => {
                for item in items {
                    collect_nodes(&item.nodes, text_role, depth + 1, false, out);
                }
            }
            Node::Quote(children) => collect_nodes(children, text_role, depth + 1, false, out),
            Node::Code { text, .. } => push_split_lines(text, FindRole::Code, out),
            Node::Table { head, rows } => {
                for cell in head {
                    push_inlines(cell, text_role, out);
                }
                for row in rows {
                    for cell in row {
                        push_inlines(cell, text_role, out);
                    }
                }
            }
            Node::Embed(_) => {}
        }
    }
}

fn push_inlines(inlines: &[Inline], role: FindRole, out: &mut BlockLines) {
    if inlines.is_empty() {
        return;
    }
    if let [single] = inlines {
        push_split_lines(&single.text, role, out);
        return;
    }
    let total_len: usize = inlines.iter().map(|inline| inline.text.len()).sum();
    if total_len == 0 {
        return;
    }
    let mut joined = String::with_capacity(total_len);
    for inline in inlines {
        joined.push_str(&inline.text);
    }
    push_split_lines(&joined, role, out);
}

fn push_split_lines(text: &str, role: FindRole, out: &mut BlockLines) {
    if text.is_empty() {
        return;
    }
    for line in text.split('\n') {
        out.lines.push(line.to_owned());
        out.roles.push(role);
    }
}
