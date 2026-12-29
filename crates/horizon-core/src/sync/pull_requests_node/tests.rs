use serde_json::{Value, json};

use super::*;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

fn node(number: u64, state: &str, updated: &str, closed: Option<&str>) -> Value {
    json!({
        "repository": {"nameWithOwner": "acme/parking-web"},
        "number": number,
        "title": format!("Change {number}"),
        "headRefName": format!("feat/change-{number}"),
        "state": state,
        "isDraft": false,
        "reviewDecision": null,
        "updatedAt": updated,
        "closedAt": closed,
        "body": format!("## Purpose\n\nDescribes change {number} here. More text."),
        "statusCheckRollup": null,
    })
}

fn body(open: &[Value], open_more: bool, finished: &[Value], finished_more: bool) -> Value {
    json!({"data": {"viewer": {
        "open": {"pageInfo": {"hasNextPage": open_more}, "nodes": open},
        "finished": {"pageInfo": {"hasNextPage": finished_more}, "nodes": finished},
    }}})
}

fn list(body: Value, now: &str) -> PullRequestList {
    build_list(
        serde_json::from_value(body).expect("response"),
        unix_ms(now).expect("time"),
        |_| None,
    )
}

fn numbers(list: &PullRequestList) -> Vec<u64> {
    list.rows.iter().map(|row| row.number).collect()
}

#[test]
fn sync_pull_requests_node_maps_states_checks_and_reviews() {
    let mut draft = node(1, "OPEN", "2026-03-10T10:00:04Z", None);
    draft["isDraft"] = json!(true);
    draft["title"] = json!("Fix\u{1b}[31m the\nlayout");
    draft["body"] = json!("![Gate](https://github.com/user-attachments/assets/1b2c)");
    let mut open = Vec::from([draft]);
    let states = [
        (2, "SUCCESS", "APPROVED"),
        (3, "FAILURE", "CHANGES_REQUESTED"),
        (4, "PENDING", "REVIEW_REQUIRED"),
        (5, "ERROR", "SOMETHING_NEW"),
        (6, "EXPECTED", "APPROVED"),
    ];
    for (number, checks, review) in states {
        let mut row = node(number, "OPEN", "2026-03-10T10:00:00Z", None);
        row["statusCheckRollup"] = json!({"state": checks});
        row["reviewDecision"] = json!(review);
        open.push(row);
    }
    let finished = [
        node(8, "MERGED", "2026-03-10T09:00:00Z", Some("2026-03-10T08:00:00Z")),
        node(9, "CLOSED", "2026-03-10T07:30:00Z", Some("2026-03-10T07:00:00.250Z")),
    ];

    let list = list(body(&open, false, &finished, false), "2026-03-10T12:00:00Z");

    assert!(!list.truncated);
    assert_eq!(list.rows[1].summary, "Describes change 2 here.");
    assert_eq!((list.rows[0].has_picture, list.rows[1].has_picture), (true, false));
    let states: Vec<_> = list
        .rows
        .iter()
        .map(|row| (row.number, row.state(), row.checks(), row.review()))
        .collect();
    assert_eq!(
        states,
        [
            (
                1,
                PullRequestState::Draft,
                PullRequestChecks::None,
                PullRequestReview::None
            ),
            (
                2,
                PullRequestState::Open,
                PullRequestChecks::Passing,
                PullRequestReview::Approved
            ),
            (
                3,
                PullRequestState::Open,
                PullRequestChecks::Failing,
                PullRequestReview::ChangesRequested
            ),
            (
                4,
                PullRequestState::Open,
                PullRequestChecks::Pending,
                PullRequestReview::Required
            ),
            (
                5,
                PullRequestState::Open,
                PullRequestChecks::Failing,
                PullRequestReview::None
            ),
            (
                6,
                PullRequestState::Open,
                PullRequestChecks::Pending,
                PullRequestReview::Approved
            ),
            (
                8,
                PullRequestState::Merged,
                PullRequestChecks::None,
                PullRequestReview::None
            ),
            (
                9,
                PullRequestState::Closed,
                PullRequestChecks::None,
                PullRequestReview::None
            ),
        ]
    );
    assert!(!list.rows[0].title.contains(char::is_control));
    assert_eq!(list.rows[0].finished_ms, 0);
    assert_eq!(list.rows[1].repository, "acme/parking-web");
    assert_eq!(list.rows[1].head_branch, "feat/change-2");
    assert_eq!(list.rows[7].finished_ms % 1000, 250);
    assert_eq!(
        list.rows[7].finished_ms,
        unix_ms("2026-03-10T07:00:00.250Z").expect("time")
    );
}

#[test]
fn sync_pull_requests_node_says_ready_or_conflict_only_when_github_does() {
    let cases = [
        (
            "OPEN",
            false,
            json!("MERGEABLE"),
            json!("CLEAN"),
            PullRequestMerge::Ready,
        ),
        (
            "OPEN",
            false,
            json!("MERGEABLE"),
            json!("HAS_HOOKS"),
            PullRequestMerge::Ready,
        ),
        (
            "OPEN",
            false,
            json!("CONFLICTING"),
            json!("DIRTY"),
            PullRequestMerge::Conflict,
        ),
        (
            "OPEN",
            false,
            json!("MERGEABLE"),
            json!("BLOCKED"),
            PullRequestMerge::None,
        ),
        (
            "OPEN",
            false,
            json!("MERGEABLE"),
            json!("UNSTABLE"),
            PullRequestMerge::None,
        ),
        (
            "OPEN",
            false,
            json!("UNKNOWN"),
            json!("UNKNOWN"),
            PullRequestMerge::None,
        ),
        ("OPEN", false, json!("SOMETHING"), json!("NEW"), PullRequestMerge::None),
        ("OPEN", false, Value::Null, Value::Null, PullRequestMerge::None),
        ("OPEN", true, json!("MERGEABLE"), json!("CLEAN"), PullRequestMerge::None),
        (
            "OPEN",
            true,
            json!("CONFLICTING"),
            json!("DIRTY"),
            PullRequestMerge::Conflict,
        ),
    ];
    for (state, draft, mergeable, status, expected) in cases {
        let mut row = node(1, state, "2026-03-10T10:00:00Z", None);
        row["isDraft"] = json!(draft);
        row["mergeable"] = mergeable.clone();
        row["mergeStateStatus"] = status.clone();
        let list = list(body(&[row], false, &[], false), "2026-03-10T12:00:00Z");
        assert_eq!(list.rows[0].merge(), expected, "{mergeable} {status} draft {draft}");
    }
    // The query does not ask for the two fields on a finished row.
    let merged = node(2, "MERGED", "2026-03-10T09:00:00Z", Some("2026-03-10T08:00:00Z"));
    let list = list(body(&[], false, &[merged], false), "2026-03-10T12:00:00Z");
    assert_eq!(list.rows[0].merge(), PullRequestMerge::None);
}

#[test]
fn sync_pull_requests_node_sorts_each_part_and_keeps_fourteen_days() {
    let open = [
        node(1, "OPEN", "2026-03-01T00:00:00Z", None),
        node(2, "OPEN", "2026-03-09T00:00:00Z", None),
    ];
    let finished = [
        // A late comment moves the update time of an old pull request, not its finish time.
        node(3, "MERGED", "2026-03-20T00:00:00Z", Some("2026-01-01T00:00:00Z")),
        node(4, "MERGED", "2026-03-19T00:00:00Z", Some("2026-03-10T00:00:00Z")),
        node(5, "CLOSED", "2026-03-18T00:00:00Z", Some("2026-03-18T00:00:00Z")),
        node(6, "MERGED", "2026-03-06T00:00:00Z", Some("2026-03-06T00:00:00Z")),
        node(7, "MERGED", "2026-03-05T23:59:59Z", Some("2026-03-05T23:59:59Z")),
    ];
    let list = list(body(&open, false, &finished, false), "2026-03-20T00:00:00Z");
    assert_eq!(numbers(&list), [2, 1, 5, 4, 6]);
    assert!(!list.truncated);
}

#[test]
fn sync_pull_requests_node_says_when_the_list_is_not_complete() {
    let now = "2026-03-20T00:00:00Z";
    let inside = node(1, "MERGED", "2026-03-19T00:00:00Z", Some("2026-03-19T00:00:00Z"));
    let outside = node(2, "MERGED", "2026-02-01T00:00:00Z", Some("2026-02-01T00:00:00Z"));
    let open = node(3, "OPEN", "2026-03-19T00:00:00Z", None);
    let pages = |finished: &[Value]| list(body(&[], false, finished, true), now).truncated;

    assert!(pages(std::slice::from_ref(&inside)));
    assert!(
        !pages(&[inside.clone(), outside]),
        "the next page is older than the window"
    );
    assert!(list(body(std::slice::from_ref(&open), true, &[], false), now).truncated);

    let withheld = list(body(&[open.clone(), Value::Null], false, &[], false), now);
    assert_eq!((numbers(&withheld), withheld.truncated), (vec![3], true));

    let mut invalid = open.clone();
    invalid["repository"]["nameWithOwner"] = json!("not a repository");
    let dropped = list(body(&[open.clone(), invalid], false, &[], false), now);
    assert_eq!((numbers(&dropped), dropped.truncated), (vec![3], true));

    let mut partial = body(&[open], false, &[inside], false);
    partial["errors"] = json!([{"message": "withheld"}]);
    let partial = list(partial, now);
    assert_eq!((numbers(&partial), partial.truncated), (vec![3, 1], true));
}

#[test]
fn sync_pull_requests_node_query_asks_for_the_row_limits() {
    let query = list_query();
    assert!(query.contains(&format!("states:OPEN,first:{MAX_OPEN_PULL_REQUESTS},")));
    assert!(query.contains(&format!("states:[MERGED,CLOSED],first:{MAX_FINISHED_PULL_REQUESTS},")));
    assert!(query.contains(" body "));
    assert_eq!(query.matches("mergeable mergeStateStatus").count(), 1);
    assert_eq!(query.matches("mergeCommit{oid committedDate").count(), 1);
    assert_eq!(FINISHED_WINDOW_MS, 14 * DAY_MS);
}

#[cfg(unix)]
mod gh_process {
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::*;
    use crate::sync::repo_clone_node::tests::write_executable_script;

    /// A stand-in `gh` that writes one line to `calls` for each run, prints `stdout`, and exits with `code`.
    fn service(dir: &Path, stdout: &str, stderr: &str, code: i32) -> PullRequestsNodeService {
        fs::write(dir.join("out"), stdout).expect("stdout");
        fs::write(dir.join("err"), stderr).expect("stderr");
        let script = format!(
            "#!/bin/sh\necho \"$1 $2 $3 $4 $5\" >> \"{dir}/calls\"\ncat \"{dir}/err\" >&2\ncat \"{dir}/out\"\nexit {code}\n",
            dir = dir.display()
        );
        PullRequestsNodeService::new(Some(write_executable_script(dir, "gh", &script)))
    }

    fn calls(dir: &Path) -> Vec<String> {
        let calls = fs::read_to_string(dir.join("calls")).unwrap_or_default();
        calls.lines().map(str::to_owned).collect()
    }

    fn ask(service: &mut PullRequestsNodeService, now: Instant) -> PullRequestListReply {
        let req = PullRequestListRequest {
            node_id: "home-1".into(),
            request_id: 7,
        };
        let reply = service.handle(req, now);
        assert_eq!((reply.node_id.as_str(), reply.request_id), ("home-1", 7));
        reply
    }

    /// Asks at the fixed time `now` until the `gh` call ends.
    fn settle(service: &mut PullRequestsNodeService, now: Instant) -> PullRequestListReply {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let reply = ask(service, now);
            if reply.status() != PullRequestListStatus::Loading {
                return reply;
            }
            assert!(Instant::now() < deadline, "gh call did not end");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn one_open() -> Value {
        body(&[node(1, "OPEN", "2026-03-10T10:00:00Z", None)], false, &[], false)
    }

    #[test]
    fn sync_pull_requests_node_serves_many_requests_from_one_gh_call() {
        let dir = TempDir::new().expect("tempdir");
        let mut service = service(dir.path(), &one_open().to_string(), "", 0);
        let start = Instant::now();

        assert_eq!(ask(&mut service, start).status(), PullRequestListStatus::Loading);
        assert_eq!(ask(&mut service, start).status(), PullRequestListStatus::Loading);
        let reply = settle(&mut service, start);
        assert_eq!(reply.status(), PullRequestListStatus::Ok);
        assert_eq!(reply.rows.len(), 1);
        assert!(!reply.truncated);
        let before_end = start + LIST_TTL.checked_sub(Duration::from_millis(1)).expect("ttl");
        assert_eq!(ask(&mut service, before_end).rows, reply.rows);
        assert_eq!(calls(dir.path()), ["api graphql --hostname github.com -f"]);

        assert_eq!(
            ask(&mut service, start + LIST_TTL).status(),
            PullRequestListStatus::Loading,
            "an old list is not served as a new one"
        );
        assert_eq!(
            settle(&mut service, start + LIST_TTL).status(),
            PullRequestListStatus::Ok
        );
        assert_eq!(calls(dir.path()).len(), 2);
    }

    #[test]
    fn sync_pull_requests_node_reports_failures_and_waits_before_the_next_call() {
        let signed_out = "To get started with GitHub CLI, please run:  gh auth login";
        let cases = [
            ("", signed_out, 4, PullRequestListStatus::GhSignedOut),
            ("", "HTTP 502: Bad Gateway", 1, PullRequestListStatus::GhFailed),
            ("not json", "", 0, PullRequestListStatus::GhFailed),
            (
                r#"{"data":null,"errors":[{"message":"x"}]}"#,
                "gh: x",
                1,
                PullRequestListStatus::GhFailed,
            ),
        ];
        for (stdout, stderr, code, status) in cases {
            let dir = TempDir::new().expect("tempdir");
            let mut service = service(dir.path(), stdout, stderr, code);
            let start = Instant::now();
            let reply = settle(&mut service, start);
            assert_eq!(reply.status(), status, "{stdout} {stderr}");
            assert!(reply.rows.is_empty() && !reply.truncated);
            assert_eq!(ask(&mut service, start).status(), status);
            assert_eq!(calls(dir.path()).len(), 1);
            assert_eq!(
                ask(&mut service, start + FAILED_COOLDOWN).status(),
                PullRequestListStatus::Loading
            );
        }

        let mut missing = PullRequestsNodeService::new(Some("/nonexistent/gh".into()));
        assert_eq!(
            settle(&mut missing, Instant::now()).status(),
            PullRequestListStatus::GhMissing
        );
    }

    #[test]
    fn sync_pull_requests_node_keeps_the_rows_of_a_partly_withheld_answer() {
        let dir = TempDir::new().expect("tempdir");
        let mut partial = one_open();
        partial["errors"] = json!([{"message": "withheld"}]);
        let mut service = service(dir.path(), &partial.to_string(), "gh: withheld", 1);
        let reply = settle(&mut service, Instant::now());
        assert_eq!(reply.status(), PullRequestListStatus::Ok);
        assert_eq!((reply.rows.len(), reply.truncated), (1, true));
    }

    /// Merges one change now. The stand-in `gh` gives `branches` as the answer about the default branch, or fails.
    fn fetch_merged_change(status: &str, branches: Option<&Value>) -> PullRequestList {
        let dir = TempDir::new().expect("tempdir");
        let now = OffsetDateTime::now_utc().format(&Rfc3339).expect("now");
        let mut merged = node(1, "MERGED", &now, Some(&now));
        merged["repository"] = json!({"nameWithOwner": "example/app", "defaultBranchRef": {"name": "main"}});
        merged["baseRefName"] = json!("main");
        merged["mergeCommit"] = json!({
            "oid": "abcdef1234567",
            "committedDate": now,
            "status": {"context": {"state": "SUCCESS", "description": status}},
        });
        fs::write(dir.path().join("list"), body(&[], false, &[merged], false).to_string()).expect("list");
        if let Some(branches) = branches {
            fs::write(dir.path().join("branches"), branches.to_string()).expect("branches");
        }
        let script = format!(
            "#!/bin/sh\ncase \"$6\" in *viewer*) cat \"{dir}/list\" ;; *) cat \"{dir}/branches\" ;; esac\n",
            dir = dir.path().display()
        );
        let client = GhClient::with_program(write_executable_script(dir.path(), "gh", &script));
        fetch_list(&client, &AtomicBool::new(false)).expect("fetch_list")
    }

    #[test]
    fn sync_pull_requests_node_fetch_list_returns_reach_from_gh() {
        let branches = json!({"data": {"r0": {"defaultBranchRef": {"target": {"history": {"nodes": [{
            "oid": "1234567abcdef",
            "committedDate": "2100-01-01T00:00:00Z",
            "status": {"context": {"state": "SUCCESS", "description": "Delivered 2026.12-2"}},
        }]}}}}}});
        for (status, branches, reach, test_build) in [
            ("Delivered 2026.12-1", None, PullRequestReach::InTestBuild, "2026.12-1"),
            ("Skipped", Some(&branches), PullRequestReach::InTestBuild, "2026.12-2"),
            ("Skipped", None, PullRequestReach::Unspecified, ""),
        ] {
            let list = fetch_merged_change(status, branches);
            assert_eq!((list.rows.len(), list.truncated), (1, false));
            assert_eq!(
                (list.rows[0].reach(), list.rows[0].test_build.as_str()),
                (reach, test_build)
            );
        }
    }
}
