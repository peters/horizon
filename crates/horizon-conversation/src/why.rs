//! Pure derivation of the session "why" summary from a [`ConversationDocument`].
//!
//! Performs no I/O, allocates no buffers proportional to document size, and
//! runs in a single backward pass over [`ConversationDocument::blocks`],
//! stopping as soon as [`WHY_MAX_ASKS`] person messages or a
//! `"Conversation cleared"` session boundary divider is reached.
//!
//! All text extracted from terminal blocks is untrusted: control, bidi, and
//! invisible format characters are rendered as visible escapes using the same
//! [`is_deceptive_display_char`] predicate as [`crate::escape_untrusted_display_text`],
//! whitespace runs collapse to one ASCII space, and every string is bounded on
//! a character boundary with `…`.

use std::fmt::Write as _;

use crate::lane::{LANE_SUMMARY_MAX_TEXT_BYTES, LaneSummary, derive_lane_summary};
use crate::model::{
    Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Inline, Node, PermissionPrompt,
    PermissionPromptKind, Question, is_deceptive_display_char,
};
use crate::reader::claude::history::CONVERSATION_CLEARED_LABEL;
use crate::reader::common::classify_local_command_echo;

mod attachments;
mod memory;

pub use memory::{WhyMemory, WhyTail};

/// Maximum number of person messages retained in a [`WhySummary`]
/// (the newest ask plus at most [`WHY_MAX_EARLIER`] earlier asks).
pub const WHY_MAX_ASKS: usize = 9;

/// Maximum number of earlier session messages shown below the newest ask.
pub const WHY_MAX_EARLIER: usize = WHY_MAX_ASKS - 1;

/// Maximum character length (after trim and whitespace collapse) of a person
/// message that can be classified as a short answer to a preceding question.
pub const WHY_SHORT_ANSWER_MAX_CHARS: usize = 60;

/// Maximum display character length of [`WhyAsk::text`] (including `…` if cut).
pub const WHY_ASK_MAX_CHARS: usize = 600;

/// Maximum characters read from one person message before attached file paths
/// are removed: the ask limit plus room for the most uploads that one message
/// can carry, each with its two quotes and a separator.
const WHY_ASK_SCAN_MAX_CHARS: usize =
    WHY_ASK_MAX_CHARS + DocumentLimits::MAX_EMBEDS_PER_BLOCK * (DocumentLimits::MAX_ASSET_REF_BYTES + 3);

/// Maximum display character length of [`WhyAsk::answers`] and
/// [`WhyQuestion::text`] (including `…` if cut).
pub const WHY_QUESTION_MAX_CHARS: usize = 240;

/// Maximum UTF-8 byte length of a single [`WhyAsk::text`] value.
pub const WHY_ASK_MAX_BYTES: usize = WHY_ASK_MAX_CHARS * 4;

/// Maximum UTF-8 byte length of a single [`WhyAsk::answers`] or
/// [`WhyQuestion::text`] value.
pub const WHY_QUESTION_MAX_BYTES: usize = WHY_QUESTION_MAX_CHARS * 4;

/// Fixed upper bound in UTF-8 text bytes across an entire [`WhySummary`].
pub const WHY_SUMMARY_MAX_TEXT_BYTES: usize =
    WHY_MAX_ASKS * (WHY_ASK_MAX_BYTES + WHY_QUESTION_MAX_BYTES) + WHY_QUESTION_MAX_BYTES + LANE_SUMMARY_MAX_TEXT_BYTES;

/// Fallback label when a permission prompt carries neither title nor target.
const DEFAULT_PERMISSION_QUESTION: &str = "Permission required";

/// Summary of why the current conversation session started and whether the
/// agent is currently asking the person something.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhySummary {
    /// Person messages in the current session, newest first (at most [`WHY_MAX_ASKS`]).
    pub asks: Vec<WhyAsk>,
    /// Active question waiting for the person after the newest person message, if any.
    pub asked: Option<WhyQuestion>,
    /// Plan and progress derived from the session's trailing lane lines, if any.
    pub lane: Option<LaneSummary>,
}

impl WhySummary {
    /// Whether the current session has no person messages.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.asks.is_empty()
    }

    /// The newest person message in the session, if any.
    #[must_use]
    pub fn newest(&self) -> Option<&WhyAsk> {
        self.asks.first()
    }

    /// Earlier person messages in the session, newest first (at most [`WHY_MAX_EARLIER`]).
    #[must_use]
    pub fn earlier(&self) -> &[WhyAsk] {
        self.asks.get(1..).unwrap_or(&[])
    }

    /// Total UTF-8 byte length of every text field held by this summary.
    #[must_use]
    pub fn text_bytes(&self) -> usize {
        let asks_bytes: usize = self
            .asks
            .iter()
            .map(|ask| ask.text.len() + ask.answers.as_deref().map_or(0, str::len))
            .sum();
        let asked_bytes = self.asked.as_ref().map_or(0, |q| q.text.len());
        let lane_bytes = self.lane.as_ref().map_or(0, LaneSummary::text_bytes);
        asks_bytes + asked_bytes + lane_bytes
    }
}

/// One person message captured for the why strip and sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhyAsk {
    /// Stable [`BlockId`] of the `BlockBody::Person` block for jumping to it.
    pub block: BlockId,
    /// Bounded, sanitised, single-line plain text (at most [`WHY_ASK_MAX_CHARS`]).
    pub text: String,
    /// Bounded, sanitised question text that this message answered when it is a
    /// short answer (at most [`WHY_SHORT_ANSWER_MAX_CHARS`] chars) directly
    /// following a question card or agent question (at most [`WHY_QUESTION_MAX_CHARS`]).
    pub answers: Option<String>,
}

/// Origin of a [`WhyQuestion`] shown on the right of the why strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhyQuestionKind {
    /// Open interactive [`BlockBody::Question`] block after the newest person message.
    QuestionBlock,
    /// Open trailing [`PermissionPrompt`] after the newest person message.
    PermissionPrompt,
    /// Trailing [`BlockBody::Agent`] prose ending with `?` while the agent is idle.
    AgentMessage,
}

/// Active question waiting for the person, shown at the right of the why strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhyQuestion {
    /// Bounded, sanitised, single-line question text (at most [`WHY_QUESTION_MAX_CHARS`]).
    pub text: String,
    /// Source of this question.
    pub kind: WhyQuestionKind,
}

/// Derive the [`WhySummary`] from the tail [`ConversationDocument`] in one
/// backward pass over its blocks.
///
/// Stops as soon as [`WHY_MAX_ASKS`] person messages are collected (plus at
/// most one non-`ToolRun` predecessor check when the 9th message is a short
/// answer) or a `"Conversation cleared"` divider is reached.
#[must_use]
pub fn derive_why_summary(doc: &ConversationDocument, agent_active: bool) -> WhySummary {
    let (asks, asked) = derive_asks(doc, agent_active);
    if asks.is_empty() {
        return WhySummary::default();
    }
    let lane = derive_lane_summary(doc);
    WhySummary { asks, asked, lane }
}

/// The messages of the person in `doc`, newest first, and the open question.
fn derive_asks(doc: &ConversationDocument, agent_active: bool) -> (Vec<WhyAsk>, Option<WhyQuestion>) {
    let mut asks: Vec<WhyAsk> = Vec::new();
    let mut trailing_candidate: Option<&Block> = None;
    let mut pending_short_answer: Option<usize> = None;

    for block in doc.blocks.iter().rev() {
        match &block.body {
            BlockBody::ToolRun(_) | BlockBody::QuestionsWaiting(_) => {}
            BlockBody::Divider(label) => {
                pending_short_answer = None;
                if label == CONVERSATION_CLEARED_LABEL {
                    break;
                }
                if asks.is_empty() && trailing_candidate.is_none() {
                    trailing_candidate = Some(block);
                }
                if asks.len() >= WHY_MAX_ASKS {
                    break;
                }
            }
            BlockBody::Question(question) => {
                if let Some(ask_idx) = pending_short_answer.take() {
                    asks[ask_idx].answers = question_block_text(question);
                } else if asks.is_empty() && trailing_candidate.is_none() {
                    trailing_candidate = Some(block);
                }
                if asks.len() >= WHY_MAX_ASKS {
                    break;
                }
            }
            BlockBody::Agent(nodes) => {
                if let Some(ask_idx) = pending_short_answer.take() {
                    asks[ask_idx].answers = trailing_agent_question(nodes);
                } else if asks.is_empty() && trailing_candidate.is_none() {
                    trailing_candidate = Some(block);
                }
                if asks.len() >= WHY_MAX_ASKS {
                    break;
                }
            }
            BlockBody::Person(nodes) => {
                let Some(text) = ask_text(nodes) else {
                    continue;
                };
                pending_short_answer = None;
                if asks.len() >= WHY_MAX_ASKS {
                    break;
                }
                let is_short = text.chars().count() <= WHY_SHORT_ANSWER_MAX_CHARS;
                let ask_idx = asks.len();
                asks.push(WhyAsk {
                    block: block.id,
                    text,
                    answers: None,
                });
                if is_short {
                    pending_short_answer = Some(ask_idx);
                } else if asks.len() >= WHY_MAX_ASKS {
                    break;
                }
            }
        }
    }

    let asked = derive_active_question(doc.permission_prompt.as_ref(), trailing_candidate, agent_active);
    (asks, asked)
}

fn derive_active_question(
    permission_prompt: Option<&PermissionPrompt>,
    trailing_candidate: Option<&Block>,
    agent_active: bool,
) -> Option<WhyQuestion> {
    if let Some(prompt) = permission_prompt
        && prompt.kind != PermissionPromptKind::AgentOverlay
    {
        return Some(WhyQuestion {
            text: permission_prompt_text(prompt),
            kind: WhyQuestionKind::PermissionPrompt,
        });
    }

    let candidate = trailing_candidate?;
    match &candidate.body {
        BlockBody::Question(question) => question_block_text(question).map(|text| WhyQuestion {
            text,
            kind: WhyQuestionKind::QuestionBlock,
        }),
        BlockBody::Agent(nodes) if !agent_active => trailing_agent_question(nodes).map(|text| WhyQuestion {
            text,
            kind: WhyQuestionKind::AgentMessage,
        }),
        _ => None,
    }
}

fn permission_prompt_text(prompt: &PermissionPrompt) -> String {
    let title = sanitize_and_bound(&prompt.title, WHY_QUESTION_MAX_CHARS);
    if !title.is_empty() {
        return title;
    }
    if let Some(target) = prompt.target.as_deref() {
        let cleaned = sanitize_and_bound(target, WHY_QUESTION_MAX_CHARS);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    DEFAULT_PERMISSION_QUESTION.to_owned()
}

fn question_block_text(question: &Question) -> Option<String> {
    if let Some(prompt) = question.prompt.as_deref().filter(|_| !question.has_hidden_options()) {
        let cleaned = sanitize_and_bound(prompt, WHY_QUESTION_MAX_CHARS);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    let cleaned = sanitize_and_bound(&question.title, WHY_QUESTION_MAX_CHARS);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Text of a person message as one ask: without the attached file paths, or
/// `None` when nothing else remains or the message is a local slash command.
fn ask_text(nodes: &[Node]) -> Option<String> {
    let text = extract_person_text(nodes, WHY_ASK_SCAN_MAX_CHARS)?;
    let text = sanitize_and_bound(&attachments::strip_attached_paths(&text), WHY_ASK_MAX_CHARS);
    (!text.is_empty()).then_some(text)
}

/// Extract bounded, sanitised plain text for a [`BlockBody::Person`] block,
/// returning `None` if it is empty or a single-line local slash command.
pub(crate) fn extract_person_message_text(nodes: &[Node]) -> Option<String> {
    extract_person_text(nodes, WHY_ASK_MAX_CHARS)
}

fn extract_person_text(nodes: &[Node], max_chars: usize) -> Option<String> {
    let mut collector = BoundedTextCollector::new(max_chars);
    collect_nodes_forward(nodes, 0, &mut collector);
    let has_line_break = collector.has_line_break();
    let truncated = collector.was_truncated();
    let text = collector.finish();
    if text.is_empty() {
        return None;
    }
    if !has_line_break && !truncated && is_local_slash_command(&text) {
        return None;
    }
    Some(text)
}

/// Check whether a single-line trimmed person message is a local CLI slash
/// command, reusing the reader's [`classify_local_command_echo`] proof.
fn is_local_slash_command(trimmed: &str) -> bool {
    if !trimmed.starts_with('/') || trimmed.contains(['\n', '\r']) {
        return false;
    }
    if trimmed.len() <= 120 {
        let mut buf = [0u8; 128];
        let prefix = "❯ ";
        let prefix_len = prefix.len();
        buf[..prefix_len].copy_from_slice(prefix.as_bytes());
        buf[prefix_len..prefix_len + trimmed.len()].copy_from_slice(trimmed.as_bytes());
        if let Ok(prefixed) = std::str::from_utf8(&buf[..prefix_len + trimmed.len()])
            && classify_local_command_echo(prefixed).is_some()
        {
            return true;
        }
    }
    let rest = &trimmed[1..];
    !rest.is_empty()
        && rest.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic())
        && rest
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':'))
}

/// Streaming collector that escapes deceptive characters, collapses whitespace
/// runs to a single ASCII space, trims ends, and caps output at `max_chars`
/// Unicode scalar values (appending `…` when cut).
struct BoundedTextCollector {
    out: String,
    max_chars: usize,
    char_count: usize,
    pending_space: bool,
    pending_newline: bool,
    has_line_break: bool,
    truncated: bool,
}

impl BoundedTextCollector {
    fn new(max_chars: usize) -> Self {
        Self {
            out: String::new(),
            max_chars,
            char_count: 0,
            pending_space: false,
            pending_newline: false,
            has_line_break: false,
            truncated: false,
        }
    }

    const fn is_full(&self) -> bool {
        self.truncated
    }

    const fn has_line_break(&self) -> bool {
        self.has_line_break
    }

    const fn was_truncated(&self) -> bool {
        self.truncated
    }

    fn push_block_break(&mut self) {
        if self.char_count > 0 && !self.truncated {
            self.pending_space = true;
            self.pending_newline = true;
        }
    }

    fn push_cell_separator(&mut self) {
        if self.char_count > 0 && !self.truncated {
            self.pending_space = true;
        }
    }

    fn push_str(&mut self, text: &str) {
        if self.truncated {
            return;
        }
        for ch in text.chars() {
            if is_deceptive_display_char(ch) {
                self.flush_pending_space();
                if self.truncated {
                    return;
                }
                let mut esc = [0u8; 16];
                let escaped = format_deceptive_escape(ch, &mut esc);
                for esc_ch in escaped.chars() {
                    if !self.push_visible_char(esc_ch) {
                        return;
                    }
                }
            } else if ch.is_whitespace() {
                if self.char_count > 0 {
                    self.pending_space = true;
                    if ch == '\n' {
                        self.pending_newline = true;
                    }
                }
            } else {
                self.flush_pending_space();
                if self.truncated {
                    return;
                }
                if !self.push_visible_char(ch) {
                    return;
                }
            }
        }
    }

    fn flush_pending_space(&mut self) {
        if !self.pending_space {
            return;
        }
        if self.pending_newline {
            self.has_line_break = true;
        }
        self.pending_space = false;
        self.pending_newline = false;
        let _ = self.push_visible_char(' ');
    }

    fn push_visible_char(&mut self, ch: char) -> bool {
        if self.max_chars == 0 {
            self.truncated = true;
            return false;
        }
        if self.char_count >= self.max_chars {
            self.truncate_with_ellipsis();
            return false;
        }
        self.out.push(ch);
        self.char_count += 1;
        true
    }

    fn truncate_with_ellipsis(&mut self) {
        if self.truncated {
            return;
        }
        self.truncated = true;
        let keep = self.max_chars.saturating_sub(1);
        if let Some((byte_idx, _)) = self.out.char_indices().nth(keep) {
            self.out.truncate(byte_idx);
        }
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        if self.max_chars > 0 {
            self.out.push('…');
        }
    }

    fn finish(self) -> String {
        self.out
    }
}

fn format_deceptive_escape(ch: char, buf: &mut [u8; 16]) -> &str {
    struct SliceWriter<'a> {
        buf: &'a mut [u8],
        pos: usize,
    }
    impl std::fmt::Write for SliceWriter<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            let bytes = s.as_bytes();
            let end = self.pos.saturating_add(bytes.len()).min(self.buf.len());
            let take = end - self.pos;
            self.buf[self.pos..end].copy_from_slice(&bytes[..take]);
            self.pos = end;
            Ok(())
        }
    }
    let code = ch as u32;
    let mut writer = SliceWriter { buf, pos: 0 };
    if code <= 0xFF {
        let _ = write!(writer, "\\x{code:02x}");
    } else {
        let _ = write!(writer, "\\u{{{code:04X}}}");
    }
    let len = writer.pos;
    std::str::from_utf8(&buf[..len]).unwrap_or("")
}

/// Maximum number of Unicode scalar values retained for one outline row label.
pub const OUTLINE_ROW_MAX_CHARS: usize = 160;

/// Extract and sanitize plain text for one outline row from a `Person` block's
/// nodes, bounded to [`OUTLINE_ROW_MAX_CHARS`] characters.
///
/// Uses the same sanitiser as the why strip: deceptive control, bidi, and
/// invisible characters become visible escapes, whitespace collapses to single
/// spaces, and long text is bounded on a character boundary with an ellipsis.
#[must_use]
pub fn sanitize_outline_row_text(nodes: &[Node]) -> String {
    let mut collector = BoundedTextCollector::new(OUTLINE_ROW_MAX_CHARS);
    collect_nodes_forward(nodes, 0, &mut collector);
    collector.finish()
}

pub(crate) fn sanitize_and_bound(text: &str, max_chars: usize) -> String {
    let mut collector = BoundedTextCollector::new(max_chars);
    collector.push_str(text);
    collector.finish()
}

fn collect_nodes_forward(nodes: &[Node], depth: usize, collector: &mut BoundedTextCollector) {
    if depth > DocumentLimits::MAX_NESTING_DEPTH || collector.is_full() {
        return;
    }
    for node in nodes {
        if collector.is_full() {
            return;
        }
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                collect_inlines_forward(inlines, collector);
                collector.push_block_break();
            }
            Node::List { items, .. } => {
                for item in items {
                    collect_nodes_forward(&item.nodes, depth + 1, collector);
                    if collector.is_full() {
                        return;
                    }
                    collector.push_block_break();
                }
            }
            Node::Quote(children) => {
                collect_nodes_forward(children, depth + 1, collector);
                collector.push_block_break();
            }
            Node::Code { text, .. } => {
                collector.push_str(text);
                collector.push_block_break();
            }
            Node::Table { head, rows } => {
                collect_table_row_forward(head, collector);
                for row in rows {
                    if collector.is_full() {
                        return;
                    }
                    collect_table_row_forward(row, collector);
                }
            }
            Node::Embed(_) => {}
        }
    }
}

fn collect_inlines_forward(inlines: &[Inline], collector: &mut BoundedTextCollector) {
    for inline in inlines {
        collector.push_str(&inline.text);
        if collector.is_full() {
            return;
        }
    }
}

fn collect_table_row_forward(cells: &[Vec<Inline>], collector: &mut BoundedTextCollector) {
    let mut wrote_cell = false;
    for cell in cells {
        if collector.is_full() {
            return;
        }
        let before = collector.char_count;
        if wrote_cell {
            collector.push_cell_separator();
        }
        collect_inlines_forward(cell, collector);
        if collector.char_count > before {
            wrote_cell = true;
        }
    }
    if wrote_cell {
        collector.push_block_break();
    }
}

enum LastLineSearch {
    Empty,
    FoundNonQuestion,
    FoundQuestion(String),
}

/// Extract the trailing question sentence from an [`BlockBody::Agent`] block's
/// last non-empty text line, if that line ends with `?`.
pub(crate) fn trailing_agent_question(nodes: &[Node]) -> Option<String> {
    match find_last_line_question_in_nodes(nodes, 0) {
        LastLineSearch::FoundQuestion(question) => Some(question),
        LastLineSearch::Empty | LastLineSearch::FoundNonQuestion => None,
    }
}

fn find_last_line_question_in_nodes(nodes: &[Node], depth: usize) -> LastLineSearch {
    if depth > DocumentLimits::MAX_NESTING_DEPTH {
        return LastLineSearch::Empty;
    }
    for node in nodes.iter().rev() {
        let found = match node {
            Node::Embed(_) => LastLineSearch::Empty,
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                find_last_line_question_in_inlines(inlines)
            }
            Node::Code { text, .. } => find_last_line_question_in_str(text),
            Node::Quote(children) => find_last_line_question_in_nodes(children, depth + 1),
            Node::List { items, .. } => {
                let mut result = LastLineSearch::Empty;
                for item in items.iter().rev() {
                    result = find_last_line_question_in_nodes(&item.nodes, depth + 1);
                    if !matches!(result, LastLineSearch::Empty) {
                        break;
                    }
                }
                result
            }
            Node::Table { head, rows } => find_last_line_question_in_table(head, rows),
        };
        if !matches!(found, LastLineSearch::Empty) {
            return found;
        }
    }
    LastLineSearch::Empty
}

fn find_last_line_question_in_str(text: &str) -> LastLineSearch {
    for line in text.rsplit('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        return extract_question_from_line_slices(&[trimmed]);
    }
    LastLineSearch::Empty
}

fn find_last_line_question_in_table(head: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>]) -> LastLineSearch {
    for row in rows.iter().rev().map(Vec::as_slice).chain(std::iter::once(head)) {
        let has_text = row
            .iter()
            .any(|cell| cell.iter().any(|inline| !inline.text.trim().is_empty()));
        if !has_text {
            continue;
        }
        let mut last_non_ws = None;
        'outer: for cell in row.iter().rev() {
            for inline in cell.iter().rev() {
                if let Some(ch) = inline.text.chars().rev().find(|ch| !ch.is_whitespace()) {
                    last_non_ws = Some(ch);
                    break 'outer;
                }
            }
        }
        if last_non_ws != Some('?') {
            return LastLineSearch::FoundNonQuestion;
        }
        let mut pieces: Vec<&str> = Vec::new();
        for cell in row {
            let mut cell_non_empty = false;
            for inline in cell {
                if !inline.text.is_empty() {
                    if !cell_non_empty && !pieces.is_empty() {
                        pieces.push(" ");
                    }
                    pieces.push(inline.text.as_str());
                    cell_non_empty = true;
                }
            }
        }
        return extract_question_from_line_slices(&pieces);
    }
    LastLineSearch::Empty
}

fn find_last_line_question_in_inlines(inlines: &[Inline]) -> LastLineSearch {
    // Walk backward across inlines to locate the last non-empty logical line
    // without concatenating the full paragraph.
    let mut end_inline: Option<usize> = None;
    let mut end_byte: usize = 0;
    let mut last_char: Option<char> = None;

    for (idx, inline) in inlines.iter().enumerate().rev() {
        for (byte_idx, ch) in inline.text.char_indices().rev() {
            if !ch.is_whitespace() {
                end_inline = Some(idx);
                end_byte = byte_idx + ch.len_utf8();
                last_char = Some(ch);
                break;
            }
        }
        if end_inline.is_some() {
            break;
        }
    }

    let Some(end_idx) = end_inline else {
        return LastLineSearch::Empty;
    };
    if last_char != Some('?') {
        return LastLineSearch::FoundNonQuestion;
    }

    // Collect slices of that single logical line (back to the previous `\n`).
    let mut rev_slices: Vec<&str> = Vec::new();
    for (idx, inline) in inlines.iter().enumerate().take(end_idx + 1).rev() {
        let slice = if idx == end_idx {
            &inline.text[..end_byte]
        } else {
            inline.text.as_str()
        };
        if let Some(nl) = slice.rfind('\n') {
            rev_slices.push(&slice[nl + 1..]);
            break;
        }
        rev_slices.push(slice);
    }
    rev_slices.reverse();
    extract_question_from_line_slices(&rev_slices)
}

fn is_sentence_boundary(ch: char) -> bool {
    matches!(ch, '.' | '!' | '?' | ':')
}

/// Given ordered slices of a non-empty line whose trailing non-whitespace
/// character is expected to be `?`, extract the final question sentence from
/// the previous sentence end (`.`, `!`, `?`, `:` followed by whitespace) or
/// line start, sanitised and bounded to [`WHY_QUESTION_MAX_CHARS`].
fn extract_question_from_line_slices(slices: &[&str]) -> LastLineSearch {
    // Locate the end of the non-`?` body before trailing `?` characters and whitespace.
    let mut saw_trailing_q = false;
    let mut saw_body = false;
    let mut next_char_is_whitespace = false;
    let mut start_slice_idx = 0usize;
    let mut start_byte_offset = 0usize;

    'scan: for (s_idx, &slice) in slices.iter().enumerate().rev() {
        for (b_idx, ch) in slice.char_indices().rev() {
            if !saw_trailing_q {
                if ch.is_whitespace() {
                    continue;
                }
                if ch == '?' {
                    saw_trailing_q = true;
                    next_char_is_whitespace = false;
                    continue;
                }
                return LastLineSearch::FoundNonQuestion;
            }
            if ch == '?' && !saw_body {
                // Skip contiguous trailing `?` such as `Really??`.
                next_char_is_whitespace = false;
                continue;
            }
            saw_body = true;
            if is_sentence_boundary(ch) && next_char_is_whitespace {
                start_slice_idx = s_idx;
                start_byte_offset = b_idx + ch.len_utf8();
                break 'scan;
            }
            next_char_is_whitespace = ch.is_whitespace();
        }
    }

    if !saw_trailing_q {
        return LastLineSearch::Empty;
    }

    let mut collector = BoundedTextCollector::new(WHY_QUESTION_MAX_CHARS);
    for (idx, &slice) in slices.iter().enumerate().skip(start_slice_idx) {
        let part = if idx == start_slice_idx {
            &slice[start_byte_offset..]
        } else {
            slice
        };
        collector.push_str(part);
        if collector.is_full() {
            break;
        }
    }
    let question = collector.finish();
    if question.is_empty() {
        LastLineSearch::FoundNonQuestion
    } else {
        LastLineSearch::FoundQuestion(question)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AssetRef, Embed, EmbedKind, InlineStyle, ListItem, PermissionPromptOption, StatusLine, ToolCall,
    };
    use crate::reader::claude::history::{CONVERSATION_CLEARED_LABEL, CONVERSATION_COMPACTED_LABEL};

    fn plain_inlines(text: &str) -> Vec<Inline> {
        vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }]
    }

    fn person_block(line: u64, text: &str) -> Block {
        Block {
            id: BlockId::new(line),
            body: BlockBody::Person(vec![Node::Paragraph(plain_inlines(text))]),
        }
    }

    fn agent_block(line: u64, text: &str) -> Block {
        Block {
            id: BlockId::new(line),
            body: BlockBody::Agent(vec![Node::Paragraph(plain_inlines(text))]),
        }
    }

    fn tool_block(line: u64, name: &str) -> Block {
        Block {
            id: BlockId::new(line),
            body: BlockBody::ToolRun(vec![ToolCall {
                name: name.to_owned(),
                argument: "src/lib.rs".to_owned(),
                preview: Vec::new(),
            }]),
        }
    }

    fn question_block(line: u64, title: &str, prompt: Option<&str>) -> Block {
        Block {
            id: BlockId::new(line),
            body: BlockBody::Question(Question {
                title: title.to_owned(),
                prompt: prompt.map(str::to_owned),
                options: Vec::new(),
                multi_select: false,
                tabs: Vec::new(),
                active_tab: None,
                review: Vec::new(),
                allow_free_text: false,
                focus: crate::QuestionFocus::Choice,
                cursor: None,
            }),
        }
    }

    fn divider_block(line: u64, label: &str) -> Block {
        Block {
            id: BlockId::new(line),
            body: BlockBody::Divider(label.to_owned()),
        }
    }

    fn doc_with_blocks(blocks: Vec<Block>) -> ConversationDocument {
        ConversationDocument {
            has_conversation_form: !blocks.is_empty(),
            blocks,
            revision: 1,
            ..ConversationDocument::default()
        }
    }

    #[test]
    fn newest_person_message_and_earlier_order() {
        let doc = doc_with_blocks(vec![
            person_block(10, "First task"),
            agent_block(12, "Completed first task."),
            person_block(20, "Second task"),
            agent_block(22, "Completed second task."),
            person_block(30, "Third task"),
            agent_block(32, "Working on third task."),
        ]);
        let summary = derive_why_summary(&doc, false);
        assert_eq!(summary.asks.len(), 3);
        assert_eq!(summary.asks[0].block, BlockId::new(30));
        assert_eq!(summary.asks[0].text, "Third task");
        assert_eq!(summary.asks[0].answers, None);
        assert_eq!(summary.asks[1].block, BlockId::new(20));
        assert_eq!(summary.asks[1].text, "Second task");
        assert_eq!(summary.asks[2].block, BlockId::new(10));
        assert_eq!(summary.asks[2].text, "First task");
        assert_eq!(summary.asked, None);
    }

    #[test]
    fn no_person_message_produces_empty_summary() {
        let doc = doc_with_blocks(vec![agent_block(1, "Ready?"), question_block(2, "Proceed?", None)]);
        let summary = derive_why_summary(&doc, false);
        assert!(summary.is_empty());
        assert_eq!(summary.asked, None);
    }

    #[test]
    fn short_answer_with_agent_question_across_tool_run() {
        let doc = doc_with_blocks(vec![
            person_block(10, "Check the tide table in tide-core"),
            agent_block(
                12,
                "I updated the offset table. All checks passed! Should I open a pull request?",
            ),
            tool_block(15, "Bash"),
            person_block(20, "yes"),
            agent_block(22, "Opening the pull request now. Next step: should I request review?"),
        ]);

        let idle_summary = derive_why_summary(&doc, false);
        assert_eq!(idle_summary.asks.len(), 2);
        assert_eq!(idle_summary.asks[0].block, BlockId::new(20));
        assert_eq!(idle_summary.asks[0].text, "yes");
        assert_eq!(
            idle_summary.asks[0].answers.as_deref(),
            Some("Should I open a pull request?")
        );
        assert_eq!(
            idle_summary.asked,
            Some(WhyQuestion {
                text: "should I request review?".to_owned(),
                kind: WhyQuestionKind::AgentMessage,
            })
        );

        let working_summary = derive_why_summary(&doc, true);
        assert_eq!(working_summary.asks, idle_summary.asks);
        assert_eq!(
            working_summary.asked, None,
            "prose question must not fire while agent is active"
        );
    }

    #[test]
    fn short_answer_with_question_card_uses_prompt_or_title() {
        let doc = doc_with_blocks(vec![
            person_block(1, "Configure harbour sync"),
            question_block(5, "Target environment?", None),
            person_block(10, "staging"),
            question_block(15, "Question", Some("Confirm deploy to staging cluster?")),
            person_block(20, "yes"),
            question_block(25, "Run smoke suite after deploy?", None),
        ]);

        let summary = derive_why_summary(&doc, true);
        assert_eq!(summary.asks.len(), 3);
        assert_eq!(summary.asks[0].text, "yes");
        assert_eq!(
            summary.asks[0].answers.as_deref(),
            Some("Confirm deploy to staging cluster?")
        );
        assert_eq!(summary.asks[1].text, "staging");
        assert_eq!(summary.asks[1].answers.as_deref(), Some("Target environment?"));
        assert_eq!(
            summary.asked,
            Some(WhyQuestion {
                text: "Run smoke suite after deploy?".to_owned(),
                kind: WhyQuestionKind::QuestionBlock,
            }),
            "open question block sets asked even while agent_active is true"
        );
    }

    #[test]
    fn open_permission_prompt_sets_asked_but_agent_overlay_does_not() {
        let mut doc = doc_with_blocks(vec![person_block(1, "Run unit tests")]);
        doc.permission_prompt = Some(PermissionPrompt {
            kind: PermissionPromptKind::Command,
            title: "Allow Bash command?".to_owned(),
            target: Some("cargo test".to_owned()),
            environment: None,
            description: None,
            fields: Vec::new(),
            code: None,
            options: vec![PermissionPromptOption {
                key: "1".to_owned(),
                send_bytes: b"1".to_vec(),
                label: "Allow".to_owned(),
                is_default: true,
            }],
            default_option: Some(0),
        });
        let summary = derive_why_summary(&doc, true);
        assert_eq!(
            summary.asked,
            Some(WhyQuestion {
                text: "Allow Bash command?".to_owned(),
                kind: WhyQuestionKind::PermissionPrompt,
            })
        );

        doc.permission_prompt.as_mut().expect("prompt").kind = PermissionPromptKind::AgentOverlay;
        let overlay_summary = derive_why_summary(&doc, false);
        assert_eq!(overlay_summary.asked, None);
    }

    #[test]
    fn long_message_over_60_chars_is_not_a_short_answer() {
        let exactly_60 = "a".repeat(WHY_SHORT_ANSWER_MAX_CHARS);
        let sixty_one = "b".repeat(WHY_SHORT_ANSWER_MAX_CHARS + 1);
        let doc = doc_with_blocks(vec![
            agent_block(1, "Should I proceed with step one?"),
            person_block(2, &exactly_60),
            agent_block(3, "Should I proceed with step two?"),
            person_block(4, &sixty_one),
        ]);
        let summary = derive_why_summary(&doc, false);
        assert_eq!(summary.asks.len(), 2);
        assert_eq!(summary.asks[0].text, sixty_one);
        assert_eq!(summary.asks[0].answers, None);
        assert_eq!(summary.asks[1].text, exactly_60);
        assert_eq!(
            summary.asks[1].answers.as_deref(),
            Some("Should I proceed with step one?")
        );
    }

    #[test]
    fn local_slash_commands_are_skipped_while_paths_and_sentences_stay() {
        let doc = doc_with_blocks(vec![
            person_block(1, "Check /home/demo/tide-pool/config.toml"),
            agent_block(2, "Ready to check?"),
            person_block(3, "/model"),
            person_block(4, "/model haiku"),
            person_block(5, "/effort high"),
            person_block(6, "/status"),
            person_block(7, "/compact"),
            person_block(8, "/clear"),
            person_block(9, "   "),
            person_block(10, "/home/demo/tide-pool"),
            person_block(11, "/review check the error handling"),
            person_block(12, "/clear\nstart over with tests"),
            person_block(13, "/help"),
        ]);
        let summary = derive_why_summary(&doc, false);
        let texts: Vec<&str> = summary.asks.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "/clear start over with tests",
                "/review check the error handling",
                "/home/demo/tide-pool",
                "Check /home/demo/tide-pool/config.toml",
            ]
        );
    }

    #[test]
    fn attached_file_paths_leave_the_ask_and_a_picture_only_message_is_no_ask() {
        let upload = "/home/demo/.cache/horizon/panel-files/node-0123/panel-4567/89ab-cdef.png";
        let doc = doc_with_blocks(vec![
            person_block(
                1,
                &format!("'{upload}' can you fix the pictures? tapping them does nothing"),
            ),
            agent_block(2, "Looking at it."),
            person_block(3, &format!("'{upload}'")),
            person_block(4, "compare '/tmp/demo/before.png' with the new build"),
        ]);
        let summary = derive_why_summary(&doc, false);
        let texts: Vec<&str> = summary.asks.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "compare with the new build",
                "can you fix the pictures? tapping them does nothing",
            ]
        );
    }

    #[test]
    fn attached_paths_do_not_use_the_ask_limit() {
        let upload = format!("'/home/demo/.cache/horizon/{}/89ab-cdef.png' ", "d".repeat(400));
        let question = "q".repeat(WHY_ASK_MAX_CHARS + 10);
        let doc = doc_with_blocks(vec![person_block(1, &format!("{upload}{upload}{question}"))]);
        let summary = derive_why_summary(&doc, false);
        let text = &summary.asks[0].text;
        assert_eq!(text.chars().count(), WHY_ASK_MAX_CHARS);
        assert!(text.starts_with("qqq") && text.ends_with('…'), "{text}");
    }

    #[test]
    fn clear_divider_cuts_session_but_compacted_divider_does_not() {
        let doc = doc_with_blocks(vec![
            person_block(1, "Before clear"),
            agent_block(2, "Old answer."),
            divider_block(3, CONVERSATION_CLEARED_LABEL),
            person_block(4, "After clear, before compact"),
            agent_block(5, "Middle answer."),
            divider_block(6, CONVERSATION_COMPACTED_LABEL),
            person_block(7, "After compact"),
            agent_block(8, "Latest answer."),
        ]);
        let summary = derive_why_summary(&doc, false);
        let texts: Vec<&str> = summary.asks.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(texts, vec!["After compact", "After clear, before compact"]);
    }

    #[test]
    fn bounds_handle_multibyte_text_and_fixed_upper_size() {
        // Multi-byte Norwegian and emoji characters beyond 600 / 240 chars.
        let long_ask: String = "øæå🌊".repeat(250);
        let long_question: String = format!("{}?", "øæå🌊".repeat(100));
        let mut blocks = Vec::new();
        for idx in 0..12u64 {
            blocks.push(agent_block(idx * 10 + 1, &long_question));
            if idx % 2 == 0 {
                blocks.push(person_block(idx * 10 + 2, &long_ask));
            } else {
                blocks.push(person_block(idx * 10 + 2, "ja"));
            }
        }
        blocks.push(agent_block(200, &long_question));
        let doc = doc_with_blocks(blocks);
        let summary = derive_why_summary(&doc, false);

        assert_eq!(summary.asks.len(), WHY_MAX_ASKS);
        for ask in &summary.asks {
            assert!(ask.text.chars().count() <= WHY_ASK_MAX_CHARS);
            assert!(ask.text.len() <= WHY_ASK_MAX_BYTES);
            if ask.text != "ja" {
                assert!(ask.text.ends_with('…'));
                assert_eq!(ask.text.chars().count(), WHY_ASK_MAX_CHARS);
            }
            if let Some(answers) = &ask.answers {
                assert!(answers.chars().count() <= WHY_QUESTION_MAX_CHARS);
                assert!(answers.len() <= WHY_QUESTION_MAX_BYTES);
                assert!(answers.ends_with('…'));
            }
        }
        let asked = summary.asked.as_ref().expect("asked question");
        assert!(asked.text.chars().count() <= WHY_QUESTION_MAX_CHARS);
        assert!(asked.text.len() <= WHY_QUESTION_MAX_BYTES);
        assert!(asked.text.ends_with('…'));
        assert!(summary.text_bytes() <= WHY_SUMMARY_MAX_TEXT_BYTES);
    }

    #[test]
    fn hostile_text_is_sanitised_and_whitespace_collapsed() {
        let hostile_person = "  fix \x1b[31m\u{202E}rm -rf /\u{200B}\r\n\t  now  ";
        let hostile_question = "Deploy\u{202E}\x07  to\t\tprod?";
        let doc = doc_with_blocks(vec![
            person_block(1, hostile_person),
            agent_block(2, hostile_question),
            person_block(3, "  ok  "),
        ]);
        let summary = derive_why_summary(&doc, false);
        assert_eq!(summary.asks[0].text, "ok");
        assert_eq!(
            summary.asks[0].answers.as_deref(),
            Some("Deploy\\u{202E}\\x07 to prod?")
        );
        assert_eq!(summary.asks[1].text, "fix \\x1b[31m\\u{202E}rm -rf /\\u{200B}\\x0d now");
        for ask in &summary.asks {
            assert!(!ask.text.chars().any(is_deceptive_display_char));
            if let Some(ans) = &ask.answers {
                assert!(!ans.chars().any(is_deceptive_display_char));
            }
        }
    }

    #[test]
    fn plain_text_includes_code_lists_quotes_tables_and_skips_embeds() {
        let block = Block {
            id: BlockId::new(10),
            body: BlockBody::Person(vec![
                Node::Paragraph(plain_inlines("Check")),
                Node::Code {
                    language: Some("rust".to_owned()),
                    text: "fn offset() -> i32 { 60 }".to_owned(),
                    tokens: Vec::new(),
                },
                Node::List {
                    ordered: false,
                    start: 1,
                    items: vec![ListItem {
                        task: Some(false),
                        nodes: vec![Node::Quote(vec![Node::Paragraph(plain_inlines("quoted"))])],
                    }],
                },
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("secret-embed.png"),
                    width: 100,
                    height: 100,
                    fallback: "image fallback".to_owned(),
                }),
            ]),
        };
        let agent_with_trailing_embed = Block {
            id: BlockId::new(20),
            body: BlockBody::Agent(vec![
                Node::Paragraph(vec![
                    Inline {
                        text: "Checked logs. ".to_owned(),
                        style: InlineStyle::NONE,
                        link: None,
                    },
                    Inline {
                        text: "Keep ".to_owned(),
                        style: InlineStyle::NONE,
                        link: None,
                    },
                    Inline {
                        text: "offset()".to_owned(),
                        style: InlineStyle::CODE,
                        link: None,
                    },
                    Inline {
                        text: "?".to_owned(),
                        style: InlineStyle::NONE,
                        link: None,
                    },
                ]),
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("chart.png"),
                    width: 200,
                    height: 100,
                    fallback: "chart".to_owned(),
                }),
            ]),
        };

        let doc = doc_with_blocks(vec![block, agent_with_trailing_embed]);
        let summary = derive_why_summary(&doc, false);
        assert_eq!(summary.asks.len(), 1);
        assert_eq!(summary.asks[0].text, "Check fn offset() -> i32 { 60 } quoted");
        assert!(!summary.asks[0].text.contains("secret-embed"));
        assert!(!summary.asks[0].text.contains("image fallback"));
        assert_eq!(
            summary.asked,
            Some(WhyQuestion {
                text: "Keep offset()?".to_owned(),
                kind: WhyQuestionKind::AgentMessage,
            })
        );
    }

    #[test]
    fn cost_bound_on_8000_line_document_stops_after_9_asks() {
        // 8,000-line synthetic document (4,000 turns of 2 lines each = 4,000 blocks).
        // The last 9 person messages sit at the tail; earlier blocks carry large payloads
        // that must never be walked once 9 asks are collected.
        let huge_payload = "x".repeat(4_096);
        let mut blocks = Vec::with_capacity(4_000);
        for i in 0..3_980u64 {
            let line = i * 2;
            if i % 2 == 0 {
                blocks.push(person_block(line, &huge_payload));
            } else {
                blocks.push(agent_block(line, &huge_payload));
            }
        }
        for i in 0..10u64 {
            let base = 7_960 + i * 4;
            blocks.push(person_block(base, &format!("Tail ask {i}")));
            blocks.push(agent_block(base + 2, &format!("Tail reply {i}.")));
        }
        let mut doc = doc_with_blocks(blocks);
        doc.status = Some(StatusLine {
            text: "Worked for 4s".to_owned(),
        });

        let summary = derive_why_summary(&doc, false);
        assert_eq!(summary.asks.len(), WHY_MAX_ASKS);
        assert_eq!(summary.asks[0].text, "Tail ask 9");
        assert_eq!(summary.asks[8].text, "Tail ask 1");
        assert!(summary.text_bytes() <= WHY_SUMMARY_MAX_TEXT_BYTES);

        // Also verify worst-case backward scan with only 1 person message at line 0
        // followed by 3,999 agent/tool blocks completes cleanly with bounded output.
        let mut sparse_blocks = Vec::with_capacity(4_000);
        sparse_blocks.push(person_block(0, "Root session goal"));
        for i in 1..4_000u64 {
            if i % 2 == 0 {
                sparse_blocks.push(agent_block(i * 2, &huge_payload));
            } else {
                sparse_blocks.push(tool_block(i * 2, "Read"));
            }
        }
        let sparse_doc = doc_with_blocks(sparse_blocks);
        let sparse_summary = derive_why_summary(&sparse_doc, false);
        assert_eq!(sparse_summary.asks.len(), 1);
        assert_eq!(sparse_summary.asks[0].text, "Root session goal");
        assert!(sparse_summary.text_bytes() <= WHY_SUMMARY_MAX_TEXT_BYTES);
    }

    #[test]
    fn sentence_boundary_requires_following_whitespace_across_paths_urls_versions_slices_and_multibyte() {
        let single_line_cases = [
            ("Should I edit src/main.rs?", "Should I edit src/main.rs?"),
            ("Open https://example.com/x?", "Open https://example.com/x?"),
            ("Done. Should I edit src/main.rs?", "Should I edit src/main.rs?"),
            ("Step 1: run it?", "run it?"),
            ("v1.2 ready?", "v1.2 ready?"),
            (
                "Ferdig på øya🌊. Skal jeg åpne src/main.rs?",
                "Skal jeg åpne src/main.rs?",
            ),
            ("Åpne på øya🌊: kjør test?", "kjør test?"),
            ("Venter på øya🌊? Hva med v1.2?", "Hva med v1.2?"),
        ];

        for (agent_line, expected_question) in single_line_cases {
            let doc = doc_with_blocks(vec![person_block(1, "Check tide-pool"), agent_block(2, agent_line)]);
            let summary = derive_why_summary(&doc, false);
            assert_eq!(
                summary.asked,
                Some(WhyQuestion {
                    text: expected_question.to_owned(),
                    kind: WhyQuestionKind::AgentMessage,
                }),
                "unexpected question for line: {agent_line:?}"
            );
        }

        // Boundary punctuation and its following whitespace split across inline slices.
        let split_slice_cases: &[(&[&str], &str)] = &[
            (&["Done.", " Should I edit src/main.rs?"], "Should I edit src/main.rs?"),
            (&["Step 1:", " ", "run it?"], "run it?"),
            (&["Ferdig på øya🌊.", "", " Skal vi åpne?"], "Skal vi åpne?"),
        ];

        for &(parts, expected_question) in split_slice_cases {
            let inlines: Vec<Inline> = parts
                .iter()
                .map(|part| Inline {
                    text: (*part).to_owned(),
                    style: InlineStyle::NONE,
                    link: None,
                })
                .collect();
            let doc = doc_with_blocks(vec![
                person_block(1, "Check tide-pool"),
                Block {
                    id: BlockId::new(2),
                    body: BlockBody::Agent(vec![Node::Paragraph(inlines)]),
                },
            ]);
            let summary = derive_why_summary(&doc, false);
            assert_eq!(
                summary.asked,
                Some(WhyQuestion {
                    text: expected_question.to_owned(),
                    kind: WhyQuestionKind::AgentMessage,
                }),
                "unexpected question for split slices: {parts:?}"
            );
        }
    }
}
