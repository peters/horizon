//! End-to-end exit code and output contract tests for `horizon --agent-work-hook`.
#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use horizon_core::PanelKind;
use horizon_core::agent_work::{
    SESSION_END_ARGUMENT, TurnState, WORK_KIND_ENV, WORK_OWNER_ENV, WORK_PANEL_ENV, WORK_ROOT_ENV, WORK_SESSION_ENV,
    WorkStore,
};

fn run_hook(root: &Path, panel: &str, owner: &str, kind: &str, stdin_bytes: &[u8]) -> Output {
    run_own_hook(&[], root, panel, owner, kind, stdin_bytes)
}

/// The hook that the plugin of Claude Code runs at the end of a session.
fn run_session_end(root: &Path, panel: &str, owner: &str, kind: &str, stdin_bytes: &[u8]) -> Output {
    run_own_hook(&[SESSION_END_ARGUMENT], root, panel, owner, kind, stdin_bytes)
}

fn run_own_hook(arguments: &[&str], root: &Path, panel: &str, owner: &str, kind: &str, stdin_bytes: &[u8]) -> Output {
    let mut hook = Command::new(env!("CARGO_BIN_EXE_horizon"));
    hook.arg("--agent-work-hook").args(arguments);
    // This test is the agent program, so its session is the one of the panel.
    run_hook_command(hook, root, panel, owner, kind, Some(&own_session()), stdin_bytes)
}

fn own_session() -> String {
    let session = rustix::process::getsid(None).expect("session of this test");
    session.as_raw_nonzero().to_string()
}

/// A background process in its own session without a terminal that runs the
/// hook, as the shared process of Codex does.
fn background_process() -> Command {
    let mut command = Command::new("perl");
    command
        .args([
            "-MPOSIX=setsid",
            "-e",
            "setsid() > 0 or exit 9; system(@ARGV); exit($? >> 8);",
        ])
        .args([env!("CARGO_BIN_EXE_horizon"), "--agent-work-hook"]);
    command
}

fn run_hook_command(
    mut command: Command,
    root: &Path,
    panel: &str,
    owner: &str,
    kind: &str,
    session: Option<&str>,
    stdin_bytes: &[u8],
) -> Output {
    let mut child = command
        .env_clear()
        .env(WORK_ROOT_ENV, root)
        .env(WORK_PANEL_ENV, panel)
        .env(WORK_OWNER_ENV, owner)
        .env(WORK_KIND_ENV, kind)
        .envs(session.map(|session| (WORK_SESSION_ENV, session)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn horizon --agent-work-hook");
    // A hook that drops its event does not read it, so the pipe can be closed.
    let written = child.stdin.take().expect("stdin pipe").write_all(stdin_bytes);
    assert!(
        written.is_ok() || written.is_err_and(|error| error.kind() == std::io::ErrorKind::BrokenPipe),
        "write hook stdin"
    );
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
fn a_shared_codex_process_reports_for_no_panel() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    // Two panels in one folder, both with their current owner value.
    let panels = [("panel-1", "owner-1", "s1"), ("panel-2", "owner-2", "s2")];
    let event = |session: &str, name: &str| {
        let rollout = root.join(format!("{session}.jsonl"));
        write_rollout(&rollout, session, "cli");
        json_bytes(&serde_json::json!({
            "session_id": session, "turn_id": "t1", "hook_event_name": name, "source": "startup",
            "cwd": root, "transcript_path": rollout,
        }))
    };
    for (panel, owner, session) in panels {
        store
            .register_owner(panel, PanelKind::Codex, owner, None, root)
            .expect("register");
        for name in ["SessionStart", "UserPromptSubmit"] {
            let out = run_hook(root, panel, owner, "codex", &event(session, name));
            assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        }
    }
    let ledgers = || panels.map(|(panel, ..)| format!("{:?}", store.read(panel).expect("healthy").expect("record")));
    let before = ledgers();
    assert!(before[0].contains("\"s1\"") && before[1].contains("\"s2\""));

    // The background process has the environment of the first panel, and runs
    // the hooks of both conversations.
    let own = own_session();
    for named in [Some(own.as_str()), Some(""), None] {
        for session in ["s1", "s2"] {
            let stop = event(session, "Stop");
            let out = run_hook_command(background_process(), root, "panel-1", "owner-1", "codex", named, &stop);
            assert_eq!(out.status.code(), Some(0), "Codex must see no error: {out:?}");
            assert_eq!(out.stdout, b"");
            let line = String::from_utf8_lossy(&out.stderr);
            assert!(line.lines().count() == 1 && line.contains("dropped an event"), "{line}");
            assert!(!line.contains("owner-1"), "{line}");
            assert_eq!(ledgers(), before, "{named:?} {session}");
        }
    }

    // Each Codex program that runs its own hooks reports for its panel.
    for (panel, owner, session) in panels {
        assert!(
            run_hook(root, panel, owner, "codex", &event(session, "Stop"))
                .status
                .success()
        );
    }
    for (panel, _, session) in panels {
        let ledger = store.read(panel).expect("healthy").expect("record").ledger;
        assert_eq!(ledger.session_id, session);
        assert_ne!(ledger.state, TurnState::Working);
    }
}

#[test]
fn the_session_of_the_agent_program_matters_only_for_codex() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    store
        .register_owner("panel-claude", PanelKind::Claude, "owner-1", Some("s1"), root)
        .expect("register");
    let start = json_bytes(&serde_json::json!({
        "session_id": "s1", "hook_event_name": "SessionStart", "source": "startup", "cwd": root,
        "transcript_path": root.join("s1.jsonl"),
    }));
    let out = run_hook_command(
        background_process(),
        root,
        "panel-claude",
        "owner-1",
        "claude",
        None,
        &start,
    );
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    let ledger = store.read("panel-claude").expect("healthy").expect("record").ledger;
    assert_eq!(ledger.session_id, "s1");
}

/// Holds the lock of the ledger record of `panel`, so that no hook can save an event.
fn hold_record(root: &Path, panel: &str) -> fs::File {
    let lock_path = fs::read_dir(root.join("agent-work"))
        .expect("agent-work dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.extension().and_then(|ext| ext.to_str()) == Some("lock")
                && fs::read_to_string(path.with_extension("json"))
                    .is_ok_and(|body| body.contains(&format!("\"{panel}\"")))
        })
        .expect("the lock file of the panel");
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open lock");
    lock_file.lock().expect("hold lock");
    lock_file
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
    let lock_file = hold_record(root, "panel-io");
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

fn claude_event(root: &Path, event: &str, extra: &serde_json::Value) -> Vec<u8> {
    let mut input = serde_json::json!({
        "session_id": "s1",
        "hook_event_name": event,
        "cwd": root,
        "transcript_path": root.join("s1.jsonl"),
    });
    for (name, value) in extra.as_object().expect("fields of the event") {
        input[name] = value.clone();
    }
    json_bytes(&input)
}

#[test]
fn only_a_clear_of_claude_code_gives_its_terminal_a_marker() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    store
        .register_owner("panel", PanelKind::Claude, "0f-owner", None, root)
        .expect("register claude");
    let run = |event: &str, extra: serde_json::Value| {
        let input = claude_event(root, event, &extra);
        let [out, end] = [run_hook, run_session_end].map(|hook| hook(root, "panel", "0f-owner", "claude", &input));
        assert_eq!(out.status.code(), Some(0), "{event} {extra}");
        assert!(out.stderr.is_empty(), "{event} {extra}");
        assert!(
            store.read("panel").is_ok(),
            "{event} {extra}: the ledger took the event"
        );
        if event == "SessionEnd" {
            assert_eq!(out, end, "{extra}");
        }
        String::from_utf8(out.stdout).expect("text")
    };

    let start = run("SessionStart", serde_json::json!({"source": "startup"}));
    assert!(!start.contains("terminalSequence"));
    for reason in [
        serde_json::json!("resume"),
        serde_json::json!("logout"),
        serde_json::json!("prompt_input_exit"),
        serde_json::json!("bypass_permissions_disabled"),
        serde_json::json!("other"),
        serde_json::json!("Clear"),
        serde_json::json!("clear "),
        serde_json::json!(["clear"]),
        serde_json::Value::Null,
    ] {
        assert_eq!(run("SessionEnd", serde_json::json!({"reason": reason})), "", "{reason}");
    }
    assert_eq!(run("SessionEnd", serde_json::json!({})), "");
    for (event, extra) in [
        (
            "SessionStart",
            serde_json::json!({"source": "clear", "reason": "clear"}),
        ),
        (
            "UserPromptSubmit",
            serde_json::json!({"prompt": "/clear", "reason": "clear"}),
        ),
        ("Stop", serde_json::json!({"reason": "clear"})),
    ] {
        assert!(!run(event, extra).contains("terminalSequence"), "{event}");
    }

    let clear = run("SessionEnd", serde_json::json!({"reason": "clear"}));
    let clear: serde_json::Value = serde_json::from_str(&clear).expect("one object");
    assert_eq!(
        clear,
        serde_json::json!({"terminalSequence": "\u{1b}]2;HORIZON_CLEAR:0f-owner\u{7}"})
    );

    store
        .register_owner("panel-codex", PanelKind::Codex, "0f-codex", None, root)
        .expect("register codex");
    let end = claude_event(root, "SessionEnd", &serde_json::json!({"reason": "clear"}));
    for hook in [run_hook, run_session_end] {
        let out = hook(root, "panel-codex", "0f-codex", "codex", &end);
        assert!(out.stdout.is_empty(), "Codex gets no marker");
    }
}

#[test]
fn a_clear_gives_the_marker_when_the_ledger_takes_no_event() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path();
    let store = WorkStore::new(root);
    store
        .register_owner("panel", PanelKind::Claude, "0f-owner", None, root)
        .expect("register claude");
    let _lock_file = hold_record(root, "panel");

    let end = |reason| claude_event(root, "SessionEnd", &serde_json::json!({"reason": reason}));
    for hook in [run_hook, run_session_end] {
        let clear = hook(root, "panel", "0f-owner", "claude", &end("clear"));
        assert_eq!(
            clear.status.code(),
            Some(0),
            "Claude Code reads only a hook that succeeds"
        );
        assert!(String::from_utf8_lossy(&clear.stdout).contains("HORIZON_CLEAR:0f-owner"));
        let error = String::from_utf8_lossy(&clear.stderr);
        assert_eq!(error.trim(), "agent work hook could not save evidence of a clear");

        let other = hook(root, "panel", "0f-owner", "claude", &end("other"));
        assert_eq!(other.status.code(), Some(1), "all other events fail as before");
        assert!(other.stdout.is_empty());
        assert!(String::from_utf8_lossy(&other.stderr).contains("WouldBlock"));
    }
}

/// Puts a pipe that nobody writes to in the place of the ledger record of the only panel. It holds back each hook, as a
/// disk that does not answer.
fn stall_record(root: &Path) -> PathBuf {
    let record = fs::read_dir(root.join("agent-work"))
        .expect("agent-work dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|extension| extension == "json"))
        .expect("the record of the panel");
    fs::remove_file(&record).expect("remove the record");
    let made = Command::new("mkfifo").arg(&record).status().expect("run mkfifo");
    assert!(made.success());
    record
}

/// Whether no hook holds the lock of `record`, now or soon. A hook that waits for a stalled record holds it.
fn is_free(record: &Path) -> bool {
    let lock = fs::File::open(record.with_extension("lock")).expect("open lock");
    let deadline = Instant::now() + Duration::from_secs(5);
    while lock.try_lock().is_err() {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// Ends the wait of a hook that still reads the stalled `record`.
fn free_reader(record: &Path) {
    use rustix::fs::{Mode, OFlags, open};
    let _ = open(
        record,
        OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    );
}

#[test]
fn a_clear_gives_the_marker_in_time_when_the_ledger_does_not_answer() {
    let temp = tempfile::tempdir().expect("fixture");
    let root = temp.path().to_path_buf();
    WorkStore::new(&root)
        .register_owner("panel", PanelKind::Claude, "0f-owner", None, &root)
        .expect("register claude");
    let record = stall_record(&root);

    for (reason, status, answer) in [("clear", 0, "HORIZON_CLEAR:0f-owner"), ("other", 1, "")] {
        let input = claude_event(&root, "SessionEnd", &serde_json::json!({"reason": reason}));
        let (ended, end) = std::sync::mpsc::channel();
        let hook_root = root.clone();
        std::thread::spawn(move || {
            let _ = ended.send(run_session_end(&hook_root, "panel", "0f-owner", "claude", &input));
        });
        // The limit of Claude Code is 1.5 s. This one is for a hook that never ends, so a busy computer cannot fail it.
        let out = end.recv_timeout(Duration::from_secs(20));
        let is_free = is_free(&record);
        // A test that fails must leave no process.
        free_reader(&record);

        let out = out.expect("the hook ends");
        assert_eq!(out.status.code(), Some(status), "{reason}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains(answer), "{out:?}");
        assert_eq!(out.stdout.is_empty(), answer.is_empty(), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("in time"), "{out:?}");
        assert!(is_free, "{reason}: no process of the hook goes on");
    }
}
