//! Away-side `repo-clone-v1` request dispatch and reply/event handling on `SyncSubscriber`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    DeviceRole, EnvelopePayload, MAX_LABEL_CHARS, MAX_REPO_SEARCH_QUERY_BYTES, RepoCloneEvent, RepoCloneProbeReply,
    RepoSearchReply, has_repo_clone_capability, sanitize_label, validate_folder_abs_path, validate_repo_source_input,
    validate_sync_id,
};

use super::{SubRun, SubscriberMem, SyncSubscriber, send_payload};
use crate::sync::repo_clone_client::{
    DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT, DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT, RepoCloneJobEvent, RepoCloneJobHandle,
    RepoCloneProbeError, RepoCloneProbeHandle, RepoCloneRefusalReason, RepoCloneRequest, RepoCloneWake,
    RepoSearchError, RepoSearchHandle, SubscriberRepoCloneState, fire_wakes,
};

#[derive(Default)]
pub(super) struct RepoCloneSubState {
    hub_supported: bool,
    state: SubscriberRepoCloneState,
}

impl RepoCloneSubState {
    pub(super) fn connected(&mut self, capabilities: &[String]) -> Vec<RepoCloneWake> {
        let wakes = self.state.on_connected();
        self.hub_supported = has_repo_clone_capability(capabilities);
        wakes
    }

    pub(super) fn disconnected(&mut self) -> Vec<RepoCloneWake> {
        self.hub_supported = false;
        self.state.on_disconnected()
    }

    pub(super) fn hub_supported(&self) -> bool {
        self.hub_supported
    }

    pub(super) fn has_pending_outbound(&self) -> bool {
        self.hub_supported && self.state.has_pending_outbound()
    }

    pub(super) fn next_timeout_wait(&self, now: Instant) -> Option<Duration> {
        self.state.next_timeout_wait(now)
    }

    pub(super) fn take_outbound(&mut self, now: Instant) -> (Option<EnvelopePayload>, Vec<RepoCloneWake>) {
        if !self.hub_supported {
            return (None, self.state.sweep_timeouts(now));
        }
        self.state.take_outbound(now)
    }
}

enum PrecheckFailure {
    HomeOffline,
    HomeTooOld,
    RoleDenied,
}

fn check_ready(st: &SubscriberMem, default_role: DeviceRole, node_id: &str) -> Result<(), PrecheckFailure> {
    if !st.core.0 {
        return Err(PrecheckFailure::HomeOffline);
    }
    if !st.repo_clone.hub_supported() {
        return Err(PrecheckFailure::HomeTooOld);
    }
    if st.granted_role.unwrap_or(default_role) != DeviceRole::Full {
        return Err(PrecheckFailure::RoleDenied);
    }
    let node_known_offline = st
        .core
        .3
        .as_ref()
        .is_some_and(|board| board.nodes.iter().any(|node| node.node_id == node_id && !node.online));
    if node_known_offline {
        return Err(PrecheckFailure::HomeOffline);
    }
    Ok(())
}

impl SyncSubscriber {
    /// Whether the connected hub declared `repo-clone-v1` in `Welcome`.
    #[must_use]
    pub fn supports_repo_clone(&self) -> bool {
        let st = self.0.lock();
        st.core.0 && st.repo_clone.hub_supported()
    }

    /// Search GitHub repositories listed by `gh` on `node_id` without blocking the UI thread.
    ///
    /// A newer search for the same `node_id` supersedes any older open search.
    #[must_use]
    pub fn request_repo_search(&self, node_id: &str, query: &str) -> RepoSearchHandle {
        self.request_repo_search_with_wake(node_id, query, None)
    }

    /// Search GitHub repositories on `node_id` with an optional repaint wake callback.
    #[must_use]
    pub fn request_repo_search_with_wake(
        &self,
        node_id: &str,
        query: &str,
        wake: Option<RepoCloneWake>,
    ) -> RepoSearchHandle {
        if validate_sync_id(node_id, "repo_search_request.node_id").is_err()
            || query.len() > MAX_REPO_SEARCH_QUERY_BYTES
            || query.chars().any(char::is_control)
        {
            fire_wakes(wake);
            return RepoSearchHandle::ready(Err(RepoSearchError::Invalid));
        }

        let mut st = self.0.lock();
        if let Err(err) = check_ready(&st, self.0.0.1, node_id) {
            drop(st);
            fire_wakes(wake);
            let mapped = match err {
                PrecheckFailure::HomeOffline => RepoSearchError::HomeOffline,
                PrecheckFailure::HomeTooOld => RepoSearchError::HomeTooOld,
                PrecheckFailure::RoleDenied => RepoSearchError::RoleDenied,
            };
            return RepoSearchHandle::ready(Err(mapped));
        }

        let (handle, wakes) =
            st.repo_clone
                .state
                .start_search(node_id, query, Instant::now(), DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT, wake);
        self.0.wake(st);
        fire_wakes(wakes);
        handle
    }

    /// Validate a clone source and inspect or suggest a destination on `node_id`.
    ///
    /// A newer probe for the same `node_id` supersedes any older open probe.
    #[must_use]
    pub fn request_repo_clone_probe(
        &self,
        node_id: &str,
        source: &str,
        destination: Option<&str>,
    ) -> RepoCloneProbeHandle {
        self.request_repo_clone_probe_with_wake(node_id, source, destination, None)
    }

    /// Validate a clone source and inspect or suggest a destination on `node_id`,
    /// invoking `wake` when the reply resolves.
    #[must_use]
    pub fn request_repo_clone_probe_with_wake(
        &self,
        node_id: &str,
        source: &str,
        destination: Option<&str>,
        wake: Option<RepoCloneWake>,
    ) -> RepoCloneProbeHandle {
        let dest_valid = destination
            .filter(|d| !d.is_empty())
            .is_none_or(|d| validate_folder_abs_path(d, "repo_clone_probe_request.destination").is_ok());
        if validate_sync_id(node_id, "repo_clone_probe_request.node_id").is_err()
            || validate_repo_source_input(source, "repo_clone_probe_request.source").is_err()
            || !dest_valid
        {
            fire_wakes(wake);
            return RepoCloneProbeHandle::ready(Err(RepoCloneProbeError::Invalid));
        }

        let mut st = self.0.lock();
        if let Err(err) = check_ready(&st, self.0.0.1, node_id) {
            drop(st);
            fire_wakes(wake);
            let mapped = match err {
                PrecheckFailure::HomeOffline => RepoCloneProbeError::HomeOffline,
                PrecheckFailure::HomeTooOld => RepoCloneProbeError::HomeTooOld,
                PrecheckFailure::RoleDenied => RepoCloneProbeError::RoleDenied,
            };
            return RepoCloneProbeHandle::ready(Err(mapped));
        }

        let (handle, wakes) = st.repo_clone.state.start_probe(
            node_id,
            source,
            destination,
            Instant::now(),
            DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT,
            wake,
        );
        self.0.wake(st);
        fire_wakes(wakes);
        handle
    }

    /// Start cloning a repository on `node_id` without blocking the UI thread.
    #[must_use]
    pub fn start_repo_clone(&self, node_id: &str, request: RepoCloneRequest) -> RepoCloneJobHandle {
        self.start_repo_clone_with_wake(node_id, request, None)
    }

    /// Start cloning a repository on `node_id` with an optional repaint wake callback.
    #[must_use]
    pub fn start_repo_clone_with_wake(
        &self,
        node_id: &str,
        mut request: RepoCloneRequest,
        wake: Option<RepoCloneWake>,
    ) -> RepoCloneJobHandle {
        request.workspace_name = sanitize_label(&request.workspace_name, MAX_LABEL_CHARS);
        if validate_sync_id(node_id, "repo_clone_start.node_id").is_err()
            || validate_repo_source_input(&request.source, "repo_clone_start.source").is_err()
            || validate_folder_abs_path(&request.destination, "repo_clone_start.destination").is_err()
            || request.workspace_name.is_empty()
        {
            fire_wakes(wake);
            return RepoCloneJobHandle::ready(
                node_id,
                &request.destination,
                RepoCloneJobEvent::Refused {
                    refusal: RepoCloneRefusalReason::Invalid,
                    destination_state: None,
                },
            );
        }

        let mut st = self.0.lock();
        if let Err(err) = check_ready(&st, self.0.0.1, node_id) {
            drop(st);
            fire_wakes(wake);
            let refusal = match err {
                PrecheckFailure::HomeOffline => RepoCloneRefusalReason::HomeOffline,
                PrecheckFailure::HomeTooOld => RepoCloneRefusalReason::HomeTooOld,
                PrecheckFailure::RoleDenied => RepoCloneRefusalReason::RoleDenied,
            };
            return RepoCloneJobHandle::ready(
                node_id,
                &request.destination,
                RepoCloneJobEvent::Refused {
                    refusal,
                    destination_state: None,
                },
            );
        }

        let (mut handle, wakes) = st.repo_clone.state.start_clone(node_id, request, wake);
        if handle.request_id() > 0 {
            let weak_sub = Arc::downgrade(&self.0);
            let cancel_node = node_id.to_string();
            let cancel_req_id = handle.request_id();
            handle.set_cancel_fn(Arc::new(move || {
                if let Some(shared) = weak_sub.upgrade() {
                    let mut guard = shared.lock();
                    let cancel_wake = guard.repo_clone.state.cancel_clone(&cancel_node, cancel_req_id);
                    shared.wake(guard);
                    fire_wakes(cancel_wake);
                }
            }));
        }
        self.0.wake(st);
        fire_wakes(wakes);
        handle
    }
}

pub(super) fn flush_repo_clone_outbound(ctx: &mut SubRun<'_>) -> (bool, bool) {
    let mut sent_any = false;
    for _ in 0..4 {
        let (payload, wakes) = ctx.2.lock().repo_clone.take_outbound(Instant::now());
        fire_wakes(wakes);
        let Some(payload) = payload else {
            break;
        };
        if send_payload(ctx.0, payload).is_err() {
            return (false, true);
        }
        sent_any = true;
    }
    (true, sent_any)
}

pub(super) fn apply_search_reply(ctx: &mut SubRun<'_>, reply: &RepoSearchReply) -> bool {
    let wake = ctx.2.lock().repo_clone.state.on_search_reply(reply, Instant::now());
    fire_wakes(wake);
    true
}

pub(super) fn apply_probe_reply(ctx: &mut SubRun<'_>, reply: &RepoCloneProbeReply) -> bool {
    let wake = ctx.2.lock().repo_clone.state.on_probe_reply(reply, Instant::now());
    fire_wakes(wake);
    true
}

pub(super) fn apply_clone_event(ctx: &mut SubRun<'_>, event: &RepoCloneEvent) -> bool {
    let wake = ctx.2.lock().repo_clone.state.on_clone_event(event);
    fire_wakes(wake);
    true
}
