//! The text that a selection in the Conversation view copies.
//!
//! The view paints a block as a row of text runs: one paragraph, heading, code
//! body, table cell, lane row, tool argument or preview line each. This walk gives
//! the same runs in the same order, so a selection is two places in the document
//! and does not need the text on the screen.

use std::borrow::Cow;
use std::ops::Range;

use horizon_conversation::lane::lane_row_at;
use horizon_conversation::{
    Block, BlockBody, BlockId, ConversationDocument, DocumentLimits, Inline, ListItem, Node,
    is_background_notice_tool_call,
};

/// A place in the text of a [`ConversationDocument`], in document order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPoint {
    pub block: BlockId,
    /// Index of the text run in the block.
    pub run: usize,
    /// Characters before this place in the run.
    pub offset: usize,
}

/// One piece of text that the person can select, with what stands before it in a copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRun<'a> {
    /// Line breaks or the tab between the previous run and this one.
    gap: &'static str,
    /// List marker, for example `2. ` or `  - `.
    marker: String,
    pub text: Cow<'a, str>,
}

const PARAGRAPH_GAP: &str = "\n\n";
const LINE_GAP: &str = "\n";
const CELL_GAP: &str = "\t";
const LIST_INDENT: &str = "  ";

/// The text of `doc` in `range`. `tool_run_open` tells which tool runs show their
/// calls: a closed one shows no text that the person can select, so it gives none.
#[must_use]
pub fn copied_text(
    doc: &ConversationDocument,
    range: Range<TextPoint>,
    lane_rows: bool,
    tool_run_open: impl Fn(BlockId) -> bool,
) -> String {
    let mut out = String::new();
    let mut first = true;
    // Words from one item are words, not a list.
    let in_one_run = (range.start.block, range.start.run) == (range.end.block, range.end.run);
    let blocks = doc
        .blocks
        .iter()
        .filter(|block| (range.start.block..=range.end.block).contains(&block.id));
    for block in blocks {
        let runs = block_text_runs(block, lane_rows, tool_run_open(block.id));
        for (run, piece) in runs.iter().enumerate() {
            let place = (block.id, run);
            let start = if place == (range.start.block, range.start.run) {
                range.start.offset
            } else {
                0
            };
            let end = if place == (range.end.block, range.end.run) {
                range.end.offset
            } else {
                usize::MAX
            };
            let before = place < (range.start.block, range.start.run);
            let after = place > (range.end.block, range.end.run);
            let text = char_slice(&piece.text, start..end);
            // An end that only touches a run does not take it. An empty cell or line has its place.
            if before || after || (text.is_empty() && !piece.text.is_empty()) {
                continue;
            }
            if !first {
                out.push_str(piece.gap);
            }
            if start == 0 && !in_one_run {
                out.push_str(&piece.marker);
            }
            out.push_str(text);
            first = false;
        }
    }
    out
}

/// The text runs of `block` in the order in which the view paints them.
#[must_use]
pub fn block_text_runs(block: &Block, lane_rows: bool, tool_run_open: bool) -> Vec<TextRun<'_>> {
    let mut runs = Runs::default();
    match &block.body {
        BlockBody::Person(nodes) => runs.nodes(nodes, 0, 0, false),
        BlockBody::Agent(nodes) => runs.nodes(nodes, 0, 0, lane_rows),
        // One background notice is a row of its own, and its text cannot be selected.
        BlockBody::ToolRun(calls) if matches!(calls.as_slice(), [call] if is_background_notice_tool_call(call)) => {}
        BlockBody::ToolRun(calls) if tool_run_open => {
            for call in calls {
                if !call.argument.is_empty() {
                    runs.push(LINE_GAP, call.argument.as_str());
                }
                for line in &call.preview {
                    runs.push(LINE_GAP, line.as_str());
                }
            }
        }
        BlockBody::Question(question) => {
            runs.push(LINE_GAP, question.title.as_str());
            if let Some(prompt) = question.prompt.as_deref().filter(|prompt| !prompt.is_empty()) {
                runs.push(LINE_GAP, prompt);
            }
            for answer in &question.review {
                runs.push(LINE_GAP, answer.line());
            }
        }
        BlockBody::ToolRun(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => {}
    }
    runs.out
}

#[derive(Default)]
struct Runs<'a> {
    out: Vec<TextRun<'a>>,
    /// Markers of the list items that have no text yet.
    marker: String,
}

impl<'a> Runs<'a> {
    fn push(&mut self, gap: &'static str, text: impl Into<Cow<'a, str>>) {
        self.out.push(TextRun {
            gap: if self.out.is_empty() { PARAGRAPH_GAP } else { gap },
            marker: std::mem::take(&mut self.marker),
            text: text.into(),
        });
    }

    fn nodes(&mut self, nodes: &'a [Node], depth: usize, list_level: usize, lane_rows: bool) {
        if depth > DocumentLimits::MAX_NESTING_DEPTH {
            return;
        }
        let gap = if list_level > 0 { LINE_GAP } else { PARAGRAPH_GAP };
        let mut after_lane_row = false;
        for (idx, node) in nodes.iter().enumerate() {
            let lane_row = if lane_rows { lane_row_at(nodes, idx) } else { None };
            let is_lane_row = lane_row.is_some();
            match node {
                Node::Paragraph(inlines) => match lane_row {
                    Some(line) => self.push(if after_lane_row { LINE_GAP } else { gap }, line.row_text()),
                    None => self.push(gap, inline_text(inlines)),
                },
                Node::Heading { text, .. } => self.push(gap, inline_text(text)),
                Node::List { ordered, start, items } => {
                    let first = self.out.len();
                    for (item, index) in items.iter().zip(0_u64..) {
                        self.item(item, ordered.then(|| start.saturating_add(index)), depth, list_level);
                    }
                    if first > 0
                        && let Some(run) = self.out.get_mut(first)
                    {
                        run.gap = gap;
                    }
                }
                Node::Quote(children) => self.nodes(children, depth + 1, list_level, false),
                Node::Code { text, .. } => self.push(gap, text.as_str()),
                Node::Table { head, rows } => self.table(head, rows, gap),
                Node::Embed(_) => {}
            }
            after_lane_row = is_lane_row;
        }
    }

    fn item(&mut self, item: &'a ListItem, number: Option<u64>, depth: usize, list_level: usize) {
        let outer = self.marker.len();
        if outer == 0 {
            self.marker.push_str(&LIST_INDENT.repeat(list_level));
        }
        match (item.task, number) {
            (Some(true), _) => self.marker.push_str("- [x] "),
            (Some(false), _) => self.marker.push_str("- [ ] "),
            (None, Some(number)) => self.marker.extend([number.to_string().as_str(), ". "]),
            (None, None) => self.marker.push_str("- "),
        }
        let first = self.out.len();
        self.nodes(&item.nodes, depth + 1, list_level + 1, false);
        if self.out.len() == first {
            // An item without text leaves no marker for the next one.
            self.marker.truncate(outer);
        }
    }

    fn table(&mut self, head: &'a [Vec<Inline>], rows: &'a [Vec<Vec<Inline>>], gap: &'static str) {
        let columns = rows.iter().map(Vec::len).fold(head.len(), usize::max);
        let head = Some(head).filter(|head| !head.is_empty());
        for (row, cells) in head.into_iter().chain(rows.iter().map(Vec::as_slice)).enumerate() {
            for column in 0..columns {
                let gap = match (row, column) {
                    (0, 0) => gap,
                    (_, 0) => LINE_GAP,
                    _ => CELL_GAP,
                };
                // The view paints the missing cells of a short row too.
                self.push(
                    gap,
                    cells.get(column).map_or(Cow::Borrowed(""), |cell| inline_text(cell)),
                );
            }
        }
    }
}

fn inline_text(inlines: &[Inline]) -> Cow<'_, str> {
    match inlines {
        [single] => Cow::Borrowed(&single.text),
        _ => Cow::Owned(inlines.iter().map(|inline| inline.text.as_str()).collect()),
    }
}

fn char_slice(text: &str, chars: Range<usize>) -> &str {
    let byte_at = |chars: usize| text.char_indices().nth(chars).map_or(text.len(), |(byte, _)| byte);
    let start = byte_at(chars.start);
    &text[start..byte_at(chars.end).max(start)]
}
