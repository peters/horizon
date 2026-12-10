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

fn write_rollout(path: &Path, session_id: &str, source: &str) {
    fs::write(
        path,
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{session_id}\",\"source\":\"{source}\"}}}}\n"),
    )
    .expect("write rollout");
}

#[test]
fn hook_entry_point_accepts_new_session_and_refuses_foreign_session_quietly() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    let r1 = root.join("rollout-1.jsonl");
    let r2 = root.join("rollout-2.jsonl");
    write_rollout(&r1, "s1", "cli");
    write_rollout(&r2, "s2", "cli");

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

fn bad_rollout_paths(root: &Path) -> Vec<serde_json::Value> {
    let r_truncated = root.join("rollout-truncated.jsonl");
    fs::write(
        &r_truncated,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"s-bad\",\"source\":\"cli\"}}",
    )
    .expect("truncated");
    let r_oversized = root.join("rollout-oversized.jsonl");
    fs::write(
        &r_oversized,
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"s-bad\",\"source\":\"cli\",\"pad\":\"{}\"}}}}\n",
            "x".repeat(1024 * 1024 + 64),
        ),
    )
    .expect("oversized");
    let mut paths = vec![
        serde_json::json!(root.join("missing.jsonl")),
        serde_json::json!(null),
        serde_json::json!(r_truncated),
        serde_json::json!(r_oversized),
    ];
    #[cfg(unix)]
    {
        let r_target = root.join("rollout-target.jsonl");
        write_rollout(&r_target, "s-bad", "cli");
        let r_link = root.join("rollout-link.jsonl");
        std::os::unix::fs::symlink(&r_target, &r_link).expect("symlink");
        paths.push(serde_json::json!(r_link));
    }
    paths
}

#[test]
fn hook_entry_point_refuses_nested_exec_and_bad_rollouts_on_idle_codex_panel_quietly() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    let r1 = root.join("rollout-s1.jsonl");
    let r_exec = root.join("rollout-exec.jsonl");
    let r2 = root.join("rollout-s2.jsonl");
    write_rollout(&r1, "s1", "cli");
    write_rollout(&r_exec, "s-nested", "exec");
    write_rollout(&r2, "s2", "cli");

    store
        .register_owner("panel-idle", PanelKind::Codex, "owner-idle", None, root)
        .expect("register codex");
    for payload in [
        serde_json::json!({"session_id": "s1", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": r1}),
        serde_json::json!({"session_id": "s1", "turn_id": "t1", "hook_event_name": "UserPromptSubmit", "cwd": root, "transcript_path": r1}),
        serde_json::json!({"session_id": "s1", "turn_id": "t1", "hook_event_name": "Stop", "cwd": root, "transcript_path": r1}),
    ] {
        let out = run_hook(root, "panel-idle", "owner-idle", "codex", &json_bytes(&payload));
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stdout.is_empty());
        assert!(out.stderr.is_empty());
    }
    let gen_before = store
        .read("panel-idle")
        .expect("healthy")
        .expect("record")
        .ledger
        .generation;

    // Replay nested `codex exec` sequence while idle: exit 0, empty stdout/stderr, ledger untouched.
    for payload in [
        serde_json::json!({"session_id": "s-nested", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": r_exec, "from_interactive_session": true}),
        serde_json::json!({"session_id": "s-nested", "turn_id": "tn", "hook_event_name": "UserPromptSubmit", "cwd": root, "transcript_path": r_exec, "from_interactive_session": true}),
        serde_json::json!({"session_id": "s-nested", "turn_id": "tn", "hook_event_name": "Stop", "cwd": root, "transcript_path": r_exec}),
        serde_json::json!({"session_id": "s-nested", "hook_event_name": "SessionEnd", "reason": "other", "cwd": root, "transcript_path": r_exec}),
    ] {
        let out = run_hook(root, "panel-idle", "owner-idle", "codex", &json_bytes(&payload));
        assert_eq!(out.status.code(), Some(0), "nested exec must exit 0 quietly");
        assert!(out.stdout.is_empty(), "nested exec stdout must stay empty");
        assert!(out.stderr.is_empty(), "nested exec stderr must stay empty");
    }

    // Missing, truncated, oversized, directory (null transcript_path), and symlinked rollouts also refuse quietly.
    for tp in bad_rollout_paths(root) {
        let payload = serde_json::json!({"session_id": "s-bad", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": tp});
        let out = run_hook(root, "panel-idle", "owner-idle", "codex", &json_bytes(&payload));
        assert_eq!(out.status.code(), Some(0), "bad rollout {tp} must exit 0 quietly");
        assert!(out.stdout.is_empty());
        assert!(out.stderr.is_empty());
    }

    assert!(
        store.read("panel-idle").is_err(),
        "refused nested events still truncate the launch health marker"
    );
    let kept = store.read_report("panel-idle").expect("report").expect("record");
    assert_eq!(kept.ledger.session_id, "s1");
    assert_eq!(kept.ledger.generation, gen_before);
    assert_eq!(kept.ledger.state, TurnState::Finished);

    // Genuine interactive `/new` replay still adopts s2 cleanly.
    for payload in [
        serde_json::json!({"session_id": "s2", "hook_event_name": "SessionStart", "source": "startup", "cwd": root, "transcript_path": r2}),
        serde_json::json!({"session_id": "s2", "turn_id": "t2", "hook_event_name": "UserPromptSubmit", "cwd": root, "transcript_path": r2}),
    ] {
        let out = run_hook(root, "panel-idle", "owner-idle", "codex", &json_bytes(&payload));
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stdout.is_empty());
        assert!(out.stderr.is_empty());
    }
    let adopted = store.read_report("panel-idle").expect("report").expect("record");
    assert_eq!(adopted.ledger.session_id, "s2");
    assert_eq!(adopted.ledger.generation, gen_before + 1);
    assert_eq!(adopted.ledger.state, TurnState::Working);
}
