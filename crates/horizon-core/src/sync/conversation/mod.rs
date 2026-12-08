//! Home conversation publisher and away conversation receiver state for `conversation-v1`.

mod publisher;
mod receiver;
#[cfg(test)]
mod tests;

pub(crate) use self::publisher::ConversationPublisher;
pub use self::publisher::{
    CONVERSATION_MIN_UPDATE_INTERVAL, MAX_CONVERSATION_REVISION_HISTORY, MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL,
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER,
};
pub use self::receiver::{
    DeltaApplyOutcome, RemoteConversationSnapshot, RemoteConversationState, RemoteConversationStatus,
};
