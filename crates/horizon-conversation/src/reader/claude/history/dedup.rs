//! Claude Code Ink viewport redraw turn deduplication.
//!
//! When Claude Code opens or closes a tall/full-screen overlay (`/model`,
//! `More models`, `Switch model?`, Rewind) or resizes the terminal, Ink
//! repaints the visible transcript viewport, pushing the previous viewport
//! into scrollback. Because the repaint can cut in at an arbitrary line:
//!
//! 1. Orphaned trailing blocks (and completion status) from an earlier turn
//!    can attach to the end of the turn before the redraw seam, or appear as
//!    a standalone non-person turn after a finished turn's completion footer.
//! 2. One or more turns can be replayed consecutively across the redraw seam,
//!    sometimes with within-turn duplicate Ink lines or a line-truncated prior
//!    copy.
//!
//! Every collapse rule requires structural redraw evidence (a proved redraw
//! seam such as a mid-body orphaned local command result, redrawn banner/notice
//! cut-in, or collapsed orphan tail; a mid-turn cutoff before a completion
//! footer; or an earlier turn's stolen completion footer) and preserves genuine
//! repeated user prompts, repeated agent paragraphs, and repeated tool runs
//! with identical output.

use std::cell::OnceCell;

use crate::reader::common::trim_spaces;
use crate::reader::raw::{RawBlock, RawBlockContent};
use crate::reader::stability::{TurnDedupKey, fnv64_str};

/// The proved Ink redraw signal between two turns.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RedrawSeam {
    #[default]
    None,
    /// An orphaned local command result or a collapsed orphan tail.
    ///
    /// This signal alone never deletes a person turn. It only unlocks
    /// continuation-boundary prefix matching on the cut-off final turn of a
    /// multi-turn replay that independently satisfies `last_cut_off` or
    /// `shared_status`.
    Row,
    /// A redrawn startup banner or its notices. Claude Code then prints the
    /// conversation again from its first message, so the turn below can also
    /// replace one copy above the banner.
    Banner,
}

/// One parsed Claude turn (or standalone boundary/preamble block) with its
/// optional completion status line (`✻ <Verb> for <dur> · done <clock>`).
pub(crate) struct ClaudeTurn {
    pub blocks: Vec<RawBlock>,
    pub status: Option<String>,
    /// Whether this entry starts with a `Person` block (`❯ ...`).
    pub starts_with_person: bool,
    /// Whether this entry is a hard boundary (`Divider` or `Question`) that
    /// never merges across.
    pub is_boundary: bool,
    /// The proved Ink redraw signal immediately before this turn.
    pub redraw_seam_before: RedrawSeam,
    /// Whether `collapse_orphaned_tails` Case 2 proved and stripped an earlier
    /// turn's stolen suffix + completion footer from the end of this turn
    /// right before its clean replay.
    pub had_orphan_suffix_stripped: bool,
    /// Whether this turn began on an unhidden ANSI-proved bare local command
    /// echo (`❯ /model`, `❯ /effort`, `❯ /config`, `❯ /status`, `❯ /rewind`)
    /// at `TurnBoundary` whose result row was not present (for example cut off
    /// by a terminal resize repaint).
    pub is_proved_bare_local_command_echo: bool,
}

/// Return `true` when `status` is a turn-completion footer (e.g.
/// `Worked for 3s · done 5:17 AM`) rather than an in-progress spinner
/// (`Forming…`).
#[must_use]
pub(crate) fn is_completion_status(status: &str) -> bool {
    !status.contains('…') && !status.contains("...") && status.contains(" for ")
}

impl ClaudeTurn {
    /// Extract the deduplication fingerprint for this turn.
    #[must_use]
    pub(crate) fn dedup_key(&self) -> Option<TurnDedupKey> {
        let start_line = self.blocks.first()?.id;
        let person_hash = self.person_text().map(|text| fnv64_str(&text));
        let status_hash = self.status.as_deref().map(fnv64_str);
        Some(TurnDedupKey {
            start_line,
            person_hash,
            status_hash,
            had_redraw_seam_before: self.redraw_seam_before > RedrawSeam::None,
        })
    }

    pub(super) fn person_text(&self) -> Option<String> {
        let first = self.blocks.first()?;
        let RawBlockContent::Person { paragraphs } = &first.content else {
            return None;
        };
        Some(join_paragraph_texts(paragraphs))
    }

    fn has_agent_block(&self) -> bool {
        self.blocks
            .iter()
            .any(|b| matches!(b.content, RawBlockContent::Agent { .. }))
    }

    fn non_person_signatures(&self) -> Vec<BlockSignature> {
        self.blocks
            .iter()
            .skip(usize::from(self.starts_with_person))
            .map(block_signature)
            .collect()
    }

    /// Comparison-only signatures normalized against Ink within-turn double
    /// paints (never mutates `self.blocks`):
    /// - Collapses consecutive identical signatures inside one frame.
    /// - Collapses a partial `Agent(title)` immediately followed by
    ///   `Tool { name: title, arg: "" }` (where Ink painted the tool header
    ///   once before its `⎿` result appeared).
    /// - Collapses consecutive repeated `(Tool, Result)` pairs painted twice
    ///   inside one frame.
    pub(super) fn normalized_signatures(&self) -> Vec<BlockSignature> {
        let raw = self.non_person_signatures();
        let mut out: Vec<BlockSignature> = Vec::with_capacity(raw.len());
        let mut i = 0usize;
        while i < raw.len() {
            if let BlockSignature::Agent(text) = &raw[i]
                && let Some(BlockSignature::Tool { name, arg }) = raw.get(i + 1)
                && arg.is_empty()
                && name == text
            {
                i += 1;
                continue;
            }
            if out.last() != Some(&raw[i]) {
                out.push(raw[i].clone());
            }
            i += 1;
        }
        let mut deduped: Vec<BlockSignature> = Vec::with_capacity(out.len());
        let mut j = 0usize;
        while j < out.len() {
            if j + 3 < out.len()
                && matches!(out[j], BlockSignature::Tool { .. })
                && matches!(out[j + 1], BlockSignature::Result(_))
                && out[j] == out[j + 2]
                && out[j + 1] == out[j + 3]
            {
                deduped.push(out[j].clone());
                deduped.push(out[j + 1].clone());
                j += 4;
                continue;
            }
            deduped.push(out[j].clone());
            j += 1;
        }
        deduped
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BlockSignature {
    Agent(String),
    Tool { name: String, arg: String },
    Result(Vec<String>),
    Other,
}

fn block_signature(block: &RawBlock) -> BlockSignature {
    match &block.content {
        RawBlockContent::Agent { paragraphs, .. } => BlockSignature::Agent(join_paragraph_texts(paragraphs)),
        RawBlockContent::Tool { name, argument, .. } => BlockSignature::Tool {
            name: name.clone(),
            arg: argument.clone(),
        },
        RawBlockContent::Result { plain_lines, .. } => BlockSignature::Result(plain_lines.clone()),
        RawBlockContent::Person { .. }
        | RawBlockContent::Question(_)
        | RawBlockContent::Divider(_)
        | RawBlockContent::QuestionsWaiting(_) => BlockSignature::Other,
    }
}

fn join_paragraph_texts(paragraphs: &[crate::reader::raw::RawParagraph]) -> String {
    paragraphs
        .iter()
        .map(|p| trim_spaces(&p.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Remove superseded Claude Code Ink viewport redraw frames from `turns` while
/// preserving every genuine repeated user turn, repeated agent paragraph, and
/// repeated tool run.
pub(super) fn dedup_claude_redraw_turns(mut turns: Vec<ClaudeTurn>) -> Vec<ClaudeTurn> {
    loop {
        let mut changed = collapse_orphaned_tails(&mut turns);
        if let Some(range) = find_multi_turn_replay(&turns) {
            turns.drain(range);
            changed = true;
            continue;
        }
        if let Some(range) = find_single_turn_redraw(&turns) {
            turns.drain(range);
            changed = true;
            continue;
        }
        if !changed {
            break;
        }
    }

    turns
}

fn collapse_orphaned_tails(turns: &mut Vec<ClaudeTurn>) -> bool {
    let mut changed = false;
    let mut i = 1usize;
    while i + 1 < turns.len() {
        let Some(next_person) = turns[i + 1].person_text() else {
            i += 1;
            continue;
        };
        let search_lo = i.saturating_sub(6);

        // Case 1: standalone non-person orphan turn arriving after a finished
        // turn's completion footer (impossible in normal Claude output because
        // `✻ <Verb> for <dur>` terminates the turn).
        if !turns[i].starts_with_person && !turns[i].is_boundary && !turns[i].blocks.is_empty() {
            let orphan_sigs = turns[i].non_person_signatures();
            let matched = if let Some(orphan_status) = turns[i].status.as_deref() {
                is_completion_status(orphan_status)
                    && (search_lo..i).any(|k| {
                        turns[k].starts_with_person
                            && turns[k].status.as_deref() == Some(orphan_status)
                            && turns[k].non_person_signatures().ends_with(&orphan_sigs)
                            && k + 1 < i
                            && turns[k + 1].person_text().as_deref() == Some(next_person.as_str())
                    })
            } else {
                // Single orphaned `Tool` row directly after a completed turn's
                // completion footer, matching the first tool of the earlier
                // turn immediately replayed at `turns[i + 1]`.
                turns[i - 1].status.as_deref().is_some_and(is_completion_status)
                    && orphan_sigs.len() == 1
                    && matches!(orphan_sigs[0], BlockSignature::Tool { .. })
                    && turns[i + 1].non_person_signatures().first() == Some(&orphan_sigs[0])
                    && (search_lo..i).any(|k| {
                        turns[k].starts_with_person
                            && turns[k].person_text().as_deref() == Some(next_person.as_str())
                            && turns[k].non_person_signatures().first() == Some(&orphan_sigs[0])
                    })
            };
            if matched {
                turns.remove(i);
                turns[i].redraw_seam_before = turns[i].redraw_seam_before.max(RedrawSeam::Row);
                changed = true;
                continue;
            }
        }

        // Case 2: person turn whose trailing non-person block suffix and
        // completion footer belong to an earlier turn `k` whose tail was
        // repainted into scrollback right before `turns[k + 1..=i]` replayed
        // at `turns[i + 1..=i + (i - k)]` without that stolen suffix or status.
        if turns[i].starts_with_person
            && !turns[i].is_boundary
            && turns[i].blocks.len() >= 3
            && let Some(orphan_status) = turns[i].status.as_deref()
            && is_completion_status(orphan_status)
        {
            let cur_person = turns[i].person_text();
            let cur_sigs = turns[i].non_person_signatures();
            let suffix_len = (search_lo..i).find_map(|k| {
                if !turns[k].starts_with_person
                    || turns[k].person_text() == cur_person
                    || turns[k].status.as_deref() != Some(orphan_status)
                {
                    return None;
                }
                if turns[k + 1].person_text().as_deref() != Some(next_person.as_str()) {
                    return None;
                }
                let replay_idx = i + (i - k);
                let replay_turn = turns.get(replay_idx)?;
                if replay_turn.person_text() != cur_person || replay_turn.status.as_deref() == Some(orphan_status) {
                    return None;
                }
                let prev_sigs = turns[k].non_person_signatures();
                let m = matching_suffix_len(&cur_sigs, &prev_sigs);
                // `turns[i]` must retain at least one non-person block of its
                // own before the attached suffix from `turns[k]`, and its
                // clean replay at `turns[replay_idx]` must not end with that
                // same suffix.
                if m == 0
                    || m >= cur_sigs.len()
                    || replay_turn
                        .non_person_signatures()
                        .ends_with(&cur_sigs[cur_sigs.len() - m..])
                {
                    return None;
                }
                Some(m)
            });
            if let Some(m) = suffix_len {
                let new_len = turns[i].blocks.len() - m;
                turns[i].blocks.truncate(new_len);
                turns[i].status = None;
                turns[i].had_orphan_suffix_stripped = true;
                turns[i + 1].redraw_seam_before = turns[i + 1].redraw_seam_before.max(RedrawSeam::Row);
                changed = true;
                continue;
            }
        }

        i += 1;
    }
    changed
}

fn matching_suffix_len(cur: &[BlockSignature], earlier: &[BlockSignature]) -> usize {
    let mut matched = 0usize;
    let max_len = cur.len().min(earlier.len());
    while matched < max_len && cur[cur.len() - 1 - matched] == earlier[earlier.len() - 1 - matched] {
        matched += 1;
    }
    matched
}

fn is_orphan_bare_local_echo_turn(turn: &ClaudeTurn) -> bool {
    turn.is_proved_bare_local_command_echo
        && turn.starts_with_person
        && !turn.is_boundary
        && turn.blocks.len() == 1
        && turn.status.is_none()
}

fn find_multi_turn_replay(turns: &[ClaudeTurn]) -> Option<std::ops::Range<usize>> {
    let n = turns.len();
    if n < 4 {
        return None;
    }
    // A turn participates in several overlapping windows. Reuse its exact
    // comparison data only while this slice cannot be mutated.
    let signatures: Vec<_> = std::iter::repeat_with(OnceCell::new).take(n).collect();
    let normalized = |i: usize| {
        signatures[i]
            .get_or_init(|| turns[i].normalized_signatures())
            .as_slice()
    };
    for start in 0..n {
        if !turns[start].starts_with_person || turns[start].is_boundary {
            continue;
        }
        let max_len = ((n - start) / 2).min(8);
        for len in (2..=max_len).rev() {
            for skip_orphan in 0..=1usize {
                let mid = start + len;
                let next_start = mid + skip_orphan;
                if next_start + len > n {
                    continue;
                }
                if skip_orphan == 1 && !is_orphan_bare_local_echo_turn(&turns[mid]) {
                    continue;
                }
                let prev = &turns[start..mid];
                let next = &turns[next_start..(next_start + len)];
                if prev.iter().any(|t| !t.starts_with_person || t.is_boundary)
                    || next.iter().any(|t| !t.starts_with_person || t.is_boundary)
                {
                    continue;
                }
                let seam_replay = next[0].redraw_seam_before > RedrawSeam::None || skip_orphan == 1;
                let allow_last_prefix = seam_replay && prev[len - 1].status.is_none();
                let all_match = (0..len).all(|j| {
                    if prev[j].person_text() != next[j].person_text() {
                        return false;
                    }
                    let earlier = normalized(start + j);
                    let later = normalized(next_start + j);
                    let allow_prefix = j + 1 == len && allow_last_prefix;
                    let status_ok = statuses_compatible(&prev[j], &next[j])
                        || (j + 1 == len
                            && is_strict_subset(earlier, later, allow_prefix)
                            && (next[j].status.is_none()
                                || is_stale_status_from_earlier(&turns[..start + j], prev[j].status.as_deref())));
                    status_ok && is_subset_or_equal(earlier, later, allow_prefix)
                });
                if !all_match {
                    continue;
                }
                let last_status_unfinished = prev[len - 1].status.is_none()
                    || (!prev[len - 1].has_agent_block()
                        && is_stale_status_from_earlier(&turns[..start + len - 1], prev[len - 1].status.as_deref()));
                let last_has_more_blocks = normalized(mid - 1).len() < normalized(next_start + len - 1).len();
                let last_cut_off = last_status_unfinished
                    && (last_has_more_blocks || next[len - 1].status.as_deref().is_some_and(is_completion_status));
                let shared_status = (0..len).any(|j| {
                    prev[j].status.as_deref().is_some_and(is_completion_status) && prev[j].status == next[j].status
                });
                let orphan_suffix_replay = prev[len - 1].had_orphan_suffix_stripped && prev[len - 1].status.is_none();
                if last_cut_off || shared_status || orphan_suffix_replay {
                    return Some(start..next_start);
                }
            }
        }
    }
    None
}

fn find_single_turn_redraw(turns: &[ClaudeTurn]) -> Option<std::ops::Range<usize>> {
    for i in 0..turns.len().saturating_sub(1) {
        let prev = &turns[i];
        let next_start = i + 1 + usize::from(is_orphan_bare_local_echo_turn(&turns[i + 1]));
        let Some(next) = turns.get(next_start) else {
            continue;
        };
        let after_banner = next.redraw_seam_before == RedrawSeam::Banner;
        if next_start > i + 1 && !after_banner {
            continue;
        }
        if !prev.starts_with_person || !next.starts_with_person || prev.is_boundary || next.is_boundary {
            continue;
        }
        if prev.person_text() != next.person_text() {
            continue;
        }
        let prev_sigs = prev.normalized_signatures();
        let next_sigs = next.normalized_signatures();
        let allow_prefix = after_banner && prev.status.is_none();
        if !is_subset_or_equal(&prev_sigs, &next_sigs, allow_prefix) {
            continue;
        }
        let stale_prev_status = i > 0
            && !prev.has_agent_block()
            && prev.status.as_deref().is_some_and(is_completion_status)
            && prev.status == turns[i - 1].status
            && prev.status != next.status;
        if !stale_prev_status && !statuses_compatible(prev, next) {
            continue;
        }
        let cut_off = !prev.has_agent_block() && prev.status.is_none() && prev_sigs.len() < next_sigs.len();
        let finished = next.status.as_deref().is_some_and(is_completion_status);
        let orphan_suffix_replay = prev.had_orphan_suffix_stripped && prev.status.is_none() && finished;
        let banner_replay = after_banner
            && if prev.status.is_none() {
                finished || is_strict_subset(&prev_sigs, &next_sigs, true)
            } else {
                finished && prev.status == next.status
            };
        if cut_off || stale_prev_status || orphan_suffix_replay || banner_replay {
            return Some(i..next_start);
        }
    }
    None
}

fn is_stale_status_from_earlier(earlier: &[ClaudeTurn], status: Option<&str>) -> bool {
    let Some(s) = status else {
        return false;
    };
    let lo = earlier.len().saturating_sub(6);
    earlier[lo..].iter().any(|t| t.status.as_deref() == Some(s))
}

/// Two turns have compatible completion statuses for redraw deduplication when
/// `prev` never finished (no completion status) or both share the exact same
/// completion status string (`✻ <Verb> for <dur> · done <clock>`).
pub(super) fn statuses_compatible(prev: &ClaudeTurn, next: &ClaudeTurn) -> bool {
    match (prev.status.as_deref(), next.status.as_deref()) {
        (None, _) => true,
        (Some(p), _) if !is_completion_status(p) => true,
        (Some(p), Some(n)) => p == n,
        (Some(_), None) => false,
    }
}

fn sig_matches(prev: &BlockSignature, next: &BlockSignature, allow_agent_prefix: bool) -> bool {
    if prev == next {
        return true;
    }
    // Only allow a continuation-boundary (`\n` or `' '`, since wrapped
    // continuation lines of one paragraph join with `' '`) prefix match on the
    // last `Agent` block when gated by a proved redraw seam and an unfinished
    // `prev` turn.
    if allow_agent_prefix && let (BlockSignature::Agent(a), BlockSignature::Agent(b)) = (prev, next) {
        return !a.is_empty()
            && b.len() > a.len()
            && b.starts_with(a.as_str())
            && matches!(b.as_bytes().get(a.len()), Some(b'\n' | b' '));
    }
    false
}

pub(super) fn is_subset_or_equal(
    prev_sigs: &[BlockSignature],
    next_sigs: &[BlockSignature],
    allow_last_agent_prefix: bool,
) -> bool {
    if prev_sigs.len() > next_sigs.len() {
        return false;
    }
    let last_idx = prev_sigs.len().saturating_sub(1);
    let mut cursor = 0usize;
    for (idx, sig) in prev_sigs.iter().enumerate() {
        let allow_prefix = allow_last_agent_prefix && idx == last_idx;
        let Some(pos) = next_sigs[cursor..]
            .iter()
            .position(|n| sig_matches(sig, n, allow_prefix))
        else {
            return false;
        };
        cursor += pos + 1;
    }
    true
}

pub(super) fn is_strict_subset(
    prev_sigs: &[BlockSignature],
    next_sigs: &[BlockSignature],
    allow_last_agent_prefix: bool,
) -> bool {
    if !is_subset_or_equal(prev_sigs, next_sigs, allow_last_agent_prefix) {
        return false;
    }
    if prev_sigs.len() < next_sigs.len() {
        return true;
    }
    allow_last_agent_prefix
        && matches!(
            (prev_sigs.last(), next_sigs.last()),
            (Some(BlockSignature::Agent(a)), Some(BlockSignature::Agent(b))) if a.len() < b.len()
        )
}
