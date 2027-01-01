//! The document and the agent state that a panel shows now, for local panels and
//! for mirrors of a home.
//!
//! Resolves the current [`ConversationDocument`], decides whether queued questions
//! still belong to it, and derives the live [`PanelAgentState`]. Nothing here paints.

use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::term::TermMode;
use horizon_conversation::{Block, BlockBody, ConversationDocument};
use horizon_core::sync::{RemoteConversationStatus, SyncSubscriber};
use horizon_core::{
    AgentProcessLife, ConversationFallback, Panel, PanelAgentState, PanelId, ReportedTurn, Terminal,
    active_status_text, derive_agent_state_with_status, state_on_live_screen,
};

use super::super::super::panel_chrome::view_toggle::remote_fallback;
use super::super::super::sync::SyncController;
use crate::conversation_composer::ComposerWidgetState;

/// The document and the home state that can veto a write must come from one snapshot.
pub(in crate::app) struct ConversationInput {
    pub(in crate::app) document: Option<Arc<ConversationDocument>>,
    pub(in crate::app) inactive: Option<PanelAgentState>,
    menu_is_above_screen: bool,
}

impl ConversationInput {
    /// The state for a write, from the state that was painted.
    ///
    /// The card of a local panel can show a menu that is only in the scrollback. An answer to it must write nothing.
    /// For a mirrored panel, the home examines its own screen.
    pub(in crate::app) fn state_for_write(&self, painted: PanelAgentState) -> PanelAgentState {
        self.inactive
            .unwrap_or_else(|| state_on_live_screen(painted, self.menu_is_above_screen))
    }
}

pub(in crate::app) fn current_conversation_input(
    panel: &Panel,
    sync: &SyncController,
    panel_id: PanelId,
) -> ConversationInput {
    if let Some((node_id, remote_panel_id)) = sync.remote_panel_key(panel_id)
        && let Some(sub) = sync.subscriber()
        && sub.hub_supports_conversation()
    {
        let snapshot = sub.remote_conversation(&node_id, &remote_panel_id);
        let fallback = remote_fallback(snapshot.as_ref());
        return ConversationInput {
            document: snapshot.and_then(|snap| match snap.status {
                RemoteConversationStatus::Document(doc) => Some(doc),
                RemoteConversationStatus::Fallback(_) | RemoteConversationStatus::Loading => None,
            }),
            inactive: inactive_mirror_state(fallback),
            menu_is_above_screen: false,
        };
    }
    ConversationInput {
        document: panel.conversation().current(),
        inactive: None,
        menu_is_above_screen: panel
            .conversation()
            .screen_read()
            .is_some_and(|read| read.menu_is_above_screen),
    }
}

pub(in crate::app) fn current_conversation_doc(
    panel: &Panel,
    sync: &SyncController,
    panel_id: PanelId,
) -> Option<Arc<ConversationDocument>> {
    current_conversation_input(panel, sync, panel_id).document
}

pub(in crate::app) fn queued_questions_are_current(
    board: &horizon_core::Board,
    sync: &SyncController,
    panel_id: PanelId,
    composer: &ComposerWidgetState,
    doc: Option<&ConversationDocument>,
) -> bool {
    let Some(doc) = doc else {
        return false;
    };
    let Some(Block {
        id,
        body: BlockBody::Question(question),
    }) = doc.blocks.last()
    else {
        return false;
    };
    if let Some((node, remote)) = sync.remote_panel_key(panel_id) {
        return !sync.is_remote_model_read_only(&node)
            && sync
                .subscriber()
                .and_then(|sub| sub.queued_question_generation(&node, &remote, doc))
                .is_some_and(|generation| composer.can_open_questions(*id, generation, question));
    }
    !sync.is_mirror_panel(panel_id)
        && composer.can_open_questions(*id, 0, question)
        && board.panel(panel_id).is_some_and(|panel| {
            panel
                .terminal()
                .is_some_and(|terminal| panel.conversation().is_settled(terminal))
        })
}

/// Resolve `(process_life, alternate_screen)` for a conversation panel.
///
/// When `conversation-v1` streams a remote document from the home, the home
/// publisher only emits `Document` for a live, non-alt-screen agent (an exited
/// or alternate-screen agent emits `ConversationFallback` instead).
pub(super) fn panel_process_life_and_alt_screen(
    panel: &Panel,
    remote_conversation_with_doc: bool,
    prefer_terminal: bool,
) -> (AgentProcessLife, bool) {
    if remote_conversation_with_doc {
        return (AgentProcessLife::Alive, false);
    }
    if prefer_terminal && let Some(terminal) = panel.terminal() {
        return (
            AgentProcessLife::from_terminal(terminal),
            terminal.mode().contains(TermMode::ALT_SCREEN),
        );
    }
    (
        panel.conversation().process_life(),
        panel.conversation().is_alternate_screen(),
    )
}

/// A mirror's terminal grid can lag the conversation stream during an exit or restart.
pub(super) fn inactive_mirror_state(remote: Option<ConversationFallback>) -> Option<PanelAgentState> {
    match remote {
        Some(ConversationFallback::AgentExited) => Some(PanelAgentState::Exited),
        Some(ConversationFallback::NotBuiltYet | ConversationFallback::Unavailable) => Some(PanelAgentState::Starting),
        _ => None,
    }
}

/// Derive the live effective [`PanelAgentState`] for `panel_id` at `now`,
/// using the synced remote document for away panels and the local source for
/// local panels. An agent that draws its own full screen says itself what it does.
pub(in crate::app) fn live_panel_agent_state_from_board(
    board: &horizon_core::Board,
    sync: &SyncController,
    panel_id: PanelId,
    now: Instant,
) -> Option<PanelAgentState> {
    let turn = board.panel(panel_id)?.terminal().and_then(Terminal::reported_turn);
    agent_state_from_board(board, sync, panel_id, turn, now)
}

/// The same from the screen alone. A full-screen agent is then on its own screen in each state, for a caller that reads
/// or writes its conversation.
pub(in crate::app) fn screen_agent_state_from_board(
    board: &horizon_core::Board,
    sync: &SyncController,
    panel_id: PanelId,
    now: Instant,
) -> Option<PanelAgentState> {
    agent_state_from_board(board, sync, panel_id, None, now)
}

fn agent_state_from_board(
    board: &horizon_core::Board,
    sync: &SyncController,
    panel_id: PanelId,
    turn: Option<ReportedTurn>,
    now: Instant,
) -> Option<PanelAgentState> {
    let panel = board.panel(panel_id)?;
    let remote_conversation_active = sync.remote_panel_key(panel_id).is_some()
        && sync.subscriber().is_some_and(SyncSubscriber::hub_supports_conversation);
    let input = current_conversation_input(panel, sync, panel_id);
    if let Some(state) = input.inactive {
        return Some(state);
    }
    let current_doc = input.document.clone();
    let (process_life, alternate_screen) =
        panel_process_life_and_alt_screen(panel, remote_conversation_active && current_doc.is_some(), true);
    let raw_state = derive_agent_state_with_status(
        current_doc.as_deref(),
        process_life,
        alternate_screen,
        panel.agent_status(),
    )
    .with_reported_turn(turn);
    Some(panel.stop_guard().effective_agent_state(
        input.state_for_write(raw_state),
        panel.agent_status(),
        active_status_text(current_doc.as_deref()),
        now,
    ))
}
