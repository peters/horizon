//! Home-side `pull-requests-v1` service: the pull requests of the person signed in to `gh` on this home. The child
//! module `pictures` answers `pull-request-pictures-v1` for the rows of the list. The child module `references` answers
//! `github-references-v1` for one item on GitHub.
//!
//! One `gh api graphql` call runs at a time on a worker thread. Its result serves every away device for
//! [`LIST_TTL`], so more devices do not make more GitHub requests. Titles, branch names and
//! descriptions are untrusted text from GitHub; the protocol crate bounds each row before it leaves the home.

use std::cmp::Reverse;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    GithubReferenceReply, GithubReferenceRequest, GithubReferenceStatus, MAX_FINISHED_PULL_REQUESTS,
    MAX_OPEN_PULL_REQUESTS, PullRequestChecks, PullRequestListReply, PullRequestListRequest, PullRequestListStatus,
    PullRequestMerge, PullRequestPictureReply, PullRequestPictureRequest, PullRequestPictureStatus, PullRequestReview,
    PullRequestRow, PullRequestState, github_reference_error_reply, pull_request_list_error_reply,
    pull_request_picture_error_reply, sanitize_pull_request_row,
};
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use self::description::{has_markdown_film, has_markdown_picture};
use self::film_check::FilmCheck;
use self::pictures::PullRequestPictures;
use self::references::{GithubReferences, Reference};
use self::summary::summary_of;
use crate::agent_work::RepositoryName;
use crate::current_unix_millis;
use crate::repo_clone::{DEFAULT_GITHUB_HOST, GhCall, GhClient, GhError, classify_call_failure, spawn_gh_call};
use crate::stories::{
    KnownPullRequest, MediaPresence, PullRequestPresentFacts, StoryPrSnapshotMeta, StoryPullRequestSink,
    StoryPullRequestState,
};

pub(crate) mod description;
mod film_check;
mod pictures;
mod references;
mod summary;

/// How long one successful list answers requests before the home asks GitHub again.
const LIST_TTL: Duration = Duration::from_mins(1);

/// How long a failure answers requests before the home tries again.
const FAILED_COOLDOWN: Duration = Duration::from_secs(15);

/// GitHub computes the check state of up to 150 pull requests, which takes several seconds.
const GH_TIMEOUT: Duration = Duration::from_secs(30);

/// The full descriptions of 150 pull requests can be larger than the usual limit of a `gh` call.
const GH_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

/// Merged and closed pull requests older than this are left out.
const FINISHED_WINDOW_MS: u64 = 14 * 24 * 60 * 60 * 1000;

/// The page sizes equal [`MAX_OPEN_PULL_REQUESTS`] and [`MAX_FINISHED_PULL_REQUESTS`].
const QUERY: &str = "query=query{viewer{\
    open:pullRequests(states:OPEN,first:50,orderBy:{field:UPDATED_AT,direction:DESC})\
    {pageInfo{hasNextPage}nodes{...pr mergeable mergeStateStatus}}\
    finished:pullRequests(states:[MERGED,CLOSED],first:100,orderBy:{field:UPDATED_AT,direction:DESC})\
    {pageInfo{hasNextPage}nodes{...pr}}}}\
    fragment pr on PullRequest{repository{nameWithOwner}number title headRefName state isDraft reviewDecision \
    createdAt updatedAt closedAt body statusCheckRollup{state}}";

#[derive(Debug, Default, PartialEq)]
struct PullRequestList {
    rows: Vec<PullRequestRow>,
    story_rows: Vec<KnownPullRequest>,
    truncated: bool,
}

#[derive(Default)]
enum ListState {
    #[default]
    Idle,
    Loading(GhCall<PullRequestList>),
    Loaded {
        list: PullRequestList,
        at: Instant,
    },
    Failed {
        status: PullRequestListStatus,
        at: Instant,
    },
}

/// Answers [`PullRequestListRequest`], [`PullRequestPictureRequest`] and [`GithubReferenceRequest`] without blocking the
/// publisher loop.
#[derive(Default)]
pub(crate) struct PullRequestsNodeService {
    gh_program: Option<PathBuf>,
    state: ListState,
    pictures: PullRequestPictures,
    references: GithubReferences,
    film_check: FilmCheck,
    story_sink: Option<StoryPullRequestSink>,
}

impl PullRequestsNodeService {
    /// Uses `gh_program`, or the `gh` on `PATH` when it is `None`.
    #[cfg(test)]
    pub(crate) fn new(gh_program: Option<PathBuf>) -> Self {
        Self::with_story_sink(gh_program, None)
    }

    /// Uses `gh_program` (or `gh` on `PATH`) and publishes loaded lists to `story_sink`.
    pub(crate) fn with_story_sink(gh_program: Option<PathBuf>, story_sink: Option<StoryPullRequestSink>) -> Self {
        Self {
            gh_program,
            story_sink,
            ..Self::default()
        }
    }

    /// Takes the results of finished calls. Their age counts from this moment, so the publisher loop calls this
    /// continuously.
    pub(crate) fn poll(&mut self, now: Instant) {
        self.poll_list(now);
        self.pictures.poll(now);
        self.references.poll(now);
        if let Some(sink) = &self.story_sink
            && let Some(rows) = self.film_check.poll(self.gh_program.as_deref())
        {
            sink.publish(rows);
        }
    }

    fn poll_list(&mut self, now: Instant) {
        let ListState::Loading(call) = &self.state else {
            return;
        };
        self.state = match call.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(mut list)) => {
                self.pictures.set_list(&list.rows);
                if let Some(sink) = &self.story_sink {
                    sink.publish(self.film_check.set_list(std::mem::take(&mut list.story_rows)));
                }
                ListState::Loaded { list, at: now }
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "could not list pull requests");
                let status = failure_status(&error);
                ListState::Failed { status, at: now }
            }
            Err(TryRecvError::Disconnected) => ListState::Failed {
                status: PullRequestListStatus::GhFailed,
                at: now,
            },
        };
    }

    /// Answers from the current state and starts a `gh` call when that state is too old. The device asks again while
    /// the answer is [`PullRequestListStatus::Loading`].
    pub(crate) fn handle(&mut self, req: PullRequestListRequest, now: Instant) -> PullRequestListReply {
        self.poll(now);
        let refresh = match &self.state {
            ListState::Idle => true,
            ListState::Loading(_) => false,
            ListState::Loaded { at, .. } => now.saturating_duration_since(*at) >= LIST_TTL,
            ListState::Failed { at, .. } => now.saturating_duration_since(*at) >= FAILED_COOLDOWN,
        };
        if refresh {
            let client = self.gh_program.clone().map(GhClient::with_program);
            self.state = ListState::Loading(spawn_gh_call(client, fetch_list));
        }
        match &self.state {
            ListState::Idle | ListState::Loading(_) => {
                pull_request_list_error_reply(req.node_id, req.request_id, PullRequestListStatus::Loading)
            }
            ListState::Failed { status, .. } => pull_request_list_error_reply(req.node_id, req.request_id, *status),
            ListState::Loaded { list, .. } => PullRequestListReply {
                node_id: req.node_id,
                request_id: req.request_id,
                status: PullRequestListStatus::Ok as i32,
                rows: list.rows.clone(),
                truncated: list.truncated,
            },
        }
    }

    /// Answers for a pull request of the last list or one belonging to a story of this home.
    /// Nothing else can be asked for.
    pub(crate) fn handle_picture_for_story(
        &mut self,
        req: PullRequestPictureRequest,
        story_pr: Option<StoryPrSnapshotMeta>,
        now: Instant,
    ) -> PullRequestPictureReply {
        self.poll(now);
        let gh_program = self.gh_program.as_deref();
        match self
            .pictures
            .answer_with_story_fallback(req.repository, req.number, story_pr, gh_program, now)
        {
            Ok(jpeg) => PullRequestPictureReply {
                node_id: req.node_id,
                request_id: req.request_id,
                status: PullRequestPictureStatus::Ok as i32,
                jpeg,
            },
            Err(status) => pull_request_picture_error_reply(req.node_id, req.request_id, status),
        }
    }

    /// Answers for one item on GitHub. The device asks again while the answer is [`GithubReferenceStatus::Loading`].
    pub(crate) fn handle_reference(&mut self, req: GithubReferenceRequest, now: Instant) -> GithubReferenceReply {
        let answer = match req.target {
            Some(target) => {
                let reference = Reference {
                    repository: req.repository,
                    target,
                };
                self.references.answer(reference, self.gh_program.as_deref(), now)
            }
            None => Err(GithubReferenceStatus::NotFound),
        };
        match answer {
            Ok(found) => GithubReferenceReply {
                node_id: req.node_id,
                request_id: req.request_id,
                status: GithubReferenceStatus::Ok as i32,
                found: Some(found),
            },
            Err(status) => github_reference_error_reply(req.node_id, req.request_id, status),
        }
    }
}

fn fetch_list(client: &GhClient, cancel: &AtomicBool) -> Result<PullRequestList, GhError> {
    let client = client
        .clone()
        .with_timeout(GH_TIMEOUT)
        .with_max_output_bytes(GH_MAX_OUTPUT_BYTES);
    let output = client.run(
        &["api", "graphql", "--hostname", DEFAULT_GITHUB_HOST, "-f", QUERY],
        cancel,
    )?;
    match serde_json::from_slice(&output.stdout) {
        Ok(response) => Ok(build_list(response, u64::try_from(current_unix_millis()).unwrap_or(0))),
        Err(_) if output.status.success() => Err(GhError::InvalidJson),
        Err(_) => Err(classify_call_failure(&output)),
    }
}

const fn failure_status(error: &GhError) -> PullRequestListStatus {
    match error {
        GhError::NotInstalled => PullRequestListStatus::GhMissing,
        GhError::NotSignedIn => PullRequestListStatus::GhSignedOut,
        GhError::TimedOut
        | GhError::OutputTooLarge
        | GhError::InvalidJson
        | GhError::Cancelled
        | GhError::CommandFailed(_) => PullRequestListStatus::GhFailed,
    }
}

/// The GraphQL response. `gh` prints it also when it exits with a failure because GitHub withheld some rows, for
/// example those of an organization that needs its own sign-in.
#[derive(Deserialize)]
struct Response {
    data: Data,
    errors: Option<Vec<serde::de::IgnoredAny>>,
}

#[derive(Deserialize)]
struct Data {
    viewer: Viewer,
}

#[derive(Deserialize)]
struct Viewer {
    open: Connection,
    finished: Connection,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection {
    page_info: PageInfo,
    nodes: Vec<Option<Node>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    repository: Repository,
    number: u64,
    title: String,
    head_ref_name: String,
    state: String,
    is_draft: bool,
    review_decision: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    updated_at: String,
    closed_at: Option<String>,
    body: String,
    status_check_rollup: Option<Rollup>,
    /// The query asks for these two on open pull requests only.
    mergeable: Option<String>,
    merge_state_status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
}

fn build_list(response: Response, now_ms: u64) -> PullRequestList {
    let Viewer { open, finished } = response.data.viewer;
    let oldest_finished = now_ms.saturating_sub(FINISHED_WINDOW_MS);
    let mut truncated = response.errors.is_some_and(|errors| !errors.is_empty()) || open.page_info.has_next_page;

    let mut open_rows = valid_rows(open.nodes, &mut truncated);
    open_rows.sort_by_key(|(row, _, _)| Reverse(row.updated_ms));
    open_rows.truncate(MAX_OPEN_PULL_REQUESTS);

    let mut finished_rows = valid_rows(finished.nodes, &mut truncated);
    // GitHub sorts by update time, and a pull request is never closed after its last update. The next page can hold
    // a row of the time window only if this page ends inside that window.
    truncated |= finished.page_info.has_next_page
        && finished_rows
            .last()
            .is_none_or(|(row, _, _)| row.updated_ms >= oldest_finished);
    finished_rows.retain(|(row, _, _)| row.finished_ms >= oldest_finished);
    finished_rows.sort_by_key(|(row, _, _)| Reverse(row.finished_ms));
    finished_rows.truncate(MAX_FINISHED_PULL_REQUESTS);

    open_rows.append(&mut finished_rows);
    let mut rows = Vec::with_capacity(open_rows.len());
    let mut story_rows = Vec::with_capacity(open_rows.len());
    for (row, created_ms, has_film) in open_rows {
        if let Some(known) = known_pr_from_row(&row, created_ms, has_film) {
            story_rows.push(known);
        }
        rows.push(row);
    }
    PullRequestList {
        rows,
        story_rows,
        truncated,
    }
}

/// Converts the nodes in their order, and sets `incomplete` when one is withheld or not valid.
fn valid_rows(nodes: Vec<Option<Node>>, incomplete: &mut bool) -> Vec<(PullRequestRow, Option<u64>, MediaPresence)> {
    let count = nodes.len();
    let rows: Vec<_> = nodes
        .into_iter()
        .flatten()
        .filter_map(row_from_node_with_meta)
        .collect();
    *incomplete |= rows.len() < count;
    rows
}

fn known_pr_from_row(
    row: &PullRequestRow,
    created_ms: Option<u64>,
    has_film: MediaPresence,
) -> Option<KnownPullRequest> {
    let repository = RepositoryName::parse(&row.repository)?;
    Some(KnownPullRequest {
        repository,
        number: row.number,
        title: row.title.clone(),
        branch: row.head_branch.clone(),
        state: StoryPullRequestState::from_proto(row.state()),
        created_ms: created_ms.and_then(|v| i64::try_from(v).ok()),
        updated_ms: i64::try_from(row.updated_ms).ok(),
        finished_ms: (row.finished_ms > 0)
            .then(|| i64::try_from(row.finished_ms).ok())
            .flatten(),
        present: PullRequestPresentFacts {
            checks: row.checks(),
            review: row.review(),
            merge: row.merge(),
            summary: row.summary.clone(),
            has_picture: row.has_picture,
            has_film,
        },
    })
}

fn row_from_node(node: Node) -> Option<PullRequestRow> {
    row_from_node_with_meta(node).map(|(row, _, _)| row)
}

fn row_from_node_with_meta(node: Node) -> Option<(PullRequestRow, Option<u64>, MediaPresence)> {
    let state = match node.state.as_str() {
        "OPEN" if node.is_draft => PullRequestState::Draft,
        "OPEN" => PullRequestState::Open,
        "MERGED" => PullRequestState::Merged,
        "CLOSED" => PullRequestState::Closed,
        _ => return None,
    };
    let checks = match node.status_check_rollup.as_ref().map(|rollup| rollup.state.as_str()) {
        Some("SUCCESS") => PullRequestChecks::Passing,
        Some("FAILURE" | "ERROR") => PullRequestChecks::Failing,
        Some("PENDING" | "EXPECTED") => PullRequestChecks::Pending,
        _ => PullRequestChecks::None,
    };
    let review = match node.review_decision.as_deref() {
        Some("REVIEW_REQUIRED") => PullRequestReview::Required,
        Some("APPROVED") => PullRequestReview::Approved,
        Some("CHANGES_REQUESTED") => PullRequestReview::ChangesRequested,
        _ => PullRequestReview::None,
    };
    let merge = match state {
        PullRequestState::Open | PullRequestState::Draft if node.mergeable.as_deref() == Some("CONFLICTING") => {
            PullRequestMerge::Conflict
        }
        PullRequestState::Open if matches!(node.merge_state_status.as_deref(), Some("CLEAN" | "HAS_HOOKS")) => {
            PullRequestMerge::Ready
        }
        _ => PullRequestMerge::None,
    };
    let created_ms = node.created_at.as_deref().and_then(unix_ms);
    let has_picture = has_markdown_picture(&node.body);
    let has_film = if has_markdown_film(&node.body) {
        MediaPresence::Yes
    } else if has_picture {
        MediaPresence::Unknown
    } else {
        MediaPresence::No
    };
    let mut row = PullRequestRow {
        repository: node.repository.name_with_owner,
        number: node.number,
        title: node.title,
        head_branch: node.head_ref_name,
        state: state as i32,
        checks: checks as i32,
        review: review as i32,
        updated_ms: unix_ms(&node.updated_at)?,
        finished_ms: node.closed_at.as_deref().map_or(Some(0), unix_ms)?,
        summary: summary_of(&node.body),
        has_picture,
        merge: merge as i32,
    };
    sanitize_pull_request_row(&mut row).ok()?;
    Some((row, created_ms, has_film))
}

fn unix_ms(timestamp: &str) -> Option<u64> {
    let nanos = OffsetDateTime::parse(timestamp, &Rfc3339).ok()?.unix_timestamp_nanos();
    u64::try_from(nanos / 1_000_000).ok()
}

#[cfg(test)]
mod tests;
