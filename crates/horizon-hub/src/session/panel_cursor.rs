//! How far one session is in the lines and the screen of a panel.

use std::collections::HashMap;

use horizon_sync_protocol::PanelSyncCursor;

use crate::store::PanelHead;

pub(crate) type PanelCursors = HashMap<(String, String), PanelCursor>;

#[derive(Default)]
pub(crate) struct PanelCursor {
    /// The end of what this session sent.
    pub(crate) sent: PanelSyncCursor,
    /// The epoch and the line number in the last request of the client. `None` when the
    /// client can have dropped the lines of the panel since then.
    asked: Option<(u64, u64)>,
}

impl PanelCursor {
    /// The session continues from the position in the request.
    pub(crate) fn from_request(request: PanelSyncCursor) -> Self {
        Self {
            asked: Some(position(&request)),
            sent: request,
        }
    }

    /// `true` when the lines after the position in the request are on their way already.
    ///
    /// A client asks each time it has news of a line that it does not hold. In a long
    /// catch-up that is after each batch. Its position then moves forward inside what this
    /// session sent, and the connection keeps the order, so the next lines follow. A client
    /// that asks from the same or an earlier position does not have the lines after it.
    pub(crate) fn confirms(&mut self, request: &PanelSyncCursor, head: Option<PanelHead>) -> bool {
        let asked = position(request);
        let confirms = self.asked.is_some_and(|last| last < asked)
            && asked <= position(&self.sent)
            && !self.has_more_than_the_window(request, head);
        if confirms {
            self.asked = Some(asked);
        }
        confirms
    }

    /// `true` when a client without lines wants only the last ones, and more than those must
    /// still go out. A new epoch with a long history starts at its first line, because the
    /// session does not know the window of the client. The request brings it.
    fn has_more_than_the_window(&self, request: &PanelSyncCursor, head: Option<PanelHead>) -> bool {
        let window = u64::from(request.max_catchup_lines);
        let fits = |head: PanelHead| {
            head.log_epoch == self.sent.epoch && self.sent.acked_line_no.saturating_add(window) >= head.tail_line_no
        };
        request.acked_line_no == 0 && window > 0 && !head.is_some_and(fits)
    }

    /// A client drops the lines of a panel that is not on its board. When the panel comes
    /// back, the next request gives the position again.
    pub(crate) fn left_the_board(&mut self) {
        self.asked = None;
    }
}

fn position(cursor: &PanelSyncCursor) -> (u64, u64) {
    (cursor.epoch, cursor.acked_line_no)
}

pub(crate) fn ensure_cursor<'a>(cursors: &'a mut PanelCursors, key: &(String, String)) -> &'a mut PanelSyncCursor {
    let start = || {
        PanelCursor::from_request(PanelSyncCursor {
            node_id: key.0.clone(),
            panel_id: key.1.clone(),
            ..Default::default()
        })
    };
    &mut cursors.entry(key.clone()).or_insert_with(start).sent
}
