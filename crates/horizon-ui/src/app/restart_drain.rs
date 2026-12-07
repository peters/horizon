//! The windowless home counts its working agent panels for a planned restart
//! and stops its loop when the drain ends (`horizon home restart --drain`).

use std::time::Duration;

use horizon_core::Attention;
use horizon_core::restart_drain::RestartDrain;
use horizon_core::sync::SyncPendingRestart;

use super::HorizonApp;
use super::headless::HeadlessStopHandle;

const DRAIN_POLL: Duration = Duration::from_secs(1);

/// The drain state that the control socket shares with this home, and the
/// handle that stops the home loop when the drain ends.
pub(crate) struct RestartDrainLink {
    drain: RestartDrain,
    stop: HeadlessStopHandle,
    /// The ID of the notice in the last catalog for away devices.
    published: Option<String>,
}

impl HorizonApp {
    pub(crate) fn attach_restart_drain(&mut self, drain: RestartDrain, stop: HeadlessStopHandle) {
        self.restart_drain = Some(RestartDrainLink {
            drain,
            stop,
            published: None,
        });
    }

    /// Reports the working agent panels to the drain and stops the home loop
    /// at the pass where the drain ends. Reads only memory.
    pub(super) fn poll_restart_drain(&mut self, ctx: &egui::Context) {
        let working = self.working_agent_panels();
        let Some(link) = &mut self.restart_drain else {
            return;
        };
        let notice_id = link.drain.status().notice.map(|notice| notice.id);
        if link.published != notice_id {
            link.published = notice_id;
            self.sync.invalidate_catalog();
        }
        let Some(link) = &self.restart_drain else {
            return;
        };
        let now_ms = u64::try_from(horizon_core::current_unix_millis()).unwrap_or(0);
        if let Some(cause) = link.drain.observe(now_ms, &working) {
            tracing::info!(?cause, working = working.len(), "the restart drain ended");
            link.stop.stop();
        } else if link.drain.is_pending() {
            ctx.request_repaint_after(DRAIN_POLL);
        }
    }

    /// Whether a planned restart of this home waits for its agent panels.
    pub(super) fn restart_drain_pending(&self) -> bool {
        self.restart_drain.as_ref().is_some_and(|link| link.drain.is_pending())
    }

    /// The planned restart that this home announces to its away devices.
    pub(super) fn pending_restart_for_sync(&self) -> Option<SyncPendingRestart> {
        let notice = self.restart_drain.as_ref()?.drain.status().notice?;
        Some(SyncPendingRestart {
            deadline_ms: notice.deadline_ms,
            reason: notice.reason.unwrap_or_default(),
        })
    }

    /// The local IDs of the agent panels whose turn is open. Mirrors of
    /// another home and agents whose program ended do not count.
    fn working_agent_panels(&self) -> Vec<String> {
        self.board
            .panels
            .iter()
            .filter(|panel| {
                panel.kind.is_agent()
                    && !self.sync.is_mirror_panel(panel.id)
                    && !panel.child_exited()
                    && self.panel_attention(&panel.local_id) == Attention::Working
            })
            .map(|panel| panel.local_id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use horizon_core::restart_drain::{RestartDrain, RestartNotice};

    use crate::app::headless::HeadlessStopHandle;
    use crate::app::test_support::test_app;

    #[test]
    fn the_catalog_names_the_pending_restart_until_it_ends() {
        let ctx = egui::Context::default();
        let (_tmp, mut app) = test_app();
        let drain = RestartDrain::new();
        app.attach_restart_drain(drain.clone(), HeadlessStopHandle::new());
        app.poll_restart_drain(&ctx);
        let catalog = app.next_sync_catalog().expect("first catalog");
        assert_eq!(catalog.pending_restart, None);

        let now_ms = u64::try_from(horizon_core::current_unix_millis()).unwrap_or(0);
        let notice = RestartNotice::new(now_ms, Duration::from_secs(600), Some("deploy")).expect("notice");
        let deadline_ms = notice.deadline_ms;
        drain.begin(notice).expect("begin");
        app.poll_restart_drain(&ctx);
        let pending = app
            .next_sync_catalog()
            .expect("a new notice makes a new catalog")
            .pending_restart
            .expect("pending restart");
        assert_eq!((pending.deadline_ms, pending.reason.as_str()), (deadline_ms, "deploy"));
        app.poll_restart_drain(&ctx);
        assert!(
            app.next_sync_catalog().is_none(),
            "the same notice makes no new catalog"
        );

        drain.cancel().expect("cancel");
        app.poll_restart_drain(&ctx);
        let catalog = app.next_sync_catalog().expect("a cancel makes a new catalog");
        assert_eq!(catalog.pending_restart, None);
    }
}
