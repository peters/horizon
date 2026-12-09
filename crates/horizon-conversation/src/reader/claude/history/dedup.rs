//! Claude Code Ink viewport redraw turn deduplication.

use crate::reader::common::trim_spaces;
use crate::reader::raw::{RawBlock, RawBlockContent};
use crate::reader::stability::{TurnDedupKey, fnv64_str};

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
    /// Whether an Ink redraw seam (stripped `/model` echo or collapsed orphan
    /// tail) occurred immediately before this turn.
    pub had_redraw_seam_before: bool,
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
            had_redraw_seam_before: self.had_redraw_seam_before,
        })
    }

    fn person_text(&self) -> Option<String> {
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

    fn agent_texts(&self) -> Vec<String> {
        self.blocks
            .iter()
            .filter_map(|b| match &b.content {
                RawBlockContent::Agent { paragraphs, .. } => Some(join_paragraph_texts(paragraphs)),
                _ => None,
            })
            .collect()
    }

    fn non_person_signatures(&self) -> Vec<BlockSignature> {
        self.blocks
            .iter()
            .skip(usize::from(self.starts_with_person))
            .map(block_signature)
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BlockSignature {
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
        RawBlockContent::Person { .. } | RawBlockContent::Question(_) | RawBlockContent::Divider(_) => {
            BlockSignature::Other
        }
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
/// preserving every genuine repeated user turn and every unique agent block.
pub(crate) fn dedup_claude_redraw_turns(mut turns: Vec<ClaudeTurn>) -> Vec<ClaudeTurn> {
    collapse_orphaned_agent_tails(&mut turns);

    loop {
        if let Some(range) = find_multi_turn_replay(&turns) {
            turns.drain(range);
            continue;
        }
        if let Some(drop_idx) = find_single_turn_incomplete_redraw(&turns) {
            turns.remove(drop_idx);
            continue;
        }
        break;
    }

    turns
}

fn collapse_orphaned_agent_tails(turns: &mut Vec<ClaudeTurn>) {
    let mut i = 1usize;
    while i + 1 < turns.len() {
        let Some(orphan_status) = turns[i].status.as_deref() else {
            i += 1;
            continue;
        };
        let next_person = turns[i + 1].person_text();
        if next_person.is_none() {
            i += 1;
            continue;
        }
        let search_lo = i.saturating_sub(6);

        let is_standalone_orphan = !turns[i].starts_with_person
            && !turns[i].is_boundary
            && turns[i].blocks.len() == 1
            && matches!(turns[i].blocks[0].content, RawBlockContent::Agent { .. });
        if is_standalone_orphan {
            let orphan_text = turns[i].agent_texts();
            let matched = (search_lo..i).any(|k| {
                turns[k].starts_with_person
                    && turns[k].status.as_deref() == Some(orphan_status)
                    && turns[k].agent_texts() == orphan_text
                    && k + 1 < i
                    && turns[k + 1].person_text() == next_person
            });
            if matched {
                turns.remove(i);
                turns[i].had_redraw_seam_before = true;
                continue;
            }
        }

        if turns[i].starts_with_person
            && !turns[i].is_boundary
            && turns[i].blocks.len() >= 2
            && let Some(last_block) = turns[i].blocks.last()
            && let RawBlockContent::Agent { paragraphs, .. } = &last_block.content
        {
            let tail_text = join_paragraph_texts(paragraphs);
            let cur_person = turns[i].person_text();
            let matched = (search_lo..i).any(|k| {
                turns[k].starts_with_person
                    && turns[k].person_text() != cur_person
                    && turns[k].status.as_deref() == Some(orphan_status)
                    && turns[k].agent_texts().last().map(String::as_str) == Some(tail_text.as_str())
                    && k + 1 < i
                    && turns[k + 1].person_text() == next_person
            });
            if matched {
                turns[i].blocks.pop();
                turns[i].status = None;
                turns[i + 1].had_redraw_seam_before = true;
                continue;
            }
        }

        i += 1;
    }
}

fn find_multi_turn_replay(turns: &[ClaudeTurn]) -> Option<std::ops::Range<usize>> {
    let n = turns.len();
    for start in 0..n {
        if !turns[start].starts_with_person || turns[start].is_boundary {
            continue;
        }
        let max_len = ((n - start) / 2).min(8);
        for len in (2..=max_len).rev() {
            let mid = start + len;
            let prev = &turns[start..mid];
            let next = &turns[mid..(mid + len)];
            if prev.iter().any(|t| !t.starts_with_person || t.is_boundary)
                || next.iter().any(|t| !t.starts_with_person || t.is_boundary)
            {
                continue;
            }
            let all_match = (0..len)
                .all(|j| prev[j].person_text() == next[j].person_text() && turn_is_subset_or_equal(&prev[j], &next[j]));
            if !all_match {
                continue;
            }
            let last_cut_off = turn_is_strict_subset(&prev[len - 1], &next[len - 1]);
            let shared_status = (0..len).any(|j| prev[j].status.is_some() && prev[j].status == next[j].status);
            let tool_only_replay = next[0].had_redraw_seam_before
                && (0..len).all(|j| {
                    !prev[j].has_agent_block()
                        && prev[j].status.is_none()
                        && next[j].status.is_none()
                        && prev[j].non_person_signatures() == next[j].non_person_signatures()
                });
            if last_cut_off || shared_status || tool_only_replay {
                return Some(start..mid);
            }
        }
    }
    None
}

fn find_single_turn_incomplete_redraw(turns: &[ClaudeTurn]) -> Option<usize> {
    for i in 0..turns.len().saturating_sub(1) {
        let prev = &turns[i];
        let next = &turns[i + 1];
        if !prev.starts_with_person || !next.starts_with_person || prev.is_boundary || next.is_boundary {
            continue;
        }
        if prev.has_agent_block() {
            continue;
        }
        if prev.person_text() != next.person_text() || !turn_is_subset_or_equal(prev, next) {
            continue;
        }
        let cut_off = prev.status.is_none() && turn_is_strict_subset(prev, next);
        let stale_prev_status = i > 0 && prev.status.is_some() && prev.status == turns[i - 1].status;
        if cut_off || stale_prev_status {
            return Some(i);
        }
    }
    None
}

fn turn_is_subset_or_equal(prev: &ClaudeTurn, next: &ClaudeTurn) -> bool {
    let prev_sigs = prev.non_person_signatures();
    let next_sigs = next.non_person_signatures();
    if prev_sigs.len() > next_sigs.len() {
        return false;
    }
    let mut cursor = 0usize;
    for sig in &prev_sigs {
        let Some(pos) = next_sigs[cursor..].iter().position(|n| n == sig) else {
            return false;
        };
        cursor += pos + 1;
    }
    true
}

fn turn_is_strict_subset(prev: &ClaudeTurn, next: &ClaudeTurn) -> bool {
    prev.non_person_signatures().len() < next.non_person_signatures().len() && turn_is_subset_or_equal(prev, next)
}
