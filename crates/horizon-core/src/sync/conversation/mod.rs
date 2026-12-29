//! Home conversation publisher and away conversation receiver state for `conversation-v1`.

mod document_size;
mod files;
mod pictures;
mod publisher;
mod receiver;
#[cfg(test)]
mod tests;

pub(crate) use self::files::refused_canonical_path_group;
#[cfg(test)]
pub(crate) use self::publisher::sent_file_fixture;
pub use self::publisher::{
    CONVERSATION_MIN_UPDATE_INTERVAL, MAX_CONVERSATION_REVISION_HISTORY, MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL,
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER,
};
pub(crate) use self::publisher::{ConversationPublisher, agent_kind_from_sync_panel};
pub use self::receiver::{
    DeltaApplyOutcome, RemoteConversationSnapshot, RemoteConversationState, RemoteConversationStatus,
};
