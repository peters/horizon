//! RAM-only hub relay and bounded bulk outbound queue for `story-films-v1`.
//!
//! Each away device holds at most one open film request in a table separate from
//! list, picture, reference, and story list requests. Film replies leave through
//! a dedicated bulk lane so terminal output and urgent control frames keep their
//! order and delay, and a chunk goes out only when the device's output queue is
//! below the limit used by pictures. The hub retains zero film bytes after relay.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_STORY_FILMS_V1, DeviceRole, EnvelopePayload, StoryFilmReply, StoryFilmRequest, StoryFilmStatus,
    SyncEnvelope, story_film_error_reply,
};

use super::{ActiveRequestRelay, RequestTable, capable_node_conn, log_repo_clone_failure};
use crate::MAX_REGISTERED_DEVICES;
use crate::conversation::picture_outbound::{MAX_PICTURE_OUTBOUND_DATA_BYTES, MAX_PICTURE_REJECT_ERRORS_PER_SESSION};
use crate::server::HubState;

const fn env_of(payload: EnvelopePayload) -> SyncEnvelope {
    SyncEnvelope { payload: Some(payload) }
}

/// Per-session bounded RAM-only outbound queue for [`StoryFilmReply`] frames.
///
/// Holds at most one pending `Ok` data chunk alongside bounded non-`Ok` replies
/// so film chunks never enter `SessionSlot::control_queue` and never crowd out
/// terminal screens or logs.
#[derive(Default)]
pub(crate) struct StoryFilmOutboundQueue {
    errors: VecDeque<StoryFilmReply>,
    pending_data: Option<StoryFilmReply>,
}

impl StoryFilmOutboundQueue {
    pub(crate) fn has_outbound(&self) -> bool {
        !self.errors.is_empty() || self.pending_data.is_some()
    }

    #[cfg(test)]
    pub(crate) fn queued_data_bytes(&self) -> usize {
        self.pending_data.as_ref().map_or(0, |reply| reply.data.len())
    }

    pub(crate) fn can_accept_data_chunk(&self, chunk_bytes: usize, picture_bytes: usize) -> bool {
        self.pending_data.is_none() && picture_bytes.saturating_add(chunk_bytes) <= MAX_PICTURE_OUTBOUND_DATA_BYTES
    }

    pub(crate) fn set_data_chunk(&mut self, reply: StoryFilmReply) {
        self.pending_data = Some(reply);
    }

    pub(crate) fn drop_pending_data(&mut self) {
        self.pending_data = None;
    }

    pub(crate) fn push_error(&mut self, reply: StoryFilmReply) {
        if self.errors.len() >= MAX_PICTURE_REJECT_ERRORS_PER_SESSION {
            let _ = self.errors.pop_front();
        }
        self.errors.push_back(reply);
    }

    /// Drains one reply when the outbound lane takes a turn. Error replies drain
    /// immediately; an `Ok` data chunk drains only when `allow_data` is `true`
    /// (the device's output queue is below the picture limit).
    pub(crate) fn drain_one(&mut self, allow_data: bool, out: &mut Vec<SyncEnvelope>) {
        if let Some(reply) = self.errors.pop_front() {
            out.push(env_of(EnvelopePayload::StoryFilmReply(reply)));
        } else if allow_data && let Some(reply) = self.pending_data.take() {
            out.push(env_of(EnvelopePayload::StoryFilmReply(reply)));
        }
    }
}

/// Separate RAM-only request table and rate window for `story-films-v1`.
#[derive(Default)]
pub(crate) struct StoryFilmRelayState {
    table: RequestTable,
    rate_windows: HashMap<String, VecDeque<Instant>>,
}

impl StoryFilmRelayState {
    pub(super) fn contains_relay_id(&self, id: u64) -> bool {
        self.table.by_relay_id.contains_key(&id)
    }

    pub(super) fn permits_queued(&self, req: &StoryFilmRequest) -> bool {
        self.table
            .by_relay_id
            .get(&req.request_id)
            .is_some_and(|relay| relay.node_id == req.node_id)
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
}

pub(super) fn handle_story_film_request(st: &mut HubState, cid: u64, mut req: StoryFilmRequest, now: Instant) -> bool {
    let Some(peer) = st.sessions.get(&cid) else {
        return true;
    };
    if peer.node_id.is_some() {
        return false;
    }
    if peer.role != DeviceRole::Full {
        push_film_error(st, cid, &req.node_id, req.request_id, StoryFilmStatus::RoleDenied);
        return true;
    }
    if !peer.capabilities.contains(CAPABILITY_STORY_FILMS_V1) {
        push_film_error(st, cid, &req.node_id, req.request_id, StoryFilmStatus::Unavailable);
        return true;
    }
    let dev_id = peer.device_id.clone();
    let client_info = peer.client.clone();
    let rate_ok = st.repo_clones.story_films.check_and_record_rate(
        &dev_id,
        now,
        st.config.story_film_rate_window,
        st.config.story_film_max_requests_per_window,
    );
    if !rate_ok {
        push_film_error(st, cid, &req.node_id, req.request_id, StoryFilmStatus::Unavailable);
        return true;
    }
    let Some(owner_cid) = capable_node_conn(st, &req.node_id, CAPABILITY_STORY_FILMS_V1) else {
        push_film_error(st, cid, &req.node_id, req.request_id, StoryFilmStatus::Unavailable);
        return true;
    };

    // A newer request replaces any unsent film data chunk for this session.
    if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.story_film.drop_pending_data();
    }

    let relay_id = st.repo_clones.alloc_relay_id();
    let (client_request_id, node_id) = (req.request_id, req.node_id.clone());
    st.repo_clones.story_films.table.insert(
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
        .is_some_and(|slot| slot.try_push_control(EnvelopePayload::StoryFilmRequest(req)));
    if !queued && let Some(relay) = st.repo_clones.story_films.table.remove(relay_id) {
        push_film_error(
            st,
            relay.client_conn_id,
            &relay.node_id,
            relay.client_request_id,
            StoryFilmStatus::Unavailable,
        );
    }
    true
}

pub(super) fn handle_story_film_reply(st: &mut HubState, owned: Option<&str>, mut reply: StoryFilmReply) -> bool {
    if owned != Some(reply.node_id.as_str()) {
        return false;
    }
    let relay_id = reply.request_id;
    let matches_node = st
        .repo_clones
        .story_films
        .table
        .by_relay_id
        .get(&relay_id)
        .is_some_and(|relay| relay.node_id == reply.node_id);
    if !matches_node {
        return true;
    }
    let Some(relay) = st.repo_clones.story_films.table.remove(relay_id) else {
        return true;
    };
    let status = StoryFilmStatus::try_from(reply.status).unwrap_or(StoryFilmStatus::Unspecified);
    let is_expected = matches!(
        status,
        StoryFilmStatus::Ok | StoryFilmStatus::Loading | StoryFilmStatus::NotFound | StoryFilmStatus::Changed
    );
    if !is_expected {
        log_repo_clone_failure(
            &relay.client_device_id,
            &relay.client_info,
            &reply.node_id,
            relay.client_request_id,
            "story_film",
            status,
        );
    }
    if let Some(slot) = st.sessions.get_mut(&relay.client_conn_id) {
        reply.request_id = relay.client_request_id;
        if status == StoryFilmStatus::Ok {
            let picture_bytes = slot.conversation.pictures.data_bytes();
            if slot.story_film.can_accept_data_chunk(reply.data.len(), picture_bytes) {
                slot.story_film.set_data_chunk(reply);
            } else {
                log_repo_clone_failure(
                    &relay.client_device_id,
                    &relay.client_info,
                    &relay.node_id,
                    relay.client_request_id,
                    "story_film",
                    StoryFilmStatus::Unavailable,
                );
                slot.story_film.push_error(story_film_error_reply(
                    &relay.node_id,
                    relay.client_request_id,
                    StoryFilmStatus::Unavailable,
                ));
            }
        } else {
            slot.story_film.push_error(reply);
        }
        slot.wake();
    }
    true
}

pub(super) fn sweep_expired(st: &mut HubState, now: Instant, limit: Duration) {
    let expired = st
        .repo_clones
        .story_films
        .table
        .drain_matching(|relay| now.saturating_duration_since(relay.started_at) >= limit);
    for relay in expired {
        push_film_error(
            st,
            relay.client_conn_id,
            &relay.node_id,
            relay.client_request_id,
            StoryFilmStatus::Unavailable,
        );
    }
}

pub(super) fn on_client_disconnect(st: &mut HubState, conn_id: u64) {
    let _ = st
        .repo_clones
        .story_films
        .table
        .drain_matching(|relay| relay.client_conn_id == conn_id);
}

pub(super) fn on_device_revoked(st: &mut HubState, device_id: &str) {
    st.repo_clones.story_films.table.remove_for_device(device_id);
    st.repo_clones.story_films.rate_windows.remove(device_id);
}

pub(super) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    let affected = st
        .repo_clones
        .story_films
        .table
        .drain_matching(|relay| relay.node_id == node_id);
    for relay in affected {
        push_film_error(
            st,
            relay.client_conn_id,
            &relay.node_id,
            relay.client_request_id,
            StoryFilmStatus::Unavailable,
        );
    }
}

fn push_film_error(st: &mut HubState, client_cid: u64, node_id: &str, request_id: u64, status: StoryFilmStatus) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        log_repo_clone_failure(&slot.device_id, &slot.client, node_id, request_id, "story_film", status);
        slot.story_film
            .push_error(story_film_error_reply(node_id, request_id, status));
        slot.wake();
    }
}
