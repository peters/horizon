//! Worker request/outcome synchronization, match navigation, and counter math
//! for [`super::ConversationFindState`].

use std::sync::Arc;
use std::sync::mpsc;

use horizon_conversation::{BlockId, ConversationDocument};
use horizon_core::{ConversationFindWorker, FindOutcome, FindQuery, FindRequest, PanelId, RepaintHook};

use crate::conversation_view::find::{FindMatchTarget, Occurrence};
use crate::conversation_view::find_bar::FindCounterText;

use super::{ConversationFindState, Reveal, SubmittedDocKey};

pub(in super::super) fn drain_worker_outcomes(state: &mut ConversationFindState) {
    let Some(rx) = state.reply_rx.as_ref() else {
        return;
    };
    let mut latest: Option<FindOutcome> = None;
    while let Ok(outcome) = rx.try_recv() {
        if outcome.request_seq == state.request_nr {
            latest = Some(outcome);
        }
    }
    let Some(outcome) = latest else {
        return;
    };
    let had_answer = state.counts.replace(outcome.counts).is_some();
    state.tool_badges.sync_counts(state.counts.as_deref());
    if state.current.is_none() {
        pick_initial_current(state);
        if had_answer {
            // New output gave the first match. The person did not ask to go there.
            state.reveal = None;
        }
    } else {
        reconcile_current_after_document_update(state);
    }
}

pub(in super::super) fn sync_worker_submission(
    state: &mut ConversationFindState,
    panel_id: PanelId,
    render_doc: &Arc<ConversationDocument>,
    doc_key: SubmittedDocKey,
    lane_rows: bool,
    find_worker: &ConversationFindWorker,
    repaint_hook: &RepaintHook,
) {
    let Ok(query) = FindQuery::new(&state.query, state.match_case) else {
        if state.submitted_query.is_some() {
            state.submitted_query = None;
            state.submitted_doc = None;
            state.counts = None;
            state.tool_badges.clear();
            state.tool_open.clear();
            state.current = None;
            state.painted.clear();
            state.reveal = None;
            state.reply_rx = None;
            find_worker.cancel_panel(panel_id);
        }
        return;
    };

    let unchanged = state.submitted_doc == Some(doc_key)
        && state.submitted_lane_rows == lane_rows
        && state.submitted_query.as_ref() == Some(&query);
    if unchanged {
        return;
    }

    state.request_nr = state.request_nr.saturating_add(1);
    state.submitted_doc = Some(doc_key);
    state.submitted_lane_rows = lane_rows;
    state.submitted_query = Some(query.clone());
    state.painted.clear();

    let (tx, rx) = mpsc::channel();
    state.reply_rx = Some(rx);
    let _ = find_worker.submit(FindRequest {
        panel_id,
        request_seq: state.request_nr,
        document: Arc::clone(render_doc),
        query,
        lane_rows,
        reply_tx: tx,
        repaint: Some(Arc::clone(repaint_hook)),
    });
    #[cfg(test)]
    {
        state.worker_submits = state.worker_submits.saturating_add(1);
    }
}

fn effective_block_count(state: &ConversationFindState, block_id: BlockId, worker_count: u16) -> u16 {
    state.painted.get(&block_id).copied().unwrap_or(worker_count)
}

fn matching_blocks(state: &ConversationFindState) -> Vec<(BlockId, u16)> {
    let Some(counts) = state.counts.as_deref() else {
        return Vec::new();
    };
    counts
        .blocks
        .iter()
        .filter_map(|hit| {
            let raw = state.scope.block_count(hit);
            if raw == 0 {
                return None;
            }
            let count = effective_block_count(state, hit.block_id, raw);
            (count > 0).then_some((hit.block_id, count))
        })
        .collect()
}

pub(super) fn pick_initial_current(state: &mut ConversationFindState) {
    state.tool_open.clear_dismissal();
    let blocks = matching_blocks(state);
    if blocks.is_empty() {
        state.current = None;
        state.reveal = None;
        return;
    }
    let chosen = if let Some(first_vis) = state.last_first_visible_block {
        blocks
            .iter()
            .find(|(id, _)| id.line() >= first_vis.line())
            .or_else(|| blocks.last())
            .copied()
    } else {
        blocks.first().copied()
    };
    if let Some((block_id, _)) = chosen {
        state.current = Some(FindMatchTarget {
            block_id,
            occurrence: Occurrence::Index(0),
        });
        state.reveal = Some(Reveal::NAVIGATION);
    }
}

pub(super) fn reconcile_current_for_scope(state: &mut ConversationFindState) {
    state.tool_open.clear_dismissal();
    let blocks = matching_blocks(state);
    if blocks.is_empty() {
        state.current = None;
        state.reveal = None;
        return;
    }
    if let Some(target) = state.current
        && let Some(&(_, count)) = blocks.iter().find(|(id, _)| *id == target.block_id)
    {
        let occ = match target.occurrence {
            Occurrence::Index(i) => Occurrence::Index(i.min(count.saturating_sub(1))),
            Occurrence::Last => Occurrence::Last,
        };
        state.current = Some(FindMatchTarget {
            block_id: target.block_id,
            occurrence: occ,
        });
        state.reveal = Some(Reveal::NAVIGATION);
        return;
    }
    pick_initial_current(state);
}

pub(super) fn reconcile_current_after_document_update(state: &mut ConversationFindState) {
    let Some(target) = state.current else {
        return;
    };
    let blocks = matching_blocks(state);
    if blocks.is_empty() {
        state.current = None;
        state.reveal = None;
        return;
    }
    if let Some(&(_, count)) = blocks.iter().find(|(id, _)| *id == target.block_id) {
        let occ = match target.occurrence {
            Occurrence::Index(i) if i < count => Occurrence::Index(i),
            Occurrence::Index(_) => Occurrence::Index(count.saturating_sub(1)),
            Occurrence::Last => Occurrence::Last,
        };
        state.current = Some(FindMatchTarget {
            block_id: target.block_id,
            occurrence: occ,
        });
        return;
    }
    let next_block = blocks
        .iter()
        .find(|(id, _)| id.line() > target.block_id.line())
        .or_else(|| blocks.last())
        .copied();
    if let Some((block_id, _)) = next_block {
        state.current = Some(FindMatchTarget {
            block_id,
            occurrence: Occurrence::Index(0),
        });
    }
}

pub(super) fn move_current_to_nearest_loaded(state: &mut ConversationFindState, missing_block: BlockId) {
    state.tool_open.clear_dismissal();
    let blocks = matching_blocks(state);
    let next_block = blocks
        .iter()
        .find(|(id, _)| id.line() > missing_block.line())
        .or_else(|| blocks.last())
        .copied();
    state.current = next_block.map(|(block_id, _)| FindMatchTarget {
        block_id,
        occurrence: Occurrence::Index(0),
    });
}

pub(in super::super) fn step_match(state: &mut ConversationFindState, forward: bool) {
    state.tool_open.clear_dismissal();
    let blocks = matching_blocks(state);
    if blocks.is_empty() {
        state.current = None;
        state.reveal = None;
        return;
    }

    let Some(target) = state.current else {
        let (block_id, _) = if forward { blocks[0] } else { blocks[blocks.len() - 1] };
        state.current = Some(FindMatchTarget {
            block_id,
            occurrence: if forward {
                Occurrence::Index(0)
            } else {
                Occurrence::Last
            },
        });
        state.reveal = Some(Reveal::NAVIGATION);
        return;
    };

    let Some(pos) = blocks.iter().position(|(id, _)| *id == target.block_id) else {
        pick_initial_current(state);
        return;
    };
    let (_, block_count) = blocks[pos];
    let cur_idx = match target.occurrence {
        Occurrence::Index(i) => i.min(block_count.saturating_sub(1)),
        Occurrence::Last => block_count.saturating_sub(1),
    };

    let next_target = if forward {
        if cur_idx + 1 < block_count {
            FindMatchTarget {
                block_id: target.block_id,
                occurrence: Occurrence::Index(cur_idx + 1),
            }
        } else {
            let next_pos = (pos + 1) % blocks.len();
            FindMatchTarget {
                block_id: blocks[next_pos].0,
                occurrence: Occurrence::Index(0),
            }
        }
    } else if cur_idx > 0 {
        FindMatchTarget {
            block_id: target.block_id,
            occurrence: Occurrence::Index(cur_idx - 1),
        }
    } else {
        let prev_pos = if pos == 0 { blocks.len() - 1 } else { pos - 1 };
        FindMatchTarget {
            block_id: blocks[prev_pos].0,
            occurrence: Occurrence::Last,
        }
    };

    state.current = Some(next_target);
    state.reveal = Some(Reveal::NAVIGATION);
}

pub(in super::super) fn compute_counter_text(state: &ConversationFindState) -> FindCounterText {
    if state.query.is_empty() || state.counts.is_none() {
        return FindCounterText::Empty;
    }
    let blocks = matching_blocks(state);
    let total: u32 = blocks.iter().map(|(_, count)| u32::from(*count)).sum();
    if total == 0 {
        return FindCounterText::NoMatches;
    }
    let Some(target) = state.current else {
        return FindCounterText::Position { current: 1, total };
    };
    let mut before = 0u32;
    for &(block_id, count) in &blocks {
        if block_id == target.block_id {
            let idx = match target.occurrence {
                Occurrence::Index(i) => u32::from(i.min(count.saturating_sub(1))),
                Occurrence::Last => u32::from(count.saturating_sub(1)),
            };
            return FindCounterText::Position {
                current: before.saturating_add(idx).saturating_add(1),
                total,
            };
        }
        before = before.saturating_add(u32::from(count));
    }
    FindCounterText::Position { current: 1, total }
}
