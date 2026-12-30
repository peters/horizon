//! **Allow** and **Deny** of a hook prompt against the live screen of the home (SYNC-28).
use super::transcript_view::claude_view_with_box;
use super::*;
use crate::panel::conversation::permission_decision::{
    LiveAgentScreen, PERMISSION_BELOW_DRAFT, PERMISSION_NEEDS_TERMINAL, PERMISSION_NOT_SHOWN, PERMISSION_PROMPT_CLOSED,
    PERMISSION_PROMPT_OUT_OF_VIEW,
};

pub(super) const CODEX_COMMAND: &str = screen!("terminal/codex-perm-command-open");
const AGY_AMEND: &str = screen!("agy-1-6-2-command-amend");
const CODEX_BUSY: &str = screen!("terminal/codex-streaming-busy");

/// The approved command runs.
const CLAUDE_RUNS: &str = concat!(
    "⏺ Bash(make tide)\n  ⎿  part 1 of 3 ready\n     (ctrl+b to run in background)\n\n",
    "✻ Working… (8s · ↓ 5 tokens)\n\n",
    "────────────────────────────────────────\n",
    "❯\u{a0}\n",
    "────────────────────────────────────────\n",
    "  ⏸ manual mode on · esc to interrupt\n"
);
const CODEX_RUNS: &str = concat!(
    "• Running make tide\n\n",
    "• Working (8s • esc to interrupt)\n\n\n",
    "› \x1b[2mAsk Codex to do anything\x1b[0m\n\n  gpt-5.5 low · /work\n"
);

pub(super) const CLAUDE_TRANSCRIPT_VIEW: &str = concat!(
    "⏺ Bash(make tide)\n  ⎿  Waiting…\n\n",
    "────────────────────────────────────────\n",
    "  dialog waiting · Showing detailed transcript · ctrl+o to toggle\n"
);
/// The slashes go to the end of a panel of 200 columns.
pub(super) const CODEX_TRANSCRIPT_VIEW: &str = concat!(
    "\x1b[?1049h/ T R A N S C R I P T",
    " / / / / / / / / / / / / / / / / / / / / / / / / / / / / / /",
    " / / / / / / / / / / / / / / / / / / / / / / / / / / / / / /",
    " / / / / / / / / / / / / / / / / / / / / / / / / / / / / /\n\n",
    "• Running make tide\n"
);
pub(super) const CLAUDE_CUT_MENU: &str =
    " Do you want to proceed?\n ❯ 1. Yes\n ↑ 12 more lines\n tab to amend · esc to cancel\n";
const CLAUDE_MENU: &str = concat!(
    "⏺ Bash(make tide)\n  ⎿  Waiting…\n\n",
    "────────────────────────────────────────\n",
    " Bash command\n\n   make tide\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n",
    " Esc to cancel · Tab to amend\n"
);
/// The same menu while the message field holds text.
const CLAUDE_DRAFT_BELOW_MENU: &str = concat!(
    "⏺ Bash(make tide)\n  ⎿  Waiting…\n\n",
    "────────────────────────────────────────\n",
    " Bash command\n\n   make tide\n\n Do you want to proceed?\n   1. Yes\n   2. No\n\n",
    " Send or clear your message to answer · ctrl+s to stash\n",
    "────────────────────────────────────────\n",
    "❯\u{a0}half a sentence\n",
    "────────────────────────────────────────\n",
    "  ⏸ manual mode on\n"
);

fn decide(decision: PromptDecision) -> ClientInput {
    answer_to("hook-1", decision)
}

fn answer_to(prompt_id: &str, decision: PromptDecision) -> ClientInput {
    ClientInput {
        payload: Some(ClientInputPayload::PromptAction(PromptAction {
            prompt_id: prompt_id.into(),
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

/// The agent can paint the menu again or go on with its work, so the prompt is not closed.
#[test]
fn sync_decision_never_answers_a_menu_that_is_only_in_the_scrollback() {
    for (kind, screen) in [
        (PanelKind::Claude, CLAUDE_COMMAND),
        (PanelKind::Claude, CLAUDE_EDIT),
        (PanelKind::Claude, CLAUDE_MENU),
        (PanelKind::Codex, CODEX_COMMAND),
        (PanelKind::Agy, AGY_COMMAND),
    ] {
        for rows in ["", "7", "◐", "The harbor has four boats."] {
            for decision in [PromptDecision::Approve, PromptDecision::Reject] {
                let mut home = hooked(kind, screen);
                home.clear_and_show(rows);
                assert!(home.input(&decide(decision)).is_err(), "{kind:?} {rows:?} {decision:?}");
                if rows.is_empty() {
                    assert_eq!(home.input(&decide(decision)), refused(PERMISSION_PROMPT_OUT_OF_VIEW));
                    assert!(home.send(PASTE).is_err(), "{kind:?}");
                }
                assert_eq!(home.writes(), b"", "{kind:?} {rows:?} {decision:?}");
                home.show(&screen.replace("\\x1b", "\x1b"));
                assert_eq!(home.input(&decide(decision)), Ok(()), "{kind:?} {rows:?} {decision:?}");
            }
        }
    }
}

/// The words "no longer open" let a device put the notice away, so they need proof.
#[test]
fn sync_decision_never_says_closed_while_another_view_covers_the_prompt() {
    let view_with_box = claude_view_with_box("");
    for (kind, open, cover) in [
        (PanelKind::Claude, CLAUDE_COMMAND, CLAUDE_TRANSCRIPT_VIEW),
        (PanelKind::Claude, CLAUDE_COMMAND, view_with_box.as_str()),
        (PanelKind::Claude, CLAUDE_COMMAND, CLAUDE_CUT_MENU),
        (PanelKind::Claude, CLAUDE_COMMAND, IDLE),
        (PanelKind::Codex, CODEX_COMMAND, CODEX_TRANSCRIPT_VIEW),
        (PanelKind::Codex, CODEX_COMMAND, IDLE),
    ] {
        for decision in [PromptDecision::Approve, PromptDecision::Reject] {
            let mut home = hooked(kind, open);
            home.panel.prompt_menu = Some(shown_menu(kind, open));
            home.show(cover);
            assert_eq!(
                home.input(&decide(decision)),
                refused(PERMISSION_PROMPT_OUT_OF_VIEW),
                "{decision:?}: {cover}"
            );
            assert_eq!(home.writes(), b"");
        }
    }
}

/// The message field has the keyboard, so a key would go into the text of the person.
#[test]
fn sync_decision_sends_no_key_into_a_draft_below_the_menu() {
    for decision in [PromptDecision::Approve, PromptDecision::Reject] {
        let mut home = hooked(PanelKind::Claude, CLAUDE_MENU);
        home.panel.prompt_menu = Some(shown_menu(PanelKind::Claude, CLAUDE_MENU));
        home.show(CLAUDE_DRAFT_BELOW_MENU);
        assert_eq!(home.input(&decide(decision)), refused(PERMISSION_BELOW_DRAFT));
        assert_eq!(home.writes(), b"");
        // The person clears the text, and the menu takes the keys again.
        home.show(CLAUDE_MENU);
        assert_eq!(home.input(&decide(decision)), Ok(()));
        assert_ne!(home.writes(), b"");
    }
}

#[test]
fn sync_decision_says_closed_while_the_approved_command_runs() {
    for (kind, open, screen) in [
        (PanelKind::Claude, CLAUDE_COMMAND, CLAUDE_RUNS),
        (PanelKind::Codex, CODEX_COMMAND, CODEX_RUNS),
        (PanelKind::Codex, CODEX_COMMAND, CODEX_BUSY),
    ] {
        for decision in [PromptDecision::Approve, PromptDecision::Reject] {
            let mut home = hooked(kind, open);
            home.panel.prompt_menu = Some(shown_menu(kind, open));
            assert_eq!(home.input(&decide(PromptDecision::Approve)), Ok(()));
            home.show(&screen.replace("\\x1b", "\x1b"));
            assert_eq!(
                home.input(&decide(decision)),
                refused(PERMISSION_PROMPT_CLOSED),
                "{decision:?}: {screen}"
            );
            assert_eq!(home.writes(), b"1");
        }
    }
}

/// The agent went on to another request before the click arrived. The away device showed the first one.
#[test]
fn sync_decision_never_answers_another_menu_than_the_published_one() {
    for decision in [PromptDecision::Approve, PromptDecision::Reject] {
        let mut home = hooked(PanelKind::Claude, CLAUDE_COMMAND);
        home.panel.prompt_menu = Some(shown_menu(PanelKind::Claude, CLAUDE_COMMAND));
        assert_ne!(home.panel.prompt_menu, Some(shown_menu(PanelKind::Claude, CLAUDE_EDIT)));
        home.show(&CLAUDE_EDIT.replace("\\x1b", "\x1b"));
        assert_eq!(home.input(&decide(decision)), refused(PERMISSION_PROMPT_CLOSED));
        assert_eq!(home.writes(), b"");
        home.show(CLAUDE_COMMAND);
        assert_eq!(home.input(&decide(decision)), Ok(()));
    }
}

/// The first menu closed, and an equal menu opened before the click arrived.
#[test]
fn sync_decision_for_a_closed_prompt_never_answers_an_equal_menu() {
    for [first, second] in crate::attention::tests::covered_prompt::ids_of_equal_menus() {
        for decision in [PromptDecision::Approve, PromptDecision::Reject] {
            let mut home = hooked(PanelKind::Claude, CLAUDE_COMMAND);
            home.panel.prompt_menu = Some(shown_menu(PanelKind::Claude, CLAUDE_COMMAND));
            let open = home.panel.active_prompt.as_mut().expect("prompt");
            open.prompt_id.clone_from(&second);
            let late = answer_to(&first, decision);
            let now = home.now;
            let answer = evaluate_panel_input(&late, Some(&home.panel), 1_000, &mut home.held, false, now);
            assert_eq!(home.writes(), b"", "{first} {second}");
            assert_eq!(answer.outcome, InputOutcome::PromptStale);
        }
    }
}

fn shown_menu(kind: PanelKind, screen: &str) -> u64 {
    let home = hooked(kind, screen);
    let terminal = home.panel.terminal.as_ref().expect("terminal");
    let agent = crate::sync::conversation::agent_kind_from_sync_panel(kind.into()).expect("agent");
    let live = LiveAgentScreen::read(agent, terminal);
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
