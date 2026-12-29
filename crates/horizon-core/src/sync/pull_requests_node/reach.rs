//! Where a merged pull request can be tried: a delivered test build or this Horizon build.

use std::collections::HashSet;
use std::sync::OnceLock;

use horizon_sync_protocol::{
    MAX_FINISHED_PULL_REQUESTS, MAX_OPEN_PULL_REQUESTS, PullRequestReach, PullRequestRow, PullRequestState,
    validate_repo_name_with_owner,
};
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use self::test_builds::{TEST_BUILD_STATUS_CONTEXT, TestBuilds};
use crate::sync::horizon_build_commit;

mod test_builds;
#[cfg(test)]
mod tests;

pub(super) use self::test_builds::BranchHistories;

/// How many commits of this Horizon build the query asks for, its own commit first. One page of GitHub.
const HOME_HISTORY_COMMITS: usize = 100;

static LIST_QUERY: OnceLock<String> = OnceLock::new();

/// A checked repository name. Each part is safe in a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GithubRepository<'a> {
    owner: &'a str,
    name: &'a str,
    name_with_owner: &'a str,
}

impl<'a> GithubRepository<'a> {
    fn from_name_with_owner(name_with_owner: &'a str) -> Option<Self> {
        validate_repo_name_with_owner(name_with_owner, "pull_request.repository").ok()?;
        let (owner, name) = name_with_owner.split_once('/')?;
        Some(Self {
            owner,
            name,
            name_with_owner,
        })
    }

    /// Parses `https://github.com/<owner>/<name>`.
    pub(super) fn from_github_url(url: &'a str) -> Option<Self> {
        let rest = url
            .strip_prefix("https://github.com/")
            .or_else(|| url.strip_prefix("http://github.com/"))?
            .trim_end_matches('/');
        Self::from_name_with_owner(rest.strip_suffix(".git").unwrap_or(rest))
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
pub(super) struct Commit {
    oid: String,
    #[serde(default)]
    committed_date: Option<String>,
    #[serde(default)]
    status: Option<CommitStatus>,
}

#[derive(Deserialize)]
struct CommitStatus {
    #[serde(default)]
    context: Option<CommitStatusContext>,
}

#[derive(Deserialize)]
struct CommitStatusContext {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

impl Commit {
    fn committed_at(&self) -> Option<OffsetDateTime> {
        OffsetDateTime::parse(self.committed_date.as_deref()?, &Rfc3339).ok()
    }

    fn test_build_status(&self) -> Option<&CommitStatusContext> {
        self.status.as_ref()?.context.as_ref()
    }
}

/// One page of commits, the newest first.
#[derive(Deserialize)]
struct History {
    #[serde(default)]
    nodes: Option<Vec<Option<Commit>>>,
}

#[derive(Deserialize)]
pub(super) struct HomeRepository {
    #[serde(default)]
    object: Option<HomeObject>,
}

#[derive(Deserialize)]
struct HomeObject {
    #[serde(default)]
    history: Option<History>,
}

/// The newest commits that this Horizon build contains, also when it was built from another branch.
struct HomeCommits {
    oids: HashSet<String>,
    /// Commit date of the last listed commit. The build can contain an older commit that the list does not have.
    oldest: OffsetDateTime,
}

impl HomeCommits {
    fn from_repository(home: &HomeRepository) -> Option<Self> {
        let commits = home.object.as_ref()?.history.as_ref()?.nodes.as_ref()?;
        let oldest = commits.last()?.as_ref()?.committed_at()?;
        let oids = commits
            .iter()
            .flatten()
            .map(|commit| commit.oid.to_ascii_lowercase())
            .collect();
        Some(Self { oids, oldest })
    }

    fn reach(&self, commit: &Commit) -> PullRequestReach {
        if self.oids.contains(&commit.oid.to_ascii_lowercase()) {
            PullRequestReach::OnHome
        } else if commit.committed_at().is_some_and(|at| at > self.oldest) {
            PullRequestReach::WaitsForHome
        } else {
            PullRequestReach::Unspecified
        }
    }
}

pub(super) struct FinishedRow {
    pub(super) row: PullRequestRow,
    pub(super) merge_commit: Option<Commit>,
    /// The base of the pull request is the default branch of its repository.
    pub(super) is_on_default_branch: bool,
}

impl FinishedRow {
    /// The merge commit when the change is on the default branch. A home and a test build come from that branch, so they
    /// do not tell when a change on another branch can be tried.
    fn change_on_default_branch(&self) -> Option<&Commit> {
        self.merge_commit
            .as_ref()
            .filter(|_| self.is_on_default_branch && self.row.state() == PullRequestState::Merged)
    }
}

/// Returns the GraphQL list query, built once from checked repository and build commit parts.
pub(super) fn list_query() -> &'static str {
    LIST_QUERY.get_or_init(|| {
        build_list_query(
            GithubRepository::from_github_url(env!("CARGO_PKG_REPOSITORY")),
            horizon_build_commit(),
        )
    })
}

pub(super) fn build_list_query(own_repo: Option<GithubRepository<'_>>, build_commit: Option<&str>) -> String {
    let home_field = own_repo
        .map(|repo| repo.home_history_query_field(build_commit))
        .unwrap_or_default();
    format!(
        "query=query{{viewer{{\
         open:pullRequests(states:OPEN,first:{MAX_OPEN_PULL_REQUESTS},orderBy:{{field:UPDATED_AT,direction:DESC}})\
         {{pageInfo{{hasNextPage}}nodes{{...pr mergeable mergeStateStatus}}}}\
         finished:pullRequests(states:[MERGED,CLOSED],first:{MAX_FINISHED_PULL_REQUESTS},orderBy:{{field:UPDATED_AT,direction:DESC}})\
         {{pageInfo{{hasNextPage}}nodes{{...pr baseRefName repository{{defaultBranchRef{{name}}}} \
         mergeCommit{{oid committedDate \
         status{{context(name:\"{TEST_BUILD_STATUS_CONTEXT}\"){{state description}}}}}}}}}}}}{home_field}}}\
         fragment pr on PullRequest{{repository{{nameWithOwner}}number title headRefName state isDraft reviewDecision \
         updatedAt closedAt body statusCheckRollup{{state}}}}"
    )
}

/// Sets `reach` and `test_build` on merged rows from the commits of this build and the delivered test builds.
/// `read_histories` sends one more query to GitHub, only when a repository in the list delivers test builds.
pub(super) fn apply_reach(
    entries: &mut [FinishedRow],
    own_repo: Option<GithubRepository<'_>>,
    home: Option<&HomeRepository>,
    read_histories: impl FnOnce(&str) -> Option<BranchHistories>,
) {
    let home_commits = home.and_then(HomeCommits::from_repository);
    let is_own = |entry: &FinishedRow| own_repo.is_some_and(|repo| repo.matches(&entry.row.repository));

    let mut test_builds = TestBuilds::from_rows(entries.iter().filter(|entry| !is_own(entry)));
    test_builds.read_histories(read_histories);

    let reaches: Vec<_> = entries
        .iter()
        .map(|entry| {
            if is_own(entry) {
                let reach = home_commits
                    .as_ref()
                    .zip(entry.change_on_default_branch())
                    .map_or(PullRequestReach::Unspecified, |(home, commit)| home.reach(commit));
                (reach, String::new())
            } else {
                test_builds.reach(entry)
            }
        })
        .collect();
    for (entry, (reach, test_build)) in entries.iter_mut().zip(reaches) {
        entry.row.reach = reach as i32;
        entry.row.test_build = test_build;
    }
}

fn checked_hex_commit(raw: &str) -> Option<&str> {
    let commit = raw.trim();
    ((7..=40).contains(&commit.len()) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(commit)
}
