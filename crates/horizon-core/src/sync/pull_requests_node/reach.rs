//! Where a merged pull request can be tried: a delivered test build or this Horizon build.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use horizon_sync_protocol::{
    MAX_FINISHED_PULL_REQUESTS, MAX_OPEN_PULL_REQUESTS, PullRequestReach, PullRequestRow, PullRequestState,
    is_valid_pull_request_test_build, validate_repo_name_with_owner,
};
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::sync::horizon_build_commit;

/// Contract of a repository that wants its test builds shown: a commit status with this context
/// whose `SUCCESS` description starts with [`DELIVERED_DESCRIPTION_PREFIX`] and ends with the build number.
pub(super) const TEST_BUILD_STATUS_CONTEXT: &str = "internal-beta";
pub(super) const DELIVERED_DESCRIPTION_PREFIX: &str = "Delivered";
/// How many commits of this Horizon build the query asks for, its own commit first. One page of GitHub.
const HOME_HISTORY_COMMITS: usize = 100;

static LIST_QUERY: OnceLock<String> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OwnRepo<'a> {
    owner: &'a str,
    name: &'a str,
    name_with_owner: &'a str,
}

impl<'a> OwnRepo<'a> {
    /// Parses `https://github.com/<owner>/<name>` into a checked repository identity.
    pub(super) fn from_github_url(url: &'a str) -> Option<Self> {
        let rest = url
            .strip_prefix("https://github.com/")
            .or_else(|| url.strip_prefix("http://github.com/"))?
            .trim_end_matches('/');
        let name_with_owner = rest.strip_suffix(".git").unwrap_or(rest);
        validate_repo_name_with_owner(name_with_owner, "horizon.repository").ok()?;
        let (owner, name) = name_with_owner.split_once('/')?;
        Some(Self {
            owner,
            name,
            name_with_owner,
        })
    }

    pub(super) fn matches(self, repository: &str) -> bool {
        self.name_with_owner.eq_ignore_ascii_case(repository)
    }

    fn home_history_query_field(self, build_commit: Option<&str>) -> String {
        let Some(commit) = build_commit.and_then(checked_hex_commit) else {
            return String::new();
        };
        let (owner, name) = (self.owner, self.name);
        format!(
            r#" home:repository(owner:"{owner}",name:"{name}"){{object(expression:"{commit}"){{... on Commit{{history(first:{HOME_HISTORY_COMMITS}){{nodes{{oid committedDate}}}}}}}}}}"#
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MergeCommit {
    #[serde(default)]
    pub(super) oid: Option<String>,
    #[serde(default)]
    pub(super) committed_date: Option<String>,
    #[serde(default)]
    pub(super) status: Option<CommitStatus>,
}

#[derive(Deserialize)]
pub(super) struct CommitStatus {
    #[serde(default)]
    pub(super) context: Option<CommitStatusContext>,
}

#[derive(Deserialize)]
pub(super) struct CommitStatusContext {
    #[serde(default)]
    pub(super) state: Option<String>,
    #[serde(default)]
    pub(super) description: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct HomeRepository {
    #[serde(default)]
    pub(super) object: Option<HomeObject>,
}

#[derive(Deserialize)]
pub(super) struct HomeObject {
    #[serde(default)]
    history: Option<HomeHistory>,
}

#[derive(Deserialize)]
struct HomeHistory {
    #[serde(default)]
    nodes: Option<Vec<Option<HomeCommit>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HomeCommit {
    #[serde(default)]
    oid: Option<String>,
    #[serde(default)]
    committed_date: Option<String>,
}

/// The newest commits that this Horizon build contains, also when it was built from another branch.
struct HomeCommits {
    oids: HashSet<String>,
    /// Commit date of the last listed commit. The build can contain an older commit that the list does not have.
    oldest_ns: i128,
}

impl HomeCommits {
    fn from_repository(home: &HomeRepository) -> Option<Self> {
        let commits = home.object.as_ref()?.history.as_ref()?.nodes.as_ref()?;
        let oldest_ns = commits
            .last()?
            .as_ref()?
            .committed_date
            .as_deref()
            .and_then(parse_rfc3339_ns)?;
        let oids = commits
            .iter()
            .flatten()
            .filter_map(|commit| commit.oid.as_deref())
            .map(str::to_ascii_lowercase)
            .collect();
        Some(Self { oids, oldest_ns })
    }

    fn reach(&self, merge_oid: &str, committed_at_ns: i128) -> PullRequestReach {
        if self.oids.contains(&merge_oid.to_ascii_lowercase()) {
            PullRequestReach::OnHome
        } else if committed_at_ns > self.oldest_ns {
            PullRequestReach::WaitsForHome
        } else {
            PullRequestReach::Unspecified
        }
    }
}

pub(super) struct FinishedRow {
    pub(super) row: PullRequestRow,
    pub(super) merge_commit: Option<MergeCommit>,
}

struct DeliveredBuild {
    committed_at_ns: i128,
    number: u64,
    oid: String,
    build: String,
}

/// Returns the GraphQL list query, built once from checked repository and build commit parts.
pub(super) fn list_query() -> &'static str {
    LIST_QUERY.get_or_init(|| {
        build_list_query(
            OwnRepo::from_github_url(env!("CARGO_PKG_REPOSITORY")),
            horizon_build_commit(),
        )
    })
}

pub(super) fn build_list_query(own_repo: Option<OwnRepo<'_>>, build_commit: Option<&str>) -> String {
    let home_field = own_repo
        .map(|repo| repo.home_history_query_field(build_commit))
        .unwrap_or_default();
    format!(
        "query=query{{viewer{{\
         open:pullRequests(states:OPEN,first:{MAX_OPEN_PULL_REQUESTS},orderBy:{{field:UPDATED_AT,direction:DESC}})\
         {{pageInfo{{hasNextPage}}nodes{{...pr mergeable mergeStateStatus}}}}\
         finished:pullRequests(states:[MERGED,CLOSED],first:{MAX_FINISHED_PULL_REQUESTS},orderBy:{{field:UPDATED_AT,direction:DESC}})\
         {{pageInfo{{hasNextPage}}nodes{{...pr mergeCommit{{oid committedDate \
         status{{context(name:\"{TEST_BUILD_STATUS_CONTEXT}\"){{state description}}}}}}}}}}}}{home_field}}}\
         fragment pr on PullRequest{{repository{{nameWithOwner}}number title headRefName state isDraft reviewDecision \
         updatedAt closedAt body statusCheckRollup{{state}}}}"
    )
}

/// Sets `reach` and `test_build` on merged rows from their merge commit statuses and the commits of this build.
pub(super) fn apply_reach(entries: &mut [FinishedRow], own_repo: Option<OwnRepo<'_>>, home: Option<&HomeRepository>) {
    let home_commits = home.and_then(HomeCommits::from_repository);

    let (reports_test_builds, delivered_by_repo) = collect_test_builds(entries, own_repo);

    for entry in entries.iter_mut() {
        let (reach, test_build) = row_reach(
            entry,
            own_repo,
            home_commits.as_ref(),
            &reports_test_builds,
            &delivered_by_repo,
        );
        entry.row.reach = reach as i32;
        entry.row.test_build = test_build;
    }
}

fn collect_test_builds(
    entries: &[FinishedRow],
    own_repo: Option<OwnRepo<'_>>,
) -> (HashSet<String>, HashMap<String, Vec<DeliveredBuild>>) {
    let mut reports_test_builds = HashSet::new();
    let mut delivered_by_repo: HashMap<String, Vec<DeliveredBuild>> = HashMap::new();

    for entry in entries {
        if entry.row.state() != PullRequestState::Merged
            || own_repo.is_some_and(|repo| repo.matches(&entry.row.repository))
        {
            continue;
        }
        let Some(commit) = entry.merge_commit.as_ref() else {
            continue;
        };
        let Some(context) = commit.status.as_ref().and_then(|status| status.context.as_ref()) else {
            continue;
        };
        let repo_key = entry.row.repository.to_ascii_lowercase();
        reports_test_builds.insert(repo_key.clone());
        let Some(build) = delivered_test_build(context) else {
            continue;
        };
        let Some(committed_at_ns) = commit.committed_date.as_deref().and_then(parse_rfc3339_ns) else {
            continue;
        };
        delivered_by_repo.entry(repo_key).or_default().push(DeliveredBuild {
            committed_at_ns,
            number: entry.row.number,
            oid: commit.oid.clone().unwrap_or_default(),
            build: build.to_owned(),
        });
    }

    for builds in delivered_by_repo.values_mut() {
        builds.sort_by(|a, b| {
            a.committed_at_ns
                .cmp(&b.committed_at_ns)
                .then_with(|| a.number.cmp(&b.number))
                .then_with(|| a.oid.cmp(&b.oid))
        });
    }
    (reports_test_builds, delivered_by_repo)
}

fn row_reach(
    entry: &FinishedRow,
    own_repo: Option<OwnRepo<'_>>,
    home_commits: Option<&HomeCommits>,
    reports_test_builds: &HashSet<String>,
    delivered_by_repo: &HashMap<String, Vec<DeliveredBuild>>,
) -> (PullRequestReach, String) {
    if entry.row.state() != PullRequestState::Merged {
        return (PullRequestReach::Unspecified, String::new());
    }
    let Some(commit) = entry.merge_commit.as_ref() else {
        return (PullRequestReach::Unspecified, String::new());
    };
    let Some(committed_at_ns) = commit.committed_date.as_deref().and_then(parse_rfc3339_ns) else {
        return (PullRequestReach::Unspecified, String::new());
    };

    let oid = commit.oid.as_deref().unwrap_or("");

    if own_repo.is_some_and(|repo| repo.matches(&entry.row.repository)) {
        let reach = home_commits
            .filter(|_| !oid.is_empty())
            .map_or(PullRequestReach::Unspecified, |home| home.reach(oid, committed_at_ns));
        return (reach, String::new());
    }

    let repo_key = entry.row.repository.to_ascii_lowercase();
    if !reports_test_builds.contains(&repo_key) {
        return (PullRequestReach::Unspecified, String::new());
    }

    let own_build = commit
        .status
        .as_ref()
        .and_then(|status| status.context.as_ref())
        .and_then(delivered_test_build);
    let first_build = own_build.or_else(|| {
        delivered_by_repo.get(&repo_key).and_then(|builds| {
            builds
                .iter()
                .find(|build| {
                    build.committed_at_ns > committed_at_ns || (!oid.is_empty() && build.oid.eq_ignore_ascii_case(oid))
                })
                .map(|build| build.build.as_str())
        })
    });

    match first_build {
        Some(build) => (PullRequestReach::InTestBuild, build.to_owned()),
        None => (PullRequestReach::WaitsForTestBuild, String::new()),
    }
}

fn delivered_test_build(context: &CommitStatusContext) -> Option<&str> {
    if context.state.as_deref() != Some("SUCCESS") {
        return None;
    }
    let description = context.description.as_deref()?;
    let rest = description.strip_prefix(DELIVERED_DESCRIPTION_PREFIX)?;
    if rest.is_empty() || !rest.starts_with(|ch: char| ch.is_whitespace() || ch == ':') {
        return None;
    }
    let build = rest.split_whitespace().last()?;
    is_valid_pull_request_test_build(build).then_some(build)
}

fn checked_hex_commit(raw: &str) -> Option<&str> {
    let commit = raw.trim();
    ((7..=40).contains(&commit.len()) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(commit)
}

fn parse_rfc3339_ns(timestamp: &str) -> Option<i128> {
    Some(OffsetDateTime::parse(timestamp, &Rfc3339).ok()?.unix_timestamp_nanos())
}

#[cfg(test)]
mod tests {
    use PullRequestReach as R;
    use serde_json::{Value, json};

    use super::*;
    use crate::sync::pull_requests_node::{build_list_for_repo, unix_ms};

    const OWN_URL: &str = "https://github.com/example/board";
    const NOW: &str = "2026-03-10T12:00:00Z";

    fn own_repo() -> Option<OwnRepo<'static>> {
        OwnRepo::from_github_url(OWN_URL)
    }

    fn ok(desc: &str) -> (&'static str, Option<&str>) {
        ("SUCCESS", Some(desc))
    }

    fn pr_node(repo: &str, number: u64, state: &str, is_draft: bool, merge_commit: &Value) -> Value {
        let closed = matches!(state, "MERGED" | "CLOSED").then_some("2026-03-10T10:00:00Z");
        json!({
            "repository": {"nameWithOwner": repo}, "number": number,
            "title": format!("Change {number}"), "headRefName": format!("feat/change-{number}"),
            "state": state, "isDraft": is_draft, "reviewDecision": null,
            "updatedAt": "2026-03-10T10:00:00Z", "closedAt": closed, "body": "",
            "statusCheckRollup": null, "mergeCommit": merge_commit,
        })
    }

    fn merged(repo: &str, number: u64, oid: &str, at: &str, status: Option<(&str, Option<&str>)>) -> Value {
        let status = status.map(|(s, d)| json!({"context": {"state": s, "description": d}}));
        let date = if at.contains(':') {
            format!("2026-03-10T{at}Z")
        } else {
            at.to_owned()
        };
        let commit = json!({"oid": oid, "committedDate": date, "status": status});
        pr_node(repo, number, "MERGED", false, &commit)
    }

    fn run(open: &[Value], finished: &[Value], home: &Value, errors: Option<Value>) -> (Vec<(u64, R, String)>, bool) {
        let mut payload = json!({"data": {
            "viewer": {
                "open": {"pageInfo": {"hasNextPage": false}, "nodes": open},
                "finished": {"pageInfo": {"hasNextPage": false}, "nodes": finished},
            },
            "home": home,
        }});
        if let Some(errs) = errors {
            payload["errors"] = errs;
        }
        let resp = serde_json::from_value(payload).expect("response");
        let list = build_list_for_repo(resp, unix_ms(NOW).expect("now"), own_repo());
        let mut rows: Vec<_> = list
            .rows
            .into_iter()
            .map(|r| (r.number, r.reach(), r.test_build))
            .collect();
        rows.sort_by_key(|(number, _, _)| *number);
        (rows, list.truncated)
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
        assert_eq!(
            run(&[], &finished, &Value::Null, None).0,
            [
                (1, R::InTestBuild, "1.0.1".into()),
                (2, R::InTestBuild, "1.0.1".into()),
                (3, R::InTestBuild, "1.0.2".into()),
                (4, R::InTestBuild, "1.0.2".into()),
                (5, R::WaitsForTestBuild, String::new()),
            ]
        );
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
                run(&[], &[row], &Value::Null, None).0,
                [(1, R::WaitsForTestBuild, String::new())],
                "{state} {desc:?}"
            );
        }
        let absent = merged("example/app", 1, "aaa", "09:00:00", None);
        assert_eq!(
            run(&[], &[absent], &Value::Null, None).0,
            [(1, R::Unspecified, String::new())]
        );
    }

    #[test]
    fn sync_pull_requests_node_reach_isolates_repositories_and_same_second_commits() {
        let two_repos = [
            merged("example/app", 1, "aaa", "08:00:00", None),
            merged("example/other", 2, "bbb", "09:00:00", Some(ok("Delivered 200"))),
        ];
        let expected_two = [(1, R::Unspecified, String::new()), (2, R::InTestBuild, "200".into())];
        assert_eq!(run(&[], &two_repos, &Value::Null, None).0, expected_two);
        let same_second = [
            merged("example/app", 1, "aaa", "09:00:00", Some(ok("Delivered 42"))),
            merged("example/app", 2, "bbb", "09:00:00", None),
            merged("example/app", 3, "ccc", "09:00:00", Some(ok("Delivered 43"))),
        ];
        assert_eq!(
            run(&[], &same_second, &Value::Null, None).0,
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
            merged("example/board", 5, "", "10:00:00", None),
        ];
        let on_default_branch = home(&[("ccc", "09:00:00"), ("bbb", "08:00:00"), ("b00", "07:30:00")]);
        assert_eq!(
            run(&[], &finished, &on_default_branch, None).0,
            [
                (1, R::Unspecified, String::new()),
                (2, R::OnHome, String::new()),
                (3, R::OnHome, String::new()),
                (4, R::WaitsForHome, String::new()),
                (5, R::Unspecified, String::new()),
            ]
        );
        // Built at 11:00 from a branch that left the default branch before pull requests 3 and 4 merged.
        let on_other_branch = home(&[("f00", "11:00:00"), ("bbb", "08:00:00"), ("b00", "07:30:00")]);
        assert_eq!(
            run(&[], &finished[1..4], &on_other_branch, None).0,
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
                run(&[], &finished[1..3], &unknown_build, None).0,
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
            merged("example/app", 6, "ccc", "09:00:00", None),
        ];
        let (rows, truncated) = run(&open, &finished, &Value::Null, Some(json!([{"message": "withheld"}])));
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
        for bad_commit in [None, Some(""), Some("123456"), Some("not-hex!"), Some("a1b2c3d\"}")] {
            assert!(!build_list_query(own_repo(), bad_commit).contains("home:repository"));
        }
        assert!(!build_list_query(None, Some("a1b2c3d")).contains("home:repository"));
        assert_eq!(
            OwnRepo::from_github_url("https://github.com/example/board.git/"),
            own_repo()
        );
        assert_eq!(OwnRepo::from_github_url("https://gitlab.example/a/b"), None);
    }
}
