//! Reply size fitting and zero-waste reply construction for `stories-v1`.

use prost::Message as _;

use crate::{StoryListReply, StoryListStatus, StoryLooseAgent, StoryRow, StoryState};

use super::{MAX_STORY_LIST_REPLY_BYTES, MAX_STORY_LOOSE_AGENTS, MAX_STORY_ROWS};

/// Largest encoded size of `StoryListReply.request_id`: one tag byte and the longest varint.
///
/// The hub puts the request identifier of the away device in the place of its own shorter relay
/// identifier, so a fitted reply keeps this room free.
const REQUEST_ID_ROOM_BYTES: usize = 1 + 10;

const MIN_SHORTEN_WORDS_CHARS: usize = 32;

/// Returns the encoded protobuf byte length of `reply`.
#[must_use]
pub fn story_list_reply_encoded_len(reply: &StoryListReply) -> usize {
    reply.encoded_len()
}

/// Builds a fitted `Ok` [`StoryListReply`] from borrowed `rows` and `loose`,
/// cloning only entries that survive row eviction before finishing with
/// [`fit_story_list_reply`].
#[must_use]
pub fn build_fitted_story_list_reply(
    node_id: String,
    request_id: u64,
    revision: u64,
    home_now_ms: u64,
    rows: &[StoryRow],
    loose: &[StoryLooseAgent],
) -> StoryListReply {
    let max_bytes = MAX_STORY_LIST_REPLY_BYTES - REQUEST_ID_ROOM_BYTES;
    let mut header = StoryListReply {
        node_id,
        request_id,
        status: StoryListStatus::Ok as i32,
        rows: Vec::new(),
        truncated: false,
        revision,
        unchanged: false,
        home_now_ms,
        loose: Vec::new(),
    };

    let (kept_loose, loose_evicted) = select_kept_loose(loose);
    let mut total_bytes = header.encoded_len();
    for &idx in &kept_loose {
        total_bytes = total_bytes.saturating_add(message_field_encoded_len(&loose[idx]));
    }
    if loose_evicted {
        mark_truncated(&mut header, &mut total_bytes);
    }

    let row_bytes: Vec<usize> = rows.iter().map(row_field_encoded_len).collect();
    for &b in &row_bytes {
        total_bytes = total_bytes.saturating_add(b);
    }

    let (kept_rows, rows_evicted) = select_kept_rows(rows, &row_bytes, &mut header, &mut total_bytes, max_bytes);

    header.rows = kept_rows.into_iter().map(|i| rows[i].clone()).collect();
    header.loose = kept_loose.into_iter().map(|i| loose[i].clone()).collect();
    if rows_evicted {
        header.truncated = true;
    }

    // Handles any remaining live-row shortening and guarantees the exact wire ceiling.
    fit_story_list_reply_to(&mut header, max_bytes);
    header
}

/// Trims `reply` so its row count, loose count, and encoded size fit within
/// [`MAX_STORY_LIST_REPLY_BYTES`], setting `truncated = true` whenever anything leaves or shrinks.
/// The reply stays within the limit with every `request_id` that the hub can put in it.
///
/// Eviction order:
/// 1. Oldest finished rows without a live agent.
/// 2. Oldest remaining rows without a live agent.
/// 3. Live rows never leave for size: first their `newest_words` gets shorter, then their finished pieces.
pub fn fit_story_list_reply(reply: &mut StoryListReply) {
    fit_story_list_reply_to(reply, MAX_STORY_LIST_REPLY_BYTES - REQUEST_ID_ROOM_BYTES);
}

/// Like [`fit_story_list_reply`] with an explicit encoded-size ceiling `max_bytes`.
pub fn fit_story_list_reply_to(reply: &mut StoryListReply, max_bytes: usize) {
    while reply.loose.len() > MAX_STORY_LOOSE_AGENTS {
        if let Some(idx) = oldest_loose_index(&reply.loose) {
            reply.loose.remove(idx);
            reply.truncated = true;
        } else {
            break;
        }
    }
    let mut total_bytes = reply.encoded_len();
    if reply.rows.len() <= MAX_STORY_ROWS && total_bytes <= max_bytes {
        return;
    }

    let mut row_bytes: Vec<usize> = reply.rows.iter().map(row_field_encoded_len).collect();
    while reply.rows.len() > MAX_STORY_ROWS || total_bytes > max_bytes {
        if let Some(idx) = oldest_finished_non_live_index(&reply.rows) {
            reply.rows.remove(idx);
            total_bytes = total_bytes.saturating_sub(row_bytes.remove(idx));
            mark_truncated(reply, &mut total_bytes);
            continue;
        }
        if let Some(idx) = oldest_non_live_index(&reply.rows) {
            reply.rows.remove(idx);
            total_bytes = total_bytes.saturating_sub(row_bytes.remove(idx));
            mark_truncated(reply, &mut total_bytes);
            continue;
        }
        if reply.rows.len() > MAX_STORY_ROWS {
            if let Some(idx) = oldest_any_index(&reply.rows) {
                reply.rows.remove(idx);
                total_bytes = total_bytes.saturating_sub(row_bytes.remove(idx));
                mark_truncated(reply, &mut total_bytes);
                continue;
            }
            break;
        }
        if shrink_live_rows(reply, &mut row_bytes, &mut total_bytes) {
            mark_truncated(reply, &mut total_bytes);
            continue;
        }
        break;
    }
}

fn select_kept_loose(loose: &[StoryLooseAgent]) -> (Vec<usize>, bool) {
    if loose.len() <= MAX_STORY_LOOSE_AGENTS {
        return ((0..loose.len()).collect(), false);
    }
    let mut keep = vec![true; loose.len()];
    let mut remaining = loose.len();
    while remaining > MAX_STORY_LOOSE_AGENTS {
        let Some(idx) = loose
            .iter()
            .enumerate()
            .filter(|(i, _)| keep[*i])
            .min_by_key(|(i, item)| (item.updated_ms, *i))
            .map(|(i, _)| i)
        else {
            break;
        };
        keep[idx] = false;
        remaining -= 1;
    }
    let kept = keep
        .into_iter()
        .enumerate()
        .filter_map(|(i, k)| k.then_some(i))
        .collect();
    (kept, true)
}

fn select_kept_rows(
    rows: &[StoryRow],
    row_bytes: &[usize],
    header: &mut StoryListReply,
    total_bytes: &mut usize,
    max_bytes: usize,
) -> (Vec<usize>, bool) {
    if rows.len() <= MAX_STORY_ROWS && *total_bytes <= max_bytes {
        return ((0..rows.len()).collect(), false);
    }

    let mut keep = vec![true; rows.len()];
    let mut remaining = rows.len();
    let mut evicted = false;

    // Pre-sort eviction orders once so selecting evicted rows is O(N log N) without rescanning.
    let mut finished_non_live: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !has_live_agent(row) && is_finished_row(row))
        .map(|(i, _)| i)
        .collect();
    finished_non_live.sort_by_key(|&i| finished_row_sort_key(&rows[i], i));

    let mut other_non_live: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !has_live_agent(row) && !is_finished_row(row))
        .map(|(i, _)| i)
        .collect();
    other_non_live.sort_by_key(|&i| (rows[i].updated_ms, rows[i].created_ms, i));

    for idx in finished_non_live.into_iter().chain(other_non_live) {
        if remaining <= MAX_STORY_ROWS && *total_bytes <= max_bytes {
            break;
        }
        keep[idx] = false;
        remaining -= 1;
        *total_bytes = total_bytes.saturating_sub(row_bytes[idx]);
        mark_truncated(header, total_bytes);
        evicted = true;
    }

    if remaining > MAX_STORY_ROWS {
        let mut live_order: Vec<usize> = (0..rows.len()).filter(|&i| keep[i]).collect();
        live_order.sort_by_key(|&i| (rows[i].updated_ms, rows[i].created_ms, i));
        for idx in live_order {
            if remaining <= MAX_STORY_ROWS {
                break;
            }
            keep[idx] = false;
            remaining -= 1;
            *total_bytes = total_bytes.saturating_sub(row_bytes[idx]);
            mark_truncated(header, total_bytes);
            evicted = true;
        }
    }

    let kept = keep
        .into_iter()
        .enumerate()
        .filter_map(|(i, k)| k.then_some(i))
        .collect();
    (kept, evicted)
}

/// Encoded byte contribution of one `StoryListReply.rows` (field 4) or `loose` (field 9) entry.
fn message_field_encoded_len(msg: &impl prost::Message) -> usize {
    let len = msg.encoded_len();
    // Fields 4 and 9 both encode a 1-byte protobuf field key.
    1 + prost::length_delimiter_len(len) + len
}

fn row_field_encoded_len(row: &StoryRow) -> usize {
    message_field_encoded_len(row)
}

fn mark_truncated(reply: &mut StoryListReply, total_bytes: &mut usize) {
    if !reply.truncated {
        reply.truncated = true;
        // Field 5 (`bool truncated = 5`) encodes as 2 bytes when true and 0 bytes when false.
        *total_bytes = total_bytes.saturating_add(2);
    }
}

fn update_row_bytes(reply: &StoryListReply, row_idx: usize, row_bytes: &mut [usize], total_bytes: &mut usize) {
    let next = row_field_encoded_len(&reply.rows[row_idx]);
    let prev = row_bytes[row_idx];
    row_bytes[row_idx] = next;
    *total_bytes = total_bytes.saturating_sub(prev).saturating_add(next);
}

fn has_live_agent(row: &StoryRow) -> bool {
    row.agents.iter().any(|agent| agent.is_live)
}

fn is_finished_row(row: &StoryRow) -> bool {
    row.state() == StoryState::Done || row.finished_ms > 0
}

fn finished_row_sort_key(row: &StoryRow, idx: usize) -> (u64, u64, u64, usize) {
    let end_ms = if row.finished_ms > 0 {
        row.finished_ms
    } else {
        row.updated_ms
    };
    (end_ms, row.updated_ms, row.created_ms, idx)
}

fn oldest_finished_non_live_index(rows: &[StoryRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !has_live_agent(row) && is_finished_row(row))
        .min_by_key(|(idx, row)| finished_row_sort_key(row, *idx))
        .map(|(idx, _)| idx)
}

fn oldest_non_live_index(rows: &[StoryRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| !has_live_agent(row))
        .min_by_key(|(idx, row)| (row.updated_ms, row.created_ms, *idx))
        .map(|(idx, _)| idx)
}

fn oldest_any_index(rows: &[StoryRow]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .min_by_key(|(idx, row)| (row.updated_ms, row.created_ms, *idx))
        .map(|(idx, _)| idx)
}

fn oldest_loose_index(loose: &[StoryLooseAgent]) -> Option<usize> {
    loose
        .iter()
        .enumerate()
        .min_by_key(|(idx, item)| (item.updated_ms, *idx))
        .map(|(idx, _)| idx)
}

fn shorten_text_in_place(text: &mut String) -> bool {
    if text.is_empty() {
        return false;
    }
    let char_count = text.chars().count();
    if char_count <= MIN_SHORTEN_WORDS_CHARS {
        text.clear();
        return true;
    }
    let target = char_count / 2;
    if let Some((byte_idx, _)) = text.char_indices().nth(target) {
        text.truncate(byte_idx);
        let trimmed_len = text.trim_end().len();
        text.truncate(trimmed_len);
    }
    true
}

fn shrink_live_rows(reply: &mut StoryListReply, row_bytes: &mut [usize], total_bytes: &mut usize) -> bool {
    if let Some((row_idx, _)) = reply
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.newest_words.is_empty())
        .max_by_key(|(_, row)| row.newest_words.len())
        && shorten_text_in_place(&mut reply.rows[row_idx].newest_words)
    {
        reply.rows[row_idx].words_cut = true;
        update_row_bytes(reply, row_idx, row_bytes, total_bytes);
        return true;
    }
    if let Some((row_idx, piece_idx)) = reply
        .rows
        .iter()
        .enumerate()
        .flat_map(|(r_idx, row)| {
            row.pieces
                .iter()
                .enumerate()
                .filter(|(_, piece)| !piece.sentence.is_empty())
                .map(move |(p_idx, piece)| (r_idx, p_idx, piece.sentence.len()))
        })
        .max_by_key(|&(_, _, len)| len)
        .map(|(r_idx, p_idx, _)| (r_idx, p_idx))
        && shorten_text_in_place(&mut reply.rows[row_idx].pieces[piece_idx].sentence)
    {
        update_row_bytes(reply, row_idx, row_bytes, total_bytes);
        return true;
    }
    if let Some((row_idx, piece_idx)) = reply
        .rows
        .iter()
        .enumerate()
        .flat_map(|(r_idx, row)| {
            row.pieces
                .iter()
                .enumerate()
                .map(move |(p_idx, piece)| (r_idx, p_idx, piece.finished_ms))
        })
        .min_by_key(|&(r_idx, p_idx, finished_ms)| (finished_ms, r_idx, p_idx))
        .map(|(r_idx, p_idx, _)| (r_idx, p_idx))
    {
        reply.rows[row_idx].pieces.remove(piece_idx);
        update_row_bytes(reply, row_idx, row_bytes, total_bytes);
        return true;
    }
    if let Some((row_idx, _)) = reply
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !row.words.is_empty())
        .max_by_key(|(_, row)| row.words.len())
        && shorten_text_in_place(&mut reply.rows[row_idx].words)
    {
        reply.rows[row_idx].words_cut = true;
        update_row_bytes(reply, row_idx, row_bytes, total_bytes);
        return true;
    }
    if let Some(idx) = oldest_loose_index(&reply.loose) {
        let removed = reply.loose.remove(idx);
        *total_bytes = total_bytes.saturating_sub(message_field_encoded_len(&removed));
        return true;
    }
    if let Some((row_idx, _)) = reply.rows.iter().enumerate().max_by_key(|(_, row)| row.prs.len())
        && !reply.rows[row_idx].prs.is_empty()
    {
        reply.rows[row_idx].prs.pop();
        update_row_bytes(reply, row_idx, row_bytes, total_bytes);
        return true;
    }
    false
}
