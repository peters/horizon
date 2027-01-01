//! What the board says about the turn of an agent that draws its own full screen (SYNC-252).

use super::super::AttentionBoard;
use crate::agent_work::{HookEvent, TurnLedger};
use crate::terminal::{ReportedTurn, TurnReport};

fn report(turn: ReportedTurn, updated_at_millis: i64) -> TurnReport {
    TurnReport {
        turn,
        updated_at_millis,
    }
}

#[test]
fn the_report_follows_the_hooks_and_the_title_and_is_absent_before_the_first_hook() {
    let mut board = AttentionBoard::default();
    let mut ledger = TurnLedger::default();
    board.observe_ledger("p", &ledger, 50);
    assert_eq!(board.turn_report("p"), None, "a ledger without an event");
    assert_eq!(board.turn_report("other"), None);

    let mut hear = |board: &mut AttentionBoard, at: i64, name: &str, notification: Option<&str>| {
        let event: HookEvent = serde_json::from_value(serde_json::json!({
            "session_id": "s1", "prompt_id": "p1", "hook_event_name": name, "notification_type": notification,
            "source": (name == "SessionStart").then_some("startup"),
            "tool_name": (name == "PreToolUse").then_some("run_terminal_command"),
            "tool_use_id": (name == "PreToolUse").then_some("call-1"),
        }))
        .expect("hook event");
        ledger.apply(&event, at);
        board.observe_ledger("p", &ledger, at);
    };
    hear(&mut board, 100, "SessionStart", None);
    assert_eq!(board.turn_report("p"), Some(report(ReportedTurn::Rests, 100)));
    hear(&mut board, 200, "UserPromptSubmit", None);
    assert_eq!(board.turn_report("p"), Some(report(ReportedTurn::Works, 200)));
    hear(&mut board, 250, "PreToolUse", None);
    hear(&mut board, 300, "Notification", Some("permission_prompt"));
    assert_eq!(board.turn_report("p"), Some(report(ReportedTurn::Asks, 300)));

    board.observe_grok_title("p", "\u{26A0} Action required - grok", 400);
    board.observe_grok_title("p", "\u{2838} - wait - grok", 500);
    assert_eq!(
        board.turn_report("p"),
        Some(report(ReportedTurn::Works, 300)),
        "the person answered"
    );
    hear(&mut board, 600, "Stop", None);
    assert_eq!(board.turn_report("p"), Some(report(ReportedTurn::Rests, 600)));
}
