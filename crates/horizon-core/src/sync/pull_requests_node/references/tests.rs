#![cfg(unix)]

use std::fs;
use std::path::PathBuf;

use horizon_sync_protocol::{PullRequestMerge, PullRequestReach, PullRequestState};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::sync::repo_clone_node::tests::write_executable_script;

struct Fixture {
    dir: TempDir,
    gh: PathBuf,
    references: GithubReferences,
}

impl Fixture {
    /// A stand-in `gh` that writes its arguments to `calls`, prints `stdout`, and exits with `code`.
    fn new(stdout: &Value, code: i32) -> Self {
        Self::with_script(
            &stdout.to_string(),
            &format!("cat \"$dir/err\" >&2\ncat \"$dir/out\"\nexit {code}"),
        )
    }

    fn with_script(stdout: &str, end: &str) -> Self {
        let dir = TempDir::new().expect("tempdir");
        fs::write(dir.path().join("out"), stdout).expect("stdout");
        fs::write(dir.path().join("err"), "").expect("stderr");
        let script = format!(
            "#!/bin/sh\ndir=\"{}\"\necho \"$@\" >> \"$dir/calls\"\n{end}\n",
            dir.path().display()
        );
        let gh = write_executable_script(dir.path(), "gh", &script);
        Self {
            dir,
            gh,
            references: GithubReferences::default(),
        }
    }

    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    fn ask(&mut self, target: GithubReferenceTarget, now: Instant) -> Answer {
        self.references.answer(reference(target), Some(&self.gh), now)
    }

    /// Asks at the fixed time `now` until the `gh` call ends.
    fn settle(&mut self, target: &GithubReferenceTarget, now: Instant) -> Answer {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let answer = self.ask(target.clone(), now);
            if answer != Err(GithubReferenceStatus::Loading) {
                return answer;
            }
            assert!(Instant::now() < deadline, "gh call did not end");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn reference(target: GithubReferenceTarget) -> Reference {
    Reference {
        repository: "acme/parking-web".into(),
        target,
    }
}

fn look_up(target: &GithubReferenceTarget, stdout: &Value, code: i32) -> Answer {
    Fixture::new(stdout, code).settle(target, Instant::now())
}

fn graphql(item: &Value) -> Value {
    json!({"data": {"repository": {"item": item}}})
}

fn item(answer: Answer) -> GithubItem {
    match answer {
        Ok(GithubReferenceFound::Item(item)) => item,
        other => panic!("not an item: {other:?}"),
    }
}

fn issue(state: &str, reason: Option<&str>) -> Value {
    json!({
        "__typename": "Issue",
        "repository": {"nameWithOwner": "acme/parking-web"},
        "title": "The gate\nstays open",
        "issueState": state,
        "stateReason": reason,
        "updatedAt": "2026-03-10T10:00:00Z",
        "body": "The gate stays open after the last car. More text.",
    })
}

const NUMBER: GithubReferenceTarget = GithubReferenceTarget::Number(7);

fn commit() -> GithubReferenceTarget {
    GithubReferenceTarget::Commit("abcdef1".into())
}

#[test]
fn sync_github_references_node_finds_a_pull_request_outside_the_list() {
    let node = json!({
        "__typename": "PullRequest",
        "repository": {"nameWithOwner": "acme/parking-web"},
        "number": 7,
        "title": "Close the gate",
        "headRefName": "fix/gate",
        "state": "OPEN",
        "isDraft": false,
        "reviewDecision": "APPROVED",
        "updatedAt": "2025-01-10T10:00:00Z",
        "closedAt": null,
        "body": "## Purpose\n\nThe gate closes after the last car.\n\n![Gate](https://github.com/user-attachments/assets/1b2c)",
        "statusCheckRollup": {"state": "SUCCESS"},
        "mergeable": "MERGEABLE",
        "mergeStateStatus": "CLEAN",
    });
    let mut fixture = Fixture::new(&graphql(&node), 0);
    let Ok(GithubReferenceFound::PullRequest(row)) = fixture.settle(&NUMBER, Instant::now()) else {
        panic!("not a pull request");
    };
    assert_eq!((row.repository.as_str(), row.number), ("acme/parking-web", 7));
    assert_eq!(row.summary, "The gate closes after the last car.");
    assert_eq!(
        (row.state(), row.merge()),
        (PullRequestState::Open, PullRequestMerge::Ready)
    );
    assert!(!row.has_picture, "the home has pictures only for its list");
    assert!(row.panel_id.is_empty(), "references leave panel_id empty");
    assert_eq!(row.reach(), PullRequestReach::Unspecified);
    assert!(row.test_build.is_empty());

    let calls = fixture.calls().join("\n");
    assert!(
        calls.starts_with("api graphql --hostname github.com -f query="),
        "{calls}"
    );
    assert!(
        calls.ends_with("-f owner=acme -f name=parking-web -F number=7"),
        "{calls}"
    );
}

#[test]
fn sync_github_references_node_maps_the_states_of_an_issue() {
    let cases = [
        ("OPEN", None, GithubItemState::Open),
        ("OPEN", Some("REOPENED"), GithubItemState::Open),
        ("CLOSED", Some("COMPLETED"), GithubItemState::Completed),
        ("CLOSED", None, GithubItemState::Completed),
        ("CLOSED", Some("NOT_PLANNED"), GithubItemState::NotPlanned),
        ("CLOSED", Some("DUPLICATE"), GithubItemState::NotPlanned),
        ("SOMETHING_NEW", None, GithubItemState::Unspecified),
    ];
    for (state, reason, expected) in cases {
        let found = item(look_up(&NUMBER, &graphql(&issue(state, reason)), 0));
        assert_eq!(found.state(), expected, "{state} {reason:?}");
        assert!(!found.title.contains(char::is_control));
        assert_eq!(found.summary, "The gate stays open after the last car.");
        assert_eq!(Some(found.updated_ms), unix_ms("2026-03-10T10:00:00Z"));
    }
}

#[test]
fn sync_github_references_node_reads_the_message_and_checks_of_a_commit() {
    let node = |state: Value| {
        json!({
            "__typename": "Commit",
            "repository": {"nameWithOwner": "acme/parking-web"},
            "message": "fix(gate): close it (#7)\n\nThe gate closes after the last car.",
            "committedDate": "2026-03-10T10:00:00Z",
            "statusCheckRollup": state,
        })
    };
    let cases = [
        (json!({"state": "SUCCESS"}), GithubItemState::Succeeded),
        (json!({"state": "ERROR"}), GithubItemState::Failed),
        (json!({"state": "PENDING"}), GithubItemState::Running),
        (Value::Null, GithubItemState::Unspecified),
    ];
    for (rollup, expected) in cases {
        let found = item(look_up(&commit(), &graphql(&node(rollup.clone())), 0));
        assert_eq!(found.state(), expected, "{rollup}");
        assert_eq!(found.title, "fix(gate): close it (#7)");
        assert_eq!(found.summary, "The gate closes after the last car.");
    }
    let folder = json!({"__typename": "Tree"});
    assert_eq!(
        look_up(&commit(), &graphql(&folder), 0),
        Err(GithubReferenceStatus::NotFound)
    );
}

#[test]
fn sync_github_references_node_maps_the_result_of_a_workflow_run() {
    let cases = [
        ("completed", json!("success"), GithubItemState::Succeeded),
        ("completed", json!("failure"), GithubItemState::Failed),
        ("completed", json!("timed_out"), GithubItemState::Failed),
        ("completed", json!("cancelled"), GithubItemState::Cancelled),
        ("completed", json!("skipped"), GithubItemState::Unspecified),
        ("in_progress", Value::Null, GithubItemState::Running),
        ("queued", Value::Null, GithubItemState::Running),
    ];
    for (status, conclusion, expected) in cases {
        let run = json!({
            "repository": {"full_name": "acme/parking-web"},
            "name": "CI",
            "display_title": "Close the gate",
            "status": status,
            "conclusion": conclusion,
            "updated_at": "2026-03-10T10:00:00Z",
        });
        let mut fixture = Fixture::new(&run, 0);
        let found = item(fixture.settle(&GithubReferenceTarget::WorkflowRun(5), Instant::now()));
        assert_eq!(found.state(), expected, "{status} {conclusion}");
        assert_eq!((found.title.as_str(), found.summary.as_str()), ("Close the gate", "CI"));
        assert_eq!(
            fixture.calls(),
            ["api --hostname github.com repos/acme/parking-web/actions/runs/5"]
        );
    }
}

#[test]
fn sync_github_references_node_tells_a_missing_item_from_a_failure() {
    let run = GithubReferenceTarget::WorkflowRun(5);
    let missing = json!({"data": {"repository": null}, "errors": [{"type": "NOT_FOUND"}]});
    let forbidden = json!({"data": {"repository": null}, "errors": [{"type": "FORBIDDEN"}]});
    let cases = [
        (&NUMBER, missing, 1, GithubReferenceStatus::NotFound),
        (&NUMBER, forbidden, 1, GithubReferenceStatus::GhFailed),
        (&commit(), graphql(&Value::Null), 0, GithubReferenceStatus::NotFound),
        (&run, json!({"status": "404"}), 1, GithubReferenceStatus::NotFound),
        (&run, json!({"status": "500"}), 1, GithubReferenceStatus::GhFailed),
        (&NUMBER, json!({"data": {}}), 0, GithubReferenceStatus::GhFailed),
        (
            &NUMBER,
            json!({"message": "To get started, run gh auth login"}),
            4,
            GithubReferenceStatus::GhSignedOut,
        ),
    ];
    for (target, stdout, code, expected) in cases {
        assert_eq!(look_up(target, &stdout, code), Err(expected), "{stdout}");
    }
}

#[test]
fn sync_github_references_node_keeps_an_answer_for_its_time() {
    let start = Instant::now();
    let mut found = Fixture::new(&graphql(&issue("OPEN", None)), 0);
    assert!(found.settle(&NUMBER, start).is_ok());
    assert!(
        found
            .ask(NUMBER, start + ANSWER_TTL.saturating_sub(Duration::from_millis(1)))
            .is_ok()
    );
    assert_eq!(found.calls().len(), 1);
    assert!(found.settle(&NUMBER, start + ANSWER_TTL).is_ok());
    assert_eq!(found.calls().len(), 2);

    let mut failed = Fixture::new(&json!({}), 1);
    let error = Err(GithubReferenceStatus::GhFailed);
    assert_eq!(failed.settle(&NUMBER, start), error);
    let before = start + FAILED_COOLDOWN.saturating_sub(Duration::from_millis(1));
    assert_eq!(failed.ask(NUMBER, before), error);
    assert_eq!(failed.calls().len(), 1);
    assert_eq!(failed.settle(&NUMBER, start + FAILED_COOLDOWN), error);
    assert_eq!(failed.calls().len(), 2);
}

#[test]
fn sync_github_references_node_limits_the_calls_and_the_kept_answers() {
    let start = Instant::now();
    let mut slow = Fixture::with_script("", "sleep 30");
    for number in 1..=5 {
        let answer = slow.ask(GithubReferenceTarget::Number(number), start);
        assert_eq!(answer, Err(GithubReferenceStatus::Loading));
    }
    assert_eq!(slow.references.kept.len(), MAX_JOBS);

    let mut full = Fixture::new(&graphql(&issue("OPEN", None)), 0);
    for number in 1..=u64::try_from(MAX_KEPT).expect("number") {
        let progress = Progress::Done {
            answer: Err(GithubReferenceStatus::NotFound),
            at: start,
        };
        let reference = reference(GithubReferenceTarget::Number(number));
        full.references.kept.push_back(Kept { reference, progress });
    }
    assert!(full.settle(&commit(), start).is_err());
    assert_eq!(full.references.kept.len(), MAX_KEPT);
    let oldest = &full.references.kept[0].reference;
    assert_eq!(oldest, &reference(GithubReferenceTarget::Number(2)));
}
