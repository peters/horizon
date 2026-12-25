//! An `Esc` before the first word of the answer stops Claude Code, and nothing
//! says so: no hook event and no line on the screen. The title does. It leaves
//! its spinner directly after the key.
//!
//! The rule and its limits are in `docs/architecture/claude-early-stop.md`.

use std::time::Duration;

use super::{AttentionBoard, Panel};
use crate::agent_work::{ClaudeTitleMark, TurnLedger, TurnState, claude_title_mark};

/// How long after the key the title may still leave its spinner.
const TITLE_ANSWERS_KEY_MILLIS: i64 = 2_000;

/// How long the title and the screen must stay quiet before the state changes.
const HOLD_MILLIS: i64 = 3_000;

/// Whether the title spins again after the panel left `Working`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SpinsAgain {
    #[default]
    No,
    /// One frame can be a leftover. The next change to a frame is a live spinner.
    Once,
    Yes,
}

#[derive(Clone, Debug, Default)]
pub(super) struct EarlyStop {
    title: Option<ClaudeTitleMark>,
    /// When the title came to this mark. A panel that starts, or that comes
    /// back after a restart, shows an old title first, and that one has no time.
    title_at_millis: Option<i64>,
    /// The lone `Esc` that made the title leave its spinner.
    escape_at_millis: Option<i64>,
    /// Since when the screen shows the input field and no work.
    quiet_since_millis: Option<i64>,
    /// The turn has only its prompt, and the turn before it left no work.
    prompt_alone: bool,
    /// The last turn ended with a hook event and left no background work.
    ended_without_work: bool,
    /// No hook event ended the turn. Only then can a spinner bring it back.
    turn_open: bool,
    spins_again: SpinsAgain,
}

impl EarlyStop {
    /// Takes a ledger that advanced since the last read. `held_prompt` is the
    /// prompt of that read, and `settled` tells that the panel left `Working`
    /// without a hook event.
    pub(super) fn note_ledger(&mut self, ledger: &TurnLedger, held_prompt: Option<&str>, settled: bool) {
        // A turn that had only its prompt started no work.
        let no_work = self.ended_without_work || (self.prompt_alone && settled && self.spins_again != SpinsAgain::Yes);
        self.prompt_alone = no_work && ledger.has_only_its_prompt() && ledger.follows_prompt(held_prompt);
        // The resting state of an earlier launch is not `Finished` here: it has
        // no count of the work that the turn left.
        self.ended_without_work = ledger.shown_state() == TurnState::Finished && ledger.background_tasks == 0;
        self.turn_open = ledger.state == TurnState::Working;
        self.quiet_since_millis = None;
        self.spins_again = SpinsAgain::No;
    }

    /// Takes the title of this pass. Answers whether a spinner that came back
    /// after `settled` is gone again.
    fn note_title(&mut self, title: &str, lone_escape_at: Option<i64>, settled: bool, now_millis: i64) -> bool {
        let mark = claude_title_mark(title);
        if let Some(before) = self.title.replace(mark)
            && before != mark
        {
            self.note_title_change(before, mark, lone_escape_at, settled, now_millis);
        }
        let gone = self.spin_ends_at_millis().is_some_and(|at| at <= now_millis);
        if gone {
            self.spins_again = SpinsAgain::No;
        }
        gone
    }

    fn note_title_change(
        &mut self,
        before: ClaudeTitleMark,
        mark: ClaudeTitleMark,
        lone_escape_at: Option<i64>,
        settled: bool,
        now_millis: i64,
    ) {
        let live = self.title_at_millis.replace(now_millis).is_some();
        self.escape_at_millis = None;
        match mark {
            ClaudeTitleMark::Spinning(_) => {
                self.spins_again = match self.spins_again {
                    _ if !(settled && self.turn_open) => SpinsAgain::No,
                    SpinsAgain::No => SpinsAgain::Once,
                    SpinsAgain::Once | SpinsAgain::Yes => SpinsAgain::Yes,
                };
            }
            ClaudeTitleMark::Idle | ClaudeTitleMark::None => {
                if self.spins_again != SpinsAgain::Yes {
                    self.spins_again = SpinsAgain::No;
                }
                if live && mark == ClaudeTitleMark::Idle && matches!(before, ClaudeTitleMark::Spinning(_)) {
                    self.escape_at_millis =
                        lone_escape_at.filter(|at| (0..=TITLE_ANSWERS_KEY_MILLIS).contains(&(now_millis - at)));
                }
            }
        }
    }

    pub(super) fn note_screen(&mut self, quiet: bool, now_millis: i64) {
        if quiet {
            self.quiet_since_millis.get_or_insert(now_millis);
        } else {
            self.quiet_since_millis = None;
        }
    }

    /// Whether the turn that had its last hook event at `heard_at_millis` ended.
    pub(super) fn ended_turn(&self, heard_at_millis: i64, now_millis: i64) -> bool {
        self.ends_at_millis(heard_at_millis).is_some_and(|at| at <= now_millis)
    }

    fn ends_at_millis(&self, heard_at_millis: i64) -> Option<i64> {
        self.escape_at_millis
            .filter(|escape| self.prompt_alone && *escape > heard_at_millis)?;
        Some(self.quiet_since_millis?.max(self.title_at_millis?) + HOLD_MILLIS)
    }

    pub(super) fn spins_again(&self) -> bool {
        self.spins_again == SpinsAgain::Yes
    }

    fn spin_ends_at_millis(&self) -> Option<i64> {
        let spinning = matches!(self.title, Some(ClaudeTitleMark::Spinning(_)));
        (self.spins_again() && !spinning).then_some(self.title_at_millis? + HOLD_MILLIS)
    }
}

impl Panel {
    /// When the panel left `Working` or `Blocked` without a hook event, unless
    /// the program works again.
    pub(super) fn settled_at_millis(&self) -> Option<i64> {
        self.reconciled_idle_at_millis
            .filter(|_| !self.early_stop.spins_again())
    }

    pub(super) fn settled_while_working(&self) -> bool {
        self.state == TurnState::Working && self.reconciled_idle_at_millis.is_some()
    }

    fn early_stop_due_millis(&self) -> Option<i64> {
        if self.reconciled_idle_at_millis.is_some() {
            self.early_stop.spin_ends_at_millis()
        } else {
            (self.hooked && self.state == TurnState::Working)
                .then(|| self.early_stop.ends_at_millis(self.observed_at_millis))
                .flatten()
        }
    }
}

impl AttentionBoard {
    /// Records the terminal title of the Claude Code `panel`, and when a lone
    /// `Esc` last went to its program. Call it on each pass, in every state.
    /// Answers whether the state of the panel changed.
    pub fn observe_claude_title(
        &mut self,
        panel: &str,
        title: &str,
        lone_escape_at_millis: Option<i64>,
        now_millis: i64,
    ) -> bool {
        let Some(held) = self.panels.get_mut(panel) else {
            return false;
        };
        let before = held.attention();
        let settled = held.settled_while_working();
        if held
            .early_stop
            .note_title(title, lone_escape_at_millis, settled, now_millis)
        {
            held.reconciled_idle_at_millis = Some(now_millis);
        }
        held.attention() != before
    }

    /// How long until a quiet panel can change its state with no new output.
    #[must_use]
    pub fn early_stop_wait(&self, now_millis: i64) -> Option<Duration> {
        self.panels
            .values()
            .filter_map(Panel::early_stop_due_millis)
            .filter_map(|due| u64::try_from(due - now_millis).ok().filter(|wait| *wait > 0))
            .min()
            .map(Duration::from_millis)
    }
}
