//! End-to-end exit code and output contract tests for `horizon --agent-work-hook`.
#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use horizon_core::PanelKind;
use horizon_core::agent_work::{TurnState, WORK_KIND_ENV, WORK_OWNER_ENV, WORK_PANEL_ENV, WORK_ROOT_ENV, WorkStore};

fn run_hook(root: &Path, panel: &str, owner: &str, kind: &str, stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_horizon"))
        .arg("--agent-work-hook")
        .env_clear()
        .env(WORK_ROOT_ENV, root)
        .env(WORK_PANEL_ENV, panel)
        .env(WORK_OWNER_ENV, owner)
        .env(WORK_KIND_ENV, kind)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn horizon --agent-work-hook");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(stdin_bytes)
        .expect("write hook stdin");
    child.wait_with_output().expect("wait for hook")
}

fn json_bytes(value: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("serialize hook payload")
}

#[test]
fn hook_entry_point_accepts_new_session_and_refuses_foreign_session_quietly() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    let r1 = root.join("rollout-1.jsonl");
    let r2 = root.join("rollout-2.jsonl");
    fs::write(&r1, "{}\n").expect("r1");
    fs::write(&r2, "{}\n").expect("r2");

    store
        .register_owner("panel-codex", PanelKind::Codex, "owner-1", None, root)
        .expect("register codex");
    for payload in [
        serde_json::json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": r1}),
        serde_json::json!({"session_id": "s1", "turn_id": "t1", "hook_event_name": "UserPromptSubmit", "cwd": root, "transcript_path": r1}),
        serde_json::json!({"session_id": "s1", "turn_id": "t1", "hook_event_name": "Stop", "cwd": root, "transcript_path": r1}),
        serde_json::json!({"session_id": "s2", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": r2}),
        serde_json::json!({"session_id": "s2", "turn_id": "t2", "hook_event_name": "UserPromptSubmit", "cwd": root, "transcript_path": r2}),
    ] {
        let out = run_hook(root, "panel-codex", "owner-1", "codex", &json_bytes(&payload));
        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stdout.is_empty(), "stdout must stay empty");
        assert!(out.stderr.is_empty(), "stderr must stay empty");
    }
    let active = store.read("panel-codex").expect("healthy").expect("record");
    assert_eq!(active.ledger.session_id, "s2");
    assert_eq!(active.ledger.state, TurnState::Working);

    // Refused foreign session while a turn is open: exit 0, empty stdout and stderr, health invalidated.
    for payload in [
        serde_json::json!({"session_id": "s3", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": r2}),
        serde_json::json!({"session_id": "s3", "turn_id": "t3", "hook_event_name": "UserPromptSubmit", "cwd": root, "transcript_path": r2}),
        serde_json::json!({"session_id": "s3", "turn_id": "t2", "hook_event_name": "Stop", "cwd": root, "transcript_path": r2}),
    ] {
        let out = run_hook(root, "panel-codex", "owner-1", "codex", &json_bytes(&payload));
        assert_eq!(out.status.code(), Some(0), "foreign session must exit 0 quietly");
        assert!(out.stdout.is_empty(), "stdout must stay empty on foreign session");
        assert!(out.stderr.is_empty(), "stderr must stay empty on foreign session");
    }
    assert!(
        store.read("panel-codex").is_err(),
        "foreign session must still veto health"
    );
    let kept = store.read_report("panel-codex").expect("report").expect("record");
    assert_eq!(kept.ledger.session_id, "s2");
    assert_eq!(kept.ledger.state, TurnState::Working);

    // Agy still emits `{}` on stdout and exits 0 on ignored foreign calls.
    store
        .register_owner("panel-agy", PanelKind::Agy, "owner-agy", Some("c1"), root)
        .expect("register agy");
    let agy_foreign = json_bytes(&serde_json::json!({
        "conversationId": "c2",
        "hookEventName": "PreInvocation",
        "cwd": root,
        "transcriptPath": r1,
    }));
    let out = run_hook(root, "panel-agy", "owner-agy", "agy", &agy_foreign);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}");
    assert!(out.stderr.is_empty());
}

#[test]
fn hook_entry_point_exits_nonzero_for_malformed_owner_kind_io_and_invalidation_errors() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    let r1 = root.join("rollout-1.jsonl");
    fs::write(&r1, "{}\n").expect("r1");
    let valid_start = json_bytes(
        &serde_json::json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": r1}),
    );

    // Malformed JSON: exit 1, empty stdout, one stderr line.
    store
        .register_owner("panel-malformed", PanelKind::Codex, "owner-m", None, root)
        .expect("register malformed");
    let out = run_hook(root, "panel-malformed", "owner-m", "codex", b"not json");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("InvalidData"));
    assert!(store.read("panel-malformed").is_err());

    // Wrong owner: exit 1, empty stdout, one stderr line; real owner stays healthy.
    store
        .register_owner("panel-owner", PanelKind::Codex, "real-owner", None, root)
        .expect("register owner");
    let out = run_hook(root, "panel-owner", "wrong-owner", "codex", &valid_start);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(!out.stderr.is_empty());
    assert!(store.read("panel-owner").expect("real owner unaffected").is_some());

    // Wrong kind: exit 1, empty stdout, one stderr line.
    let out = run_hook(root, "panel-owner", "real-owner", "claude", &valid_start);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("InvalidData"));

    // I/O error (lock contention): exit 1, empty stdout, one stderr line.
    store
        .register_owner("panel-io", PanelKind::Codex, "owner-io", None, root)
        .expect("register io");
    let lock_path = fs::read_dir(root.join("agent-work"))
        .expect("agent-work dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.extension().and_then(|ext| ext.to_str()) == Some("lock")
                && fs::read_to_string(path.with_extension("json")).is_ok_and(|body| body.contains("\"panel-io\""))
        })
        .expect("panel-io lock file");
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open lock");
    lock_file.lock().expect("hold lock");
    let out = run_hook(root, "panel-io", "owner-io", "codex", &valid_start);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("WouldBlock"));

    // Health could not be invalidated (inaccessible health marker while record lock is held): exit 3.
    let health_file = fs::read_dir(root.join("agent-work/health"))
        .expect("health root")
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("owner-io"))
        .find(|path| path.is_file())
        .expect("owner-io health file");
    fs::remove_file(&health_file).expect("remove health file");
    fs::create_dir(&health_file).expect("directory blocking health open");
    let out = run_hook(root, "panel-io", "owner-io", "codex", &valid_start);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not be invalidated"));
    drop(lock_file);
}
