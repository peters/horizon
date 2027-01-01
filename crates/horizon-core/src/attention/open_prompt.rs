//! Whether the permission prompt of a hooked panel is still on its screen.
//!
//! An approval sends no hook event. The next event is the end of the command, so
//! only the live screen says that the prompt closed. For Grok, which draws on the
//! alternate screen, the title of its terminal says it.
//!
//! The rule and its limits are in `docs/architecture/permission-prompt-close.md`.

use std::time::Duration;

use horizon_conversation::{PermissionPrompt, PermissionPromptKind, QuestionCardForm};

use super::{AttentionBoard, Panel, TerminalStateObservation};
use crate::agent_work::{BlockedCause, TitleState, TurnState, grok_title_state};
use crate::{PanelAgentState, permission_menu};

/// How long the screen must show work before the prompt counts as answered.
const HOLD_MILLIS: i64 = 400;

/// How long after an input its effect counts. Work that shows later says nothing about the menu.
const ANSWER_MILLIS: u64 = 2_000;

/// What one read of the screen can prove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenEvidence {
    pub started_at_millis: i64,
    /// The last moment for which the read is true: now when no newer output came, else the start of the read.
    pub at_millis: i64,
    /// When a person or a program last sent an input that can be an answer, before the read started.
    pub answer_at_millis: Option<i64>,
    /// The agent waits for a message: its input field shows and no menu is open above it.
    pub shows_free_field: bool,
    /// The reader found a menu, but its end is only in the scrollback. The live screen does not show it.
    pub menu_is_above_screen: bool,
    /// The program says that a dialog waits below the view on the screen.
    pub dialog_waits_below_view: bool,
}

impl ScreenEvidence {
    /// Whether the permission menu of this read is not on the live screen. It is then neither open nor closed: the
    /// agent cleared its screen, and it paints the menu again or the first rows of its work.
    fn has_only_an_old_menu(self, seen: TerminalStateObservation) -> bool {
        self.menu_is_above_screen && matches!(seen.panel_state, PanelAgentState::PermissionOpen(_))
    }

    /// Whether an input after `since` can have made the screen of this read.
    fn follows_an_answer(self, since_millis: i64) -> bool {
        self.answer_at_millis
            .is_some_and(|at| at > since_millis && self.started_at_millis.abs_diff(at) <= ANSWER_MILLIS)
    }
}

/// A menu that a read of the screen showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Menu {
    fingerprint: u64,
    /// The title stood still while the menu was open. Only then does a title that
    /// spins say that the agent works again.
    title_stood_still: bool,
    /// Only a later input can answer this menu.
    since_millis: i64,
    /// The screen showed work directly after an input. Without an input, a screen of work is a menu that the program
    /// paints again.
    answered: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shown {
    /// No read of the screen showed the prompt of this request.
    #[default]
    NotYet,
    /// The title of the program names the request.
    Named,
    Open(Menu),
    /// The screen showed the menu and then work.
    WorkSince(Menu, i64),
    Answered(i64),
}

impl Shown {
    const fn menu(self) -> Option<Menu> {
        match self {
            Self::Open(menu) | Self::WorkSince(menu, _) => Some(menu),
            Self::NotYet | Self::Named | Self::Answered(_) => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct OpenPrompt {
    /// The requests that the ledger counted.
    requests: u64,
    /// When the last of them came, by the clock of its hook event.
    requested_at_millis: i64,
    /// The prompts that only the screen told apart. It never goes down, so the
    /// number of a prompt does not come back.
    replaced: u64,
    shown: Shown,
}

impl OpenPrompt {
    pub(super) fn note_ledger(&mut self, requests: u64, requested_at_millis: i64, blocked: bool) {
        if !blocked || requests != self.requests {
            self.shown = Shown::NotYet;
        }
        self.requests = requests;
        self.requested_at_millis = requested_at_millis;
    }

    /// Takes one read of the screen. Answers whether another prompt is open now,
    /// or whether the prompt closed.
    fn note_screen(
        &mut self,
        seen: TerminalStateObservation,
        read: ScreenEvidence,
        fingerprint: Option<u64>,
        closed: bool,
        now_millis: i64,
    ) -> bool {
        if let (PanelAgentState::PermissionOpen(_), Some(fingerprint)) = (seen.panel_state, fingerprint) {
            return self.note_menu(seen, read, fingerprint, closed);
        }
        let Some(mut menu) = self.shown.menu() else {
            return false;
        };
        let works = shows_work(seen, menu);
        menu.answered |= works && read.follows_an_answer(menu.since_millis);
        self.shown = match self.shown {
            _ if !works || !menu.answered => Shown::Open(menu),
            Shown::WorkSince(_, since) if read.at_millis - since >= HOLD_MILLIS => Shown::Answered(now_millis),
            Shown::WorkSince(_, since) => Shown::WorkSince(menu, since),
            _ => Shown::WorkSince(menu, read.at_millis),
        };
        self.answered_at_millis().is_some()
    }

    /// Takes one read that shows a permission menu. `closed` says that an earlier read showed the end of the prompt.
    /// A menu after that can be another request with the same command, so it never gets the old number.
    fn note_menu(
        &mut self,
        seen: TerminalStateObservation,
        read: ScreenEvidence,
        fingerprint: u64,
        closed: bool,
    ) -> bool {
        // The menu is still open, so no input before this read answered it.
        let held = self.shown.menu().map(|menu| Menu {
            answered: false,
            ..menu
        });
        let same = held.filter(|menu| menu.fingerprint == fingerprint && !closed);
        if !seen.settled && self.answered_at_millis().is_none() {
            // This read can be from before the request, or the program still draws the menu. It names no new menu.
            if let Some(menu) = held {
                self.shown = Shown::Open(menu);
            }
            return false;
        }
        let replaced = same.is_none() && (closed || self.shown != Shown::NotYet);
        self.replaced += u64::from(replaced);
        // The last input before a second menu answered the first one.
        let earlier = read.answer_at_millis.filter(|_| replaced).unwrap_or(0);
        let mut menu = same.unwrap_or(Menu {
            fingerprint,
            title_stood_still: false,
            since_millis: self.requested_at_millis.max(earlier),
            answered: false,
        });
        menu.title_stood_still |= !seen.title_working;
        self.shown = Shown::Open(menu);
        replaced
    }

    /// Takes what the title of the program says. Work proves an answer only after the title named the request: a
    /// person can take that field out of the title.
    fn note_title(&mut self, title: TitleState, now_millis: i64) {
        self.shown = match (self.shown, title) {
            (Shown::Named, TitleState::Working) => Shown::Answered(now_millis),
            (Shown::NotYet, TitleState::NeedsYou) => Shown::Named,
            (Shown::Answered(_), TitleState::NeedsYou) => {
                self.replaced += 1;
                Shown::Named
            }
            (shown, _) => shown,
        };
    }

    pub(super) const fn answered_at_millis(&self) -> Option<i64> {
        match self.shown {
            Shown::Answered(at) => Some(at),
            Shown::NotYet | Shown::Named | Shown::Open(_) | Shown::WorkSince(..) => None,
        }
    }

    pub(super) const fn number(&self) -> u64 {
        self.requests.saturating_add(self.replaced)
    }
}

/// A screen without the menu is not a sign: a read can find a menu that the program painted in part.
fn shows_work(seen: TerminalStateObservation, menu: Menu) -> bool {
    match seen.panel_state {
        PanelAgentState::Working => seen.terminal_working || (seen.title_working && menu.title_stood_still),
        PanelAgentState::WaitingForInput => seen.title_working && menu.title_stood_still,
        _ => false,
    }
}

impl Panel {
    /// What the hook events say that the agent waits for.
    fn open_prompt_cause(&self) -> Option<BlockedCause> {
        let is_open = self.hooked && self.state == TurnState::Blocked;
        self.blocked_cause.filter(|_| is_open)
    }

    pub(super) fn waits_for_permission(&self) -> bool {
        self.open_prompt_cause() == Some(BlockedCause::Permission)
    }
}

impl AttentionBoard {
    /// Gives one read of the screen of `panel` to its open permission request. `prompt`
    /// is the permission prompt on that screen. Answers whether the panel needs
    /// a new look: its prompt closed, or another prompt is open.
    pub fn observe_open_prompt(
        &mut self,
        panel: &str,
        seen: TerminalStateObservation,
        read: ScreenEvidence,
        prompt: Option<&PermissionPrompt>,
        now_millis: i64,
    ) -> bool {
        // Without the old menu this is a screen that shows no menu. The title can still say that the agent works.
        let (seen, prompt) = if read.has_only_an_old_menu(seen) {
            let panel_state = PanelAgentState::WaitingForInput;
            (TerminalStateObservation { panel_state, ..seen }, None)
        } else {
            (seen, prompt)
        };
        self.panels
            .get_mut(panel)
            .filter(|held| held.waits_for_permission())
            .is_some_and(|held| {
                // The program accepts no answer while its message field holds text, so that menu has no options.
                held.saw_permission_screen |= prompt.is_some_and(|prompt| {
                    !matches!(
                        prompt.kind,
                        PermissionPromptKind::Unknown | PermissionPromptKind::AgentOverlay
                    )
                });
                let menu = prompt.map(permission_menu);
                let closed = held.reconciled_idle_at_millis.is_some();
                let changed = held.open_prompt.note_screen(seen, read, menu, closed, now_millis);
                if changed && seen.settled && matches!(seen.panel_state, PanelAgentState::PermissionOpen(_)) {
                    held.reconciled_idle_at_millis = None;
                }
                changed
            })
    }

    /// Gives the terminal title of the Grok `panel` to its open permission request. Call it on each pass. Answers
    /// whether the person answered the request, or whether Grok asks again in the same wait.
    pub fn observe_grok_title(&mut self, panel: &str, title: &str, now_millis: i64) -> bool {
        let Some(held) = self.panels.get_mut(panel).filter(|held| held.waits_for_permission()) else {
            return false;
        };
        let before = (held.attention(), held.open_prompt.number());
        held.open_prompt.note_title(grok_title_state(title), now_millis);
        (held.attention(), held.open_prompt.number()) != before
    }

    /// Gives [`Self::reconcile_terminal_state`] the screen of `panel`. While a permission is open, a screen without
    /// a free input field is a view over the menu: the full transcript, a panel that is too small, or a menu that the
    /// program painted in part. A menu that is only in the scrollback says as little, also when no permission is open.
    ///
    /// A question is open below such a view only while the program says so. Nothing else ends the wait for a question
    /// that closed without a hook event, so a view that says nothing stays a screen without the question.
    #[must_use]
    pub fn screen_over_open_prompt(
        &self,
        panel: &str,
        seen: TerminalStateObservation,
        read: Option<ScreenEvidence>,
    ) -> TerminalStateObservation {
        let covers_prompt =
            seen.panel_state == PanelAgentState::WaitingForInput && !read.is_some_and(|read| read.shows_free_field);
        let dialog_waits = read.is_some_and(|read| read.dialog_waits_below_view);
        let panel_state = match self.panels.get(panel).and_then(Panel::open_prompt_cause) {
            Some(BlockedCause::Permission) if covers_prompt => PanelAgentState::OverlayOpen,
            Some(BlockedCause::Question) if covers_prompt && dialog_waits => {
                PanelAgentState::QuestionOpen(QuestionCardForm::Fallback)
            }
            _ if read.is_some_and(|read| read.has_only_an_old_menu(seen)) => PanelAgentState::OverlayOpen,
            _ => seen.panel_state,
        };
        TerminalStateObservation { panel_state, ..seen }
    }

    /// How long until a quiet panel can show that its prompt closed with no new output.
    #[must_use]
    pub fn open_prompt_wait(&self, now_millis: i64) -> Option<Duration> {
        self.panels
            .values()
            .filter_map(|held| match held.open_prompt.shown {
                Shown::WorkSince(_, since) => u64::try_from(since + HOLD_MILLIS - now_millis).ok(),
                _ => None,
            })
            .filter(|wait| *wait > 0)
            .min()
            .map(Duration::from_millis)
    }

    /// Whether a hook event of `panel` asked for a permission that no other event closed.
    #[must_use]
    pub fn waits_for_permission(&self, panel: &str) -> bool {
        self.panels.get(panel).is_some_and(Panel::waits_for_permission)
    }

    /// Whether a hook event of `panel` asked for a permission or an answer, and no other event closed it.
    #[must_use]
    pub fn waits_for_answer(&self, panel: &str) -> bool {
        self.panels
            .get(panel)
            .is_some_and(|held| held.open_prompt_cause().is_some())
    }

    /// Tells two prompts of one wait apart. The number is part of the prompt ID.
    #[must_use]
    pub fn prompt_number(&self, panel: &str) -> u64 {
        self.panels.get(panel).map_or(0, |held| held.open_prompt.number())
    }

    /// The menu that the current prompt number of `panel` stands for, when the screen showed it.
    #[must_use]
    pub fn open_menu(&self, panel: &str) -> Option<u64> {
        let menu = self.panels.get(panel)?.open_prompt.shown.menu()?;
        Some(menu.fingerprint)
    }
}
