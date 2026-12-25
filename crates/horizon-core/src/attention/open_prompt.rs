//! Whether the permission prompt of a hooked panel is still on its screen.
//!
//! An approval sends no hook event. The next event is the end of the command, so
//! only the live screen says that the prompt closed.
//!
//! The rule and its limits are in `docs/architecture/permission-prompt-close.md`.

use std::time::Duration;

use horizon_conversation::PermissionPrompt;

use super::{AttentionBoard, Panel, TerminalStateObservation};
use crate::agent_work::{BlockedCause, TurnState};
use crate::{PanelAgentState, permission_menu};

/// How long the screen must show work before the prompt counts as answered.
const HOLD_MILLIS: i64 = 400;

/// A menu that a current read of the screen showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Menu {
    fingerprint: u64,
    /// The title stood still while the menu was open. Only then does a title that
    /// spins say that the agent works again.
    title_stood_still: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shown {
    /// No current read of the screen showed the prompt of this request.
    #[default]
    NotYet,
    Open(Menu),
    /// The screen showed the menu and then work.
    WorkSince(Menu, i64),
    Answered(i64),
}

impl Shown {
    const fn menu(self) -> Option<Menu> {
        match self {
            Self::Open(menu) | Self::WorkSince(menu, _) => Some(menu),
            Self::NotYet | Self::Answered(_) => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct OpenPrompt {
    /// The requests that the ledger counted.
    requests: u64,
    /// The prompts that only the screen told apart. It never goes down, so the
    /// number of a prompt does not come back.
    replaced: u64,
    shown: Shown,
}

impl OpenPrompt {
    pub(super) fn note_ledger(&mut self, requests: u64, blocked: bool) {
        if !blocked || requests != self.requests {
            self.shown = Shown::NotYet;
        }
        self.requests = requests;
    }

    /// Takes one read of the screen. Answers whether another prompt is open now,
    /// or whether the prompt closed.
    fn note_screen(&mut self, seen: TerminalStateObservation, fingerprint: Option<u64>, now_millis: i64) -> bool {
        if !seen.settled {
            return false;
        }
        if let (PanelAgentState::PermissionOpen(_), Some(fingerprint)) = (seen.panel_state, fingerprint) {
            let same = self.shown.menu().filter(|menu| menu.fingerprint == fingerprint);
            let replaced = same.is_none() && self.shown != Shown::NotYet;
            self.replaced += u64::from(replaced);
            self.shown = Shown::Open(Menu {
                fingerprint,
                title_stood_still: !seen.title_working || same.is_some_and(|menu| menu.title_stood_still),
            });
            return replaced;
        }
        let Some(menu) = self.shown.menu() else {
            return false;
        };
        self.shown = match self.shown {
            _ if !shows_work(seen, menu) => Shown::Open(menu),
            Shown::WorkSince(_, since) if now_millis - since >= HOLD_MILLIS => Shown::Answered(now_millis),
            Shown::WorkSince(..) => self.shown,
            _ => Shown::WorkSince(menu, now_millis),
        };
        self.answered_at_millis().is_some()
    }

    pub(super) const fn answered_at_millis(&self) -> Option<i64> {
        match self.shown {
            Shown::Answered(at) => Some(at),
            Shown::NotYet | Shown::Open(_) | Shown::WorkSince(..) => None,
        }
    }

    pub(super) const fn number(&self) -> u64 {
        self.requests.saturating_add(self.replaced)
    }
}

/// A screen without the menu is not a sign: another view can cover an open prompt.
fn shows_work(seen: TerminalStateObservation, menu: Menu) -> bool {
    match seen.panel_state {
        PanelAgentState::Working => seen.terminal_working || (seen.title_working && menu.title_stood_still),
        PanelAgentState::WaitingForInput => seen.title_working && menu.title_stood_still,
        _ => false,
    }
}

impl Panel {
    pub(super) fn waits_for_permission(&self) -> bool {
        self.hooked && self.state == TurnState::Blocked && self.blocked_cause == Some(BlockedCause::Permission)
    }
}

impl AttentionBoard {
    /// Gives the live screen of `panel` to its open permission request. `prompt`
    /// is the permission prompt on that screen. Answers whether the panel needs
    /// a new look: its prompt closed, or another prompt is open.
    pub fn observe_open_prompt(
        &mut self,
        panel: &str,
        seen: TerminalStateObservation,
        prompt: Option<&PermissionPrompt>,
        now_millis: i64,
    ) -> bool {
        self.panels
            .get_mut(panel)
            .filter(|held| held.waits_for_permission())
            .is_some_and(|held| {
                held.open_prompt
                    .note_screen(seen, prompt.map(permission_menu), now_millis)
            })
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
