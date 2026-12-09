//! Remote repository search and clone driver abstraction for the "New
//! workspace on home" picker.
//!
//! Wraps [`SyncSubscriber`]'s `repo-clone-v1` handles behind [`HomeRepoCloner`]
//! so the picker never reaches into globals and UI tests can supply a
//! deterministic stand-in without touching the network or local disk.

use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::repo_clone::flow::{
    HomeGitHubRepoRow, HomeRepoCloneAvailability, home_github_section_rows, home_github_status_line,
};
use horizon_core::sync::{
    RepoCloneJobEvent, RepoCloneJobHandle, RepoCloneProbe, RepoCloneProbeError, RepoCloneProbeHandle,
    RepoCloneRefusalReason, RepoCloneRequest, RepoCloneWake, RepoSearchError, RepoSearchHandle, RepoSearchListing,
    SyncDeviceRole, SyncSubscriber,
};

use super::github::{WorkspaceRow, WorkspaceSection};
use super::home::HOME_DEBOUNCE;

pub(super) const SECTION_GITHUB: &str = "GITHUB";
pub(super) const REPO_LOADING_RETRY_DELAY: Duration = Duration::from_millis(500);

/// Non-blocking handle to one remote GitHub repository search.
pub enum HomeRepoSearchHandle {
    Live(RepoSearchHandle),
    Channel(mpsc::Receiver<Result<RepoSearchListing, RepoSearchError>>),
}

impl HomeRepoSearchHandle {
    pub fn try_recv(&self) -> Option<Result<RepoSearchListing, RepoSearchError>> {
        match self {
            Self::Live(handle) => handle.try_recv(),
            Self::Channel(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(RepoSearchError::HomeOffline)),
            },
        }
    }

    pub fn ready(result: Result<RepoSearchListing, RepoSearchError>) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = tx.try_send(result);
        Self::Channel(rx)
    }
}

/// Non-blocking handle to one remote destination probe.
pub enum HomeRepoProbeHandle {
    Live(RepoCloneProbeHandle),
    Channel(mpsc::Receiver<Result<RepoCloneProbe, RepoCloneProbeError>>),
}

impl HomeRepoProbeHandle {
    pub fn try_recv(&self) -> Option<Result<RepoCloneProbe, RepoCloneProbeError>> {
        match self {
            Self::Live(handle) => handle.try_recv(),
            Self::Channel(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(RepoCloneProbeError::HomeOffline)),
            },
        }
    }

    pub fn ready(result: Result<RepoCloneProbe, RepoCloneProbeError>) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let _ = tx.try_send(result);
        Self::Channel(rx)
    }
}

#[cfg(test)]
pub struct MockRemoteCloneController {
    events: Arc<Mutex<std::collections::VecDeque<RepoCloneJobEvent>>>,
    needs_probe: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    terminal: Arc<AtomicBool>,
}

#[cfg(test)]
impl MockRemoteCloneController {
    pub fn push(&self, event: RepoCloneJobEvent) {
        if event.is_terminal() {
            self.terminal.store(true, Ordering::Release);
            self.needs_probe.store(false, Ordering::Release);
        }
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(event);
    }

    pub fn set_needs_probe(&self, value: bool) {
        self.needs_probe.store(value, Ordering::Release);
    }

    pub fn was_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[cfg(test)]
pub struct MockRemoteCloneHandle {
    destination: String,
    events: Arc<Mutex<std::collections::VecDeque<RepoCloneJobEvent>>>,
    needs_probe: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    terminal: Arc<AtomicBool>,
}

/// Non-blocking stream handle to one remote repository clone job.
pub enum HomeRepoCloneHandle {
    Live(RepoCloneJobHandle),
    Ready {
        destination: String,
        event: std::sync::Mutex<Option<RepoCloneJobEvent>>,
    },
    #[cfg(test)]
    Mock(MockRemoteCloneHandle),
}

impl HomeRepoCloneHandle {
    pub fn try_next(&self) -> Option<RepoCloneJobEvent> {
        match self {
            Self::Live(handle) => handle.try_next(),
            Self::Ready { event, .. } => event.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take(),
            #[cfg(test)]
            Self::Mock(mock) => mock
                .events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front(),
        }
    }

    pub fn needs_probe(&self) -> bool {
        match self {
            Self::Live(handle) => handle.needs_probe(),
            Self::Ready { .. } => false,
            #[cfg(test)]
            Self::Mock(mock) => mock.needs_probe.load(Ordering::Acquire),
        }
    }

    pub fn is_terminal(&self) -> bool {
        match self {
            Self::Live(handle) => handle.is_terminal(),
            Self::Ready { .. } => true,
            #[cfg(test)]
            Self::Mock(mock) => mock.terminal.load(Ordering::Acquire),
        }
    }

    pub fn destination(&self) -> &str {
        match self {
            Self::Live(handle) => handle.destination(),
            Self::Ready { destination, .. } => destination,
            #[cfg(test)]
            Self::Mock(mock) => &mock.destination,
        }
    }

    pub fn cancel(&self) {
        match self {
            Self::Live(handle) => handle.cancel(),
            Self::Ready { .. } => {}
            #[cfg(test)]
            Self::Mock(mock) => {
                if !mock.terminal.load(Ordering::Acquire) {
                    mock.cancelled.store(true, Ordering::Release);
                }
            }
        }
    }

    #[cfg(test)]
    pub fn mock_pair(destination: impl Into<String>) -> (Self, MockRemoteCloneController) {
        let events = Arc::new(Mutex::new(std::collections::VecDeque::new()));
        let needs_probe = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let terminal = Arc::new(AtomicBool::new(false));
        let ctrl = MockRemoteCloneController {
            events: Arc::clone(&events),
            needs_probe: Arc::clone(&needs_probe),
            cancelled: Arc::clone(&cancelled),
            terminal: Arc::clone(&terminal),
        };
        let handle = Self::Mock(MockRemoteCloneHandle {
            destination: destination.into(),
            events,
            needs_probe,
            cancelled,
            terminal,
        });
        (handle, ctrl)
    }

    pub fn ready(destination: impl Into<String>, event: RepoCloneJobEvent) -> Self {
        Self::Ready {
            destination: destination.into(),
            event: std::sync::Mutex::new(Some(event)),
        }
    }
}

/// Abstraction over `SyncSubscriber`'s `repo-clone-v1` methods so the home
/// picker never reaches into globals and tests can supply a stand-in.
pub trait HomeRepoCloner {
    fn availability(&self, node_id: &str) -> HomeRepoCloneAvailability;

    fn request_repo_search(&mut self, node_id: &str, query: &str, wake: Option<RepoCloneWake>) -> HomeRepoSearchHandle;

    fn request_repo_clone_probe(
        &mut self,
        node_id: &str,
        source: &str,
        destination: Option<&str>,
        wake: Option<RepoCloneWake>,
    ) -> HomeRepoProbeHandle;

    fn start_repo_clone(
        &mut self,
        node_id: &str,
        request: RepoCloneRequest,
        wake: Option<RepoCloneWake>,
    ) -> HomeRepoCloneHandle;
}

/// Live adapter that forwards `repo-clone-v1` requests to the active
/// [`SyncSubscriber`].
pub struct SubscriberRepoCloner<'a>(pub Option<&'a SyncSubscriber>);

impl HomeRepoCloner for SubscriberRepoCloner<'_> {
    fn availability(&self, node_id: &str) -> HomeRepoCloneAvailability {
        let Some(sub) = self.0 else {
            return HomeRepoCloneAvailability::Offline;
        };
        if !sub.is_online() {
            return HomeRepoCloneAvailability::Offline;
        }
        if sub.granted_role().unwrap_or_else(|| sub.role()) != SyncDeviceRole::Full {
            return HomeRepoCloneAvailability::RoleDenied;
        }
        if !sub.supports_repo_clone() {
            return HomeRepoCloneAvailability::OldHomeOrHub;
        }
        let node_known_offline = sub
            .board_summary()
            .is_some_and(|board| board.nodes.iter().any(|n| n.node_id == node_id && !n.online));
        if node_known_offline {
            return HomeRepoCloneAvailability::Offline;
        }
        HomeRepoCloneAvailability::Available
    }

    fn request_repo_search(&mut self, node_id: &str, query: &str, wake: Option<RepoCloneWake>) -> HomeRepoSearchHandle {
        if let Some(sub) = self.0 {
            HomeRepoSearchHandle::Live(sub.request_repo_search_with_wake(node_id, query, wake))
        } else {
            if let Some(wake) = wake {
                wake();
            }
            HomeRepoSearchHandle::ready(Err(RepoSearchError::HomeOffline))
        }
    }

    fn request_repo_clone_probe(
        &mut self,
        node_id: &str,
        source: &str,
        destination: Option<&str>,
        wake: Option<RepoCloneWake>,
    ) -> HomeRepoProbeHandle {
        if let Some(sub) = self.0 {
            HomeRepoProbeHandle::Live(sub.request_repo_clone_probe_with_wake(node_id, source, destination, wake))
        } else {
            if let Some(wake) = wake {
                wake();
            }
            HomeRepoProbeHandle::ready(Err(RepoCloneProbeError::HomeOffline))
        }
    }

    fn start_repo_clone(
        &mut self,
        node_id: &str,
        request: RepoCloneRequest,
        wake: Option<RepoCloneWake>,
    ) -> HomeRepoCloneHandle {
        if let Some(sub) = self.0 {
            HomeRepoCloneHandle::Live(sub.start_repo_clone_with_wake(node_id, request, wake))
        } else {
            if let Some(wake) = wake {
                wake();
            }
            HomeRepoCloneHandle::ready(
                request.destination,
                RepoCloneJobEvent::Refused {
                    refusal: RepoCloneRefusalReason::HomeOffline,
                    destination_state: None,
                },
            )
        }
    }
}

/// Per-picker state machine for the home picker's debounced GITHUB section
/// search.
pub(super) struct HomeRepoSearchState {
    node_id: String,
    availability: HomeRepoCloneAvailability,
    in_flight: Option<HomeRepoSearchHandle>,
    pending_query: Option<(String, Instant)>,
    retry_loading_at: Option<Instant>,
    last_sent_query: Option<String>,
    last_completed_query: Option<String>,
    rows: Vec<HomeGitHubRepoRow>,
    error: Option<RepoSearchError>,
    home_reported_too_old: bool,
    role_denied: bool,
}

impl HomeRepoSearchState {
    pub(super) fn new(node_id: String) -> Self {
        Self {
            node_id,
            availability: HomeRepoCloneAvailability::Offline,
            in_flight: None,
            pending_query: None,
            retry_loading_at: None,
            last_sent_query: None,
            last_completed_query: None,
            rows: Vec::new(),
            error: None,
            home_reported_too_old: false,
            role_denied: false,
        }
    }

    pub(super) fn effective_availability(&self) -> HomeRepoCloneAvailability {
        if self.role_denied {
            return HomeRepoCloneAvailability::RoleDenied;
        }
        if self.home_reported_too_old {
            return HomeRepoCloneAvailability::OldHomeOrHub;
        }
        self.availability
    }

    pub(super) fn is_current_for(&self, query: &str) -> bool {
        self.in_flight.is_none()
            && self.pending_query.is_none()
            && self.retry_loading_at.is_none()
            && self.last_completed_query.as_deref() == Some(query.trim())
    }

    /// Polls any in-flight search, processes debounce/retry timers, and sends
    /// searches when appropriate. Returns `true` when the displayed rows or
    /// status changed and the caller should rebuild picker sections.
    pub(super) fn update(
        &mut self,
        ctx: &Context,
        query: &str,
        is_path_query: bool,
        known_home: Option<&str>,
        now: Instant,
        cloner: &mut Option<&mut dyn HomeRepoCloner>,
    ) -> bool {
        let mut changed = false;

        let new_avail = cloner
            .as_deref()
            .map_or(HomeRepoCloneAvailability::Offline, |c| c.availability(&self.node_id));
        if new_avail != self.availability {
            self.availability = new_avail;
            if new_avail != HomeRepoCloneAvailability::Available {
                self.in_flight = None;
                self.pending_query = None;
                self.retry_loading_at = None;
                self.rows.clear();
                self.error = None;
                // The answer of an earlier search is gone: ask again when the home is back.
                self.last_sent_query = None;
                self.last_completed_query = None;
            }
            changed = true;
        }

        changed |= self.poll_in_flight(ctx, known_home, now);

        if self.effective_availability() != HomeRepoCloneAvailability::Available || is_path_query {
            self.pending_query = None;
            self.retry_loading_at = None;
            return changed;
        }

        if is_non_retryable_search_error(self.error) {
            return changed;
        }

        let trimmed = query.trim().to_owned();

        // Schedule initial search immediately on first frame.
        if self.last_sent_query.is_none()
            && self.pending_query.is_none()
            && self.in_flight.is_none()
            && self.retry_loading_at.is_none()
        {
            self.pending_query = Some((trimmed.clone(), now));
        }

        // Fire debounced search when ready.
        if let Some((_, deadline)) = &self.pending_query {
            if now >= *deadline {
                if let Some(cloner) = cloner.as_deref_mut()
                    && let Some((q, _)) = self.pending_query.take()
                {
                    self.send_search(ctx, cloner, q);
                    changed |= self.poll_in_flight(ctx, known_home, now);
                }
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        // Fire Loading retry once its delay expires (no busy loop).
        if let Some(retry_at) = self.retry_loading_at {
            if now >= retry_at {
                self.retry_loading_at = None;
                if let Some(cloner) = cloner.as_deref_mut() {
                    self.send_search(ctx, cloner, trimmed);
                    changed |= self.poll_in_flight(ctx, known_home, now);
                }
            } else {
                ctx.request_repaint_after(retry_at.saturating_duration_since(now));
            }
        }

        changed
    }

    pub(super) fn on_query_changed(&mut self, ctx: &Context, query: &str, is_path_query: bool, now: Instant) {
        self.retry_loading_at = None;
        if is_path_query || self.effective_availability() != HomeRepoCloneAvailability::Available {
            self.pending_query = None;
            return;
        }
        if is_non_retryable_search_error(self.error) {
            return;
        }
        let trimmed = query.trim().to_owned();
        if self.last_sent_query.as_deref() != Some(trimmed.as_str()) || self.error.is_some() {
            self.pending_query = Some((trimmed, now + HOME_DEBOUNCE));
            ctx.request_repaint_after(HOME_DEBOUNCE);
        } else {
            self.pending_query = None;
        }
    }

    pub(super) fn reabbreviate_rows(&mut self, known_home: Option<&str>) {
        for row in &mut self.rows {
            row.local_display_path = row
                .local_path
                .as_deref()
                .map(|p| horizon_core::repo_clone::flow::abbreviate_remote_home(p, known_home));
        }
    }

    /// Builds the optional GITHUB section and returns its rows for flat-index
    /// tracking.
    pub(super) fn build_section(&self, is_path_query: bool) -> Option<(WorkspaceSection, Vec<HomeGitHubRepoRow>)> {
        if is_path_query || self.role_denied {
            return None;
        }
        let avail = self.effective_availability();
        if avail != HomeRepoCloneAvailability::Available {
            // Only show the HomeTooOld status line if search itself returned
            // HomeTooOld; when availability is OldHomeOrHub upfront, item 6
            // says no GITHUB section (and pasted URLs show the dim notice).
            return None;
        }
        let loading = self.in_flight.is_some() && self.rows.is_empty() && self.error.is_none();
        let status_line = home_github_status_line(self.error, loading);
        if self.rows.is_empty() && status_line.is_none() {
            return None;
        }
        let ui_rows: Vec<WorkspaceRow> = self.rows.iter().cloned().map(WorkspaceRow::HomeGitHub).collect();
        let section = WorkspaceSection {
            label: Some(SECTION_GITHUB),
            status_line,
            rows: ui_rows,
        };
        Some((section, self.rows.clone()))
    }

    fn send_search(&mut self, ctx: &Context, cloner: &mut dyn HomeRepoCloner, query: String) {
        let repaint_ctx = ctx.clone();
        let wake: RepoCloneWake = Arc::new(move || repaint_ctx.request_repaint());
        let handle = cloner.request_repo_search(&self.node_id, &query, Some(wake));
        self.last_sent_query = Some(query);
        self.in_flight = Some(handle);
    }

    fn poll_in_flight(&mut self, ctx: &Context, known_home: Option<&str>, now: Instant) -> bool {
        let Some(result) = self.in_flight.as_ref().and_then(HomeRepoSearchHandle::try_recv) else {
            return false;
        };
        self.in_flight = None;
        match result {
            Ok(listing) => {
                self.rows = home_github_section_rows(&listing.rows, known_home);
                self.error = None;
                self.retry_loading_at = None;
                self.last_completed_query.clone_from(&self.last_sent_query);
                true
            }
            Err(RepoSearchError::Superseded) => false,
            Err(RepoSearchError::Loading) => {
                self.error = Some(RepoSearchError::Loading);
                self.retry_loading_at = Some(now + REPO_LOADING_RETRY_DELAY);
                ctx.request_repaint_after(REPO_LOADING_RETRY_DELAY);
                true
            }
            Err(RepoSearchError::HomeTooOld) => {
                self.rows.clear();
                self.error = Some(RepoSearchError::HomeTooOld);
                self.home_reported_too_old = true;
                self.retry_loading_at = None;
                true
            }
            Err(RepoSearchError::RoleDenied) => {
                self.rows.clear();
                self.error = Some(RepoSearchError::RoleDenied);
                self.role_denied = true;
                self.retry_loading_at = None;
                true
            }
            Err(err) => {
                self.rows.clear();
                self.error = Some(err);
                self.retry_loading_at = None;
                true
            }
        }
    }
}

const fn is_non_retryable_search_error(err: Option<RepoSearchError>) -> bool {
    matches!(
        err,
        Some(
            RepoSearchError::GhMissing
                | RepoSearchError::GhSignedOut
                | RepoSearchError::HomeTooOld
                | RepoSearchError::RoleDenied
        )
    )
}
