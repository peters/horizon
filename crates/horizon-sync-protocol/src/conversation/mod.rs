//! Wire validation, bounds, and model conversions for the `conversation-v1` capability.
//!
//! All structural document limits come directly from [`horizon_conversation::DocumentLimits`]
//! (no copied literals).

mod chunks;
mod convert;
mod files;
mod history;
mod join;
mod pictures;
mod validate;

pub use self::chunks::{
    ConversationFullReassembler, ConversationRunNumbers, conversation_delta_from_diff,
    conversation_delta_with_prompt_suggestion, conversation_full_chunks_from_document,
    conversation_full_chunks_with_prompt_suggestion,
};
pub use self::convert::{
    conversation_block_from_model, conversation_block_into_model, conversation_block_to_model,
    conversation_status_from_model, conversation_status_into_model, conversation_status_to_model,
};
pub use self::files::{
    CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES, MAX_CONVERSATION_FILE_BYTES, MAX_CONVERSATION_FILE_CHUNK_BYTES,
    MAX_CONVERSATION_FILE_CHUNKS, MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES, conversation_file_error_chunk,
    conversation_file_too_large_chunk, conversation_files_usable_on_connection, has_conversation_files_capabilities,
    sanitize_conversation_file_cancel, sanitize_conversation_file_chunk, sanitize_conversation_file_chunk_ack,
    sanitize_conversation_file_request,
};
pub use self::history::{
    AssembledConversationHistoryPage, CONVERSATION_HISTORY_MAX_ROWS, CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS,
    ConversationHistoryPageReassembler, conversation_history_error_page, conversation_history_page_chunks_from_blocks,
    conversation_history_usable_on_connection, has_conversation_history_capabilities,
    sanitize_conversation_history_page, sanitize_conversation_history_request,
};
pub use self::join::join_conversation_deltas;
pub use self::pictures::{
    CONVERSATION_PICTURE_CACHE_MAX_BYTES, CONVERSATION_PICTURE_CACHE_MAX_ENTRIES, CONVERSATION_PICTURE_CHUNK_BYTES,
    CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT_SECS, CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT_SECS,
    CONVERSATION_PICTURE_MAX_BYTES, CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE, CONVERSATION_PICTURE_MAX_CHUNKS,
    CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE, CONVERSATION_PICTURE_MAX_ORIGINAL_PIXELS,
    CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE, CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW,
    CONVERSATION_PICTURE_MAX_SIDE, CONVERSATION_PICTURE_RATE_WINDOW_SECS, CONVERSATION_PICTURE_RELAY_IDLE_TIMEOUT_SECS,
    CONVERSATION_PICTURE_RELAY_TOTAL_TIMEOUT_SECS, conversation_picture_error_chunk,
    conversation_pictures_usable_on_connection, find_block_embed_by_index, find_embed_index_in_block,
    for_each_block_embed, has_conversation_pictures_capabilities, sanitize_conversation_picture_cancel,
    sanitize_conversation_picture_chunk, sanitize_conversation_picture_request, split_conversation_picture_chunks,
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

/// Room for conversation documents that wait in RAM for one away session in the hub. One document
/// is up to [`MAX_CONVERSATION_FULL_CHUNKS`] envelopes.
pub const MAX_CONVERSATION_OUTBOUND_QUEUE_PER_SESSION: usize = 32;

/// Returns `true` when `capabilities` carries both [`crate::CAPABILITY_CONVERSATION_V1`] and
/// [`crate::CAPABILITY_CONVERSATION_EPOCH_V1`].
#[must_use]
pub fn has_conversation_epoch_capabilities<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut has_v1 = false;
    let mut has_epoch = false;
    for cap in capabilities {
        match cap.as_ref() {
            crate::CAPABILITY_CONVERSATION_V1 => has_v1 = true,
            crate::CAPABILITY_CONVERSATION_EPOCH_V1 => has_epoch = true,
            _ => {}
        }
        if has_v1 && has_epoch {
            return true;
        }
    }
    false
}

/// Decides whether the epoch-aware conversation stream is usable on a connection.
///
/// Both the local peer (`peer_has_conversation`) and the hub's `Welcome.capabilities` must carry
/// [`crate::CAPABILITY_CONVERSATION_V1`] and [`crate::CAPABILITY_CONVERSATION_EPOCH_V1`].
/// A hub that advertises only `conversation-v1` (without `conversation-epoch-v1`) strips unknown
/// `stream_epoch` fields when re-encoding, so both home and away fall back to the terminal mirror
/// and emit zero conversation frames.
#[must_use]
pub fn conversation_usable_on_connection<I, S>(peer_has_conversation: bool, welcome_capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    peer_has_conversation && has_conversation_epoch_capabilities(welcome_capabilities)
}
