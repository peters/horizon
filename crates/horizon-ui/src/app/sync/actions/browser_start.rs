//! Report the outcome of an away device's browser launch on the original home.

use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::browser::BrowserStatus;
use horizon_core::sync::{SyncCreatePanelAction, SyncInputOutcome};
use horizon_core::{Board, Panel, PanelId};

use crate::app::HorizonApp;
use crate::app::browser_cleanup::browser_launch_hint;

const START_WAIT: Duration = Duration::from_secs(8);
const STILL_STARTING: &str = "The home created the panel. Wait for the browser to start before opening another one.";

pub(in crate::app) struct HomeBrowserStart {
    generation: u64,
    device_id: String,
    input_seq: u64,
    panel: PanelId,
    local_id: String,
    deadline: Instant,
}

impl HomeBrowserStart {
    fn result(&self, board: &Board, now: Instant) -> Option<(SyncInputOutcome, String)> {
        let Some(browser) = board
            .panel(self.panel)
            .filter(|p| p.local_id == self.local_id)
            .and_then(Panel::browser)
        else {
            return Some((
                SyncInputOutcome::TargetMissing,
                "The browser panel closed on the home.".into(),
            ));
        };
        if matches!(browser.status, BrowserStatus::Ready) {
            return Some((SyncInputOutcome::Delivered, String::new()));
        }
        if browser.has_ended() {
            return Some((
                SyncInputOutcome::Refused,
                browser_launch_hint(browser.backend(), "on the home"),
            ));
        }
        (now >= self.deadline).then(|| (SyncInputOutcome::Delivered, STILL_STARTING.to_owned()))
    }
}

impl HorizonApp {
    /// The panel exists immediately. Its driver reports startup separately.
    pub(super) fn start_home_browser(
        &mut self,
        ctx: &Context,
        device_id: &str,
        input_seq: u64,
        action: &SyncCreatePanelAction,
    ) -> Option<(SyncInputOutcome, String)> {
        let id = match self.create_requested_panel(ctx, action) {
            Ok(id) => id,
            Err(reason) => return Some(reason),
        };
        let Some(panel) = self.board.panel(id) else {
            return Some((
                SyncInputOutcome::TargetMissing,
                "The browser panel closed on the home.".into(),
            ));
        };
        if panel.browser().is_none_or(|b| b.is_remote() || b.is_remote_host()) {
            return Some((SyncInputOutcome::Delivered, String::new()));
        }
        self.browser_create_host.home_starts.insert(
            id,
            HomeBrowserStart {
                generation: self.sync.cfg_gen.2,
                device_id: device_id.to_owned(),
                input_seq,
                panel: id,
                local_id: panel.local_id.clone(),
                deadline: Instant::now() + START_WAIT,
            },
        );
        self.sync.cursors.1 = None;
        self.mark_runtime_dirty();
        None
    }

    pub(in crate::app) fn finish_home_browser_starts(&mut self, ctx: &Context, now: Instant) -> bool {
        if self.browser_create_host.home_starts.is_empty() {
            return false;
        }
        let mut pending = std::mem::take(&mut self.browser_create_host.home_starts);
        let mut changed = false;
        pending.retain(|_, start| {
            if start.generation != self.sync.cfg_gen.2 {
                return false;
            }
            if let Some((outcome, detail)) = start.result(&self.board, now) {
                self.complete_inbound_board_action(
                    std::mem::take(&mut start.device_id),
                    start.input_seq,
                    outcome,
                    detail,
                );
                changed = true;
                return false;
            }
            ctx.request_repaint_after(start.deadline.saturating_duration_since(now));
            true
        });
        self.browser_create_host.home_starts = pending;
        changed
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{PanelContent, PanelKind, browser::BrowserPanelState};

    use super::*;
    use crate::app::test_support::test_app;

    fn pending(app: &mut HorizonApp, deadline: Instant) -> HomeBrowserStart {
        let workspace = app.board.create_workspace("Web");
        let id = PanelId(505);
        let mut state = BrowserPanelState::inert();
        state.status = BrowserStatus::Starting;
        let panel = Panel::from_content(
            id,
            workspace,
            PanelKind::Browser,
            PanelContent::Browser(Box::new(state)),
        );
        let local_id = panel.local_id.clone();
        app.board.panels.push(panel);
        app.board.workspace_mut(workspace).expect("workspace").add_panel(id);
        HomeBrowserStart {
            generation: app.sync.cfg_gen.2,
            device_id: "away".into(),
            input_seq: 42,
            panel: id,
            local_id,
            deadline,
        }
    }

    #[test]
    fn a_slow_start_reports_only_creation_and_a_ready_browser_needs_no_message() {
        let (_temp, mut app) = test_app();
        let now = Instant::now();
        let start = pending(&mut app, now + START_WAIT);
        assert_eq!(start.result(&app.board, now), None);
        assert_eq!(
            start.result(&app.board, now + START_WAIT),
            Some((SyncInputOutcome::Delivered, STILL_STARTING.into()))
        );
        let panel = app.board.panel_mut(start.panel).expect("starting");
        panel.browser_mut().expect("browser").status = BrowserStatus::Ready;
        assert_eq!(
            start.result(&app.board, now),
            Some((SyncInputOutcome::Delivered, String::new()))
        );
    }

    #[test]
    fn home_failure_reaches_the_device_once_with_no_driver_text_before_cleanup() {
        let (_temp, mut app) = test_app();
        let now = Instant::now();
        let start = pending(&mut app, now + START_WAIT);
        let panel = app.board.panel_mut(start.panel).expect("starting");
        panel.browser_mut().expect("browser").status = BrowserStatus::Error {
            message: "private process output".into(),
        };
        let (outcome, detail) = start.result(&app.board, now).expect("refusal");
        assert_eq!(outcome, SyncInputOutcome::Refused);
        assert!(detail.contains("Chromium") && detail.contains("on the home"));
        assert!(!detail.contains("private"));
        let panel = start.panel;
        app.browser_create_host.home_starts.insert(start.panel, start);
        let ctx = Context::default();
        assert!(app.poll_browser_create_requests(&ctx));
        assert!(app.board.panel(panel).is_none());
        assert!(app.browser_create_host.home_starts.is_empty());
        assert!(!app.finish_home_browser_starts(&ctx, now));
    }

    #[test]
    fn a_reused_panel_id_or_a_new_sync_connection_cannot_complete_an_old_launch() {
        let (_temp, mut app) = test_app();
        let now = Instant::now();
        let start = pending(&mut app, now + START_WAIT);
        app.board.panel_mut(start.panel).expect("starting").local_id = "another-panel".into();
        assert_eq!(
            start.result(&app.board, now).expect("gone").0,
            SyncInputOutcome::TargetMissing
        );
        app.browser_create_host.home_starts.insert(start.panel, start);
        app.sync.cfg_gen.2 += 1;
        assert!(!app.finish_home_browser_starts(&Context::default(), now));
        assert!(app.browser_create_host.home_starts.is_empty());
    }

    #[test]
    fn a_mirror_cannot_send_viewport_input_until_the_browser_has_started() {
        let (_temp, mut app) = test_app();
        let now = Instant::now();
        let start = pending(&mut app, now + START_WAIT);
        let panel_id = start.panel;
        app.browser_create_host.home_starts.insert(panel_id, start);
        let catalog = app.next_sync_catalog_at(now).expect("workspace");
        assert!(catalog.panels.is_empty());
        let panel = app.board.panel_mut(panel_id).expect("starting");
        panel.browser_mut().expect("browser").status = BrowserStatus::Ready;
        assert!(app.finish_home_browser_starts(&Context::default(), now));
        assert_eq!(app.next_sync_catalog_at(now).expect("ready").panels.len(), 1);
    }
}
