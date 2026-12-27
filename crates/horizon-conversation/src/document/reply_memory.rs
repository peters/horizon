//! Memory of the agent reply that can continue above the parse window.
//!
//! A reader finds a conversation only when a marker is in its input. One
//! reply that is longer than the parse window pushes its only marker out of
//! that input. This module keeps the line of that marker from the build that
//! still saw it, and gives it back to the reader as an
//! [`OpenReply`] while the lines prove that the stream is the same.

use crate::model::{BlockBody, ConversationDocument};
use crate::reader::wrap::update_fence;
use crate::reader::{OpenReply, TerminalLine};

/// Number of lines at the top of the new window that must be equal to the
/// same lines of the previous window.
const CONTIGUITY_PROOF_LINES: usize = 8;

/// Largest number of lines that the window can move back between two builds.
/// The line count of a terminal decreases when the agent program removes
/// rows below its last output, for example a status row. The window then
/// starts some lines above the previous window.
const MAX_BACK_STEP_LINES: usize = 256;

type Fence = Option<(char, usize)>;

/// One agent reply and the code fence state of its lines in the last window.
#[derive(Clone, Debug)]
struct ReplyTrack {
    marker_line: u64,
    /// Line of the block that follows the reply, when one exists.
    end_line: Option<u64>,
    /// First line that `fence_after` covers.
    scan_start: u64,
    /// Fence that is open before `scan_start`.
    fence_before: Fence,
    /// `fence_after[i]` is the fence that is open after line `scan_start + i`.
    fence_after: Vec<Fence>,
    /// The fence that is open before each of the lines directly above
    /// `scan_start`, from an earlier window. The last entry is for the line
    /// `scan_start - 1`.
    fence_above: Vec<Fence>,
}

impl ReplyTrack {
    fn scan(marker_line: u64, end_line: Option<u64>, window_base: u64, slice: &[TerminalLine], cut: Fence) -> Self {
        let marker_in_window = marker_line >= window_base;
        let scan_start = marker_line.max(window_base);
        let first = usize::try_from(scan_start - window_base).unwrap_or(usize::MAX);
        let last = end_line.map_or(slice.len(), |end| {
            usize::try_from(end.saturating_sub(window_base))
                .unwrap_or(usize::MAX)
                .min(slice.len())
        });
        let mut fence = if marker_in_window { None } else { cut };
        let fence_before = fence;
        let mut fence_after = Vec::with_capacity(last.saturating_sub(first));
        for (offset, line) in slice.iter().enumerate().take(last).skip(first) {
            let text = line.text.trim_start_matches(' ');
            // The marker line holds the marker and then the first text.
            let text = if marker_in_window && offset == first {
                text.split_once(' ')
                    .map_or("", |(_, rest)| rest.trim_start_matches(' '))
            } else {
                text
            };
            update_fence(&mut fence, text);
            fence_after.push(fence);
        }
        Self {
            marker_line,
            end_line,
            scan_start,
            fence_before,
            fence_after,
            fence_above: Vec::new(),
        }
    }

    /// Keep the fence state of the lines above this track that `earlier`
    /// saw, so that a window that moves back can continue the reply.
    fn with_lines_above(mut self, earlier: &Self) -> Self {
        let first = self
            .scan_start
            .saturating_sub(MAX_BACK_STEP_LINES as u64)
            .max(self.marker_line.saturating_add(1));
        let mut above: Vec<Fence> = (first..self.scan_start)
            .rev()
            .map_while(|line| earlier.fence_before_line(line))
            .collect();
        above.reverse();
        self.fence_above = above;
        self
    }

    /// Fence that is open before `line`, when this track saw the line before it.
    fn fence_before_line(&self, line: u64) -> Option<Fence> {
        if line == self.scan_start {
            return Some(self.fence_before);
        }
        if line < self.scan_start {
            let back = usize::try_from(self.scan_start - line).ok()?;
            let index = self.fence_above.len().checked_sub(back)?;
            return self.fence_above.get(index).copied();
        }
        let index = usize::try_from(line.checked_sub(self.scan_start)?.checked_sub(1)?).ok()?;
        self.fence_after.get(index).copied()
    }

    /// Whether the marker is above a window that starts at `window_base`
    /// while the reply still has lines in that window.
    fn is_cut_at(&self, window_base: u64) -> bool {
        self.marker_line < window_base && self.end_line.is_none_or(|end| window_base < end)
    }
}

/// The replies of the last build that can continue above the next window.
#[derive(Clone, Debug, Default)]
pub(super) struct ReplyMemory {
    /// The reply that the last build continued from above its window.
    cut: Option<ReplyTrack>,
    /// The last block of the last build, when it is an agent reply with its
    /// marker in the window.
    tail: Option<ReplyTrack>,
}

/// The windows of two builds one after the other.
pub(super) struct WindowStep<'a> {
    pub prev_base: u64,
    pub prev_hashes: &'a [u64],
    pub base: u64,
    pub hashes: &'a [u64],
}

impl WindowStep<'_> {
    /// Whether the two windows hold the same stream: the window that starts
    /// lower starts in the other window with equal lines. The new window can
    /// start a small number of lines above the previous window.
    fn is_contiguous(&self) -> bool {
        let (upper, lower, shift) = if self.base >= self.prev_base {
            (self.prev_hashes, self.hashes, self.base - self.prev_base)
        } else {
            (self.hashes, self.prev_hashes, self.prev_base - self.base)
        };
        let Ok(shift) = usize::try_from(shift) else {
            return false;
        };
        if self.base < self.prev_base && shift > MAX_BACK_STEP_LINES {
            return false;
        }
        let Some(overlap) = upper.get(shift..) else {
            return false;
        };
        overlap.len() >= CONTIGUITY_PROOF_LINES
            && lower.len() >= CONTIGUITY_PROOF_LINES
            && overlap[..CONTIGUITY_PROOF_LINES] == lower[..CONTIGUITY_PROOF_LINES]
    }
}

impl ReplyMemory {
    pub(super) const fn new() -> Self {
        Self { cut: None, tail: None }
    }

    pub(super) fn forget(&mut self) {
        *self = Self::default();
    }

    /// Line of the marker of the reply that the last build continued from
    /// above its window.
    pub(super) fn continued_marker_line(&self) -> Option<u64> {
        self.cut.as_ref().map(|track| track.marker_line)
    }

    /// The reply that continues from above the window of `step`, when the
    /// last build saw it and the lines prove the same stream.
    pub(super) fn open_reply(&self, step: &WindowStep<'_>) -> Option<OpenReply> {
        let track = [self.cut.as_ref(), self.tail.as_ref()]
            .into_iter()
            .flatten()
            .find(|track| track.is_cut_at(step.base))?;
        if !step.is_contiguous() {
            return None;
        }
        Some(OpenReply {
            marker_line: track.marker_line,
            fence: track.fence_before_line(step.base)?,
        })
    }

    /// Record the replies of `doc`, which the builder made from `slice` with
    /// the continuation `continued`.
    pub(super) fn record(
        &mut self,
        doc: &ConversationDocument,
        continued: Option<OpenReply>,
        window_base: u64,
        slice: &[TerminalLine],
        reply_marker: Option<u64>,
    ) {
        let cut = continued.map(|open| {
            let end_line = doc.blocks.get(1).map(|block| block.id.line());
            let track = ReplyTrack::scan(open.marker_line, end_line, window_base, slice, open.fence);
            let earlier = [self.cut.as_ref(), self.tail.as_ref()]
                .into_iter()
                .flatten()
                .find(|earlier| earlier.marker_line == open.marker_line);
            match earlier {
                Some(earlier) => track.with_lines_above(earlier),
                None => track,
            }
        });
        self.cut = cut;
        self.tail = doc
            .blocks
            .last()
            .filter(|block| doc.has_conversation_form && matches!(block.body, BlockBody::Agent(_)))
            .map(|block| block.id.line())
            .filter(|&line| line >= window_base && Some(line) == reply_marker)
            .map(|line| ReplyTrack::scan(line, None, window_base, slice, None));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{IncrementalDocumentBuilder, build};
    use crate::model::{AgentKind, BlockBody, ConversationDocument, Node};
    use crate::reader::{ReaderLimits, TerminalLine, TerminalLines};

    const MARKER_LINE: u64 = 2;
    const STEP_LINES: usize = 40;

    fn reply_start() -> Vec<String> {
        vec![
            "❯ Describe every tide station".to_owned(),
            String::new(),
            "● Station report follows.".to_owned(),
        ]
    }

    fn reply_lines(start: usize, count: usize) -> Vec<String> {
        (start..start + count)
            .map(|idx| format!("  Station {idx:04} reports a nominal water level."))
            .collect()
    }

    /// The row that Horizon writes at a clear.
    const MARK: &str = "Conversation cleared";

    fn input(raw: &[String]) -> TerminalLines {
        TerminalLines {
            base_line: 0,
            lines: raw
                .iter()
                .map(|row| {
                    let mut line = TerminalLine::from_raw(row);
                    if row == MARK {
                        line.mark_clear();
                    }
                    line
                })
                .collect(),
        }
    }

    /// Give `raw` to the builder as a stream, one step of lines at a time.
    fn stream(builder: &mut IncrementalDocumentBuilder, raw: &[String], from: usize) -> ConversationDocument {
        let mut end = from.min(raw.len());
        loop {
            let doc = builder.build(&input(&raw[..end])).clone();
            if end == raw.len() {
                return doc;
            }
            end = (end + STEP_LINES).min(raw.len());
        }
    }

    fn cut_reply() -> (IncrementalDocumentBuilder, Vec<String>) {
        let mut raw = reply_start();
        raw.extend(reply_lines(0, ReaderLimits::MAX_PARSED_LINES + 600));
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let doc = stream(&mut builder, &raw, 3);
        assert!(doc.has_conversation_form);
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
        (builder, raw)
    }

    #[test]
    fn reply_longer_than_the_window_keeps_its_form_and_its_marker_id() {
        let mut raw = reply_start();
        raw.extend(reply_lines(0, ReaderLimits::MAX_PARSED_LINES + 600));
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let mut end = 3;
        while end <= raw.len() {
            let doc = builder.build(&input(&raw[..end]));
            assert!(doc.has_conversation_form, "no conversation form at {end} lines");
            let reply = doc
                .blocks
                .iter()
                .find(|block| matches!(block.body, BlockBody::Agent(_)));
            assert_eq!(
                reply.map(|block| block.id.line()),
                Some(MARKER_LINE),
                "the reply changed its id at {end} lines"
            );
            end += STEP_LINES;
        }
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
        let doc = builder.build(&input(&raw)).clone();
        assert_eq!(doc.blocks.len(), 1, "the window holds only the rest of the reply");
        let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
            panic!("the first block must be the agent reply");
        };
        assert!(matches!(nodes.first(), Some(Node::Paragraph(_))));

        let stateless = build(AgentKind::Claude, &input(&raw), None);
        assert!(
            !stateless.has_conversation_form,
            "a build without the memory finds no marker in this window"
        );
    }

    #[test]
    fn reply_that_fits_the_window_is_not_continued() {
        let mut raw = reply_start();
        raw.extend(reply_lines(0, ReaderLimits::MAX_PARSED_LINES - 100));
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let doc = stream(&mut builder, &raw, 3);
        assert!(doc.has_conversation_form);
        assert_eq!(builder.continued_reply(), None);
        assert_eq!(doc.blocks, build(AgentKind::Claude, &input(&raw), None).blocks);
    }

    #[test]
    fn next_marker_keeps_the_cut_reply_until_it_leaves_the_window() {
        let (mut builder, mut raw) = cut_reply();
        let next_person = raw.len() as u64 + 1;
        raw.extend([
            String::new(),
            "❯ Which station is the highest?".to_owned(),
            String::new(),
            "● Station 0042 is the highest.".to_owned(),
        ]);
        let from = raw.len();
        let doc = stream(&mut builder, &raw, from);
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
        let ids: Vec<u64> = doc.blocks.iter().map(|block| block.id.line()).collect();
        assert_eq!(ids, vec![MARKER_LINE, next_person, next_person + 2]);

        // Short turns follow until the rest of the first reply leaves the window.
        let from = raw.len();
        for turn in 0..ReaderLimits::MAX_PARSED_LINES / 4 + 10 {
            raw.extend([
                String::new(),
                format!("❯ Check station {turn:04}"),
                String::new(),
                format!("● Station {turn:04} is nominal."),
            ]);
        }
        let doc = stream(&mut builder, &raw, from);
        assert_eq!(builder.continued_reply(), None);
        assert_eq!(doc.blocks, build(AgentKind::Claude, &input(&raw), None).blocks);
        assert!(doc.blocks.iter().all(|block| block.id.line() != MARKER_LINE));
    }

    #[test]
    fn clear_ends_the_reply_and_keeps_it_above_the_line() {
        let (mut builder, mut raw) = cut_reply();
        let clear_line = raw.len() as u64 + 1;
        raw.extend([
            String::new(),
            MARK.to_owned(),
            " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned(),
            " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned(),
            String::new(),
            "❯ Start a new report".to_owned(),
            String::new(),
            "● The new report is empty.".to_owned(),
        ]);
        let from = raw.len();
        let doc = stream(&mut builder, &raw, from);
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
        let ids: Vec<u64> = doc.blocks.iter().map(|block| block.id.line()).collect();
        assert_eq!(ids, vec![MARKER_LINE, clear_line, clear_line + 4, clear_line + 6]);
        assert!(doc.blocks[1].is_clear_divider());
        assert!(!format!("{:?}", doc.blocks[0].body).contains("The new report"));
    }

    #[test]
    fn agent_restart_in_the_same_terminal_keeps_the_old_reply_out_of_the_new_turns() {
        let (mut builder, mut raw) = cut_reply();
        let new_person = raw.len() as u64 + 6;
        raw.extend([
            String::new(),
            "$ claude".to_owned(),
            " \x1b[38;5;209m▐▛███▛█\x1b[0m   Claude Code v2.1.99".to_owned(),
            " \x1b[38;5;209m▝▜█████▛\x1b[0m  Opus 5.5 · Claude Max".to_owned(),
            " \x1b[38;5;209m  ▘▘ ▝▝\x1b[0m    /work/tides".to_owned(),
            String::new(),
            "❯ Start a new report".to_owned(),
            String::new(),
            "● The new report is empty.".to_owned(),
        ]);
        let from = raw.len();
        let doc = stream(&mut builder, &raw, from);
        assert!(doc.has_conversation_form);
        let ids: Vec<u64> = doc.blocks.iter().map(|block| block.id.line()).collect();
        assert_eq!(ids, vec![MARKER_LINE, new_person, new_person + 2]);
        // The rest of the old reply stays one block of the old reply, above the
        // new turns. No line of it is in a turn of the new session.
        for block in &doc.blocks[1..] {
            let text = format!("{:?}", block.body);
            assert!(!text.contains("nominal water level"), "{text}");
        }
        assert!(!format!("{:?}", doc.blocks[0].body).contains("The new report"));
    }

    #[test]
    fn new_stream_epoch_ends_the_continuation() {
        let (mut builder, mut raw) = cut_reply();
        builder.set_stream_epoch((0, 1));
        raw.extend(reply_lines(9_000, STEP_LINES));
        let doc = builder.build(&input(&raw));
        assert!(!doc.has_conversation_form);
        assert_eq!(builder.continued_reply(), None);
    }

    #[test]
    fn lines_that_do_not_continue_the_last_window_end_the_continuation() {
        let (mut builder, _) = cut_reply();
        let other = TerminalLines {
            base_line: 500,
            lines: reply_lines(20_000, ReaderLimits::MAX_PARSED_LINES + 600)
                .iter()
                .map(|line| TerminalLine::from_raw(line))
                .collect(),
        };
        let doc = builder.build(&other);
        assert!(!doc.has_conversation_form);
        assert_eq!(builder.continued_reply(), None);
    }

    /// An agent program can remove rows below its last output, for example a
    /// status row. The terminal then has fewer lines and the window starts
    /// above the previous window.
    #[test]
    fn window_that_moves_back_keeps_the_continuation() {
        let (mut builder, mut raw) = cut_reply();
        let reply_end = raw.len();
        raw.extend([String::new(), "  Working".to_owned(), String::new()]);
        assert!(builder.build(&input(&raw)).has_conversation_form);
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));

        raw.truncate(reply_end);
        let doc = builder.build(&input(&raw)).clone();
        assert!(doc.has_conversation_form, "the window moved back by three lines");
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
        assert_eq!(doc.blocks[0].id.line(), MARKER_LINE);

        raw.extend(reply_lines(30_000, STEP_LINES));
        assert!(builder.build(&input(&raw)).has_conversation_form);
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
    }

    #[test]
    fn window_that_moves_back_inside_a_code_fence_keeps_the_rest_as_code() {
        let mut raw = reply_start();
        raw.extend([String::new(), "  ```text".to_owned()]);
        raw.extend(
            (0..ReaderLimits::MAX_PARSED_LINES + 300).map(|idx| format!("  level[{idx:04}] = nominal * 2 # not prose")),
        );
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        stream(&mut builder, &raw, 3);
        raw.truncate(raw.len() - 5);
        let doc = builder.build(&input(&raw));
        let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
            panic!("the first block must be the agent reply");
        };
        assert!(
            matches!(nodes.as_slice(), [Node::Code { .. }]),
            "the rest of the fence is one code node: {nodes:?}"
        );
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
    }

    #[test]
    fn window_that_moves_back_more_than_the_limit_ends_the_continuation() {
        let (mut builder, mut raw) = cut_reply();
        raw.truncate(raw.len() - super::MAX_BACK_STEP_LINES - 1);
        let doc = builder.build(&input(&raw));
        assert!(!doc.has_conversation_form);
        assert_eq!(builder.continued_reply(), None);
    }

    #[test]
    fn cut_inside_a_code_fence_keeps_the_rest_as_code() {
        let mut raw = reply_start();
        raw.extend([String::new(), "  ```text".to_owned()]);
        raw.extend(
            (0..ReaderLimits::MAX_PARSED_LINES + 300).map(|idx| format!("  level[{idx:04}] = nominal * 2 # not prose")),
        );
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let doc = stream(&mut builder, &raw, 3);
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE));
        let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
            panic!("the first block must be the agent reply");
        };
        assert_eq!(nodes.len(), 1, "the rest of the fence is one code node: {nodes:?}");
        let Some(Node::Code { text, .. }) = nodes.first() else {
            panic!("the rest of the fence must stay code: {nodes:?}");
        };
        assert!(
            text.starts_with("level["),
            "the code starts at a line boundary: {text:?}"
        );

        let from = raw.len();
        raw.extend([
            "  ```".to_owned(),
            String::new(),
            "  All stations are nominal.".to_owned(),
        ]);
        let doc = stream(&mut builder, &raw, from);
        let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
            panic!("the first block must be the agent reply");
        };
        assert!(
            matches!(nodes.as_slice(), [Node::Code { .. }, Node::Paragraph(_)]),
            "the fence closes and prose follows: {nodes:?}"
        );
    }
}
