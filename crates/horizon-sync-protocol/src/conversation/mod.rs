//! Wire validation, bounds, and model conversions for the `conversation-v1` capability.
//!
//! All structural document limits come directly from [`horizon_conversation::DocumentLimits`]
//! (no copied literals).

mod chunks;
mod convert;
mod validate;

pub use self::chunks::{
    ConversationFullReassembler, conversation_delta_from_diff, conversation_full_chunks_from_document,
};
pub use self::convert::{
    conversation_block_from_model, conversation_block_into_model, conversation_block_to_model,
    conversation_status_from_model, conversation_status_into_model, conversation_status_to_model,
};
pub use self::validate::{
    sanitize_conversation_delta, sanitize_conversation_fallback, sanitize_conversation_full,
    sanitize_conversation_resync, sanitize_conversation_subscribe, sanitize_conversation_unsubscribe,
};

/// Maximum encoded protobuf byte length for a single `ConversationFull` or `ConversationDelta` message.
///
/// Well below [`crate::MAX_FRAME_BYTES`] (1 MiB). Documents whose full encoding exceeds this limit
/// are split across ordered `ConversationFull` chunks up to [`MAX_CONVERSATION_FULL_CHUNKS`].
pub const MAX_CONVERSATION_MESSAGE_BYTES: usize = 524_288;

/// Maximum number of ordered chunks allowed for one chunked `ConversationFull` document.
pub const MAX_CONVERSATION_FULL_CHUNKS: u32 = 16;

/// Maximum cumulative encoded bytes accepted across all chunks of one `ConversationFull` document.
pub const MAX_CONVERSATION_FULL_BYTES: usize = MAX_CONVERSATION_MESSAGE_BYTES * MAX_CONVERSATION_FULL_CHUNKS as usize;

/// Maximum concurrent panel conversation subscriptions per away device.
pub const MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE: usize = crate::MAX_SUBSCRIBED_PANELS;

/// Maximum conversation document updates emitted per second per panel per subscriber.
pub const MAX_CONVERSATION_UPDATES_PER_SEC: u32 = 10;

/// Minimum interval in milliseconds between conversation updates for one `(panel, subscriber)`.
pub const CONVERSATION_MIN_UPDATE_INTERVAL_MS: u64 = 1_000 / MAX_CONVERSATION_UPDATES_PER_SEC as u64;

/// Maximum conversation control messages (subscribe, unsubscribe, resync) accepted per device
/// inside [`CONVERSATION_CONTROL_RATE_WINDOW_SECS`].
pub const MAX_CONVERSATION_CONTROL_RATE_PER_WINDOW: usize = 128;

/// Sliding rate-limit window in seconds for conversation control messages on the hub.
pub const CONVERSATION_CONTROL_RATE_WINDOW_SECS: u64 = 10;

/// Maximum queued RAM-only conversation envelopes buffered per away session in the hub.
pub const MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION: usize = 32;
