//! Away-side browser engine choice for a mirrored browser panel (`SYNC-92`).
//!
//! The view menu of the panel records the engine that the user chose. This
//! module sends that choice to the home as a `SetBrowserEngineAction` and gives
//! the outcome of the home or the hub back to the menu.

use std::time::Instant;

use horizon_core::PanelId;
use horizon_core::browser::{BackendKind, sync_browser_engine_from_backend};
use horizon_core::sync::{SyncBoardActionKind, SyncDeviceRole, SyncInputRecord, SyncSetBrowserEngineAction};

use crate::app::HorizonApp;

const NOT_OFFERED: &str = "the home does not offer this engine";
const READ_ONLY: &str = "this device has read-only access";
const NOT_SENT: &str = "this device could not send the request";

impl HorizonApp {
    /// Send the engine choices that the view menus hold and settle the switches
    /// whose outcome is in `recs`. Returns whether a menu changed.
    pub(in crate::app::sync) fn drive_mirror_engine_switches(
        &mut self,
        recs: &[SyncInputRecord],
        now: Instant,
    ) -> bool {
        let mut requests: Vec<(PanelId, BackendKind)> = Vec::new();
        let mut changed = false;
        for (&panel_id, state) in &mut self.panel_render_caches.browser_ui_state {
            let view = &mut state.mirror;
            if !view.has_engine_work() {
                continue;
            }
            if let Some(target) = view.take_engine_request() {
                requests.push((panel_id, target));
            }
            let Some(input_seq) = view.unsettled_engine_seq() else {
                continue;
            };
            if let Some((outcome, detail)) = recs
                .iter()
                .filter(|rec| rec.input_seq == input_seq)
                .find_map(|rec| Some((rec.outcome?, rec.detail.as_str())))
            {
                view.settle_engine_switch(outcome, detail, now);
                changed = true;
            }
        }
        for (panel_id, target) in requests {
            self.send_mirror_engine_choice(panel_id, target, now);
            changed = true;
        }
        changed
    }

    /// The engine that the home currently publishes for `panel_id`, or why this
    /// device does not send `target`, from the same facts that the view menu shows.
    fn mirror_engine_previous(&self, panel_id: PanelId, target: BackendKind) -> Result<BackendKind, &'static str> {
        let Some(browser) = self.board.panel(panel_id).and_then(horizon_core::Panel::browser) else {
            return Err(NOT_OFFERED);
        };
        if browser.sync_mirror_role() != Some(SyncDeviceRole::Full) {
            return Err(READ_ONLY);
        }
        let Some(offer) = browser.sync_mirror_engine_offer() else {
            return Err(NOT_OFFERED);
        };
        if !offer.lists(target) {
            return Err(NOT_OFFERED);
        }
        offer.current().ok_or(NOT_OFFERED)
    }

    fn send_mirror_engine_choice(&mut self, panel_id: PanelId, target: BackendKind, now: Instant) {
        let previous = self.mirror_engine_previous(panel_id, target);
        let sent = if let Ok(previous) = previous
            && let Some((node_id, remote_panel_id)) = self.sync.remote_panel_key(panel_id)
        {
            self.send_sync_board_action_seq(&node_id, set_engine_action(remote_panel_id, target))
                .map(|input_seq| (previous, input_seq))
        } else {
            None
        };
        let Some(state) = self.panel_render_caches.browser_ui_state.get_mut(&panel_id) else {
            return;
        };
        match sent {
            Some((previous, input_seq)) => state.mirror.engine_request_sent(previous, target, input_seq, now),
            None => state
                .mirror
                .engine_request_failed(target, previous.err().unwrap_or(NOT_SENT)),
        }
    }
}

/// The board action that asks the home to run `remote_panel_id` in `target`.
pub(super) fn set_engine_action(remote_panel_id: String, target: BackendKind) -> SyncBoardActionKind {
    SyncBoardActionKind::SetBrowserEngine(SyncSetBrowserEngineAction {
        panel_id: remote_panel_id,
        engine: sync_browser_engine_from_backend(target) as i32,
    })
}
