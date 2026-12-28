mod outbound;
mod pull_requests;
mod story_films;

use std::collections::{HashMap, VecDeque};
use std::ops::ControlFlow;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_REPO_CLONE_V1, DeviceRole, EnvelopePayload, RepoCloneCancel, RepoCloneDestinationState, RepoCloneEvent,
    RepoCloneProbeOutcome, RepoCloneProbeReply, RepoCloneProbeRequest, RepoCloneRefusal, RepoCloneStart,
    RepoCloneState, RepoSearchReply, RepoSearchRequest, RepoSearchStatus, repo_clone_probe_error_reply,
    repo_clone_refused_event, repo_search_error_reply,
};

pub(crate) use self::outbound::RepoCloneSlotOutbound;
use self::outbound::is_terminal_clone_state;
pub(crate) use self::story_films::StoryFilmOutboundQueue;
use self::story_films::StoryFilmRelayState;
use crate::server::HubState;
use crate::session::SessionClientInfo;
use crate::{MAX_REGISTERED_DEVICES, MAX_REPO_CLONES_PER_NODE};

struct ActiveRequestRelay {
    client_conn_id: u64,
    client_device_id: String,
    client_info: SessionClientInfo,
    client_request_id: u64,
    action_id: Vec<u8>,
    node_id: String,
    started_at: Instant,
}

struct ActiveCloneRelay {
    client_conn: Option<u64>,
    client_device_id: String,
    client_info: SessionClientInfo,
    client_request_id: u64,
    node_id: String,
}

#[derive(Default)]
struct RequestTable {
    by_relay_id: HashMap<u64, ActiveRequestRelay>,
    by_device: HashMap<String, u64>,
}

impl RequestTable {
    fn insert(&mut self, relay_id: u64, relay: ActiveRequestRelay) {
        if let Some(prev_id) = self.by_device.insert(relay.client_device_id.clone(), relay_id) {
            self.by_relay_id.remove(&prev_id);
        }
        self.by_relay_id.insert(relay_id, relay);
    }

    fn remove(&mut self, relay_id: u64) -> Option<ActiveRequestRelay> {
        let relay = self.by_relay_id.remove(&relay_id)?;
        if self.by_device.get(&relay.client_device_id) == Some(&relay_id) {
            self.by_device.remove(&relay.client_device_id);
        }
        Some(relay)
    }

    fn remove_for_device(&mut self, device_id: &str) {
        if let Some(relay_id) = self.by_device.get(device_id).copied() {
            let _ = self.remove(relay_id);
        }
    }

    fn drain_matching(&mut self, mut pred: impl FnMut(&ActiveRequestRelay) -> bool) -> Vec<ActiveRequestRelay> {
        let ids: Vec<u64> = self
            .by_relay_id
            .iter()
            .filter(|(_, r)| pred(r))
            .map(|(&id, _)| id)
            .collect();
        ids.into_iter().filter_map(|id| self.remove(id)).collect()
    }
}

/// RAM-only relay state for `repo-clone-v1` searches, probes, and clones, and for `pull-requests-v1` lists.
///
/// The hub writes zero repository clone state to SQLite. Limits are enforced
/// per authenticated `device_id` across sessions and per target `node_id`.
pub(crate) struct RepoCloneRelayState {
    next_relay_id: u64,
    searches: RequestTable,
    probes: RequestTable,
    pull_requests: RequestTable,
    pull_request_pictures: RequestTable,
    github_references: RequestTable,
    stories: RequestTable,
    story_films: StoryFilmRelayState,
    story_actions: RequestTable,
    clones_by_relay_id: HashMap<u64, ActiveCloneRelay>,
    clone_by_device: HashMap<String, u64>,
    rate_windows: HashMap<String, VecDeque<Instant>>,
    pending_cancels: VecDeque<RepoCloneCancel>,
}

impl Default for RepoCloneRelayState {
    fn default() -> Self {
        Self {
            next_relay_id: 1,
            searches: RequestTable::default(),
            probes: RequestTable::default(),
            pull_requests: RequestTable::default(),
            pull_request_pictures: RequestTable::default(),
            github_references: RequestTable::default(),
            stories: RequestTable::default(),
            story_films: StoryFilmRelayState::default(),
            story_actions: RequestTable::default(),
            clones_by_relay_id: HashMap::new(),
            clone_by_device: HashMap::new(),
            rate_windows: HashMap::new(),
            pending_cancels: VecDeque::new(),
        }
    }
}

impl RepoCloneRelayState {
    pub(crate) fn permits_queued(&self, payload: Option<&EnvelopePayload>) -> bool {
        match payload {
            Some(EnvelopePayload::RepoSearchRequest(req)) => self
                .searches
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            Some(EnvelopePayload::RepoCloneProbeRequest(req)) => self
                .probes
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            Some(EnvelopePayload::PullRequestListRequest(req)) => self
                .pull_requests
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            Some(EnvelopePayload::PullRequestPictureRequest(req)) => self
                .pull_request_pictures
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            Some(EnvelopePayload::GithubReferenceRequest(req)) => self
                .github_references
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            Some(EnvelopePayload::StoryListRequest(req)) => self
                .stories
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            Some(EnvelopePayload::StoryFilmRequest(req)) => self.story_films.permits_queued(req),
            Some(EnvelopePayload::StoryActionRequest(req)) => self
                .story_actions
                .by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            Some(EnvelopePayload::RepoCloneStart(req)) => self
                .clones_by_relay_id
                .get(&req.request_id)
                .is_some_and(|r| r.node_id == req.node_id),
            _ => true,
        }
    }

    pub(crate) fn story_action_relay_session(&self, relay_request_id: u64) -> Option<(u64, String)> {
        let relay = self.story_actions.by_relay_id.get(&relay_request_id)?;
        Some((relay.client_conn_id, relay.client_device_id.clone()))
    }

    fn alloc_relay_id(&mut self) -> u64 {
        loop {
            let id = self.next_relay_id.max(1);
            self.next_relay_id = id.wrapping_add(1).max(1);
            if !self.searches.by_relay_id.contains_key(&id)
                && !self.probes.by_relay_id.contains_key(&id)
                && !self.pull_requests.by_relay_id.contains_key(&id)
                && !self.pull_request_pictures.by_relay_id.contains_key(&id)
                && !self.github_references.by_relay_id.contains_key(&id)
                && !self.stories.by_relay_id.contains_key(&id)
                && !self.story_films.contains_relay_id(id)
                && !self.story_actions.by_relay_id.contains_key(&id)
                && !self.clones_by_relay_id.contains_key(&id)
            {
                return id;
            }
        }
    }

    fn check_and_record_rate(&mut self, device_id: &str, now: Instant, window: Duration, max_requests: usize) -> bool {
        self.rate_windows.retain(|_, hits| {
            while hits
                .front()
                .is_some_and(|&t| now.saturating_duration_since(t) >= window)
            {
                hits.pop_front();
            }
            !hits.is_empty()
        });
        if !self.rate_windows.contains_key(device_id) && self.rate_windows.len() >= MAX_REGISTERED_DEVICES {
            return false;
        }
        let hits = self.rate_windows.entry(device_id.to_owned()).or_default();
        if hits.len() >= max_requests {
            return false;
        }
        hits.push_back(now);
        true
    }

    fn remove_clone(&mut self, relay_id: u64) -> Option<ActiveCloneRelay> {
        let relay = self.clones_by_relay_id.remove(&relay_id)?;
        if self.clone_by_device.get(&relay.client_device_id) == Some(&relay_id) {
            self.clone_by_device.remove(&relay.client_device_id);
        }
        Some(relay)
    }

    fn node_clone_count(&self, node_id: &str) -> usize {
        self.clones_by_relay_id
            .values()
            .filter(|r| r.node_id == node_id)
            .count()
    }

    fn defer_cancel(&mut self, cancel: RepoCloneCancel) {
        if self.pending_cancels.len() >= MAX_REGISTERED_DEVICES {
            return;
        }
        if !self
            .pending_cancels
            .iter()
            .any(|c| c.node_id == cancel.node_id && c.request_id == cancel.request_id)
        {
            self.pending_cancels.push_back(cancel);
        }
    }
}

enum Admission {
    Allowed {
        dev_id: String,
        client_info: SessionClientInfo,
        owner_cid: u64,
    },
    RoleDenied,
    Unavailable,
    PolicyViolation,
    MissingSession,
}

fn admit_away_request(st: &mut HubState, cid: u64, node_id: &str, now: Instant) -> Admission {
    admit_capable_request(st, cid, node_id, CAPABILITY_REPO_CLONE_V1, now)
}

fn admit_capable_request(st: &mut HubState, cid: u64, node_id: &str, capability: &str, now: Instant) -> Admission {
    let Some(peer) = st.sessions.get(&cid) else {
        return Admission::MissingSession;
    };
    if peer.node_id.is_some() {
        return Admission::PolicyViolation;
    }
    if peer.role != DeviceRole::Full {
        return Admission::RoleDenied;
    }
    if !peer.capabilities.contains(capability) {
        return Admission::Unavailable;
    }
    let dev_id = peer.device_id.clone();
    let client_info = peer.client.clone();
    if !st.repo_clones.check_and_record_rate(
        &dev_id,
        now,
        st.config.repo_clone_rate_window,
        st.config.repo_clone_max_requests_per_window,
    ) {
        return Admission::Unavailable;
    }
    let Some(owner_cid) = capable_node_conn(st, node_id, capability) else {
        return Admission::Unavailable;
    };
    Admission::Allowed {
        dev_id,
        client_info,
        owner_cid,
    }
}

pub(crate) fn dispatch_repo_clone_payload(
    st: &mut HubState,
    cid: u64,
    owned: Option<&str>,
    payload: EnvelopePayload,
) -> ControlFlow<bool, EnvelopePayload> {
    match payload {
        EnvelopePayload::RepoSearchRequest(req) => {
            ControlFlow::Break(owned.is_none() && handle_search_request(st, cid, req, Instant::now()))
        }
        EnvelopePayload::RepoSearchReply(reply) => ControlFlow::Break(handle_search_reply(st, owned, reply)),
        EnvelopePayload::RepoCloneProbeRequest(req) => {
            ControlFlow::Break(owned.is_none() && handle_probe_request(st, cid, req, Instant::now()))
        }
        EnvelopePayload::RepoCloneProbeReply(reply) => ControlFlow::Break(handle_probe_reply(st, owned, reply)),
        EnvelopePayload::PullRequestListRequest(req) => {
            ControlFlow::Break(owned.is_none() && pull_requests::handle_list_request(st, cid, req, Instant::now()))
        }
        EnvelopePayload::PullRequestListReply(reply) => {
            ControlFlow::Break(pull_requests::handle_list_reply(st, owned, reply))
        }
        EnvelopePayload::PullRequestPictureRequest(req) => {
            ControlFlow::Break(owned.is_none() && pull_requests::handle_picture_request(st, cid, req, Instant::now()))
        }
        EnvelopePayload::PullRequestPictureReply(reply) => {
            ControlFlow::Break(pull_requests::handle_picture_reply(st, owned, reply))
        }
        EnvelopePayload::GithubReferenceRequest(req) => {
            ControlFlow::Break(owned.is_none() && pull_requests::handle_reference_request(st, cid, req, Instant::now()))
        }
        EnvelopePayload::GithubReferenceReply(reply) => {
            ControlFlow::Break(pull_requests::handle_reference_reply(st, owned, reply))
        }
        EnvelopePayload::StoryListRequest(req) => ControlFlow::Break(
            owned.is_none() && pull_requests::handle_story_list_request(st, cid, req, Instant::now()),
        ),
        EnvelopePayload::StoryListReply(reply) => {
            ControlFlow::Break(pull_requests::handle_story_list_reply(st, owned, reply))
        }
        EnvelopePayload::StoryFilmRequest(req) => {
            ControlFlow::Break(owned.is_none() && story_films::handle_story_film_request(st, cid, req, Instant::now()))
        }
        EnvelopePayload::StoryFilmReply(reply) => {
            ControlFlow::Break(story_films::handle_story_film_reply(st, owned, reply))
        }
        EnvelopePayload::StoryActionRequest(req) => ControlFlow::Break(
            owned.is_none() && pull_requests::handle_story_action_request(st, cid, req, Instant::now()),
        ),
        EnvelopePayload::StoryActionReply(reply) => {
            ControlFlow::Break(pull_requests::handle_story_action_reply(st, owned, reply))
        }
        EnvelopePayload::RepoCloneStart(req) => {
            ControlFlow::Break(owned.is_none() && handle_clone_start(st, cid, req, Instant::now()))
        }
        EnvelopePayload::RepoCloneEvent(ev) => ControlFlow::Break(handle_clone_event(st, owned, ev)),
        EnvelopePayload::RepoCloneCancel(cancel) => {
            ControlFlow::Break(owned.is_none() && handle_clone_cancel(st, cid, cancel))
        }
        other => ControlFlow::Continue(other),
    }
}

fn ready_node_conn(st: &HubState, node_id: &str) -> Option<u64> {
    capable_node_conn(st, node_id, CAPABILITY_REPO_CLONE_V1)
}

fn capable_node_conn(st: &HubState, node_id: &str, capability: &str) -> Option<u64> {
    let &owner_cid = st.active_node_conn.get(node_id)?;
    let slot = st.sessions.get(&owner_cid)?;
    if slot.disconnect.load(Ordering::Acquire) || !slot.capabilities.contains(capability) {
        return None;
    }
    Some(owner_cid)
}

fn handle_search_request(st: &mut HubState, cid: u64, mut req: RepoSearchRequest, now: Instant) -> bool {
    let (dev_id, client_info, owner_cid) = match admit_away_request(st, cid, &req.node_id, now) {
        Admission::Allowed {
            dev_id,
            client_info,
            owner_cid,
        } => (dev_id, client_info, owner_cid),
        Admission::RoleDenied => {
            push_search_error(st, cid, &req.node_id, req.request_id, RepoSearchStatus::RoleDenied);
            return true;
        }
        Admission::Unavailable => {
            push_search_error(st, cid, &req.node_id, req.request_id, RepoSearchStatus::Unavailable);
            return true;
        }
        Admission::PolicyViolation => return false,
        Admission::MissingSession => return true,
    };
    let relay_id = st.repo_clones.alloc_relay_id();
    let (client_request_id, node_id) = (req.request_id, req.node_id.clone());
    st.repo_clones.searches.insert(
        relay_id,
        ActiveRequestRelay {
            client_conn_id: cid,
            client_device_id: dev_id,
            client_info,
            client_request_id,
            action_id: Vec::new(),
            node_id: node_id.clone(),
            started_at: now,
        },
    );
    req.request_id = relay_id;
    let queued = st
        .sessions
        .get_mut(&owner_cid)
        .is_some_and(|slot| slot.try_push_control(EnvelopePayload::RepoSearchRequest(req)));
    if !queued {
        let _ = st.repo_clones.searches.remove(relay_id);
        push_search_error(st, cid, &node_id, client_request_id, RepoSearchStatus::Unavailable);
    }
    true
}

fn handle_search_reply(st: &mut HubState, owned: Option<&str>, mut reply: RepoSearchReply) -> bool {
    if owned != Some(reply.node_id.as_str()) {
        return false;
    }
    let relay_id = reply.request_id;
    let matches_node = st
        .repo_clones
        .searches
        .by_relay_id
        .get(&relay_id)
        .is_some_and(|r| r.node_id == reply.node_id);
    if !matches_node {
        return true;
    }
    if let Some(relay) = st.repo_clones.searches.remove(relay_id) {
        let status = RepoSearchStatus::try_from(reply.status).unwrap_or(RepoSearchStatus::Unspecified);
        if status != RepoSearchStatus::Ok {
            log_repo_clone_failure(
                &relay.client_device_id,
                &relay.client_info,
                &reply.node_id,
                relay.client_request_id,
                "repo_search",
                status,
            );
        }
        if let Some(slot) = st.sessions.get_mut(&relay.client_conn_id) {
            reply.request_id = relay.client_request_id;
            slot.push_control(EnvelopePayload::RepoSearchReply(reply));
        }
    }
    true
}

fn handle_probe_request(st: &mut HubState, cid: u64, mut req: RepoCloneProbeRequest, now: Instant) -> bool {
    let (dev_id, client_info, owner_cid) = match admit_away_request(st, cid, &req.node_id, now) {
        Admission::Allowed {
            dev_id,
            client_info,
            owner_cid,
        } => (dev_id, client_info, owner_cid),
        Admission::RoleDenied => {
            push_probe_error(st, cid, &req.node_id, req.request_id, RepoCloneProbeOutcome::RoleDenied);
            return true;
        }
        Admission::Unavailable => {
            push_probe_error(
                st,
                cid,
                &req.node_id,
                req.request_id,
                RepoCloneProbeOutcome::Unavailable,
            );
            return true;
        }
        Admission::PolicyViolation => return false,
        Admission::MissingSession => return true,
    };
    let relay_id = st.repo_clones.alloc_relay_id();
    let (client_request_id, node_id) = (req.request_id, req.node_id.clone());
    st.repo_clones.probes.insert(
        relay_id,
        ActiveRequestRelay {
            client_conn_id: cid,
            client_device_id: dev_id,
            client_info,
            client_request_id,
            action_id: Vec::new(),
            node_id: node_id.clone(),
            started_at: now,
        },
    );
    req.request_id = relay_id;
    let queued = st
        .sessions
        .get_mut(&owner_cid)
        .is_some_and(|slot| slot.try_push_control(EnvelopePayload::RepoCloneProbeRequest(req)));
    if !queued {
        let _ = st.repo_clones.probes.remove(relay_id);
        push_probe_error(st, cid, &node_id, client_request_id, RepoCloneProbeOutcome::Unavailable);
    }
    true
}

fn handle_probe_reply(st: &mut HubState, owned: Option<&str>, mut reply: RepoCloneProbeReply) -> bool {
    if owned != Some(reply.node_id.as_str()) {
        return false;
    }
    let relay_id = reply.request_id;
    let matches_node = st
        .repo_clones
        .probes
        .by_relay_id
        .get(&relay_id)
        .is_some_and(|r| r.node_id == reply.node_id);
    if !matches_node {
        return true;
    }
    if let Some(relay) = st.repo_clones.probes.remove(relay_id) {
        let outcome = RepoCloneProbeOutcome::try_from(reply.outcome).unwrap_or(RepoCloneProbeOutcome::Unspecified);
        if outcome != RepoCloneProbeOutcome::Ok {
            log_repo_clone_failure(
                &relay.client_device_id,
                &relay.client_info,
                &reply.node_id,
                relay.client_request_id,
                "repo_probe",
                outcome,
            );
        }
        if let Some(slot) = st.sessions.get_mut(&relay.client_conn_id) {
            reply.request_id = relay.client_request_id;
            slot.push_control(EnvelopePayload::RepoCloneProbeReply(reply));
        }
    }
    true
}

fn handle_clone_start(st: &mut HubState, cid: u64, mut req: RepoCloneStart, now: Instant) -> bool {
    let (dev_id, client_info, owner_cid) = match admit_away_request(st, cid, &req.node_id, now) {
        Admission::Allowed {
            dev_id,
            client_info,
            owner_cid,
        } => (dev_id, client_info, owner_cid),
        Admission::RoleDenied => {
            push_clone_refused(
                st,
                cid,
                &req.node_id,
                req.request_id,
                RepoCloneRefusal::RoleDenied,
                false,
            );
            return true;
        }
        Admission::Unavailable => {
            push_clone_refused(
                st,
                cid,
                &req.node_id,
                req.request_id,
                RepoCloneRefusal::Unavailable,
                false,
            );
            return true;
        }
        Admission::PolicyViolation => return false,
        Admission::MissingSession => return true,
    };
    if st.repo_clones.clone_by_device.contains_key(&dev_id)
        || st.repo_clones.node_clone_count(&req.node_id) >= MAX_REPO_CLONES_PER_NODE
    {
        push_clone_refused(st, cid, &req.node_id, req.request_id, RepoCloneRefusal::Busy, false);
        return true;
    }

    let relay_id = st.repo_clones.alloc_relay_id();
    let (client_request_id, node_id) = (req.request_id, req.node_id.clone());
    st.repo_clones.clone_by_device.insert(dev_id.clone(), relay_id);
    st.repo_clones.clones_by_relay_id.insert(
        relay_id,
        ActiveCloneRelay {
            client_conn: Some(cid),
            client_device_id: dev_id,
            client_info,
            client_request_id,
            node_id: node_id.clone(),
        },
    );
    req.request_id = relay_id;
    let queued = st
        .sessions
        .get_mut(&owner_cid)
        .is_some_and(|slot| slot.try_push_control(EnvelopePayload::RepoCloneStart(req)));
    if !queued {
        let _ = st.repo_clones.remove_clone(relay_id);
        push_clone_refused(
            st,
            cid,
            &node_id,
            client_request_id,
            RepoCloneRefusal::Unavailable,
            false,
        );
    }
    true
}

fn handle_clone_event(st: &mut HubState, owned: Option<&str>, mut ev: RepoCloneEvent) -> bool {
    if owned != Some(ev.node_id.as_str()) {
        return false;
    }
    let relay_id = ev.request_id;
    let matches_node = st
        .repo_clones
        .clones_by_relay_id
        .get(&relay_id)
        .is_some_and(|r| r.node_id == ev.node_id);
    if !matches_node {
        return true;
    }
    let terminal = is_terminal_clone_state(ev.state);
    let (client_conn, client_request_id) = if terminal {
        let Some(relay) = st.repo_clones.remove_clone(relay_id) else {
            return true;
        };
        let state = RepoCloneState::try_from(ev.state).unwrap_or(RepoCloneState::Unspecified);
        if matches!(state, RepoCloneState::Refused | RepoCloneState::Failed) {
            log_repo_clone_failure(
                &relay.client_device_id,
                &relay.client_info,
                &ev.node_id,
                relay.client_request_id,
                "repo_clone",
                state,
            );
        }
        (relay.client_conn, relay.client_request_id)
    } else {
        let Some(relay) = st.repo_clones.clones_by_relay_id.get(&relay_id) else {
            return true;
        };
        (relay.client_conn, relay.client_request_id)
    };
    if let Some(client_cid) = client_conn
        && let Some(slot) = st.sessions.get_mut(&client_cid)
    {
        ev.request_id = client_request_id;
        let control_full = slot.is_control_queue_full();
        slot.repo_clone.enqueue_event(ev, control_full, terminal);
        slot.wake();
    }
    true
}

fn handle_clone_cancel(st: &mut HubState, cid: u64, mut cancel: RepoCloneCancel) -> bool {
    let Some(peer) = st.sessions.get(&cid) else {
        return true;
    };
    if peer.node_id.is_some() {
        return false;
    }
    if peer.role != DeviceRole::Full || !peer.capabilities.contains(CAPABILITY_REPO_CLONE_V1) {
        return true;
    }
    let dev_id = peer.device_id.clone();
    let Some(&relay_id) = st.repo_clones.clone_by_device.get(&dev_id) else {
        return true;
    };
    let matches = st
        .repo_clones
        .clones_by_relay_id
        .get(&relay_id)
        .is_some_and(|r| r.node_id == cancel.node_id && r.client_request_id == cancel.request_id);
    if !matches {
        return true;
    }
    cancel.request_id = relay_id;
    send_or_defer_cancel(st, cancel);
    true
}

fn send_or_defer_cancel(st: &mut HubState, cancel: RepoCloneCancel) {
    let Some(owner_cid) = ready_node_conn(st, &cancel.node_id) else {
        return;
    };
    let queued = st
        .sessions
        .get_mut(&owner_cid)
        .is_some_and(|slot| slot.try_push_control(EnvelopePayload::RepoCloneCancel(cancel.clone())));
    if !queued {
        st.repo_clones.defer_cancel(cancel);
    }
}

pub(crate) fn flush_pending_cancels_for_node(st: &mut HubState, node_id: &str) {
    let Some(owner_cid) = ready_node_conn(st, node_id) else {
        return;
    };
    let mut remaining = VecDeque::new();
    while let Some(cancel) = st.repo_clones.pending_cancels.pop_front() {
        if cancel.node_id != node_id {
            remaining.push_back(cancel);
            continue;
        }
        let queued = st
            .sessions
            .get_mut(&owner_cid)
            .is_some_and(|slot| slot.try_push_control(EnvelopePayload::RepoCloneCancel(cancel.clone())));
        if !queued {
            remaining.push_back(cancel);
            break;
        }
    }
    remaining.append(&mut st.repo_clones.pending_cancels);
    st.repo_clones.pending_cancels = remaining;
}

pub(crate) fn sweep_expired_repo_clones(st: &mut HubState, now: Instant) {
    let search_limit = st.config.repo_search_timeout;
    for relay in st
        .repo_clones
        .searches
        .drain_matching(|r| now.saturating_duration_since(r.started_at) >= search_limit)
    {
        push_search_error(
            st,
            relay.client_conn_id,
            &relay.node_id,
            relay.client_request_id,
            RepoSearchStatus::Unavailable,
        );
    }

    pull_requests::sweep_expired(st, now, search_limit);
    story_films::sweep_expired(st, now, search_limit);

    let probe_limit = st.config.repo_clone_probe_timeout;
    for relay in st
        .repo_clones
        .probes
        .drain_matching(|r| now.saturating_duration_since(r.started_at) >= probe_limit)
    {
        push_probe_error(
            st,
            relay.client_conn_id,
            &relay.node_id,
            relay.client_request_id,
            RepoCloneProbeOutcome::Unavailable,
        );
    }

    let nodes: Vec<String> = st
        .repo_clones
        .pending_cancels
        .iter()
        .map(|c| c.node_id.clone())
        .collect();
    for node_id in nodes {
        flush_pending_cancels_for_node(st, &node_id);
    }
}

pub(crate) fn on_client_disconnect(st: &mut HubState, conn_id: u64) {
    let _ = st.repo_clones.searches.drain_matching(|r| r.client_conn_id == conn_id);
    let _ = st.repo_clones.probes.drain_matching(|r| r.client_conn_id == conn_id);
    let _ = st
        .repo_clones
        .pull_requests
        .drain_matching(|r| r.client_conn_id == conn_id);
    let _ = st
        .repo_clones
        .pull_request_pictures
        .drain_matching(|r| r.client_conn_id == conn_id);
    let _ = st
        .repo_clones
        .github_references
        .drain_matching(|r| r.client_conn_id == conn_id);
    let _ = st.repo_clones.stories.drain_matching(|r| r.client_conn_id == conn_id);
    story_films::on_client_disconnect(st, conn_id);
    let _ = st
        .repo_clones
        .story_actions
        .drain_matching(|r| r.client_conn_id == conn_id);
    // Running clones continue on the home (decision D4): keep the relay entry so
    // per-device and per-home limits stay true, and drop later events for this session.
    for relay in st.repo_clones.clones_by_relay_id.values_mut() {
        if relay.client_conn == Some(conn_id) {
            relay.client_conn = None;
        }
    }
}

pub(crate) fn on_device_revoked(st: &mut HubState, device_id: &str) {
    st.repo_clones.searches.remove_for_device(device_id);
    st.repo_clones.probes.remove_for_device(device_id);
    st.repo_clones.pull_requests.remove_for_device(device_id);
    st.repo_clones.pull_request_pictures.remove_for_device(device_id);
    st.repo_clones.github_references.remove_for_device(device_id);
    st.repo_clones.stories.remove_for_device(device_id);
    story_films::on_device_revoked(st, device_id);
    st.repo_clones.story_actions.remove_for_device(device_id);
    if let Some(relay_id) = st.repo_clones.clone_by_device.get(device_id).copied()
        && let Some(relay) = st.repo_clones.remove_clone(relay_id)
    {
        send_or_defer_cancel(
            st,
            RepoCloneCancel {
                node_id: relay.node_id,
                request_id: relay_id,
            },
        );
    }
    st.repo_clones.rate_windows.remove(device_id);
}

pub(crate) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    pull_requests::on_node_disconnect(st, node_id);
    story_films::on_node_disconnect(st, node_id);
    for relay in st.repo_clones.searches.drain_matching(|r| r.node_id == node_id) {
        push_search_error(
            st,
            relay.client_conn_id,
            &relay.node_id,
            relay.client_request_id,
            RepoSearchStatus::Unavailable,
        );
    }
    for relay in st.repo_clones.probes.drain_matching(|r| r.node_id == node_id) {
        push_probe_error(
            st,
            relay.client_conn_id,
            &relay.node_id,
            relay.client_request_id,
            RepoCloneProbeOutcome::Unavailable,
        );
    }
    let affected_clones: Vec<u64> = st
        .repo_clones
        .clones_by_relay_id
        .iter()
        .filter(|(_, r)| r.node_id == node_id)
        .map(|(&id, _)| id)
        .collect();
    for relay_id in affected_clones {
        if let Some(relay) = st.repo_clones.remove_clone(relay_id)
            && let Some(client_cid) = relay.client_conn
        {
            push_clone_refused(
                st,
                client_cid,
                &relay.node_id,
                relay.client_request_id,
                RepoCloneRefusal::Unavailable,
                true,
            );
        }
    }
    st.repo_clones.pending_cancels.retain(|c| c.node_id != node_id);
}

fn push_search_error(st: &mut HubState, client_cid: u64, node_id: &str, request_id: u64, status: RepoSearchStatus) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        log_repo_clone_failure(
            &slot.device_id,
            &slot.client,
            node_id,
            request_id,
            "repo_search",
            status,
        );
        slot.push_control(EnvelopePayload::RepoSearchReply(repo_search_error_reply(
            node_id, request_id, status,
        )));
    }
}

fn push_probe_error(
    st: &mut HubState,
    client_cid: u64,
    node_id: &str,
    request_id: u64,
    outcome: RepoCloneProbeOutcome,
) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        log_repo_clone_failure(
            &slot.device_id,
            &slot.client,
            node_id,
            request_id,
            "repo_probe",
            outcome,
        );
        slot.push_control(EnvelopePayload::RepoCloneProbeReply(repo_clone_probe_error_reply(
            node_id, request_id, outcome,
        )));
    }
}

fn push_clone_refused(
    st: &mut HubState,
    client_cid: u64,
    node_id: &str,
    request_id: u64,
    refusal: RepoCloneRefusal,
    guaranteed: bool,
) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        log_repo_clone_failure(
            &slot.device_id,
            &slot.client,
            node_id,
            request_id,
            "repo_clone",
            refusal,
        );
        let ev = repo_clone_refused_event(node_id, request_id, refusal, RepoCloneDestinationState::Unspecified, "");
        let control_full = slot.is_control_queue_full();
        slot.repo_clone.enqueue_event(ev, control_full, guaranteed);
        slot.wake();
    }
}

fn log_repo_clone_failure(
    device_id: &str,
    client: &SessionClientInfo,
    node_id: &str,
    request_id: u64,
    operation: &'static str,
    outcome: impl std::fmt::Debug,
) {
    tracing::info!(
        device_id = %device_id,
        client_software = %client.software,
        client_version = %client.version,
        node_id = %node_id,
        request_id,
        operation,
        outcome = ?outcome,
        "repository clone request failed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_repo_clone_requests_expire_with_their_routes() {
        let search = EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "node".into(),
            request_id: 7,
            query: "horizon".into(),
        });
        let probe = EnvelopePayload::RepoCloneProbeRequest(RepoCloneProbeRequest {
            node_id: "node".into(),
            request_id: 8,
            source: "acme/parking-web".into(),
            destination: String::new(),
        });
        let start = EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "node".into(),
            request_id: 9,
            source: "acme/parking-web".into(),
            destination: "/home/user/parking-web".into(),
            workspace_name: "parking-web".into(),
            color_idx: 0,
        });
        let cancel = EnvelopePayload::RepoCloneCancel(RepoCloneCancel {
            node_id: "node".into(),
            request_id: 9,
        });

        let mut state = RepoCloneRelayState::default();
        assert!(!state.permits_queued(Some(&search)));
        assert!(!state.permits_queued(Some(&probe)));
        assert!(!state.permits_queued(Some(&start)));
        assert!(state.permits_queued(Some(&cancel)));

        state.searches.insert(
            7,
            ActiveRequestRelay {
                client_conn_id: 1,
                client_device_id: "away".into(),
                client_info: SessionClientInfo::unknown(),
                client_request_id: 1,
                action_id: Vec::new(),
                node_id: "node".into(),
                started_at: Instant::now(),
            },
        );
        state.probes.insert(
            8,
            ActiveRequestRelay {
                client_conn_id: 1,
                client_device_id: "away".into(),
                client_info: SessionClientInfo::unknown(),
                client_request_id: 2,
                action_id: Vec::new(),
                node_id: "node".into(),
                started_at: Instant::now(),
            },
        );
        state.clones_by_relay_id.insert(
            9,
            ActiveCloneRelay {
                client_conn: Some(1),
                client_device_id: "away".into(),
                client_info: SessionClientInfo::unknown(),
                client_request_id: 3,
                node_id: "node".into(),
            },
        );
        assert!(state.permits_queued(Some(&search)));
        assert!(state.permits_queued(Some(&probe)));
        assert!(state.permits_queued(Some(&start)));

        state.searches.remove(7);
        state.probes.remove(8);
        state.remove_clone(9);
        assert!(!state.permits_queued(Some(&search)));
        assert!(!state.permits_queued(Some(&probe)));
        assert!(!state.permits_queued(Some(&start)));
        assert!(state.permits_queued(Some(&cancel)));
    }
}
