//! Wire validation, bounds, chunking, and embed lookup for `conversation-pictures-v1`.

use horizon_conversation::{AssetRef, Block, BlockBody, DocumentLimits, Embed, Node};

use super::has_conversation_epoch_capabilities;
use super::validate::{ensure, validate_panel_ids};
use crate::{
    CAPABILITY_CONVERSATION_PICTURES_V1, ConversationPictureCancel, ConversationPictureChunk,
    ConversationPictureFormat, ConversationPictureOutcome, ConversationPictureRequest, ProtocolValidationError,
};

use ProtocolValidationError as VErr;

/// Maximum longest side in pixels of a picture delivered over `conversation-pictures-v1`.
pub const CONVERSATION_PICTURE_MAX_SIDE: u32 = 1_600;

/// Hard maximum total encoded bytes of one re-encoded conversation picture (1.5 MiB).
pub const CONVERSATION_PICTURE_MAX_BYTES: usize = 1_572_864;

/// Maximum `data` payload bytes carried by a single `ConversationPictureChunk` frame (256 KiB).
pub const CONVERSATION_PICTURE_CHUNK_BYTES: usize = 262_144;

/// Maximum ordered chunks allowed for one conversation picture (`6 * 256 KiB = 1.5 MiB`).
pub const CONVERSATION_PICTURE_MAX_CHUNKS: u32 = 6;

/// Maximum original file width or height accepted on the wire (matches `horizon_core::picture::MAX_PICTURE_SIDE`).
pub const CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE: u32 = 16_384;

/// Maximum original file total pixel count (`width * height`, 64 megapixels).
pub const CONVERSATION_PICTURE_MAX_ORIGINAL_PIXELS: u64 = 64 * 1024 * 1024;

/// Maximum concurrent in-flight conversation picture requests per authenticated away device.
pub const CONVERSATION_PICTURE_MAX_IN_FLIGHT_PER_DEVICE: usize = 4;

/// Maximum conversation picture requests accepted per away device per rate-limit window.
pub const CONVERSATION_PICTURE_MAX_REQUESTS_PER_WINDOW: usize = 32;

/// Sliding rate-limit window in seconds for conversation picture requests.
pub const CONVERSATION_PICTURE_RATE_WINDOW_SECS: u64 = 10;

/// Maximum picture bytes relayed or served per second per authenticated away device (4 MiB/s).
pub const CONVERSATION_PICTURE_MAX_BYTES_PER_SEC_PER_DEVICE: usize = 4 * 1024 * 1024;

/// Seconds without an accepted picture part after which an away device drops a waiting request.
///
/// One part has up to 256 KiB, and this time is sufficient for it at 24 kbit/s.
pub const CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT_SECS: u64 = 100;

/// Maximum lifetime in seconds of a picture request on an away device, also while parts arrive.
pub const CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT_SECS: u64 = 20 * 60;

/// Seconds without an accepted picture part from the home after which the hub ends a relay.
pub const CONVERSATION_PICTURE_RELAY_IDLE_TIMEOUT_SECS: u64 = 120;

/// Maximum lifetime in seconds of a picture relay on the hub, also while parts arrive.
pub const CONVERSATION_PICTURE_RELAY_TOTAL_TIMEOUT_SECS: u64 = 21 * 60;

// The hub must not end a picture that the away device still waits for.
const _: () = {
    assert!(CONVERSATION_PICTURE_RELAY_IDLE_TIMEOUT_SECS > CONVERSATION_PICTURE_CLIENT_IDLE_TIMEOUT_SECS);
    assert!(CONVERSATION_PICTURE_RELAY_TOTAL_TIMEOUT_SECS > CONVERSATION_PICTURE_CLIENT_TOTAL_TIMEOUT_SECS);
};

/// Maximum cached re-encoded pictures held in RAM on the home workstation.
pub const CONVERSATION_PICTURE_CACHE_MAX_ENTRIES: usize = 32;

/// Maximum total bytes held in the home workstation's RAM picture cache (16 MiB).
pub const CONVERSATION_PICTURE_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Returns `true` when `capabilities` carries `conversation-v1`, `conversation-epoch-v1`,
/// and `conversation-pictures-v1`.
#[must_use]
pub fn has_conversation_pictures_capabilities<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut caps = Vec::new();
    let mut has_pics = false;
    for cap in capabilities {
        if cap.as_ref() == CAPABILITY_CONVERSATION_PICTURES_V1 {
            has_pics = true;
        }
        caps.push(cap);
    }
    has_pics && has_conversation_epoch_capabilities(caps)
}

/// Decides whether `conversation-pictures-v1` is usable on a connection.
#[must_use]
pub fn conversation_pictures_usable_on_connection<I, S>(peer_has_conversation: bool, welcome_capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    peer_has_conversation && has_conversation_pictures_capabilities(welcome_capabilities)
}

/// Validate and sanitize an inbound [`ConversationPictureRequest`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers, `request_id`, `stream_epoch`,
/// `revision`, or `embed_index` violate protocol bounds.
pub fn sanitize_conversation_picture_request(
    mut msg: ConversationPictureRequest,
) -> Result<ConversationPictureRequest, ProtocolValidationError> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_picture_request")?;
    ensure(
        msg.request_id > 0,
        VErr::InvalidPayload("conversation_picture_request.request_id"),
    )?;
    ensure(
        msg.stream_epoch > 0,
        VErr::InvalidPayload("conversation_picture_request.stream_epoch"),
    )?;
    ensure(
        msg.revision > 0,
        VErr::InvalidPayload("conversation_picture_request.revision"),
    )?;
    ensure(
        (msg.embed_index as usize) < DocumentLimits::MAX_EMBEDS_PER_BLOCK,
        VErr::CountExceeded(
            "conversation_picture_request.embed_index",
            msg.embed_index as usize,
            DocumentLimits::MAX_EMBEDS_PER_BLOCK.saturating_sub(1),
        ),
    )?;
    if msg.max_side > CONVERSATION_PICTURE_MAX_SIDE {
        msg.max_side = CONVERSATION_PICTURE_MAX_SIDE;
    }
    Ok(msg)
}

/// Validate and sanitize an inbound [`ConversationPictureChunk`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers, outcome, format, chunk sequence,
/// byte bounds, or pixel dimensions violate protocol bounds.
pub fn sanitize_conversation_picture_chunk(
    msg: ConversationPictureChunk,
) -> Result<ConversationPictureChunk, ProtocolValidationError> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_picture_chunk")?;
    ensure(
        msg.request_id > 0,
        VErr::InvalidPayload("conversation_picture_chunk.request_id"),
    )?;
    let outcome = ConversationPictureOutcome::try_from(msg.outcome).unwrap_or(ConversationPictureOutcome::Unspecified);
    ensure(
        outcome != ConversationPictureOutcome::Unspecified,
        VErr::InvalidPayload("conversation_picture_chunk.outcome"),
    )?;
    let format = ConversationPictureFormat::try_from(msg.format).unwrap_or(ConversationPictureFormat::Unspecified);

    if outcome != ConversationPictureOutcome::Ok {
        ensure(
            msg.seq == 0 && msg.last && msg.data.is_empty() && msg.total_bytes == 0,
            VErr::InvalidPayload("conversation_picture_chunk.error_shape"),
        )?;
        ensure(
            msg.original_width == 0
                && msg.original_height == 0
                && msg.encoded_width == 0
                && msg.encoded_height == 0
                && format == ConversationPictureFormat::Unspecified,
            VErr::InvalidPayload("conversation_picture_chunk.error_meta"),
        )?;
        return Ok(msg);
    }

    ensure(
        matches!(format, ConversationPictureFormat::Png | ConversationPictureFormat::Jpeg),
        VErr::InvalidPayload("conversation_picture_chunk.format"),
    )?;
    ensure(
        msg.seq < CONVERSATION_PICTURE_MAX_CHUNKS,
        VErr::CountExceeded(
            "conversation_picture_chunk.seq",
            msg.seq as usize,
            (CONVERSATION_PICTURE_MAX_CHUNKS - 1) as usize,
        ),
    )?;
    ensure(
        !msg.data.is_empty() && msg.data.len() <= CONVERSATION_PICTURE_CHUNK_BYTES,
        VErr::FieldTooLong("conversation_picture_chunk.data", CONVERSATION_PICTURE_CHUNK_BYTES),
    )?;
    let total = msg.total_bytes as usize;
    ensure(
        total > 0 && total <= CONVERSATION_PICTURE_MAX_BYTES,
        VErr::FieldTooLong("conversation_picture_chunk.total_bytes", CONVERSATION_PICTURE_MAX_BYTES),
    )?;
    ensure(
        msg.data.len() <= total,
        VErr::InvalidPayload("conversation_picture_chunk.data_exceeds_total"),
    )?;
    validate_picture_dims(
        msg.original_width,
        msg.original_height,
        CONVERSATION_PICTURE_MAX_ORIGINAL_SIDE,
        CONVERSATION_PICTURE_MAX_ORIGINAL_PIXELS,
        "conversation_picture_chunk.original_size",
    )?;
    validate_picture_dims(
        msg.encoded_width,
        msg.encoded_height,
        CONVERSATION_PICTURE_MAX_SIDE,
        u64::from(CONVERSATION_PICTURE_MAX_SIDE) * u64::from(CONVERSATION_PICTURE_MAX_SIDE),
        "conversation_picture_chunk.encoded_size",
    )?;
    Ok(msg)
}

fn validate_picture_dims(
    width: u32,
    height: u32,
    max_side: u32,
    max_pixels: u64,
    field: &'static str,
) -> Result<(), ProtocolValidationError> {
    ensure(
        width > 0 && height > 0 && width <= max_side && height <= max_side,
        VErr::InvalidPayload(field),
    )?;
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    ensure(pixels <= max_pixels, VErr::InvalidPayload(field))
}

/// Validate and sanitize an inbound [`ConversationPictureCancel`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers or `request_id` are invalid.
pub fn sanitize_conversation_picture_cancel(
    msg: ConversationPictureCancel,
) -> Result<ConversationPictureCancel, ProtocolValidationError> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_picture_cancel")?;
    ensure(
        msg.request_id > 0,
        VErr::InvalidPayload("conversation_picture_cancel.request_id"),
    )?;
    Ok(msg)
}

/// Construct a terminal error [`ConversationPictureChunk`] frame.
#[must_use]
pub fn conversation_picture_error_chunk(
    node_id: String,
    panel_id: String,
    request_id: u64,
    subscriber_id: u64,
    outcome: ConversationPictureOutcome,
) -> ConversationPictureChunk {
    ConversationPictureChunk {
        node_id,
        panel_id,
        request_id,
        subscriber_id,
        seq: 0,
        data: Vec::new(),
        last: true,
        total_bytes: 0,
        original_width: 0,
        original_height: 0,
        encoded_width: 0,
        encoded_height: 0,
        format: ConversationPictureFormat::Unspecified as i32,
        outcome: outcome as i32,
    }
}

/// Split encoded picture bytes into ordered [`ConversationPictureChunk`] frames bounded by
/// [`CONVERSATION_PICTURE_CHUNK_BYTES`] and [`CONVERSATION_PICTURE_MAX_CHUNKS`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if `bytes` is empty, exceeds [`CONVERSATION_PICTURE_MAX_BYTES`],
/// or dimensions/format are invalid.
#[allow(clippy::too_many_arguments)]
pub fn split_conversation_picture_chunks(
    node_id: &str,
    panel_id: &str,
    request_id: u64,
    subscriber_id: u64,
    original_size: [u32; 2],
    encoded_size: [u32; 2],
    format: ConversationPictureFormat,
    bytes: &[u8],
) -> Result<Vec<ConversationPictureChunk>, ProtocolValidationError> {
    validate_panel_ids(node_id, panel_id, "conversation_picture_chunk")?;
    ensure(
        request_id > 0,
        VErr::InvalidPayload("conversation_picture_chunk.request_id"),
    )?;
    ensure(
        !bytes.is_empty() && bytes.len() <= CONVERSATION_PICTURE_MAX_BYTES,
        VErr::FieldTooLong("conversation_picture_chunk.total_bytes", CONVERSATION_PICTURE_MAX_BYTES),
    )?;
    let total_bytes = u32::try_from(bytes.len())
        .map_err(|_| VErr::FieldTooLong("conversation_picture_chunk.total_bytes", CONVERSATION_PICTURE_MAX_BYTES))?;
    let slices: Vec<&[u8]> = bytes.chunks(CONVERSATION_PICTURE_CHUNK_BYTES).collect();
    ensure(
        slices.len() <= CONVERSATION_PICTURE_MAX_CHUNKS as usize,
        VErr::CountExceeded(
            "conversation_picture_chunk.chunks",
            slices.len(),
            CONVERSATION_PICTURE_MAX_CHUNKS as usize,
        ),
    )?;
    let mut out = Vec::with_capacity(slices.len());
    for (idx, slice) in slices.iter().enumerate() {
        let seq = u32::try_from(idx).unwrap_or(u32::MAX);
        let last = idx + 1 == slices.len();
        let chunk = sanitize_conversation_picture_chunk(ConversationPictureChunk {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            request_id,
            subscriber_id,
            seq,
            data: (*slice).to_vec(),
            last,
            total_bytes,
            original_width: original_size[0],
            original_height: original_size[1],
            encoded_width: encoded_size[0],
            encoded_height: encoded_size[1],
            format: format as i32,
            outcome: ConversationPictureOutcome::Ok as i32,
        })?;
        out.push(chunk);
    }
    Ok(out)
}

/// Find the `embed_index`-th [`Embed`] inside `block` in deterministic depth-first pre-order.
#[must_use]
pub fn find_block_embed_by_index(block: &Block, target_index: u32) -> Option<&Embed> {
    let (BlockBody::Person(nodes) | BlockBody::Agent(nodes)) = &block.body else {
        return None;
    };
    let mut current = 0u32;
    find_embed_in_nodes(nodes, target_index, &mut current)
}

fn find_embed_in_nodes<'a>(nodes: &'a [Node], target: u32, current: &mut u32) -> Option<&'a Embed> {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if *current == target {
                    return Some(embed);
                }
                *current = current.saturating_add(1);
            }
            Node::Quote(children) => {
                if let Some(found) = find_embed_in_nodes(children, target, current) {
                    return Some(found);
                }
            }
            Node::List { items, .. } => {
                for item in items {
                    if let Some(found) = find_embed_in_nodes(&item.nodes, target, current) {
                        return Some(found);
                    }
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
    None
}

/// Call `visit` with the `embed_index` and the [`Embed`] of every embed inside `block`, in the
/// order that [`find_block_embed_by_index`] counts.
pub fn for_each_block_embed<'a>(block: &'a Block, mut visit: impl FnMut(u32, &'a Embed)) {
    let (BlockBody::Person(nodes) | BlockBody::Agent(nodes)) = &block.body else {
        return;
    };
    let mut current = 0u32;
    visit_embeds_in_nodes(nodes, &mut current, &mut visit);
}

fn visit_embeds_in_nodes<'a>(nodes: &'a [Node], current: &mut u32, visit: &mut impl FnMut(u32, &'a Embed)) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                let index = *current;
                *current = current.saturating_add(1);
                visit(index, embed);
            }
            Node::Quote(children) => visit_embeds_in_nodes(children, current, visit),
            Node::List { items, .. } => {
                for item in items {
                    visit_embeds_in_nodes(&item.nodes, current, visit);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

/// Find the 0-based depth-first pre-order `embed_index` of the first [`Embed`] matching `asset`
/// inside `block`.
#[must_use]
pub fn find_embed_index_in_block(block: &Block, asset: &AssetRef) -> Option<u32> {
    let (BlockBody::Person(nodes) | BlockBody::Agent(nodes)) = &block.body else {
        return None;
    };
    let mut current = 0u32;
    find_asset_in_nodes(nodes, asset, &mut current)
}

fn find_asset_in_nodes(nodes: &[Node], asset: &AssetRef, current: &mut u32) -> Option<u32> {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                let idx = *current;
                *current = current.saturating_add(1);
                if &embed.asset == asset {
                    return Some(idx);
                }
            }
            Node::Quote(children) => {
                if let Some(found) = find_asset_in_nodes(children, asset, current) {
                    return Some(found);
                }
            }
            Node::List { items, .. } => {
                for item in items {
                    if let Some(found) = find_asset_in_nodes(&item.nodes, asset, current) {
                        return Some(found);
                    }
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{BlockId, EmbedKind, ListItem};

    use super::*;
    use crate::{
        CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1, EnvelopePayload, SyncEnvelope,
        decode_and_sanitize_envelope, encode_envelope,
    };

    #[test]
    fn conversation_picture_messages_roundtrip_and_validate() {
        let req = ConversationPictureRequest {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            subscriber_id: 0,
            stream_epoch: 99,
            revision: 3,
            block_id: 42,
            embed_index: 1,
            max_side: 1_200,
        };
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationPictureRequest(req.clone())),
        };
        let bytes = encode_envelope(&env).expect("encode request");
        assert_eq!(decode_and_sanitize_envelope(&bytes).expect("decode request"), env);

        let payload = vec![0xAB; CONVERSATION_PICTURE_CHUNK_BYTES + 128];
        let chunks = split_conversation_picture_chunks(
            "node-1",
            "panel-1",
            7,
            5,
            [3_200, 1_800],
            [1_600, 900],
            ConversationPictureFormat::Jpeg,
            &payload,
        )
        .expect("split chunks");
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].seq, 0);
        assert!(!chunks[0].last);
        assert_eq!(chunks[1].seq, 1);
        assert!(chunks[1].last);
        for chunk in chunks {
            let env = SyncEnvelope {
                payload: Some(EnvelopePayload::ConversationPictureChunk(chunk)),
            };
            let wire = encode_envelope(&env).expect("encode chunk");
            assert_eq!(decode_and_sanitize_envelope(&wire).expect("decode chunk"), env);
        }

        let cancel = ConversationPictureCancel {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            subscriber_id: 0,
        };
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::ConversationPictureCancel(cancel)),
        };
        let wire = encode_envelope(&env).expect("encode cancel");
        assert_eq!(decode_and_sanitize_envelope(&wire).expect("decode cancel"), env);
    }

    #[test]
    fn conversation_picture_validation_rejects_bad_bounds_and_errors() {
        let mut req = ConversationPictureRequest {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            subscriber_id: 0,
            stream_epoch: 1,
            revision: 1,
            block_id: 1,
            embed_index: 0,
            max_side: 99_999,
        };
        let sanitized = sanitize_conversation_picture_request(req.clone()).expect("clamps max_side");
        assert_eq!(sanitized.max_side, CONVERSATION_PICTURE_MAX_SIDE);

        req.request_id = 0;
        assert!(sanitize_conversation_picture_request(req.clone()).is_err());
        req.request_id = 1;
        req.stream_epoch = 0;
        assert!(sanitize_conversation_picture_request(req.clone()).is_err());
        req.stream_epoch = 1;
        req.embed_index = 16;
        assert!(sanitize_conversation_picture_request(req).is_err());

        let err_chunk = conversation_picture_error_chunk(
            "node-1".into(),
            "panel-1".into(),
            1,
            0,
            ConversationPictureOutcome::NotAllowed,
        );
        assert!(sanitize_conversation_picture_chunk(err_chunk.clone()).is_ok());

        let mut bad_err = err_chunk;
        bad_err.data = vec![1, 2, 3];
        assert!(sanitize_conversation_picture_chunk(bad_err).is_err());

        assert!(
            split_conversation_picture_chunks(
                "node-1",
                "panel-1",
                1,
                0,
                [100, 100],
                [100, 100],
                ConversationPictureFormat::Png,
                &vec![0u8; CONVERSATION_PICTURE_MAX_BYTES + 1],
            )
            .is_err()
        );
    }

    #[test]
    fn conversation_picture_capability_negotiation_requires_all_three_tokens() {
        let missing_pics: &[&str] = &[CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_EPOCH_V1];
        let missing_epoch: &[&str] = &[CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_PICTURES_V1];
        let all_three: &[&str] = &[
            CAPABILITY_CONVERSATION_V1,
            CAPABILITY_CONVERSATION_EPOCH_V1,
            CAPABILITY_CONVERSATION_PICTURES_V1,
        ];
        assert!(!has_conversation_pictures_capabilities(missing_pics));
        assert!(!has_conversation_pictures_capabilities(missing_epoch));
        assert!(has_conversation_pictures_capabilities(all_three));
        assert!(!conversation_pictures_usable_on_connection(false, all_three));
        assert!(conversation_pictures_usable_on_connection(true, all_three));
    }

    #[test]
    fn embed_index_lookup_matches_dfs_order() {
        let a = AssetRef::new("a.png");
        let b = AssetRef::new("b.png");
        let c = AssetRef::new("c.png");
        let block = Block {
            id: BlockId::new(10),
            body: BlockBody::Agent(vec![
                Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: a.clone(),
                    width: 0,
                    height: 0,
                    fallback: String::new(),
                }),
                Node::Quote(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: b.clone(),
                    width: 0,
                    height: 0,
                    fallback: String::new(),
                })]),
                Node::List {
                    ordered: false,
                    start: 1,
                    items: vec![ListItem {
                        task: None,
                        nodes: vec![Node::Embed(Embed {
                            kind: EmbedKind::Image,
                            asset: c.clone(),
                            width: 0,
                            height: 0,
                            fallback: String::new(),
                        })],
                    }],
                },
            ]),
        };
        assert_eq!(find_embed_index_in_block(&block, &a), Some(0));
        assert_eq!(find_embed_index_in_block(&block, &b), Some(1));
        assert_eq!(find_embed_index_in_block(&block, &c), Some(2));
        assert_eq!(find_block_embed_by_index(&block, 0).map(|e| &e.asset), Some(&a));
        assert_eq!(find_block_embed_by_index(&block, 1).map(|e| &e.asset), Some(&b));
        assert_eq!(find_block_embed_by_index(&block, 2).map(|e| &e.asset), Some(&c));
        assert!(find_block_embed_by_index(&block, 3).is_none());

        let mut visited = Vec::new();
        for_each_block_embed(&block, |index, embed| visited.push((index, &embed.asset)));
        assert_eq!(visited, vec![(0, &a), (1, &b), (2, &c)]);
        for (index, asset) in visited {
            assert_eq!(find_block_embed_by_index(&block, index).map(|e| &e.asset), Some(asset));
        }
    }
}
