//! Relay of `pull-requests-v1`, `pull-request-pictures-v1`, `github-references-v1`, `stories-v1`, and `story-actions-v1`.
//! They use the request tables, the admission and the rate limit of repository clones.

use std::fmt::Debug;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_GITHUB_REFERENCES_V1, CAPABILITY_PULL_REQUEST_PICTURES_V1, CAPABILITY_PULL_REQUESTS_V1,
    CAPABILITY_STORIES_V1, CAPABILITY_STORY_ACTIONS_V1, EnvelopePayload, GithubReferenceReply, GithubReferenceRequest,
    GithubReferenceStatus, PullRequestListReply, PullRequestListRequest, PullRequestListStatus,
    PullRequestPictureReply, PullRequestPictureRequest, PullRequestPictureStatus, StoryActionReply, StoryActionRequest,
    StoryActionStatus, StoryListReply, StoryListRequest, StoryListStatus, github_reference_error_reply,
    pull_request_list_error_reply, pull_request_picture_error_reply, story_action_error_reply, story_list_error_reply,
    validate_story_action_request,
};

use super::{
    ActiveRequestRelay, Admission, RepoCloneRelayState, RequestTable, admit_capable_request, log_repo_clone_failure,
};
use crate::server::HubState;

struct RelayIds<'a> {
    node: &'a str,
    request: u64,
    action: Vec<u8>,
}

/// One kind of request from a device and its reply from a home.
trait Exchange {
    type Status: Copy + Debug;
    const CAPABILITY: &'static str;
    const OPERATION: &'static str;
    const ROLE_DENIED: Self::Status;
    const UNAVAILABLE: Self::Status;

    fn table(relays: &mut RepoCloneRelayState) -> &mut RequestTable;
    fn refusal(node_id: &str, request_id: u64, action_id: &[u8], status: Self::Status) -> EnvelopePayload;
}

struct List;

impl Exchange for List {
    type Status = PullRequestListStatus;
    const CAPABILITY: &'static str = CAPABILITY_PULL_REQUESTS_V1;
    const OPERATION: &'static str = "pull_request_list";
    const ROLE_DENIED: Self::Status = PullRequestListStatus::RoleDenied;
    const UNAVAILABLE: Self::Status = PullRequestListStatus::Unavailable;

    fn table(relays: &mut RepoCloneRelayState) -> &mut RequestTable {
        &mut relays.pull_requests
    }

    fn refusal(node_id: &str, request_id: u64, _action_id: &[u8], status: Self::Status) -> EnvelopePayload {
        EnvelopePayload::PullRequestListReply(pull_request_list_error_reply(node_id, request_id, status))
    }
}

struct Picture;

impl Exchange for Picture {
    type Status = PullRequestPictureStatus;
    const CAPABILITY: &'static str = CAPABILITY_PULL_REQUEST_PICTURES_V1;
    const OPERATION: &'static str = "pull_request_picture";
    const ROLE_DENIED: Self::Status = PullRequestPictureStatus::RoleDenied;
    const UNAVAILABLE: Self::Status = PullRequestPictureStatus::Unavailable;

    fn table(relays: &mut RepoCloneRelayState) -> &mut RequestTable {
        &mut relays.pull_request_pictures
    }

    fn refusal(node_id: &str, request_id: u64, _action_id: &[u8], status: Self::Status) -> EnvelopePayload {
        EnvelopePayload::PullRequestPictureReply(pull_request_picture_error_reply(node_id, request_id, status))
    }
}

struct Reference;

impl Exchange for Reference {
    type Status = GithubReferenceStatus;
    const CAPABILITY: &'static str = CAPABILITY_GITHUB_REFERENCES_V1;
    const OPERATION: &'static str = "github_reference";
    const ROLE_DENIED: Self::Status = GithubReferenceStatus::RoleDenied;
    const UNAVAILABLE: Self::Status = GithubReferenceStatus::Unavailable;

    fn table(relays: &mut RepoCloneRelayState) -> &mut RequestTable {
        &mut relays.github_references
    }

    fn refusal(node_id: &str, request_id: u64, _action_id: &[u8], status: Self::Status) -> EnvelopePayload {
        EnvelopePayload::GithubReferenceReply(github_reference_error_reply(node_id, request_id, status))
    }
}

struct StoryList;

impl Exchange for StoryList {
    type Status = StoryListStatus;
    const CAPABILITY: &'static str = CAPABILITY_STORIES_V1;
    const OPERATION: &'static str = "story_list";
    const ROLE_DENIED: Self::Status = StoryListStatus::RoleDenied;
    const UNAVAILABLE: Self::Status = StoryListStatus::Unavailable;

    fn table(relays: &mut RepoCloneRelayState) -> &mut RequestTable {
        &mut relays.stories
    }

    fn refusal(node_id: &str, request_id: u64, _action_id: &[u8], status: Self::Status) -> EnvelopePayload {
        EnvelopePayload::StoryListReply(story_list_error_reply(node_id, request_id, status))
    }
}

struct StoryAction;

impl Exchange for StoryAction {
    type Status = StoryActionStatus;
    const CAPABILITY: &'static str = CAPABILITY_STORY_ACTIONS_V1;
    const OPERATION: &'static str = "story_action";
    const ROLE_DENIED: Self::Status = StoryActionStatus::RoleDenied;
    const UNAVAILABLE: Self::Status = StoryActionStatus::Unavailable;

    fn table(relays: &mut RepoCloneRelayState) -> &mut RequestTable {
        &mut relays.story_actions
    }

    fn refusal(node_id: &str, request_id: u64, action_id: &[u8], status: Self::Status) -> EnvelopePayload {
        EnvelopePayload::StoryActionReply(story_action_error_reply(node_id, request_id, action_id, status))
    }
}

pub(super) fn handle_list_request(st: &mut HubState, cid: u64, req: PullRequestListRequest, now: Instant) -> bool {
    let (node_id, request_id) = (req.node_id.clone(), req.request_id);
    let ids = RelayIds {
        node: &node_id,
        request: request_id,
        action: Vec::new(),
    };
    relay_request::<List>(st, cid, ids, now, |relay_id| {
        EnvelopePayload::PullRequestListRequest(PullRequestListRequest {
            request_id: relay_id,
            ..req
        })
    })
}

pub(super) fn handle_picture_request(
    st: &mut HubState,
    cid: u64,
    req: PullRequestPictureRequest,
    now: Instant,
) -> bool {
    let (node_id, request_id) = (req.node_id.clone(), req.request_id);
    let ids = RelayIds {
        node: &node_id,
        request: request_id,
        action: Vec::new(),
    };
    relay_request::<Picture>(st, cid, ids, now, |relay_id| {
        EnvelopePayload::PullRequestPictureRequest(PullRequestPictureRequest {
            request_id: relay_id,
            ..req
        })
    })
}

pub(super) fn handle_reference_request(st: &mut HubState, cid: u64, req: GithubReferenceRequest, now: Instant) -> bool {
    let (node_id, request_id) = (req.node_id.clone(), req.request_id);
    let ids = RelayIds {
        node: &node_id,
        request: request_id,
        action: Vec::new(),
    };
    relay_request::<Reference>(st, cid, ids, now, |relay_id| {
        EnvelopePayload::GithubReferenceRequest(GithubReferenceRequest {
            request_id: relay_id,
            ..req
        })
    })
}

pub(super) fn handle_story_list_request(st: &mut HubState, cid: u64, req: StoryListRequest, now: Instant) -> bool {
    let (node_id, request_id) = (req.node_id.clone(), req.request_id);
    let ids = RelayIds {
        node: &node_id,
        request: request_id,
        action: Vec::new(),
    };
    relay_request::<StoryList>(st, cid, ids, now, |relay_id| {
        EnvelopePayload::StoryListRequest(StoryListRequest {
            request_id: relay_id,
            ..req
        })
    })
}

pub(super) fn handle_story_action_request(st: &mut HubState, cid: u64, req: StoryActionRequest, now: Instant) -> bool {
    let Some(peer) = st.sessions.get(&cid) else {
        return true;
    };
    if peer.node_id.is_some() {
        return false;
    }
    let (node_id, request_id, action_id) = (req.node_id.clone(), req.request_id, req.action_id.clone());
    if validate_story_action_request(&req).is_err() {
        push_error::<StoryAction>(st, cid, &node_id, request_id, &action_id, StoryActionStatus::Invalid);
        return true;
    }
    let ids = RelayIds {
        node: &node_id,
        request: request_id,
        action: action_id,
    };
    relay_request::<StoryAction>(st, cid, ids, now, |relay_id| {
        EnvelopePayload::StoryActionRequest(StoryActionRequest {
            request_id: relay_id,
            ..req
        })
    })
}

pub(super) fn handle_list_reply(st: &mut HubState, owned: Option<&str>, reply: PullRequestListReply) -> bool {
    let status = reply.status();
    let failure = (!matches!(status, PullRequestListStatus::Ok | PullRequestListStatus::Loading)).then_some(status);
    let (node_id, relay_id) = (reply.node_id.clone(), reply.request_id);
    relay_reply::<List>(st, owned, &node_id, relay_id, failure, |request_id| {
        EnvelopePayload::PullRequestListReply(PullRequestListReply { request_id, ..reply })
    })
}

pub(super) fn handle_picture_reply(st: &mut HubState, owned: Option<&str>, reply: PullRequestPictureReply) -> bool {
    let status = reply.status();
    let is_expected = matches!(
        status,
        PullRequestPictureStatus::Ok | PullRequestPictureStatus::Loading | PullRequestPictureStatus::None
    );
    let failure = (!is_expected).then_some(status);
    let (node_id, relay_id) = (reply.node_id.clone(), reply.request_id);
    relay_reply::<Picture>(st, owned, &node_id, relay_id, failure, |request_id| {
        EnvelopePayload::PullRequestPictureReply(PullRequestPictureReply { request_id, ..reply })
    })
}

pub(super) fn handle_reference_reply(st: &mut HubState, owned: Option<&str>, reply: GithubReferenceReply) -> bool {
    let status = reply.status();
    let is_expected = matches!(
        status,
        GithubReferenceStatus::Ok | GithubReferenceStatus::Loading | GithubReferenceStatus::NotFound
    );
    let failure = (!is_expected).then_some(status);
    let (node_id, relay_id) = (reply.node_id.clone(), reply.request_id);
    relay_reply::<Reference>(st, owned, &node_id, relay_id, failure, |request_id| {
        EnvelopePayload::GithubReferenceReply(GithubReferenceReply { request_id, ..reply })
    })
}

pub(super) fn handle_story_list_reply(st: &mut HubState, owned: Option<&str>, reply: StoryListReply) -> bool {
    let status = reply.status();
    let is_expected = matches!(status, StoryListStatus::Ok | StoryListStatus::Loading);
    let failure = (!is_expected).then_some(status);
    let (node_id, relay_id) = (reply.node_id.clone(), reply.request_id);
    relay_reply::<StoryList>(st, owned, &node_id, relay_id, failure, |request_id| {
        EnvelopePayload::StoryListReply(StoryListReply { request_id, ..reply })
    })
}

pub(super) fn handle_story_action_reply(st: &mut HubState, owned: Option<&str>, reply: StoryActionReply) -> bool {
    let status = reply.status();
    let failure = (status != StoryActionStatus::Ok).then_some(status);
    let (node_id, relay_id) = (reply.node_id.clone(), reply.request_id);
    relay_reply::<StoryAction>(st, owned, &node_id, relay_id, failure, |request_id| {
        EnvelopePayload::StoryActionReply(StoryActionReply { request_id, ..reply })
    })
}

pub(super) fn sweep_expired(st: &mut HubState, now: Instant, limit: Duration) {
    let is_expired = |relay: &ActiveRequestRelay| now.saturating_duration_since(relay.started_at) >= limit;
    fail_matching::<List>(st, is_expired);
    fail_matching::<Picture>(st, is_expired);
    fail_matching::<Reference>(st, is_expired);
    fail_matching::<StoryList>(st, is_expired);
    fail_matching::<StoryAction>(st, is_expired);
}

pub(super) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    fail_matching::<List>(st, |relay| relay.node_id == node_id);
    fail_matching::<Picture>(st, |relay| relay.node_id == node_id);
    fail_matching::<Reference>(st, |relay| relay.node_id == node_id);
    fail_matching::<StoryList>(st, |relay| relay.node_id == node_id);
    fail_matching::<StoryAction>(st, |relay| relay.node_id == node_id);
}

fn relay_request<E: Exchange>(
    st: &mut HubState,
    cid: u64,
    ids: RelayIds<'_>,
    now: Instant,
    to_home: impl FnOnce(u64) -> EnvelopePayload,
) -> bool {
    let RelayIds {
        node: node_id,
        request: request_id,
        action: action_id,
    } = ids;
    let refusal = match admit_capable_request(st, cid, node_id, E::CAPABILITY, now) {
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
                client_request_id: request_id,
                action_id,
                node_id: node_id.to_owned(),
                started_at: now,
            };
            E::table(&mut st.repo_clones).insert(relay_id, relay);
            let queued = st
                .sessions
                .get_mut(&owner_cid)
                .is_some_and(|slot| slot.try_push_control(to_home(relay_id)));
            if !queued && let Some(relay) = E::table(&mut st.repo_clones).remove(relay_id) {
                push_unavailable::<E>(st, &relay);
            }
            return true;
        }
        Admission::RoleDenied => E::ROLE_DENIED,
        Admission::Unavailable => E::UNAVAILABLE,
        Admission::PolicyViolation => return false,
        Admission::MissingSession => return true,
    };
    push_error::<E>(st, cid, node_id, request_id, &action_id, refusal);
    true
}

fn relay_reply<E: Exchange>(
    st: &mut HubState,
    owned: Option<&str>,
    node_id: &str,
    relay_id: u64,
    failure: Option<E::Status>,
    to_device: impl FnOnce(u64) -> EnvelopePayload,
) -> bool {
    if owned != Some(node_id) {
        return false;
    }
    let table = E::table(&mut st.repo_clones);
    let asked_this_node = table
        .by_relay_id
        .get(&relay_id)
        .is_some_and(|relay| relay.node_id == node_id);
    if !asked_this_node {
        return true;
    }
    let Some(relay) = table.remove(relay_id) else {
        return true;
    };
    if let Some(status) = failure {
        log_repo_clone_failure(
            &relay.client_device_id,
            &relay.client_info,
            node_id,
            relay.client_request_id,
            E::OPERATION,
            status,
        );
    }
    if let Some(slot) = st.sessions.get_mut(&relay.client_conn_id) {
        slot.push_control(to_device(relay.client_request_id));
    }
    true
}

fn fail_matching<E: Exchange>(st: &mut HubState, pred: impl FnMut(&ActiveRequestRelay) -> bool) {
    for relay in E::table(&mut st.repo_clones).drain_matching(pred) {
        push_unavailable::<E>(st, &relay);
    }
}

fn push_unavailable<E: Exchange>(st: &mut HubState, relay: &ActiveRequestRelay) {
    push_error::<E>(
        st,
        relay.client_conn_id,
        &relay.node_id,
        relay.client_request_id,
        &relay.action_id,
        E::UNAVAILABLE,
    );
}

fn push_error<E: Exchange>(
    st: &mut HubState,
    client_cid: u64,
    node_id: &str,
    request_id: u64,
    action_id: &[u8],
    status: E::Status,
) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        log_repo_clone_failure(&slot.device_id, &slot.client, node_id, request_id, E::OPERATION, status);
        slot.push_control(E::refusal(node_id, request_id, action_id, status));
    }
}

impl crate::HubHandle {
    /// Look up the `(connection_id, device_id)` of the session that originated an active
    /// `folder-list-v1` relay (`relay_request_id`), for home-side folder grant scoping.
    #[must_use]
    pub fn folder_list_relay_session(&self, relay_request_id: u64) -> Option<(u64, String)> {
        self.shared.lock().folder_lists.relay_session(relay_request_id)
    }

    /// Look up the `(connection_id, device_id)` of the session that originated an active
    /// `story-actions-v1` relay (`relay_request_id`), for home-side rate and folder scoping.
    #[must_use]
    pub fn story_action_relay_session(&self, relay_request_id: u64) -> Option<(u64, String)> {
        self.shared
            .lock()
            .repo_clones
            .story_action_relay_session(relay_request_id)
    }

    /// Whether `conn_id` is still a live, non-disconnecting hub session.
    #[must_use]
    pub fn session_active(&self, conn_id: u64) -> bool {
        self.shared
            .lock()
            .sessions
            .get(&conn_id)
            .is_some_and(|slot| !slot.disconnect.load(Ordering::Acquire))
    }
}
