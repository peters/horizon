//! Home-side `stories-v1` service answering [`StoryListRequest`] from an
//! in-memory [`StoryFeedReader`].
//!
//! This service never opens `stories.sqlite` and never blocks the publisher
//! loop. Logs record operation, status, row/loose counts, flags, and encoded
//! byte size only; never story titles, words, folders, or panel names.

use horizon_sync_protocol::{
    StoryListReply, StoryListRequest, StoryListStatus, build_fitted_story_list_reply, story_list_error_reply,
    story_list_reply_encoded_len,
};

use crate::stories::{StoryFeed, StoryFeedReader, StoryFeedState, StoryPrSnapshotMeta};

/// Answers [`StoryListRequest`] on the publisher thread from the latest
/// wire-ready snapshot produced by the stories worker.
#[derive(Default)]
pub(crate) struct StoriesNodeService {
    reader: Option<StoryFeedReader>,
}

impl StoriesNodeService {
    /// Creates a service backed by `feed`, registering as an active reader
    /// while this service lives.
    #[must_use]
    pub(crate) fn new(feed: Option<StoryFeed>) -> Self {
        Self {
            reader: feed.map(|f| f.open_reader()),
        }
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

#[cfg(test)]
mod tests;
