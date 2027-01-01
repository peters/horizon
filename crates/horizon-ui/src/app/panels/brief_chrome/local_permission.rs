//! The live screen before an answer in the row below a local panel (SYNC-28).

use alacritty_terminal::term::TermMode;
use horizon_core::sync::{SyncActivePrompt, SyncPromptAction, SyncPromptDecision};
use horizon_core::{
    Panel, PanelId, PanelKind, PermissionDecision, TitlePermission, agent_kind_for_panel, live_permission_key,
    live_reply_refusal,
};

use crate::app::HorizonApp;

/// Whether the agent of `panel` asks on its own full screen, where only a key in the terminal can answer.
pub(super) fn asks_on_own_screen(panel: &Panel) -> bool {
    panel.kind == PanelKind::Grok
        && panel
            .terminal()
            .is_some_and(|terminal| terminal.mode().contains(TermMode::ALT_SCREEN))
}

impl HorizonApp {
    /// The key of **Allow** or **Deny** for a hook prompt, from the live screen. A prompt that the title of the
    /// agent gave has its own check in [`Self::answer_title_permission`].
    pub(super) fn local_permission_key(
        &self,
        id: PanelId,
        prompt: &SyncActivePrompt,
        action: &SyncPromptAction,
    ) -> Option<Result<Vec<u8>, &'static str>> {
        let decision = match action.decision() {
            SyncPromptDecision::Approve => PermissionDecision::Allow,
            SyncPromptDecision::Reject => PermissionDecision::Deny,
            _ => return None,
        };
        if TitlePermission::recognizes_id(&prompt.prompt_id) {
            return None;
        }
        let panel = self.board.panel(id)?;
        let kind = agent_kind_for_panel(panel.kind)?;
        let menu = self.attention.board().open_menu(&panel.local_id);
        Some(live_permission_key(
            kind,
            &panel.terminal()?.sync_handle(),
            menu,
            decision,
        ))
    }

    /// Why the text reply to a hook prompt must not go to the agent now, from the live screen.
    pub(super) fn local_reply_refusal(&self, id: PanelId, action: &SyncPromptAction) -> Option<&'static str> {
        if action.decision() != SyncPromptDecision::ReplyText {
            return None;
        }
        let panel = self.board.panel(id)?;
        live_reply_refusal(agent_kind_for_panel(panel.kind)?, &panel.terminal()?.sync_handle())
    }
}
