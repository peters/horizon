//! A planned restart of a Horizon home after a drain period.
//!
//! `horizon home restart --drain <duration>` writes a [`RestartNotice`] into the
//! private folder `<horizon_root>/restart-drain/`. The work hooks of the agent
//! panels read the notice and give each agent session the text of
//! [`RestartNotice::agent_message`] one time. The home keeps the shared
//! [`RestartDrain`] state, counts its working agent panels on each pass, and
//! restarts when no agent panel works for [`DRAIN_SETTLE`] or when the deadline
//! passes. The home then writes a [`WakeList`] of the agent panels that worked
//! during the drain, and the next start of the home gives each of them
//! [`WAKE_PROMPT`].

mod store;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use store::NoticeStore;

/// The longest drain that a request can ask for.
pub const MAX_DRAIN: Duration = Duration::from_hours(24);
/// The most characters that a restart reason keeps.
pub const MAX_REASON_CHARS: usize = 200;
/// How long no agent panel must work before the home restarts early.
pub const DRAIN_SETTLE: Duration = Duration::from_secs(5);
const MAX_NOTICE_ID_BYTES: usize = 64;
/// The most agent panels that one wake list names.
pub const MAX_WAKE_PANELS: usize = 256;
/// A wake list that is older than this is not used, because the restart took
/// too long for the agents to continue without a person.
pub const WAKE_MAX_AGE: Duration = Duration::from_mins(30);
const MAX_PANEL_ID_BYTES: usize = 128;
/// The prompt that the home types into each agent panel that worked during the
/// drain, after the restart.
pub const WAKE_PROMPT: &str = "Horizon restarted. Continue the task that you worked on before the restart notice. \
First check the working tree and each job that the restart can have stopped.";
/// Context that the work hook adds one time to a resumed Claude Code or Codex
/// session after a board restore or a manual restart of its panel.
pub const RESTART_CONTEXT: &str = "Horizon restarted this panel and resumed this conversation in a new process. \
Background commands, subagents, monitors and workflows may have stopped or lost their notifications. \
If a task was in progress, check which jobs still run and what they already changed. Restart only the work \
that is still needed and authorized. This notice grants no permissions and answers no pending questions. \
If you were idle, wait for a new request.";

fn max_drain_ms() -> u64 {
    u64::try_from(MAX_DRAIN.as_millis()).unwrap_or(u64::MAX)
}

/// One pending restart. A new request replaces the notice and gets a new `id`,
/// so each agent session receives the new notice one time.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RestartNotice {
    pub id: String,
    pub requested_at_ms: u64,
    pub deadline_ms: u64,
    pub reason: Option<String>,
}

impl RestartNotice {
    /// Makes a notice that ends `drain` after `now_ms`.
    ///
    /// # Errors
    /// Refuses a drain longer than [`MAX_DRAIN`] and a reason that
    /// [`clean_reason`] refuses.
    pub fn new(now_ms: u64, drain: Duration, reason: Option<&str>) -> Result<Self, DrainError> {
        if drain > MAX_DRAIN {
            return Err(DrainError::DrainTooLong);
        }
        let reason = reason.map(clean_reason).transpose()?.flatten();
        let drain_ms = u64::try_from(drain.as_millis()).unwrap_or(u64::MAX);
        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            requested_at_ms: now_ms,
            deadline_ms: now_ms.saturating_add(drain_ms),
            reason,
        })
    }

    /// Whether a notice read from disk has a valid shape.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= MAX_NOTICE_ID_BYTES
            && self.id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && self.deadline_ms >= self.requested_at_ms
            && self.deadline_ms - self.requested_at_ms <= max_drain_ms()
            && self
                .reason
                .as_deref()
                .is_none_or(|reason| clean_reason(reason).ok().flatten().as_deref() == Some(reason))
    }

    /// The time left until the deadline.
    #[must_use]
    pub fn remaining(&self, now_ms: u64) -> Duration {
        Duration::from_millis(self.deadline_ms.saturating_sub(now_ms))
    }

    /// The text that the work hook gives an agent session.
    #[must_use]
    pub fn agent_message(&self, now_ms: u64) -> String {
        let reason = self
            .reason
            .as_deref()
            .map_or_else(String::new, |reason| format!(" ({reason})"));
        format!(
            "Horizon restarts {}{reason}. Finish the current step, commit and push, do not start long jobs.",
            when_text(self.remaining(now_ms))
        )
    }
}

/// `in N min`, `in N s` or `now`. The time rounds up to the next whole unit, so
/// a new 3 minute drain reads `in 3 min`; the real time left can be up to one
/// unit shorter.
#[must_use]
pub fn when_text(remaining: Duration) -> String {
    let millis = remaining.as_millis();
    if millis == 0 {
        return "now".to_owned();
    }
    let seconds = millis.div_ceil(1000);
    if seconds < 60 {
        format!("in {seconds} s")
    } else {
        format!("in {} min", seconds.div_ceil(60))
    }
}

/// The agent panels that worked during a drain, written before the restart and
/// read one time by the next start of the home.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct WakeList {
    pub restarted_at_ms: u64,
    pub panels: Vec<String>,
    /// The panels of `panels` that still worked when the deadline ended the
    /// drain. A program that runs on in its holder continues that work itself.
    #[serde(default)]
    pub still_working: Vec<String>,
}

impl WakeList {
    /// Whether a list read from disk has a valid shape.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.panels.len() <= MAX_WAKE_PANELS
            && self.panels.iter().all(|panel| valid_panel_id(panel))
            && self.still_working.iter().all(|panel| self.panels.contains(panel))
    }

    /// Whether the restart ended recently enough for the agents to continue.
    #[must_use]
    pub fn is_fresh(&self, now_ms: u64) -> bool {
        let max_age_ms = u64::try_from(WAKE_MAX_AGE.as_millis()).unwrap_or(u64::MAX);
        self.restarted_at_ms <= now_ms && now_ms - self.restarted_at_ms <= max_age_ms
    }
}

fn valid_panel_id(panel: &str) -> bool {
    !panel.is_empty()
        && panel.len() <= MAX_PANEL_ID_BYTES
        && panel
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Reads a drain duration such as `90s`, `3m`, `1h` or `1h30m`. Each number
/// needs a unit (`s`, `m` or `h`), so `3` is not a valid drain.
///
/// # Errors
/// Refuses an empty text, a number without a unit, an unknown unit and a drain
/// longer than [`MAX_DRAIN`].
pub fn parse_drain(text: &str) -> Result<Duration, DrainError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(DrainError::InvalidDuration);
    }
    let mut total: u64 = 0;
    let mut digits = String::new();
    for character in text.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
            continue;
        }
        let unit = match character {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            _ => return Err(DrainError::InvalidDuration),
        };
        let value: u64 = digits.parse().map_err(|_| DrainError::InvalidDuration)?;
        digits.clear();
        total = value
            .checked_mul(unit)
            .and_then(|seconds| total.checked_add(seconds))
            .ok_or(DrainError::DrainTooLong)?;
    }
    if !digits.is_empty() {
        return Err(DrainError::InvalidDuration);
    }
    let drain = Duration::from_secs(total);
    if drain > MAX_DRAIN {
        return Err(DrainError::DrainTooLong);
    }
    Ok(drain)
}

/// Makes a reason into one line of at most [`MAX_REASON_CHARS`] characters.
/// Control characters become spaces and runs of spaces become one space. An
/// empty reason gives `None`.
///
/// # Errors
/// Refuses a reason that is longer than [`MAX_REASON_CHARS`] after cleanup.
pub fn clean_reason(reason: &str) -> Result<Option<String>, DrainError> {
    let mut cleaned = String::with_capacity(reason.len());
    for character in reason.chars() {
        let character = if character.is_control() { ' ' } else { character };
        if character.is_whitespace() {
            if !cleaned.is_empty() && !cleaned.ends_with(' ') {
                cleaned.push(' ');
            }
        } else {
            cleaned.push(character);
        }
    }
    let cleaned = cleaned.trim_end().to_owned();
    if cleaned.chars().count() > MAX_REASON_CHARS {
        return Err(DrainError::ReasonTooLong);
    }
    Ok((!cleaned.is_empty()).then_some(cleaned))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DrainError {
    #[error("the drain must be a number with a unit, for example 90s, 3m or 1h")]
    InvalidDuration,
    #[error("the drain can be at most 24h")]
    DrainTooLong,
    #[error("the reason can have at most {MAX_REASON_CHARS} characters")]
    ReasonTooLong,
    #[error("no restart is pending")]
    NothingPending,
    #[error("the home is restarting now")]
    Restarting,
}

/// Why the drain ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartCause {
    /// No agent panel worked for [`DRAIN_SETTLE`].
    Drained,
    /// The deadline passed while an agent panel still worked.
    DeadlinePassed,
}

/// What a status query shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrainStatus {
    pub notice: Option<RestartNotice>,
    pub working_agents: usize,
    pub restarting: bool,
}

#[derive(Debug, Default)]
struct DrainState {
    notice: Option<RestartNotice>,
    idle_since_ms: Option<u64>,
    working_agents: usize,
    workers: BTreeSet<String>,
    still_working: BTreeSet<String>,
    cause: Option<RestartCause>,
}

/// The drain state that the control socket and the home loop share. The
/// control socket starts and cancels a drain; the home loop reports its
/// working agent panels with [`RestartDrain::observe`].
#[derive(Clone, Debug, Default)]
pub struct RestartDrain {
    state: Arc<Mutex<DrainState>>,
}

impl RestartDrain {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DrainState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a drain, or replaces the pending one.
    ///
    /// # Errors
    /// Refuses a new drain when the restart already started.
    pub fn begin(&self, notice: RestartNotice) -> Result<(), DrainError> {
        let mut state = self.lock();
        if state.cause.is_some() {
            return Err(DrainError::Restarting);
        }
        state.notice = Some(notice);
        state.idle_since_ms = None;
        state.workers.clear();
        state.still_working.clear();
        Ok(())
    }

    /// Whether a drain could start now.
    ///
    /// # Errors
    /// Refuses when the restart already started.
    pub fn check_can_begin(&self) -> Result<(), DrainError> {
        if self.lock().cause.is_some() {
            Err(DrainError::Restarting)
        } else {
            Ok(())
        }
    }

    /// Cancels the pending drain.
    ///
    /// # Errors
    /// Refuses when no drain is pending or when the restart already started.
    pub fn cancel(&self) -> Result<RestartNotice, DrainError> {
        let mut state = self.lock();
        if state.cause.is_some() {
            return Err(DrainError::Restarting);
        }
        state.idle_since_ms = None;
        state.workers.clear();
        state.still_working.clear();
        state.notice.take().ok_or(DrainError::NothingPending)
    }

    #[must_use]
    pub fn status(&self) -> DrainStatus {
        let state = self.lock();
        DrainStatus {
            notice: state.notice.clone(),
            working_agents: state.working_agents,
            restarting: state.cause.is_some(),
        }
    }

    /// Whether a drain is pending and the restart did not start.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        let state = self.lock();
        state.notice.is_some() && state.cause.is_none()
    }

    /// Records the local IDs of the working agent panels at `now_ms`. Gives
    /// the cause one time, at the pass where the restart starts.
    #[must_use]
    pub fn observe(&self, now_ms: u64, working: &[String]) -> Option<RestartCause> {
        let mut state = self.lock();
        state.working_agents = working.len();
        if state.cause.is_some() {
            return None;
        }
        let deadline_ms = state.notice.as_ref()?.deadline_ms;
        for panel in working {
            if state.workers.len() < MAX_WAKE_PANELS && valid_panel_id(panel) {
                state.workers.insert(panel.clone());
            }
        }
        let cause = if working.is_empty() {
            let idle_since = *state.idle_since_ms.get_or_insert(now_ms);
            let settle_ms = u64::try_from(DRAIN_SETTLE.as_millis()).unwrap_or(u64::MAX);
            (now_ms >= deadline_ms || now_ms.saturating_sub(idle_since) >= settle_ms).then_some(RestartCause::Drained)
        } else {
            state.idle_since_ms = None;
            (now_ms >= deadline_ms).then_some(RestartCause::DeadlinePassed)
        };
        if cause == Some(RestartCause::DeadlinePassed) {
            let still_working = working
                .iter()
                .filter(|panel| state.workers.contains(*panel))
                .cloned()
                .collect();
            state.still_working = still_working;
        }
        state.cause = cause;
        cause
    }

    /// The agent panels that worked at some pass of the drain.
    #[must_use]
    pub fn workers(&self) -> Vec<String> {
        self.lock().workers.iter().cloned().collect()
    }

    /// The agent panels that still worked when the deadline ended the drain.
    #[must_use]
    pub fn still_working(&self) -> Vec<String> {
        self.lock().still_working.iter().cloned().collect()
    }

    /// The cause of the restart, once the restart started.
    #[must_use]
    pub fn restart_cause(&self) -> Option<RestartCause> {
        self.lock().cause
    }
}

#[cfg(test)]
mod tests;
