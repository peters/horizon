//! Waits that Claude Code reports only through its `Notification` hook.
//!
//! In auto mode, Claude Code can ask for a permission without a `PermissionRequest` event. It then sends a
//! `Notification` event when the prompt has waited for about six seconds.

use serde::Deserialize;

use super::{BlockedCause, BlockedKind, HookEvent, TurnLedger};
use crate::agent_work::TurnState;

/// The `notification_type` values that mean that the open turn waits for the person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitNotification {
    /// A tool waits for an approval.
    PermissionPrompt,
    /// A notice of the program waits for a key.
    AgentNeedsInput,
}

impl TurnLedger {
    /// Blocks a working turn on the tool calls that are open. The event names no tool call, so the turn stays
    /// blocked until each of these calls ends.
    ///
    /// The event arrives late. It changes nothing when another event already announced the wait, or when no
    /// tool call is open because the person answered the prompt.
    pub(super) fn block_on_notification(&mut self, event: &HookEvent) -> bool {
        let Some(notification) = event.notification_type else {
            return false;
        };
        if self.state != TurnState::Working {
            return false;
        }
        let waiting = self.calls_that_can_wait();
        if waiting.is_empty() {
            return false;
        }
        let cause = match notification {
            WaitNotification::PermissionPrompt => BlockedCause::Permission,
            WaitNotification::AgentNeedsInput => BlockedCause::Question,
        };
        for id in waiting {
            self.block_on(Some(&id), cause, BlockedKind::TerminalPrompt);
        }
        true
    }

    /// The open calls without the calls that run a sub-agent. Such a call stays open while the tools of the
    /// sub-agent ask, so it counts only when no other call is open.
    fn calls_that_can_wait(&self) -> Vec<String> {
        let ids = |with_agents: bool| -> Vec<String> {
            self.open_tool_uses
                .iter()
                .filter(|(_, tool)| with_agents || !matches!(tool.as_str(), "Agent" | "Task"))
                .map(|(id, _)| id.clone())
                .collect()
        };
        let tools = ids(false);
        if tools.is_empty() { ids(true) } else { tools }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Turn {
        ledger: TurnLedger,
        now_millis: i64,
    }

    impl Turn {
        fn started() -> Self {
            let mut turn = Self {
                ledger: TurnLedger::default(),
                now_millis: 0,
            };
            turn.send("UserPromptSubmit", json!({}));
            turn
        }

        fn send(&mut self, name: &str, fields: serde_json::Value) {
            let mut event = json!({"session_id": "session", "prompt_id": "prompt", "hook_event_name": name});
            let serde_json::Value::Object(fields) = fields else {
                panic!("the fields of an event are an object");
            };
            event.as_object_mut().expect("event").extend(fields);
            self.now_millis += 1000;
            self.ledger
                .apply(&serde_json::from_value(event).expect("hook event"), self.now_millis);
        }

        fn tool(&mut self, event: &str, tool: &str, id: &str) {
            self.send(event, json!({"tool_name": tool, "tool_use_id": id}));
        }

        fn notify(&mut self, kind: &str) {
            self.send(
                "Notification",
                json!({"message": "Claude needs your permission", "notification_type": kind}),
            );
        }
    }

    #[test]
    fn a_prompt_without_a_permission_event_blocks_the_turn_until_its_tool_ends() {
        for (kind, cause) in [
            ("permission_prompt", BlockedCause::Permission),
            ("agent_needs_input", BlockedCause::Question),
        ] {
            for end in ["PostToolUse", "PostToolUseFailure"] {
                let mut turn = Turn::started();
                turn.tool("PreToolUse", "Bash", "bash-1");
                turn.notify(kind);
                assert_eq!(turn.ledger.state, TurnState::Blocked, "{kind}");
                assert_eq!(turn.ledger.blocked_cause(), Some(cause));
                assert_eq!(turn.ledger.blocked_kind(), Some(BlockedKind::TerminalPrompt));
                assert!(!turn.ledger.has_parallel_calls_while_blocked());
                turn.tool(end, "Bash", "bash-1");
                assert_eq!(turn.ledger.state, TurnState::Working, "{kind} {end}");
                assert_eq!(turn.ledger.blocked_kind(), None);
                turn.send("Stop", json!({}));
                assert_eq!(turn.ledger.state, TurnState::Finished);
            }
        }
    }

    #[test]
    fn a_late_notification_does_not_block_an_answered_or_closed_turn() {
        let mut turn = Turn::started();
        turn.notify("permission_prompt");
        assert_eq!(turn.ledger.state, TurnState::Working, "no tool call is open");
        turn.tool("PreToolUse", "Bash", "bash-1");
        turn.tool("PostToolUse", "Bash", "bash-1");
        let answered = turn.ledger.clone();
        turn.notify("permission_prompt");
        assert_eq!(turn.ledger, answered, "the person answered before");
        turn.send("Stop", json!({}));
        let finished = turn.ledger.clone();
        turn.notify("permission_prompt");
        turn.notify("agent_needs_input");
        assert_eq!(turn.ledger, finished);
        turn.send(
            "Notification",
            json!({"prompt_id": "other", "notification_type": "permission_prompt"}),
        );
        assert_eq!(turn.ledger, finished);
    }

    #[test]
    fn a_notification_keeps_a_wait_that_another_event_announced() {
        let mut turn = Turn::started();
        turn.tool("PreToolUse", "Bash", "bash-1");
        turn.send("PermissionRequest", json!({"tool_name": "Bash"}));
        let blocked = turn.ledger.clone();
        assert_eq!(blocked.blocked_kind(), Some(BlockedKind::PermissionRequest));
        turn.notify("permission_prompt");
        assert_eq!(turn.ledger, blocked);
    }

    #[test]
    fn a_notification_of_another_type_changes_nothing() {
        let mut turn = Turn::started();
        turn.tool("PreToolUse", "Bash", "bash-1");
        let working = turn.ledger.clone();
        for kind in ["idle_prompt", "auth_success", "agent_completed", "a_new_type"] {
            turn.notify(kind);
        }
        turn.send("Notification", json!({"notification_type": {"unexpected": true}}));
        turn.send("Notification", json!({}));
        assert_eq!(turn.ledger, working);
    }

    #[test]
    fn a_prompt_of_a_sub_agent_does_not_wait_for_the_end_of_the_sub_agent() {
        let mut turn = Turn::started();
        turn.tool("PreToolUse", "Agent", "agent-1");
        turn.tool("PreToolUse", "Bash", "bash-1");
        turn.notify("permission_prompt");
        assert_eq!(turn.ledger.state, TurnState::Blocked);
        assert!(turn.ledger.has_parallel_calls_while_blocked());
        turn.tool("PostToolUse", "Bash", "bash-1");
        assert_eq!(turn.ledger.state, TurnState::Working);
        turn.notify("permission_prompt");
        assert_eq!(turn.ledger.state, TurnState::Blocked, "the call of the sub-agent asks");
        turn.tool("PostToolUse", "Agent", "agent-1");
        assert_eq!(turn.ledger.state, TurnState::Working);
    }

    #[test]
    fn a_prompt_with_parallel_calls_blocks_until_each_of_them_ends() {
        let mut turn = Turn::started();
        turn.tool("PreToolUse", "Bash", "bash-1");
        turn.tool("PreToolUse", "WebFetch", "fetch-1");
        turn.notify("permission_prompt");
        assert!(turn.ledger.has_parallel_calls_while_blocked());
        turn.tool("PostToolUse", "WebFetch", "fetch-1");
        assert_eq!(turn.ledger.state, TurnState::Blocked);
        turn.tool("PostToolUse", "Bash", "bash-1");
        assert_eq!(turn.ledger.state, TurnState::Working);
    }
}
