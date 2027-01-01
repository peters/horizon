//! Grok hook input for the work ledger.
//!
//! Grok runs the hooks of `hooks/horizon.json` with a camelCase JSON object on
//! stdin. A prompt and the end of a turn carry a `promptId`. A tool call, a
//! notification and the end of the session carry none, so the turn of the
//! ledger decides what they belong to. Only identifiers and the folder are
//! read from the input.

use std::path::PathBuf;

use horizon_core::agent_work::{HookEvent, HookInput, TurnLedger, TurnState, WaitNotification};
use serde_json::Value;

/// The question tool of Grok, and the name that the ledger has for a question tool.
const QUESTION_TOOL: (&str, &str) = ("ask_user_question", "AskUserQuestion");

/// The fields of a Grok hook input that the ledger uses. Grok also sends the
/// event name in `hookEventName`, in another spelling.
struct GrokInput {
    event: String,
    session_id: String,
    cwd: PathBuf,
    prompt_id: Option<String>,
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    notification_type: Option<String>,
    reason: Option<String>,
    /// Only an event from inside a subagent names its type.
    from_subagent: bool,
    /// The work that runs on after the turn. Grok lists only tasks in flight.
    background_tasks: usize,
}

impl GrokInput {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            event: text("hook_event_name")?,
            session_id: text("sessionId")?,
            cwd: PathBuf::from(text("cwd")?),
            prompt_id: text("promptId"),
            tool_name: text("toolName"),
            tool_use_id: text("toolUseId"),
            notification_type: text("notificationType"),
            reason: text("reason"),
            from_subagent: value.get("subagentType").is_some_and(|kind| !kind.is_null()),
            background_tasks: value["backgroundTasks"].as_array().map_or(0, Vec::len),
        })
    }
}

/// What one Grok hook call gives to the ledger.
#[derive(Debug)]
pub(super) struct GrokCall {
    /// `None` when the event does not change the turn of the panel.
    pub(super) lifecycle: Option<HookInput>,
}

/// Reads one Grok hook input against the current ledger of the panel. Gives
/// `None` for an input without an event, a session or a folder.
pub(super) fn translate(bytes: &[u8], ledger: Option<&TurnLedger>) -> Option<GrokCall> {
    let input = GrokInput::parse(bytes)?;
    let lifecycle = lifecycle_event(&input, ledger).map(|event| HookInput {
        event,
        // The session log of Grok has another format than the logs that Horizon reads.
        transcript_path: input.cwd.clone(),
        cwd: input.cwd,
    });
    Some(GrokCall { lifecycle })
}

fn lifecycle_event(input: &GrokInput, ledger: Option<&TurnLedger>) -> Option<HookEvent> {
    if input.from_subagent {
        return None;
    }
    let turn = ledger.filter(|ledger| ledger.session_id == input.session_id);
    let last_prompt = turn.and_then(|turn| turn.prompt_id.clone());
    let open_prompt = last_prompt
        .clone()
        .filter(|_| turn.is_some_and(|turn| matches!(turn.state, TurnState::Working | TurnState::Blocked)));
    let event = |name: &str, prompt_id: Option<String>| HookEvent {
        session_id: input.session_id.clone(),
        hook_event_name: name.to_owned(),
        prompt_id,
        ..HookEvent::default()
    };
    match input.event.as_str() {
        // A Grok that runs as a command of this Grok also starts a session. The
        // ledger takes a new session only while no turn is open.
        "SessionStart" => Some(HookEvent {
            source: Some("startup".to_owned()),
            from_interactive_session: true,
            ..event("SessionStart", None)
        }),
        "UserPromptSubmit" => Some(HookEvent {
            from_interactive_session: true,
            ..event("UserPromptSubmit", input.prompt_id.clone())
        }),
        name @ ("PreToolUse" | "PostToolUse" | "PostToolUseFailure") => Some(HookEvent {
            tool_name: input.tool_name.as_deref().map(ledger_tool_name),
            tool_use_id: input.tool_use_id.clone(),
            ..event(name, last_prompt)
        }),
        "Notification" => match input.notification_type.as_deref()? {
            "permission_prompt" => Some(HookEvent {
                notification_type: Some(WaitNotification::PermissionPrompt),
                ..event("Notification", open_prompt)
            }),
            // Grok is at rest. A turn that is still open here ended without a report.
            "idle_prompt" => open_prompt.map(|prompt| event("Stop", Some(prompt))),
            _ => None,
        },
        "Stop" => match &input.prompt_id {
            Some(prompt) => Some(HookEvent {
                background_tasks: u32::try_from(input.background_tasks).ok(),
                ..event("Stop", Some(prompt.clone()))
            }),
            // The session ends, and the turn with it.
            None => open_prompt.map(|prompt| event("Interrupt", Some(prompt))),
        },
        "StopFailure" => Some(event("StopFailure", input.prompt_id.clone())),
        "StopCancelled" => Some(event("Interrupt", input.prompt_id.clone())),
        "SessionEnd" => Some(HookEvent {
            reason: input.reason.clone(),
            ..event("SessionEnd", None)
        }),
        _ => None,
    }
}

fn ledger_tool_name(tool: &str) -> String {
    let (grok, ledger) = QUESTION_TOOL;
    if tool == grok { ledger } else { tool }.to_owned()
}

#[cfg(test)]
mod tests {
    use horizon_core::agent_work::BlockedCause;
    use serde_json::json;

    use super::*;

    /// A panel of Grok. Its events have the fields that Grok 1.0.122 sends.
    #[derive(Default)]
    struct GrokPanel {
        ledger: TurnLedger,
        now: i64,
    }

    impl GrokPanel {
        fn hear(&mut self, event: &str, fields: &Value) -> Option<HookInput> {
            let mut input = json!({
                "hookEventName": "in_snake_case", "hook_event_name": event, "sessionId": "s1", "session_id": "s1",
                "cwd": "/work", "workspaceRoot": "/work", "transcriptPath": "/home/u/.grok/sessions/s1/updates.jsonl",
                "permissionMode": "default", "prompt": "a secret prompt", "timestamp": "2027-01-01T12:00:00Z",
            });
            let (Some(input_fields), Some(extra)) = (input.as_object_mut(), fields.as_object()) else {
                panic!("the input is an object");
            };
            input_fields.extend(extra.clone());
            self.now += 1_000;
            let bytes = serde_json::to_vec(&input).expect("json");
            let input = translate(&bytes, Some(&self.ledger)).expect("valid input").lifecycle?;
            self.ledger.apply(&input.event, self.now);
            Some(input)
        }

        fn state(&self) -> (TurnState, Option<&str>) {
            (self.ledger.shown_state(), self.ledger.prompt_id.as_deref())
        }
    }

    fn working() -> GrokPanel {
        let mut panel = GrokPanel::default();
        panel.hear("SessionStart", &json!({"source": "new"}));
        panel.hear("UserPromptSubmit", &json!({"promptId": "p1"}));
        assert_eq!(panel.state(), (TurnState::Working, Some("p1")));
        panel
    }

    #[test]
    fn a_grok_turn_opens_with_its_prompt_and_closes_with_its_own_report() {
        for (report, end) in [
            ("Stop", TurnState::Finished),
            ("StopCancelled", TurnState::Interrupted),
            ("StopFailure", TurnState::Failed),
        ] {
            let mut panel = working();
            panel.hear(report, &json!({"promptId": "p1", "reason": "end_turn"}));
            assert_eq!(panel.state(), (end, Some("p1")), "{report}");
            panel.hear("UserPromptSubmit", &json!({"promptId": "p2"}));
            panel.hear("StopCancelled", &json!({"promptId": "p1", "reason": "user_interrupt"}));
            assert_eq!(
                panel.state(),
                (TurnState::Working, Some("p2")),
                "a late report of an old turn"
            );
        }
    }

    #[test]
    fn a_permission_and_a_question_wait_until_their_tool_ends() {
        let mut panel = working();
        let tool = |name: &str| json!({"toolName": name, "toolUseId": "call-1"});
        panel.hear("PreToolUse", &tool("run_terminal_command"));
        panel.hear("Notification", &json!({"notificationType": "permission_prompt"}));
        assert_eq!(panel.ledger.blocked_cause(), Some(BlockedCause::Permission));
        panel.hear("PostToolUse", &tool("run_terminal_command"));
        assert_eq!(panel.state().0, TurnState::Working);

        panel.hear("PreToolUse", &tool("ask_user_question"));
        assert_eq!(panel.ledger.blocked_cause(), Some(BlockedCause::Question));
        panel.hear("PostToolUseFailure", &tool("ask_user_question"));
        assert_eq!(panel.state().0, TurnState::Working);
    }

    #[test]
    fn a_turn_without_a_report_ends_when_grok_says_that_it_rests_or_exits() {
        for (event, fields, end) in [
            (
                "Notification",
                json!({"notificationType": "idle_prompt"}),
                TurnState::Finished,
            ),
            ("Stop", json!({"reason": "shutdown"}), TurnState::Interrupted),
        ] {
            let mut panel = working();
            panel.hear(event, &fields);
            assert_eq!(panel.state().0, end, "{event}");
            assert_eq!(panel.hear(event, &fields).map(|input| input.event.prompt_id), None);
        }
    }

    #[test]
    fn another_session_and_a_subagent_do_not_change_an_open_turn() {
        let mut panel = working();
        for event in ["PreToolUse", "Stop", "StopCancelled", "SessionEnd"] {
            let fields = json!({"subagentType": "explore", "promptId": "p1", "toolUseId": "t", "toolName": "read"});
            assert!(panel.hear(event, &fields).is_none(), "{event}");
        }
        let nested = json!({"sessionId": "s2", "promptId": "n1", "source": "new"});
        for event in ["SessionStart", "UserPromptSubmit", "Stop", "SessionEnd"] {
            panel.hear(event, &nested);
            assert_eq!(panel.state(), (TurnState::Working, Some("p1")), "{event}");
        }
        panel.hear("Stop", &json!({"promptId": "p1"}));
        panel.hear("SessionStart", &nested);
        panel.hear("UserPromptSubmit", &nested);
        assert_eq!(panel.ledger.session_id, "s2", "a new session after the turn");
        assert_eq!(panel.state(), (TurnState::Working, Some("n1")));
    }

    #[test]
    fn a_finished_turn_keeps_the_number_of_tasks_that_run_on() {
        let mut panel = working();
        let tasks = json!([{"id": "b1", "type": "shell", "status": "running", "command": "secret"}]);
        panel.hear("Stop", &json!({"promptId": "p1", "backgroundTasks": tasks}));
        assert_eq!(panel.state().0, TurnState::Finished);
        assert_eq!(panel.ledger.background_tasks, 1);
    }

    #[test]
    fn the_ledger_gets_no_text_of_the_person_or_of_a_tool() {
        let mut panel = working();
        let fields = json!({
            "toolName": "run_terminal_command", "toolUseId": "call-1", "toolInput": {"command": "a secret command"},
            "toolResult": "a secret result", "lastAssistantMessage": "a secret reply",
        });
        for event in ["PreToolUse", "PostToolUse", "Stop"] {
            let input = panel.hear(event, &fields).expect("an event of the turn");
            assert!(!format!("{input:?}").contains("secret"), "{event}");
        }
        let stored = serde_json::to_string(&panel.ledger).expect("json");
        assert!(!stored.contains("secret"), "{stored}");
    }

    #[test]
    fn an_input_without_a_session_is_no_call() {
        assert!(translate(br#"{"hook_event_name":"Stop","cwd":"/work"}"#, None).is_none());
        assert!(translate(b"not json", None).is_none());
    }
}
