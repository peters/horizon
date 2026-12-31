//! Pure parser and session summary derivation for agent lane lines.
//!
//! A lane line is a single plain-text line that an agent writes last in a
//! message to state its task slug, state, plan, and step progress:
//!
//! `[lane <slug>] <state> | title: ... | plan: step; step | next: ... | waits: ... | 2 done | 3 waits: ...`
//!
//! All text comes from untrusted terminal output. Every stored string passes
//! through the shared sanitiser and character bound of [`crate::why`], and
//! every scan and parsed structure has a fixed upper bound. This module
//! performs no I/O, starts no threads, and has no UI dependency.

use crate::model::{Block, BlockBody, BlockId, ConversationDocument, InlineStyle, Node};
use crate::reader::claude::history::CONVERSATION_CLEARED_LABEL;
use crate::why::{
    WHY_QUESTION_MAX_BYTES, WHY_QUESTION_MAX_CHARS, extract_person_message_text, sanitize_and_bound,
    trailing_agent_question,
};

mod kept;
mod log;

pub(crate) use kept::KeptLanes;
pub use log::LaneLog;

/// Maximum UTF-8 byte length accepted by [`parse_lane_line`].
pub const LANE_LINE_MAX_BYTES: usize = 4_096;
/// Maximum number of blocks walked backward by [`derive_lane_summary`].
pub const LANE_MAX_SCAN_BLOCKS: usize = 4_096;

/// Per-field character and count bounds for lane lines and [`LaneSummary`].
pub const LANE_SLUG_MAX_CHARS: usize = 48;
pub const LANE_TITLE_MAX_CHARS: usize = 120;
pub const LANE_MAX_STEPS: usize = 10;
pub const LANE_STEP_TEXT_MAX_CHARS: usize = 120;
pub const LANE_NOTE_MAX_CHARS: usize = 200;
pub const LANE_NEXT_MAX_CHARS: usize = 240;
pub const LANE_WAITS_MAX_CHARS: usize = 240;
pub const LANE_MAX_MARKS: usize = 10;

/// Fixed upper bound in UTF-8 text bytes across an entire [`LaneSummary`].
pub const LANE_SUMMARY_MAX_TEXT_BYTES: usize = LANE_SLUG_MAX_CHARS
    + LANE_TITLE_MAX_CHARS * 4
    + LANE_MAX_STEPS * (LANE_STEP_TEXT_MAX_CHARS * 4 + LANE_NOTE_MAX_CHARS * 4)
    + LANE_NEXT_MAX_CHARS * 4
    + LANE_WAITS_MAX_CHARS * 4
    + WHY_QUESTION_MAX_BYTES;

/// High-level state reported on a lane line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneState {
    Working,
    NeedsYou,
    Waits,
    Parked,
    Done,
}

impl LaneState {
    /// Display word matching the sidebar attention state table.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::NeedsYou => "Needs you",
            Self::Waits => "Waiting",
            Self::Parked => "Parked",
            Self::Done => "Done",
        }
    }
}

/// Progress mark applied to one plan step on a lane line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneMark {
    Done,
    Working,
    Waits,
}

/// Single step mark parsed from a lane line (`<N> <mark>` or `<N> <mark>: note`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneStepMark {
    /// 1-based plan step number (`>= 1`).
    pub step: u16,
    pub mark: LaneMark,
    pub note: Option<String>,
}

/// Parsed representation of one valid lane line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneLine {
    pub slug: String,
    pub state: LaneState,
    pub title: Option<String>,
    pub plan: Option<Vec<String>>,
    pub next: Option<String>,
    pub waits: Option<String>,
    pub marks: Vec<LaneStepMark>,
}

impl LaneLine {
    /// Single detail text shown on a lane row: `next` for [`LaneState::Working`],
    /// `waits` for [`LaneState::NeedsYou`] and [`LaneState::Waits`], and `None`
    /// for [`LaneState::Parked`] and [`LaneState::Done`].
    #[must_use]
    pub fn row_detail(&self) -> Option<&str> {
        let raw = match self.state {
            LaneState::Working => self.next.as_deref(),
            LaneState::NeedsYou | LaneState::Waits => self.waits.as_deref(),
            LaneState::Parked | LaneState::Done => None,
        };
        raw.filter(|detail| !detail.is_empty())
    }

    /// Plain text drawn for a lane row and searched by conversation find:
    /// the state word, one space, the slug, and when present one space and
    /// [`Self::row_detail`].
    #[must_use]
    pub fn row_text(&self) -> String {
        let word = self.state.word();
        if let Some(detail) = self.row_detail() {
            let mut out = String::with_capacity(word.len() + 1 + self.slug.len() + 1 + detail.len());
            out.push_str(word);
            out.push(' ');
            out.push_str(&self.slug);
            out.push(' ');
            out.push_str(detail);
            out
        } else {
            let mut out = String::with_capacity(word.len() + 1 + self.slug.len());
            out.push_str(word);
            out.push(' ');
            out.push_str(&self.slug);
            out
        }
    }
}

/// One step in a folded [`LaneSummary`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneStep {
    pub text: String,
    pub mark: Option<LaneMark>,
    pub note: Option<String>,
}

/// Folded plan and progress summary for the newest active lane in a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneSummary {
    pub slug: String,
    pub state: LaneState,
    pub title: Option<String>,
    pub steps: Vec<LaneStep>,
    pub next: Option<String>,
    pub waits: Option<String>,
    /// Plain-text question when the newest lane is fresh and [`LaneState::NeedsYou`]. A lane whose line is above the
    /// document has none.
    pub question: Option<String>,
    /// Stable [`BlockId`] of the agent block carrying the newest lane line.
    pub block: BlockId,
    /// True when no non-command person message follows [`Self::block`].
    pub fresh: bool,
}

impl LaneSummary {
    /// Number of plan steps currently marked [`LaneMark::Done`].
    #[must_use]
    pub fn done_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.mark == Some(LaneMark::Done))
            .count()
    }

    /// Total number of steps in the current plan.
    #[must_use]
    pub const fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// 0-based index into [`Self::steps`] of the active step: the highest-numbered
    /// step whose current mark is [`LaneMark::Working`] or [`LaneMark::Waits`].
    #[must_use]
    pub fn now_step(&self) -> Option<usize> {
        self.steps
            .iter()
            .rposition(|step| matches!(step.mark, Some(LaneMark::Working | LaneMark::Waits)))
    }

    /// Current status text paired with [`Self::state`]: `next` for
    /// [`LaneState::Working`], `waits` for [`LaneState::NeedsYou`] and
    /// [`LaneState::Waits`], and `None` for [`LaneState::Parked`] and
    /// [`LaneState::Done`].
    #[must_use]
    pub fn now_text(&self) -> Option<&str> {
        match self.state {
            LaneState::Working => self.next.as_deref(),
            LaneState::NeedsYou | LaneState::Waits => self.waits.as_deref(),
            LaneState::Parked | LaneState::Done => None,
        }
    }

    /// Total UTF-8 byte length of every text field held by this lane summary.
    #[must_use]
    pub fn text_bytes(&self) -> usize {
        let steps_bytes: usize = self
            .steps
            .iter()
            .map(|step| step.text.len() + step.note.as_deref().map_or(0, str::len))
            .sum();
        self.slug.len()
            + self.title.as_deref().map_or(0, str::len)
            + steps_bytes
            + self.next.as_deref().map_or(0, str::len)
            + self.waits.as_deref().map_or(0, str::len)
            + self.question.as_deref().map_or(0, str::len)
    }
}

/// Parse a single plain-text lane line.
///
/// This is the sole definition of whether a string is a valid lane line. It
/// accepts `text` only when the whole trimmed input matches
/// `[lane <slug>] <state>` followed by either end-of-text or one or more
/// ` | `-separated fields, and does not exceed [`LANE_LINE_MAX_BYTES`].
/// No heap allocation happens before the prefix, slug, state, and separator
/// checks succeed.
#[must_use]
pub fn parse_lane_line(text: &str) -> Option<LaneLine> {
    if text.len() > LANE_LINE_MAX_BYTES {
        return None;
    }
    let trimmed = text.trim();
    let after_prefix = trimmed.strip_prefix("[lane ")?;
    let close_idx = after_prefix
        .as_bytes()
        .iter()
        .take(LANE_SLUG_MAX_CHARS + 1)
        .position(|&byte| byte == b']')?;
    let slug_str = &after_prefix[..close_idx];
    if !is_valid_slug(slug_str) {
        return None;
    }

    let after_space = after_prefix[close_idx + 1..].strip_prefix(' ')?;
    let state_end = after_space.find(' ').unwrap_or(after_space.len());
    let state = parse_state(&after_space[..state_end])?;
    let after_state = &after_space[state_end..];

    let fields_rest = if after_state.is_empty() {
        None
    } else {
        Some(strip_leading_separator(after_state)?)
    };

    let mut line = LaneLine {
        slug: slug_str.to_owned(),
        state,
        title: None,
        plan: None,
        next: None,
        waits: None,
        marks: Vec::new(),
    };
    if let Some(fields_str) = fields_rest {
        parse_fields(fields_str, &mut line);
    }
    Some(line)
}

/// Extract the lane line from a single conversation block.
///
/// Only a [`BlockBody::Agent`] block whose last top-level node is a standalone
/// valid lane paragraph can yield a lane line, using the same [`lane_row_at`]
/// rule as quiet lane rows in the message list. An ordinary last paragraph
/// exits at the zero-allocation prefix gate in [`is_lane_row_candidate`].
#[must_use]
pub fn lane_line_in_block(block: &Block) -> Option<LaneLine> {
    let BlockBody::Agent(nodes) = &block.body else {
        return None;
    };
    let last_index = nodes.len().checked_sub(1)?;
    lane_row_at(nodes, last_index)
}

/// Derive the folded [`LaneSummary`] from a [`ConversationDocument`].
///
/// Walks blocks newest to oldest, stopping at a `"Conversation cleared"`
/// divider, the start of the document, [`LANE_MAX_SCAN_BLOCKS`], or the first
/// collected line of the newest slug that carries a `plan:` field. When no
/// collected line has a title, the same walk continues within those limits for
/// the title only, taking the first title of the same slug without changing
/// steps, marks, `next`, `waits`, or `fresh`. Every lane line read (for both
/// the fold and [`LaneSummary::fresh`]) goes through [`lane_line_in_block`].
#[must_use]
pub fn derive_lane_summary(doc: &ConversationDocument) -> Option<LaneSummary> {
    derive_lane_after(doc, &KeptLanes::default(), 0, None)
}

/// [`derive_lane_summary`] for a document whose earlier lane lines are in
/// `kept`. Reads both from line `session_start` on. `newest_ask_above` is the
/// newest person message above the document.
pub(crate) fn derive_lane_after(
    doc: &ConversationDocument,
    kept: &KeptLanes,
    session_start: u64,
    newest_ask_above: Option<BlockId>,
) -> Option<LaneSummary> {
    let mut collected: Vec<LaneLine> = Vec::new();
    let mut newest_block: Option<BlockId> = None;
    let mut newest_nodes_before_row: Option<&[Node]> = None;
    let mut saw_person_after_newest = false;
    let mut has_plan = false;
    let mut has_title = false;
    let mut fallback_title: Option<String> = None;
    let mut stopped_at_clear = false;
    let mut hit_scan_limit = false;

    let of_session = doc.blocks.iter().rev().take_while(|block| block.id.0 >= session_start);
    for (scanned, block) in of_session.enumerate() {
        if scanned >= LANE_MAX_SCAN_BLOCKS {
            hit_scan_limit = true;
            break;
        }
        match &block.body {
            BlockBody::Divider(label) => {
                if label == CONVERSATION_CLEARED_LABEL {
                    stopped_at_clear = true;
                    break;
                }
            }
            BlockBody::Person(nodes) => {
                if newest_block.is_none() && !saw_person_after_newest && extract_person_message_text(nodes).is_some() {
                    saw_person_after_newest = true;
                }
            }
            BlockBody::Agent(nodes) => {
                let Some(line) = lane_line_in_block(block) else {
                    continue;
                };
                if let Some(first) = collected.first() {
                    if line.slug != first.slug {
                        continue;
                    }
                } else {
                    newest_block = Some(block.id);
                    newest_nodes_before_row = nodes.len().checked_sub(1).map(|last| &nodes[..last]);
                }
                if has_plan {
                    if line.title.is_some() {
                        fallback_title = line.title;
                        has_title = true;
                        break;
                    }
                    continue;
                }
                has_title |= line.title.is_some();
                has_plan = line.plan.is_some();
                collected.push(line);
                if has_plan && has_title {
                    break;
                }
            }
            BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::QuestionsWaiting(_) => {}
        }
    }

    if !stopped_at_clear {
        if let Some(newest) = collected.first() {
            if !has_plan {
                if let Some((_, line)) = kept.newest(Some(&newest.slug), session_start) {
                    collected.push(line.clone());
                }
            } else if !has_title
                && !hit_scan_limit
                && let Some((_, line)) = kept.newest(Some(&newest.slug), session_start)
            {
                fallback_title.clone_from(&line.title);
            }
        } else if let Some((kept_block, line)) = kept.newest(None, session_start) {
            newest_block = Some(*kept_block);
            saw_person_after_newest |= newest_ask_above.is_some_and(|ask| ask.0 > kept_block.0);
            collected.push(line.clone());
        }
    }

    let block = newest_block?;
    fold_lane_lines(
        collected,
        fallback_title,
        newest_nodes_before_row,
        block,
        !saw_person_after_newest,
    )
}

/// The question of a lane line of the document. `nodes_before_row` is `None` for a line that only [`KeptLanes`] has: an
/// answer is checked against the rows of the terminal, so a question that they do not have cannot get one.
fn lane_question(
    state: LaneState,
    fresh: bool,
    nodes_before_row: Option<&[Node]>,
    waits: Option<&str>,
) -> Option<String> {
    if state != LaneState::NeedsYou || !fresh {
        return None;
    }
    trailing_agent_question(nodes_before_row?).or_else(|| sanitize_optional(waits?, WHY_QUESTION_MAX_CHARS))
}

fn fold_lane_lines(
    mut collected_newest_first: Vec<LaneLine>,
    fallback_title: Option<String>,
    newest_nodes_before_row: Option<&[Node]>,
    block: BlockId,
    fresh: bool,
) -> Option<LaneSummary> {
    let newest = collected_newest_first.first()?;
    let slug = newest.slug.clone();
    let state = newest.state;
    let next = newest.next.clone();
    let waits = newest.waits.clone();
    let question = lane_question(state, fresh, newest_nodes_before_row, waits.as_deref());

    let mut title: Option<String> = fallback_title;
    let mut steps: Vec<LaneStep> = Vec::new();

    for line in collected_newest_first.drain(..).rev() {
        if let Some(line_title) = line.title {
            title = Some(line_title);
        }
        if let Some(plan_steps) = line.plan {
            steps = plan_steps
                .into_iter()
                .map(|text| LaneStep {
                    text,
                    mark: None,
                    note: None,
                })
                .collect();
        }
        for step_mark in line.marks {
            let Some(step_idx) = usize::from(step_mark.step).checked_sub(1) else {
                continue;
            };
            if let Some(step) = steps.get_mut(step_idx) {
                step.mark = Some(step_mark.mark);
                step.note = step_mark.note;
            }
        }
    }

    if state == LaneState::Done {
        for step in &mut steps {
            if step.mark != Some(LaneMark::Done) {
                step.mark = Some(LaneMark::Done);
                step.note = None;
            }
        }
    }

    Some(LaneSummary {
        slug,
        state,
        title,
        steps,
        next,
        waits,
        question,
        block,
        fresh,
    })
}

fn is_valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= LANE_SLUG_MAX_CHARS
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn parse_state(word: &str) -> Option<LaneState> {
    match word {
        "working" => Some(LaneState::Working),
        "needs_you" => Some(LaneState::NeedsYou),
        "waits" => Some(LaneState::Waits),
        "parked" => Some(LaneState::Parked),
        "done" => Some(LaneState::Done),
        _ => None,
    }
}

fn strip_leading_separator(text: &str) -> Option<&str> {
    if !text.starts_with(' ') {
        return None;
    }
    let after_pipe = text.trim_start_matches(' ').strip_prefix('|')?;
    if !after_pipe.starts_with(' ') {
        return None;
    }
    let rest = after_pipe.trim_start_matches(' ');
    (!rest.is_empty()).then_some(rest)
}

fn parse_fields(fields_str: &str, line: &mut LaneLine) {
    let bytes = fields_str.as_bytes();
    let mut field_start = 0usize;
    let mut idx = 0usize;

    while idx < bytes.len() {
        if bytes[idx] == b'|' && (idx == 0 || bytes[idx - 1] == b' ') && idx + 1 < bytes.len() && bytes[idx + 1] == b' '
        {
            apply_field(fields_str[field_start..idx].trim(), line);
            let mut next_start = idx + 1;
            while next_start < bytes.len() && bytes[next_start] == b' ' {
                next_start += 1;
            }
            field_start = next_start;
            idx = next_start;
            continue;
        }
        idx += 1;
    }

    if field_start <= fields_str.len() {
        apply_field(fields_str[field_start..].trim(), line);
    }
}

fn apply_field(field: &str, line: &mut LaneLine) {
    if field.is_empty() {
        return;
    }
    if let Some(value) = field.strip_prefix("title:") {
        line.title = sanitize_optional(value, LANE_TITLE_MAX_CHARS);
    } else if let Some(value) = field.strip_prefix("plan:") {
        line.plan = parse_plan_steps(value);
    } else if let Some(value) = field.strip_prefix("next:") {
        line.next = sanitize_optional(value, LANE_NEXT_MAX_CHARS);
    } else if let Some(value) = field.strip_prefix("waits:") {
        line.waits = sanitize_optional(value, LANE_WAITS_MAX_CHARS);
    } else if line.marks.len() < LANE_MAX_MARKS
        && let Some(mark) = parse_step_mark(field)
    {
        line.marks.push(mark);
    }
}

fn sanitize_optional(value: &str, max_chars: usize) -> Option<String> {
    let cleaned = sanitize_and_bound(value, max_chars);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn parse_plan_steps(raw: &str) -> Option<Vec<String>> {
    let mut steps = Vec::new();
    for raw_step in raw.split(';') {
        if steps.len() >= LANE_MAX_STEPS {
            break;
        }
        let cleaned = sanitize_and_bound(raw_step, LANE_STEP_TEXT_MAX_CHARS);
        if !cleaned.is_empty() {
            steps.push(cleaned);
        }
    }
    (!steps.is_empty()).then_some(steps)
}

fn parse_step_mark(field: &str) -> Option<LaneStepMark> {
    let (step_str, rest) = field.split_once(' ')?;
    if step_str.is_empty() || !step_str.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let step: u16 = step_str.parse().ok()?;
    if step == 0 {
        return None;
    }

    let (mark_word, raw_note) = match rest.split_once(':') {
        Some((word, note)) => (word, Some(note)),
        None => (rest, None),
    };
    let mark = match mark_word {
        "done" => LaneMark::Done,
        "working" => LaneMark::Working,
        "waits" => LaneMark::Waits,
        _ => return None,
    };
    let note = raw_note.and_then(|value| sanitize_optional(value, LANE_NOTE_MAX_CHARS));

    Some(LaneStepMark { step, mark, note })
}

/// The largest number of trailing paragraphs of one agent message that can
/// render as lane rows.
///
/// The limit keeps the work for one message constant: each candidate examines
/// the nodes after it, so an unlimited trailing run of lane paragraphs in
/// untrusted output would cost quadratic time on each layout miss.
pub const LANE_ROW_MAX_TRAILING_PARAGRAPHS: usize = 8;

/// Zero-allocation candidate check for whether top-level agent node
/// `nodes[idx]` may render as a lane row.
///
/// Rejects in constant time a node that is not one of the last
/// [`LANE_ROW_MAX_TRAILING_PARAGRAPHS`] nodes. Checks `nodes[idx]` first so an
/// ordinary prose paragraph exits in one prefix comparison, then confirms
/// every later node through the end of `nodes` is also a paragraph whose first
/// inline is plain text starting with `"[lane "`.
#[must_use]
pub fn is_lane_row_candidate(nodes: &[Node], idx: usize) -> bool {
    let Some(tail) = nodes.get(idx..) else {
        return false;
    };
    !tail.is_empty() && tail.len() <= LANE_ROW_MAX_TRAILING_PARAGRAPHS && tail.iter().all(paragraph_has_lane_prefix)
}

/// Parse top-level agent node `nodes[idx]` as a lane row.
///
/// Returns `Some` only when `nodes[idx]` is one of the last
/// [`LANE_ROW_MAX_TRAILING_PARAGRAPHS`] nodes and every node from `idx` to the
/// end of `nodes` is a [`Node::Paragraph`] whose first inline is plain text
/// (no style, no link) starting with `"[lane "` and whose entire flattened
/// text (with each `'\n'` replaced by one ASCII space, bounded by
/// [`LANE_LINE_MAX_BYTES`]) is accepted by [`parse_lane_line`].
#[must_use]
pub fn lane_row_at(nodes: &[Node], idx: usize) -> Option<LaneLine> {
    if !is_lane_row_candidate(nodes, idx) {
        return None;
    }
    let tail = nodes.get(idx..)?;
    let first = parse_lane_row_paragraph(tail.first()?)?;
    for later in &tail[1..] {
        parse_lane_row_paragraph(later)?;
    }
    Some(first)
}

fn paragraph_has_lane_prefix(node: &Node) -> bool {
    let Node::Paragraph(inlines) = node else {
        return false;
    };
    let Some(first) = inlines.first() else {
        return false;
    };
    first.style == InlineStyle::NONE && first.link.is_none() && first.text.starts_with("[lane ")
}

#[cfg(test)]
thread_local! {
    static LANE_ROW_PARAGRAPH_PARSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn parse_lane_row_paragraph(node: &Node) -> Option<LaneLine> {
    #[cfg(test)]
    LANE_ROW_PARAGRAPH_PARSES.with(|parses| parses.set(parses.get().saturating_add(1)));
    if !paragraph_has_lane_prefix(node) {
        return None;
    }
    let Node::Paragraph(inlines) = node else {
        return None;
    };
    let total_bytes: usize = inlines.iter().map(|inline| inline.text.len()).sum();
    if total_bytes > LANE_LINE_MAX_BYTES {
        return None;
    }
    if let [single] = inlines.as_slice() {
        if single.text.contains('\n') {
            let normalized = single.text.replace('\n', " ");
            return parse_lane_line(&normalized);
        }
        return parse_lane_line(&single.text);
    }
    let mut flat = String::with_capacity(total_bytes);
    for inline in inlines {
        if inline.text.contains('\n') {
            for ch in inline.text.chars() {
                flat.push(if ch == '\n' { ' ' } else { ch });
            }
        } else {
            flat.push_str(&inline.text);
        }
    }
    parse_lane_line(&flat)
}

#[cfg(test)]
mod completion_and_position_tests;
#[cfg(test)]
mod question_tests;
#[cfg(test)]
mod tests;
