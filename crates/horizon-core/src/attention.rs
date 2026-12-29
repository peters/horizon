//! Which agent panel needs the person, which one finished while the person was
//! elsewhere, and which one works.
//!
//! One panel has one state. An agent panel whose launch registered a work ledger
//! takes its state from that ledger once the first event of its launch arrives.
//! An agent panel whose terminal title reports turn states uses [`TitleClaim`]
//! when no hook ledger answers for it. Until either source answers, and for
//! every other agent kind, the working indicator of the terminal screen decides,
//! and a turn that ends while the panel did not have the focus is unread.

mod early_stop;
mod marks;
mod open_prompt;
mod outcome;
mod title_source;

use std::collections::BTreeMap;

use horizon_conversation::{InterruptMarker, InterruptMarkerKind, PermissionPromptForm};

use self::early_stop::EarlyStop;
use self::open_prompt::OpenPrompt;
pub use self::open_prompt::ScreenEvidence;
use self::outcome::{LedgerOutcome, ledger_outcome};
pub(crate) use self::title_source::TitleAnswer;
pub use self::title_source::TitlePermission;
use self::title_source::TitleSource;
use crate::agent_work::{BlockedCause, BlockedKind, PanelMark, TitleClaim, TitleState, TurnLedger, TurnState};
use crate::{PanelAgentState, PanelId};

/// Which open prompt screen the conversation reader must positively observe
/// before terminal-state reconciliation may clear a hooked [`TurnState::Blocked`]
/// wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObservedBlockerScreen {
    Question,
    Permission,
    /// A prompt that the person answers in the terminal, with or without options that the reader knows.
    AnyPermission,
}

/// Maps a recorded [`BlockedKind`] to the screen state the conversation reader
/// must positively observe before the fallback may clear [`TurnState::Blocked`].
///
/// Explicit match with no wildcard arm so any future [`BlockedKind`] fails to
/// compile until its screen-recognition rule is decided. Any kind without a
/// positive screen parser (such as [`BlockedKind::Elicitation`]) returns `None`
/// and is never cleared by the fallback.
const fn clearable_blocker_screen(kind: BlockedKind) -> Option<ObservedBlockerScreen> {
    match kind {
        BlockedKind::PermissionRequest => Some(ObservedBlockerScreen::Permission),
        BlockedKind::QuestionTool => Some(ObservedBlockerScreen::Question),
        BlockedKind::TerminalPrompt => Some(ObservedBlockerScreen::AnyPermission),
        BlockedKind::Elicitation => None,
    }
}

/// Narrow terminal-derived observation passed into
/// [`AttentionBoard::reconcile_terminal_state`] to clear a stale hooked
/// `Working` or `Blocked` state when the agent was interrupted without
/// emitting a closing lifecycle hook.
///
/// Trust boundary: terminal text and terminal titles are untrusted,
/// agent-controlled output. Reconciliation never clears by a timer, never
/// touches acknowledgement state (`seen_at_millis` or `marked_unread`), and
/// never overwrites ledger fields. Before clearing, it requires one fresh
/// ledger read taken strictly after the screen settled at `WaitingForInput` so
/// it does not act inside the window in which an unread hook can exist. It
/// clears `Blocked` only when the recorded [`BlockedKind`] is positively
/// recognised by the conversation reader, that exact open screen
/// (`QuestionOpen` or `PermissionOpen`) was observed after the blocking hook,
/// the screen has now settled back at `WaitingForInput` with no working
/// indicator, and the terminal title carries no working spinner. It clears
/// `Working` only when the screen has settled at `WaitingForInput` with no
/// working indicator, the terminal title carries no working spinner, and one
/// of two signs is there: the conversation reader positively observed a
/// trailing structural [`InterruptMarker`] for this turn (strictly after the
/// last hook of the ledger), or a lone `Esc` that Horizon sent made the title
/// of Claude Code leave its spinner in a turn that has only its prompt (see
/// [`AttentionBoard::observe_claude_title`]). Without either sign it keeps
/// `Working`, so streamed prose with the prompt visible never clears
/// prematurely. Any ledger state that advances after reconciliation clears the
/// overlay and is shown exactly as if reconciliation had not happened, and a
/// live spinner shows `Working` again. It preserves `background_tasks`, never
/// raises attention, never escalates `Working` to `NeedsYou`, never mutates
/// the on-disk `WorkStore` ledger, and never clears `Finished` (`Done`),
/// `Background`, or `Failed` states. [`AttentionBoard::observe_open_prompt`]
/// uses the same observation to show `Working` after an approval, and it lifts
/// the reconciliation of a permission whose menu shows again.
/// [`AttentionBoard::screen_over_open_prompt`] keeps a view that covers the
/// menu, and a menu that is only in the scrollback, away from this
/// reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalStateObservation {
    /// State derived by the conversation reader from a parsed
    /// `ConversationDocument`.
    pub panel_state: PanelAgentState,
    /// Whether the conversation reader has settled on the latest terminal
    /// generation (no rebuild in flight).
    pub settled: bool,
    /// Whether the terminal's bottom rows still show an active working
    /// indicator (`AgentStatus::Working`).
    pub terminal_working: bool,
    /// Whether the panel's terminal title currently carries a working spinner
    /// (classified via [`crate::agent_work::title_shows_working_spinner`]).
    pub title_working: bool,
    /// Positively observed trailing structural user-interrupt marker on the
    /// terminal screen, if any. `None` cannot clear `Working`.
    pub interrupt_marker: Option<InterruptMarker>,
}

/// The state of one agent panel, ordered by the weight that a workspace row
/// compares its panels by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Attention {
    /// Nothing runs and the person saw the end of the last turn.
    #[default]
    Idle,
    /// A turn is open.
    Working,
    /// The turn ended and the agent still has work in the background.
    Background,
    /// The turn ended and the person has not looked at the panel since.
    Done,
    /// The agent waits for an answer, or its turn failed.
    NeedsYou,
}

impl Attention {
    /// The weight of a state. A workspace row shows the heaviest state of its
    /// panels, so background work weighs as much as an open turn.
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Working | Self::Background => 1,
            Self::Done => 2,
            Self::NeedsYou => 3,
        }
    }

    /// The short label of a panel row; an idle panel shows nothing.
    #[must_use]
    pub const fn word(self) -> Option<&'static str> {
        match self {
            Self::Idle => None,
            Self::Working => Some("Working"),
            Self::Background => Some("Background"),
            Self::Done => Some("Done"),
            Self::NeedsYou => Some("Needs you"),
        }
    }

    /// The lower-case state word shown on a workspace row's status line.
    #[must_use]
    pub const fn workspace_word(self) -> Option<&'static str> {
        match self {
            Self::Idle => None,
            Self::Working => Some("working"),
            Self::Background => Some("background"),
            Self::Done => Some("done"),
            Self::NeedsYou => Some("needs you"),
        }
    }

    /// What a screen reader says for the state.
    #[must_use]
    pub const fn spoken(self) -> Option<&'static str> {
        match self {
            Self::Background => Some("Works in the background"),
            state => state.word(),
        }
    }

    /// The hover sentence of a panel row.
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::Idle => "Nothing waits for you here",
            Self::Working => "The agent is working",
            Self::Background => "The turn ended and the agent still works in the background",
            Self::Done => "The agent finished while you looked elsewhere",
            Self::NeedsYou => "The agent asked something or its turn failed",
        }
    }

    /// Whether a workspace row shows a badge for this state.
    #[must_use]
    pub const fn shows_badge(self) -> bool {
        !matches!(self, Self::Idle)
    }

    /// Whether the state asks the person to go to the panel.
    #[must_use]
    pub const fn waits(self) -> bool {
        matches!(self, Self::NeedsYou | Self::Done)
    }

    /// The heaviest state of `states`, or [`Self::Idle`] when none is higher.
    #[must_use]
    pub fn heaviest(states: impl IntoIterator<Item = Self>) -> Self {
        states.into_iter().fold(Self::Idle, |heaviest, state| {
            if state.rank() > heaviest.rank() {
                state
            } else {
                heaviest
            }
        })
    }
}

/// How many agent panels of a workspace wait for the person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Waiting {
    /// Panels that ask a question or failed a turn.
    pub needs_you: usize,
    /// Panels that finished while the person looked elsewhere.
    pub done: usize,
}

impl Waiting {
    /// Counts the waiting states in `states`.
    #[must_use]
    pub fn from_states(states: impl IntoIterator<Item = Attention>) -> Self {
        let mut waiting = Self::default();
        for state in states {
            match state {
                Attention::NeedsYou => waiting.needs_you += 1,
                Attention::Done => waiting.done += 1,
                Attention::Idle | Attention::Working | Attention::Background => {}
            }
        }
        waiting
    }

    /// Summary text of waiting panels, or `None` when none wait.
    #[must_use]
    pub fn line(self) -> Option<String> {
        let mut parts = Vec::new();
        if self.needs_you > 0 {
            parts.push(format!(
                "{} {}",
                self.needs_you,
                if self.needs_you == 1 { "needs you" } else { "need you" }
            ));
        }
        if self.done > 0 {
            parts.push(format!("{} done", self.done));
        }
        (!parts.is_empty()).then(|| parts.join(" \u{00B7} "))
    }
}

/// The panels of one board and the attention state of each agent panel.
#[derive(Clone, Debug, Default)]
pub struct AttentionBoard {
    panels: BTreeMap<String, Panel>,
    /// Marks of an earlier run that wait for the first ledger read.
    restored_marks: BTreeMap<String, PanelMark>,
    next_ledger_read_seq: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum IdleConfirm {
    #[default]
    None,
    /// Saw the screen settle at idle after observing the active screen; waiting
    /// for one fresh ledger read taken strictly after this observation. `None`
    /// means no read has been started yet; `Some(seq)` is the sequence number
    /// of the read started after this observation.
    AwaitingFreshRead(Option<u64>),
    /// A fresh ledger read started after the idle screen completed and the
    /// ledger did not advance.
    Confirmed,
}

#[derive(Clone, Debug)]
struct Panel {
    session_id: String,
    prompt_id: Option<String>,
    generation: u64,
    observed_at_millis: i64,
    state_since_millis: i64,
    hooked: bool,
    state: TurnState,
    ended_at_millis: Option<i64>,
    background_tasks: u32,
    blocked_cause: Option<BlockedCause>,
    blocked_kind: Option<BlockedKind>,
    has_parallel_calls_while_blocked: bool,
    open_tool_use_count: usize,
    title: TitleSource,
    working: bool,
    seen_at_millis: i64,
    marked_unread: bool,
    saved_mark: Option<PanelMark>,
    /// Non-destructive overlay set when terminal-state reconciliation clears a
    /// stale hooked `Working` or `Blocked` state after a fresh ledger read.
    /// Never mutates ledger fields or acknowledgement state; any advancing
    /// ledger clears this overlay.
    reconciled_idle_at_millis: Option<i64>,
    idle_confirm: IdleConfirm,
    saw_question_screen: bool,
    saw_permission_screen: bool,
    saw_any_permission_screen: bool,
    last_seen_interrupt_line: Option<u64>,
    turn_baseline_interrupt_line: Option<u64>,
    early_stop: EarlyStop,
    open_prompt: OpenPrompt,
}

impl Panel {
    fn new(now_millis: i64) -> Self {
        Self {
            session_id: String::new(),
            prompt_id: None,
            generation: 0,
            observed_at_millis: i64::MIN,
            state_since_millis: 0,
            hooked: false,
            state: TurnState::Unknown,
            ended_at_millis: None,
            background_tasks: 0,
            blocked_cause: None,
            blocked_kind: None,
            has_parallel_calls_while_blocked: false,
            open_tool_use_count: 0,
            title: TitleSource::default(),
            working: false,
            seen_at_millis: now_millis,
            marked_unread: false,
            saved_mark: None,
            reconciled_idle_at_millis: None,
            idle_confirm: IdleConfirm::None,
            saw_question_screen: false,
            saw_permission_screen: false,
            saw_any_permission_screen: false,
            last_seen_interrupt_line: None,
            turn_baseline_interrupt_line: None,
            early_stop: EarlyStop::default(),
            open_prompt: OpenPrompt::default(),
        }
    }

    fn unseen(&self) -> bool {
        self.marked_unread || self.ended_at_millis.is_some_and(|ended| self.seen_at_millis < ended)
    }

    fn answers(&self) -> bool {
        self.hooked || self.title.claim.answers()
    }

    fn attention(&self) -> Attention {
        if !self.answers() {
            return self.screen_attention();
        }
        if self.settled_at_millis().is_some() {
            return if self.background_tasks > 0 {
                Attention::Background
            } else if self.marked_unread {
                Attention::Done
            } else {
                Attention::Idle
            };
        }
        let mut state = match self.state {
            TurnState::Blocked if self.open_prompt.answered_at_millis().is_some() => Attention::Working,
            // Every other open question stays NeedsYou until the ledger reports
            // that it was answered or interrupted.
            TurnState::Blocked => Attention::NeedsYou,
            TurnState::Failed if self.unseen() => Attention::NeedsYou,
            TurnState::Working => Attention::Working,
            TurnState::Finished | TurnState::Interrupted if self.background_tasks > 0 => Attention::Background,
            TurnState::Finished | TurnState::Interrupted if self.unseen() => Attention::Done,
            _ => Attention::Idle,
        };
        if self.marked_unread && state == Attention::Idle {
            state = Attention::Done;
        }
        state
    }

    fn screen_attention(&self) -> Attention {
        if self.working {
            return Attention::Working;
        }
        if (self.state == TurnState::Finished && self.unseen()) || self.marked_unread {
            return Attention::Done;
        }
        Attention::Idle
    }

    fn clear_terminal_observations(&mut self) {
        self.idle_confirm = IdleConfirm::None;
        self.saw_question_screen = false;
        self.saw_permission_screen = false;
        self.saw_any_permission_screen = false;
    }

    fn reset_turn(&mut self) {
        self.prompt_id = None;
        self.state = TurnState::Unknown;
        self.ended_at_millis = None;
        self.background_tasks = 0;
        self.title.close();
        self.blocked_cause = None;
        self.blocked_kind = None;
        self.has_parallel_calls_while_blocked = false;
        self.open_tool_use_count = 0;
        self.reconciled_idle_at_millis = None;
        self.last_seen_interrupt_line = None;
        self.turn_baseline_interrupt_line = None;
        self.early_stop = EarlyStop::default();
        self.clear_terminal_observations();
    }

    fn apply_outcome(&mut self, outcome: LedgerOutcome) {
        if outcome.state == TurnState::Working && self.reconciled_idle_at_millis.is_none() {
            self.marked_unread = false;
        }
        let bg_changed = matches!(outcome.state, TurnState::Finished | TurnState::Interrupted)
            && (outcome.background_tasks > 0) != (self.background_tasks > 0);
        let changed = outcome.state != self.state
            || outcome.prompt_id != self.prompt_id
            || bg_changed
            || self.state_since_millis <= 0;
        if outcome.state_changed_at_millis > 0 {
            self.state_since_millis = outcome.state_changed_at_millis;
        } else if changed {
            self.state_since_millis = outcome.updated_at_millis;
        }
        if changed || outcome.state_changed_at_millis > 0 {
            self.ended_at_millis = outcome.ended_at_millis;
        } else if outcome.ended_at_millis.is_none() {
            self.ended_at_millis = None;
        }
        self.prompt_id = outcome.prompt_id;
        self.state = outcome.state;
        self.background_tasks = outcome.background_tasks;
        self.blocked_cause = (outcome.state == TurnState::Blocked)
            .then_some(outcome.blocked_cause)
            .flatten();
        self.blocked_kind = (outcome.state == TurnState::Blocked)
            .then_some(outcome.blocked_kind)
            .flatten();
        self.has_parallel_calls_while_blocked =
            outcome.state == TurnState::Blocked && outcome.has_parallel_calls_while_blocked;
        self.open_tool_use_count = outcome.open_tool_use_count;
        let blocked = self.waits_for_permission();
        self.open_prompt
            .note_ledger(outcome.requests, outcome.requested_at_millis, blocked);
    }

    fn matches_terminal_reconcile(&mut self, observation: TerminalStateObservation, now_millis: i64) -> bool {
        match self.state {
            TurnState::Blocked => self.matches_blocked_reconcile(observation),
            TurnState::Working => self.matches_working_reconcile(observation, now_millis),
            TurnState::Unknown | TurnState::Finished | TurnState::Interrupted | TurnState::Failed => {
                self.clear_terminal_observations();
                false
            }
        }
    }

    fn matches_blocked_reconcile(&mut self, observation: TerminalStateObservation) -> bool {
        if self.has_parallel_calls_while_blocked {
            self.idle_confirm = IdleConfirm::None;
            return false;
        }
        let Some(required) = self.blocked_kind.and_then(clearable_blocker_screen) else {
            self.idle_confirm = IdleConfirm::None;
            return false;
        };
        match observation.panel_state {
            PanelAgentState::QuestionOpen(_) => {
                self.saw_question_screen = true;
                self.idle_confirm = IdleConfirm::None;
                false
            }
            PanelAgentState::PermissionOpen(form) => {
                self.saw_any_permission_screen = true;
                self.saw_permission_screen |= matches!(form, PermissionPromptForm::Parsed { .. });
                self.idle_confirm = IdleConfirm::None;
                false
            }
            PanelAgentState::WaitingForInput
                if observation.settled && !observation.terminal_working && !observation.title_working =>
            {
                let saw_matching = match required {
                    ObservedBlockerScreen::Question => self.saw_question_screen,
                    ObservedBlockerScreen::Permission => self.saw_permission_screen,
                    ObservedBlockerScreen::AnyPermission => {
                        self.saw_any_permission_screen || self.fresh_interrupt(observation).is_some()
                    }
                };
                if !saw_matching {
                    self.idle_confirm = IdleConfirm::None;
                }
                saw_matching
            }
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::OverlayOpen
            | PanelAgentState::Starting
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => {
                self.idle_confirm = IdleConfirm::None;
                false
            }
        }
    }

    /// The interrupt marker that the program wrote after the last hook event.
    fn fresh_interrupt(&self, observation: TerminalStateObservation) -> Option<InterruptMarker> {
        observation.interrupt_marker.filter(|marker| {
            self.turn_baseline_interrupt_line
                .is_none_or(|baseline| marker.line_id > baseline)
        })
    }

    fn matches_working_reconcile(&mut self, observation: TerminalStateObservation, now_millis: i64) -> bool {
        let quiet = match observation.panel_state {
            PanelAgentState::WaitingForInput => !observation.terminal_working && !observation.title_working,
            PanelAgentState::Working
            | PanelAgentState::QuestionOpen(_)
            | PanelAgentState::PermissionOpen(_)
            | PanelAgentState::OverlayOpen
            | PanelAgentState::Starting
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => false,
        };
        self.early_stop.note_screen(quiet, now_millis);
        let ended = quiet
            && observation.settled
            && match self.fresh_interrupt(observation).map(|marker| marker.kind) {
                Some(
                    InterruptMarkerKind::PromptInterrupted
                    | InterruptMarkerKind::ToolInterrupted
                    | InterruptMarkerKind::StreamInterrupted
                    | InterruptMarkerKind::QuestionDeclined,
                ) => true,
                None => self.early_stop.ended_turn(self.observed_at_millis, now_millis),
            };
        if !ended {
            self.idle_confirm = IdleConfirm::None;
        }
        ended
    }
}

impl AttentionBoard {
    /// Records one read of the work ledger of `panel`. Answers whether the
    /// state of the panel changed, another request waits for the person, or
    /// the background job count changed while the panel stays in
    /// [`Attention::Background`].
    pub fn observe_ledger(&mut self, panel: &str, ledger: &TurnLedger, now_millis: i64) -> bool {
        let before = (
            self.state(panel),
            self.prompt_number(panel),
            self.background_tasks(panel),
        );
        let restored = self.restored_marks.remove(panel);
        let held = self
            .panels
            .entry(panel.to_owned())
            .or_insert_with(|| Panel::new(now_millis));
        let first = !held.has_read_ledger();
        if !first && ledger.generation < held.generation {
            return false;
        }
        let relaunched = !first && (ledger.session_id != held.session_id || ledger.generation != held.generation);
        if first || relaunched || ledger.updated_at_millis >= held.observed_at_millis {
            let outcome = ledger_outcome(ledger);
            let next_blocked_kind = ledger.blocked_kind();
            let next_blocked_cause = ledger.blocked_cause();
            let next_has_parallel_calls = ledger.has_parallel_calls_while_blocked();
            let next_open_tool_use_count = ledger.open_tool_use_count();
            let ledger_advanced = first
                || relaunched
                || ledger.updated_at_millis > held.observed_at_millis
                || ledger.prompt_id != held.prompt_id
                || outcome.state != held.state
                || next_blocked_kind != held.blocked_kind
                || next_blocked_cause != held.blocked_cause
                || next_has_parallel_calls != held.has_parallel_calls_while_blocked
                || next_open_tool_use_count != held.open_tool_use_count
                || ledger.background_tasks != held.background_tasks;
            if !first && !relaunched && held.reconciled_idle_at_millis.is_some() && !ledger_advanced {
                return false;
            }
            let hooked = ledger.heard_an_event() || ledger.resting().is_some();
            if relaunched || (first && (!held.title.claim.answers() || hooked)) {
                if first {
                    held.saved_mark.clone_from(&restored);
                }
                let mark = restored.or_else(|| relaunched.then(|| held.mark_for_relaunch()));
                held.state_since_millis = ledger.updated_at_millis;
                held.reset_turn();
                held.start_marks(mark, ledger, &outcome);
                held.early_stop.note_ledger(ledger, None, false);
            } else if ledger_advanced {
                let settled = held.settled_while_working();
                held.early_stop.note_ledger(ledger, held.prompt_id.as_deref(), settled);
                held.turn_baseline_interrupt_line = held.last_seen_interrupt_line;
                held.reconciled_idle_at_millis = None;
                held.clear_terminal_observations();
            }
            held.session_id.clone_from(&ledger.session_id);
            held.generation = ledger.generation;
            held.observed_at_millis = ledger.updated_at_millis;
            held.hooked = hooked;
            if held.hooked {
                held.title.close();
                held.apply_outcome(outcome);
            }
        }
        let after = self.state(panel);
        // A second request in one wait, or a changed background job count, is news too.
        after != before.0
            || (after == Attention::NeedsYou && self.prompt_number(panel) != before.1)
            || (after == Attention::Background && self.background_tasks(panel) != before.2)
    }

    /// Records the state that the terminal title of `panel` claims for a launch
    /// started at `launch_millis`. Hook ledgers take precedence over titles.
    pub fn observe_title(&mut self, panel: &str, launch_millis: i64, state: TitleState, now_millis: i64) -> bool {
        if self.panels.get(panel).is_some_and(|held| held.hooked) {
            return false;
        }
        let before = self.state(panel);
        let held = self
            .panels
            .entry(panel.to_owned())
            .or_insert_with(|| Panel::new(now_millis));
        if held.title.launch_millis != Some(launch_millis) {
            held.title.launch_millis = Some(launch_millis);
            held.title.claim = TitleClaim::default();
            // A panel with a ledger keeps its marks until its session changes.
            if held.session_id.is_empty() {
                held.seen_at_millis = now_millis;
                held.marked_unread = false;
            }
            held.state_since_millis = 0;
            held.reset_turn();
        }
        if state != TitleState::NeedsYou {
            held.title.withdraw();
        }
        held.title.claim.hear(state, now_millis);
        held.title.claim.settle(now_millis);
        let outcome = held.title.claim.answers().then(|| held.title.outcome());
        if let Some(outcome) = outcome {
            held.apply_outcome(outcome);
        }
        self.state(panel) != before
    }

    /// Advances an existing plain-title settle window when `panel` temporarily
    /// reports an empty terminal title without changing the claimed title state.
    pub fn settle_title(&mut self, panel: &str, focused: bool, now_millis: i64) -> bool {
        let before = self.state(panel);
        let outcome = self.panels.get_mut(panel).and_then(|held| {
            held.title.withdraw();
            if held.hooked || !held.title.claim.settle(now_millis) || !held.title.claim.answers() {
                return None;
            }
            Some(held.title.outcome())
        });
        if let Some(outcome) = outcome {
            if let Some(held) = self.panels.get_mut(panel) {
                held.apply_outcome(outcome);
            }
            if focused {
                let _ = self.note_focused(panel, now_millis);
            }
        }
        self.state(panel) != before
    }

    /// Clears any pending title settle window and closes any open title turn
    /// when the child process of `panel` exits.
    pub fn note_title_exit(&mut self, panel: &str, focused: bool, now_millis: i64) -> bool {
        let before = self.state(panel);
        let outcome = self.panels.get_mut(panel).and_then(|held| {
            held.title.close();
            if held.hooked || !held.title.claim.close_on_exit(now_millis) || !held.title.claim.answers() {
                return None;
            }
            Some(held.title.outcome())
        });
        if let Some(outcome) = outcome {
            if let Some(held) = self.panels.get_mut(panel) {
                held.apply_outcome(outcome);
            }
            if focused {
                let _ = self.note_focused(panel, now_millis);
            }
        }
        self.state(panel) != before
    }

    /// Reconciles an open hooked `Working` or `Blocked` state toward `Idle`
    /// (or `Background` when `background_tasks > 0`) using the conversation
    /// reader's derived terminal state when the agent was interrupted without
    /// emitting a closing hook.
    ///
    /// [`TerminalStateObservation`] states what it requires and what it never
    /// touches. The fresh ledger read goes through
    /// [`Self::begin_fresh_ledger_read`] and [`Self::finish_fresh_ledger_read`].
    pub fn reconcile_terminal_state(
        &mut self,
        panel: &str,
        observation: TerminalStateObservation,
        now_millis: i64,
    ) -> bool {
        let Some(held) = self.panels.get_mut(panel) else {
            return false;
        };
        if let Some(marker) = observation.interrupt_marker {
            held.last_seen_interrupt_line = Some(
                held.last_seen_interrupt_line
                    .map_or(marker.line_id, |prev| prev.max(marker.line_id)),
            );
        }
        if !held.hooked || held.reconciled_idle_at_millis.is_some() {
            held.clear_terminal_observations();
            return false;
        }
        if !held.matches_terminal_reconcile(observation, now_millis) {
            return false;
        }
        match held.idle_confirm {
            IdleConfirm::None => {
                held.idle_confirm = IdleConfirm::AwaitingFreshRead(None);
                return false;
            }
            IdleConfirm::AwaitingFreshRead(_) => return false,
            IdleConfirm::Confirmed => {}
        }
        let before = held.attention();
        held.reconciled_idle_at_millis = Some(now_millis);
        held.clear_terminal_observations();
        held.attention() != before
    }

    /// Starts one fresh ledger read for every panel that has settled at an idle
    /// screen and has not yet had a read started after that observation.
    ///
    /// Returns `Some(seq)` when at least one panel needs a fresh read; pass
    /// `seq` to [`Self::finish_fresh_ledger_read`] after applying the ledger
    /// observations from that read.
    pub fn begin_fresh_ledger_read(&mut self) -> Option<u64> {
        let needs_read = self
            .panels
            .values()
            .any(|held| held.idle_confirm == IdleConfirm::AwaitingFreshRead(None));
        if !needs_read {
            return None;
        }
        self.next_ledger_read_seq = self.next_ledger_read_seq.wrapping_add(1).max(1);
        let seq = self.next_ledger_read_seq;
        for held in self.panels.values_mut() {
            if held.idle_confirm == IdleConfirm::AwaitingFreshRead(None) {
                held.idle_confirm = IdleConfirm::AwaitingFreshRead(Some(seq));
            }
        }
        Some(seq)
    }

    /// Marks any panel still waiting on a fresh ledger read up through `seq` as
    /// confirmed idle, so the next [`Self::reconcile_terminal_state`] call may
    /// clear it if the screen is still settled at `WaitingForInput`.
    ///
    /// Call this only AFTER applying the ledger observations returned by read
    /// `seq` via [`Self::observe_ledger`], so any hook written before the read
    /// has already cleared `idle_confirm` and taken precedence.
    pub fn finish_fresh_ledger_read(&mut self, seq: u64) {
        for held in self.panels.values_mut() {
            if let IdleConfirm::AwaitingFreshRead(Some(pending)) = held.idle_confirm
                && pending <= seq
            {
                held.idle_confirm = IdleConfirm::Confirmed;
            }
        }
    }

    /// Records the working indicator of a panel whose launch has no active
    /// ledger or title claim.
    pub fn observe_working(&mut self, panel: &str, working: bool, focused: bool, now_millis: i64) -> bool {
        let before = self.state(panel);
        let held = self
            .panels
            .entry(panel.to_owned())
            .or_insert_with(|| Panel::new(now_millis));
        if !held.answers() {
            let was_working = held.working;
            held.working = working;
            if !was_working && working {
                held.marked_unread = false;
                held.state_since_millis = now_millis;
                held.ended_at_millis = None;
            } else if was_working && !working {
                held.state_since_millis = now_millis;
                held.ended_at_millis = Some(now_millis);
                if focused {
                    held.seen_at_millis = held.seen_at_millis.max(now_millis);
                } else {
                    held.state = TurnState::Finished;
                }
            }
        }
        self.state(panel) != before
    }

    /// Records an explicit look at `panel` (focus moving to it, clicking its
    /// row, or jumping to it). Clears finished/failed unread states while
    /// keeping an open question in [`Attention::NeedsYou`].
    pub fn note_look(&mut self, panel: &str, now_millis: i64) -> bool {
        let before = self.state(panel);
        if let Some(held) = self.panels.get_mut(panel) {
            held.seen_at_millis = held.seen_at_millis.max(now_millis);
            held.marked_unread = false;
        }
        self.state(panel) != before
    }

    /// Advances `seen_at_millis` while `panel` stays focused across a periodic
    /// read, without clearing an explicit [`Self::mark_unread`].
    pub fn note_focused(&mut self, panel: &str, now_millis: i64) -> bool {
        let before = self.state(panel);
        if let Some(held) = self.panels.get_mut(panel)
            && !held.marked_unread
        {
            held.seen_at_millis = held.seen_at_millis.max(now_millis);
        }
        self.state(panel) != before
    }

    /// Marks an idle agent panel unread. Answers whether its state changed.
    pub fn mark_unread(&mut self, panel: &str) -> bool {
        let before = self.state(panel);
        let now_millis = self.panels.get(panel).map_or(0, |held| held.seen_at_millis);
        let held = self
            .panels
            .entry(panel.to_owned())
            .or_insert_with(|| Panel::new(now_millis));
        held.marked_unread = true;
        self.state(panel) != before
    }

    /// Removes `panel` when it leaves the board.
    pub fn forget(&mut self, panel: &str) {
        self.restored_marks.remove(panel);
        if let Some(mut held) = self.panels.remove(panel) {
            held.title.close();
        }
    }

    /// Drops every panel that `keep` refuses.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.panels.retain(|panel, held| {
            let keep = keep(panel);
            if !keep {
                held.title.close();
            }
            keep
        });
    }

    /// Whether any panel has a plain title waiting out its settle window.
    #[must_use]
    pub fn has_pending_settle(&self) -> bool {
        self.panels
            .values()
            .any(|held| !held.hooked && held.title.claim.pending_settle())
    }

    /// When the turn of `panel` reached its current state, oldest first.
    #[must_use]
    pub fn since_millis(&self, panel: &str) -> i64 {
        let Some(held) = self.panels.get(panel) else {
            return 0;
        };
        if let Some(settled_at) = held.settled_at_millis() {
            return settled_at.max(0);
        }
        if let Some(answered_at) = held.open_prompt.answered_at_millis() {
            return answered_at.max(0);
        }
        held.ended_at_millis.unwrap_or_else(|| held.state_since_millis.max(0))
    }

    /// The state of `panel`; an unknown panel is [`Attention::Idle`].
    #[must_use]
    pub fn state(&self, panel: &str) -> Attention {
        self.panels.get(panel).map_or(Attention::Idle, Panel::attention)
    }

    /// Number of background jobs reported by the last work ledger of `panel`
    /// while it is in [`Attention::Background`], or `0` otherwise.
    #[must_use]
    pub fn background_tasks(&self, panel: &str) -> u32 {
        self.panels
            .get(panel)
            .filter(|held| held.attention() == Attention::Background)
            .map_or(0, |held| held.background_tasks)
    }

    /// The underlying [`TurnState`] of `panel`.
    #[must_use]
    pub fn turn_state(&self, panel: &str) -> TurnState {
        self.panels.get(panel).map_or(TurnState::Unknown, |held| {
            if held.settled_at_millis().is_some() {
                TurnState::Interrupted
            } else {
                held.state
            }
        })
    }

    /// Whether the state of `panel` comes from its terminal title claim.
    #[must_use]
    pub fn from_title(&self, panel: &str) -> bool {
        self.panels
            .get(panel)
            .is_some_and(|held| !held.hooked && held.title.claim.answers())
    }

    /// Whether the state of `panel` comes from its lifecycle hook ledger.
    #[must_use]
    pub fn from_ledger(&self, panel: &str) -> bool {
        self.panels.get(panel).is_some_and(|held| held.hooked)
    }

    /// Why `panel` waits in [`Attention::NeedsYou`]. A hook ledger names its
    /// cause. A terminal title claim names none, unless the conversation reader
    /// proved an approval prompt on the screen. An unseen failed turn answers
    /// `None`.
    #[must_use]
    pub fn needs_you_cause(&self, panel: &str) -> Option<BlockedCause> {
        let held = self.panels.get(panel)?;
        if held.attention() != Attention::NeedsYou {
            return None;
        }
        let proved = !held.hooked && self.title_permission(panel).is_some();
        held.blocked_cause.or(proved.then_some(BlockedCause::Permission))
    }

    /// The non-empty prompt identifier of `panel` while it is actively blocked
    /// in [`Attention::NeedsYou`]. Excludes failed turns, reconciled panels,
    /// and non-blocked states.
    #[must_use]
    pub fn needs_you_prompt_id(&self, panel: &str) -> Option<&str> {
        let held = self.panels.get(panel)?;
        if held.state != TurnState::Blocked || held.attention() != Attention::NeedsYou {
            return None;
        }
        held.prompt_id.as_deref().filter(|id| !id.is_empty())
    }
}

/// One agent panel that the jump shortcut can reveal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttentionTarget {
    pub panel: PanelId,
    pub attention: Attention,
    /// When the turn reached that state, oldest first.
    pub since_millis: i64,
}

/// Selects the next waiting agent panel: [`Attention::NeedsYou`] panels first
/// (oldest `since_millis` first), then [`Attention::Done`] panels (oldest
/// first), cycling past `focused` on repeated presses.
#[must_use]
pub fn next_attention_target(targets: &[AttentionTarget], focused: Option<PanelId>) -> Option<PanelId> {
    let mut waiting: Vec<&AttentionTarget> = targets.iter().filter(|target| target.attention.waits()).collect();
    waiting.sort_by_key(|target| {
        (
            std::cmp::Reverse(target.attention.rank()),
            target.since_millis,
            target.panel.0,
        )
    });
    let after = focused
        .and_then(|panel| waiting.iter().position(|target| target.panel == panel))
        .map_or(0, |position| (position + 1) % waiting.len().max(1));
    waiting
        .get(after)
        .or_else(|| waiting.first())
        .map(|target| target.panel)
}

/// Current wall-clock timestamp in Unix epoch milliseconds.
#[must_use]
pub fn current_unix_millis() -> i64 {
    crate::panel::current_unix_millis()
}

#[cfg(test)]
pub(crate) mod tests;
