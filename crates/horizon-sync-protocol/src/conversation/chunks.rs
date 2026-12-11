use std::collections::HashSet;

use horizon_conversation::{AssetRef, Block, BlockDelta, ConversationDocument, DocumentLimits};
use prost::Message as _;

use super::convert::{
    conversation_block_from_model, conversation_block_into_model, conversation_status_from_model,
    conversation_status_into_model,
};
use super::validate::{
    check_bytes, check_count, ensure, sanitize_block, sanitize_conversation_full_with_stats, validate_agent_sent_files,
    validate_panel_ids,
};
use super::{MAX_CONVERSATION_FULL_BYTES, MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_MESSAGE_BYTES};
use crate::{
    ConversationAgentSentFiles, ConversationBlock, ConversationDelta, ConversationFull, ProtocolValidationError,
};

use ProtocolValidationError as VErr;

const CONVERSATION_FULL_CHUNK_INDEX_TAG: u32 = 5;
const CONVERSATION_FULL_BLOCKS_TAG: u32 = 8;
const CONVERSATION_FULL_AGENT_SENT_FILES_TAG: u32 = 11;
const CONVERSATION_DELTA_UPSERT_BLOCKS_TAG: u32 = 7;

fn encoded_block_field_len(tag: u32, block: &ConversationBlock) -> usize {
    let len = block.encoded_len();
    prost::encoding::key_len(tag) + prost::encoding::encoded_len_varint(len as u64) + len
}

fn encoded_agent_sent_files_len(files: &[String]) -> usize {
    files.iter().fold(0usize, |acc, path| {
        let len = path.len();
        acc.saturating_add(
            prost::encoding::key_len(CONVERSATION_FULL_AGENT_SENT_FILES_TAG)
                + prost::encoding::encoded_len_varint(len as u64)
                + len,
        )
    })
}

fn chunk_header_len(chunk0_header_len: usize, chunk_index: u32) -> usize {
    if chunk_index == 0 {
        chunk0_header_len
    } else {
        chunk0_header_len
            + prost::encoding::key_len(CONVERSATION_FULL_CHUNK_INDEX_TAG)
            + prost::encoding::encoded_len_varint(u64::from(chunk_index))
    }
}

/// Encode a validated [`ConversationDocument`] into one or more ordered [`ConversationFull`]
/// chunks in linear time, each bounded by [`MAX_CONVERSATION_MESSAGE_BYTES`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers are invalid, `stream_epoch == 0`,
/// the document has `revision == 0`, any document limit or invariant fails, a single block
/// exceeds [`MAX_CONVERSATION_MESSAGE_BYTES`], or more than [`MAX_CONVERSATION_FULL_CHUNKS`]
/// chunks are required.
pub fn conversation_full_chunks_from_document(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    stream_epoch: u64,
    doc: &ConversationDocument,
) -> Result<Vec<ConversationFull>, ProtocolValidationError> {
    // Exhaustive destructuring: adding a field to `ConversationDocument` breaks
    // compilation here so full-document wire encoding, limits, and chunk
    // placement are decided explicitly for the new field.
    let ConversationDocument {
        has_conversation_form,
        blocks,
        status,
        revision,
        agent_sent_files,
        permission_prompt,
    } = doc;

    validate_panel_ids(node_id, panel_id, "conversation_full")?;
    ensure(stream_epoch > 0, VErr::InvalidPayload("conversation_full.stream_epoch"))?;
    ensure(*revision > 0, VErr::InvalidPayload("conversation_full.revision"))?;
    // `conversation-v1` does not carry `permission_prompt` on the wire yet (carrying
    // permission prompts over Device Sync is a later protocol addition). Refuse to
    // encode a document with an active prompt so no caller can silently drop it;
    // the home sends `ConversationFallbackReason::Unavailable` while a prompt is open.
    ensure(
        permission_prompt.is_none(),
        VErr::InvalidPayload("conversation_full.permission_prompt"),
    )?;
    check_count(blocks.len(), DocumentLimits::MAX_BLOCKS, "conversation_full.blocks")?;
    if let Some(status) = status {
        check_bytes(&status.text, DocumentLimits::MAX_STATUS_BYTES, "conversation.status")?;
    }
    let wire_agent_sent_files: Vec<String> = agent_sent_files.iter().map(|a| a.as_str().to_owned()).collect();
    validate_agent_sent_files(&wire_agent_sent_files)?;
    let agent_sent_files_len = encoded_agent_sent_files_len(&wire_agent_sent_files);

    let template = ConversationFull {
        node_id: node_id.to_owned(),
        panel_id: panel_id.to_owned(),
        subscriber_id,
        revision: *revision,
        chunk_index: 0,
        chunk_count: MAX_CONVERSATION_FULL_CHUNKS,
        has_conversation_form: *has_conversation_form,
        blocks: Vec::new(),
        status: conversation_status_from_model(status.as_ref()),
        stream_epoch,
        agent_sent_files: Vec::new(),
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
    };
    let chunk0_header_len = template.encoded_len();
    ensure(
        chunk0_header_len.saturating_add(agent_sent_files_len) <= MAX_CONVERSATION_MESSAGE_BYTES,
        VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES),
    )?;
    let status = template.status;

    let (mut chunk_blocks, last_chunk_bytes) = pack_full_blocks_into_chunks(blocks, chunk0_header_len)?;
    if last_chunk_bytes.saturating_add(agent_sent_files_len) > MAX_CONVERSATION_MESSAGE_BYTES {
        if chunk_blocks.len() >= MAX_CONVERSATION_FULL_CHUNKS as usize {
            return Err(VErr::CountExceeded(
                "conversation_full.chunks",
                chunk_blocks.len() + 1,
                MAX_CONVERSATION_FULL_CHUNKS as usize,
            ));
        }
        let next_idx = u32::try_from(chunk_blocks.len()).unwrap_or(u32::MAX);
        ensure(
            chunk_header_len(chunk0_header_len, next_idx).saturating_add(agent_sent_files_len)
                <= MAX_CONVERSATION_MESSAGE_BYTES,
            VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES),
        )?;
        chunk_blocks.push(Vec::new());
    }
    Ok(finalize_full_chunks(
        node_id,
        panel_id,
        subscriber_id,
        stream_epoch,
        *revision,
        *has_conversation_form,
        chunk_blocks,
        status,
        wire_agent_sent_files,
    ))
}

fn pack_full_blocks_into_chunks(
    blocks: &[Block],
    chunk0_header_len: usize,
) -> Result<(Vec<Vec<ConversationBlock>>, usize), ProtocolValidationError> {
    let mut chunk_blocks: Vec<Vec<ConversationBlock>> = Vec::new();
    let mut current: Vec<ConversationBlock> = Vec::new();
    let mut current_bytes = chunk0_header_len;
    let mut seen_ids = HashSet::with_capacity(blocks.len());
    let mut total_embeds = 0usize;

    for model_block in blocks {
        let mut block = conversation_block_from_model(model_block);
        ensure(
            seen_ids.insert(block.id),
            VErr::IdentityConflict("conversation_full.blocks"),
        )?;
        let block_embeds = sanitize_block(&mut block)?;
        total_embeds = total_embeds.saturating_add(block_embeds);
        check_count(
            total_embeds,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            "conversation.embeds_per_document",
        )?;

        let block_field_len = encoded_block_field_len(CONVERSATION_FULL_BLOCKS_TAG, &block);
        if current_bytes.saturating_add(block_field_len) <= MAX_CONVERSATION_MESSAGE_BYTES {
            current_bytes = current_bytes.saturating_add(block_field_len);
            current.push(block);
            continue;
        }

        if !current.is_empty() {
            chunk_blocks.push(std::mem::take(&mut current));
            if chunk_blocks.len() >= MAX_CONVERSATION_FULL_CHUNKS as usize {
                return Err(VErr::CountExceeded(
                    "conversation_full.chunks",
                    chunk_blocks.len() + 1,
                    MAX_CONVERSATION_FULL_CHUNKS as usize,
                ));
            }
            let next_idx = u32::try_from(chunk_blocks.len()).unwrap_or(u32::MAX);
            current_bytes = chunk_header_len(chunk0_header_len, next_idx);
        }

        if current_bytes.saturating_add(block_field_len) > MAX_CONVERSATION_MESSAGE_BYTES {
            return Err(VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES));
        }
        current_bytes = current_bytes.saturating_add(block_field_len);
        current.push(block);
    }

    if !current.is_empty() || chunk_blocks.is_empty() {
        chunk_blocks.push(current);
    }
    Ok((chunk_blocks, current_bytes))
}

#[allow(clippy::too_many_arguments)]
fn finalize_full_chunks(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    stream_epoch: u64,
    revision: u64,
    has_conversation_form: bool,
    chunk_blocks: Vec<Vec<ConversationBlock>>,
    mut status: Option<crate::ConversationStatusLine>,
    mut agent_sent_files: Vec<String>,
) -> Vec<ConversationFull> {
    let total = u32::try_from(chunk_blocks.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(chunk_blocks.len());
    for (idx, blocks) in chunk_blocks.into_iter().enumerate() {
        let chunk_index = u32::try_from(idx).unwrap_or(u32::MAX);
        let is_last = chunk_index + 1 == total;
        let msg = ConversationFull {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            subscriber_id,
            revision,
            chunk_index,
            chunk_count: total,
            has_conversation_form,
            blocks,
            status: if is_last { status.take() } else { None },
            stream_epoch,
            agent_sent_files: if is_last {
                std::mem::take(&mut agent_sent_files)
            } else {
                Vec::new()
            },
            has_more_above: false,
            unloaded_older_rows: 0,
            loaded_history_rows: 0,
        };
        debug_assert!(msg.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES);
        out.push(msg);
    }
    out
}

/// Build a [`ConversationDelta`] from a [`BlockDelta`] and target document in linear time.
///
/// Returns `Ok(None)` as soon as the running encoded size exceeds [`MAX_CONVERSATION_MESSAGE_BYTES`],
/// signaling the caller to fall back to [`conversation_full_chunks_from_document`] without converting
/// remaining blocks.
///
/// # Errors
/// Returns [`ProtocolValidationError`] when identifiers, revisions, or block contents are invalid.
pub fn conversation_delta_from_diff(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    stream_epoch: u64,
    base_doc: &ConversationDocument,
    new_doc: &ConversationDocument,
    delta: &BlockDelta,
) -> Result<Option<ConversationDelta>, ProtocolValidationError> {
    // Exhaustive destructuring: adding a field to `ConversationDocument` breaks
    // compilation here so delta wire encoding and change detection are decided
    // explicitly for the new field.
    let ConversationDocument {
        has_conversation_form: _,
        blocks: _,
        status,
        revision,
        agent_sent_files,
        permission_prompt,
    } = new_doc;
    let base_revision = base_doc.revision;

    validate_panel_ids(node_id, panel_id, "conversation_delta")?;
    ensure(
        stream_epoch > 0,
        VErr::InvalidPayload("conversation_delta.stream_epoch"),
    )?;
    ensure(
        base_revision > 0 && *revision > base_revision,
        VErr::InvalidPayload("conversation_delta.revision"),
    )?;
    // `conversation-v1` does not carry `permission_prompt` on the wire yet (a
    // later protocol addition). Refuse to encode a delta when either endpoint
    // carries an active permission prompt so it is never silently dropped.
    ensure(
        base_doc.permission_prompt.is_none() && permission_prompt.is_none(),
        VErr::InvalidPayload("conversation_delta.permission_prompt"),
    )?;
    check_count(
        delta.remove.len(),
        DocumentLimits::MAX_BLOCKS,
        "conversation_delta.removed_block_ids",
    )?;
    check_count(
        delta.upsert.len(),
        DocumentLimits::MAX_BLOCKS,
        "conversation_delta.upsert_blocks",
    )?;
    if let Some(status) = status {
        check_bytes(&status.text, DocumentLimits::MAX_STATUS_BYTES, "conversation.status")?;
    }
    let wire_agent_sent_files = if base_doc.agent_sent_files == *agent_sent_files {
        None
    } else {
        let files: Vec<String> = agent_sent_files.iter().map(|a| a.as_str().to_owned()).collect();
        validate_agent_sent_files(&files)?;
        Some(ConversationAgentSentFiles { files })
    };

    let mut removed_block_ids = Vec::with_capacity(delta.remove.len());
    let mut seen_removed = HashSet::with_capacity(delta.remove.len());
    for id in &delta.remove {
        let line = id.line();
        ensure(
            seen_removed.insert(line),
            VErr::IdentityConflict("conversation_delta.removed_block_ids"),
        )?;
        removed_block_ids.push(line);
    }

    let mut msg = ConversationDelta {
        node_id: node_id.to_owned(),
        panel_id: panel_id.to_owned(),
        subscriber_id,
        base_revision,
        revision: *revision,
        removed_block_ids,
        upsert_blocks: Vec::new(),
        status: conversation_status_from_model(status.as_ref()),
        stream_epoch,
        agent_sent_files: wire_agent_sent_files,
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
    };
    let mut running_bytes = msg.encoded_len();
    if running_bytes > MAX_CONVERSATION_MESSAGE_BYTES {
        return Ok(None);
    }

    let mut seen_upsert = HashSet::with_capacity(delta.upsert.len());
    let mut total_embeds = 0usize;
    for model_block in &delta.upsert {
        let mut block = conversation_block_from_model(model_block);
        ensure(
            seen_upsert.insert(block.id),
            VErr::IdentityConflict("conversation_delta.upsert_blocks"),
        )?;
        let block_embeds = sanitize_block(&mut block)?;
        total_embeds = total_embeds.saturating_add(block_embeds);
        check_count(
            total_embeds,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            "conversation.embeds_per_document",
        )?;

        let block_field_len = encoded_block_field_len(CONVERSATION_DELTA_UPSERT_BLOCKS_TAG, &block);
        let next_bytes = running_bytes.saturating_add(block_field_len);
        if next_bytes > MAX_CONVERSATION_MESSAGE_BYTES {
            return Ok(None);
        }
        running_bytes = next_bytes;
        msg.upsert_blocks.push(block);
    }
    debug_assert_eq!(msg.encoded_len(), running_bytes);
    Ok(Some(msg))
}

#[derive(Debug)]
struct InProgressFull {
    node_id: String,
    panel_id: String,
    stream_epoch: u64,
    revision: u64,
    chunk_count: u32,
    next_chunk_index: u32,
    has_conversation_form: bool,
    blocks: Vec<Block>,
    seen_block_ids: HashSet<u64>,
    total_embeds: usize,
    total_bytes: usize,
}

/// Bounded, in-order reassembler for chunked [`ConversationFull`] messages.
///
/// Enforces per-chunk and cumulative byte, chunk-count, block-count, block-ID uniqueness,
/// and embed-count limits before growing internal buffers. Out-of-order, duplicate, or
/// mismatched chunks are refused without allocating or modifying buffered state.
#[derive(Debug)]
pub struct ConversationFullReassembler {
    max_chunks: u32,
    max_total_bytes: usize,
    active: Option<InProgressFull>,
}

impl Default for ConversationFullReassembler {
    fn default() -> Self {
        Self::new()
    }
}

impl ConversationFullReassembler {
    /// Create a reassembler using the protocol ceilings ([`MAX_CONVERSATION_FULL_CHUNKS`] and
    /// [`MAX_CONVERSATION_FULL_BYTES`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_chunks: MAX_CONVERSATION_FULL_CHUNKS,
            max_total_bytes: MAX_CONVERSATION_FULL_BYTES,
            active: None,
        }
    }

    /// Create a reassembler with tighter chunk and cumulative byte ceilings.
    ///
    /// Values above the protocol ceilings are clamped to [`MAX_CONVERSATION_FULL_CHUNKS`] and
    /// [`MAX_CONVERSATION_FULL_BYTES`].
    #[must_use]
    pub fn with_limits(max_chunks: u32, max_total_bytes: usize) -> Self {
        Self {
            max_chunks: max_chunks.clamp(1, MAX_CONVERSATION_FULL_CHUNKS),
            max_total_bytes: max_total_bytes.min(MAX_CONVERSATION_FULL_BYTES),
            active: None,
        }
    }

    /// Discard any in-progress multi-chunk state.
    pub fn reset(&mut self) {
        self.active = None;
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active.is_none()
    }

    #[must_use]
    pub fn buffered_chunks(&self) -> u32 {
        self.active.as_ref().map_or(0, |s| s.next_chunk_index)
    }

    #[must_use]
    pub fn buffered_bytes(&self) -> usize {
        self.active.as_ref().map_or(0, |s| s.total_bytes)
    }

    #[must_use]
    pub fn buffered_blocks(&self) -> usize {
        self.active.as_ref().map_or(0, |s| s.blocks.len())
    }

    fn validate_incoming_chunk_header(&self, chunk: &ConversationFull) -> Result<(), ProtocolValidationError> {
        ensure(
            chunk.stream_epoch > 0,
            VErr::InvalidPayload("conversation_full.stream_epoch"),
        )?;
        ensure(
            (1..=self.max_chunks).contains(&chunk.chunk_count),
            VErr::InvalidPayload("conversation_full.chunk_count"),
        )?;
        ensure(
            chunk.chunk_index < chunk.chunk_count,
            VErr::InvalidPayload("conversation_full.chunk_index"),
        )?;

        if let Some(state) = &self.active {
            let header_matches = chunk.node_id == state.node_id
                && chunk.panel_id == state.panel_id
                && chunk.stream_epoch == state.stream_epoch
                && chunk.revision == state.revision
                && chunk.chunk_count == state.chunk_count
                && chunk.has_conversation_form == state.has_conversation_form;
            ensure(header_matches, VErr::IdentityConflict("conversation_full.chunk_header"))?;
            ensure(
                chunk.chunk_index == state.next_chunk_index,
                VErr::InvalidPayload("conversation_full.chunk_order"),
            )?;
            let total_blocks = state.blocks.len().saturating_add(chunk.blocks.len());
            check_count(total_blocks, DocumentLimits::MAX_BLOCKS, "conversation_full.blocks")?;
        } else {
            ensure(
                chunk.chunk_index == 0,
                VErr::InvalidPayload("conversation_full.chunk_order"),
            )?;
        }
        Ok(())
    }

    /// Push the next ordered [`ConversationFull`] chunk.
    ///
    /// Returns `Ok(Some(doc))` when the final chunk completes the document (and resets buffered
    /// state), `Ok(None)` when more chunks are expected, or `Err` without mutating or growing
    /// buffered state when any ordering, header, or limit check fails.
    ///
    /// # Errors
    /// Returns [`ProtocolValidationError`] on invalid, out-of-order, duplicate, mismatched, or
    /// over-limit chunks.
    pub fn push(&mut self, chunk: ConversationFull) -> Result<Option<ConversationDocument>, ProtocolValidationError> {
        self.validate_incoming_chunk_header(&chunk)?;

        let (chunk, chunk_bytes, chunk_embeds) = sanitize_conversation_full_with_stats(chunk)?;
        let prev_bytes = self.active.as_ref().map_or(0, |s| s.total_bytes);
        let next_bytes = prev_bytes.saturating_add(chunk_bytes);
        ensure(
            next_bytes <= self.max_total_bytes,
            VErr::FieldTooLong("conversation_full.total_bytes", self.max_total_bytes),
        )?;

        if let Some(state) = &self.active {
            let next_embeds = state.total_embeds.saturating_add(chunk_embeds);
            check_count(
                next_embeds,
                DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
                "conversation.embeds_per_document",
            )?;
            for block in &chunk.blocks {
                ensure(
                    !state.seen_block_ids.contains(&block.id),
                    VErr::IdentityConflict("conversation_full.blocks"),
                )?;
            }
        }

        let converted_blocks: Vec<Block> = chunk
            .blocks
            .into_iter()
            .map(conversation_block_into_model)
            .collect::<Result<Vec<_>, _>>()?;

        if chunk.chunk_count == 1 {
            let status = conversation_status_into_model(chunk.status)?;
            let agent_sent_files = chunk.agent_sent_files.into_iter().map(AssetRef::new).collect();
            return Ok(Some(ConversationDocument::from_parts(
                chunk.has_conversation_form,
                converted_blocks,
                status,
                chunk.revision,
                agent_sent_files,
            )));
        }

        let state = self.active.get_or_insert_with(|| InProgressFull {
            node_id: chunk.node_id,
            panel_id: chunk.panel_id,
            stream_epoch: chunk.stream_epoch,
            revision: chunk.revision,
            chunk_count: chunk.chunk_count,
            next_chunk_index: 0,
            has_conversation_form: chunk.has_conversation_form,
            blocks: Vec::with_capacity(converted_blocks.len()),
            seen_block_ids: HashSet::with_capacity(converted_blocks.len()),
            total_embeds: 0,
            total_bytes: 0,
        });
        for block in &converted_blocks {
            state.seen_block_ids.insert(block.id.line());
        }
        state.blocks.extend(converted_blocks);
        state.total_embeds = state.total_embeds.saturating_add(chunk_embeds);
        state.total_bytes = next_bytes;
        state.next_chunk_index += 1;

        if state.next_chunk_index == state.chunk_count {
            let status = conversation_status_into_model(chunk.status)?;
            let agent_sent_files = chunk.agent_sent_files.into_iter().map(AssetRef::new).collect();
            if let Some(done) = self.active.take() {
                return Ok(Some(ConversationDocument::from_parts(
                    done.has_conversation_form,
                    done.blocks,
                    status,
                    done.revision,
                    agent_sent_files,
                )));
            }
        }

        Ok(None)
    }
}
