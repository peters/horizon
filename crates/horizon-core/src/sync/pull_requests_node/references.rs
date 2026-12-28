//! Home-side `github-references-v1`: what one pull request, issue, commit or workflow run on GitHub is.
//!
//! The list of the parent module holds only the newest pull requests of one person. A text of an agent names any item on
//! GitHub, so the home looks that one item up when a person opens it.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    GithubItem, GithubItemState, GithubReferenceFound, GithubReferenceStatus, GithubReferenceTarget, PullRequestRow,
    sanitize_github_item,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{FAILED_COOLDOWN, Node, Repository, Rollup, row_from_node, summary_of, unix_ms};
use crate::repo_clone::{DEFAULT_GITHUB_HOST, GhCall, GhClient, GhError, classify_call_failure, spawn_gh_call};

/// How long an answer serves requests for the same item before the home asks GitHub again.
const ANSWER_TTL: Duration = Duration::from_mins(1);

const GH_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_JOBS: usize = 3;

/// One answer is small. The limit bounds the memory that a device can use with many different requests.
const MAX_KEPT: usize = 64;

/// `issueState` has its own name, because the states of an issue and of a pull request have different types.
const NUMBER_QUERY: &str = "query=query($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){item:issueOrPullRequest(number:$number){__typename \
    ...on PullRequest{repository{nameWithOwner}number title headRefName state isDraft reviewDecision updatedAt \
    closedAt body statusCheckRollup{state}mergeable mergeStateStatus}\
    ...on Issue{repository{nameWithOwner}title issueState:state stateReason updatedAt body}}}}";

/// `messageHeadline` cuts a long first line, so the query asks for the full message.
const COMMIT_QUERY: &str = "query=query($owner:String!,$name:String!,$commit:String!){\
    repository(owner:$owner,name:$name){item:object(expression:$commit){__typename \
    ...on Commit{repository{nameWithOwner}message committedDate statusCheckRollup{state}}}}}";

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Reference {
    pub(super) repository: String,
    pub(super) target: GithubReferenceTarget,
}

type Answer = Result<GithubReferenceFound, GithubReferenceStatus>;

enum Progress {
    /// The call gives nothing when GitHub has no such item.
    Running(GhCall<Option<GithubReferenceFound>>),
    Done {
        answer: Answer,
        at: Instant,
    },
}

struct Kept {
    reference: Reference,
    progress: Progress,
}

impl Kept {
    const fn is_running(&self) -> bool {
        matches!(self.progress, Progress::Running(_))
    }

    fn is_expired(&self, now: Instant) -> bool {
        match &self.progress {
            Progress::Running(_) => false,
            Progress::Done { answer, at } => {
                let lifetime = match answer {
                    Ok(_) | Err(GithubReferenceStatus::NotFound) => ANSWER_TTL,
                    Err(_) => FAILED_COOLDOWN,
                };
                now.saturating_duration_since(*at) >= lifetime
            }
        }
    }
}

/// Looks up a few items at a time, and keeps the newest answers. The oldest entry is first.
#[derive(Default)]
pub(super) struct GithubReferences {
    kept: VecDeque<Kept>,
}

impl GithubReferences {
    /// Takes the results of the finished calls.
    pub(super) fn poll(&mut self, now: Instant) {
        for kept in &mut self.kept {
            let Progress::Running(call) = &kept.progress else {
                continue;
            };
            let answer = match call.try_recv() {
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err(GithubReferenceStatus::GhFailed),
                Ok(Ok(found)) => found.ok_or(GithubReferenceStatus::NotFound),
                Ok(Err(error)) => {
                    tracing::warn!(%error, "could not look up an item on GitHub");
                    Err(failure_status(&error))
                }
            };
            kept.progress = Progress::Done { answer, at: now };
        }
    }

    /// Answers from the kept answers. Starts a call when there is none and fewer than [`MAX_JOBS`] run.
    pub(super) fn answer(&mut self, reference: Reference, gh_program: Option<&Path>, now: Instant) -> Answer {
        self.poll(now);
        self.kept.retain(|kept| !kept.is_expired(now));
        if let Some(kept) = self.kept.iter().find(|kept| kept.reference == reference) {
            return match &kept.progress {
                Progress::Running(_) => Err(GithubReferenceStatus::Loading),
                Progress::Done { answer, .. } => answer.clone(),
            };
        }
        if self.kept.iter().filter(|kept| kept.is_running()).count() < MAX_JOBS {
            self.make_room();
            let client = gh_program.map(|program| GhClient::with_program(program.to_owned()));
            let call = spawn_reference_call(client, reference.clone());
            self.kept.push_back(Kept {
                reference,
                progress: Progress::Running(call),
            });
        }
        Err(GithubReferenceStatus::Loading)
    }

    fn make_room(&mut self) {
        if self.kept.len() >= MAX_KEPT
            && let Some(oldest) = self.kept.iter().position(|kept| !kept.is_running())
        {
            self.kept.remove(oldest);
        }
    }
}

const fn failure_status(error: &GhError) -> GithubReferenceStatus {
    match error {
        GhError::NotInstalled => GithubReferenceStatus::GhMissing,
        GhError::NotSignedIn => GithubReferenceStatus::GhSignedOut,
        GhError::TimedOut
        | GhError::OutputTooLarge
        | GhError::InvalidJson
        | GhError::Cancelled
        | GhError::CommandFailed(_) => GithubReferenceStatus::GhFailed,
    }
}

fn spawn_reference_call(client: Option<GhClient>, reference: Reference) -> GhCall<Option<GithubReferenceFound>> {
    spawn_gh_call(client, move |client, cancel| {
        let client = client.clone().with_timeout(GH_TIMEOUT);
        let Reference { repository, target } = &reference;
        match target {
            GithubReferenceTarget::Number(number) => {
                let number = format!("number={number}");
                let item = graphql_item(&client, cancel, repository, NUMBER_QUERY, ["-F", &number])?;
                item.map_or(Ok(None), numbered_item)
            }
            GithubReferenceTarget::Commit(commit) => {
                let commit = format!("commit={commit}");
                let item = graphql_item(&client, cancel, repository, COMMIT_QUERY, ["-f", &commit])?;
                item.map_or(Ok(None), commit_item)
            }
            GithubReferenceTarget::WorkflowRun(run) => workflow_run(&client, cancel, repository, *run),
        }
    })
}

/// The `item` of `query` in `repository`, or nothing when GitHub does not find it.
fn graphql_item(
    client: &GhClient,
    cancel: &AtomicBool,
    repository: &str,
    query: &str,
    [flag, target]: [&str; 2],
) -> Result<Option<serde_json::Value>, GhError> {
    let (owner, name) = repository.split_once('/').ok_or(GhError::InvalidJson)?;
    let (owner, name) = (format!("owner={owner}"), format!("name={name}"));
    let host = DEFAULT_GITHUB_HOST;
    let args = [
        "api",
        "graphql",
        "--hostname",
        host,
        "-f",
        query,
        "-f",
        &owner,
        "-f",
        &name,
        flag,
        target,
    ];
    let output = client.run(&args, cancel)?;
    let response = serde_json::from_slice::<serde_json::Value>(&output.stdout);
    if output.status.success() {
        let mut response = response.map_err(|_| GhError::InvalidJson)?;
        let repository = response
            .pointer_mut("/data/repository")
            .filter(|repository| repository.is_object())
            .ok_or(GhError::InvalidJson)?;
        return Ok(Some(repository["item"].take()).filter(|item| !item.is_null()));
    }
    let is_missing = response.is_ok_and(|response| {
        let errors = response["errors"].as_array();
        errors.is_some_and(|errors| !errors.is_empty() && errors.iter().all(|error| error["type"] == "NOT_FOUND"))
    });
    if is_missing {
        return Ok(None);
    }
    Err(classify_call_failure(&output))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issue {
    repository: Repository,
    title: String,
    #[serde(rename = "issueState")]
    state: String,
    state_reason: Option<String>,
    updated_at: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    repository: Repository,
    message: String,
    committed_date: String,
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct WorkflowRun {
    repository: RunRepository,
    /// The name of the workflow.
    name: Option<String>,
    display_title: String,
    status: Option<String>,
    conclusion: Option<String>,
    updated_at: String,
}

#[derive(Deserialize)]
struct RunRepository {
    full_name: String,
}

fn numbered_item(item: serde_json::Value) -> Result<Option<GithubReferenceFound>, GhError> {
    match item["__typename"].as_str() {
        Some("PullRequest") => {
            let row = row_from_node(parse::<Node>(item)?).ok_or(GhError::InvalidJson)?;
            // The home serves pictures only for the rows of its list.
            let row = PullRequestRow {
                has_picture: false,
                ..row
            };
            Ok(Some(GithubReferenceFound::PullRequest(row)))
        }
        Some("Issue") => {
            let issue: Issue = parse(item)?;
            let state = match (issue.state.as_str(), issue.state_reason.as_deref()) {
                ("OPEN", _) => GithubItemState::Open,
                ("CLOSED", Some("NOT_PLANNED" | "DUPLICATE")) => GithubItemState::NotPlanned,
                ("CLOSED", _) => GithubItemState::Completed,
                _ => GithubItemState::Unspecified,
            };
            found_item(GithubItem {
                repository: issue.repository.name_with_owner,
                title: issue.title,
                summary: summary_of(&issue.body),
                state: state as i32,
                updated_ms: unix_ms(&issue.updated_at).ok_or(GhError::InvalidJson)?,
            })
        }
        _ => Err(GhError::InvalidJson),
    }
}

fn commit_item(item: serde_json::Value) -> Result<Option<GithubReferenceFound>, GhError> {
    // The ID of a file or a folder also matches the expression.
    if item["__typename"] != "Commit" {
        return Ok(None);
    }
    let commit: Commit = parse(item)?;
    let (title, body) = commit.message.split_once('\n').unwrap_or((&commit.message, ""));
    let state = match commit.status_check_rollup.as_ref().map(|rollup| rollup.state.as_str()) {
        Some("SUCCESS") => GithubItemState::Succeeded,
        Some("FAILURE" | "ERROR") => GithubItemState::Failed,
        Some("PENDING" | "EXPECTED") => GithubItemState::Running,
        _ => GithubItemState::Unspecified,
    };
    found_item(GithubItem {
        repository: commit.repository.name_with_owner,
        title: title.to_owned(),
        summary: summary_of(body),
        state: state as i32,
        updated_ms: unix_ms(&commit.committed_date).ok_or(GhError::InvalidJson)?,
    })
}

fn workflow_run(
    client: &GhClient,
    cancel: &AtomicBool,
    repository: &str,
    run: u64,
) -> Result<Option<GithubReferenceFound>, GhError> {
    let path = format!("repos/{repository}/actions/runs/{run}");
    let output = client.run(&["api", "--hostname", DEFAULT_GITHUB_HOST, &path], cancel)?;
    let response = serde_json::from_slice::<serde_json::Value>(&output.stdout);
    if !output.status.success() {
        let is_missing = response.is_ok_and(|response| response["status"] == "404");
        return if is_missing {
            Ok(None)
        } else {
            Err(classify_call_failure(&output))
        };
    }
    let run: WorkflowRun = parse(response.map_err(|_| GhError::InvalidJson)?)?;
    let state = match (run.status.as_deref(), run.conclusion.as_deref()) {
        (Some("completed"), Some("success")) => GithubItemState::Succeeded,
        (Some("completed"), Some("failure" | "timed_out" | "startup_failure")) => GithubItemState::Failed,
        (Some("completed"), Some("cancelled")) => GithubItemState::Cancelled,
        (Some("completed") | None, _) => GithubItemState::Unspecified,
        (Some(_), _) => GithubItemState::Running,
    };
    found_item(GithubItem {
        repository: run.repository.full_name,
        title: run.display_title,
        summary: run.name.unwrap_or_default(),
        state: state as i32,
        updated_ms: unix_ms(&run.updated_at).ok_or(GhError::InvalidJson)?,
    })
}

fn parse<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, GhError> {
    serde_json::from_value(value).map_err(|_| GhError::InvalidJson)
}

fn found_item(mut item: GithubItem) -> Result<Option<GithubReferenceFound>, GhError> {
    sanitize_github_item(&mut item).map_err(|_| GhError::InvalidJson)?;
    Ok(Some(GithubReferenceFound::Item(item)))
}

#[cfg(test)]
mod tests;
