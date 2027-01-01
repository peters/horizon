//! Grok sends no event when the person answers a permission request. Its title says so.

use super::super::{Attention, AttentionBoard};
use crate::agent_work::{HookEvent, TurnLedger};

const ASKS: &str = "\u{26A0} Action required - \u{2834} - wait\u{2026} - Run the tests - grok";
const WORKS: &str = "\u{2838} - wait\u{2026} - Run the tests - grok";
const RESTS: &str = "Run the tests - grok";

fn hear(ledger: &mut TurnLedger, at: i64, name: &str, fields: serde_json::Value) {
    let mut event = serde_json::json!({"session_id": "s1", "prompt_id": "p1", "hook_event_name": name});
    let (Some(event_fields), serde_json::Value::Object(extra)) = (event.as_object_mut(), fields) else {
        panic!("the fields of an event are an object");
    };
    event_fields.extend(extra);
    let event: HookEvent = serde_json::from_value(event).expect("hook event");
    ledger.apply(&event, at);
}

/// A turn whose tool calls wait for a permission.
fn asking(calls: &[&str]) -> (AttentionBoard, TurnLedger) {
    let mut ledger = TurnLedger::default();
    hear(&mut ledger, 100, "UserPromptSubmit", serde_json::json!({}));
    for call in calls {
        let tool = serde_json::json!({"tool_name": "run_terminal_command", "tool_use_id": call});
        hear(&mut ledger, 200, "PreToolUse", tool);
    }
    let notification = serde_json::json!({"notification_type": "permission_prompt"});
    hear(&mut ledger, 300, "Notification", notification);
    let mut board = AttentionBoard::default();
    board.observe_ledger("p", &ledger, 300);
    assert_eq!(board.state("p"), Attention::NeedsYou);
    (board, ledger)
}

#[test]
fn the_title_of_grok_ends_the_wait_after_an_answer_and_opens_it_for_the_next_request() {
    let (mut board, mut ledger) = asking(&["call-1", "call-2"]);
    let first = board.prompt_number("p");
    assert!(!board.observe_grok_title("p", ASKS, 400));
    assert_eq!(board.state("p"), Attention::NeedsYou);

    assert!(board.observe_grok_title("p", WORKS, 900));
    assert_eq!(board.state("p"), Attention::Working);
    board.observe_ledger("p", &ledger, 1_000);
    assert_eq!(board.state("p"), Attention::Working, "the same ledger again");

    assert!(board.observe_grok_title("p", ASKS, 1_200), "the other call asks");
    assert_eq!(board.state("p"), Attention::NeedsYou);
    assert!(board.prompt_number("p") > first, "another request");

    for call in ["call-1", "call-2"] {
        let tool = serde_json::json!({"tool_name": "run_terminal_command", "tool_use_id": call});
        hear(&mut ledger, 2_000, "PostToolUse", tool);
    }
    board.observe_ledger("p", &ledger, 2_000);
    assert_eq!(board.state("p"), Attention::Working);
}

#[test]
fn a_title_that_never_named_the_request_does_not_answer_it() {
    let (mut board, _) = asking(&["call-1"]);
    for title in [WORKS, RESTS, "", "Action required - grok", "\u{26A0} Action required!"] {
        assert!(!board.observe_grok_title("p", title, 400), "{title:?}");
        assert!(!board.observe_grok_title("p", WORKS, 500), "{title:?}");
        assert_eq!(board.state("p"), Attention::NeedsYou, "{title:?}");
    }
    board.observe_grok_title("p", ASKS, 600);
    assert!(!board.observe_grok_title("p", RESTS, 700), "a title at rest is no work");
    assert_eq!(board.state("p"), Attention::NeedsYou);
}
