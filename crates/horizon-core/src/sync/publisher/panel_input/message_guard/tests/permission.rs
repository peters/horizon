//! **Allow** and **Deny** of a hook prompt against the live screen of the home (SYNC-28).
use super::*;
use crate::panel::conversation::permission_decision::{
    LiveAgentScreen, PERMISSION_NEEDS_TERMINAL, PERMISSION_NOT_SHOWN, PERMISSION_PROMPT_CLOSED,
};

const CODEX_COMMAND: &str = screen!("terminal/codex-perm-command-open");
const AGY_AMEND: &str = screen!("agy-1-6-2-command-amend");

fn decide(decision: PromptDecision) -> ClientInput {
    ClientInput {
        payload: Some(ClientInputPayload::PromptAction(PromptAction {
            prompt_id: "hook-1".into(),
            decision: decision as i32,
            reply_text: String::new(),
        })),
        ..raw(b"", false)
    }
}

fn hooked(kind: PanelKind, screen: &str) -> Home {
    let mut home = Home::new(kind, &screen.replace("\\x1b", "\x1b"));
    home.panel.active_prompt = Some(SyncActivePrompt {
        prompt_id: "hook-1".into(),
        label: "Approve agent action?".into(),
        approve_bytes: b"1".to_vec(),
        reject_bytes: b"\x1b".to_vec(),
    });
    home
}

#[test]
fn sync_decision_answers_the_open_permission_prompt() {
    for (kind, screen) in [
        (PanelKind::Claude, CLAUDE_COMMAND),
        (PanelKind::Claude, CLAUDE_EDIT),
        (PanelKind::Codex, CODEX_COMMAND),
        (PanelKind::Agy, AGY_COMMAND),
    ] {
        for (decision, key) in [(PromptDecision::Approve, b"1"), (PromptDecision::Reject, b"\x1b")] {
            let mut home = hooked(kind, screen);
            assert_eq!(home.input(&decide(decision)), Ok(()), "{kind:?} {decision:?}");
            assert_eq!(home.writes(), key, "{kind:?} {decision:?}");
        }
    }
}

/// The hook can still say "permission" when the person has answered in the terminal, or when a question opened.
#[test]
fn sync_decision_without_an_open_permission_prompt_sends_no_key() {
    for (kind, screen) in [
        (PanelKind::Claude, IDLE),
        (PanelKind::Claude, CLAUDE_FIELD),
        (PanelKind::Claude, CLAUDE_MULTI),
        (PanelKind::Codex, CODEX_FIELD),
        (PanelKind::Codex, CODEX_FORM),
        (PanelKind::Agy, AGY_FIELD),
        (PanelKind::Agy, AGY_QUESTION),
    ] {
        for decision in [PromptDecision::Approve, PromptDecision::Reject] {
            let mut home = hooked(kind, screen);
            assert_eq!(
                home.input(&decide(decision)),
                refused(PERMISSION_PROMPT_CLOSED),
                "{kind:?} {decision:?}"
            );
            assert_eq!(home.writes(), b"");
        }
    }
}

#[test]
fn sync_decision_reads_the_screen_again_for_each_click() {
    let mut home = hooked(PanelKind::Claude, CLAUDE_COMMAND);
    assert_eq!(home.input(&decide(PromptDecision::Approve)), Ok(()));
    home.show(CLAUDE_FIELD);
    assert_eq!(
        home.input(&decide(PromptDecision::Approve)),
        refused(PERMISSION_PROMPT_CLOSED)
    );
    assert_eq!(home.writes(), b"1");
}

/// The agent went on to another request before the click arrived. The away device showed the first one.
#[test]
fn sync_decision_never_answers_another_menu_than_the_published_one() {
    for decision in [PromptDecision::Approve, PromptDecision::Reject] {
        let mut home = hooked(PanelKind::Claude, CLAUDE_COMMAND);
        home.panel.prompt_menu = Some(shown_menu(CLAUDE_COMMAND));
        assert_ne!(home.panel.prompt_menu, Some(shown_menu(CLAUDE_EDIT)));
        home.show(CLAUDE_EDIT);
        assert_eq!(home.input(&decide(decision)), refused(PERMISSION_PROMPT_CLOSED));
        assert_eq!(home.writes(), b"");
        home.show(CLAUDE_COMMAND);
        assert_eq!(home.input(&decide(decision)), Ok(()));
    }
}

/// The first menu closed, and an equal menu opened under its own ID before the click arrived.
#[test]
fn sync_decision_for_a_closed_prompt_never_answers_an_equal_menu() {
    for decision in [PromptDecision::Approve, PromptDecision::Reject] {
        let mut home = hooked(PanelKind::Claude, CLAUDE_COMMAND);
        home.panel.prompt_menu = Some(shown_menu(CLAUDE_COMMAND));
        home.panel.active_prompt.as_mut().expect("prompt").prompt_id = "hook-2".into();
        let now = home.now;
        let answer = evaluate_panel_input(&decide(decision), Some(&home.panel), 1_000, &mut home.held, false, now);
        assert_eq!(answer.outcome, InputOutcome::PromptStale);
        assert_eq!(home.writes(), b"");
    }
}

fn shown_menu(screen: &str) -> u64 {
    let home = hooked(PanelKind::Claude, screen);
    let terminal = home.panel.terminal.as_ref().expect("terminal");
    let live = LiveAgentScreen::read(horizon_conversation::AgentKind::Claude, terminal);
    let prompt = crate::active_permission(live.document.as_ref()).expect("open prompt");
    crate::permission_menu(prompt)
}

/// The first row of this form is a text field, so its digit does not permit the command.
#[test]
fn sync_allow_without_a_plain_yes_leaves_the_choice_to_the_terminal() {
    let mut home = hooked(PanelKind::Agy, AGY_AMEND);
    assert_eq!(
        home.input(&decide(PromptDecision::Approve)),
        refused(PERMISSION_NEEDS_TERMINAL)
    );
    assert_eq!(home.writes(), b"");
    assert_eq!(home.input(&decide(PromptDecision::Reject)), Ok(()));
    assert_eq!(home.writes(), b"\x1b");
}

/// An away device gets no new way to allow a tool of an MCP server: the card stays on the home, and the notice does
/// not show the request.
#[test]
fn sync_allow_of_a_tool_of_a_server_leaves_the_choice_to_the_terminal() {
    for screen in [
        screen!("claude-2-1-358-mcp-prompt-described"),
        screen!("claude-2-1-358-mcp-prompt-plain"),
        screen!("claude-2-1-358-web-search-prompt-60-columns"),
    ] {
        let mut home = hooked(PanelKind::Claude, screen);
        assert_eq!(
            home.input(&decide(PromptDecision::Approve)),
            refused(PERMISSION_NOT_SHOWN)
        );
        assert_eq!(home.writes(), b"");
        assert_eq!(home.input(&decide(PromptDecision::Reject)), Ok(()));
        assert_eq!(home.writes(), b"\x1b");
    }
}

/// An agent without measured keys has no prompt bytes. A click from an older device must not reach it.
#[test]
fn sync_decision_for_an_unmeasured_agent_sends_no_key() {
    for decision in [PromptDecision::Approve, PromptDecision::Reject] {
        let mut home = hooked(PanelKind::OpenCode, CLAUDE_COMMAND);
        let prompt = home.panel.active_prompt.as_mut().expect("prompt");
        prompt.approve_bytes.clear();
        prompt.reject_bytes.clear();
        let result = evaluate_panel_input(
            &decide(decision),
            Some(&home.panel),
            1_000,
            &mut home.held,
            false,
            home.now,
        );
        assert_eq!(result.outcome, InputOutcome::PromptStale);
        assert_eq!(home.writes(), b"");
    }
}
