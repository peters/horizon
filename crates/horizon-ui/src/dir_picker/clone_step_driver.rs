//! Local and remote execution drivers for [`super::clone_step::CloneStepController`].
//!
//! Keeps all worker-thread / `SyncSubscriber` handle polling in one place so
//! `clone_step.rs` renders a single shared UI for both local and home clones.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::dir_search;
#[cfg(test)]
use horizon_core::repo_clone::CloneJobOptions;
use horizon_core::repo_clone::flow::{
    CloneEffect, CloneStepEvent, DestinationCheckState, HOME_CLONE_STILL_RUNNING_NOTICE, abbreviate_remote_home,
    can_retry_clone_error, map_remote_clone_error, map_remote_destination_state, map_remote_probe_error,
    map_remote_progress, remote_destination_state_reason, remote_refusal_can_retry, remote_refusal_message,
    remote_workspace_name, resolve_destination_input,
};
use horizon_core::repo_clone::{
    CloneError, CloneEvent, CloneJob, CloneSource, DestinationError, DestinationState, check_destination,
};
use horizon_core::sync::{RepoCloneJobEvent, RepoCloneRequest, RepoCloneWake, SyncRepoCloneDestinationState};

use super::home_clone::{HomeRepoCloneHandle, HomeRepoCloner, HomeRepoProbeHandle};

pub(super) const DEST_CHECK_DEBOUNCE: Duration = Duration::from_millis(120);
/// Time between probes after a reconnect while the clone still runs at the home.
pub(super) const RECONNECT_PROBE_AGAIN: Duration = Duration::from_secs(3);

type DestinationCheckResult = (PathBuf, Result<DestinationState, DestinationError>);

/// Result of a post-reconnect destination probe for a detached remote clone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReconnectProbeOutcome {
    /// Destination holds the cloned repository: the clone finished at the home.
    CloneFinishedExisting(PathBuf),
    /// Destination is in another state (or probe failed); show the state text.
    OtherState(String),
}

/// Events produced by polling either driver on one UI frame.
pub(super) enum DriverPollUpdate {
    StepEvent(CloneStepEvent),
    FillDestinationInput(String),
    RemoteCloneDone { workspace_id: Option<String> },
}

pub(super) struct LocalCloneDriver {
    /// Folder of the suggested destination. A typed name without `/` or `~` is a folder in it.
    base_folder: Option<PathBuf>,
    pending_check: Option<(PathBuf, Instant)>,
    check_rx: Option<mpsc::Receiver<DestinationCheckResult>>,
    clone_job: Option<CloneJob>,
    repaint_ctx: Option<Context>,
    #[cfg(test)]
    suppress_effects_for_test: bool,
    #[cfg(test)]
    git_program_for_test: Option<PathBuf>,
}

pub(super) struct RemoteCloneDriver {
    node_id: String,
    known_home: Option<String>,
    /// Folder of the destination that the home suggested. A typed name without `/` or `~` is a
    /// folder in it, or in the home folder until the suggestion arrives.
    base_folder: Option<PathBuf>,
    pending_probe: Option<(Option<String>, Instant)>,
    probe_handle: Option<HomeRepoProbeHandle>,
    probe_target: Option<PathBuf>,
    probe_fills_destination: bool,
    suggestion_requested: bool,
    empty_destination_edit: bool,
    pending_start: Option<(CloneSource, PathBuf)>,
    clone_handle: Option<HomeRepoCloneHandle>,
    cancelling: bool,
    connection_lost: bool,
    reconnect_probe_started: bool,
    reconnect_probe_handle: Option<HomeRepoProbeHandle>,
    reconnect_outcome: Option<ReconnectProbeOutcome>,
    /// When to probe again, because the clone still runs at the home.
    reconnect_probe_again_at: Option<Instant>,
}

pub(super) enum CloneDriver {
    Local(LocalCloneDriver),
    Remote(Box<RemoteCloneDriver>),
}

impl CloneDriver {
    pub(super) fn new_local(
        repaint_ctx: Option<Context>,
        #[cfg(test)] suppress_effects_for_test: bool,
        #[cfg(test)] git_program_for_test: Option<PathBuf>,
    ) -> Self {
        Self::Local(LocalCloneDriver {
            base_folder: None,
            pending_check: None,
            check_rx: None,
            clone_job: None,
            repaint_ctx,
            #[cfg(test)]
            suppress_effects_for_test,
            #[cfg(test)]
            git_program_for_test,
        })
    }

    pub(super) fn new_remote(node_id: String, known_home: Option<String>) -> Self {
        Self::Remote(Box::new(RemoteCloneDriver {
            node_id,
            known_home,
            base_folder: None,
            pending_probe: None,
            probe_handle: None,
            probe_target: None,
            probe_fills_destination: true,
            suggestion_requested: false,
            empty_destination_edit: false,
            pending_start: None,
            clone_handle: None,
            cancelling: false,
            connection_lost: false,
            reconnect_probe_started: false,
            reconnect_probe_handle: None,
            reconnect_outcome: None,
            reconnect_probe_again_at: None,
        }))
    }

    pub(super) const fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    pub(super) fn set_repaint_ctx_if_none(&mut self, ctx: &Context) {
        if let Self::Local(local) = self
            && local.repaint_ctx.is_none()
        {
            local.repaint_ctx = Some(ctx.clone());
        }
    }

    pub(super) fn abbreviate_path(&self, path: &Path) -> String {
        match self {
            Self::Local(_) => dir_search::abbreviate_home(path),
            Self::Remote(remote) => abbreviate_remote_home(&path.to_string_lossy(), remote.known_home.as_deref()),
        }
    }

    /// Remembers the folder of a suggested destination for [`Self::parse_destination_input`].
    pub(super) fn set_base_folder_from_destination(&mut self, destination: &Path) {
        let folder = destination
            .parent()
            .filter(|parent| parent.is_absolute())
            .map(Path::to_path_buf);
        match self {
            Self::Local(local) => local.base_folder = folder,
            Self::Remote(remote) => remote.base_folder = folder,
        }
    }

    pub(super) fn parse_destination_input(&self, raw: &str) -> PathBuf {
        match self {
            Self::Local(local) => {
                let home = dir_search::expand_tilde("~");
                let base = local.base_folder.as_deref().unwrap_or(&home);
                resolve_destination_input(raw, base, Some(&home))
            }
            Self::Remote(remote) => {
                let home = remote
                    .known_home
                    .as_deref()
                    .map(|home| home.trim_end_matches('/'))
                    .filter(|home| home.starts_with('/'))
                    .map(Path::new);
                let base = remote.base_folder.as_deref().or(home).unwrap_or_else(|| Path::new(""));
                resolve_destination_input(raw, base, home)
            }
        }
    }

    pub(super) fn cancelling(&self) -> bool {
        match self {
            Self::Local(_) => false,
            Self::Remote(remote) => remote.cancelling,
        }
    }

    pub(super) fn connection_lost(&self) -> bool {
        match self {
            Self::Local(_) => false,
            Self::Remote(remote) => remote.connection_lost,
        }
    }

    pub(super) fn reconnect_outcome(&self) -> Option<&ReconnectProbeOutcome> {
        match self {
            Self::Local(_) => None,
            Self::Remote(remote) => remote.reconnect_outcome.as_ref(),
        }
    }

    pub(super) fn request_remote_cancel(&mut self) {
        if let Self::Remote(remote) = self {
            remote.cancelling = true;
            if let Some(handle) = &remote.clone_handle {
                handle.cancel();
            }
        }
    }

    pub(super) fn clear_remote_clone_for_back(&mut self) {
        if let Self::Remote(remote) = self {
            remote.clone_handle = None;
            remote.cancelling = false;
            remote.connection_lost = false;
            remote.reconnect_probe_started = false;
            remote.reconnect_probe_handle = None;
            remote.reconnect_outcome = None;
            remote.reconnect_probe_again_at = None;
        }
    }

    /// Cancels a local clone job only. Never cancels a remote clone.
    pub(super) fn cancel_local_only(&mut self) {
        if let Self::Local(local) = self {
            if let Some(job) = local.clone_job.take() {
                job.cancel();
            }
            local.pending_check = None;
            local.check_rx = None;
        }
    }

    /// Cancels a local clone job and waits at most `timeout` for cleanup.
    /// Remote clones continue on the home, so this returns `true` immediately.
    pub(super) fn cancel_local_and_wait(&mut self, timeout: Duration) -> bool {
        match self {
            Self::Local(local) => {
                local.pending_check = None;
                local.check_rx = None;
                local
                    .clone_job
                    .take()
                    .is_none_or(|mut job| job.cancel_and_wait_for(timeout))
            }
            Self::Remote(_) => true,
        }
    }

    pub(super) fn run_effect(&mut self, effect: CloneEffect, debounce_check: bool, now: Instant) {
        match self {
            Self::Local(local) => local.run_effect(effect, debounce_check, now),
            Self::Remote(remote) => remote.run_effect(effect, debounce_check, now),
        }
    }

    pub(super) fn poll(
        &mut self,
        ctx: &Context,
        source: &CloneSource,
        destination_edited: bool,
        cloner: &mut Option<&mut dyn HomeRepoCloner>,
        now: Instant,
    ) -> Vec<DriverPollUpdate> {
        match self {
            Self::Local(local) => local.poll(ctx, now),
            Self::Remote(remote) => remote.poll(ctx, source, destination_edited, cloner, now),
        }
    }
}

impl LocalCloneDriver {
    fn run_effect(&mut self, effect: CloneEffect, debounce_check: bool, now: Instant) {
        #[cfg(test)]
        if self.suppress_effects_for_test {
            if matches!(effect, CloneEffect::CancelClone) {
                if let Some(job) = self.clone_job.take() {
                    job.cancel();
                }
                self.pending_check = None;
                self.check_rx = None;
            }
            return;
        }

        match effect {
            CloneEffect::CheckDestination(path) => {
                if debounce_check {
                    self.pending_check = Some((path, now));
                } else {
                    self.pending_check = None;
                    self.start_destination_check(path);
                }
            }
            CloneEffect::StartClone { source, destination } => {
                self.pending_check = None;
                self.check_rx = None;
                #[cfg(test)]
                let job = if let Some(git_program) = &self.git_program_for_test {
                    CloneJob::start_with_options(
                        source,
                        destination,
                        CloneJobOptions {
                            git_program: Some(git_program.clone()),
                            ..CloneJobOptions::default()
                        },
                    )
                } else {
                    CloneJob::start(source, destination)
                };
                #[cfg(not(test))]
                let job = CloneJob::start(source, destination);
                self.clone_job = Some(job);
            }
            CloneEffect::CancelClone => {
                if let Some(job) = self.clone_job.take() {
                    job.cancel();
                }
                self.pending_check = None;
                self.check_rx = None;
            }
            CloneEffect::OpenWorkspace(_) => {}
        }
    }

    fn start_destination_check(&mut self, path: PathBuf) {
        let repaint = self.repaint_ctx.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = check_destination(&path);
            let _ = tx.send((path, result));
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        });
        self.check_rx = Some(rx);
    }

    fn poll(&mut self, ctx: &Context, now: Instant) -> Vec<DriverPollUpdate> {
        let mut updates = Vec::new();

        if let Some((path, scheduled_at)) = &self.pending_check {
            let elapsed = now.saturating_duration_since(*scheduled_at);
            if elapsed >= DEST_CHECK_DEBOUNCE {
                let path = path.clone();
                self.pending_check = None;
                self.start_destination_check(path);
            } else {
                ctx.request_repaint_after(DEST_CHECK_DEBOUNCE.saturating_sub(elapsed));
            }
        }

        if let Some(rx) = &self.check_rx {
            match rx.try_recv() {
                Ok((path, result)) => {
                    self.check_rx = None;
                    updates.push(DriverPollUpdate::StepEvent(CloneStepEvent::DestinationChecked {
                        path,
                        result,
                    }));
                    ctx.request_repaint();
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.check_rx = None;
                }
            }
        }

        let mut received_clone_event = false;
        while let Some(job) = &self.clone_job {
            match job.try_recv() {
                Ok(event) => {
                    received_clone_event = true;
                    updates.push(DriverPollUpdate::StepEvent(CloneStepEvent::Clone(event)));
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.clone_job = None;
                    break;
                }
            }
        }
        if received_clone_event {
            ctx.request_repaint();
        }

        updates
    }
}

impl RemoteCloneDriver {
    fn run_effect(&mut self, effect: CloneEffect, debounce_check: bool, now: Instant) {
        match effect {
            CloneEffect::CheckDestination(path) => {
                let dest = (!path.as_os_str().is_empty()).then(|| path.to_string_lossy().into_owned());
                // Only the first probe asks the home for a suggestion. An
                // empty field after that is an edit: it names no folder.
                if dest.is_none() && self.suggestion_requested {
                    self.pending_probe = None;
                    self.probe_handle = None;
                    self.empty_destination_edit = true;
                    return;
                }
                self.suggestion_requested = true;
                self.empty_destination_edit = false;
                let deadline = if debounce_check { now + DEST_CHECK_DEBOUNCE } else { now };
                self.pending_probe = Some((dest, deadline));
            }
            CloneEffect::StartClone { source, destination } => {
                self.pending_probe = None;
                self.probe_handle = None;
                self.cancelling = false;
                self.connection_lost = false;
                self.reconnect_probe_started = false;
                self.reconnect_probe_handle = None;
                self.reconnect_outcome = None;
                self.reconnect_probe_again_at = None;
                self.pending_start = Some((source, destination));
            }
            CloneEffect::CancelClone => {
                self.request_cancel();
            }
            CloneEffect::OpenWorkspace(_) => {}
        }
    }

    fn request_cancel(&mut self) {
        self.cancelling = true;
        if let Some(handle) = &self.clone_handle {
            handle.cancel();
        }
    }

    fn poll(
        &mut self,
        ctx: &Context,
        source: &CloneSource,
        destination_edited: bool,
        cloner: &mut Option<&mut dyn HomeRepoCloner>,
        now: Instant,
    ) -> Vec<DriverPollUpdate> {
        let mut updates = Vec::new();
        self.poll_probe(ctx, source, destination_edited, cloner, now, &mut updates);
        self.poll_clone_job(ctx, cloner, &mut updates);
        self.poll_reconnect_probe(ctx, source, cloner, now);
        updates
    }

    fn poll_probe(
        &mut self,
        ctx: &Context,
        source: &CloneSource,
        destination_edited: bool,
        cloner: &mut Option<&mut dyn HomeRepoCloner>,
        now: Instant,
        updates: &mut Vec<DriverPollUpdate>,
    ) {
        if std::mem::take(&mut self.empty_destination_edit) {
            updates.push(DriverPollUpdate::StepEvent(CloneStepEvent::RemoteDestinationProbed {
                destination: PathBuf::new(),
                state: DestinationCheckState::Invalid(DestinationError::InvalidName),
                fill_destination: false,
            }));
            ctx.request_repaint();
        }
        if let Some((_, deadline)) = &self.pending_probe {
            if now >= *deadline {
                if let Some(cloner) = cloner.as_deref_mut()
                    && let Some((dest, _)) = self.pending_probe.take()
                {
                    let repaint = ctx.clone();
                    let wake: RepoCloneWake = Arc::new(move || repaint.request_repaint());
                    self.probe_fills_destination = dest.is_none();
                    self.probe_target = dest.as_deref().map(PathBuf::from);
                    self.probe_handle = Some(cloner.request_repo_clone_probe(
                        &self.node_id,
                        source.url.as_str(),
                        dest.as_deref(),
                        Some(wake),
                    ));
                }
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        if let Some(result) = self.probe_handle.as_ref().and_then(HomeRepoProbeHandle::try_recv) {
            self.probe_handle = None;
            match result {
                Ok(probe) => {
                    let fill = self.probe_fills_destination && !destination_edited;
                    // The reply of an edit belongs to the folder that the person
                    // typed, whatever spelling the home returns for it.
                    let dest_path = match (&self.probe_target, fill) {
                        (Some(target), false) => target.clone(),
                        _ => PathBuf::from(&probe.destination),
                    };
                    if fill {
                        self.base_folder = Path::new(&probe.destination)
                            .parent()
                            .filter(|parent| parent.is_absolute())
                            .map(Path::to_path_buf);
                        let display = abbreviate_remote_home(&probe.destination, self.known_home.as_deref());
                        updates.push(DriverPollUpdate::FillDestinationInput(display));
                    }
                    let state = map_remote_destination_state(source, probe.destination_state);
                    updates.push(DriverPollUpdate::StepEvent(CloneStepEvent::RemoteDestinationProbed {
                        destination: dest_path,
                        state,
                        fill_destination: fill,
                    }));
                    ctx.request_repaint();
                }
                Err(err) => {
                    if let Some(msg) = map_remote_probe_error(err) {
                        let target = self.probe_target.clone().unwrap_or_default();
                        updates.push(DriverPollUpdate::StepEvent(CloneStepEvent::RemoteDestinationProbed {
                            destination: target,
                            state: DestinationCheckState::Error(msg),
                            fill_destination: self.probe_fills_destination && !destination_edited,
                        }));
                        ctx.request_repaint();
                    }
                }
            }
        }
    }

    fn poll_clone_job(
        &mut self,
        ctx: &Context,
        cloner: &mut Option<&mut dyn HomeRepoCloner>,
        updates: &mut Vec<DriverPollUpdate>,
    ) {
        if let Some((start_source, destination)) = self.pending_start.take()
            && let Some(cloner) = cloner.as_deref_mut()
        {
            let dest_str = destination.to_string_lossy().into_owned();
            let workspace_name = remote_workspace_name(&dest_str, &start_source);
            let repaint = ctx.clone();
            let wake: RepoCloneWake = Arc::new(move || repaint.request_repaint());
            let request = RepoCloneRequest {
                source: start_source.url.as_str().to_owned(),
                destination: dest_str,
                workspace_name,
                color_idx: 0,
            };
            self.clone_handle = Some(cloner.start_repo_clone(&self.node_id, request, Some(wake)));
        }

        let mut received_event = false;
        while let Some(event) = self.clone_handle.as_ref().and_then(HomeRepoCloneHandle::try_next) {
            received_event = true;
            if let Some(update) = self.handle_clone_job_event(event) {
                let stop = matches!(
                    update,
                    DriverPollUpdate::RemoteCloneDone { .. }
                        | DriverPollUpdate::StepEvent(
                            CloneStepEvent::RemoteFailed { .. } | CloneStepEvent::Clone(CloneEvent::Failed(_))
                        )
                );
                updates.push(update);
                if stop {
                    break;
                }
            }
        }
        if received_event {
            ctx.request_repaint();
        }
    }

    fn handle_clone_job_event(&mut self, event: RepoCloneJobEvent) -> Option<DriverPollUpdate> {
        match event {
            RepoCloneJobEvent::Started { .. } => None,
            RepoCloneJobEvent::Progress {
                phase,
                percent,
                stalled,
            } => {
                if stalled {
                    if let Some(progress) = map_remote_progress(phase, percent) {
                        // Prefer stalled notice while keeping phase/percent updated on prior tick.
                        let _ = progress;
                    }
                    return Some(DriverPollUpdate::StepEvent(CloneStepEvent::Clone(CloneEvent::Stalled)));
                }
                map_remote_progress(phase, percent)
                    .map(|progress| DriverPollUpdate::StepEvent(CloneStepEvent::Clone(CloneEvent::Progress(progress))))
            }
            RepoCloneJobEvent::ConnectionLost => {
                self.connection_lost = true;
                None
            }
            RepoCloneJobEvent::Done { workspace_id, .. } => {
                self.clone_handle = None;
                self.cancelling = false;
                self.connection_lost = false;
                Some(DriverPollUpdate::RemoteCloneDone { workspace_id })
            }
            RepoCloneJobEvent::Cancelled => {
                self.clone_handle = None;
                self.cancelling = false;
                self.connection_lost = false;
                Some(DriverPollUpdate::StepEvent(CloneStepEvent::Clone(CloneEvent::Failed(
                    CloneError::Cancelled,
                ))))
            }
            RepoCloneJobEvent::Failed { error, detail } => {
                self.clone_handle = None;
                self.cancelling = false;
                self.connection_lost = false;
                let mapped = map_remote_clone_error(error, detail.as_deref());
                let can_retry = can_retry_clone_error(&mapped);
                Some(DriverPollUpdate::StepEvent(CloneStepEvent::RemoteFailed {
                    error: mapped,
                    can_retry,
                }))
            }
            RepoCloneJobEvent::Refused {
                refusal,
                destination_state,
            } => {
                self.clone_handle = None;
                self.cancelling = false;
                self.connection_lost = false;
                let msg = remote_refusal_message(refusal, destination_state);
                let can_retry = remote_refusal_can_retry(refusal);
                Some(DriverPollUpdate::StepEvent(CloneStepEvent::RemoteFailed {
                    error: CloneError::Other(msg),
                    can_retry,
                }))
            }
        }
    }

    fn poll_reconnect_probe(
        &mut self,
        ctx: &Context,
        source: &CloneSource,
        cloner: &mut Option<&mut dyn HomeRepoCloner>,
        now: Instant,
    ) {
        if let Some(at) = self.reconnect_probe_again_at {
            if now >= at {
                self.reconnect_probe_again_at = None;
                self.reconnect_probe_started = false;
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(now));
            }
        }
        let first_or_again = match &self.reconnect_outcome {
            None => true,
            Some(ReconnectProbeOutcome::OtherState(text)) => text == HOME_CLONE_STILL_RUNNING_NOTICE,
            Some(ReconnectProbeOutcome::CloneFinishedExisting(_)) => false,
        };
        if !self.reconnect_probe_started
            && self.reconnect_probe_again_at.is_none()
            && first_or_again
            && let Some(handle) = &self.clone_handle
            && handle.needs_probe()
            && !handle.is_terminal()
            && let Some(cloner) = cloner.as_deref_mut()
        {
            let dest = handle.destination().to_owned();
            let repaint = ctx.clone();
            let wake: RepoCloneWake = Arc::new(move || repaint.request_repaint());
            self.reconnect_probe_started = true;
            self.reconnect_probe_handle =
                Some(cloner.request_repo_clone_probe(&self.node_id, source.url.as_str(), Some(&dest), Some(wake)));
        }

        if let Some(result) = self
            .reconnect_probe_handle
            .as_ref()
            .and_then(HomeRepoProbeHandle::try_recv)
        {
            self.reconnect_probe_handle = None;
            match result {
                Ok(probe) => {
                    if probe.destination_state == SyncRepoCloneDestinationState::ExistingSameRepo {
                        self.reconnect_outcome = Some(ReconnectProbeOutcome::CloneFinishedExisting(PathBuf::from(
                            probe.destination,
                        )));
                    } else if probe.destination_state == SyncRepoCloneDestinationState::Occupied {
                        // The home reports the folder of a running clone as occupied: ask again later.
                        self.reconnect_outcome = Some(ReconnectProbeOutcome::OtherState(
                            HOME_CLONE_STILL_RUNNING_NOTICE.to_owned(),
                        ));
                        self.reconnect_probe_again_at = Some(now + RECONNECT_PROBE_AGAIN);
                    } else {
                        let text = remote_destination_state_reason(probe.destination_state)
                            .unwrap_or_else(|| "Folder is free. The clone did not finish.".to_owned());
                        self.reconnect_outcome = Some(ReconnectProbeOutcome::OtherState(text));
                    }
                    ctx.request_repaint();
                }
                Err(err) => {
                    if let Some(msg) = map_remote_probe_error(err) {
                        self.reconnect_outcome = Some(ReconnectProbeOutcome::OtherState(msg));
                        ctx.request_repaint();
                    }
                }
            }
        }
    }
}
