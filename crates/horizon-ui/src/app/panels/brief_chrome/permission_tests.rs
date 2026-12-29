//! **Allow**, **Deny** and the reply of a hook prompt in the row below a local panel (SYNC-28).
use std::time::{Duration, Instant};

use horizon_core::agent_work::BlockedCause;
use horizon_core::sync::SyncPromptDecision;
use horizon_core::{Panel, PanelContent, PanelKind, PanelView, Terminal, TerminalSpawnOptions};

use super::{Config, HorizonApp, PanelId, PromptDispatchTarget, SyncPromptAction};
use crate::app::test_support::test_app;

const COMMAND: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-command-60-columns.txt");
const PLAN: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/claude-perm-plan-approval.txt");
const SERVER_TOOL: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-358-mcp-prompt-described.txt");
const FIELD: &str = "⏺ All done.\n\n────────────────────\n❯\u{a0}\n────────────────────\n  ? for shortcuts\n";
const TRANSCRIPT_VIEW: &str =
    "⏺ Bash(make tide)\n  ⎿  Waiting…\n\n────────────────────\n  dialog waiting · Showing detailed transcript\n";
const QUESTION: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/q1-single-two-options.txt");
const CUT_MENU: &str = " Do you want to proceed?\n ❯ 1. Yes\n ↑ 12 more lines\n tab to amend · esc to cancel\n";
const DRAFT_BELOW_MENU: &str = "⏺ Bash(make tide)\n  ⎿  Waiting…\n\n────────────────────\n Bash command\n\n   make tide\n\n \
    Do you want to proceed?\n   1. Yes\n   2. No\n\n Send or clear your message to answer · ctrl+s to stash\n\
    ────────────────────\n❯\u{a0}half a sentence\n────────────────────\n  ⏸ manual mode on\n";

/// The byte that the test types after the click. The agent reads nothing after it.
const END: &str = "~";

/// Clicks a button of a permission prompt. Returns the first `reads` bytes that the agent gets, and the notice.
fn click(kind: PanelKind, screen: &str, decision: SyncPromptDecision, reads: usize) -> (String, Option<String>) {
    let (keys, notice, _) = answer(kind, screen, (BlockedCause::Permission, decision, ""), reads);
    (keys, notice)
}

/// Answers a hook prompt while a live agent shows `screen`. The agent keeps the first `reads` bytes of its input.
/// Returns these bytes, the notice and the text in the reply field.
fn answer(
    kind: PanelKind,
    screen: &str,
    (cause, decision, reply_text): (BlockedCause, SyncPromptDecision, &str),
    reads: usize,
) -> (String, Option<String>, String) {
    let (directory, mut app) = test_app();
    let ctx = egui::Context::default();
    let workspace = app.board.create_workspace("Studio");
    let rows = screen.replace("\\x1b", "\x1b").trim_end().replace('\n', "\r\n");
    std::fs::write(directory.path().join("screen"), rows).expect("screen");
    let agent =
        format!("stty -echo raw; cat screen; dd bs=1 count={reads} of=keys 2>/dev/null; mv keys done; sleep 30");
    let terminal = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), agent],
        cwd: Some(directory.path().to_path_buf()),
        rows: 60,
        cols: 200,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 200,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("agent");
    let id = PanelId(41);
    let mut panel = Panel::from_content(id, workspace, kind, PanelContent::Terminal(terminal));
    panel.set_view(PanelView::Terminal);
    app.board.panels.push(panel);
    app.board.workspace_mut(workspace).expect("workspace").add_panel(id);
    let terminal = |app: &HorizonApp, use_it: &dyn Fn(&Terminal) -> bool| {
        use_it(app.board.panel(id).and_then(Panel::terminal).expect("terminal"))
    };
    let last_row = strip_ansi(screen.trim_end().lines().last().expect("row"));
    wait_until("the agent shows its screen", || {
        terminal(&app, &|terminal| terminal.last_lines_text(60).contains(last_row.trim()))
    });
    let prompt = Config::sync_active_prompt_for_attention(kind, "p1", 1, 0, Some(cause));
    let action = SyncPromptAction {
        prompt_id: prompt.prompt_id.clone(),
        decision: decision as i32,
        reply_text: reply_text.into(),
    };
    HorizonApp::dispatch_panel_prompt_action(&mut app, id, PromptDispatchTarget::Local(prompt), action, &ctx);
    terminal(&app, &|terminal| {
        terminal.write_input(END.as_bytes());
        true
    });
    let done = directory.path().join("done");
    wait_until("the agent reads its input", || done.exists());
    let keys = std::fs::read_to_string(done).expect("keys");
    let notice = app.sync.notice_text().map(str::to_owned);
    (keys, notice, app.sync.prompt_reply_draft_mut(id).clone())
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(10), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The text of a fixture row without its colours. A fixture has the escape byte or its name.
fn strip_ansi(row: &str) -> String {
    let row = row.replace("\\x1b", "\x1b");
    let mut parts = row.split("\x1b[");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |text, part| {
        text + part.split_once('m').map_or("", |(_, rest)| rest)
    })
}

#[test]
fn local_permission_buttons_answer_the_live_prompt() {
    for (screen, decision, key) in [
        (COMMAND, SyncPromptDecision::Approve, "1"),
        (COMMAND, SyncPromptDecision::Reject, "\x1b"),
        (PLAN, SyncPromptDecision::Approve, "2"),
        (PLAN, SyncPromptDecision::Reject, "\x1b"),
    ] {
        assert_eq!(
            click(PanelKind::Claude, screen, decision, 2),
            (format!("{key}{END}"), None)
        );
    }
}

#[test]
fn local_permission_buttons_send_no_key_after_the_prompt_closed() {
    for decision in [SyncPromptDecision::Approve, SyncPromptDecision::Reject] {
        let (keys, notice) = click(PanelKind::Claude, FIELD, decision, 1);
        assert_eq!(keys, END);
        assert_eq!(
            notice.as_deref(),
            Some("No key was sent: the permission prompt is no longer open.")
        );
    }
}

#[test]
fn local_permission_buttons_never_say_closed_while_another_view_covers_the_prompt() {
    for screen in [TRANSCRIPT_VIEW, CUT_MENU] {
        for decision in [SyncPromptDecision::Approve, SyncPromptDecision::Reject] {
            let (keys, notice) = click(PanelKind::Claude, screen, decision, 1);
            assert_eq!(keys, END, "{screen}");
            assert_eq!(
                notice.as_deref(),
                Some("No key was sent: the terminal does not show the permission prompt now; choose in the terminal.")
            );
        }
    }
}

/// The message field has the keyboard, so a key would go into the text of the person.
#[test]
fn local_permission_buttons_send_no_key_into_a_draft_below_the_menu() {
    for decision in [SyncPromptDecision::Approve, SyncPromptDecision::Reject] {
        let (keys, notice) = click(PanelKind::Claude, DRAFT_BELOW_MENU, decision, 1);
        assert_eq!(keys, END);
        assert_eq!(
            notice.as_deref(),
            Some("No key was sent: the message field holds text. Send or clear the text in the message field first.")
        );
    }
}

/// The row names neither the tool of the server nor its arguments, so its **Allow** gives no permission.
#[test]
fn local_allow_of_a_tool_of_a_server_leaves_the_choice_to_the_terminal() {
    let (keys, notice) = click(PanelKind::Claude, SERVER_TOOL, SyncPromptDecision::Approve, 1);
    assert_eq!(keys, END);
    assert_eq!(
        notice.as_deref(),
        Some("No key was sent: this notice does not show the whole request; choose in the terminal.")
    );
    let (keys, notice) = click(PanelKind::Claude, SERVER_TOOL, SyncPromptDecision::Reject, 2);
    assert_eq!((keys, notice), (format!("\x1b{END}"), None));
}

/// The view takes no text, so the reply would be lost. The person finds it in its row again.
#[test]
fn local_reply_stays_in_its_row_while_another_view_covers_the_question() {
    let reply = (BlockedCause::Question, SyncPromptDecision::ReplyText, "north bed");
    let (keys, notice, field) = answer(PanelKind::Claude, TRANSCRIPT_VIEW, reply, 1);
    assert_eq!((keys.as_str(), field.as_str()), (END, "north bed"));
    assert_eq!(
        notice.as_deref(),
        Some("No key was sent: the terminal does not show the prompt now; answer in the terminal.")
    );

    let sent = answer(PanelKind::Claude, QUESTION, reply, "north bed~".len());
    assert_eq!(sent, (format!("north bed{END}"), None, String::new()));
}
