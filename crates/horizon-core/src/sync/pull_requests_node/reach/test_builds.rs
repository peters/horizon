//! Delivered test builds of other repositories, read from the commit statuses of their default branches.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use horizon_sync_protocol::{PullRequestReach, is_valid_pull_request_test_build};
use serde::Deserialize;
use serde::de::IgnoredAny;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{Commit, CommitStatusContext, FinishedRow, GithubRepository, History};

/// Contract of a repository that wants its test builds shown: a commit status with this context on its default
/// branch, whose `SUCCESS` description starts with [`DELIVERED_DESCRIPTION_PREFIX`] and ends with the build number.
pub(super) const TEST_BUILD_STATUS_CONTEXT: &str = "internal-beta";
const DELIVERED_DESCRIPTION_PREFIX: &str = "Delivered";

/// How many commits of one default branch the home reads, the newest first. One page of GitHub.
const BRANCH_HISTORY_COMMITS: usize = 100;

/// How many default branches one refresh reads.
const MAX_BRANCH_HISTORIES: usize = 10;

/// The answer to the query of [`TestBuilds::read_histories`].
#[derive(Deserialize)]
pub(in super::super) struct BranchHistories {
    #[serde(default)]
    data: Option<HashMap<String, Option<BranchRepository>>>,
    #[serde(default)]
    errors: Option<Vec<IgnoredAny>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchRepository {
    #[serde(default)]
    default_branch_ref: Option<BranchRef>,
}

#[derive(Deserialize)]
struct BranchRef {
    #[serde(default)]
    target: Option<BranchTarget>,
}

#[derive(Deserialize)]
struct BranchTarget {
    #[serde(default)]
    history: Option<History>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct DeliveredBuild {
    committed_at: OffsetDateTime,
    oid: String,
    build: String,
}

/// The builds of one repository, from the merge commits of the list and from its default branch.
struct RepositoryBuilds<'a> {
    repository: GithubRepository<'a>,
    /// A commit of the list has the status, so the repository delivers test builds.
    reports: bool,
    /// Commit date of the oldest change in the list.
    oldest_change: OffsetDateTime,
    /// In the order of their commits.
    delivered: Vec<DeliveredBuild>,
    /// The newest commits of the default branch. The home knows each newer commit of a change in this set, so only
    /// such a change can wait for a test build.
    newest_commits: HashSet<String>,
}

/// Each repository that has a status of [`TEST_BUILD_STATUS_CONTEXT`] in the list, the newest change first.
pub(super) struct TestBuilds<'a> {
    repositories: Vec<RepositoryBuilds<'a>>,
}

impl<'a> TestBuilds<'a> {
    pub(super) fn from_rows(rows: impl Iterator<Item = &'a FinishedRow>) -> Self {
        let mut repositories: Vec<RepositoryBuilds<'a>> = Vec::new();
        for row in rows {
            let Some((commit, committed_at)) = change_on_default_branch(row) else {
                continue;
            };
            let name = row.row.repository.as_str();
            let index = repositories.iter().position(|known| known.repository.matches(name));
            let known = match (index, GithubRepository::from_name_with_owner(name)) {
                (Some(index), _) => &mut repositories[index],
                (None, Some(repository)) => {
                    repositories.push(RepositoryBuilds::new(repository, committed_at));
                    let last = repositories.len() - 1;
                    &mut repositories[last]
                }
                (None, None) => continue,
            };
            known.reports |= commit.test_build_status().is_some();
            known.oldest_change = known.oldest_change.min(committed_at);
            known.add(commit);
        }
        repositories.retain(|known| known.reports);
        for known in &mut repositories {
            known.delivered.sort();
        }
        Self { repositories }
    }

    /// The list has only the pull requests of one person, but a build is often delivered on the commit of another
    /// person. So the home also reads the newest commits of the default branches.
    pub(super) fn read_histories(&mut self, read: impl FnOnce(&str) -> Option<BranchHistories>) {
        let asked = self.repositories.len().min(MAX_BRANCH_HISTORIES);
        let asked = &mut self.repositories[..asked];
        if asked.is_empty() {
            return;
        }
        let Some(histories) = history_query(asked).and_then(|query| read(&query)) else {
            return;
        };
        let is_complete = histories.errors.is_none_or(|errors| errors.is_empty());
        let mut data = histories.data.unwrap_or_default();
        for (index, known) in asked.iter_mut().enumerate() {
            let history = data
                .remove(&alias(index))
                .flatten()
                .and_then(|repository| repository.default_branch_ref?.target?.history);
            if let Some(history) = history {
                known.add_history(&history, is_complete);
            }
        }
    }

    /// `InTestBuild` with the first known test build that has the change. `WaitsForTestBuild` when the change is one of
    /// the newest commits of the default branch and no commit from there on delivered a build.
    pub(super) fn reach(&self, row: &FinishedRow) -> (PullRequestReach, String) {
        let known = self
            .repositories
            .iter()
            .find(|known| known.repository.matches(&row.row.repository));
        let Some((known, (commit, committed_at))) = known.zip(change_on_default_branch(row)) else {
            return (PullRequestReach::Unspecified, String::new());
        };
        if let Some(build) = known.first_with(commit, committed_at) {
            (PullRequestReach::InTestBuild, build.to_owned())
        } else if known.newest_commits.contains(&lowercase_oid(commit)) {
            (PullRequestReach::WaitsForTestBuild, String::new())
        } else {
            (PullRequestReach::Unspecified, String::new())
        }
    }
}

impl<'a> RepositoryBuilds<'a> {
    fn new(repository: GithubRepository<'a>, oldest_change: OffsetDateTime) -> Self {
        Self {
            repository,
            reports: false,
            oldest_change,
            delivered: Vec::new(),
            newest_commits: HashSet::new(),
        }
    }

    fn add(&mut self, commit: &Commit) {
        let build = commit.test_build_status().and_then(delivered_test_build);
        if let (Some(build), Some(committed_at)) = (build, commit.committed_at()) {
            self.delivered.push(DeliveredBuild {
                committed_at,
                oid: lowercase_oid(commit),
                build: build.to_owned(),
            });
        }
    }

    fn add_history(&mut self, history: &History, is_complete: bool) {
        for commit in history.nodes.iter().flatten().flatten() {
            self.add(commit);
            if is_complete {
                self.newest_commits.insert(lowercase_oid(commit));
            }
        }
        self.delivered.sort();
    }

    fn first_with(&self, commit: &Commit, committed_at: OffsetDateTime) -> Option<&str> {
        let oid = lowercase_oid(commit);
        self.delivered
            .iter()
            .find(|build| build.committed_at > committed_at || build.oid == oid)
            .map(|build| build.build.as_str())
    }
}

/// A test build comes from the default branch, so it does not tell about a change that merged into another branch.
fn change_on_default_branch(row: &FinishedRow) -> Option<(&Commit, OffsetDateTime)> {
    let commit = row.merged_commit().filter(|_| row.is_on_default_branch)?;
    Some((commit, commit.committed_at()?))
}

fn lowercase_oid(commit: &Commit) -> String {
    commit.oid.to_ascii_lowercase()
}

fn alias(index: usize) -> String {
    format!("r{index}")
}

fn history_query(asked: &[RepositoryBuilds<'_>]) -> Option<String> {
    let mut query = String::from("query=query{");
    for (index, known) in asked.iter().enumerate() {
        let alias = alias(index);
        let GithubRepository { owner, name, .. } = known.repository;
        let since = known.oldest_change.format(&Rfc3339).ok()?;
        write!(
            query,
            r#"{alias}:repository(owner:"{owner}",name:"{name}"){{defaultBranchRef{{target{{... on Commit{{history(first:{BRANCH_HISTORY_COMMITS},since:"{since}"){{nodes{{oid committedDate status{{context(name:"{TEST_BUILD_STATUS_CONTEXT}"){{state description}}}}}}}}}}}}}}}} "#
        )
        .ok()?;
    }
    query.push('}');
    Some(query)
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
