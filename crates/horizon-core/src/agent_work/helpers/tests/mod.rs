mod claude;
mod codex;
mod codex_base;

use std::fs::OpenOptions;
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde_json::json;

use crate::agent_work::TokenTotals;

use super::{
    HelperState, MAX_ENDED_HELPER_ROWS, MAX_HELPER_NAME_CHARS, MAX_HELPER_ROWS, SessionHelper, build_session_helpers,
    sanitize_helper_name,
};

pub(super) fn set_mtime_ms(path: &Path, unix_ms: u64) {
    let target = SystemTime::UNIX_EPOCH + Duration::from_millis(unix_ms);
    let file = OpenOptions::new().write(true).open(path).expect("open for mtime");
    file.set_modified(target).expect("set mtime");
}

pub(super) fn assistant_line(
    req_id: Option<&str>,
    msg_id: Option<&str>,
    stop_reason: Option<&str>,
    tokens: TokenTotals,
) -> String {
    let mut obj = json!({
        "type": "assistant",
        "timestamp": "2026-12-28T10:00:00.000Z",
        "message": {
            "model": "claude-sonnet-4-6",
            "stop_reason": stop_reason,
            "usage": {
                "input_tokens": tokens.input,
                "cache_creation_input_tokens": tokens.cache_write,
                "cache_read_input_tokens": tokens.cache_read,
                "output_tokens": tokens.output,
            }
        }
    });
    if let Some(id) = req_id {
        obj["requestId"] = json!(id);
    }
    if let Some(id) = msg_id {
        obj["message"]["id"] = json!(id);
    }
    format!("{obj}\n")
}

pub(super) fn user_line(ts: &str) -> String {
    format!(
        "{}\n",
        json!({"type": "user", "timestamp": ts, "message": {"content": "work"}})
    )
}

pub(super) fn result_line() -> String {
    format!(
        "{}\n",
        json!({"type": "result", "timestamp": "2026-12-28T10:05:00.000Z"})
    )
}

#[test]
fn name_sanitization_removes_control_and_direction_chars_flattens_and_caps_at_80() {
    let bidi = "Review\u{202E}pr\u{200F}\u{2066}diff\u{2069}\x00\x1b\nsecond\tline";
    assert_eq!(sanitize_helper_name(bidi), "Reviewprdiff second line");

    let long = "a".repeat(120);
    let capped = sanitize_helper_name(&long);
    assert_eq!(capped.chars().count(), MAX_HELPER_NAME_CHARS);
    assert!(capped.ends_with('…'));

    assert_eq!(sanitize_helper_name("\u{202E}\x00 \n\t"), "");
}

#[test]
fn rows_keep_running_unknown_then_20_newest_ended_and_cap_at_64() {
    let mut all = Vec::new();
    for i in 0..2u64 {
        all.push(SessionHelper {
            id: format!("run-{i}"),
            name: format!("Run {i}"),
            kind: String::new(),
            model: None,
            state: HelperState::Running,
            started_at_ms: None,
            last_activity_ms: 10_000 + i,
            tokens: Some(TokenTotals {
                input: 10,
                ..TokenTotals::ZERO
            }),
        });
    }
    all.push(SessionHelper {
        id: "unk-0".to_owned(),
        name: "Unk 0".to_owned(),
        kind: String::new(),
        model: None,
        state: HelperState::Unknown,
        started_at_ms: None,
        last_activity_ms: 5_000,
        tokens: None,
    });
    for i in 0..25u64 {
        all.push(SessionHelper {
            id: format!("end-{i:02}"),
            name: format!("End {i:02}"),
            kind: String::new(),
            model: None,
            state: HelperState::Ended,
            started_at_ms: None,
            last_activity_ms: 1_000 + i,
            tokens: Some(TokenTotals {
                input: 100,
                ..TokenTotals::ZERO
            }),
        });
    }

    let built = build_session_helpers(all, true);
    assert_eq!(built.rows.len(), 2 + 1 + MAX_ENDED_HELPER_ROWS);
    assert_eq!(built.ended_count, 25);
    assert_eq!(built.ended_tokens.total(), 2_500);
    assert_eq!(built.rows[0].id, "run-1");
    assert_eq!(built.rows[1].id, "run-0");
    assert_eq!(built.rows[2].id, "unk-0");
    assert_eq!(built.rows[3].id, "end-24");
    assert_eq!(built.rows[22].id, "end-05");

    let many_running = (0..70u64)
        .map(|i| SessionHelper {
            id: format!("r-{i:02}"),
            name: format!("R {i:02}"),
            kind: String::new(),
            model: None,
            state: HelperState::Running,
            started_at_ms: None,
            last_activity_ms: 100 + i,
            tokens: None,
        })
        .collect();
    let capped = build_session_helpers(many_running, true);
    assert_eq!(capped.rows.len(), MAX_HELPER_ROWS);
}
