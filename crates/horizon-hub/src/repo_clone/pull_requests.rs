//! Relay of `pull-requests-v1`. It uses the request tables, the admission and the rate limit of repository clones.

use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_PULL_REQUESTS_V1, EnvelopePayload, PullRequestListReply, PullRequestListRequest, PullRequestListStatus,
    pull_request_list_error_reply,
};

use super::{ActiveRequestRelay, Admission, admit_capable_request, log_repo_clone_failure};
use crate::server::HubState;

pub(super) fn handle_request(st: &mut HubState, cid: u64, mut req: PullRequestListRequest, now: Instant) -> bool {
    let refusal = match admit_capable_request(st, cid, &req.node_id, CAPABILITY_PULL_REQUESTS_V1, now) {
        Admission::Allowed {
            dev_id,
            client_info,
            owner_cid,
        } => {
            let relay_id = st.repo_clones.alloc_relay_id();
            let relay = ActiveRequestRelay {
                client_conn_id: cid,
                client_device_id: dev_id,
                client_info,
                client_request_id: req.request_id,
                node_id: req.node_id.clone(),
                started_at: now,
            };
            st.repo_clones.pull_requests.insert(relay_id, relay);
            req.request_id = relay_id;
            let queued = st
                .sessions
                .get_mut(&owner_cid)
                .is_some_and(|slot| slot.try_push_control(EnvelopePayload::PullRequestListRequest(req)));
            if !queued && let Some(relay) = st.repo_clones.pull_requests.remove(relay_id) {
                push_unavailable(st, &relay);
            }
            return true;
        }
        Admission::RoleDenied => PullRequestListStatus::RoleDenied,
        Admission::Unavailable => PullRequestListStatus::Unavailable,
        Admission::PolicyViolation => return false,
        Admission::MissingSession => return true,
    };
    push_error(st, cid, &req.node_id, req.request_id, refusal);
    true
}

pub(super) fn handle_reply(st: &mut HubState, owned: Option<&str>, mut reply: PullRequestListReply) -> bool {
    if owned != Some(reply.node_id.as_str()) {
        return false;
    }
    let table = &mut st.repo_clones.pull_requests;
    let asked_this_node = table
        .by_relay_id
        .get(&reply.request_id)
        .is_some_and(|relay| relay.node_id == reply.node_id);
    if !asked_this_node {
        return true;
    }
    let Some(relay) = table.remove(reply.request_id) else {
        return true;
    };
    let status = reply.status();
    if !matches!(status, PullRequestListStatus::Ok | PullRequestListStatus::Loading) {
        log_repo_clone_failure(
            &relay.client_device_id,
            &relay.client_info,
            &reply.node_id,
            relay.client_request_id,
            "pull_request_list",
            status,
        );
    }
    if let Some(slot) = st.sessions.get_mut(&relay.client_conn_id) {
        reply.request_id = relay.client_request_id;
        slot.push_control(EnvelopePayload::PullRequestListReply(reply));
    }
    true
}

pub(super) fn sweep_expired(st: &mut HubState, now: Instant, limit: Duration) {
    fail_matching(st, |relay| now.saturating_duration_since(relay.started_at) >= limit);
}

pub(super) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    fail_matching(st, |relay| relay.node_id == node_id);
}

fn fail_matching(st: &mut HubState, pred: impl FnMut(&ActiveRequestRelay) -> bool) {
    for relay in st.repo_clones.pull_requests.drain_matching(pred) {
        push_unavailable(st, &relay);
    }
}

fn push_unavailable(st: &mut HubState, relay: &ActiveRequestRelay) {
    push_error(
        st,
        relay.client_conn_id,
        &relay.node_id,
        relay.client_request_id,
        PullRequestListStatus::Unavailable,
    );
}

fn push_error(st: &mut HubState, client_cid: u64, node_id: &str, request_id: u64, status: PullRequestListStatus) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        log_repo_clone_failure(
            &slot.device_id,
            &slot.client,
            node_id,
            request_id,
            "pull_request_list",
            status,
        );
        slot.push_control(EnvelopePayload::PullRequestListReply(pull_request_list_error_reply(
            node_id, request_id, status,
        )));
    }
}
