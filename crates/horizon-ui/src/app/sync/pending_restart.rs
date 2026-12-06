//! The planned restart of a home, as an away device shows it. The home names it in
//! its node summary while `horizon home restart --drain` waits.

use std::time::Duration;

use horizon_core::restart_drain::when_text;

use super::SyncController;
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
    /// The pending restart of an online home in the board summary of this away
    /// device. A home leaves it out of its next publish when the restart starts or is
    /// cancelled.
    pub(in crate::app) fn home_pending_restart(&self, local_node_id: &str) -> Option<HomeRestart> {
        if !self.is_online() {
            return None;
        }
        self.cached_summary.as_ref()?.nodes.iter().find_map(|node| {
            let pending = node.pending_restart.as_ref()?;
            (node.online && node.node_id != local_node_id && pending.deadline_ms > 0).then(|| {
                let name = node.display_name.trim();
                HomeRestart {
                    home_name: if name.is_empty() {
                        node.node_id.clone()
                    } else {
                        name.to_owned()
                    },
                    deadline_ms: pending.deadline_ms,
                    reason: pending.reason.clone(),
                }
            })
        })
    }
}

impl HorizonApp {
    /// The pending restart of the home that this away device is connected to.
    pub(in crate::app) fn away_home_restart(&self) -> Option<HomeRestart> {
        if !self.sync.is_online() {
            return None;
        }
        let (local_node_id, _, _) = self.template_config.sync.effective_identity();
        self.sync.home_pending_restart(&local_node_id)
    }
}

#[cfg(test)]
mod tests {
    use super::HomeRestart;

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
}
