//! What one panel shows now, given to the attention board.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_core::{
    AgentProcessLife, AgentStatus, AttentionBoard, CONVERSATION_MIN_BUILD_INTERVAL, ConversationWorker, Panel,
    PanelKind, RepaintHook, ScreenEvidence, TerminalStateObservation, active_permission, derive_agent_state,
};

/// Gives the title of a Claude Code or Grok panel to the board, in every state
/// of the panel: a title that spins again is news for a panel that shows no work.
/// The terminal of an agent that draws its own full screen gets its turn back.
pub(super) fn observe_agent_title(states: &mut AttentionBoard, panel: &Panel, now_millis: i64) -> bool {
    if matches!(panel.kind, PanelKind::Grok | PanelKind::Pi) {
        let changed = panel.kind == PanelKind::Grok
            && states.observe_grok_title(&panel.local_id, &panel.terminal_title, now_millis);
        if let Some(terminal) = panel.terminal() {
            terminal.note_turn_report(states.turn_report(&panel.local_id));
        }
        return changed;
    }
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

pub(super) fn screen_read_hook(ctx: &egui::Context) -> RepaintHook {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

/// Asks the worker for the screen of `panel`. Answers after which time to ask again, when the read could not start.
pub(super) fn read_panel_screen(
    panel: &mut Panel,
    worker: &ConversationWorker,
    hook: &RepaintHook,
    now: Instant,
) -> Option<Duration> {
    if !panel.conversation().has_repaint_hook() {
        panel.conversation_mut().set_repaint_hook(Some(Arc::clone(hook)));
    }
    panel.update_conversation_at(worker, true, true, now);
    let delay = panel.conversation().next_rebuild_delay(now)?;
    // No delay is left when the queue of the worker is full.
    let full = delay.is_zero();
    Some(if full { CONVERSATION_MIN_BUILD_INTERVAL } else { delay })
}

pub(super) fn reconcile_panel_screen(
    states: &mut AttentionBoard,
    panel: &Panel,
    title_wait: bool,
    title_working: bool,
    (now, now_millis): (Instant, i64),
) -> bool {
    if title_wait {
        return states.reconcile_title_screen(panel, now);
    }
    // An agent without a message has nothing to report.
    let Some(doc) = (panel.conversation().current()).filter(|doc| doc.has_conversation_form) else {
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
    let read = panel.conversation().screen_read().map(|read| {
        let age = now.saturating_duration_since(read.started_at).as_millis();
        let started_at_millis = now_millis.saturating_sub(i64::try_from(age).unwrap_or(i64::MAX));
        ScreenEvidence {
            started_at_millis,
            at_millis: if observation.settled {
                now_millis
            } else {
                started_at_millis
            },
            answer_at_millis: read.answer_at_millis,
            shows_free_field: read.shows_free_field,
            menu_is_above_screen: read.menu_is_above_screen,
            dialog_waits_below_view: read.dialog_waits_below_view,
        }
    });
    let changed = read.is_some_and(|read| {
        let prompt = active_permission(Some(&doc));
        states.observe_open_prompt(&panel.local_id, observation, read, prompt, now_millis)
    });
    let screen = states.screen_over_open_prompt(&panel.local_id, observation, read);
    states.reconcile_terminal_state(&panel.local_id, screen, now_millis) || changed
}
