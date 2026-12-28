//! Home-side `stories-v1` service answering [`StoryListRequest`] from an
//! in-memory [`StoryFeedReader`] and forwarding [`StoryActionRequest`] through
//! [`StoryActionHandle`] without opening `stories.sqlite` on the publisher.
//!
//! Logs record operation, status, row/loose counts, flags, and encoded byte
//! size only; never story titles, words, folders, or panel names.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use horizon_sync_protocol::{
    AgentModelCatalog, FolderListReply, StoryActionKind, StoryActionReply, StoryActionRequest, StoryActionStatus,
    StoryListReply, StoryListRequest, StoryListStatus, build_fitted_story_list_reply, story_action_error_reply,
    story_list_error_reply, story_list_reply_encoded_len, validate_story_action_request,
};

use super::SyncNodeCatalog;
use crate::stories::{
    FolderGrantTracker, IncomingStoryAction, StoryActionHandle, StoryActionWake, StoryFeed, StoryFeedReader,
    StoryFeedState, StoryPrSnapshotMeta,
};

const MAX_TRACKED_FOLDER_REQS: usize = 64;

/// Per-request home context passed from `horizon-sync-pub` to [`StoriesNodeService::handle_action`].
pub(crate) struct StoryActionContext<'a> {
    pub(crate) conn_id: Option<u64>,
    pub(crate) device_id: String,
    pub(crate) catalog: Option<&'a SyncNodeCatalog>,
    pub(crate) catalogs: Vec<AgentModelCatalog>,
    pub(crate) now_ms: i64,
}

/// Answers [`StoryListRequest`] and routes [`StoryActionRequest`] on the
/// publisher thread without disk I/O.
#[derive(Default)]
pub(crate) struct StoriesNodeService {
    reader: Option<StoryFeedReader>,
    actions: Option<StoryActionHandle>,
    folder_grants: FolderGrantTracker,
    folder_req_conns: HashMap<u64, u64>,
}

impl Drop for StoriesNodeService {
    fn drop(&mut self) {
        if let Some(actions) = &self.actions {
            actions.set_publisher_wake(None);
        }
    }
}

impl StoriesNodeService {
    /// Creates a read-only service backed by `feed`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn new(feed: Option<StoryFeed>) -> Self {
        Self::with_actions(feed, None, None)
    }

    /// Creates a service backed by `feed` and optional `actions` handle.
    #[must_use]
    pub(crate) fn with_actions(
        feed: Option<StoryFeed>,
        actions: Option<StoryActionHandle>,
        wake: Option<StoryActionWake>,
    ) -> Self {
        if let Some(handle) = &actions {
            handle.set_publisher_wake(wake);
        }
        Self {
            reader: feed.map(|f| f.open_reader()),
            actions,
            folder_grants: FolderGrantTracker::default(),
            folder_req_conns: HashMap::new(),
        }
    }

    /// Borrow the story actions bridge, if configured.
    #[must_use]
    pub(crate) fn actions(&self) -> Option<&StoryActionHandle> {
        self.actions.as_ref()
    }

    /// Clears per-connection `folder-list-v1` grants when a fresh hub session opens.
    pub(crate) fn clear_folder_grants(&mut self) {
        self.folder_grants.clear();
        self.folder_req_conns.clear();
    }

    /// Associates a pending `folder-list-v1` relay `request_id` with its originating connection.
    pub(crate) fn record_folder_list_request(&mut self, request_id: u64, conn_id: Option<u64>) {
        let Some(conn_id) = conn_id else {
            return;
        };
        if self.folder_req_conns.len() >= MAX_TRACKED_FOLDER_REQS {
            self.folder_req_conns.clear();
        }
        self.folder_req_conns.insert(request_id, conn_id);
    }

    /// Records raw folders returned by a successful `folder-list-v1` reply for its active
    /// connection, pruning grants of connections that already ended, with zero filesystem I/O.
    pub(crate) fn record_folder_list_reply(&mut self, reply: &FolderListReply, is_active: impl Fn(u64) -> bool) {
        self.folder_grants.retain_connections(&is_active);
        let Some(conn_id) = self.folder_req_conns.remove(&reply.request_id) else {
            return;
        };
        if !is_active(conn_id) {
            return;
        }
        self.folder_grants.record_reply(conn_id, reply);
    }

    #[cfg(test)]
    pub(crate) fn has_folder_grants_for(&self, conn_id: u64) -> bool {
        self.folder_grants.has_connection(conn_id)
    }

    /// Answers one [`StoryListRequest`] without disk I/O.
    #[must_use]
    pub(crate) fn handle(&self, req: StoryListRequest, home_now_ms: u64) -> StoryListReply {
        let Some(reader) = &self.reader else {
            return log_and_return(story_list_error_reply(
                req.node_id,
                req.request_id,
                StoryListStatus::Unavailable,
            ));
        };

        match reader.state() {
            StoryFeedState::Loading => {
                reader.request_snapshot();
                log_and_return(story_list_error_reply(
                    req.node_id,
                    req.request_id,
                    StoryListStatus::Loading,
                ))
            }
            StoryFeedState::Off => log_and_return(story_list_error_reply(
                req.node_id,
                req.request_id,
                StoryListStatus::Unavailable,
            )),
            StoryFeedState::Ready(snapshot) => {
                if req.known_revision != 0 && req.known_revision == snapshot.revision {
                    let reply = StoryListReply {
                        node_id: req.node_id,
                        request_id: req.request_id,
                        status: StoryListStatus::Ok as i32,
                        rows: Vec::new(),
                        truncated: false,
                        revision: snapshot.revision,
                        unchanged: true,
                        home_now_ms,
                        loose: Vec::new(),
                    };
                    return log_and_return(reply);
                }

                let reply = build_fitted_story_list_reply(
                    req.node_id,
                    req.request_id,
                    snapshot.revision,
                    home_now_ms,
                    &snapshot.rows,
                    &snapshot.loose,
                );
                log_and_return(reply)
            }
        }
    }

    /// Reads the present in-memory [`StoryFeedState`], waking the stories worker
    /// if the feed is still loading.
    #[must_use]
    pub(crate) fn feed_state_for_request(&self) -> StoryFeedState {
        let Some(reader) = &self.reader else {
            return StoryFeedState::Off;
        };
        let state = reader.state();
        if matches!(state, StoryFeedState::Loading) {
            reader.request_snapshot();
        }
        state
    }

    /// Looks up home-only metadata for a pull request attached to any recent
    /// story on this home.
    #[must_use]
    pub(crate) fn story_pr_meta(&self, repository: &str, number: u64) -> Option<StoryPrSnapshotMeta> {
        let reader = self.reader.as_ref()?;
        let StoryFeedState::Ready(snapshot) = reader.state() else {
            return None;
        };
        snapshot
            .story_prs
            .get(&(repository.to_ascii_lowercase(), number))
            .copied()
    }

    /// Validates and forwards one [`StoryActionRequest`] to the stories worker without disk I/O.
    /// Returns an immediate [`StoryActionReply`] when rejected before queueing.
    #[must_use]
    pub(crate) fn handle_action(
        &mut self,
        req: StoryActionRequest,
        ctx: StoryActionContext<'_>,
        is_active: impl Fn(u64) -> bool,
    ) -> Option<StoryActionReply> {
        self.folder_grants.retain_connections(&is_active);
        let Some(reader) = &self.reader else {
            return Some(log_action_reply(story_action_error_reply(
                req.node_id,
                req.request_id,
                &req.action_id,
                StoryActionStatus::Unavailable,
            )));
        };
        let Some(actions) = &self.actions else {
            return Some(log_action_reply(story_action_error_reply(
                req.node_id,
                req.request_id,
                &req.action_id,
                StoryActionStatus::Unavailable,
            )));
        };
        match reader.state() {
            StoryFeedState::Off => {
                return Some(log_action_reply(story_action_error_reply(
                    req.node_id,
                    req.request_id,
                    &req.action_id,
                    StoryActionStatus::Unavailable,
                )));
            }
            StoryFeedState::Loading => {
                reader.request_snapshot();
                return Some(log_action_reply(story_action_error_reply(
                    req.node_id,
                    req.request_id,
                    &req.action_id,
                    StoryActionStatus::Loading,
                )));
            }
            StoryFeedState::Ready(_) => {}
        }

        if validate_story_action_request(&req).is_err() {
            return Some(log_action_reply(story_action_error_reply(
                req.node_id,
                req.request_id,
                &req.action_id,
                StoryActionStatus::Invalid,
            )));
        }

        let (workspace_cwd, active_folders) = collect_catalog_folders(ctx.catalog, &req);
        let granted_folders = match (&req.action, ctx.conn_id) {
            (Some(StoryActionKind::Start(start)), Some(cid)) if !start.cwd.is_empty() && is_active(cid) => self
                .folder_grants
                .matching_grant(cid, Path::new(&start.cwd))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        };
        let node_id = req.node_id.clone();
        let request_id = req.request_id;
        let action_id = req.action_id.clone();
        let item = IncomingStoryAction {
            node_id: node_id.clone(),
            request_id,
            device_id: ctx.device_id,
            workspace_cwd,
            active_folders,
            granted_folders,
            catalogs: ctx.catalogs,
            req,
            now_ms: ctx.now_ms,
        };
        if !actions.submit_action(item) {
            return Some(log_action_reply(story_action_error_reply(
                node_id,
                request_id,
                &action_id,
                StoryActionStatus::Unavailable,
            )));
        }
        None
    }

    /// Drains completed outbound [`StoryActionReply`] frames from the stories worker.
    #[must_use]
    pub(crate) fn take_action_replies(&self) -> Vec<StoryActionReply> {
        let Some(actions) = &self.actions else {
            return Vec::new();
        };
        actions.take_replies().into_iter().map(log_action_reply).collect()
    }

    /// Whether any outbound [`StoryActionReply`] frame is ready to flush.
    #[must_use]
    pub(crate) fn has_action_replies(&self) -> bool {
        self.actions.as_ref().is_some_and(StoryActionHandle::has_replies)
    }
}

fn collect_catalog_folders(
    catalog: Option<&SyncNodeCatalog>,
    req: &StoryActionRequest,
) -> (Option<PathBuf>, Vec<PathBuf>) {
    let Some(cat) = catalog else {
        return (None, Vec::new());
    };
    let mut active = Vec::new();
    for ws in &cat.workspaces {
        if !ws.cwd.is_empty() {
            active.push(PathBuf::from(&ws.cwd));
        }
    }
    for panel in &cat.panels {
        if let Some(dir) = &panel.file_working_dir {
            active.push(dir.clone());
        }
    }
    let requested_ws_id = match &req.action {
        Some(StoryActionKind::Start(start)) => start.workspace_id.as_str(),
        _ => "",
    };
    let ws_cwd = if requested_ws_id.is_empty() {
        cat.workspaces
            .iter()
            .find(|w| !w.cwd.is_empty())
            .map(|w| PathBuf::from(&w.cwd))
    } else {
        cat.workspaces
            .iter()
            .find(|w| w.workspace_id == requested_ws_id && !w.cwd.is_empty())
            .map(|w| PathBuf::from(&w.cwd))
    };
    (ws_cwd, active)
}

fn log_and_return(reply: StoryListReply) -> StoryListReply {
    tracing::debug!(
        op = "story_list",
        status = ?reply.status(),
        unchanged = reply.unchanged,
        truncated = reply.truncated,
        rows = reply.rows.len(),
        loose = reply.loose.len(),
        bytes = story_list_reply_encoded_len(&reply),
        "answered story list request"
    );
    reply
}

fn log_action_reply(reply: StoryActionReply) -> StoryActionReply {
    tracing::debug!(
        op = "story_action",
        status = ?reply.status(),
        has_story = !reply.story_id.is_empty(),
        has_panel = !reply.panel_id.is_empty(),
        "answered story action request"
    );
    reply
}

#[cfg(test)]
mod tests;
