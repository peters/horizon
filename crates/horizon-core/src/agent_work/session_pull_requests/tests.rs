use std::collections::HashSet;
use std::io::Write;

use serde_json::json;

use super::super::ledger::{HookEvent, TurnLedger};
use super::super::repository::{
    JsonlGitScanState, RawSessionGitFacts, line_may_contain_git_facts, resolve_panel_git_facts, scan_jsonl_git_facts,
};
use super::command::command_runs_gh_pr_create;
use super::*;
use crate::runtime_state::AgentSessionCatalog;

#[test]
fn repository_name_validates_bounds_characters_and_case_insensitive_equality() {
    let valid = RepositoryName::parse("Example-1/board.rs_2-test").expect("valid repo");
    assert_eq!(valid.as_str(), "Example-1/board.rs_2-test");
    assert_eq!(valid.owner(), "Example-1");
    assert_eq!(valid.name(), "board.rs_2-test");
    assert_eq!(valid.to_string(), "Example-1/board.rs_2-test");

    let max_owner = "a".repeat(MAX_OWNER_LEN);
    let max_name = "b".repeat(MAX_REPO_NAME_LEN);
    assert!(RepositoryName::parse(&format!("{max_owner}/{max_name}")).is_some());

    let upper = RepositoryName::parse("Example/Board").expect("upper");
    let lower = RepositoryName::parse("example/board").expect("lower");
    assert_eq!(upper, lower);
    let mut set = HashSet::new();
    set.insert(upper);
    assert!(set.contains(&lower));

    for bad in [
        "",
        "example",
        "/board",
        "example/",
        "example/a/b",
        "example/.",
        "example/..",
        "bad_owner/board",
        "bad.owner/board",
        "example/bad space",
        "example/bad$char",
        &format!("{}/board", "a".repeat(MAX_OWNER_LEN + 1)),
        &format!("example/{}", "b".repeat(MAX_REPO_NAME_LEN + 1)),
    ] {
        assert!(RepositoryName::parse(bad).is_none(), "expected reject for {bad:?}");
    }
}

#[test]
fn github_pull_request_url_parser_accepts_only_strict_github_pull_urls() {
    for (url, expected_repo, expected_num) in [
        ("https://github.com/example/board/pull/2131", "example/board", 2131),
        ("https://github.com/Example/Board/pull/42/", "Example/Board", 42),
        ("https://github.com/example/board/pull/42/files", "example/board", 42),
        (
            "https://github.com/example/board/pull/42/commits?w=1#diff-1",
            "example/board",
            42,
        ),
        ("https://github.com/example/board/pull/42?w=1", "example/board", 42),
        (
            "https://github.com/example/board/pull/42#issuecomment-1",
            "example/board",
            42,
        ),
    ] {
        let (repo, num) = parse_github_pull_request_url(url).unwrap_or_else(|| panic!("expected valid: {url}"));
        assert_eq!(repo.as_str(), expected_repo);
        assert_eq!(num, expected_num);
    }

    for bad in [
        "http://github.com/example/board/pull/42",
        "https://github.com:443/example/board/pull/42",
        "https://user@github.com/example/board/pull/42",
        "https://user:pass@github.com/example/board/pull/42",
        "https://evil.example/example/board/pull/42",
        "https://api.github.com/example/board/pull/42",
        "https://github.com.evil.example/example/board/pull/42",
        "https://github.com/example/board/pulls/42",
        "https://github.com/example/board/issues/42",
        "https://github.com/example/board/pull/0",
        "https://github.com/example/board/pull/042",
        "https://github.com/example/board/pull/42.patch",
        "https://github.com/example/board/pull/42/checks",
        "https://github.com/example/board/pull/42/commits/abcdef",
        "https://github.com/example/../pull/42",
        "https://github.com/example/./pull/42",
    ] {
        assert_eq!(parse_github_pull_request_url(bad), None, "expected reject: {bad}");
    }
}

#[test]
fn source_ordering_upgrades_linked_to_opened_and_never_downgrades() {
    assert!(PullRequestSource::Linked < PullRequestSource::Opened);

    let repo = RepositoryName::parse("Example/Board").expect("repo");
    let lower_repo = RepositoryName::parse("example/board").expect("lower repo");

    let mut prs = SessionPullRequests::default();
    prs.record(Some(repo), 10, Some("feat/a"), Some(1000), PullRequestSource::Linked);
    prs.record(
        Some(lower_repo.clone()),
        10,
        Some("feat/b"),
        Some(2000),
        PullRequestSource::Opened,
    );
    assert_eq!(prs.len(), 1);
    let entry = &prs.entries()[0];
    assert_eq!(
        entry.repository.as_ref().map(RepositoryName::as_str),
        Some("Example/Board")
    );
    assert_eq!(entry.source, PullRequestSource::Opened);
    assert_eq!(entry.first_seen_at_ms, Some(1000));
    assert_eq!(entry.branch.as_deref(), Some("feat/a"));

    prs.record(Some(lower_repo), 10, None, Some(3000), PullRequestSource::Linked);
    assert_eq!(prs.len(), 1);
    assert_eq!(prs.entries()[0].source, PullRequestSource::Opened);
    assert_eq!(prs.entries()[0].first_seen_at_ms, Some(1000));
}

#[test]
fn two_repositories_with_same_number_and_repo_less_joining_rules() {
    let a = RepositoryName::parse("example/alpha").expect("a");
    let b = RepositoryName::parse("example/beta").expect("b");
    let c = RepositoryName::parse("example/gamma").expect("c");

    let mut prs = SessionPullRequests::default();
    prs.record(None, 7, None, Some(100), PullRequestSource::Linked);
    assert_eq!(prs.len(), 1);
    assert_eq!(prs.entries()[0].repository, None);
    prs.record(Some(a.clone()), 7, Some("feat/a"), Some(200), PullRequestSource::Opened);
    assert_eq!(prs.len(), 1);
    assert_eq!(prs.entries()[0].repository, Some(a));
    assert_eq!(prs.entries()[0].source, PullRequestSource::Opened);
    assert_eq!(prs.entries()[0].first_seen_at_ms, Some(100));

    prs.record(None, 7, None, Some(300), PullRequestSource::Linked);
    assert_eq!(prs.len(), 1);

    prs.record(Some(b), 7, None, Some(400), PullRequestSource::Linked);
    assert_eq!(prs.len(), 2);

    prs.record(None, 7, None, Some(500), PullRequestSource::Linked);
    assert_eq!(prs.len(), 3);
    assert_eq!(prs.entries()[2].repository, None);

    prs.record(Some(c.clone()), 7, None, Some(600), PullRequestSource::Opened);
    assert_eq!(prs.len(), 3);
    assert_eq!(prs.entries()[2].repository, Some(c));
    assert_eq!(prs.entries()[2].source, PullRequestSource::Opened);
    assert_eq!(prs.entries()[2].first_seen_at_ms, Some(500));
}

#[test]
fn eviction_keeps_opened_over_linked_evicts_oldest_and_allows_reentry() {
    let repo = RepositoryName::parse("example/board").expect("repo");
    let mut prs = SessionPullRequests::default();

    for n in 1..=70u64 {
        let source = if matches!(n, 1 | 25 | 50) {
            PullRequestSource::Opened
        } else {
            PullRequestSource::Linked
        };
        prs.record(
            Some(repo.clone()),
            n,
            None,
            Some(i64::try_from(n * 10).expect("ts")),
            source,
        );
    }
    assert_eq!(prs.len(), MAX_SESSION_PULL_REQUESTS);
    for opened in [1u64, 25, 50] {
        let entry = prs
            .iter()
            .find(|entry| entry.number == opened)
            .unwrap_or_else(|| panic!("missing opened PR #{opened}"));
        assert_eq!(entry.source, PullRequestSource::Opened);
    }
    assert!(!prs.iter().any(|entry| entry.number == 2));
    prs.record(Some(repo.clone()), 2, None, Some(9999), PullRequestSource::Linked);
    assert_eq!(prs.len(), MAX_SESSION_PULL_REQUESTS);
    let returned = prs.iter().find(|entry| entry.number == 2).expect("returned");
    assert_eq!(returned.first_seen_at_ms, Some(9999));

    let mut all_opened = SessionPullRequests::default();
    for n in 1..=65u64 {
        all_opened.record(
            Some(repo.clone()),
            n,
            None,
            Some(i64::try_from(n).expect("ts")),
            PullRequestSource::Opened,
        );
    }
    assert_eq!(all_opened.len(), MAX_SESSION_PULL_REQUESTS);
    assert!(!all_opened.iter().any(|entry| entry.number == 1));
    assert!(all_opened.iter().any(|entry| entry.number == 2));
    assert!(all_opened.iter().any(|entry| entry.number == 65));
}

#[test]
fn shell_command_matcher_detects_gh_pr_create_and_rejects_help_and_quotes() {
    for yes in [
        "gh pr create --fill",
        "gh -R example/board pr create --title \"feat: test\"",
        "gh --repo=example/board pr --draft create",
        "gh pr -R \"example/board\" create --body \"see --help\"",
        "git push -u origin feat/x && gh pr create --base main",
        "GH_TOKEN=abc gh pr create --fill",
        "env FOO=bar gh pr create --fill",
        "gh pr create --body-file - <<'EOF'\nhello\nEOF",
        "grep x <<<\"$body\"\ngh pr create --fill",
        "grep x <<< word; gh pr create --fill",
        "cd board && \\\n  gh pr create --fill",
        "gh pr create\\\n  --title \"t\" \\\n  --body x",
        "if gh pr create --fill; then echo done; fi",
        "url=$(gh pr create --fill)",
        "url=\"$(gh pr create --fill)\"",
        "gh pr create --title \"t\" --body \"$(cat <<'EOF'\nRun \"horizon --help\" first, it's (not) \"-h\"\nEOF\n)\"",
        "gh pr create --body \"$(printf '%s' \"$(cat \"notes --help\")\" -h)\" --fill",
        "gh pr create --body \"$(cat <<'EOF'\nno end of the text \"--help\"",
    ] {
        assert!(command_runs_gh_pr_create(yes), "expected match: {yes}");
    }

    for no in [
        "gh pr create --help",
        "gh pr create -h",
        "gh pr --help create",
        "gh --help pr create",
        "gh help pr create",
        "echo \"gh pr create\"",
        "echo 'gh pr create'",
        "echo gh pr create",
        "# gh pr create",
        "gh pr view 42",
        "gh pr comment 42 --body \"gh pr create\"",
        "cat <<'EOF'\ngh pr create\nEOF",
        "cat<<'EOF'\ngh pr create\nEOF",
        "gh issue create --title \"pr\"",
        "\"gh\" pr create",
        "gh pr comment 42 --body \"$(cat <<'EOF'\ngh pr create \"now\"\ngh pr create\nEOF\n)\"",
        "echo \"$(date) gh pr create\"",
        "gh pr create --body \"$(cat notes)\" --help",
        "echo if gh pr create",
    ] {
        assert!(!command_runs_gh_pr_create(no), "expected reject: {no}");
    }
}

#[test]
fn deeply_nested_substitutions_end_without_a_match_or_a_stack_overflow() {
    let nested = format!("echo gh pr create {}", "\"$(".repeat(16_000));
    assert!(!command_runs_gh_pr_create(&nested));
    let grouped = format!("echo gh pr create {}", "(".repeat(60_000));
    assert!(!command_runs_gh_pr_create(&grouped));
}

#[test]
fn repeated_pr_links_five_thousand_times_yield_one_entry_with_first_timestamp() {
    let dir = tempfile::tempdir().expect("fixture");
    let tx = dir.path().join("links.jsonl");
    let mut file = std::fs::File::create(&tx).expect("create");
    for idx in 0..5_000u64 {
        let sec = idx % 60;
        let min = (idx / 60) % 60;
        let hour = (idx / 3600) % 24;
        writeln!(
            file,
            r#"{{"type":"pr-link","prNumber":2131,"prUrl":"https://github.com/Example/Board/pull/2131","prRepository":"Example/Board","timestamp":"2026-12-10T{hour:02}:{min:02}:{sec:02}.000Z","sessionId":"s1"}}"#
        )
        .expect("write");
    }
    file.flush().expect("flush");

    let mut state = JsonlGitScanState::default();
    let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
    assert_eq!(facts.pull_requests.len(), 1);
    let entry = &facts.pull_requests.entries()[0];
    assert_eq!(
        entry.repository.as_ref().map(RepositoryName::as_str),
        Some("Example/Board")
    );
    assert_eq!(entry.number, 2131);
    assert_eq!(entry.source, PullRequestSource::Linked);
    assert_eq!(entry.first_seen_at_ms, Some(1_796_860_800_000));
}

#[test]
fn tool_result_in_later_poll_errors_url_cap_tracker_cap_and_sidechain_filtering() {
    let dir = tempfile::tempdir().expect("fixture");
    let tx = dir.path().join("opened.jsonl");

    let poll1 = concat!(
        "{\"type\":\"assistant\",\"timestamp\":\"2026-12-10T12:00:00.000Z\",\"gitBranch\":\"feat/prs\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"tu-1\",\"name\":\"Bash\",\"input\":{\"command\":\"gh pr create --fill\"}}]}}\n",
        "{\"type\":\"pr-link\",\"isSidechain\":true,\"prNumber\":999,\"prUrl\":\"https://github.com/example/board/pull/999\",\"timestamp\":\"2026-12-10T12:00:01.000Z\"}\n",
        "{\"type\":\"pr-link\",\"recordType\":\"summary\",\"prNumber\":998,\"prUrl\":\"https://github.com/example/board/pull/998\",\"timestamp\":\"2026-12-10T12:00:01.000Z\"}\n",
        "{\"type\":\"assistant\",\"isSidechain\":true,\"timestamp\":\"2026-12-10T12:00:02.000Z\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"tu-side\",\"name\":\"Bash\",\"input\":{\"command\":\"gh pr create --fill\"}}]}}\n",
        "{\"type\":\"user\",\"isSidechain\":true,\"timestamp\":\"2026-12-10T12:00:03.000Z\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"tu-side\",\"content\":\"https://github.com/example/board/pull/997\\n\"}]}}\n",
    );
    std::fs::write(&tx, poll1).expect("write poll1");

    let mut state = JsonlGitScanState::default();
    let facts1 = scan_jsonl_git_facts(&tx, &mut state).expect("facts1");
    assert!(facts1.pull_requests.is_empty());

    let mut append = std::fs::OpenOptions::new().append(true).open(&tx).expect("append");
    writeln!(
        append,
        "{}",
        json!({
            "type": "user",
            "timestamp": "2026-12-10T12:00:05.000Z",
            "message": {
                "content": [{
                    "type": "tool_result",
                    "tool_use_id": "tu-1",
                    "is_error": false,
                    "content": "https://github.com/example/board/pull/1\nhttps://github.com/example/board/pull/2\nhttps://github.com/example/board/pull/3\nhttps://github.com/example/board/pull/4\nhttps://github.com/example/board/pull/5\nhttps://github.com/example/board/pull/6\n"
                }]
            }
        })
    )
    .expect("write result");
    writeln!(
        append,
        "{}",
        json!({
            "type": "assistant",
            "timestamp": "2026-12-10T12:00:06.000Z",
            "message": {"content": [{"type": "tool_use", "id": "tu-err", "name": "Bash", "input": {"command": "gh pr create --fill"}}]}
        })
    )
    .expect("write err call");
    writeln!(
        append,
        "{}",
        json!({
            "type": "user",
            "timestamp": "2026-12-10T12:00:07.000Z",
            "message": {"content": [{"type": "tool_result", "tool_use_id": "tu-err", "is_error": true, "content": "already exists: https://github.com/example/board/pull/77"}]}
        })
    )
    .expect("write err result");
    append.flush().expect("flush");

    let facts2 = scan_jsonl_git_facts(&tx, &mut state).expect("facts2");
    let numbers: Vec<u64> = facts2.pull_requests.iter().map(|entry| entry.number).collect();
    assert_eq!(numbers, vec![1, 2, 3, 4]);
    assert!(facts2.pull_requests.iter().all(|entry| {
        entry.source == PullRequestSource::Opened
            && entry.branch.as_deref() == Some("feat/prs")
            && entry.first_seen_at_ms == Some(1_796_904_005_000)
    }));

    let mut tracker = PrCreateTracker::default();
    for idx in 1..=17u32 {
        tracker.track_id_for_test(&format!("id-{idx}"));
    }
    assert!(!tracker.take_open_for_test("id-1"));
    assert!(tracker.take_open_for_test("id-2"));
    assert!(tracker.take_open_for_test("id-17"));
}

#[test]
fn codex_rollout_function_call_and_error_exit_code_handling() {
    let dir = tempfile::tempdir().expect("fixture");
    let tx = dir.path().join("codex.jsonl");
    let lines = [
        json!({
            "timestamp": "2026-12-10T12:10:00.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "name": "exec_command",
                "call_id": "call-ok",
                "arguments": "{\"cmd\":\"gh pr create --fill\"}"
            }
        }),
        json!({
            "timestamp": "2026-12-10T12:10:02.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call_output",
                "call_id": "call-ok",
                "output": "Process exited with code 0\nOutput:\nhttps://github.com/example/board/pull/301\n"
            }
        }),
        json!({
            "timestamp": "2026-12-10T12:10:03.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "name": "exec_command",
                "call_id": "call-fail",
                "arguments": "{\"cmd\":\"gh pr create --fill\"}"
            }
        }),
        json!({
            "timestamp": "2026-12-10T12:10:04.000Z",
            "type": "response_item",
            "payload": {
                "type": "function_call_output",
                "call_id": "call-fail",
                "output": "Process exited with code 1\nOutput:\nhttps://github.com/example/board/pull/302\n"
            }
        }),
        json!({
            "timestamp": "2026-12-10T12:10:05.000Z",
            "type": "response_item",
            "payload": {
                "type": "local_shell_call",
                "call_id": "call-json-ok",
                "action": {"type": "exec", "command": ["bash", "-lc", "gh -R example/other pr create --fill"]}
            }
        }),
        json!({
            "timestamp": "2026-12-10T12:10:06.000Z",
            "type": "response_item",
            "payload": {
                "type": "local_shell_call_output",
                "call_id": "call-json-ok",
                "output": "{\"output\":\"https://github.com/example/other/pull/303\\n\",\"metadata\":{\"exit_code\":0}}"
            }
        }),
    ];
    let mut body = String::new();
    for line in lines {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    std::fs::write(&tx, body).expect("write codex");

    let mut state = JsonlGitScanState::default();
    let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
    assert_eq!(facts.pull_requests.len(), 2);
    assert_eq!(facts.pull_requests.entries()[0].number, 301);
    assert_eq!(
        facts.pull_requests.entries()[0]
            .repository
            .as_ref()
            .map(RepositoryName::as_str),
        Some("example/board")
    );
    assert_eq!(facts.pull_requests.entries()[0].source, PullRequestSource::Opened);
    assert_eq!(facts.pull_requests.entries()[1].number, 303);
    assert_eq!(
        facts.pull_requests.entries()[1]
            .repository
            .as_ref()
            .map(RepositoryName::as_str),
        Some("example/other")
    );
    assert_eq!(facts.pull_requests.entries()[1].source, PullRequestSource::Opened);
}

#[test]
fn cheap_filter_skips_tool_results_until_pr_create_id_is_open() {
    let tool_result = br#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu-1","content":"https://github.com/example/board/pull/42"}]}}"#;
    let codex_output = br#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"https://github.com/example/board/pull/42"}}"#;
    let pi_result = br#"{"type":"message","message":{"role":"toolResult","toolCallId":"c1","content":"https://github.com/example/board/pull/42"}}"#;
    let gh_create = br#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-1","name":"Bash","input":{"command":"gh pr create --fill"}}]}}"#;

    assert!(line_may_contain_git_facts(gh_create, false));
    assert!(!line_may_contain_git_facts(tool_result, false));
    assert!(!line_may_contain_git_facts(codex_output, false));
    assert!(!line_may_contain_git_facts(pi_result, false));
    assert!(line_may_contain_git_facts(tool_result, true));
    assert!(line_may_contain_git_facts(codex_output, true));
    assert!(line_may_contain_git_facts(pi_result, true));
}

#[test]
fn bad_host_port_and_credentials_are_rejected_in_links_and_tool_results() {
    let dir = tempfile::tempdir().expect("fixture");
    let tx = dir.path().join("bad-urls.jsonl");
    let content = concat!(
        "{\"type\":\"pr-link\",\"prUrl\":\"https://evil.example/example/board/pull/10\",\"timestamp\":\"2026-12-10T12:00:00.000Z\"}\n",
        "{\"type\":\"pr-link\",\"prUrl\":\"https://github.com:443/example/board/pull/11\",\"timestamp\":\"2026-12-10T12:00:01.000Z\"}\n",
        "{\"type\":\"pr-link\",\"prUrl\":\"https://user:pass@github.com/example/board/pull/12\",\"timestamp\":\"2026-12-10T12:00:02.000Z\"}\n",
        "{\"type\":\"pr-link\",\"prNumber\":13,\"prUrl\":\"https://evil.example/example/board/pull/13\",\"timestamp\":\"2026-12-10T12:00:03.000Z\"}\n",
        "{\"type\":\"assistant\",\"timestamp\":\"2026-12-10T12:00:04.000Z\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"tu-bad\",\"name\":\"Bash\",\"input\":{\"command\":\"gh pr create --fill\"}}]}}\n",
        "{\"type\":\"user\",\"timestamp\":\"2026-12-10T12:00:05.000Z\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"tu-bad\",\"content\":\"https://evil.example/example/board/pull/14 https://github.com:443/example/board/pull/15 https://user@github.com/example/board/pull/16 https://evil.example/?next=https://github.com/example/board/pull/17\"}]}}\n",
    );
    std::fs::write(&tx, content).expect("write");

    let mut state = JsonlGitScanState::default();
    let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
    assert!(facts.pull_requests.is_empty());
}

#[test]
fn pi_tool_call_result_and_case_upgrade_preserve_first_spelling_and_timestamp() {
    let dir = tempfile::tempdir().expect("fixture");
    let tx = dir.path().join("pi.jsonl");
    let lines = [
        json!({
            "type": "pr-link",
            "prNumber": 55,
            "prUrl": "https://github.com/Example/Board/pull/55",
            "prRepository": "Example/Board",
            "timestamp": "2026-12-10T12:00:00.000Z"
        }),
        json!({
            "type": "message",
            "timestamp": "2026-12-10T12:01:00.000Z",
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "toolCall",
                    "id": "pi-ok",
                    "name": "bash",
                    "arguments": {"command": "gh pr create --fill"}
                }]
            }
        }),
        json!({
            "type": "message",
            "timestamp": "2026-12-10T12:01:05.000Z",
            "message": {
                "role": "toolResult",
                "toolCallId": "pi-ok",
                "content": [{"type": "text", "text": "https://github.com/example/board/pull/55\n"}]
            }
        }),
        json!({
            "type": "message",
            "timestamp": "2026-12-10T12:02:00.000Z",
            "message": {
                "role": "assistant",
                "content": [{
                    "type": "toolCall",
                    "id": "pi-err",
                    "name": "bash",
                    "arguments": {"command": "gh pr create --fill"}
                }]
            }
        }),
        json!({
            "type": "message",
            "timestamp": "2026-12-10T12:02:05.000Z",
            "message": {
                "role": "toolResult",
                "toolCallId": "pi-err",
                "isError": true,
                "content": "https://github.com/example/board/pull/56"
            }
        }),
    ];
    let mut body = String::new();
    for line in lines {
        body.push_str(&line.to_string());
        body.push('\n');
    }
    std::fs::write(&tx, body).expect("write");

    let mut state = JsonlGitScanState::default();
    let facts = scan_jsonl_git_facts(&tx, &mut state).expect("facts");
    assert_eq!(facts.pull_requests.len(), 1);
    let entry = &facts.pull_requests.entries()[0];
    assert_eq!(
        entry.repository.as_ref().map(RepositoryName::as_str),
        Some("Example/Board")
    );
    assert_eq!(entry.number, 55);
    assert_eq!(entry.source, PullRequestSource::Opened);
    assert_eq!(entry.first_seen_at_ms, Some(1_796_904_000_000));
}

#[test]
fn scan_reset_on_truncation_or_file_replacement_clears_pull_requests_and_tracker() {
    let dir = tempfile::tempdir().expect("fixture");
    let tx = dir.path().join("reset.jsonl");
    let first = concat!(
        "{\"type\":\"pr-link\",\"prNumber\":42,\"prUrl\":\"https://github.com/example/board/pull/42\",\"timestamp\":\"2026-12-10T12:00:00.000Z\"}\n",
        "{\"type\":\"assistant\",\"timestamp\":\"2026-12-10T12:00:01.000Z\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"open-1\",\"name\":\"Bash\",\"input\":{\"command\":\"gh pr create --fill\"}}]}}\n",
    );
    std::fs::write(&tx, first).expect("write first");

    let mut state = JsonlGitScanState::default();
    let facts1 = scan_jsonl_git_facts(&tx, &mut state).expect("facts1");
    assert_eq!(facts1.pull_requests.len(), 1);

    let truncated = "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"open-1\",\"content\":\"https://github.com/example/board/pull/99\"}]}}\n";
    assert!(truncated.len() < first.len());
    std::fs::write(&tx, truncated).expect("truncate");
    let facts2 = scan_jsonl_git_facts(&tx, &mut state).expect("facts2");
    assert!(facts2.pull_requests.is_empty());

    // Replace with a new file identity (atomic rename) even if longer than the old file.
    let mut state = JsonlGitScanState::default();
    std::fs::write(&tx, first).expect("reseed");
    let facts3 = scan_jsonl_git_facts(&tx, &mut state).expect("facts3");
    assert_eq!(facts3.pull_requests.len(), 1);

    let replacement = dir.path().join("replacement.jsonl");
    let longer = format!(
        "{}{}",
        "{\"type\":\"user\",\"pad\":\"",
        "x".repeat(first.len() + 64) + "\"}\n"
    );
    std::fs::write(&replacement, longer).expect("write replacement");
    std::fs::rename(&replacement, &tx).expect("rename");
    let facts4 = scan_jsonl_git_facts(&tx, &mut state).expect("facts4");
    assert!(facts4.pull_requests.is_empty());
}

#[test]
fn hook_pr_url_adds_linked_entry_and_joins_transcript_without_changing_desktop_label() {
    let mut ledger = TurnLedger::default();
    let start: HookEvent = serde_json::from_str(
        r#"{"session_id":"s1","prompt_id":"p1","hook_event_name":"UserPromptSubmit","gitBranch":"feat/one"}"#,
    )
    .expect("start");
    ledger.apply(&start, 100);
    let post: HookEvent = serde_json::from_str(
        r#"{"session_id":"s1","prompt_id":"p1","hook_event_name":"PostToolUse","tool_use_id":"t1","prUrl":"https://github.com/example/board/pull/142"}"#,
    )
    .expect("post");
    ledger.apply(&post, 200);

    let ledger_facts = ledger.git_facts();
    assert_eq!(ledger_facts.pull_requests.len(), 1);
    assert_eq!(ledger_facts.pull_requests.entries()[0].number, 142);
    assert_eq!(ledger_facts.pull_requests.entries()[0].repository, None);
    assert_eq!(
        ledger_facts.pull_requests.entries()[0].source,
        PullRequestSource::Linked
    );

    let mut session_facts = RawSessionGitFacts::default();
    session_facts.pull_requests.record(
        RepositoryName::parse("example/board"),
        142,
        Some("feat/one"),
        Some(1_796_904_000_000),
        PullRequestSource::Opened,
    );
    let resolved = resolve_panel_git_facts(Some("main"), &ledger_facts, &session_facts);
    assert_eq!(resolved.pull_request, None);
    assert_eq!(resolved.pull_requests.len(), 1);
    assert_eq!(resolved.pull_requests.entries()[0].source, PullRequestSource::Opened);
    assert_eq!(
        resolved.pull_requests.entries()[0]
            .repository
            .as_ref()
            .map(RepositoryName::as_str),
        Some("example/board")
    );
}

#[test]
fn read_session_git_facts_records_valid_github_pr_url_as_linked_and_rejects_bad_host() {
    let temp = tempfile::tempdir().expect("temp dir");
    let codex_dir = temp.path().join(".codex");
    std::fs::create_dir_all(&codex_dir).expect("codex dir");
    let sqlite_path = codex_dir.join("state_5.sqlite");
    let conn = rusqlite::Connection::open(&sqlite_path).expect("open sqlite");
    conn.execute_batch(
        "CREATE TABLE threads (
            id TEXT PRIMARY KEY,
            rollout_path TEXT NOT NULL,
            source TEXT NOT NULL,
            title TEXT NOT NULL,
            cwd TEXT NOT NULL,
            updated_at INTEGER NOT NULL,
            archived INTEGER NOT NULL DEFAULT 0,
            git_branch TEXT,
            pr_number INTEGER,
            pr_url TEXT,
            pull_request TEXT
        );",
    )
    .expect("schema");
    conn.execute(
        "INSERT INTO threads VALUES ('s-ok', '', 'cli', 't1', '/repo', 100, 0, 'feat/one', NULL, 'https://github.com/Example/Board/pull/42', NULL)",
        [],
    )
    .expect("insert ok");
    conn.execute(
        "INSERT INTO threads VALUES ('s-bad', '', 'cli', 't2', '/repo', 100, 0, 'feat/two', NULL, 'https://evil.example/example/board/pull/99', NULL)",
        [],
    )
    .expect("insert bad");
    drop(conn);

    let facts = AgentSessionCatalog::read_codex_git_facts_in_home(temp.path(), &["s-ok", "s-bad"]);
    let ok = facts.get("s-ok").expect("s-ok");
    assert_eq!(ok.db_facts.pull_requests.len(), 1);
    let entry = &ok.db_facts.pull_requests.entries()[0];
    assert_eq!(
        entry.repository.as_ref().map(RepositoryName::as_str),
        Some("Example/Board")
    );
    assert_eq!(entry.number, 42);
    assert_eq!(entry.branch.as_deref(), Some("feat/one"));
    assert_eq!(entry.source, PullRequestSource::Linked);

    let bad = facts.get("s-bad").expect("s-bad");
    assert!(bad.db_facts.pull_requests.is_empty());
}
