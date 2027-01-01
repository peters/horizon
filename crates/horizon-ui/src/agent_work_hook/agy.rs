//! Agy hook input for the work ledger.
//!
//! Agy runs the `horizon` hooks of its user hooks file with a camelCase JSON
//! object on stdin and reads a JSON object from stdout. It gives no turn
//! identifier, so the ledger of the panel decides when a model call opens a
//! turn: the first `PreInvocation` after a closed turn opens one, and `Stop`
//! closes the open turn (recording `background_tasks = 1` when `fullyIdle` is
//! `false` so subagents and background tasks stay in `Background` rather than
//! `Done`). Only identifiers, paths and turn status fields are read from the
//! input.

use std::path::PathBuf;

use horizon_core::agent_work::{HookEvent, HookInput, TurnLedger, TurnState};
use serde_json::Value;

pub(super) const PRE_INVOCATION: &str = "PreInvocation";

/// The fields of an Agy hook input that the ledger uses.
#[derive(Debug)]
struct AgyInput {
    conversation_id: String,
    hook_event_name: String,
    cwd: PathBuf,
    transcript_path: Option<PathBuf>,
    termination_reason: Option<String>,
    fully_idle: Option<bool>,
}

impl AgyInput {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            conversation_id: text("conversationId")?,
            hook_event_name: text("hookEventName")?,
            cwd: PathBuf::from(text("cwd")?),
            transcript_path: text("transcriptPath").map(PathBuf::from),
            termination_reason: text("terminationReason"),
            fully_idle: value.get("fullyIdle").and_then(Value::as_bool),
        })
    }
}

/// One Agy hook call: its conversation and event, and the lifecycle event
/// that it gives to the ledger, if any.
#[derive(Debug)]
pub(super) struct AgyCall {
    pub(super) conversation_id: String,
    pub(super) event: String,
    pub(super) lifecycle: Option<HookInput>,
    /// Whether the call comes from another conversation than the one of the
    /// ledger, such as a subagent of the same process.
    pub(super) foreign: bool,
}

/// Reads one Agy hook input against the current ledger of the panel. Gives
/// `None` for an input without a conversation, an event or a folder.
pub(super) fn translate(bytes: &[u8], ledger: Option<&TurnLedger>, now: i64) -> Option<AgyCall> {
    let input = AgyInput::parse(bytes)?;
    let foreign = is_foreign(&input, ledger) && input.hook_event_name != "SessionStart";
    let lifecycle = lifecycle_event(&input, ledger, now).map(|event| HookInput {
        event,
        transcript_path: input.transcript_path.clone().unwrap_or_else(|| input.cwd.clone()),
        cwd: input.cwd.clone(),
    });
    Some(AgyCall {
        conversation_id: input.conversation_id,
        event: input.hook_event_name,
        lifecycle,
        foreign,
    })
}

fn is_foreign(input: &AgyInput, ledger: Option<&TurnLedger>) -> bool {
    let current = ledger.map_or("", |ledger| ledger.session_id.as_str());
    !current.is_empty() && current != input.conversation_id
}

fn lifecycle_event(input: &AgyInput, ledger: Option<&TurnLedger>, now: i64) -> Option<HookEvent> {
    let foreign = is_foreign(input, ledger);
    let open_prompt = ledger
        .filter(|ledger| !foreign && ledger.state == TurnState::Working)
        .and_then(|ledger| ledger.prompt_id.clone());
    let event = |name: &str| HookEvent {
        session_id: input.conversation_id.clone(),
        hook_event_name: name.to_owned(),
        ..HookEvent::default()
    };
    match input.hook_event_name.as_str() {
        // A new conversation in the same panel replaces the one before it.
        "SessionStart" => Some(HookEvent {
            source: Some(if foreign { "clear" } else { "startup" }.to_owned()),
            ..event("SessionStart")
        }),
        // The calls of another conversation in the same process, such as a
        // subagent, do not change the turn of the panel.
        _ if foreign => None,
        PRE_INVOCATION if open_prompt.is_none() => Some(HookEvent {
            prompt_id: Some(format!("agy-{now}")),
            ..event("UserPromptSubmit")
        }),
        "Stop" => {
            let name = match input.termination_reason.as_deref() {
                Some("USER_CANCELED") => "Interrupt",
                Some("ERROR") => "StopFailure",
                _ => "Stop",
            };
            let background_tasks = (name == "Stop" && input.fully_idle == Some(false)).then_some(1);
            open_prompt.map(|prompt| HookEvent {
                prompt_id: Some(prompt),
                background_tasks,
                ..event(name)
            })
        }
        _ => None,
    }
}

/// The stdout of an Agy hook: the restart notice as a system message and the message of the person, both before the next
/// model call, or an empty object, which changes nothing.
pub(super) fn output(notice: Option<&str>, message: Option<&str>) -> Value {
    let notice = notice.map(|text| serde_json::json!({"systemMessage": {"systemMessage": text}}));
    let message = message.map(|text| serde_json::json!({"userMessage": text}));
    let steps: Vec<Value> = notice.into_iter().chain(message).collect();
    if steps.is_empty() {
        return serde_json::json!({});
    }
    serde_json::json!({"injectSteps": steps})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(event: &str, conversation: &str, extra: &serde_json::Value) -> Vec<u8> {
        let mut value = serde_json::json!({
            "conversationId": conversation, "hookEventName": event, "cwd": "/work",
            "transcriptPath": "/home/u/.gemini/antigravity-cli/conversations/c.jsonl",
            "workspacePaths": ["/work"], "modelName": "auto", "lastUserInput": "secret prompt",
        });
        if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
            value.extend(extra.clone());
        }
        serde_json::to_vec(&value).expect("json")
    }

    fn ledger(session: &str, state: TurnState, prompt: Option<&str>) -> TurnLedger {
        let mut ledger: TurnLedger = serde_json::from_value(serde_json::json!({
            "session_id": session, "prompt_id": prompt, "state": "unknown", "updated_at_millis": 0,
            "ended_at_millis": null, "deliberate_exit": false, "generation": 0, "pending_questions": [],
        }))
        .expect("ledger");
        ledger.state = state;
        ledger
    }

    fn translated(event: &str, conversation: &str, ledger: Option<&TurnLedger>) -> Option<HookEvent> {
        translate(&input(event, conversation, &serde_json::json!({})), ledger, 42)
            .expect("valid input")
            .lifecycle
            .map(|input| input.event)
    }

    #[test]
    fn the_first_model_call_opens_a_turn_and_stop_closes_it() {
        let opened = translated(PRE_INVOCATION, "c1", None).expect("opens a turn");
        assert_eq!(opened.hook_event_name, "UserPromptSubmit");
        assert_eq!(opened.prompt_id.as_deref(), Some("agy-42"));
        assert_eq!(opened.session_id, "c1");

        let working = ledger("c1", TurnState::Working, Some("agy-1"));
        assert!(
            translated(PRE_INVOCATION, "c1", Some(&working)).is_none(),
            "the same turn"
        );
        let stop = translated("Stop", "c1", Some(&working)).expect("closes the turn");
        assert_eq!(stop.hook_event_name, "Stop");
        assert_eq!(stop.prompt_id.as_deref(), Some("agy-1"));

        let finished = ledger("c1", TurnState::Finished, Some("agy-1"));
        assert!(translated("Stop", "c1", Some(&finished)).is_none(), "no open turn");
        let next = translated(PRE_INVOCATION, "c1", Some(&finished)).expect("a new turn");
        assert_eq!(next.hook_event_name, "UserPromptSubmit");
    }

    #[test]
    fn stop_reasons_map_to_interrupt_and_failure() {
        let working = ledger("c1", TurnState::Working, Some("p"));
        let stop = |reason: &str| {
            translate(
                &input("Stop", "c1", &serde_json::json!({"terminationReason": reason})),
                Some(&working),
                1,
            )
            .expect("valid")
            .lifecycle
            .expect("closes")
            .event
            .hook_event_name
        };
        assert_eq!(stop("NO_TOOL_CALL"), "Stop");
        assert_eq!(stop("USER_CANCELED"), "Interrupt");
        assert_eq!(stop("ERROR"), "StopFailure");
        assert_eq!(stop("MAX_INVOCATIONS"), "Stop");
    }

    #[test]
    fn stop_with_background_work_keeps_background_attention_until_fully_idle() {
        use horizon_core::{Attention, AttentionBoard};

        let mut turn_ledger = TurnLedger::default();
        let mut board = AttentionBoard::default();
        let apply = |bytes: &[u8], now: i64, turn_ledger: &mut TurnLedger, board: &mut AttentionBoard| {
            let call = translate(bytes, Some(turn_ledger), now).expect("valid input");
            if let Some(hook) = call.lifecycle {
                turn_ledger.apply(&hook.event, now);
                let _ = board.observe_ledger("agy-panel", turn_ledger, now);
            }
        };

        apply(
            &input(PRE_INVOCATION, "c1", &serde_json::json!({})),
            100,
            &mut turn_ledger,
            &mut board,
        );
        assert_eq!(board.state("agy-panel"), Attention::Working);

        // Parent pauses while subagents or background tasks run (`fullyIdle: false`).
        apply(
            &input(
                "Stop",
                "c1",
                &serde_json::json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": false}),
            ),
            200,
            &mut turn_ledger,
            &mut board,
        );
        assert_eq!(turn_ledger.state, TurnState::Finished);
        assert_eq!(turn_ledger.background_tasks, 1);
        assert_eq!(board.state("agy-panel"), Attention::Background);

        // Subagent calls stay foreign and do not flip the panel to Done.
        apply(
            &input(PRE_INVOCATION, "sub-1", &serde_json::json!({})),
            250,
            &mut turn_ledger,
            &mut board,
        );
        apply(
            &input("Stop", "sub-1", &serde_json::json!({"fullyIdle": true})),
            260,
            &mut turn_ledger,
            &mut board,
        );
        assert_eq!(board.state("agy-panel"), Attention::Background);

        // Subagent wakeup resumes the parent turn, then final Stop with `fullyIdle: true` reaches Done.
        apply(
            &input(PRE_INVOCATION, "c1", &serde_json::json!({})),
            300,
            &mut turn_ledger,
            &mut board,
        );
        assert_eq!(turn_ledger.background_tasks, 0);
        assert_eq!(board.state("agy-panel"), Attention::Working);

        apply(
            &input(
                "Stop",
                "c1",
                &serde_json::json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": true}),
            ),
            400,
            &mut turn_ledger,
            &mut board,
        );
        assert_eq!(turn_ledger.background_tasks, 0);
        assert_eq!(board.state("agy-panel"), Attention::Done);

        // Boundary cases: `USER_CANCELED` and `ERROR` never record background work, and non-boolean `fullyIdle` defaults to none.
        let working = ledger("c1", TurnState::Working, Some("p"));
        for extra in [
            serde_json::json!({"terminationReason": "USER_CANCELED", "fullyIdle": false}),
            serde_json::json!({"terminationReason": "ERROR", "fullyIdle": false}),
            serde_json::json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": "no"}),
        ] {
            let ev = translate(&input("Stop", "c1", &extra), Some(&working), 500)
                .expect("valid")
                .lifecycle
                .expect("closes")
                .event;
            assert_eq!(ev.background_tasks, None, "{extra}");
        }
    }

    #[test]
    fn another_conversation_changes_the_turn_only_when_it_starts() {
        let working = ledger("c1", TurnState::Working, Some("p"));
        assert!(translated(PRE_INVOCATION, "sub", Some(&working)).is_none());
        let sub = translate(&input(PRE_INVOCATION, "sub", &serde_json::json!({})), Some(&working), 1).expect("valid");
        assert!(sub.foreign);
        let start = translate(&input("SessionStart", "c2", &serde_json::json!({})), Some(&working), 1).expect("valid");
        assert!(!start.foreign, "a new conversation is the panel's own");
        assert!(translated("Stop", "sub", Some(&working)).is_none());
        let start = translated("SessionStart", "c2", Some(&working)).expect("replaces");
        assert_eq!(start.source.as_deref(), Some("clear"));
        let same = translated("SessionStart", "c1", Some(&working)).expect("starts");
        assert_eq!(same.source.as_deref(), Some("startup"));
        assert!(translated("PostToolUse", "c1", Some(&working)).is_none());
    }

    #[test]
    fn the_input_keeps_only_identifiers_and_paths() {
        let call = translate(&input(PRE_INVOCATION, "c1", &serde_json::json!({})), None, 7).expect("valid");
        let lifecycle = call.lifecycle.expect("opens");
        assert_eq!(lifecycle.cwd, PathBuf::from("/work"));
        assert_eq!(
            lifecycle.transcript_path,
            PathBuf::from("/home/u/.gemini/antigravity-cli/conversations/c.jsonl")
        );
        assert_eq!(call.conversation_id, "c1");
        assert!(!format!("{lifecycle:?}").contains("secret prompt"));
        assert!(translate(b"{\"hookEventName\":\"Stop\"}", None, 1).is_none());
    }

    #[test]
    fn the_output_injects_the_notice_as_a_system_message() {
        assert_eq!(output(None, None), serde_json::json!({}));
        assert_eq!(
            output(Some("Horizon restarts in 3 min."), None),
            serde_json::json!({"injectSteps": [{"systemMessage": {"systemMessage": "Horizon restarts in 3 min."}}]})
        );
        assert_eq!(
            output(Some("Notice"), Some("Use blue")),
            serde_json::json!({"injectSteps": [{"systemMessage": {"systemMessage": "Notice"}}, {"userMessage": "Use blue"}]}),
            "the words of the person are a message of the person"
        );
    }
}
