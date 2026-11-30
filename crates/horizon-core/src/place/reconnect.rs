//! Reconnect policy and exponential backoff for remote `tmux` panels after an
//! SSH transport failure.
//!
//! Only panels whose saved `remote_command` attaches to a `tmux` session
//! (`new-session -A`, `new -A`, or `attach`) auto-reconnect, and only when
//! `ssh` exits with status `255` (transport failure). Plain SSH shells and
//! panels closed by the user stay disconnected so Horizon never silently opens
//! a fresh shell when a command exited normally.

use std::time::Duration;

/// Exit status reported by `ssh` when the SSH connection itself failed or dropped.
pub const SSH_CONNECTION_FAILURE: i32 = 255;

/// Minimum uptime before a subsequent disconnect resets the backoff sequence to attempt 1.
pub const RECONNECT_RESET_AFTER: Duration = Duration::from_secs(10);

const DELAYS: [Duration; 4] = [
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(12),
    Duration::from_secs(24),
];

const REPEAT_DELAY: Duration = Duration::from_secs(30);

/// Delay before reconnect attempt `attempt` (1-based: `3s, 6s, 12s, 24s, 30s, ...`).
#[must_use]
pub fn reconnect_delay(attempt: u32) -> Duration {
    usize::try_from(attempt)
        .ok()
        .and_then(|index| index.checked_sub(1))
        .and_then(|index| DELAYS.get(index).copied())
        .unwrap_or(REPEAT_DELAY)
}

/// Whether `remote_command` attaches to an existing `tmux` session (`new-session -A`,
/// `new -A`, or `attach` / `attach-session` / `a`).
#[must_use]
pub fn attaches_a_tmux_session(remote_command: Option<&str>) -> bool {
    let Some(command) = remote_command else {
        return false;
    };
    let mut words = command.split_whitespace();
    if words.next() != Some("tmux") {
        return false;
    }
    let rest: Vec<&str> = words.skip_while(|word| word.starts_with('-')).collect();
    match rest.as_slice() {
        ["new" | "new-session", tail @ ..] => tail.contains(&"-A"),
        ["attach" | "attach-session" | "a", tail @ ..] => !tail.is_empty(),
        _ => false,
    }
}

/// Observed state when a panel's `ssh` child process exits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionLoss {
    pub exit_code: Option<i32>,
    pub connected_for: Option<Duration>,
    pub machine_tied: bool,
    pub closed_by_user: bool,
    pub attempts: u32,
}

/// Action to take after an `ssh` child process exits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterConnectionLoss {
    Reconnect { attempt: u32, after: Duration },
    Stay,
}

/// Decide whether to schedule an automatic reconnect after `loss`.
#[must_use]
pub fn after_connection_loss(loss: ConnectionLoss) -> AfterConnectionLoss {
    if loss.closed_by_user || !loss.machine_tied || loss.exit_code != Some(SSH_CONNECTION_FAILURE) {
        return AfterConnectionLoss::Stay;
    }
    let attempts = if loss.connected_for.is_some_and(|up| up >= RECONNECT_RESET_AFTER) {
        0
    } else {
        loss.attempts
    };
    let attempt = attempts.saturating_add(1);
    AfterConnectionLoss::Reconnect {
        attempt,
        after: reconnect_delay(attempt),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        AfterConnectionLoss, ConnectionLoss, RECONNECT_RESET_AFTER, SSH_CONNECTION_FAILURE, after_connection_loss,
        attaches_a_tmux_session, reconnect_delay,
    };

    #[test]
    fn backoff_follows_3_6_12_24_30_schedule() {
        assert_eq!(reconnect_delay(1), Duration::from_secs(3));
        assert_eq!(reconnect_delay(2), Duration::from_secs(6));
        assert_eq!(reconnect_delay(3), Duration::from_secs(12));
        assert_eq!(reconnect_delay(4), Duration::from_secs(24));
        assert_eq!(reconnect_delay(5), Duration::from_secs(30));
        assert_eq!(reconnect_delay(99), Duration::from_secs(30));
    }

    #[test]
    fn detects_tmux_attach_commands_only() {
        assert!(attaches_a_tmux_session(Some(
            "tmux -u new-session -A -s hz-12345678-1 \\; set-option status off"
        )));
        assert!(attaches_a_tmux_session(Some("tmux new -A -s work")));
        assert!(attaches_a_tmux_session(Some("tmux attach -t work")));
        assert!(!attaches_a_tmux_session(Some("tmux new-session -s work")));
        assert!(!attaches_a_tmux_session(Some("bash -l")));
        assert!(!attaches_a_tmux_session(None));
    }

    #[test]
    fn reconnects_only_on_255_for_open_tmux_panels_and_resets_after_stable_uptime() {
        let first = after_connection_loss(ConnectionLoss {
            exit_code: Some(SSH_CONNECTION_FAILURE),
            connected_for: Some(Duration::from_secs(2)),
            machine_tied: true,
            closed_by_user: false,
            attempts: 2,
        });
        assert_eq!(
            first,
            AfterConnectionLoss::Reconnect {
                attempt: 3,
                after: Duration::from_secs(12),
            }
        );

        let reset = after_connection_loss(ConnectionLoss {
            exit_code: Some(SSH_CONNECTION_FAILURE),
            connected_for: Some(RECONNECT_RESET_AFTER),
            machine_tied: true,
            closed_by_user: false,
            attempts: 4,
        });
        assert_eq!(
            reset,
            AfterConnectionLoss::Reconnect {
                attempt: 1,
                after: Duration::from_secs(3),
            }
        );

        assert_eq!(
            after_connection_loss(ConnectionLoss {
                exit_code: Some(0),
                connected_for: Some(Duration::from_secs(20)),
                machine_tied: true,
                closed_by_user: false,
                attempts: 0,
            }),
            AfterConnectionLoss::Stay
        );
        assert_eq!(
            after_connection_loss(ConnectionLoss {
                exit_code: Some(SSH_CONNECTION_FAILURE),
                connected_for: None,
                machine_tied: false,
                closed_by_user: false,
                attempts: 0,
            }),
            AfterConnectionLoss::Stay
        );
    }
}
