//! Auto-reconnect scheduling and background `tmux` session teardown for remote
//! machine panels.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use egui::Context;
use horizon_core::place::{AfterConnectionLoss, ConnectionLoss, after_connection_loss};
use horizon_core::{PanelId, SessionKill, SshConnectionEnd};

use super::HorizonApp;

const MAX_INFLIGHT_SESSION_KILLS: usize = 8;

#[derive(Clone, Copy, Debug)]
struct Wait {
    panel_id: PanelId,
    due: Instant,
}

#[derive(Default)]
pub(in crate::app) struct ReconnectWaits {
    waits: Vec<Wait>,
    attempts: Vec<(PanelId, u32)>,
    inflight_kills: Arc<AtomicUsize>,
}

impl ReconnectWaits {
    pub(in crate::app) fn attempts(&self, panel_id: PanelId) -> u32 {
        self.attempts
            .iter()
            .find(|(candidate, _)| *candidate == panel_id)
            .map_or(0, |(_, attempt)| *attempt)
    }

    pub(in crate::app) fn arm(&mut self, panel_id: PanelId, attempt: u32, due: Instant) {
        match self.attempts.iter_mut().find(|(candidate, _)| *candidate == panel_id) {
            Some((_, reached)) => *reached = attempt,
            None => self.attempts.push((panel_id, attempt)),
        }
        match self.waits.iter_mut().find(|wait| wait.panel_id == panel_id) {
            Some(wait) => wait.due = due,
            None => self.waits.push(Wait { panel_id, due }),
        }
    }

    pub(in crate::app) fn cancel(&mut self, panel_id: PanelId) {
        self.waits.retain(|wait| wait.panel_id != panel_id);
        self.attempts.retain(|(candidate, _)| *candidate != panel_id);
    }

    #[cfg(test)]
    pub(in crate::app) fn is_waiting(&self, panel_id: PanelId) -> bool {
        self.waits.iter().any(|wait| wait.panel_id == panel_id)
    }

    pub(in crate::app) fn is_empty(&self) -> bool {
        self.waits.is_empty()
    }

    pub(in crate::app) fn due(&mut self, now: Instant) -> Vec<PanelId> {
        let mut due = Vec::new();
        self.waits.retain(|wait| {
            if wait.due > now {
                return true;
            }
            due.push(wait.panel_id);
            false
        });
        due
    }

    pub(in crate::app) fn retain(&mut self, mut keep: impl FnMut(PanelId) -> bool) {
        self.waits.retain(|wait| keep(wait.panel_id));
        self.attempts.retain(|(panel_id, _)| keep(*panel_id));
    }

    #[cfg(test)]
    pub(in crate::app) fn next_due(&self) -> Option<Instant> {
        self.waits.iter().map(|wait| wait.due).min()
    }
}

impl HorizonApp {
    /// Poll SSH `tmux` panels for connection loss (`exit 255`), arm exponential
    /// backoff timers, and trigger due reconnect attempts.
    pub(super) fn poll_reconnects(&mut self, ctx: &Context, now: Instant) {
        self.poll_reconnects_with(ctx, now, Self::start_scheduled_reconnect_attempt);
    }

    pub(in crate::app) fn poll_reconnects_with(
        &mut self,
        ctx: &Context,
        now: Instant,
        mut start_attempt: impl FnMut(&mut Self, PanelId),
    ) {
        if !self.reconnects.is_empty() {
            let closing = &self.panels_to_close;
            let open: Vec<PanelId> = self
                .board
                .panels
                .iter()
                .map(|panel| panel.id)
                .filter(|panel_id| !closing.contains(panel_id))
                .collect();
            self.reconnects.retain(|panel_id| open.contains(&panel_id));
        }
        self.arm_reconnect_attempts(ctx, now);
        for panel_id in self.reconnects.due(now) {
            start_attempt(self, panel_id);
        }
    }

    fn arm_reconnect_attempts(&mut self, ctx: &Context, now: Instant) {
        let mut ends = Vec::new();
        for panel in &mut self.board.panels {
            if let Some(end) = panel.take_ssh_end() {
                ends.push((panel.id, end));
            }
        }
        for (panel_id, end) in ends {
            self.arm_reconnect_attempt(ctx, now, panel_id, end);
        }
    }

    fn arm_reconnect_attempt(&mut self, ctx: &Context, now: Instant, panel_id: PanelId, end: SshConnectionEnd) {
        if self.panel_machine_is_gone(panel_id) {
            self.reconnects.cancel(panel_id);
            return;
        }
        let plan = after_connection_loss(ConnectionLoss {
            exit_code: end.exit_code,
            connected_for: end.connected_for,
            machine_tied: end.machine_tied,
            closed_by_user: false,
            attempts: self.reconnects.attempts(panel_id),
        });
        match plan {
            AfterConnectionLoss::Reconnect { attempt, after } => {
                if let Some(panel) = self.board.panel_mut(panel_id) {
                    panel.show_reconnecting(attempt);
                }
                self.reconnects.arm(panel_id, attempt, now + after);
                tracing::info!(
                    panel_id = panel_id.0,
                    attempt,
                    after_ms = u64::try_from(after.as_millis()).unwrap_or(u64::MAX),
                    "remote tmux panel scheduled to reconnect after connection loss"
                );
                ctx.request_repaint_after(after);
            }
            AfterConnectionLoss::Stay => self.reconnects.cancel(panel_id),
        }
    }

    fn panel_machine_is_gone(&self, panel_id: PanelId) -> bool {
        self.remote_hosts_catalog.refreshed_at.is_some()
            && self
                .board
                .panel(panel_id)
                .and_then(horizon_core::Panel::machine)
                .is_some_and(|name| self.remote_hosts_catalog.find(name).is_none())
    }

    fn start_scheduled_reconnect_attempt(&mut self, panel_id: PanelId) {
        if !self.panels_to_restart.contains(&panel_id)
            && !self.attention.has_pending_restart(panel_id)
            && !self.panel_restarts.is_in_flight(panel_id)
        {
            self.panels_to_restart.push(panel_id);
        }
    }

    /// Record any managed remote `tmux` sessions that must end when `panels` are explicitly closed.
    pub(in crate::app) fn queue_closed_panel_session_kills(&mut self, panels: impl IntoIterator<Item = PanelId>) {
        let closing: Vec<PanelId> = panels.into_iter().collect();
        for &panel_id in &closing {
            self.reconnects.cancel(panel_id);
            let Some(panel) = self.board.panel(panel_id) else {
                continue;
            };
            let Some(kill) = panel.session_kill() else {
                continue;
            };
            let host = panel.ssh_connection.as_ref().map(|conn| conn.host.as_str());
            let shared_with_open_panel = self.board.panels.iter().any(|other| {
                !closing.contains(&other.id)
                    && other.ssh_connection.as_ref().map(|conn| conn.host.as_str()) == host
                    && other
                        .session_kill()
                        .is_some_and(|other_kill| other_kill.session == kill.session)
            });
            if !shared_with_open_panel {
                self.session_kills.push(kill);
            }
        }
    }

    /// Dispatch queued `SessionKill` commands onto bounded background worker threads.
    pub(super) fn dispatch_session_kills(&mut self) {
        for kill in std::mem::take(&mut self.session_kills) {
            let counter = Arc::clone(&self.reconnects.inflight_kills);
            if counter
                .try_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                    (active < MAX_INFLIGHT_SESSION_KILLS).then_some(active + 1)
                })
                .is_err()
            {
                tracing::warn!(
                    session = %kill.session,
                    "skipping remote tmux session kill because {MAX_INFLIGHT_SESSION_KILLS} kills are already in flight"
                );
                continue;
            }
            std::thread::spawn(move || {
                struct SlotGuard(Arc<AtomicUsize>);
                impl Drop for SlotGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                let _guard = SlotGuard(counter);
                SessionKill::run(&kill);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use horizon_core::{PanelId, PanelKind, SshConnectionEnd, SshConnectionStatus};

    use crate::app::test_support::test_app;

    #[test]
    fn arms_growing_delays_on_ssh_255_and_cancels_on_manual_restart() {
        let (_temp, mut app) = test_app();
        let ws = app.board.create_workspace("remote");
        let panel_id = app
            .board
            .create_panel(
                horizon_core::PanelOptions {
                    kind: PanelKind::Device,
                    command: Some("127.0.0.1:5900".to_string()),
                    ..horizon_core::PanelOptions::default()
                },
                ws,
            )
            .expect("panel");
        app.board.panel_mut(panel_id).expect("panel").kind = PanelKind::Ssh;

        let ctx = egui::Context::default();
        let t0 = Instant::now();
        app.arm_reconnect_attempt(
            &ctx,
            t0,
            panel_id,
            SshConnectionEnd {
                exit_code: Some(255),
                connected_for: Some(Duration::from_secs(2)),
                machine_tied: true,
            },
        );
        assert!(app.reconnects.is_waiting(panel_id));
        assert_eq!(app.reconnects.attempts(panel_id), 1);
        assert_eq!(app.reconnects.next_due(), Some(t0 + Duration::from_secs(3)));
        assert_eq!(
            app.board.panel(panel_id).and_then(horizon_core::Panel::ssh_status),
            Some(SshConnectionStatus::Reconnecting)
        );

        let mut fired = Vec::new();
        app.poll_reconnects_with(&ctx, t0 + Duration::from_secs(3), |_, id| fired.push(id));
        assert_eq!(fired, vec![panel_id]);
        assert_eq!(app.reconnects.attempts(panel_id), 1);

        // Next failure before 10s advances to attempt 2 (6s).
        app.arm_reconnect_attempt(
            &ctx,
            t0 + Duration::from_secs(4),
            panel_id,
            SshConnectionEnd {
                exit_code: Some(255),
                connected_for: Some(Duration::from_secs(1)),
                machine_tied: true,
            },
        );
        assert_eq!(app.reconnects.attempts(panel_id), 2);
        assert_eq!(app.reconnects.next_due(), Some(t0 + Duration::from_secs(10)));

        // Manual reconnect cancels wait and resets attempts.
        app.queue_panel_restart(PanelId(panel_id.0));
        assert!(!app.reconnects.is_waiting(panel_id));
        assert_eq!(app.reconnects.attempts(panel_id), 0);
    }
}
