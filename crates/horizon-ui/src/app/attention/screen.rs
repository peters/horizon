//! What one panel shows now, given to the attention board.

use horizon_core::{
    AgentProcessLife, AgentStatus, AttentionBoard, Panel, PanelKind, TerminalStateObservation, derive_agent_state,
};

/// Gives the title of a Claude Code panel to the board, in every state of the
/// panel: a title that spins again is news for a panel that shows no work.
pub(super) fn observe_claude_title(states: &mut AttentionBoard, panel: &Panel, now_millis: i64) -> bool {
    if panel.kind != PanelKind::Claude {
        return false;
    }
    let lone_escape_at_millis = panel.terminal().and_then(horizon_core::Terminal::lone_escape_at_millis);
    states.observe_claude_title(
        &panel.local_id,
        &panel.terminal_title,
        lone_escape_at_millis,
        now_millis,
    )
}

pub(super) fn reconcile_panel_screen(
    states: &mut AttentionBoard,
    panel: &Panel,
    title_wait: bool,
    title_working: bool,
    now_millis: i64,
) -> bool {
    if title_wait {
        return states.reconcile_title_screen(panel);
    }
    let Some(doc) = panel.conversation().current() else {
        return false;
    };
    let observation = TerminalStateObservation {
        panel_state: derive_agent_state(
            Some(&doc),
            AgentProcessLife::Alive,
            panel.conversation().is_alternate_screen(),
        ),
        settled: panel.conversation_is_settled(),
        terminal_working: panel.agent_status() == AgentStatus::Working,
        title_working,
        interrupt_marker: panel.conversation().interrupt_marker(),
    };
    states.reconcile_terminal_state(&panel.local_id, observation, now_millis)
}
