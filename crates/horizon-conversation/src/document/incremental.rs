//! Incremental conversation document builder for O(changed tail) streaming
//! updates that stay bit-for-bit identical to [`super::build`].
//!
//! One exception: when one agent reply is longer than the parse window, the
//! builder remembers the marker that left the window and continues that reply
//! (see [`super::reply_memory`]). [`super::build`] has no memory and finds no
//! conversation in that window.
//!
//! When a terminal streams new output at the tail (including when the 2,000-line
//! parse window slides forward by evicting old lines at the top), unchanged
//! completed turns between safe `BlockBody::Person` synchronization boundaries
//! are reused verbatim without re-running the reader, Markdown parser, syntax
//! highlighter, or document validator on them.

use crate::model::{
    AgentKind, Block, BlockBody, ConversationDocument, ConversationDocumentBuilder, DocumentLimits, Node,
};
use crate::reader::{
    OpenReply, RawBlockContent, ReaderLimits, ReaderStability, TerminalColor, TerminalLine, TerminalLines,
    read_with_stability_with_min_width,
};

use super::build_from_raw_with_kind;
use super::reply_memory::{ReplyMemory, WindowStep};

/// Maximum number of lines re-parsed at the top when the trailing parse window
/// slides forward; larger head shifts fall back to a full build.
const MAX_INCREMENTAL_HEAD_LINES: usize = 256;

struct ResolvedHead {
    blocks: Vec<Block>,
    embeds: Vec<usize>,
    stability: Option<ReaderStability>,
    head_end_abs: u64,
    middle_start_idx: usize,
}

// A rendered agent block alone cannot prove a reply marker. Unmarked
// text at the real start and images from tools also render as agent blocks.
#[derive(Clone, Debug)]
struct CachedDocument {
    doc: ConversationDocument,
    reply_marker: Option<u64>,
}

fn read_window(
    kind: AgentKind,
    input: &TerminalLines,
    previous: Option<&ConversationDocument>,
    min_width: usize,
    open: Option<OpenReply>,
) -> (CachedDocument, ReaderStability) {
    let (raw, stability) = read_with_stability_with_min_width(kind, input, false, min_width, open);
    let reply_marker = raw
        .blocks
        .last()
        .filter(|block| {
            matches!(
                block.content,
                RawBlockContent::Agent {
                    is_monospace: false,
                    ..
                }
            )
        })
        .map(|block| block.id);
    let (doc, _) = build_from_raw_with_kind(kind, &raw, Some(input), previous);
    (CachedDocument { doc, reply_marker }, stability)
}

/// Stateful per-panel incremental builder for [`ConversationDocument`].
///
/// Produces a [`ConversationDocument`] identical to calling [`super::build`]
/// on the full trailing window, except while it continues a reply whose
/// marker left that window ([`Self::continued_reply`]).
#[derive(Clone, Debug)]
pub struct IncrementalDocumentBuilder {
    kind: AgentKind,
    prev_base_line: u64,
    clipped_start: bool,
    prev_line_hashes: Vec<u64>,
    prev_doc: Option<CachedDocument>,
    prev_stability: Option<ReaderStability>,
    prev_block_embeds: Vec<usize>,
    last_was_incremental: bool,
    reply_memory: ReplyMemory,
    stream_epoch: (u64, u64),
}

impl IncrementalDocumentBuilder {
    /// Create a fresh incremental builder for `kind`.
    #[must_use]
    pub const fn new(kind: AgentKind) -> Self {
        Self {
            kind,
            prev_base_line: 0,
            clipped_start: false,
            prev_line_hashes: Vec::new(),
            prev_doc: None,
            prev_stability: None,
            prev_block_embeds: Vec::new(),
            last_was_incremental: false,
            reply_memory: ReplyMemory::new(),
            stream_epoch: (0, 0),
        }
    }

    /// Name the terminal stream of the next [`Self::build`] call. A new value
    /// ends the continuation of a reply from above the parse window, because
    /// the lines of the last build are then no proof for the next build.
    pub fn set_stream_epoch(&mut self, epoch: (u64, u64)) {
        if self.stream_epoch != epoch {
            self.stream_epoch = epoch;
            self.reply_memory.forget();
        }
    }

    /// Line of the marker of the agent reply that the latest document
    /// continues from above the parse window. The first block of that
    /// document has this line as its id.
    #[must_use]
    pub fn continued_reply(&self) -> Option<u64> {
        self.reply_memory.continued_marker_line()
    }

    /// Latest built document, if any.
    #[must_use]
    pub const fn current(&self) -> Option<&ConversationDocument> {
        match &self.prev_doc {
            Some(cached) => Some(&cached.doc),
            None => None,
        }
    }

    /// Whether the most recent [`Self::build`] call took the incremental path
    /// instead of rebuilding the entire window.
    #[must_use]
    pub const fn last_was_incremental(&self) -> bool {
        self.last_was_incremental
    }

    /// Build the next [`ConversationDocument`] from `input`, reusing unchanged
    /// completed turns when safe and falling back to [`super::build`] otherwise.
    pub fn build(&mut self, input: &TerminalLines) -> &ConversationDocument {
        let slice_start = input.lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
        let window_base = input.base_line.saturating_add(slice_start as u64);
        let slice = &input.lines[slice_start..];
        let new_hashes: Vec<u64> = slice.iter().map(hash_terminal_line).collect();

        // The text and line numbers can stay equal while the evidence for
        // the first block changes. Keep the document for revision comparison.
        if self.clipped_start != input.clipped_start() {
            self.clipped_start = input.clipped_start();
            self.prev_stability = None;
        }
        let open_reply = self.reply_memory.open_reply(&WindowStep {
            prev_base: self.prev_base_line,
            prev_hashes: &self.prev_line_hashes,
            base: window_base,
            hashes: &new_hashes,
        });
        let continued = open_reply.and_then(|open| self.build_continued(input, open));
        let continued_reply = continued.as_ref().and(open_reply);
        if let Some(cached) = continued {
            // A document with a continued first block has no stateless
            // equal, so the next build cannot splice it.
            self.prev_base_line = window_base;
            self.prev_line_hashes = new_hashes;
            self.prev_block_embeds = cached.doc.blocks.iter().map(count_block_embeds).collect();
            self.prev_doc = Some(cached);
            self.prev_stability = None;
            self.last_was_incremental = false;
        } else if let Some((doc, stability, embeds)) = self.try_incremental(window_base, slice, &new_hashes) {
            self.prev_base_line = window_base;
            self.prev_line_hashes = new_hashes;
            self.prev_doc = Some(doc);
            self.prev_stability = Some(stability);
            self.prev_block_embeds = embeds;
            self.last_was_incremental = true;
        } else {
            let (cached, stability) = read_window(self.kind, input, self.current(), 0, None);
            let embeds = cached.doc.blocks.iter().map(count_block_embeds).collect();
            self.prev_base_line = window_base;
            self.prev_line_hashes = new_hashes;
            self.prev_doc = Some(cached);
            self.prev_stability = Some(stability);
            self.prev_block_embeds = embeds;
            self.last_was_incremental = false;
        }
        if let Some(cached) = self.prev_doc.as_ref() {
            self.reply_memory
                .record(&cached.doc, continued_reply, window_base, slice, cached.reply_marker);
        }

        // SAFETY-free invariant: `prev_doc` was just set to `Some(...)` in both branches.
        self.current().unwrap_or_else(|| unreachable!())
    }

    /// Build `input` as the continuation of `open`. Returns `None` when the
    /// reader did not continue that reply, for example after a clear.
    fn build_continued(&self, input: &TerminalLines, open: OpenReply) -> Option<CachedDocument> {
        let (cached, _) = read_window(self.kind, input, self.current(), 0, Some(open));
        let doc = &cached.doc;
        let first = doc.blocks.first()?;
        (doc.has_conversation_form && first.id.line() == open.marker_line && matches!(first.body, BlockBody::Agent(_)))
            .then_some(cached)
    }

    fn try_incremental(
        &self,
        window_base: u64,
        slice: &[TerminalLine],
        new_hashes: &[u64],
    ) -> Option<(CachedDocument, ReaderStability, Vec<usize>)> {
        let cached = self.prev_doc.as_ref()?;
        let prev_doc = &cached.doc;
        let prev_stability = self.prev_stability.as_ref()?;
        if !prev_doc.has_conversation_form
            || prev_doc.blocks.len() < 4
            || prev_doc.blocks.len() >= DocumentLimits::MAX_BLOCKS
            || !prev_doc.agent_sent_files.is_empty()
            || prev_doc.blocks.len() != self.prev_block_embeds.len()
        {
            return None;
        }

        let prev_end = self.prev_base_line.checked_add(self.prev_line_hashes.len() as u64)?;
        if window_base < self.prev_base_line || window_base > prev_end {
            return None;
        }

        if window_base == self.prev_base_line && new_hashes == self.prev_line_hashes.as_slice() {
            return Some((cached.clone(), prev_stability.clone(), self.prev_block_embeds.clone()));
        }

        let stable_before = prev_stability.stable_before_line()?;
        let first_changed_rel =
            find_first_changed_rel(window_base, self.prev_base_line, &self.prev_line_hashes, new_hashes);
        let first_changed_abs = window_base.saturating_add(first_changed_rel as u64);
        let tail_cutoff = stable_before.min(first_changed_abs);

        let tail_blk_idx = prev_doc.blocks.iter().enumerate().rev().find_map(|(idx, block)| {
            (idx > 0
                && matches!(block.body, BlockBody::Person(_))
                && block.id.line() >= window_base
                && block.id.line() <= tail_cutoff
                && block.id.line() < first_changed_abs)
                .then_some(idx)
        })?;
        let tail_abs_line = prev_doc.blocks[tail_blk_idx].id.line();
        let tail_rel = usize::try_from(tail_abs_line.checked_sub(window_base)?).ok()?;
        if tail_rel >= slice.len() {
            return None;
        }

        let known_prefix_width = if prev_stability
            .layout
            .earliest_max_line_width_line
            .is_some_and(|line| line >= window_base && line < tail_abs_line)
            || prev_stability
                .layout
                .max_line_width_line
                .is_some_and(|line| line >= window_base && line < tail_abs_line)
        {
            prev_stability.layout.max_line_width
        } else {
            0
        };

        let resolved_head = self.resolve_incremental_head(
            prev_doc,
            prev_stability,
            window_base,
            slice,
            tail_blk_idx,
            tail_rel,
            known_prefix_width,
        )?;
        if resolved_head.middle_start_idx >= tail_blk_idx {
            return None;
        }

        let tail_input = TerminalLines {
            base_line: tail_abs_line,
            lines: slice[tail_rel..].to_vec(),
        };
        let (tail, tail_stability) = read_window(self.kind, &tail_input, None, known_prefix_width, None);
        let tail_doc = tail.doc;
        if !tail_doc.has_conversation_form
            || !tail_doc.agent_sent_files.is_empty()
            || !matches!(tail_doc.blocks.first().map(|b| &b.body), Some(BlockBody::Person(_)))
            || tail_doc.blocks.first().map(|b| b.id.line()) != Some(tail_abs_line)
            || !prev_stability.can_splice_tail(tail_abs_line, window_base, self.prev_base_line, &tail_stability)
        {
            return None;
        }

        let (doc, embeds) = self.assemble_spliced_document(
            prev_doc,
            resolved_head.blocks,
            resolved_head.embeds,
            resolved_head.middle_start_idx,
            tail_blk_idx,
            tail_doc,
        )?;
        let merged_stability = prev_stability.merge_after_splice(
            resolved_head.stability.as_ref(),
            resolved_head.head_end_abs,
            tail_abs_line,
            &tail_stability,
        );
        Some((
            CachedDocument {
                doc,
                reply_marker: tail.reply_marker,
            },
            merged_stability,
            embeds,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_incremental_head(
        &self,
        prev_doc: &ConversationDocument,
        prev_stability: &ReaderStability,
        window_base: u64,
        slice: &[TerminalLine],
        tail_blk_idx: usize,
        tail_rel: usize,
        known_prefix_width: usize,
    ) -> Option<ResolvedHead> {
        if window_base == self.prev_base_line {
            return Some(ResolvedHead {
                blocks: Vec::new(),
                embeds: Vec::new(),
                stability: None,
                head_end_abs: window_base,
                middle_start_idx: 0,
            });
        }
        let first_sync_idx = prev_doc.blocks[..tail_blk_idx]
            .iter()
            .enumerate()
            .find_map(|(idx, block)| {
                (matches!(block.body, BlockBody::Person(_)) && block.id.line() >= window_base).then_some(idx)
            })?;
        let head_end_abs = prev_doc.blocks[first_sync_idx].id.line();
        let head_rel = usize::try_from(head_end_abs.checked_sub(window_base)?).ok()?;
        if head_rel > MAX_INCREMENTAL_HEAD_LINES || head_rel > tail_rel {
            return None;
        }
        if head_rel == 0 {
            return Some(ResolvedHead {
                blocks: Vec::new(),
                embeds: Vec::new(),
                stability: None,
                head_end_abs,
                middle_start_idx: first_sync_idx,
            });
        }
        let head_end_excl = head_rel.saturating_add(1).min(slice.len());
        let mut head_input = TerminalLines {
            base_line: window_base,
            lines: slice[..head_end_excl].to_vec(),
        };
        if self.clipped_start {
            head_input.lines.first_mut()?.mark_preceded();
        }
        let (head, head_stability) = read_window(self.kind, &head_input, None, known_prefix_width, None);
        let mut head_doc = head.doc;
        if !head_doc.agent_sent_files.is_empty()
            || !matches!(head_doc.blocks.last().map(|b| &b.body), Some(BlockBody::Person(_)))
            || head_doc.blocks.last().map(|b| b.id.line()) != Some(head_end_abs)
            || !prev_stability.can_splice_head(head_end_abs, &head_stability)
        {
            return None;
        }
        head_doc.blocks.pop();
        let embeds: Vec<usize> = head_doc.blocks.iter().map(count_block_embeds).collect();
        Some(ResolvedHead {
            blocks: head_doc.blocks,
            embeds,
            stability: Some(head_stability),
            head_end_abs,
            middle_start_idx: first_sync_idx,
        })
    }

    fn assemble_spliced_document(
        &self,
        prev_doc: &ConversationDocument,
        head_blocks: Vec<Block>,
        head_embeds: Vec<usize>,
        middle_start_idx: usize,
        tail_blk_idx: usize,
        tail_doc: ConversationDocument,
    ) -> Option<(ConversationDocument, Vec<usize>)> {
        let middle_blocks = &prev_doc.blocks[middle_start_idx..tail_blk_idx];
        let middle_embeds = &self.prev_block_embeds[middle_start_idx..tail_blk_idx];
        let tail_embeds: Vec<usize> = tail_doc.blocks.iter().map(count_block_embeds).collect();

        let total_blocks = head_blocks.len() + middle_blocks.len() + tail_doc.blocks.len();
        if total_blocks >= DocumentLimits::MAX_BLOCKS {
            return None;
        }
        let total_embeds: usize = head_embeds
            .iter()
            .chain(middle_embeds.iter())
            .chain(tail_embeds.iter())
            .copied()
            .sum();
        if total_embeds >= DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
            return None;
        }
        if let (Some(h_last), Some(m_first)) = (head_blocks.last(), middle_blocks.first())
            && h_last.id.line() >= m_first.id.line()
        {
            return None;
        }
        if let (Some(m_last), Some(t_first)) = (middle_blocks.last(), tail_doc.blocks.first())
            && m_last.id.line() >= t_first.id.line()
        {
            return None;
        }

        let unchanged = head_blocks.len() == middle_start_idx
            && prev_doc.blocks.len() == total_blocks
            && prev_doc.blocks[..middle_start_idx] == head_blocks[..]
            && prev_doc.blocks[tail_blk_idx..] == tail_doc.blocks[..]
            && prev_doc.status == tail_doc.status
            && prev_doc.queued_previews == tail_doc.queued_previews
            && prev_doc.permission_prompt == tail_doc.permission_prompt;
        let revision = if unchanged {
            prev_doc.revision
        } else {
            prev_doc.revision.saturating_add(1)
        };

        let mut blocks = Vec::with_capacity(total_blocks);
        blocks.extend(head_blocks);
        blocks.extend_from_slice(middle_blocks);
        blocks.extend(tail_doc.blocks);

        let mut embeds = Vec::with_capacity(total_blocks);
        embeds.extend(head_embeds);
        embeds.extend_from_slice(middle_embeds);
        embeds.extend(tail_embeds);

        let mut builder = ConversationDocumentBuilder::new(revision).has_conversation_form(true);
        builder = builder.queued_previews(tail_doc.queued_previews).ok()?;
        if let Some(status) = tail_doc.status {
            builder = builder.status(status).ok()?;
        }
        if let Some(prompt) = tail_doc.permission_prompt {
            builder = builder.permission_prompt(prompt).ok()?;
        }
        let mut doc = builder.build();
        doc.blocks = blocks;
        Some((doc, embeds))
    }
}

fn find_first_changed_rel(window_base: u64, prev_base: u64, prev_hashes: &[u64], new_hashes: &[u64]) -> usize {
    let offset = usize::try_from(window_base.saturating_sub(prev_base)).unwrap_or(prev_hashes.len());
    let prev_overlap = prev_hashes.get(offset..).unwrap_or(&[]);
    let common = prev_overlap.len().min(new_hashes.len());
    for i in 0..common {
        if prev_overlap[i] != new_hashes[i] {
            return i;
        }
    }
    common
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

fn hash_terminal_line(line: &TerminalLine) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut h = OFFSET;
    let mix = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(PRIME);
        }
    };
    if let Some((message, clipped)) = line.wrapped_message() {
        // A redraw can replace only the part after the reader prefix.
        mix(&mut h, &[u8::from(clipped)]);
        mix(&mut h, &hash_terminal_line(message).to_le_bytes());
    }
    mix(&mut h, &(line.text.len() as u64).to_le_bytes());
    mix(&mut h, line.text.as_bytes());
    mix(&mut h, &(line.runs.len() as u64).to_le_bytes());
    for run in &line.runs {
        mix(&mut h, &(run.start as u64).to_le_bytes());
        mix(&mut h, &(run.end as u64).to_le_bytes());
        hash_color(&mut h, run.fg, PRIME);
        hash_color(&mut h, run.bg, PRIME);
        mix(&mut h, &[run.attributes.bits()]);
        if let Some(uri) = &run.link_uri {
            mix(&mut h, &[1]);
            mix(&mut h, uri.as_bytes());
        } else {
            mix(&mut h, &[0]);
        }
    }
    h
}

fn hash_color(h: &mut u64, color: TerminalColor, prime: u64) {
    let bytes: [u8; 4] = match color {
        TerminalColor::DefaultForeground => [0, 0, 0, 0],
        TerminalColor::DefaultBackground => [1, 0, 0, 0],
        TerminalColor::Ansi(c) => [2, c, 0, 0],
        TerminalColor::Rgb(r, g, b) => [3, r, g, b],
    };
    for b in bytes {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(prime);
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::super::build;
    use super::*;

    fn synthetic_claude_lines(turns: usize) -> Vec<TerminalLine> {
        let mut raw_lines = Vec::new();
        for t in 0..turns {
            raw_lines.push(format!("❯ Check module_{t:04} in tide-pool."));
            raw_lines.push(String::new());
            raw_lines.push(format!(
                "● Inspected **module_{t:04}** (`src/tide_{t:04}.rs`) and verified https://example.com/tides/{t}."
            ));
            raw_lines.push(String::new());
            raw_lines.push(format!("● Bash(cargo test -p tide-pool -- tide_{t:04})"));
            raw_lines.push("  ⎿  \x1b[32mtest result: ok.\x1b[0m 12 passed; 0 failed".to_owned());
            raw_lines.push(String::new());
            if t % 2 == 0 {
                raw_lines.push("● Patch:".to_owned());
                raw_lines.push(String::new());
                raw_lines.push("  ```rust".to_owned());
                raw_lines.push(format!("  pub fn check_{t:04}(x: usize) -> usize {{ x + 1 }}"));
                raw_lines.push("  ```".to_owned());
                raw_lines.push(String::new());
            } else {
                raw_lines.push("● Table:".to_owned());
                raw_lines.push(String::new());
                raw_lines.push("  | Zone | Status |".to_owned());
                raw_lines.push("  |------|--------|".to_owned());
                raw_lines.push(format!("  | Z-{t:04} | `ok` |"));
                raw_lines.push(String::new());
            }
        }
        raw_lines.into_iter().map(|s| TerminalLine::from_raw(&s)).collect()
    }

    #[test]
    fn incremental_matches_full_build_across_streaming_and_sliding_window() {
        let mut all_lines = synthetic_claude_lines(180);
        assert!(all_lines.len() > ReaderLimits::MAX_PARSED_LINES);

        let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let mut prev_full: Option<ConversationDocument> = None;
        let mut incremental_hits = 0usize;

        // Start with the first 2,000 lines, then stream 40 new lines (pushing
        // the 2,000-line window forward on every step).
        let base_end = ReaderLimits::MAX_PARSED_LINES;
        let initial = TerminalLines {
            base_line: 0,
            lines: all_lines[..base_end].to_vec(),
        };
        let full0 = build(AgentKind::Claude, &initial, prev_full.as_ref());
        let inc0 = inc.build(&initial).clone();
        assert_eq!(inc0, full0, "initial cold build must match full build");
        prev_full = Some(full0);

        // Stream lines into the tail (both within window and sliding past 2,000 lines).
        for step in 0..40usize {
            let mut text = String::new();
            if step % 8 == 0 {
                let _ = write!(text, "❯ Follow-up question {step}");
            } else if step % 8 == 1 {
                let _ = write!(text, "● Streaming answer {step} with `code_{step}`.");
            } else {
                let _ = write!(text, "  Streaming detail line {step} for verification.");
            }
            all_lines.push(TerminalLine::from_raw(&text));

            let start = all_lines.len().saturating_sub(ReaderLimits::MAX_PARSED_LINES);
            let window = TerminalLines {
                base_line: start as u64,
                lines: all_lines[start..].to_vec(),
            };
            let full = build(AgentKind::Claude, &window, prev_full.as_ref());
            let inc_doc = inc.build(&window).clone();
            assert_eq!(
                inc_doc, full,
                "incremental build diverged from full build at step {step}"
            );
            if inc.last_was_incremental() {
                incremental_hits += 1;
            }
            prev_full = Some(full);
        }

        assert!(
            incremental_hits >= 30,
            "expected incremental fast path on most streaming steps, got {incremental_hits}/40"
        );
    }

    #[test]
    fn incremental_noop_reuses_previous_document() {
        let lines = TerminalLines {
            base_line: 0,
            lines: synthetic_claude_lines(20),
        };
        let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
        let first = inc.build(&lines).clone();
        let second = inc.build(&lines).clone();
        assert!(inc.last_was_incremental());
        assert_eq!(first, second);
    }

    #[test]
    fn incremental_matches_full_build_for_codex_streaming() {
        let mut all_lines = Vec::new();
        for t in 0..160usize {
            all_lines.push(TerminalLine::from_raw(&format!("› Check parcel_{t:04}.")));
            all_lines.push(TerminalLine::from_raw(""));
            all_lines.push(TerminalLine::from_raw(&format!(
                "• Ran cargo test -p tide-pool -- p_{t:04}"
            )));
            all_lines.push(TerminalLine::from_raw("  └ \x1b[32m4 passed\x1b[0m, 0 failed"));
            all_lines.push(TerminalLine::from_raw(""));
            all_lines.push(TerminalLine::from_raw(&format!(
                "• Verified **parcel_{t:04}** with `ok_{t}`."
            )));
            all_lines.push(TerminalLine::from_raw(""));
        }

        let mut inc = IncrementalDocumentBuilder::new(AgentKind::Codex);
        let initial = TerminalLines {
            base_line: 0,
            lines: all_lines.clone(),
        };
        let full0 = build(AgentKind::Codex, &initial, None);
        assert_eq!(inc.build(&initial), &full0);
        let mut prev_full = Some(full0);

        let mut inc_hits = 0usize;
        for step in 0..24usize {
            let line = if step % 6 == 0 {
                format!("› Follow-up parcel {step}")
            } else if step % 6 == 1 {
                format!("• Streaming parcel update {step}")
            } else {
                format!("  Detail row {step} verified.")
            };
            all_lines.push(TerminalLine::from_raw(&line));
            let window = TerminalLines {
                base_line: 0,
                lines: all_lines.clone(),
            };
            let full = build(AgentKind::Codex, &window, prev_full.as_ref());
            let inc_doc = inc.build(&window).clone();
            assert_eq!(inc_doc, full, "codex incremental diverged at step {step}");
            if inc.last_was_incremental() {
                inc_hits += 1;
            }
            prev_full = Some(full);
        }
        assert!(inc_hits >= 16, "expected codex incremental hits, got {inc_hits}/24");
    }
}
