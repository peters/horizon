//! Session work facts (pull requests and tokens) and the shared slot for
//! home-side pull request snapshots from [`crate::sync::pull_requests_node`].

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use horizon_sync_protocol::{PullRequestChecks, PullRequestMerge, PullRequestReview};

use crate::agent_work::{RepositoryName, SessionPullRequests, SessionShows, TokenTotals};

use super::model::{MediaPresence, StoryPullRequestState};

/// Minimum interval between token-only `SessionWork` sends for one panel.
pub const SESSION_WORK_TOKEN_INTERVAL: Duration = Duration::from_secs(60);

/// Maximum number of panels whose newest [`SessionWorkFacts`] the stories
/// worker keeps in memory.
pub const MAX_CACHED_WORK_PANELS: usize = 256;

/// Pull request, show line, and token facts observed for one agent panel on the home board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionWorkFacts {
    pub panel: String,
    pub agent: String,
    pub session_id: String,
    pub folder: String,
    pub pull_requests: SessionPullRequests,
    pub shows: SessionShows,
    pub tokens: Option<TokenTotals>,
    pub tokens_complete: bool,
    pub now_ms: i64,
}

/// Home-only snapshot of one GitHub pull request from `PullRequestsNodeService`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPullRequest {
    pub repository: RepositoryName,
    pub number: u64,
    pub title: String,
    pub branch: String,
    pub state: StoryPullRequestState,
    pub created_ms: Option<i64>,
    pub updated_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub present: PullRequestPresentFacts,
}

/// What the newest GitHub list says about a pull request and `stories.sqlite` does not keep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestPresentFacts {
    pub checks: PullRequestChecks,
    pub review: PullRequestReview,
    pub merge: PullRequestMerge,
    pub summary: String,
    pub has_picture: bool,
    pub has_film: MediaPresence,
}

impl Default for PullRequestPresentFacts {
    fn default() -> Self {
        Self {
            checks: PullRequestChecks::None,
            review: PullRequestReview::None,
            merge: PullRequestMerge::None,
            summary: String::new(),
            has_picture: false,
            has_film: MediaPresence::Unknown,
        }
    }
}

#[derive(Debug, Default)]
struct PullRequestListSlotInner {
    generation: u64,
    taken_generation: u64,
    rows: Arc<Vec<KnownPullRequest>>,
}

/// Shared slot holding the newest pull request list snapshot.
///
/// Newest wins: each [`Self::replace`] overwrites any unread earlier list and
/// advances the generation. Taking returns `Some` only when a newer snapshot
/// has arrived since the last take, while keeping the snapshot available for
/// [`Self::latest`].
#[derive(Clone, Debug, Default)]
pub struct PullRequestListSlot {
    inner: Arc<Mutex<PullRequestListSlotInner>>,
}

impl PullRequestListSlot {
    /// Creates an empty slot.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the slot contents with `rows` and returns the new generation.
    pub fn replace(&self, rows: Vec<KnownPullRequest>) -> u64 {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.rows = Arc::new(rows);
        guard.generation = guard.generation.wrapping_add(1);
        if guard.generation == guard.taken_generation {
            guard.generation = guard.generation.wrapping_add(1);
        }
        guard.generation
    }

    /// Returns the newest snapshot if it has not been taken yet.
    #[must_use]
    pub fn take_if_newer(&self) -> Option<Arc<Vec<KnownPullRequest>>> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.generation == guard.taken_generation {
            return None;
        }
        guard.taken_generation = guard.generation;
        Some(Arc::clone(&guard.rows))
    }

    /// Returns the newest snapshot currently stored in the slot.
    #[must_use]
    pub fn latest(&self) -> Arc<Vec<KnownPullRequest>> {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&guard.rows)
    }

    /// Whether a snapshot has been written since the last [`Self::take_if_newer`].
    #[must_use]
    pub fn has_unread(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.generation != guard.taken_generation
    }
}

/// Callback invoked after [`PullRequestListSlot::replace`] to wake the stories
/// worker thread with a non-blocking empty event.
pub(crate) type StoryWakeFn = Arc<dyn Fn() + Send + Sync>;

/// Thread-safe handle handed to the home publisher so loaded GitHub pull
/// request lists reach the stories worker without blocking.
///
/// A full stories channel loses nothing because the slot stays updated and the
/// worker drains the slot whenever it wakes.
#[derive(Clone)]
pub struct StoryPullRequestSink {
    slot: PullRequestListSlot,
    wake: StoryWakeFn,
}

impl fmt::Debug for StoryPullRequestSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoryPullRequestSink")
            .field("has_unread", &self.slot.has_unread())
            .finish_non_exhaustive()
    }
}

impl StoryPullRequestSink {
    /// Builds a sink backed by `slot` and a non-blocking `wake` callback.
    #[must_use]
    pub(crate) fn new(slot: PullRequestListSlot, wake: StoryWakeFn) -> Self {
        Self { slot, wake }
    }

    /// Stores `rows` in the shared slot (newest wins) and wakes the worker.
    pub fn publish(&self, rows: Vec<KnownPullRequest>) {
        let _ = self.slot.replace(rows);
        (self.wake)();
    }

    /// Returns the underlying shared slot.
    #[must_use]
    pub const fn slot(&self) -> &PullRequestListSlot {
        &self.slot
    }
}
