//! Composer state for a fallback from Conversation view to Terminal view.
//!
//! A fallback must not move the draft or the keyboard focus to the agent. The
//! composer stays docked under the terminal while it holds a draft, or while
//! it holds keyboard focus after the person typed into it or while the
//! terminal can show a prompt.

use horizon_core::PanelAgentState;

use super::ComposerWidgetState;

/// How the composer takes part in the current fallback of its panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FallbackDock {
    /// The composer was docked under the terminal on the last fallback frame.
    docked: bool,
    /// The person clicked into the terminal. The draft stays stored, and the
    /// composer stays hidden until Conversation view returns or the person
    /// opens the composer again.
    hidden: bool,
    /// A fallback frame was painted, and the terminal can still have the
    /// keyboard from it.
    terminal_took_keys: bool,
    keys: KeysBelowTerminal,
}

/// Where the keys go while the field stands below the terminal of a full-screen agent (`CONV-357`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum KeysBelowTerminal {
    #[default]
    Field,
    /// The person clicked into the terminal.
    Terminal,
    /// The same while the agent asked there. The field takes the keys again after the answer.
    TerminalForAnswer,
}

impl FallbackDock {
    pub(super) const fn new() -> Self {
        Self {
            docked: false,
            hidden: false,
            terminal_took_keys: false,
            keys: KeysBelowTerminal::Field,
        }
    }
}

impl ComposerWidgetState {
    /// The person clicked into the terminal above the field. The field stays, and the terminal gets the keys.
    pub(crate) fn give_keys_to_terminal(&mut self, ctx: &egui::Context, agent_asks: bool) {
        self.fallback_dock.keys = if agent_asks {
            KeysBelowTerminal::TerminalForAnswer
        } else {
            KeysBelowTerminal::Terminal
        };
        self.release_focus(ctx);
    }

    /// Why a message stays in the field while the agent asks in the terminal above it.
    pub(super) fn refusal_below_terminal(&self, state: PanelAgentState) -> Option<&'static str> {
        (self.fallback_dock.docked && state == PanelAgentState::OverlayOpen)
            .then_some("Not sent. Answer in the terminal first.")
    }

    /// Whether the person moved the keys from the field to the terminal above it.
    pub(crate) fn terminal_above_has_keys(&self) -> bool {
        self.fallback_dock.keys != KeysBelowTerminal::Field
    }

    /// Settle where the keys of this frame go. They belong to the field until the person moves them to the terminal, and
    /// again after an answer there. `terminal_takes_keys`: no other widget has the keyboard.
    pub(crate) fn settle_keys_below_terminal(
        &mut self,
        ctx: &egui::Context,
        agent_asks: bool,
        terminal_takes_keys: bool,
    ) {
        if self.wants_terminal_keys() {
            self.give_keys_to_terminal(ctx, agent_asks);
            return;
        }
        let chosen = self.wants_focus() || self.has_focus(ctx);
        let answered = self.fallback_dock.keys == KeysBelowTerminal::TerminalForAnswer && !agent_asks;
        if chosen || answered {
            self.fallback_dock.keys = KeysBelowTerminal::Field;
        }
        if !chosen && !self.terminal_above_has_keys() && terminal_takes_keys {
            self.request_focus();
        }
    }

    /// Whether the composer stays docked under the terminal during a fallback.
    ///
    /// `holds_focus` is true when the composer field holds keyboard focus in
    /// an active panel. `keeps_keys` is true when this frame carries typed
    /// text, or when the terminal can show a prompt that a key would answer.
    #[must_use]
    pub fn stays_docked_in_fallback(&self, holds_focus: bool, keeps_keys: bool) -> bool {
        if self.fallback_dock.hidden {
            return false;
        }
        !self.draft.is_empty() || !self.unsent.is_empty() || (holds_focus && (self.fallback_dock.docked || keeps_keys))
    }

    /// Record whether the composer was docked on this fallback frame.
    pub const fn set_docked_in_fallback(&mut self, docked: bool) {
        self.fallback_dock.docked = docked;
        self.fallback_dock.terminal_took_keys = true;
    }

    /// Hide the docked composer and give up keyboard focus. The draft stays.
    pub fn hide_in_fallback(&mut self, ctx: &egui::Context) {
        self.fallback_dock = FallbackDock {
            docked: false,
            hidden: true,
            terminal_took_keys: true,
            keys: KeysBelowTerminal::Field,
        };
        self.release_focus(ctx);
    }

    /// Show a hidden composer again. Returns `true` if the composer was hidden.
    pub fn reopen_in_fallback(&mut self) -> bool {
        let was_hidden = self.fallback_dock.hidden;
        self.fallback_dock.hidden = false;
        if was_hidden {
            self.request_focus();
        }
        was_hidden
    }

    /// Forget the fallback state when Conversation view renders again. Returns
    /// `true` when the terminal would keep the keyboard from the fallback. The
    /// person cannot see that terminal any more. The answer stays `true` for a
    /// panel in the background, until another widget has the focus.
    pub(crate) const fn leave_fallback(&mut self, terminal_can_take_keys: bool) -> bool {
        self.fallback_dock = FallbackDock {
            terminal_took_keys: self.fallback_dock.terminal_took_keys && terminal_can_take_keys,
            ..FallbackDock::new()
        };
        self.fallback_dock.terminal_took_keys && !self.wants_terminal_keys()
    }
}
