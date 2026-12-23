//! Composer state for a fallback from Conversation view to Terminal view.
//!
//! A fallback must not move the draft or the keyboard focus to the agent. The
//! composer stays docked under the terminal while it holds a draft, or while
//! it holds keyboard focus after the person typed into it or while the
//! terminal can show a prompt.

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
}

impl FallbackDock {
    pub(super) const fn new() -> Self {
        Self {
            docked: false,
            hidden: false,
        }
    }
}

impl ComposerWidgetState {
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
    }

    /// Hide the docked composer and give up keyboard focus. The draft stays.
    pub fn hide_in_fallback(&mut self, ctx: &egui::Context) {
        self.fallback_dock = FallbackDock {
            docked: false,
            hidden: true,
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

    /// Forget the fallback state when Conversation view renders again.
    pub const fn leave_fallback(&mut self) {
        self.fallback_dock = FallbackDock::new();
    }
}
