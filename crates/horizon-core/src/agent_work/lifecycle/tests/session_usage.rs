use super::{SessionFactsCache, seed_store_fixtures};
use std::fs;
use std::io::Write as _;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::PanelKind;
use crate::agent_work::repository::{
    JsonlGitScanState, MAX_JSONL_LINE_BYTES, RawSessionGitFacts, scan_jsonl_git_facts,
};
use crate::agent_work::{AgentContextUse, AgentModelInUse, MAX_CONTEXT_TOKENS};

fn append(state: &mut JsonlGitScanState, file: &mut tempfile::NamedTempFile, record: &Value) -> RawSessionGitFacts {
    writeln!(file, "{record}").expect("write record");
    scan_jsonl_git_facts(file.path(), state).expect("read transcript")
}

fn context(tokens: u64) -> AgentContextUse {
    AgentContextUse {
        context_tokens: tokens,
        cache_expires_at_ms: None,
    }
}

fn planner() -> Value {
    json!({
        "type":"PLANNER_RESPONSE","source":"MODEL","status":"DONE","response_id":"r1",
        "model":"gemini-4-neon-high","input_tokens":1003,"cache_read_tokens":230_000,"output_tokens":9000
    })
}

#[test]
fn agy_request_reports_model_effort_and_input_until_a_checkpoint() {
    let mut file = tempfile::NamedTempFile::new().expect("log");
    let mut state = JsonlGitScanState::for_agent(PanelKind::Agy);
    let initial = append(&mut state, &mut file, &planner());
    assert_eq!(
        initial.model_in_use,
        Some(AgentModelInUse {
            model: "gemini-4-neon".into(),
            effort: "high".into()
        })
    );
    assert_eq!(initial.context_use, Some(context(231_003)));
    assert_eq!(scan_jsonl_git_facts(file.path(), &mut state), Some(initial.clone()));
    assert_eq!(state.last_scanned_bytes, 0);

    for (field, value) in [
        ("type", json!("GENERIC")),
        ("source", json!("USER_EXPLICIT")),
        ("status", json!("RUNNING")),
        ("isSidechain", json!(true)),
        ("recordType", json!("subagent")),
        ("content", json!("x".repeat(MAX_JSONL_LINE_BYTES))),
    ] {
        let mut ignored = planner();
        ignored["model"] = json!("other-low");
        ignored["input_tokens"] = json!(8000);
        ignored[field] = value;
        assert_eq!(append(&mut state, &mut file, &ignored), initial);
    }

    let mut checkpoint = json!({
        "type":"CHECKPOINT","source":"SYSTEM","status":"RUNNING","input_tokens":12000,"cache_read_tokens":5000
    });
    assert_eq!(append(&mut state, &mut file, &checkpoint), initial);
    checkpoint["status"] = json!("DONE");
    let after = append(&mut state, &mut file, &checkpoint);
    assert_eq!(after.model_in_use, initial.model_in_use);
    assert_eq!(after.context_use, None);

    let mut next = planner();
    next["model"] = json!("model-without-level");
    next["cache_read_tokens"] = json!(0);
    let latest = append(&mut state, &mut file, &next);
    assert_eq!(
        latest.model_in_use,
        Some(AgentModelInUse {
            model: "model-without-level".into(),
            effort: String::new()
        })
    );
    assert_eq!(latest.context_use, Some(context(1003)));
    fs::write(file.path(), b"{}\n").expect("truncate");
    assert_eq!(
        scan_jsonl_git_facts(file.path(), &mut state),
        Some(RawSessionGitFacts::default())
    );
}

#[test]
fn request_facts_reject_untrusted_model_fields_and_invalid_token_sums() {
    let mut file = tempfile::NamedTempFile::new().expect("log");
    let mut state = JsonlGitScanState::for_agent(PanelKind::Agy);
    for (model, cached) in [
        ("--option-high", json!(0)),
        ("two words-high", json!(-1)),
        ("model--high", json!(u64::MAX)),
        ("-high", json!(MAX_CONTEXT_TOKENS)),
        ("bad\nmodel", json!("12")),
        ("", Value::Null),
    ] {
        let mut invalid = planner();
        invalid["model"] = json!(model);
        invalid["input_tokens"] = json!(u64::from(cached != json!(0)));
        invalid["cache_read_tokens"] = cached;
        let result = append(&mut state, &mut file, &invalid);
        assert_eq!(result.model_in_use, None);
        assert_eq!(result.context_use, None);
    }
    let grok = json!({"type":"assistant","model_id":"x-1","reasoning_effort":"--option"});
    assert_eq!(append(&mut state, &mut file, &grok).model_in_use, None);
    let mut other = JsonlGitScanState::for_agent(PanelKind::Grok);
    let observed = scan_jsonl_git_facts(file.path(), &mut other).expect("scan");
    assert_eq!(
        observed.model_in_use,
        Some(AgentModelInUse {
            model: "x-1".into(),
            effort: String::new()
        })
    );
    assert_eq!(observed.context_use, None);
    assert_eq!(append(&mut other, &mut file, &planner()), observed);
}

#[test]
fn pi_request_uses_only_assistant_input_and_resets_on_large_compactions() {
    let mut file = tempfile::NamedTempFile::new().expect("log");
    let mut state = JsonlGitScanState::for_agent(PanelKind::Pi);
    let mut entry = json!({"type":"message","id":"p1","message":{
        "role":"assistant","stopReason":"toolUse",
        "usage":{"input":3,"cacheRead":64000,"cacheWrite":1000,"output":830,"totalTokens":65833}
    }});
    let good = append(&mut state, &mut file, &entry);
    assert_eq!(good.context_use, Some(context(65_003)));
    entry["message"]["usage"]["input"] = json!(42);
    for (role, stop) in [("user", "stop"), ("assistant", "error"), ("assistant", "aborted")] {
        entry["message"]["role"] = json!(role);
        entry["message"]["stopReason"] = json!(stop);
        assert_eq!(append(&mut state, &mut file, &entry), good);
    }
    let long = "x".repeat(MAX_JSONL_LINE_BYTES);
    writeln!(
        file,
        r#"{{"type":"message","message":{{"type":"compaction","content":"{long}"}}}}"#
    )
    .expect("example");
    assert_eq!(scan_jsonl_git_facts(file.path(), &mut state), Some(good));
    writeln!(
        file,
        r#"{{"type":"compaction","id":"c1","summary":"{long}","tokensBefore":65003}}"#
    )
    .expect("summary");
    let after = scan_jsonl_git_facts(file.path(), &mut state).expect("read");
    assert_eq!(after.context_use, None);
    entry["message"]["stopReason"] = json!("stop");
    assert_eq!(append(&mut state, &mut file, &entry).context_use, Some(context(65_042)));
    let compact = json!({"type":"compaction","tokensBefore":65042});
    assert_eq!(append(&mut state, &mut file, &compact).context_use, None);
}

#[test]
fn session_facts_cache_preserves_context_from_the_indexed_rollout() {
    let dir = tempfile::tempdir().expect("home");
    let home = dir.path();
    let session = "00000000-0000-4000-8000-000000000202";
    seed_store_fixtures(home, "other", session, "test");
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(home.join(".codex/rollout.jsonl"))
        .expect("rollout");
    let event = serde_json::json!({"type":"event_msg","payload":{
        "type":"token_count","info":{"last_token_usage":{"input_tokens":214_000,"cached_input_tokens":100_000}}
    }});
    writeln!(file, "{event}").expect("event");
    let mut cache = SessionFactsCache::default();
    cache.refresh_codex_batch(home, &[session]);
    let result = cache.resolve_session_facts(Some(home), PanelKind::Codex, Some(session), None);
    let context = result.facts.context_use.expect("usage from rollout");
    assert_eq!(context.context_tokens, 214_000);
    assert_eq!(context.cache_expires_at_ms, None);
    writeln!(file, r#"{{"type":"compacted","payload":{{}}}}"#).expect("compaction");
    let next = cache.resolve_session_facts(Some(home), PanelKind::Codex, Some(session), None);
    assert_eq!(next.facts.context_use, None);
}

#[test]
fn indexed_grok_session_refreshes_only_valid_context_and_reads_the_last_assistant_model() {
    let dir = tempfile::tempdir().expect("home");
    let sessions = dir.path().join(".grok/sessions");
    let folder = sessions.join("%2Frepo/session");
    fs::create_dir_all(&folder).expect("session");
    let signals = folder.join("signals.json");
    let history = folder.join("chat_history.jsonl");
    let index = rusqlite::Connection::open(sessions.join("session_search.sqlite")).expect("open index");
    index
        .execute_batch(
            "CREATE TABLE session_docs (session_id TEXT PRIMARY KEY, cwd TEXT);
             INSERT INTO session_docs VALUES ('session','/repo');",
        )
        .expect("index");
    let event = serde_json::json!({"type":"assistant","model_id":"x-2","reasoning_effort":"XHIGH"});
    let user = serde_json::json!({"type":"user","model_id":"wrong","reasoning_effort":"high"});
    fs::write(&history, format!("{event}\n{user}\n")).expect("history");
    let mut cache = SessionFactsCache::default();
    let mut resolve = || {
        cache
            .resolve_session_facts(Some(dir.path()), PanelKind::Grok, Some("session"), None)
            .facts
    };
    let first = resolve();
    let model = first.model_in_use.expect("model");
    assert_eq!(model.model, "x-2");
    assert_eq!(model.effort, "xhigh");
    assert_eq!(first.context_use, None);

    let write = |used: u64, limit: u64| {
        let usage = serde_json::json!({
            "contextTokensUsed":used,"contextWindowTokens":limit,"assistantMessageCount":1,"primaryModelId":"wrong"
        });
        fs::write(&signals, usage.to_string()).expect("signals");
    };
    fs::write(
        &signals,
        r#"{"contextTokensUsed":5,"contextWindowTokens":20,"assistantMessageCount":0}"#,
    )
    .expect("empty");
    assert_eq!(resolve().context_use, None);
    write(42, 500);
    fs::File::options()
        .write(true)
        .open(&signals)
        .expect("signals")
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(60))
        .expect("old signals");
    assert_eq!(resolve().context_use, None);
    write(85_123, 200_000);
    let current = resolve();
    assert_eq!(current.model_in_use, Some(model));
    let usage = current.context_use.expect("usage");
    assert_eq!(usage.context_tokens, 85_123);
    assert_eq!(usage.cache_expires_at_ms, None);
    assert_eq!(resolve().context_use, Some(usage));
    write(1_234, 200_000);
    assert_eq!(resolve().context_use.map(|c| c.context_tokens), Some(1234));
    for (used, limit) in [(0, 1), (9, 2), (u64::MAX, u64::MAX)] {
        write(used, limit);
        assert_eq!(resolve().context_use, None);
    }

    fs::write(&signals, b"{").expect("partial write");
    assert_eq!(resolve().context_use, None);
    write(512, 2048);
    assert_eq!(resolve().context_use, Some(context(512)));
    let data = fs::read_to_string(&signals).expect("signals");
    fs::write(&signals, format!("{data}{}", " ".repeat(16384))).expect("oversized");
    assert_eq!(resolve().context_use, None);
    fs::remove_file(&signals).expect("remove");
    assert_eq!(resolve().context_use, None);
    #[cfg(unix)]
    {
        let other = dir.path().join("unrelated");
        fs::write(&other, data).expect("other");
        std::os::unix::fs::symlink(&other, &signals).expect("link");
        assert_eq!(resolve().context_use, None);
    }
}
