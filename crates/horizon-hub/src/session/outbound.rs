//! What the hub sends next on one connection.
//!
//! One call of [`collect_outbound_step`] makes one step: everything urgent, then bulk
//! frames until the step holds [`STEP_BYTES`]. The connection asks for the next step when
//! the last one is with the kernel, so an urgent message waits for one step at most. The
//! rules and their reasons are in `docs/architecture/device-sync.md`, decision 28.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use horizon_sync_protocol::{EnvelopePayload, MAX_BATCH_LINES, PanelSyncCursor, SyncEnvelope};
use prost::Message as _;

use super::{MAX_CONTROL_QUEUE, PanelCursor, SessionSlot, ensure_cursor, env_of};
use crate::Result;
use crate::browser::{
    collect_slot_ready_browser_frames, flush_deferred_browser_key_frame_requests, on_browser_ack_timeout,
};
use crate::conversation::{flush_pending_node_control, flush_pending_resyncs_for_session};
use crate::device::{collect_slot_ready_frames, flush_deferred_key_frame_requests, on_device_ack_timeout};
use crate::network_share::collect_network_share_turn;
use crate::repo_clone::flush_pending_cancels_for_node;
use crate::server::{HubState, SharedHub};
use crate::store::{HubStore, PanelHead};

type PanelKey = (String, String);
type PanelHeads = HashMap<PanelKey, PanelHead>;

/// A step that holds this much takes no more frames.
const STEP_BYTES: usize = 64 * 1024;
const MAX_CONTROL_PER_STEP: usize = 8;
const MAX_LOG_READS_PER_STEP: usize = 12;

/// The lanes that share what the urgent messages leave. A turn sends one frame.
#[derive(Clone, Copy)]
enum BulkLane {
    Logs,
    ConversationText,
    ConversationPictures,
    ConversationFiles,
    CloneEvents,
    Browser,
    Device,
    PanelFile,
    NetworkShare,
    StoryFilm,
}

const BULK_LANES: [BulkLane; 10] = [
    BulkLane::Logs,
    BulkLane::ConversationText,
    BulkLane::ConversationPictures,
    BulkLane::ConversationFiles,
    BulkLane::CloneEvents,
    BulkLane::Browser,
    BulkLane::Device,
    BulkLane::PanelFile,
    BulkLane::NetworkShare,
    BulkLane::StoryFilm,
];

/// Whose turn it is on this connection. It lives as long as the session.
#[derive(Default)]
pub(crate) struct BulkTurns {
    next_lane: usize,
    last_log: Option<PanelKey>,
    /// The last step was full before the bulk lanes got a turn.
    waited: bool,
}

#[derive(Default)]
struct Step {
    frames: Vec<SyncEnvelope>,
    counted: usize,
    bytes: usize,
    log_reads: usize,
}

impl Step {
    fn push(&mut self, payload: EnvelopePayload) {
        self.frames.push(env_of(payload));
    }

    fn is_full(&mut self) -> bool {
        self.bytes += self.frames[self.counted..]
            .iter()
            .map(SyncEnvelope::encoded_len)
            .sum::<usize>();
        self.counted = self.frames.len();
        self.bytes >= STEP_BYTES
    }
}

pub(super) fn collect_outbound_step(shared: &Arc<SharedHub>, conn_id: u64) -> Result<Vec<SyncEnvelope>> {
    let mut st = shared.lock();
    let st = &mut *st;
    let mut step = Step::default();
    if st.sessions.get(&conn_id).is_none_or(|slot| slot.outbound_paused) {
        return Ok(step.frames);
    }
    let relieved_node = collect_urgent(st, conn_id, &mut step)?;
    collect_bulk(st, conn_id, &mut step);
    if st
        .sessions
        .get(&conn_id)
        .is_some_and(|slot| slot.conversation.has_pending_resyncs())
    {
        flush_pending_resyncs_for_session(st, conn_id);
    }
    if let Some(node_id) = relieved_node {
        flush_pending_node_control(st, &node_id);
        flush_pending_cancels_for_node(st, &node_id);
    }
    Ok(step.frames)
}

/// The result is the home of this session when its control queue got room.
fn collect_urgent(st: &mut HubState, conn_id: u64, step: &mut Step) -> Result<Option<String>> {
    let HubState {
        sessions,
        store,
        config,
        panel_heads,
        panel_files,
        folder_lists,
        direct_desktops,
        repo_clones,
        ..
    } = st;
    let Some(slot) = sessions.get_mut(&conn_id) else {
        return Ok(None);
    };
    if let Some(reply) = slot.settings.take_reply() {
        step.push(EnvelopePayload::HomeSettingsReply(reply));
    }
    crate::push_target::retry_snapshot_if_needed(slot, config.push_target.as_ref());
    if let Some(state) = slot.push_target.take_outbound() {
        step.push(crate::push_target::wrap_state(state));
    }
    let mut drained_control = false;
    for _ in 0..MAX_CONTROL_PER_STEP {
        if step.is_full() {
            break;
        }
        let Some(env) = slot.control_queue.pop_front() else {
            break;
        };
        drained_control = true;
        if panel_files.permits_queued(env.payload.as_ref())
            && folder_lists.permits_queued(env.payload.as_ref())
            && direct_desktops.permits_queued(conn_id, env.payload.as_ref())
            && repo_clones.permits_queued(env.payload.as_ref())
        {
            step.frames.push(env);
        }
    }
    if drained_control {
        crate::device::direct::flush(slot);
    }
    slot.input_status.collect(
        store,
        &slot.device_id,
        MAX_CONTROL_QUEUE - slot.control_queue.len(),
        config.silence_timeout,
        &mut step.frames,
    )?;
    collect_live_screens(slot, step);
    for key in panels_behind(slot, panel_heads, misses_screen) {
        if step.is_full() || step.log_reads >= MAX_LOG_READS_PER_STEP {
            break;
        }
        collect_log_turn(slot, store, &key, step);
    }
    Ok(slot.node_id.clone().filter(|_| drained_control))
}

fn collect_live_screens(slot: &mut SessionSlot, step: &mut Step) {
    for key in &slot.visible_panels {
        let Some(snap) = slot.coalesced_screens.remove(key) else {
            continue;
        };
        let cur = ensure_cursor(&mut slot.cursors, key);
        if snap.epoch < cur.epoch {
            continue;
        }
        if snap.epoch > cur.epoch {
            (cur.epoch, cur.acked_line_no, cur.known_screen_rev) = (snap.epoch, 0, snap.screen_rev);
        } else {
            cur.known_screen_rev = cur.known_screen_rev.max(snap.screen_rev);
        }
        step.push(EnvelopePayload::ScreenSnapshot(snap));
    }
}

/// Gives each bulk lane one frame in turn until the step is full or no lane has more.
///
/// Urgent messages that fill a step by themselves leave no room. They do so for one step
/// only: the step after it carries one bulk frame at least, so no bulk lane ever stops.
fn collect_bulk(st: &mut HubState, conn_id: u64, step: &mut Step) {
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return;
    };
    slot.bulk.waited = step.is_full() && !slot.bulk.waited;
    if slot.bulk.waited {
        return;
    }
    let mut lane = slot.bulk.next_lane;
    let mut done = [false; BULK_LANES.len()];
    let mut logs = None;
    while done.contains(&false) {
        let turn = lane;
        lane = (lane + 1) % BULK_LANES.len();
        if done[turn] {
            continue;
        }
        let before = step.frames.len();
        collect_bulk_turn(st, conn_id, BULK_LANES[turn], &mut logs, step);
        if step.frames.len() == before {
            done[turn] = true;
        } else if step.is_full() {
            break;
        }
    }
    if let Some(slot) = st.sessions.get_mut(&conn_id) {
        slot.bulk.next_lane = lane;
    }
}

/// `logs` holds the panels that still miss lines. The first turn of the log lane in a step fills it.
fn collect_bulk_turn(
    st: &mut HubState,
    conn_id: u64,
    lane: BulkLane,
    logs: &mut Option<VecDeque<PanelKey>>,
    step: &mut Step,
) {
    match lane {
        BulkLane::Browser => return collect_browser_turn(st, conn_id, step),
        BulkLane::Device => return collect_device_turn(st, conn_id, step),
        BulkLane::NetworkShare => return collect_network_share_turn(st, conn_id, &mut step.frames),
        _ => {}
    }
    let HubState {
        sessions,
        store,
        panel_heads,
        ..
    } = st;
    let Some(slot) = sessions.get_mut(&conn_id) else {
        return;
    };
    match lane {
        BulkLane::Logs => {
            let waiting = logs.get_or_insert_with(|| panels_behind(slot, panel_heads, misses_anything));
            collect_next_log(slot, store, panel_heads, waiting, step);
        }
        BulkLane::ConversationText => slot.conversation.drain_text(1, &mut step.frames),
        BulkLane::ConversationPictures => slot.conversation.pictures.drain_outbound(1, &mut step.frames),
        BulkLane::ConversationFiles => slot.conversation.files.drain_outbound(1, &mut step.frames),
        BulkLane::CloneEvents => slot.repo_clone.drain_outbound(1, &mut step.frames),
        BulkLane::PanelFile => {
            if let Some(chunk) = slot.pending_file_chunk.take() {
                step.push(EnvelopePayload::PanelFileChunk(chunk));
            }
        }
        BulkLane::StoryFilm => {
            let allow_data = slot.conversation.pictures.has_data_headroom() && !slot.is_control_queue_full();
            slot.story_film.drain_one(allow_data, &mut step.frames);
        }
        BulkLane::Browser | BulkLane::Device | BulkLane::NetworkShare => {}
    }
}

fn collect_browser_turn(st: &mut HubState, conn_id: u64, step: &mut Step) {
    let now = Instant::now();
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return;
    };
    let (frames, timed_out) = collect_slot_ready_browser_frames(slot, &mut st.browser_frames, now, 1);
    for key in timed_out {
        on_browser_ack_timeout(st, &key, now);
    }
    flush_deferred_browser_key_frame_requests(st, now);
    step.frames.extend(
        frames
            .into_iter()
            .map(|frame| env_of(EnvelopePayload::BrowserFrame(frame))),
    );
}

fn collect_device_turn(st: &mut HubState, conn_id: u64, step: &mut Step) {
    let now = Instant::now();
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return;
    };
    let (frames, timed_out) = collect_slot_ready_frames(slot, &mut st.device_frames, now, 1);
    for key in timed_out {
        on_device_ack_timeout(st, &key, now);
    }
    flush_deferred_key_frame_requests(st, now);
    step.frames.extend(
        frames
            .into_iter()
            .map(|frame| env_of(EnvelopePayload::DeviceFrame(frame))),
    );
}

fn misses_lines(cur: &PanelSyncCursor, head: PanelHead) -> bool {
    head.log_epoch > 0
        && (cur.epoch < head.log_epoch || (cur.epoch == head.log_epoch && cur.acked_line_no < head.tail_line_no))
}

fn misses_screen(cur: &PanelSyncCursor, head: PanelHead, visible: bool) -> bool {
    visible && head.screen_epoch > 0 && (head.screen_epoch, head.screen_rev) > (cur.epoch, cur.known_screen_rev)
}

fn misses_anything(cur: &PanelSyncCursor, head: PanelHead, visible: bool) -> bool {
    misses_lines(cur, head) || misses_screen(cur, head, visible)
}

/// The panels that miss something, from the one after the last panel that had a turn.
fn panels_behind(
    slot: &SessionSlot,
    heads: &PanelHeads,
    misses: fn(&PanelSyncCursor, PanelHead, bool) -> bool,
) -> VecDeque<PanelKey> {
    let mut keys: Vec<PanelKey> = slot
        .cursors
        .iter()
        .filter(|(key, cur)| {
            heads
                .get(*key)
                .is_some_and(|&head| misses(&cur.sent, head, slot.visible_panels.contains(*key)))
        })
        .map(|(key, _)| key.clone())
        .collect();
    keys.sort_unstable();
    if let Some(last) = &slot.bulk.last_log {
        let next = keys.partition_point(|key| key <= last);
        keys.rotate_left(next);
    }
    keys.into()
}

fn collect_next_log(
    slot: &mut SessionSlot,
    store: &HubStore,
    heads: &PanelHeads,
    waiting: &mut VecDeque<PanelKey>,
    step: &mut Step,
) {
    while step.log_reads < MAX_LOG_READS_PER_STEP
        && let Some(key) = waiting.pop_front()
    {
        if !collect_log_turn(slot, store, &key, step) {
            continue;
        }
        let visible = slot.visible_panels.contains(&key);
        if let (Some(cur), Some(&head)) = (slot.cursors.get(&key), heads.get(&key))
            && misses_anything(&cur.sent, head, visible)
        {
            waiting.push_back(key);
        }
        return;
    }
}

/// The next lines of one panel, then its screen. The result is `true` when something goes out.
fn collect_log_turn(slot: &mut SessionSlot, store: &HubStore, key: &PanelKey, step: &mut Step) -> bool {
    let Some(PanelCursor { sent, .. }) = slot.cursors.get_mut(key) else {
        return false;
    };
    step.log_reads += 1;
    let visible = slot.visible_panels.contains(key);
    let Ok((batches, screen, next)) = store.catch_up_from_store(sent, MAX_BATCH_LINES, visible) else {
        return false;
    };
    *sent = next;
    let before = step.frames.len();
    for batch in batches {
        step.push(EnvelopePayload::LineLogBatch(batch));
    }
    if let Some(screen) = screen {
        step.push(EnvelopePayload::ScreenSnapshot(screen));
    }
    slot.bulk.last_log = Some(key.clone());
    step.frames.len() > before
}

#[cfg(test)]
mod tests;
