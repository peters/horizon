//! Agy (`transcript_full.jsonl`) brief and lane extraction.

use serde_json::Value;

use super::{JsonlBriefState, clean_real_user_goal, format_tool_call};

const USER_REQUEST_OPEN: &str = "<USER_REQUEST>";
const USER_REQUEST_CLOSE: &str = "</USER_REQUEST>";

pub(super) fn extract_user_goal(val: &Value) -> Option<String> {
    if val.get("source").and_then(Value::as_str) != Some("USER_EXPLICIT") {
        return None;
    }
    let content = val.get("content").and_then(Value::as_str)?;
    clean_real_user_goal(unwrap_user_request(content))
}

pub(super) fn apply_user_input(state: &mut JsonlBriefState, val: &Value) {
    if let Some(goal) = extract_user_goal(val) {
        state.begin_person_turn(goal);
    }
}

pub(super) fn apply_planner_response(state: &mut JsonlBriefState, val: &Value) {
    if val.get("source").and_then(Value::as_str) != Some("MODEL") {
        return;
    }
    let status = val.get("status").and_then(Value::as_str);
    if matches!(status, Some("CANCELED" | "ERROR")) {
        state.now.clear();
        state.pending_prompts.clear();
        return;
    }
    if let Some(text) = val.get("content").and_then(Value::as_str) {
        state.apply_agent_text(text);
    }
    let tool_calls = val
        .get("tool_calls")
        .and_then(Value::as_array)
        .filter(|calls| !calls.is_empty());
    if let Some(calls) = tool_calls {
        for call in calls {
            if let Some(name) = call.get("name").and_then(Value::as_str) {
                let formatted = format_tool_call(name, call.get("args"));
                if !formatted.is_empty() {
                    state.now = formatted;
                    state.result.clear();
                }
            }
        }
    } else if status == Some("DONE") {
        if !state.last_assistant_text.is_empty() {
            state.result.clone_from(&state.last_assistant_text);
        }
        state.now.clear();
        state.pending_prompts.clear();
    }
}

pub(super) fn apply_error_message(state: &mut JsonlBriefState) {
    state.now.clear();
    state.pending_prompts.clear();
}

fn unwrap_user_request(raw: &str) -> &str {
    if let Some(start) = raw.find(USER_REQUEST_OPEN) {
        let after_open = &raw[start + USER_REQUEST_OPEN.len()..];
        if let Some(end) = after_open.find(USER_REQUEST_CLOSE) {
            return &after_open[..end];
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use horizon_conversation::LaneState;
    use serde_json::{Value, json};
    use tempfile::NamedTempFile;

    use crate::agent_work::repository::{JsonlGitScanState, scan_jsonl_session_facts};

    fn write_records(file: &mut NamedTempFile, records: &[Value]) {
        for record in records {
            writeln!(file, "{record}").expect("write");
        }
        file.flush().expect("flush");
    }

    #[test]
    fn agy_transcript_extracts_goal_tools_result_and_merges_lanes_without_system_wakeups() {
        let mut file = NamedTempFile::new().expect("temp file");
        write_records(
            &mut file,
            &[
                json!({
                    "step_index": 0, "source": "SYSTEM", "type": "SYSTEM_MESSAGE", "status": "DONE",
                    "content": "The following is a <SYSTEM_MESSAGE> not actually sent by the user."
                }),
                json!({
                    "step_index": 1, "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
                    "content": "<USER_REQUEST>\nMap the harbour routers\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\n2027-01-01\n</ADDITIONAL_METADATA>"
                }),
                json!({
                    "step_index": 2, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
                    "content": "Starting the scan.\n\n[lane router-map] working | title: Map harbour routers | plan: Inspect logs; Verify nodes; Report status | 1 working",
                    "tool_calls": [
                        { "name": "read_file", "args": { "Path": "/repo/config/routers.toml" } },
                        { "name": "run_command", "args": { "CommandLine": "python3 scripts/check-routers.py --verify" } }
                    ]
                }),
            ],
        );

        let mut state = JsonlGitScanState::default();
        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan 1");
        assert_eq!(scanned.brief.goal, "Map the harbour routers");
        assert_eq!(
            scanned.brief.now,
            "run_command python3 scripts/check-routers.py --veri\u{2026}"
        );
        assert_eq!(scanned.brief.result, "");
        let lane = scanned.lane.expect("opening lane");
        assert_eq!(lane.title.as_deref(), Some("Map harbour routers"));
        assert_eq!((lane.done_count(), lane.step_count(), lane.fresh), (0, 3, true));

        // Background task wakeup (SYSTEM_SDK) must not overwrite goal or mark the lane stale.
        write_records(
            &mut file,
            &[
                json!({
                    "step_index": 3, "source": "SYSTEM_SDK", "type": "USER_INPUT", "status": "DONE",
                    "content": "<USER_REQUEST>\nTask finished\n</USER_REQUEST>"
                }),
                json!({
                    "step_index": 4, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
                    "content": "Fleet verified.\n\n[lane router-map] done | 1 done | 2 done | 3 done"
                }),
            ],
        );

        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan 2");
        assert_eq!(scanned.brief.goal, "Map the harbour routers");
        assert_eq!(scanned.brief.now, "");
        assert_eq!(scanned.brief.result, "Fleet verified.");
        let lane = scanned.lane.expect("completed lane");
        assert_eq!(lane.state, LaneState::Done);
        assert_eq!(lane.title.as_deref(), Some("Map harbour routers"));
        assert_eq!((lane.done_count(), lane.step_count(), lane.fresh), (3, 3, true));
    }

    #[test]
    fn agy_canceled_and_error_planner_steps_clear_now_without_publishing_lanes() {
        let mut file = NamedTempFile::new().expect("temp file");
        write_records(
            &mut file,
            &[
                json!({
                    "step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
                    "content": "<USER_REQUEST>\nMap the harbour routers\n</USER_REQUEST>"
                }),
                json!({
                    "step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "DONE",
                    "content": "Done.\n\n[lane router-map] done | title: Map harbour routers | plan: Inspect; Report | 1 done | 2 done"
                }),
                json!({
                    "step_index": 2, "source": "USER_EXPLICIT", "type": "USER_INPUT", "status": "DONE",
                    "content": "<USER_REQUEST>\nJa\n</USER_REQUEST>"
                }),
                json!({
                    "step_index": 3, "source": "MODEL", "type": "PLANNER_RESPONSE", "status": "CANCELED",
                    "content": "Partial\n\n[lane other] working | title: Canceled",
                    "tool_calls": [{ "name": "view_file", "args": { "AbsolutePath": "/repo/README.md" } }]
                }),
            ],
        );

        let mut state = JsonlGitScanState::default();
        let scanned = scan_jsonl_session_facts(file.path(), &mut state).expect("scan");
        assert_eq!(scanned.brief.goal, "Map the harbour routers");
        assert_eq!(scanned.brief.now, "");
        assert_eq!(scanned.brief.result, "");
        let lane = scanned.lane.expect("kept router-map lane");
        assert_eq!(lane.slug, "router-map");
        assert!(!lane.fresh);
    }
}
