//! The rule for a model change that waits until the agent is done (`SYNC-194`).
//!
//! The rule is pure: the owner of the panel says what the agent does and how a try ended, and gets back when to start.

use std::time::{Duration, Instant};

use super::model_picker::ModelSwitchRefusal;

/// How long an agent must be idle before the change starts. An agent shows its empty input line for a moment between
/// two tool calls, and that moment is not the end of its work.
pub const MODEL_WAIT_QUIET_TIME: Duration = Duration::from_secs(2);

/// The time between two tries at an idle agent. The usual reason of a refused try is a text that a person writes at the
/// home, and that takes seconds, not milliseconds.
pub const MODEL_WAIT_RETRY_TIME: Duration = Duration::from_secs(10);

/// The number of tries at an agent that is done before the change fails. With [`MODEL_WAIT_RETRY_TIME`] a person has
/// about five minutes to send or clear a text. A change must not come into effect a long time after the person
/// forgot it.
pub const MODEL_WAIT_MAX_TRIES: u32 = 30;

/// How long a completed change stays visible at least, so that each connected device shows the end of it.
pub const MODEL_WAIT_DONE_TIME: Duration = Duration::from_secs(10);

/// What the agent of a panel does, as far as a waiting change must know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentTurn {
    /// The agent works, a card or a menu is open, or input is on its way to it.
    Open,
    /// The agent waits for a new request.
    Idle,
    /// The program of the agent ended.
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ModelWaitPhase {
    Waiting,
    /// The agent got a key of the command.
    Changing,
    /// The agent confirmed the change.
    Done,
    /// The change is not tried again.
    Failed(String),
    /// A person chose to keep the model in use.
    Kept,
}

/// How one try of a waiting change ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSwitchEnd {
    Delivered,
    Refused {
        /// The state of the agent that stopped the try, when a state stopped it.
        reason: Option<ModelSwitchRefusal>,
        /// Whether a key of the command went to the agent.
        typed: bool,
        detail: String,
    },
}

/// One model change of one agent, from the choice of the person to its end.
#[derive(Clone, Debug)]
pub struct WaitingModelChange {
    change_id: u64,
    model_id: String,
    effort: String,
    phase: ModelWaitPhase,
    idle_since: Option<Instant>,
    next_try: Option<Instant>,
    tries: u32,
    /// Whether a try runs. Before its first key the change still waits.
    is_trying: bool,
    done_at: Option<Instant>,
    worked_after_done: bool,
}

impl WaitingModelChange {
    #[must_use]
    pub fn new(change_id: u64, model_id: &str, effort: &str) -> Self {
        Self {
            change_id,
            model_id: model_id.to_owned(),
            effort: effort.to_owned(),
            phase: ModelWaitPhase::Waiting,
            idle_since: None,
            next_try: None,
            tries: 0,
            is_trying: false,
            done_at: None,
            worked_after_done: false,
        }
    }

    #[must_use]
    pub const fn change_id(&self) -> u64 {
        self.change_id
    }

    #[must_use]
    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    #[must_use]
    pub fn effort(&self) -> &str {
        &self.effort
    }

    #[must_use]
    pub const fn phase(&self) -> &ModelWaitPhase {
        &self.phase
    }

    #[must_use]
    pub const fn is_waiting(&self) -> bool {
        matches!(self.phase, ModelWaitPhase::Waiting)
    }

    /// Take in what the agent does at `now`. Returns whether a try can start.
    pub fn is_due(&mut self, turn: AgentTurn, now: Instant) -> bool {
        if !self.is_waiting() {
            return false;
        }
        match turn {
            AgentTurn::Ended => {
                self.fail(ModelSwitchRefusal::AgentExited.message());
                false
            }
            AgentTurn::Open => {
                self.idle_since = None;
                self.next_try = None;
                false
            }
            AgentTurn::Idle => {
                let idle_since = *self.idle_since.get_or_insert(now);
                !self.is_trying
                    && now.saturating_duration_since(idle_since) >= MODEL_WAIT_QUIET_TIME
                    && self.next_try.is_none_or(|at| now >= at)
            }
        }
    }

    /// A try runs from now on. It still types nothing.
    pub fn start(&mut self) {
        self.is_trying = true;
    }

    #[must_use]
    pub const fn is_trying(&self) -> bool {
        self.is_trying
    }

    /// The agent got a key of the try, so the change cannot be taken back any more.
    pub fn mark_typed(&mut self) {
        if self.is_trying {
            self.phase = ModelWaitPhase::Changing;
        }
    }

    /// Take back a try that typed nothing. The change waits again.
    pub fn withdraw_try(&mut self) {
        self.is_trying = false;
        self.idle_since = None;
    }

    /// Take in the end of a try. A try that found an agent at work typed nothing and does not count: the change waits
    /// for that agent as long as it works. Each other refused try counts, so that it has an end.
    pub fn end_try(&mut self, end: ModelSwitchEnd, now: Instant) {
        self.is_trying = false;
        let (reason, typed, detail) = match end {
            ModelSwitchEnd::Delivered => {
                self.phase = ModelWaitPhase::Done;
                self.done_at = Some(now);
                return;
            }
            ModelSwitchEnd::Refused { reason, typed, detail } => (reason, typed, detail),
        };
        if typed || !reason.is_some_and(ModelSwitchRefusal::is_agent_not_done) {
            self.tries += 1;
        }
        let can_change = match reason {
            Some(ModelSwitchRefusal::AgentExited) => false,
            Some(reason) => reason.is_state_bound(),
            // The agent got the command and refused it or did not answer: the same command again gives the same.
            None => !typed,
        };
        if !can_change || self.tries >= MODEL_WAIT_MAX_TRIES {
            self.fail(&detail);
            return;
        }
        self.phase = ModelWaitPhase::Waiting;
        self.idle_since = None;
        self.next_try = Some(now + MODEL_WAIT_RETRY_TIME);
    }

    pub fn fail(&mut self, detail: &str) {
        self.is_trying = false;
        self.phase = ModelWaitPhase::Failed(detail.to_owned());
    }

    pub fn keep_current(&mut self) {
        self.is_trying = false;
        self.phase = ModelWaitPhase::Kept;
    }

    /// How long a completed change must still be visible; `None` for any other change and after that time.
    #[must_use]
    pub fn done_time_left(&self, now: Instant) -> Option<Duration> {
        let until = self.done_at? + MODEL_WAIT_DONE_TIME;
        until.checked_duration_since(now).filter(|left| !left.is_zero())
    }

    /// Whether a completed change says nothing more: each device had the time to show it, and the agent names the new
    /// model itself or worked for a full turn with it. The home can miss a short turn, and an agent can give its model
    /// another name, so either one is enough. After a short turn the home can still know the earlier model only.
    pub fn is_used(&mut self, turn: AgentTurn, names_new_model: bool, now: Instant) -> bool {
        if self.phase != ModelWaitPhase::Done {
            return false;
        }
        self.worked_after_done |= turn == AgentTurn::Open;
        self.done_time_left(now).is_none() && (names_new_model || (self.worked_after_done && turn == AgentTurn::Idle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(reason: Option<ModelSwitchRefusal>, typed: bool) -> ModelSwitchEnd {
        ModelSwitchEnd::Refused {
            reason,
            typed,
            detail: "the reason".into(),
        }
    }

    fn change() -> WaitingModelChange {
        WaitingModelChange::new(7, "sonnet", "high")
    }

    fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    #[test]
    fn model_wait_starts_after_the_agent_is_idle_without_a_break() {
        let t0 = Instant::now();
        let mut change = change();
        assert!(!change.is_due(AgentTurn::Open, t0));
        assert!(!change.is_due(AgentTurn::Idle, t0 + seconds(1)));
        // A pause between two tool calls is not the end of the work.
        assert!(!change.is_due(AgentTurn::Open, t0 + seconds(2)));
        assert!(!change.is_due(AgentTurn::Idle, t0 + seconds(3)));
        assert!(!change.is_due(AgentTurn::Idle, t0 + Duration::from_millis(4_900)));
        assert_eq!(MODEL_WAIT_QUIET_TIME, seconds(2));
        assert!(change.is_due(AgentTurn::Idle, t0 + seconds(5)));
    }

    #[test]
    fn model_wait_tries_again_with_a_limit() {
        let mut now = Instant::now();
        let mut change = change();
        assert!(!change.is_due(AgentTurn::Idle, now));
        now += MODEL_WAIT_QUIET_TIME;
        for tried in 1..=MODEL_WAIT_MAX_TRIES {
            assert!(change.is_due(AgentTurn::Idle, now), "try {tried}");
            change.start();
            assert!(!change.is_due(AgentTurn::Idle, now), "one try at a time");
            change.end_try(refused(Some(ModelSwitchRefusal::TerminalInputNotEmpty), false), now);
            assert!(!change.is_due(AgentTurn::Idle, now));
            if tried < MODEL_WAIT_MAX_TRIES {
                now += MODEL_WAIT_RETRY_TIME;
            }
        }
        assert_eq!(*change.phase(), ModelWaitPhase::Failed("the reason".into()));
        assert!(!change.is_due(AgentTurn::Idle, now + seconds(3600)));
    }

    #[test]
    fn model_wait_counts_the_tries_also_when_the_agent_works_between_them() {
        let mut now = Instant::now();
        let mut change = change();
        for _ in 0..MODEL_WAIT_MAX_TRIES {
            assert!(!change.is_due(AgentTurn::Open, now));
            assert!(!change.is_due(AgentTurn::Idle, now));
            now += MODEL_WAIT_QUIET_TIME;
            assert!(
                change.is_due(AgentTurn::Idle, now),
                "the work of the agent ends the pause"
            );
            change.start();
            change.end_try(refused(Some(ModelSwitchRefusal::TerminalInputNotEmpty), false), now);
        }
        assert!(matches!(change.phase(), ModelWaitPhase::Failed(_)));
    }

    #[test]
    fn model_wait_has_no_limit_while_the_agent_is_not_done() {
        let mut now = Instant::now();
        let mut change = change();
        for reason in [ModelSwitchRefusal::AgentBusy, ModelSwitchRefusal::QuestionOpen] {
            for _ in 0..=MODEL_WAIT_MAX_TRIES {
                assert!(!change.is_due(AgentTurn::Idle, now), "the pause between two tries");
                now += MODEL_WAIT_RETRY_TIME;
                assert!(change.is_due(AgentTurn::Idle, now));
                change.start();
                change.end_try(refused(Some(reason), false), now);
            }
        }
        assert!(change.is_waiting());
    }

    #[test]
    fn model_wait_can_be_taken_back_until_the_first_key() {
        let now = Instant::now();
        let mut change = change();
        change.mark_typed();
        assert!(change.is_waiting(), "no try runs");
        change.start();
        assert!(change.is_waiting() && change.is_trying());
        change.withdraw_try();
        assert!(change.is_waiting() && !change.is_trying());
        assert!(!change.is_due(AgentTurn::Idle, now), "the quiet time starts again");
        assert!(change.is_due(AgentTurn::Idle, now + MODEL_WAIT_QUIET_TIME));

        change.start();
        change.mark_typed();
        assert_eq!(*change.phase(), ModelWaitPhase::Changing);
    }

    #[test]
    fn model_wait_ends_when_another_try_cannot_help() {
        let now = Instant::now();
        for (reason, typed, is_tried_again) in [
            (Some(ModelSwitchRefusal::AgentBusy), true, true),
            (Some(ModelSwitchRefusal::QuestionOpen), false, true),
            (None, false, true),
            (None, true, false),
            (Some(ModelSwitchRefusal::AgentExited), false, false),
            (Some(ModelSwitchRefusal::UnknownModel), false, false),
        ] {
            let mut change = change();
            change.start();
            change.end_try(refused(reason, typed), now);
            assert_eq!(change.is_waiting(), is_tried_again, "{reason:?}, typed: {typed}");
        }
    }

    #[test]
    fn model_wait_fails_when_the_program_of_the_agent_ends() {
        let mut change = change();
        assert!(!change.is_due(AgentTurn::Ended, Instant::now()));
        assert_eq!(
            *change.phase(),
            ModelWaitPhase::Failed(ModelSwitchRefusal::AgentExited.message().into())
        );
    }

    #[test]
    fn model_wait_is_used_after_one_full_turn_with_the_new_model() {
        let now = Instant::now();
        let mut change = change();
        assert!(!change.is_used(AgentTurn::Open, true, now), "a change that waits");
        assert!(!change.is_used(AgentTurn::Idle, true, now));
        change.start();
        change.end_try(ModelSwitchEnd::Delivered, now);
        assert!(
            !change.is_used(AgentTurn::Idle, false, now + seconds(60)),
            "no turn yet"
        );
        assert!(!change.is_used(AgentTurn::Open, false, now));
        assert!(
            !change.is_used(AgentTurn::Idle, false, now + seconds(4)),
            "after a short turn the agent still names the earlier model"
        );
        assert!(!change.is_used(AgentTurn::Open, false, now + MODEL_WAIT_DONE_TIME));
        assert!(change.is_used(AgentTurn::Idle, false, now + MODEL_WAIT_DONE_TIME));
    }

    #[test]
    fn model_wait_is_used_when_the_agent_names_the_new_model() {
        let now = Instant::now();
        let mut change = change();
        assert_eq!(change.done_time_left(now), None, "a change that waits");
        change.start();
        change.end_try(ModelSwitchEnd::Delivered, now);
        assert!(
            !change.is_used(AgentTurn::Idle, true, now + seconds(9)),
            "each device shows the end"
        );
        assert_eq!(change.done_time_left(now + seconds(9)), Some(seconds(1)));
        assert!(change.is_used(AgentTurn::Idle, true, now + MODEL_WAIT_DONE_TIME));
        assert_eq!(change.done_time_left(now + MODEL_WAIT_DONE_TIME), None);
    }
}
