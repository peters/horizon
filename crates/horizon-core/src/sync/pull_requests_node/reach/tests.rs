use PullRequestReach as R;
use serde_json::{Value, json};

use super::*;
use crate::sync::pull_requests_node::{build_list_for_repo, unix_ms};

const OWN_URL: &str = "https://github.com/example/board";
const NOW: &str = "2026-03-10T12:00:00Z";

type Rows = Vec<(u64, R, String)>;
type Status<'a> = Option<(&'a str, Option<&'a str>)>;

fn own_repo() -> Option<GithubRepository<'static>> {
    GithubRepository::from_github_url(OWN_URL)
}

fn ok(desc: &str) -> (&'static str, Option<&str>) {
    ("SUCCESS", Some(desc))
}

fn pr_node(repo: &str, number: u64, state: &str, is_draft: bool, merge_commit: &Value) -> Value {
    let closed = matches!(state, "MERGED" | "CLOSED").then_some("2026-03-10T10:00:00Z");
    json!({
        "repository": {"nameWithOwner": repo, "defaultBranchRef": {"name": "main"}}, "number": number,
        "title": format!("Change {number}"), "headRefName": format!("feat/change-{number}"), "baseRefName": "main",
        "state": state, "isDraft": is_draft, "reviewDecision": null,
        "updatedAt": "2026-03-10T10:00:00Z", "closedAt": closed, "body": "",
        "statusCheckRollup": null, "mergeCommit": merge_commit,
    })
}

fn commit(oid: &str, at: &str, status: Status<'_>) -> Value {
    let status = status.map(|(s, d)| json!({"context": {"state": s, "description": d}}));
    let date = if at.contains(':') {
        format!("2026-03-10T{at}Z")
    } else {
        at.to_owned()
    };
    json!({"oid": oid, "committedDate": date, "status": status})
}

fn merged(repo: &str, number: u64, oid: &str, at: &str, status: Status<'_>) -> Value {
    pr_node(repo, number, "MERGED", false, &commit(oid, at, status))
}

fn branch(commits: &[Value]) -> Value {
    json!({"defaultBranchRef": {"target": {"history": {"nodes": commits}}}})
}

fn answer(open: &[Value], finished: &[Value], home: &Value) -> Value {
    json!({"data": {
        "viewer": {
            "open": {"pageInfo": {"hasNextPage": false}, "nodes": open},
            "finished": {"pageInfo": {"hasNextPage": false}, "nodes": finished},
        },
        "home": home,
    }})
}

/// Reads the list and then the default branches. Gives the rows, the mark of an incomplete list and the second query.
fn read(list: Value, branches: Option<Value>) -> (Rows, bool, Option<String>) {
    let mut asked = None;
    let list = build_list_for_repo(
        serde_json::from_value(list).expect("response"),
        unix_ms(NOW).expect("now"),
        own_repo(),
        |query| {
            asked = Some(query.to_owned());
            branches.map(|branches| serde_json::from_value(branches).expect("branches"))
        },
    );
    let mut rows: Rows = list
        .rows
        .into_iter()
        .map(|r| (r.number, r.reach(), r.test_build))
        .collect();
    rows.sort_by_key(|(number, _, _)| *number);
    (rows, list.truncated, asked)
}

fn rows(finished: &[Value], home: &Value) -> Rows {
    read(answer(&[], finished, home), None).0
}

/// The rows when the default branch of the first repository has `commits`, the newest first.
fn rows_on_branch(finished: &[Value], commits: &[Value]) -> Rows {
    let branches = json!({"data": {"r0": branch(commits)}});
    read(answer(&[], finished, &Value::Null), Some(branches)).0
}

#[test]
fn sync_pull_requests_node_reach_delivered_on_self_newer_and_first_of_two() {
    let finished = [
        merged("example/app", 1, "aaa", "08:00:00", None),
        merged("example/app", 2, "bbb", "09:00:00", Some(ok("Delivered 1.0.1"))),
        merged("example/app", 3, "ccc", "09:30:00", None),
        merged("example/app", 4, "ddd", "10:00:00", Some(ok("Delivered build 1.0.2"))),
        merged("example/app", 5, "eee", "11:00:00", None),
    ];
    let mut expected = [
        (1, R::InTestBuild, "1.0.1".into()),
        (2, R::InTestBuild, "1.0.1".into()),
        (3, R::InTestBuild, "1.0.2".into()),
        (4, R::InTestBuild, "1.0.2".into()),
        (5, R::WaitsForTestBuild, String::new()),
    ];
    assert_eq!(rows_on_branch(&finished, &[commit("eee", "11:00:00", None)]), expected);
    // Without the default branch, a commit after pull request 5 can have a build that the home does not know.
    expected[4].1 = R::Unspecified;
    assert_eq!(rows(&finished, &Value::Null), expected);
}

#[test]
fn sync_pull_requests_node_reach_reads_a_build_on_the_commit_of_another_person() {
    let skipped = Some(ok("Skipped: main moved"));
    let finished = [
        merged("example/app", 1, "aaa", "08:00:00", skipped),
        merged("example/app", 2, "ccc", "10:00:00", Some(ok("Delivered 12"))),
        merged("example/app", 3, "ddd", "11:00:00", Some(("PENDING", None))),
    ];
    let commits = [
        commit("ddd", "11:00:00", Some(("PENDING", None))),
        commit("ccc", "10:00:00", Some(ok("Delivered 12"))),
        commit("bbb", "09:00:00", Some(ok("Delivered 11"))),
        commit("aaa", "08:00:00", skipped),
        commit("999", "07:00:00", Some(ok("Delivered 10"))),
    ];
    assert_eq!(
        rows_on_branch(&finished, &commits),
        [
            (1, R::InTestBuild, "11".into()),
            (2, R::InTestBuild, "12".into()),
            (3, R::WaitsForTestBuild, String::new()),
        ]
    );
}

#[test]
fn sync_pull_requests_node_reach_names_the_first_build_that_the_home_knows() {
    let finished = [
        merged("example/app", 1, "aaa", "08:00:00", Some(("PENDING", None))),
        merged("example/app", 2, "ccc", "10:00:00", Some(ok("Delivered 13"))),
    ];
    let own = commit("aaa", "08:00:00", None);
    let of_another = [
        commit("bb1", "08:30:00", Some(ok("Delivered 11"))),
        commit("bb2", "09:00:00", Some(ok("Delivered 12"))),
    ];
    let last = commit("ccc", "10:00:00", Some(ok("Delivered 13")));
    let [first, second] = of_another;
    // The oldest commits of the answer go away one by one. Each build that is named has the change.
    let histories = [
        (vec![last.clone(), second.clone(), first.clone(), own], "11"),
        (vec![last.clone(), second.clone(), first], "11"),
        (vec![last.clone(), second], "12"),
        (vec![last], "13"),
        (vec![], "13"),
    ];
    for (commits, build) in histories {
        assert_eq!(
            rows_on_branch(&finished, &commits),
            [(1, R::InTestBuild, build.into()), (2, R::InTestBuild, "13".into())],
            "{commits:?}"
        );
    }
    // The second call failed.
    assert_eq!(rows(&finished, &Value::Null)[0], (1, R::InTestBuild, "13".into()));
}

#[test]
fn sync_pull_requests_node_reach_waits_only_when_the_newest_commits_have_the_change() {
    let pending = Some(("PENDING", None));
    let finished = [merged("example/app", 1, "aaa", "08:00:00", pending)];
    let own = commit("aaa", "08:00:00", pending);
    let newer = commit("bbb", "09:00:00", pending);
    let delivered = commit("bbb", "09:00:00", Some(ok("Delivered 11")));
    let withheld = json!([{"message": "withheld"}]);
    let waits = (1, R::WaitsForTestBuild, String::new());
    let unknown = (1, R::Unspecified, String::new());
    let cases = [
        (
            Some(json!({"data": {"r0": branch(&[newer.clone(), own.clone()])}})),
            &waits,
        ),
        (
            Some(json!({"data": {"r0": branch(std::slice::from_ref(&newer))}})),
            &unknown,
        ),
        (
            Some(json!({"data": {"r0": branch(&[newer, own.clone()])}, "errors": withheld})),
            &unknown,
        ),
        (
            Some(json!({"data": {"r0": branch(&[delivered, own])}, "errors": withheld})),
            &(1, R::InTestBuild, "11".into()),
        ),
        (Some(json!({"data": {"r0": {"defaultBranchRef": null}}})), &unknown),
        (Some(json!({"data": {"r0": null}, "errors": withheld})), &unknown),
        (Some(json!({"data": null, "errors": withheld})), &unknown),
        (None, &unknown),
    ];
    for (branches, expected) in cases {
        let (rows, truncated, _) = read(answer(&[], &finished, &Value::Null), branches.clone());
        assert_eq!(rows, std::slice::from_ref(expected), "{branches:?}");
        assert!(!truncated, "the list itself is complete");
    }
}

#[test]
fn sync_pull_requests_node_reach_ignores_a_merge_into_another_branch() {
    let mut other = merged("example/app", 1, "aaa", "09:00:00", Some(ok("Delivered 50")));
    other["baseRefName"] = json!("release");
    let own = merged("example/app", 2, "bbb", "08:00:00", Some(("PENDING", None)));
    assert_eq!(
        rows_on_branch(&[other.clone(), own], &[commit("bbb", "08:00:00", None)]),
        [
            (1, R::Unspecified, String::new()),
            (2, R::WaitsForTestBuild, String::new()),
        ]
    );
    let (without_own, _, asked) = read(answer(&[], &[other], &Value::Null), None);
    assert_eq!((without_own, asked), (vec![(1, R::Unspecified, String::new())], None));

    let mut other_of_this_home = merged("example/board", 3, "ccc", "11:00:00", None);
    other_of_this_home["baseRefName"] = json!("release");
    let later = merged("example/board", 4, "ddd", "11:30:00", None);
    for build in [
        home(&[("b00", "08:00:00")]),
        home(&[("ccc", "11:00:00"), ("b00", "08:00:00")]),
    ] {
        assert_eq!(
            rows(&[other_of_this_home.clone(), later.clone()], &build),
            [(3, R::Unspecified, String::new()), (4, R::WaitsForHome, String::new())]
        );
    }
}

#[test]
fn sync_pull_requests_node_reach_non_delivered_statuses_wait_and_absent_status_is_unspecified() {
    let cases = [
        ("SUCCESS", Some("Skipped: docs only")),
        ("PENDING", Some("Delivered 99")),
        ("FAILURE", Some("Delivered 99")),
        ("SUCCESS", Some("Delivered")),
        ("SUCCESS", Some("Delivered #42")),
        ("SUCCESS", Some("Delivered 123456789012345678901234567890123")),
        ("SUCCESS", None),
    ];
    for (state, desc) in cases {
        let row = merged("example/app", 1, "aaa", "09:00:00", Some((state, desc)));
        assert_eq!(
            rows_on_branch(&[row], &[commit("AAA", "09:00:00", Some((state, desc)))]),
            [(1, R::WaitsForTestBuild, String::new())],
            "{state} {desc:?}"
        );
    }
    let absent = merged("example/app", 1, "aaa", "09:00:00", None);
    assert_eq!(rows(&[absent], &Value::Null), [(1, R::Unspecified, String::new())]);
}

#[test]
fn sync_pull_requests_node_reach_isolates_repositories_and_same_second_commits() {
    let two_repos = [
        merged("example/app", 1, "aaa", "08:00:00", None),
        merged("example/other", 2, "bbb", "09:00:00", Some(ok("Delivered 200"))),
    ];
    let expected_two = [(1, R::Unspecified, String::new()), (2, R::InTestBuild, "200".into())];
    assert_eq!(rows(&two_repos, &Value::Null), expected_two);
    let same_second = [
        merged("example/app", 1, "aaa", "09:00:00", Some(ok("Delivered 42"))),
        merged("example/app", 2, "bbb", "09:00:00", None),
        merged("example/app", 3, "ccc", "09:00:00", Some(ok("Delivered 43"))),
    ];
    assert_eq!(
        rows_on_branch(&same_second, &[commit("bbb", "09:00:00", None)]),
        [
            (1, R::InTestBuild, "42".into()),
            (2, R::WaitsForTestBuild, String::new()),
            (3, R::InTestBuild, "43".into()),
        ]
    );
}

fn home(commits: &[(&str, &str)]) -> Value {
    let nodes: Vec<_> = commits
        .iter()
        .map(|(oid, at)| json!({"oid": oid, "committedDate": format!("2026-03-10T{at}Z")}))
        .collect();
    json!({"object": {"history": {"nodes": nodes}}})
}

#[test]
fn sync_pull_requests_node_reach_own_repository_needs_the_merge_commit_in_this_build() {
    let finished = [
        merged("example/board", 1, "aaa", "07:00:00", None),
        merged("Example/Board", 2, "bbb", "08:00:00", Some(ok("Delivered 99"))),
        merged("EXAMPLE/BOARD", 3, "CCC", "09:00:00", Some(ok("Delivered 100"))),
        merged("example/board", 4, "ddd", "10:00:00", None),
    ];
    let on_default_branch = home(&[("ccc", "09:00:00"), ("bbb", "08:00:00"), ("b00", "07:30:00")]);
    assert_eq!(
        rows(&finished, &on_default_branch),
        [
            (1, R::Unspecified, String::new()),
            (2, R::OnHome, String::new()),
            (3, R::OnHome, String::new()),
            (4, R::WaitsForHome, String::new()),
        ]
    );
    // Built at 11:00 from a branch that left the default branch before pull requests 3 and 4 merged.
    let on_other_branch = home(&[("f00", "11:00:00"), ("bbb", "08:00:00"), ("b00", "07:30:00")]);
    assert_eq!(
        rows(&finished[1..], &on_other_branch),
        [
            (2, R::OnHome, String::new()),
            (3, R::WaitsForHome, String::new()),
            (4, R::WaitsForHome, String::new()),
        ]
    );
    for unknown_build in [
        Value::Null,
        json!({"object": null}),
        json!({"object": {}}),
        json!({"object": {"history": {"nodes": null}}}),
        home(&[]),
    ] {
        assert_eq!(
            rows(&finished[1..3], &unknown_build),
            [(2, R::Unspecified, String::new()), (3, R::Unspecified, String::new())]
        );
    }
}

#[test]
fn sync_pull_requests_node_reach_skips_non_merged_missing_commit_and_keeps_rows_on_errors() {
    let open = [
        pr_node("example/app", 1, "OPEN", false, &Value::Null),
        pr_node("example/app", 2, "OPEN", true, &Value::Null),
    ];
    let closed_commit = json!({
        "oid": "aaa", "committedDate": "2026-03-10T09:00:00Z",
        "status": {"context": {"state": "SUCCESS", "description": "Delivered 50"}},
    });
    let finished = [
        pr_node("example/app", 3, "CLOSED", false, &closed_commit),
        pr_node("example/app", 4, "MERGED", false, &Value::Null),
        merged("example/app", 5, "bbb", "not-a-date", Some(ok("Delivered 51"))),
        merged("example/app", 6, "ccc", "09:00:00", Some(("PENDING", None))),
    ];
    let mut list = answer(&open, &finished, &Value::Null);
    list["errors"] = json!([{"message": "withheld"}]);
    let branches = json!({"data": {"r0": branch(&[commit("ccc", "09:00:00", None)])}});
    let (rows, truncated, _) = read(list, Some(branches));
    assert!(truncated);
    assert_eq!(
        rows,
        [
            (1, R::Unspecified, String::new()),
            (2, R::Unspecified, String::new()),
            (3, R::Unspecified, String::new()),
            (4, R::Unspecified, String::new()),
            (5, R::Unspecified, String::new()),
            (6, R::WaitsForTestBuild, String::new()),
        ]
    );
}

#[test]
fn sync_pull_requests_node_reach_query_checks_repo_and_hex_commit() {
    let with_home = build_list_query(own_repo(), Some("a1b2c3d"));
    let home_part = r#"home:repository(owner:"example",name:"board"){object(expression:"a1b2c3d"){... on Commit{history(first:100){nodes{oid committedDate}}}}}"#;
    let commit_part = r#"mergeCommit{oid committedDate status{context(name:"internal-beta"){state description}}}"#;
    assert!(with_home.contains(home_part));
    assert!(with_home.contains(commit_part));
    assert!(with_home.contains("baseRefName repository{defaultBranchRef{name}}"));
    for bad_commit in [None, Some(""), Some("123456"), Some("not-hex!"), Some("a1b2c3d\"}")] {
        assert!(!build_list_query(own_repo(), bad_commit).contains("home:repository"));
    }
    assert!(!build_list_query(None, Some("a1b2c3d")).contains("home:repository"));
    assert_eq!(
        GithubRepository::from_github_url("https://github.com/example/board.git/"),
        own_repo()
    );
    assert_eq!(GithubRepository::from_github_url("https://gitlab.example/a/b"), None);
}

#[test]
fn sync_pull_requests_node_reach_asks_for_the_default_branches_with_test_builds() {
    let pending = Some(("PENDING", None));
    let finished = [
        merged("example/app", 1, "aaa", "09:00:00", pending),
        merged("Example/App", 2, "bbb", "08:00:00", None),
        merged("example/none", 3, "ccc", "08:00:00", None),
        merged("example/board", 4, "ddd", "08:00:00", pending),
        merged("example/other", 5, "eee", "07:00:00", Some(ok("Delivered 2"))),
    ];
    let field = |alias: &str, name: &str, since: &str| {
        format!(
            r#"{alias}:repository(owner:"example",name:"{name}"){{defaultBranchRef{{target{{... on Commit{{history(first:100,since:"2026-03-10T{since}Z"){{nodes{{oid committedDate status{{context(name:"internal-beta"){{state description}}}}}}}}}}}}}}}} "#
        )
    };
    let (_, _, asked) = read(answer(&[], &finished, &Value::Null), None);
    assert_eq!(
        asked.expect("query"),
        format!(
            "query=query{{{}{}}}",
            field("r0", "app", "08:00:00"),
            field("r1", "other", "07:00:00")
        )
    );

    let many: Vec<_> = (1..=11)
        .map(|number| merged(&format!("example/app-{number}"), number, "aaa", "09:00:00", pending))
        .collect();
    let asked = read(answer(&[], &many, &Value::Null), None).2.expect("query");
    assert_eq!(asked.matches(":repository(").count(), 10);
    assert!(asked.contains(r#"r9:repository(owner:"example",name:"app-10")"#));
}
