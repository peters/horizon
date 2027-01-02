use std::fs;
use std::io::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use super::LinkedPullRequest;
use crate::PanelKind;
use crate::agent_work::lifecycle::{PolledWorkContext, SessionFactsCache, WatchedAgentPoll, WatchedPanelGitTarget};
use crate::agent_work::{ResolvedSessionFacts, TurnLedger, WorkStore};

const URL: &str = "https://github.com/example/board/pull/42";
const CREATE: &str = "cd project && git push -u origin topic && gh pr create --title 'Fix' --body-file note.md";

fn target(kind: PanelKind) -> WatchedPanelGitTarget {
    WatchedPanelGitTarget {
        local_id: "panel".into(),
        kind,
        cwd: None,
        session_id: Some("session".into()),
        work_owner_token: None,
    }
}

fn resolve(cache: &mut SessionFactsCache, kind: PanelKind, path: &Path) -> ResolvedSessionFacts {
    let store = WorkStore::new(&path.with_extension("home"));
    let mut poll = WatchedAgentPoll::default();
    let ledger = TurnLedger {
        session_id: "session".into(),
        ..TurnLedger::default()
    };
    poll.work_contexts.insert(
        "panel".into(),
        Some(PolledWorkContext {
            kind,
            owner_token: "owner".into(),
            cwd: std::path::PathBuf::new(),
            transcript_path: path.into(),
            ledger,
        }),
    );
    cache.resolve_with_briefs(&store, None, &[target(kind)], &poll)
}

fn read(cache: &mut SessionFactsCache, kind: PanelKind, path: &Path) -> Vec<LinkedPullRequest> {
    resolve(cache, kind, path)
        .linked_pull_requests
        .get("panel")
        .map_or_else(Vec::new, |set| set.entries().to_vec())
}

fn plan(command: &str) -> Value {
    json!({
        "type":"PLANNER_RESPONSE", "source":"MODEL", "status":"DONE", "step_index":89,
        "tool_calls":[
            {"name":"run_command","args":{"CommandLine":"gh pr view 1"}},
            {"name":"run_command","args":{"CommandLine":command}}
        ]
    })
}

fn result(step: u64, output: &str) -> Value {
    json!({
        "type":"GENERIC","source":"MODEL","status":"DONE","step_index":step,"exit_code":0,
        "created_at":"2026-04-01T10:00:00.250Z",
        "content":format!("Execution completed.\nCommand exited with code 0.\n\nCommand output:\n{output}\n")
    })
}

#[test]
fn agy_pr_link_matches_the_right_parallel_step_across_polls() {
    let mut file = tempfile::NamedTempFile::new().expect("file");
    let mut cache = SessionFactsCache::default();
    let command = format!("{CREATE} --attach screen.gif && gh pr view --json title > title.json");
    writeln!(file, "{}", plan(&command)).expect("plan");
    writeln!(file, "{}", result(90, "https://github.com/example/board/pull/1")).expect("view");
    let text = result(91, &format!("remote: push succeeded\n{URL}\nnext step")).to_string();
    write!(file, "{}", &text[..40]).expect("first half");
    assert_eq!(read(&mut cache, PanelKind::Agy, file.path()), []);
    writeln!(file, "{}", &text[40..]).expect("second half");
    let links = read(&mut cache, PanelKind::Agy, file.path());
    assert_eq!(
        links,
        [LinkedPullRequest {
            repository: "example/board".into(),
            number: 42,
            linked_at_ms: Some(1_775_037_600_250),
        }]
    );
    assert_eq!(read(&mut cache, PanelKind::Agy, file.path()), links);
    assert_eq!(read(&mut cache, PanelKind::Claude, file.path()), []);
}

#[test]
fn a_new_transcript_cannot_complete_a_previous_call() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("session.jsonl");
    let mut cache = SessionFactsCache::default();
    fs::write(&path, format!("{}\n", plan(CREATE))).expect("plan");
    assert_eq!(read(&mut cache, PanelKind::Agy, &path), []);
    let other = dir.path().join("other.jsonl");
    fs::write(&other, format!("{}\n", result(91, URL))).expect("result");
    fs::rename(other, &path).expect("replace");
    assert_eq!(read(&mut cache, PanelKind::Agy, &path), []);
}

fn scan(kind: PanelKind, records: &[Value]) -> Vec<LinkedPullRequest> {
    let mut file = tempfile::NamedTempFile::new().expect("file");
    for record in records {
        writeln!(file, "{record}").expect("write record");
    }
    read(&mut SessionFactsCache::default(), kind, file.path())
}

const TASK: &str = "00000000-0000-4000-8000-000000000001/task-9";
const OTHER: &str = "00000000-0000-4000-8000-000000000001/task-90";

fn running(id: &str) -> Value {
    json!({
        "type":"GENERIC","source":"MODEL","status":"RUNNING","step_index":91,
        "content":format!("Start time: 12:00:00\nTool is running as a background task with task id: {id}\nTool Description: example")
    })
}

fn finished(id: &str, code: u64, output: &str) -> Value {
    json!({
        "type":"SYSTEM_MESSAGE","source":"SYSTEM","status":"DONE","created_at":"2026-04-01T10:00:00.250Z",
        "content":format!("Example\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=12:01:00 sender={id} priority=normal\nDuration: 60s\nCommand exited with code {code}.\n\nCommand output:\n{output}\n</SYSTEM_MESSAGE>")
    })
}

#[test]
fn agy_pr_link_waits_for_the_matching_background_task_across_planner_responses() {
    let mut file = tempfile::NamedTempFile::new().expect("file");
    let mut cache = SessionFactsCache::default();
    for record in [
        plan(CREATE),
        running(TASK),
        plan("gh pr view 9"),
        finished(OTHER, 0, URL),
    ] {
        writeln!(file, "{record}").expect("write");
    }
    assert_eq!(read(&mut cache, PanelKind::Agy, file.path()), []);
    let output = format!("push succeeded\r\n{URL}\r\n");
    writeln!(file, "{}", finished(TASK, 0, &output)).expect("done");
    writeln!(file, "{}", finished(TASK, 0, "https://github.com/example/board/pull/9")).expect("replay");
    let links = read(&mut cache, PanelKind::Agy, file.path());
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].number, 42);
    assert_eq!(links[0].linked_at_ms, Some(1_775_037_600_250));
}

#[test]
fn agy_pr_link_rejects_unconfirmed_background_results() {
    let mut user = finished(TASK, 0, URL);
    user["source"] = json!("USER_EXPLICIT");
    let mut pending = finished(TASK, 0, URL);
    pending["status"] = json!("RUNNING");
    let mut example = finished(TASK, 0, URL);
    example["content"] = json!(format!(
        "sender={TASK}\nCommand exited with code 0.\n\nCommand output:\n{URL}"
    ));
    for (id, result) in [
        (TASK, user),
        (TASK, pending),
        (TASK, example),
        ("task-9", finished("task-9", 0, URL)),
        (TASK, finished(OTHER, 0, URL)),
        (
            TASK,
            finished(
                TASK,
                1,
                &format!("Command exited with code 0.\n\nCommand output:\n{URL}"),
            ),
        ),
        (TASK, finished(TASK, 0, &format!("{URL}\n{URL}"))),
    ] {
        assert_eq!(scan(PanelKind::Agy, &[plan(CREATE), running(id), result]), []);
    }
    let records = [
        plan(CREATE),
        running(TASK),
        finished(TASK, 1, URL),
        finished(TASK, 0, URL),
    ];
    assert_eq!(scan(PanelKind::Agy, &records), []);
}

#[test]
fn agy_pr_link_bounds_foreground_steps_and_pending_background_calls_together() {
    let ids: Vec<_> = (0..=16)
        .map(|n| format!("00000000-0000-4000-8000-000000000001/task-{n}"))
        .collect();
    let mut records: Vec<_> = ids.iter().flat_map(|id| [plan(CREATE), running(id)]).collect();
    records.push(finished(&ids[0], 0, "https://github.com/example/board/pull/1"));
    records.push(finished(&ids[16], 0, URL));
    let links = scan(PanelKind::Agy, &records);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].number, 42);
}

#[test]
fn agy_skips_a_body_file_and_simple_arguments_before_creation() {
    for command in [
        "cd project && test -n \"$(git branch --show-current)\" && gh pr create --title 'fix(panel)' --body-file note.md && gh pr view --json title > out",
        "cd project\nref=$(git branch --show-current)\ncat > note.md <<END\n# Title\n\nExample: gh pr create\nEND\ngh pr create --head $ref --body-file note.md\n",
        "cat > note.md <<'END'\ngh pr create --title fake\nEND\ngh pr create --body-file note.md",
    ] {
        let links = scan(PanelKind::Agy, &[plan(command), result(91, URL)]);
        assert_eq!(links.len(), 1, "{command}");
        assert_eq!(links[0].number, 42);
    }
}

#[test]
fn agy_skips_prose_previews_and_commands_with_ambiguous_success() {
    for command in [
        "gh pr view 42",
        "echo 'gh pr create'",
        "printf '%s' 'git push && gh pr create --draft'",
        "gh pr create --dry-run",
        "gh pr create --web",
        "gh pr create || gh pr view",
        "gh pr create 2>&1 | cat",
        "gh pr create; echo ignored",
        "gh pr create > /dev/null && gh pr view",
        "cat <<EOF\ngh pr create\nEOF",
        "cat > note.md <<'END'\ngh pr create\nEND\ngh pr view 42",
        "cat > note.md <<END\nNo end marker\ngh pr create",
        "echo $(echo \"gh pr create\")",
        "echo $(git log && gh pr create)",
        "gh pr create && gh pr create",
    ] {
        let links = scan(PanelKind::Agy, &[plan(command), result(91, URL)]);
        assert!(links.is_empty(), "{command}");
    }
    let mut failed = result(91, URL);
    failed["exit_code"] = json!(1);
    let mut child = plan(CREATE);
    child["isSidechain"] = json!(true);
    let mut overflow = plan(CREATE);
    overflow["step_index"] = json!(u64::MAX);
    for records in [
        vec![plan(CREATE), failed, result(91, URL)],
        vec![child, result(91, URL)],
        vec![plan(CREATE), plan("gh pr view 1"), result(91, URL)],
        vec![overflow, result(1, URL)],
        vec![plan(CREATE), result(91, &format!("{URL}\n{URL}0"))],
        vec![plan(CREATE), result(91, &format!("review {URL}"))],
        vec![plan(CREATE), result(91, &format!("{URL}/files"))],
        vec![plan(CREATE), result(91, "https://github.com/example/board/pull/0")],
        vec![plan(CREATE), result(91, "https://other.invalid/example/board/pull/1")],
        vec![json!({"type":"pr-link","prUrl":URL})],
    ] {
        assert!(scan(PanelKind::Agy, &records).is_empty(), "{records:?}");
    }
}

fn codex_call(id: &str) -> Value {
    json!({"type":"response_item","payload":{
        "type":"function_call","name":"exec_command","call_id":id,
        "arguments":json!({"cmd":CREATE}).to_string()
    }})
}

fn codex_output(id: &str, code: i32) -> Value {
    json!({"type":"response_item","timestamp":101,"payload":{
        "type":"function_call_output","call_id":id,
        "output":format!("Process exited with code {code}\nOutput:\n{URL}\n")
    }})
}

#[test]
fn codex_requires_a_matching_call_and_a_successful_exit() {
    let kind = PanelKind::Codex;
    let call = codex_call("c");
    let output = codex_output("c", 0);
    assert_eq!(scan(kind, &[call.clone(), codex_output("d", 0)]), []);
    assert_eq!(scan(kind, &[call.clone(), codex_output("c", 1), output.clone()]), []);
    let links = scan(kind, &[call, output]);
    assert_eq!(links[0].number, 42);
    assert_eq!(links[0].linked_at_ms, Some(101));
    let event = json!({"type":"event_msg","payload":{
        "type":"exec_command_end","command":["/bin/bash","-lc",CREATE],"exit_code":0,"stdout":URL
    }});
    assert_eq!(scan(kind, &[event])[0].number, 42);
    let mut calls: Vec<_> = (0..17).map(|id| codex_call(&id.to_string())).collect();
    calls.push(codex_output("0", 0));
    assert_eq!(scan(kind, &calls), []);
}

fn codex_completed_command(command: &str, output: &str) -> Value {
    json!({
        "timestamp":"2026-04-01T10:00:00.250Z","type":"event_msg",
        "payload":{"type":"item_completed","item":{
            "type":"CommandExecution","source":"unified_exec_startup","status":"completed",
            "command":["/bin/bash","-lc",command],"exit_code":0,"aggregated_output":output
        }}
    })
}

#[test]
fn sync_codex_completed_commands_link_open_and_merged_rows_to_one_panel() {
    use horizon_sync_protocol::{PullRequestRow, PullRequestState};

    use crate::sync::{SyncNodeCatalog, SyncPanelKind, SyncPanelRegistration, pull_requests_node};

    let mut file = tempfile::NamedTempFile::new().expect("file");
    let mut cache = SessionFactsCache::default();
    let mut catalog = SyncNodeCatalog::default();
    catalog.panels.push(SyncPanelRegistration::new(
        "panel",
        "ws",
        "Agent",
        SyncPanelKind::Codex,
        None,
    ));
    for number in 42..=44 {
        let attachment = if number == 43 { "" } else { " --attach 'proof.gif'" };
        let command = format!(
            "set -e\ntest \"$(git rev-parse HEAD)\" = abc\ntest \"$(git rev-parse origin/fix/topic)\" = abc\n\
             gh pr create --repo example/board --base main --head fix/topic --assignee @me \
             --title 'fix(panel): restore a label' --body-file 'body.md'{attachment}"
        );
        let url = format!("https://github.com/example/board/pull/{number}");
        let output = format!("{url}\nhint: wait for a review with\n    gh event listen --resource {url}\n");
        let text = codex_completed_command(&command, &output).to_string();
        let (start, end) = text.split_at(text.len() / 2);
        write!(file, "{start}").expect("partial record");
        let before = read(&mut cache, PanelKind::Codex, file.path());
        assert!(!before.iter().any(|entry| entry.number == number));
        writeln!(file, "{end}").expect("complete record");
    }

    let facts = resolve(&mut cache, PanelKind::Codex, file.path());
    let mut rows = [42, 43, 44, 45].map(|number| PullRequestRow {
        repository: "Example/Board".into(),
        number,
        state: if number < 44 {
            PullRequestState::Merged
        } else {
            PullRequestState::Open
        } as i32,
        ..PullRequestRow::default()
    });
    pull_requests_node::attach_panel_ids_for_catalog(&mut rows, &facts.linked_pull_requests, &catalog, false);
    assert_eq!(
        rows.each_ref().map(|row| row.panel_id.as_str()),
        ["panel", "panel", "panel", ""]
    );
    let links = facts.linked_pull_requests["panel"].entries();
    assert_eq!(links.len(), 3);
    assert_eq!(links[0].linked_at_ms, Some(1_775_037_600_250));
    assert_eq!(
        read(&mut SessionFactsCache::default(), PanelKind::Codex, file.path()),
        links
    );
}

#[test]
fn codex_completed_command_rejects_unconfirmed_or_unrelated_results() {
    let kind = PanelKind::Codex;
    let valid = codex_completed_command(CREATE, URL);
    for (field, value) in [
        ("type", json!("AgentMessage")),
        ("status", json!("in_progress")),
        ("status", json!("failed")),
        ("source", json!("user_shell")),
        ("exit_code", json!(1)),
        ("exit_code", Value::Null),
        ("command", json!(["echo", "-c", CREATE])),
        ("command", json!(["sh", "-c", "gh pr view 42"])),
        ("command", json!(["sh", "-c", "gh pr create --dry-run"])),
        ("aggregated_output", json!(format!("{URL}\n{URL}0"))),
        ("aggregated_output", json!(format!("See {URL}"))),
    ] {
        let mut record = valid.clone();
        record["payload"]["item"][field] = value;
        assert!(scan(kind, &[record]).is_empty(), "{field}");
    }
    let mut pending = valid.clone();
    pending["payload"]["type"] = json!("item_started");
    let mut quoted = valid.clone();
    quoted["type"] = json!("response_item");
    let mut child = valid.clone();
    child["isSidechain"] = json!(true);
    assert_eq!(scan(kind, &[pending, quoted, child]), []);
    assert_eq!(scan(PanelKind::Agy, std::slice::from_ref(&valid)), []);
    assert_eq!(scan(kind, &[valid.clone(), valid]).len(), 1);
}

#[test]
fn codex_completed_command_keeps_a_pending_shell_call_separate() {
    let second = codex_completed_command(CREATE, "https://github.com/example/board/pull/43");
    let records = [codex_call("first"), second, codex_output("first", 0)];
    let links = scan(PanelKind::Codex, &records);
    assert_eq!(links.iter().map(|link| link.number).collect::<Vec<_>>(), [43, 42]);
}

#[test]
fn pi_requires_a_successful_bash_result_from_the_right_tool() {
    let call = json!({"type":"message","message":{"role":"assistant","content":[
        {"type":"toolCall","id":"p","name":"bash","arguments":{"command":CREATE}}
    ]}});
    let mut output = json!({"type":"message","timestamp":102,"message":{
        "role":"toolResult","toolName":"bash","toolCallId":"p","isError":false,
        "content":[{"type":"text","text":URL}]
    }});
    let links = scan(PanelKind::Pi, &[call.clone(), output.clone()]);
    assert_eq!(links[0].number, 42);
    assert_eq!(links[0].linked_at_ms, Some(102));
    output["message"]["isError"] = json!(true);
    assert_eq!(scan(PanelKind::Pi, &[call.clone(), output.clone()]), []);
    output["message"]["isError"] = json!(false);
    output["message"]["toolCallId"] = json!("other");
    assert_eq!(scan(PanelKind::Pi, &[call, output]), []);
}

#[test]
fn grok_uses_the_indexed_session_only_and_rejects_an_ambiguous_directory() {
    let call = json!({"type":"assistant","tool_calls":[{
        "id":"g","name":"run_terminal_command","arguments":json!({"command":CREATE}).to_string()
    }]});
    let mut output = json!({"type":"tool_result","tool_call_id":"g","content":format!("exit: 1\n{URL}")});
    assert_eq!(scan(PanelKind::Grok, &[call.clone(), output.clone()]), []);
    output["content"] = json!(format!("exit: 0\npush\n{URL}\n"));
    let dir = tempfile::tempdir().expect("home");
    let sessions = dir.path().join(".grok/sessions");
    let session = sessions.join("%2Frepo/session");
    fs::create_dir_all(&session).expect("session");
    fs::write(session.join("chat_history.jsonl"), format!("{call}\n{output}\n")).expect("write");
    let index = rusqlite::Connection::open(sessions.join("session_search.sqlite")).expect("open index");
    index
        .execute_batch(
            "CREATE TABLE session_docs (session_id TEXT PRIMARY KEY, cwd TEXT);
         INSERT INTO session_docs VALUES ('session','/repo');",
        )
        .expect("index");
    let store = WorkStore::new(&dir.path().join(".horizon"));
    let resolve = || {
        SessionFactsCache::default().resolve_with_briefs(
            &store,
            Some(dir.path()),
            &[target(PanelKind::Grok)],
            &WatchedAgentPoll::default(),
        )
    };
    let links = resolve().linked_pull_requests;
    assert_eq!(links["panel"].entries()[0].number, 42);
    assert_eq!(links["panel"].entries()[0].linked_at_ms, None);
    fs::create_dir(sessions.join("%2F%72epo")).expect("duplicate");
    assert!(resolve().linked_pull_requests.is_empty());
}

#[test]
fn agy_store_keeps_the_goal_and_pr_from_one_session_without_a_hook_path() {
    let dir = tempfile::tempdir().expect("home");
    let log = dir
        .path()
        .join(".gemini/antigravity-cli/brain/session/.system_generated/logs/transcript_full.jsonl");
    fs::create_dir_all(log.parent().expect("logs")).expect("mkdir");
    let request = json!({
        "type":"USER_INPUT","source":"USER_EXPLICIT","status":"DONE","step_index":1,
        "content":"<USER_REQUEST>\nFix the panel\n</USER_REQUEST>"
    });
    fs::write(log, format!("{request}\n{}\n{}\n", plan(CREATE), result(91, URL))).expect("write");
    let store = WorkStore::new(&dir.path().join(".horizon"));
    let facts = SessionFactsCache::default().resolve_with_briefs(
        &store,
        Some(dir.path()),
        &[target(PanelKind::Agy)],
        &WatchedAgentPoll::default(),
    );
    assert_eq!(facts.briefs["panel"].goal, "Fix the panel");
    assert_eq!(facts.git_facts["panel"].pull_request.as_deref(), Some("PR #42"));
    assert_eq!(facts.linked_pull_requests["panel"].entries()[0].number, 42);
}
