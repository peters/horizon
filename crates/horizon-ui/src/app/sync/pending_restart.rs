//! The planned restart of a home, as an away device shows it. The home names it in
//! its node summary while `horizon home restart --drain` waits.

use std::time::Duration;

use horizon_core::restart_drain::when_text;

use horizon_core::sync::SyncBoardSummary;

use super::SyncController;
use super::board_mode::BoardViewMode;
use crate::app::HorizonApp;

/// How often an away window redraws while a restart of its home is pending, so the
/// time left stays current.
pub(in crate::app) const RESTART_REDRAW: Duration = Duration::from_secs(1);

/// A pending planned restart of the home that this away device shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct HomeRestart {
    pub home_name: String,
    pub deadline_ms: u64,
    pub reason: String,
}

impl HomeRestart {
    /// The short status of the toolbar chip, such as `Restarts in 3 min`.
    pub(in crate::app) fn chip_text(&self, now_ms: u64) -> String {
        let left = self.time_left(now_ms);
        if left.is_zero() {
            "Restarting".to_owned()
        } else {
            format!("Restarts {}", when_text(left))
        }
    }

    /// The sentence of the popover, such as `Studio restarts in 3 min (deploy), or
    /// earlier when no agent works.`
    pub(in crate::app) fn banner_text(&self, now_ms: u64) -> String {
        let reason = if self.reason.is_empty() {
            String::new()
        } else {
            format!(" ({})", self.reason)
        };
        let left = self.time_left(now_ms);
        if left.is_zero() {
            format!("{} restarts now{reason}.", self.home_name)
        } else {
            format!(
                "{} restarts {}{reason}, or earlier when no agent works.",
                self.home_name,
                when_text(left)
            )
        }
    }

    fn time_left(&self, now_ms: u64) -> Duration {
        Duration::from_millis(self.deadline_ms.saturating_sub(now_ms))
    }
}

impl SyncController {
    /// The pending restart of one online home node in the board summary of this
    /// away device. A home leaves it out of its next publish when the restart
    /// starts or is cancelled.
    fn home_pending_restart(&self, node_id: &str) -> Option<HomeRestart> {
        if !self.is_online() {
            return None;
        }
        pending_restart_of(self.cached_summary.as_ref()?, node_id)
    }
}

impl HorizonApp {
    /// The pending restart of the home whose board this window shows, or, on the
    /// Local board, of the home that the home row of the Device Sync window opens.
    pub(in crate::app) fn away_home_restart(&self) -> Option<HomeRestart> {
        let node_id = match self.board_view_mode() {
            BoardViewMode::RemoteNode(node_id) => node_id.clone(),
            BoardViewMode::Local => {
                let (local_node_id, _, _) = self.template_config.sync.effective_identity();
                self.sync.remote_board_targets(&local_node_id).into_iter().next()?.0
            }
        };
        self.sync.home_pending_restart(&node_id)
    }
}

fn pending_restart_of(summary: &SyncBoardSummary, node_id: &str) -> Option<HomeRestart> {
    let node = summary
        .nodes
        .iter()
        .find(|node| node.node_id == node_id && node.online)?;
    let pending = node
        .pending_restart
        .as_ref()
        .filter(|pending| pending.deadline_ms > 0)?;
    let name = node.display_name.trim();
    Some(HomeRestart {
        home_name: if name.is_empty() {
            node.node_id.clone()
        } else {
            name.to_owned()
        },
        deadline_ms: pending.deadline_ms,
        reason: pending.reason.clone(),
    })
}

#[cfg(test)]
mod tests {
    use horizon_core::sync::{SyncBoardSummary, SyncNodeSummary, SyncPendingRestart};

    use super::{HomeRestart, pending_restart_of};

    fn restart(reason: &str) -> HomeRestart {
        HomeRestart {
            home_name: "Studio".into(),
            deadline_ms: 200_000,
            reason: reason.into(),
        }
    }

    #[test]
    fn texts_name_the_time_left_and_the_reason() {
        let pending = restart("deploy");
        assert_eq!(pending.chip_text(20_000), "Restarts in 3 min");
        assert_eq!(pending.chip_text(170_000), "Restarts in 30 s");
        assert_eq!(pending.chip_text(200_000), "Restarting");
        assert_eq!(
            pending.banner_text(20_000),
            "Studio restarts in 3 min (deploy), or earlier when no agent works."
        );
        assert_eq!(restart("").banner_text(250_000), "Studio restarts now.");
    }

    #[test]
    fn only_the_named_online_node_gives_its_restart() {
        let node = |node_id: &str, online: bool, deadline_ms: u64| SyncNodeSummary {
            node_id: node_id.into(),
            display_name: format!("{node_id} "),
            online,
            pending_restart: (deadline_ms > 0).then(|| SyncPendingRestart {
                deadline_ms,
                reason: "deploy".into(),
            }),
            ..SyncNodeSummary::default()
        };
        let summary = SyncBoardSummary {
            nodes: vec![
                node("home-a", true, 200_000),
                node("home-b", true, 0),
                node("home-c", false, 9),
            ],
            ..SyncBoardSummary::default()
        };
        assert_eq!(
            pending_restart_of(&summary, "home-a"),
            Some(HomeRestart {
                home_name: "home-a".into(),
                deadline_ms: 200_000,
                reason: "deploy".into(),
            })
        );
        assert_eq!(
            pending_restart_of(&summary, "home-b"),
            None,
            "the board on screen has no restart"
        );
        assert_eq!(
            pending_restart_of(&summary, "home-c"),
            None,
            "an offline home shows no restart"
        );
        assert_eq!(pending_restart_of(&summary, "home-x"), None);
    }
}
