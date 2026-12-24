//! The lines and the stored screens that a client misses.

use horizon_sync_protocol::{EnvelopePayload, MAX_BATCH_LINES, PanelSyncCursor, SyncEnvelope};

use super::env_of;
use crate::server::HubState;
use crate::store::PanelHead;

/// A step that holds this many parts takes no more panels.
const MAX_PARTS_PER_STEP: usize = 12;

/// One read of the store for each panel that is behind.
///
/// The lines of one read are one part, however many batches carry them. So the size of a batch
/// does not change how much a step holds.
pub(super) fn collect_catch_up(st: &mut HubState, conn_id: u64, out: &mut Vec<SyncEnvelope>) {
    let HubState {
        sessions,
        store,
        panel_heads,
        ..
    } = st;
    let Some(slot) = sessions.get_mut(&conn_id) else {
        return;
    };
    let mut parts = out.len();
    for (key, cursor) in &mut slot.cursors {
        if parts >= MAX_PARTS_PER_STEP {
            break;
        }
        let Some(&head) = panel_heads.get(key) else {
            continue;
        };
        let visible = slot.visible_panels.contains(key);
        let behind = misses_lines(&cursor.sent, head) || (visible && misses_screen(&cursor.sent, head));
        if !behind {
            continue;
        }
        let Ok((batches, screen, next)) = store.catch_up_from_store(&cursor.sent, MAX_BATCH_LINES, visible) else {
            continue;
        };
        cursor.sent = next;
        parts += usize::from(!batches.is_empty()) + usize::from(screen.is_some());
        out.extend(
            batches
                .into_iter()
                .map(|batch| env_of(EnvelopePayload::LineLogBatch(batch))),
        );
        out.extend(screen.map(|screen| env_of(EnvelopePayload::ScreenSnapshot(screen))));
    }
}

fn misses_lines(cur: &PanelSyncCursor, head: PanelHead) -> bool {
    head.log_epoch > 0
        && (cur.epoch < head.log_epoch || (cur.epoch == head.log_epoch && cur.acked_line_no < head.tail_line_no))
}

fn misses_screen(cur: &PanelSyncCursor, head: PanelHead) -> bool {
    head.screen_epoch > 0 && (head.screen_epoch, head.screen_rev) > (cur.epoch, cur.known_screen_rev)
}

#[cfg(test)]
mod tests;
