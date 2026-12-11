//! Wire validation, bounds, and error constructors for `conversation-files-v1`.

use horizon_conversation::DocumentLimits;

use super::has_conversation_epoch_capabilities;
use super::validate::{ensure, validate_panel_ids};
use crate::{
    CAPABILITY_CONVERSATION_FILES_V1, ConversationFileCancel, ConversationFileChunk, ConversationFileChunkAck,
    ConversationFileOutcome, ConversationFileRequest, ProtocolValidationError,
};

use ProtocolValidationError as VErr;

/// Hard maximum size in bytes of one agent-sent file delivered over `conversation-files-v1` (256 MiB).
pub const MAX_CONVERSATION_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Maximum `data` payload bytes carried by a single `ConversationFileChunk` frame (256 KiB).
pub const MAX_CONVERSATION_FILE_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum ordered chunks allowed for one agent-sent file (`1024 * 256 KiB = 256 MiB`).
pub const MAX_CONVERSATION_FILE_CHUNKS: u32 = 1_024;

/// Maximum file size in bytes that an away desktop saves automatically (25 MiB).
pub const CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES: u64 = 25 * 1024 * 1024;

/// Maximum `total_size` value allowed on a `TOO_LARGE` `ConversationFileChunk`.
///
/// Senders clamp real file sizes above [`MAX_CONVERSATION_FILE_BYTES`] to
/// `MAX_CONVERSATION_FILE_BYTES + 1`; any larger value is rejected by the sanitizer.
pub const MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES: u64 = MAX_CONVERSATION_FILE_BYTES + 1;

/// Returns `true` when `capabilities` carries `conversation-v1`, `conversation-epoch-v1`,
/// and `conversation-files-v1`.
#[must_use]
pub fn has_conversation_files_capabilities<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut caps = Vec::new();
    let mut has_files = false;
    for cap in capabilities {
        if cap.as_ref() == CAPABILITY_CONVERSATION_FILES_V1 {
            has_files = true;
        }
        caps.push(cap);
    }
    has_files && has_conversation_epoch_capabilities(caps)
}

/// Decides whether `conversation-files-v1` is usable on a connection.
#[must_use]
pub fn conversation_files_usable_on_connection<I, S>(peer_has_conversation: bool, welcome_capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    peer_has_conversation && has_conversation_files_capabilities(welcome_capabilities)
}

/// Validate and sanitize an inbound [`ConversationFileRequest`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers, `request_id`, `stream_epoch`,
/// `revision`, `embed_index`, or `max_bytes` violate protocol bounds.
pub fn sanitize_conversation_file_request(
    msg: ConversationFileRequest,
) -> Result<ConversationFileRequest, ProtocolValidationError> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_file_request")?;
    ensure(
        msg.request_id > 0,
        VErr::InvalidPayload("conversation_file_request.request_id"),
    )?;
    ensure(
        msg.stream_epoch > 0,
        VErr::InvalidPayload("conversation_file_request.stream_epoch"),
    )?;
    ensure(
        msg.revision > 0,
        VErr::InvalidPayload("conversation_file_request.revision"),
    )?;
    ensure(
        (msg.embed_index as usize) < DocumentLimits::MAX_EMBEDS_PER_BLOCK,
        VErr::CountExceeded(
            "conversation_file_request.embed_index",
            msg.embed_index as usize,
            DocumentLimits::MAX_EMBEDS_PER_BLOCK.saturating_sub(1),
        ),
    )?;
    ensure(
        msg.max_bytes > 0,
        VErr::InvalidPayload("conversation_file_request.max_bytes"),
    )?;
    Ok(msg)
}

/// Validate and sanitize an inbound [`ConversationFileChunk`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers, outcome, sequence number,
/// payload length, or `total_size` violate protocol bounds.
pub fn sanitize_conversation_file_chunk(
    msg: ConversationFileChunk,
) -> Result<ConversationFileChunk, ProtocolValidationError> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_file_chunk")?;
    ensure(
        msg.request_id > 0,
        VErr::InvalidPayload("conversation_file_chunk.request_id"),
    )?;
    let outcome = ConversationFileOutcome::try_from(msg.outcome)
        .map_err(|_| VErr::InvalidPayload("conversation_file_chunk.outcome"))?;
    ensure(
        outcome != ConversationFileOutcome::Unspecified,
        VErr::InvalidPayload("conversation_file_chunk.outcome"),
    )?;

    if outcome != ConversationFileOutcome::Ok {
        ensure(
            msg.seq == 0 && msg.last && msg.data.is_empty(),
            VErr::InvalidPayload("conversation_file_chunk.error_shape"),
        )?;
        if outcome == ConversationFileOutcome::TooLarge {
            ensure(
                msg.total_size <= MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES,
                VErr::InvalidPayload("conversation_file_chunk.total_size"),
            )?;
        } else {
            ensure(
                msg.total_size == 0,
                VErr::InvalidPayload("conversation_file_chunk.total_size"),
            )?;
        }
        return Ok(msg);
    }

    ensure(
        msg.seq < MAX_CONVERSATION_FILE_CHUNKS,
        VErr::CountExceeded(
            "conversation_file_chunk.seq",
            msg.seq as usize,
            (MAX_CONVERSATION_FILE_CHUNKS - 1) as usize,
        ),
    )?;
    if msg.total_size == 0 {
        // An empty file is exactly one frame: the first, the last, with no bytes.
        ensure(
            msg.seq == 0 && msg.last && msg.data.is_empty(),
            VErr::InvalidPayload("conversation_file_chunk.empty_file_shape"),
        )?;
        return Ok(msg);
    }
    ensure(
        !msg.data.is_empty(),
        VErr::InvalidPayload("conversation_file_chunk.data"),
    )?;
    ensure(
        msg.data.len() <= MAX_CONVERSATION_FILE_CHUNK_BYTES,
        VErr::FieldTooLong("conversation_file_chunk.data", MAX_CONVERSATION_FILE_CHUNK_BYTES),
    )?;
    ensure(
        msg.total_size <= MAX_CONVERSATION_FILE_BYTES,
        VErr::InvalidPayload("conversation_file_chunk.total_size"),
    )?;
    ensure(
        (msg.data.len() as u64) <= msg.total_size,
        VErr::InvalidPayload("conversation_file_chunk.data_exceeds_total"),
    )?;
    Ok(msg)
}

/// Validate and sanitize an inbound [`ConversationFileChunkAck`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers, `request_id`, or `seq` violate protocol bounds.
pub fn sanitize_conversation_file_chunk_ack(
    msg: ConversationFileChunkAck,
) -> Result<ConversationFileChunkAck, ProtocolValidationError> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_file_chunk_ack")?;
    ensure(
        msg.request_id > 0,
        VErr::InvalidPayload("conversation_file_chunk_ack.request_id"),
    )?;
    ensure(
        msg.seq < MAX_CONVERSATION_FILE_CHUNKS,
        VErr::CountExceeded(
            "conversation_file_chunk_ack.seq",
            msg.seq as usize,
            (MAX_CONVERSATION_FILE_CHUNKS - 1) as usize,
        ),
    )?;
    Ok(msg)
}

/// Validate and sanitize an inbound [`ConversationFileCancel`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers or `request_id` are invalid.
pub fn sanitize_conversation_file_cancel(
    msg: ConversationFileCancel,
) -> Result<ConversationFileCancel, ProtocolValidationError> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_file_cancel")?;
    ensure(
        msg.request_id > 0,
        VErr::InvalidPayload("conversation_file_cancel.request_id"),
    )?;
    Ok(msg)
}

/// Construct a terminal error [`ConversationFileChunk`] frame with `total_size = 0`.
#[must_use]
pub fn conversation_file_error_chunk(
    node_id: String,
    panel_id: String,
    request_id: u64,
    subscriber_id: u64,
    outcome: ConversationFileOutcome,
) -> ConversationFileChunk {
    ConversationFileChunk {
        node_id,
        panel_id,
        request_id,
        subscriber_id,
        seq: 0,
        data: Vec::new(),
        last: true,
        total_size: 0,
        outcome: outcome as i32,
    }
}

/// Construct a terminal `TOO_LARGE` [`ConversationFileChunk`] frame carrying the real file size
/// clamped to [`MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES`].
#[must_use]
pub fn conversation_file_too_large_chunk(
    node_id: String,
    panel_id: String,
    request_id: u64,
    subscriber_id: u64,
    actual_size: u64,
) -> ConversationFileChunk {
    ConversationFileChunk {
        node_id,
        panel_id,
        request_id,
        subscriber_id,
        seq: 0,
        data: Vec::new(),
        last: true,
        total_size: actual_size.min(MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES),
        outcome: ConversationFileOutcome::TooLarge as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1, EnvelopePayload, SyncEnvelope,
        decode_and_sanitize_envelope, encode_envelope,
    };

    fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, crate::WireCodecError> {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
        let env = decode_and_sanitize_envelope(&bytes)?;
        Ok(env.payload.expect("payload"))
    }

    fn valid_request() -> ConversationFileRequest {
        ConversationFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            subscriber_id: 3,
            stream_epoch: 11,
            revision: 4,
            block_id: 2,
            embed_index: 0,
            max_bytes: CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES,
        }
    }

    fn valid_ok_chunk() -> ConversationFileChunk {
        ConversationFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            subscriber_id: 3,
            seq: 0,
            data: vec![b'a', b'b', b'c'],
            last: true,
            total_size: 3,
            outcome: ConversationFileOutcome::Ok as i32,
        }
    }

    fn valid_ack() -> ConversationFileChunkAck {
        ConversationFileChunkAck {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            subscriber_id: 3,
            seq: 0,
        }
    }

    fn valid_cancel() -> ConversationFileCancel {
        ConversationFileCancel {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            subscriber_id: 3,
        }
    }

    #[test]
    fn conversation_file_messages_roundtrip_through_envelope() {
        let req = valid_request();
        assert_eq!(
            roundtrip(EnvelopePayload::ConversationFileRequest(req.clone())).expect("req"),
            EnvelopePayload::ConversationFileRequest(req)
        );
        let chunk = valid_ok_chunk();
        assert_eq!(
            roundtrip(EnvelopePayload::ConversationFileChunk(chunk.clone())).expect("chunk"),
            EnvelopePayload::ConversationFileChunk(chunk)
        );
        let ack = valid_ack();
        assert_eq!(
            roundtrip(EnvelopePayload::ConversationFileChunkAck(ack.clone())).expect("ack"),
            EnvelopePayload::ConversationFileChunkAck(ack)
        );
        let cancel = valid_cancel();
        assert_eq!(
            roundtrip(EnvelopePayload::ConversationFileCancel(cancel.clone())).expect("cancel"),
            EnvelopePayload::ConversationFileCancel(cancel)
        );
    }

    #[test]
    fn conversation_file_request_sanitizer_enforces_all_bounds() {
        let mut at_embed_limit = valid_request();
        at_embed_limit.embed_index = u32::try_from(DocumentLimits::MAX_EMBEDS_PER_BLOCK - 1).expect("u32");
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(at_embed_limit)).is_ok());

        let mut over_embed_limit = valid_request();
        over_embed_limit.embed_index = u32::try_from(DocumentLimits::MAX_EMBEDS_PER_BLOCK).expect("u32");
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(over_embed_limit)).is_err());

        let mut zero_max = valid_request();
        zero_max.max_bytes = 0;
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(zero_max)).is_err());

        // A request above the hard limit is valid on the wire; the home clamps it.
        let mut above_hard_limit = valid_request();
        above_hard_limit.max_bytes = MAX_CONVERSATION_FILE_BYTES + 1024;
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(above_hard_limit)).is_ok());

        let mut zero_request_id = valid_request();
        zero_request_id.request_id = 0;
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(zero_request_id)).is_err());
        let mut zero_epoch = valid_request();
        zero_epoch.stream_epoch = 0;
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(zero_epoch)).is_err());

        let mut zero_rev = valid_request();
        zero_rev.revision = 0;
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(zero_rev)).is_err());

        let mut bad_id = valid_request();
        bad_id.node_id = String::new();
        assert!(roundtrip(EnvelopePayload::ConversationFileRequest(bad_id)).is_err());
    }

    #[test]
    fn conversation_file_ok_chunk_sanitizer_enforces_exact_edges() {
        // Exactly at max seq, max chunk bytes, and max total_size passes.
        let at_limit = ConversationFileChunk {
            seq: MAX_CONVERSATION_FILE_CHUNKS - 1,
            data: vec![0x42; MAX_CONVERSATION_FILE_CHUNK_BYTES],
            last: true,
            total_size: MAX_CONVERSATION_FILE_BYTES,
            ..valid_ok_chunk()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(at_limit)).is_ok());

        // One above max seq fails.
        let seq_over = ConversationFileChunk {
            seq: MAX_CONVERSATION_FILE_CHUNKS,
            ..valid_ok_chunk()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(seq_over)).is_err());

        // One above max chunk bytes fails.
        let data_over = ConversationFileChunk {
            data: vec![0x42; MAX_CONVERSATION_FILE_CHUNK_BYTES + 1],
            total_size: MAX_CONVERSATION_FILE_BYTES,
            ..valid_ok_chunk()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(data_over)).is_err());

        // Empty data on an OK chunk of a file that has bytes fails.
        let empty_data = ConversationFileChunk {
            data: Vec::new(),
            ..valid_ok_chunk()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(empty_data)).is_err());

        // An empty file is one frame: sequence 0, last, no bytes, total_size 0.
        let empty_file = ConversationFileChunk {
            seq: 0,
            data: Vec::new(),
            last: true,
            total_size: 0,
            ..valid_ok_chunk()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(empty_file.clone())).is_ok());

        // Zero total_size with bytes, with a later sequence number, or without `last` fails.
        let zero_total_with_data = ConversationFileChunk {
            data: vec![1],
            ..empty_file.clone()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(zero_total_with_data)).is_err());
        let zero_total_later_seq = ConversationFileChunk {
            seq: 1,
            ..empty_file.clone()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(zero_total_later_seq)).is_err());
        let zero_total_not_last = ConversationFileChunk {
            last: false,
            ..empty_file
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(zero_total_not_last)).is_err());

        // One above max total_size on OK chunk fails.
        let total_over = ConversationFileChunk {
            total_size: MAX_CONVERSATION_FILE_BYTES + 1,
            ..valid_ok_chunk()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(total_over)).is_err());

        // Data larger than total_size fails.
        let data_gt_total = ConversationFileChunk {
            data: vec![1, 2, 3, 4],
            total_size: 3,
            ..valid_ok_chunk()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(data_gt_total)).is_err());
    }

    #[test]
    fn conversation_file_error_chunk_sanitizer_enforces_shape_and_too_large_clamp() {
        for outcome in [
            ConversationFileOutcome::NotAllowed,
            ConversationFileOutcome::NotFound,
            ConversationFileOutcome::NotASentFile,
            ConversationFileOutcome::Refused,
            ConversationFileOutcome::Unavailable,
            ConversationFileOutcome::RateLimited,
            ConversationFileOutcome::TimedOut,
        ] {
            let err = conversation_file_error_chunk("home-1".into(), "panel-1".into(), 5, 2, outcome);
            assert!(roundtrip(EnvelopePayload::ConversationFileChunk(err.clone())).is_ok());

            let mut with_total = err.clone();
            with_total.total_size = 1;
            assert!(roundtrip(EnvelopePayload::ConversationFileChunk(with_total)).is_err());

            let mut with_data = err.clone();
            with_data.data = vec![1];
            assert!(roundtrip(EnvelopePayload::ConversationFileChunk(with_data)).is_err());

            let mut with_seq = err.clone();
            with_seq.seq = 1;
            assert!(roundtrip(EnvelopePayload::ConversationFileChunk(with_seq)).is_err());

            let mut not_last = err;
            not_last.last = false;
            assert!(roundtrip(EnvelopePayload::ConversationFileChunk(not_last)).is_err());
        }

        // TOO_LARGE allows 0, real size up to hard limit + 1, and clamps via constructor.
        let clamped =
            conversation_file_too_large_chunk("home-1".into(), "panel-1".into(), 5, 2, MAX_CONVERSATION_FILE_BYTES * 2);
        assert_eq!(clamped.total_size, MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES);
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(clamped)).is_ok());

        let too_large_zero = conversation_file_too_large_chunk("home-1".into(), "panel-1".into(), 5, 2, 0);
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(too_large_zero)).is_ok());

        let mut too_large_over_clamp =
            conversation_file_too_large_chunk("home-1".into(), "panel-1".into(), 5, 2, MAX_CONVERSATION_FILE_BYTES);
        too_large_over_clamp.total_size = MAX_CONVERSATION_FILE_TOO_LARGE_REPORTED_BYTES + 1;
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(too_large_over_clamp)).is_err());

        // Unspecified and unknown outcome values are protocol errors.
        let mut unspecified = valid_ok_chunk();
        unspecified.outcome = ConversationFileOutcome::Unspecified as i32;
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(unspecified)).is_err());

        let mut unknown = valid_ok_chunk();
        unknown.outcome = 999;
        assert!(roundtrip(EnvelopePayload::ConversationFileChunk(unknown)).is_err());
    }

    #[test]
    fn conversation_file_ack_and_cancel_sanitizers_enforce_bounds() {
        let at_seq = ConversationFileChunkAck {
            seq: MAX_CONVERSATION_FILE_CHUNKS - 1,
            ..valid_ack()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunkAck(at_seq)).is_ok());

        let over_seq = ConversationFileChunkAck {
            seq: MAX_CONVERSATION_FILE_CHUNKS,
            ..valid_ack()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunkAck(over_seq)).is_err());

        let zero_req = ConversationFileChunkAck {
            request_id: 0,
            ..valid_ack()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileChunkAck(zero_req)).is_err());

        let zero_cancel = ConversationFileCancel {
            request_id: 0,
            ..valid_cancel()
        };
        assert!(roundtrip(EnvelopePayload::ConversationFileCancel(zero_cancel)).is_err());
    }

    #[test]
    fn conversation_files_capability_requires_conversation_and_epoch() {
        let all = [
            CAPABILITY_CONVERSATION_V1,
            CAPABILITY_CONVERSATION_EPOCH_V1,
            CAPABILITY_CONVERSATION_FILES_V1,
        ];
        assert!(has_conversation_files_capabilities(all));
        assert!(conversation_files_usable_on_connection(true, all));
        assert!(!conversation_files_usable_on_connection(false, all));
        assert!(!has_conversation_files_capabilities([
            CAPABILITY_CONVERSATION_V1,
            CAPABILITY_CONVERSATION_FILES_V1,
        ]));
        assert!(!has_conversation_files_capabilities([
            CAPABILITY_CONVERSATION_V1,
            CAPABILITY_CONVERSATION_EPOCH_V1,
        ]));
    }
}
