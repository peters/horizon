use std::collections::{BTreeMap, HashSet};

use horizon_conversation::{AssetRef, Block, BlockDelta, ConversationDocument, DocumentLimits};
use prost::Message as _;

use super::convert::{
    conversation_block_from_model, conversation_block_into_model, conversation_status_from_model,
    conversation_status_into_model,
};
use super::validate::{
    ChunkedDocumentBudget, WholeDocumentLimitFields, check_bytes, check_count, ensure, sanitize_block,
    sanitize_conversation_full_with_stats, validate_agent_sent_files, validate_panel_ids, validate_prompt_suggestion,
    validate_queued_previews,
};
use super::{MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_MESSAGE_BYTES};
use crate::{
    ConversationAgentSentFiles, ConversationBlock, ConversationDelta, ConversationFull, ProtocolValidationError,
};

use ProtocolValidationError as VErr;

/// A full document goes in chunks of about this size, so that an urgent message for the same
/// client can go between two of them. A document that needs more than
/// [`MAX_CONVERSATION_FULL_CHUNKS`] such chunks gets larger ones.
const CONVERSATION_FULL_CHUNK_BYTES: usize = 32 * 1024;

/// Line of each later piece of a tool run, with the line of the first piece
/// ([`ConversationBlock::run`]). The other blocks have no entry.
pub type ConversationRunNumbers = BTreeMap<u64, u64>;

const CONVERSATION_FULL_CHUNK_INDEX_TAG: u32 = 5;
const CONVERSATION_FULL_BLOCKS_TAG: u32 = 8;
const CONVERSATION_DELTA_UPSERT_BLOCKS_TAG: u32 = 7;

fn encoded_block_field_len(tag: u32, block: &ConversationBlock) -> usize {
    let len = block.encoded_len();
    prost::encoding::key_len(tag) + prost::encoding::encoded_len_varint(len as u64) + len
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
    conversation_full_chunks_with_prompt_suggestion(
        node_id,
        panel_id,
        subscriber_id,
        stream_epoch,
        doc,
        &ConversationRunNumbers::new(),
        None,
    )
}

/// Encode a validated [`ConversationDocument`] with the numbers of its tool runs in pieces and an
/// optional sanitized `prompt_suggestion` (carried on the final chunk only) into one or more
/// ordered [`ConversationFull`] chunks in linear time, each bounded by
/// [`MAX_CONVERSATION_MESSAGE_BYTES`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers are invalid, `stream_epoch == 0`,
/// the document has `revision == 0`, `prompt_suggestion` fails validation, any document
/// limit or invariant fails, a single block exceeds [`MAX_CONVERSATION_MESSAGE_BYTES`],
/// or more than [`MAX_CONVERSATION_FULL_CHUNKS`] chunks are required.
pub fn conversation_full_chunks_with_prompt_suggestion(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    stream_epoch: u64,
    doc: &ConversationDocument,
    runs: &ConversationRunNumbers,
    prompt_suggestion: Option<&str>,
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
        queued_previews,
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
    validate_queued_previews(queued_previews)?;
    let prompt_suggestion = prompt_suggestion.unwrap_or("");
    validate_prompt_suggestion(prompt_suggestion)?;
    if let Some(status) = status {
        check_bytes(&status.text, DocumentLimits::MAX_STATUS_BYTES, "conversation.status")?;
    }
    let wire_agent_sent_files: Vec<String> = agent_sent_files.iter().map(|a| a.as_str().to_owned()).collect();
    validate_agent_sent_files(&wire_agent_sent_files)?;

    let mut template = ConversationFull {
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
        queued_previews: Vec::new(),
        prompt_suggestion: String::new(),
        has_more_above: false,
        unloaded_older_rows: 0,
        loaded_history_rows: 0,
    };
    let chunk0_header_len = template.encoded_len();
    template.agent_sent_files = wire_agent_sent_files;
    template.queued_previews.clone_from(queued_previews);
    prompt_suggestion.clone_into(&mut template.prompt_suggestion);
    let last_fields_len = template.encoded_len() - chunk0_header_len;
    ensure(
        chunk0_header_len.saturating_add(last_fields_len) <= MAX_CONVERSATION_MESSAGE_BYTES,
        VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES),
    )?;

    let (blocks, block_lens) = wire_blocks(blocks, runs)?;
    let chunk_lens = split_into_chunks(&block_lens, chunk0_header_len, last_fields_len)?;
    let mut blocks = blocks.into_iter();
    let chunk_blocks = chunk_lens
        .into_iter()
        .map(|len| blocks.by_ref().take(len).collect())
        .collect();
    Ok(finalize_full_chunks(template, chunk_blocks))
}

fn numbered_block(block: &Block, runs: &ConversationRunNumbers) -> ConversationBlock {
    ConversationBlock {
        run: runs.get(&block.id.line()).copied().unwrap_or_default(),
        ..conversation_block_from_model(block)
    }
}

/// The sanitized blocks of a document, and the encoded length of each one.
fn wire_blocks(
    blocks: &[Block],
    runs: &ConversationRunNumbers,
) -> Result<(Vec<ConversationBlock>, Vec<usize>), ProtocolValidationError> {
    let mut wire = Vec::with_capacity(blocks.len());
    let mut lens = Vec::with_capacity(blocks.len());
    let mut seen_ids = HashSet::with_capacity(blocks.len());
    let mut total_embeds = 0usize;
    for model_block in blocks {
        let mut block = numbered_block(model_block, runs);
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
        lens.push(encoded_block_field_len(CONVERSATION_FULL_BLOCKS_TAG, &block));
        wire.push(block);
    }
    Ok((wire, lens))
}

/// The number of blocks in each chunk of a document.
///
/// The chunk size grows by one eighth until the document fits. The last try has the largest
/// permitted size, so each document that can fit does. That is at most 25 tries over the lengths.
fn split_into_chunks(
    block_lens: &[usize],
    chunk0_header_len: usize,
    last_fields_len: usize,
) -> Result<Vec<usize>, ProtocolValidationError> {
    let total: usize = block_lens.iter().sum();
    let mut chunk_bytes = total
        .div_ceil(MAX_CONVERSATION_FULL_CHUNKS as usize)
        .clamp(CONVERSATION_FULL_CHUNK_BYTES, MAX_CONVERSATION_MESSAGE_BYTES);
    loop {
        match pack_chunks(block_lens, chunk0_header_len, last_fields_len, chunk_bytes) {
            Err(_) if chunk_bytes < MAX_CONVERSATION_MESSAGE_BYTES => {
                chunk_bytes = (chunk_bytes + chunk_bytes / 8).min(MAX_CONVERSATION_MESSAGE_BYTES);
            }
            packed => return packed,
        }
    }
}

/// Fill each chunk up to `chunk_bytes`. A block that is larger gets a chunk of its own.
fn pack_chunks(
    block_lens: &[usize],
    chunk0_header_len: usize,
    last_fields_len: usize,
    chunk_bytes: usize,
) -> Result<Vec<usize>, ProtocolValidationError> {
    let mut chunks = Vec::new();
    let mut len = 0usize;
    let mut bytes = chunk0_header_len;
    for &block_len in block_lens {
        if len > 0 && bytes.saturating_add(block_len) > chunk_bytes {
            bytes = close_chunk(&mut chunks, len, chunk0_header_len)?;
            len = 0;
        }
        bytes = bytes.saturating_add(block_len);
        ensure(
            bytes <= MAX_CONVERSATION_MESSAGE_BYTES,
            VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES),
        )?;
        len += 1;
    }
    if bytes.saturating_add(last_fields_len) > MAX_CONVERSATION_MESSAGE_BYTES {
        bytes = close_chunk(&mut chunks, len, chunk0_header_len)?;
        len = 0;
        ensure(
            bytes.saturating_add(last_fields_len) <= MAX_CONVERSATION_MESSAGE_BYTES,
            VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES),
        )?;
    }
    chunks.push(len);
    Ok(chunks)
}

/// Close a chunk that another one follows, and return the header length of the next one.
fn close_chunk(
    chunks: &mut Vec<usize>,
    len: usize,
    chunk0_header_len: usize,
) -> Result<usize, ProtocolValidationError> {
    chunks.push(len);
    check_count(
        chunks.len() + 1,
        MAX_CONVERSATION_FULL_CHUNKS as usize,
        "conversation_full.chunks",
    )?;
    Ok(chunk_header_len(
        chunk0_header_len,
        u32::try_from(chunks.len()).unwrap_or(u32::MAX),
    ))
}

fn finalize_full_chunks(
    mut template: ConversationFull,
    chunk_blocks: Vec<Vec<ConversationBlock>>,
) -> Vec<ConversationFull> {
    let total = u32::try_from(chunk_blocks.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(chunk_blocks.len());
    let mut status = template.status.take();
    let mut agent_sent_files = std::mem::take(&mut template.agent_sent_files);
    let mut queued_previews = std::mem::take(&mut template.queued_previews);
    let mut prompt_suggestion = std::mem::take(&mut template.prompt_suggestion);
    for (idx, blocks) in chunk_blocks.into_iter().enumerate() {
        let chunk_index = u32::try_from(idx).unwrap_or(u32::MAX);
        let mut msg = ConversationFull {
            chunk_index,
            chunk_count: total,
            blocks,
            ..template.clone()
        };
        if chunk_index + 1 == total {
            msg.status = status.take();
            msg.agent_sent_files = std::mem::take(&mut agent_sent_files);
            msg.queued_previews = std::mem::take(&mut queued_previews);
            msg.prompt_suggestion = std::mem::take(&mut prompt_suggestion);
        }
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
    conversation_delta_with_prompt_suggestion(
        node_id,
        panel_id,
        subscriber_id,
        stream_epoch,
        base_doc,
        new_doc,
        delta,
        &ConversationRunNumbers::new(),
        None,
    )
}

/// Build a [`ConversationDelta`] from a [`BlockDelta`], target document, the numbers of its tool
/// runs in pieces, and optional sanitized `prompt_suggestion` (complete replacement; `None` sends
/// an empty string to clear it) in linear time.
///
/// Returns `Ok(None)` as soon as the running encoded size exceeds [`MAX_CONVERSATION_MESSAGE_BYTES`],
/// signaling the caller to fall back to [`conversation_full_chunks_with_prompt_suggestion`] without
/// converting remaining blocks.
///
/// # Errors
/// Returns [`ProtocolValidationError`] when identifiers, revisions, `prompt_suggestion`,
/// or block contents are invalid.
#[allow(clippy::too_many_arguments)]
pub fn conversation_delta_with_prompt_suggestion(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    stream_epoch: u64,
    base_doc: &ConversationDocument,
    new_doc: &ConversationDocument,
    delta: &BlockDelta,
    runs: &ConversationRunNumbers,
    prompt_suggestion: Option<&str>,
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
        queued_previews,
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
    validate_queued_previews(queued_previews)?;
    let prompt_suggestion = prompt_suggestion.unwrap_or("");
    validate_prompt_suggestion(prompt_suggestion)?;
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

    let removed_block_ids = collect_removed_block_ids(&delta.remove)?;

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
        queued_previews: queued_previews.clone(),
        prompt_suggestion: prompt_suggestion.to_owned(),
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
        let mut block = numbered_block(model_block, runs);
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

fn collect_removed_block_ids(ids: &[horizon_conversation::BlockId]) -> Result<Vec<u64>, ProtocolValidationError> {
    let mut removed = Vec::with_capacity(ids.len());
    let mut seen = HashSet::with_capacity(ids.len());
    for id in ids {
        let line = id.line();
        ensure(
            seen.insert(line),
            VErr::IdentityConflict("conversation_delta.removed_block_ids"),
        )?;
        removed.push(line);
    }
    Ok(removed)
}

const FULL_LIMIT_FIELDS: WholeDocumentLimitFields = WholeDocumentLimitFields {
    chunk_count: "conversation_full.chunk_count",
    chunk_index: "conversation_full.chunk_index",
    total_bytes: "conversation_full.total_bytes",
    blocks: "conversation_full.blocks",
    embeds: "conversation.embeds_per_document",
};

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
}

/// Bounded, in-order reassembler for chunked [`ConversationFull`] messages.
///
/// Enforces per-chunk and cumulative byte, chunk-count, block-count, block-ID uniqueness,
/// and embed-count limits before growing internal buffers. Out-of-order, duplicate, or
/// mismatched chunks are refused without allocating or modifying buffered state.
#[derive(Debug)]
pub struct ConversationFullReassembler {
    budget: ChunkedDocumentBudget,
    active: Option<InProgressFull>,
}

impl Default for ConversationFullReassembler {
    fn default() -> Self {
        Self::new()
    }
}

impl ConversationFullReassembler {
    /// Create a reassembler using the protocol ceilings ([`MAX_CONVERSATION_FULL_CHUNKS`] and
    /// [`super::MAX_CONVERSATION_FULL_BYTES`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            budget: ChunkedDocumentBudget::new(),
            active: None,
        }
    }

    /// Create a reassembler with tighter chunk and cumulative byte ceilings.
    ///
    /// Values above the protocol ceilings are clamped to [`MAX_CONVERSATION_FULL_CHUNKS`] and
    /// [`super::MAX_CONVERSATION_FULL_BYTES`].
    #[must_use]
    pub fn with_limits(max_chunks: u32, max_total_bytes: usize) -> Self {
        Self {
            budget: ChunkedDocumentBudget::with_limits(max_chunks, max_total_bytes),
            active: None,
        }
    }

    /// Discard any in-progress multi-chunk state.
    pub fn reset(&mut self) {
        self.active = None;
        self.budget.reset();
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
        self.budget.total_bytes()
    }

    #[must_use]
    pub fn buffered_blocks(&self) -> usize {
        self.budget.total_blocks()
    }

    #[must_use]
    pub fn buffered_embeds(&self) -> usize {
        self.budget.total_embeds()
    }

    fn validate_incoming_chunk_header(&self, chunk: &ConversationFull) -> Result<(), ProtocolValidationError> {
        ensure(
            chunk.stream_epoch > 0,
            VErr::InvalidPayload("conversation_full.stream_epoch"),
        )?;
        self.budget
            .validate_chunk_bounds(chunk.chunk_index, chunk.chunk_count, &FULL_LIMIT_FIELDS)?;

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
            check_count(total_blocks, DocumentLimits::MAX_BLOCKS, FULL_LIMIT_FIELDS.blocks)?;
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
        let next_totals =
            self.budget
                .check_next_chunk(chunk_bytes, chunk.blocks.len(), chunk_embeds, &FULL_LIMIT_FIELDS)?;

        if let Some(state) = &self.active {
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
            return Ok(Some(ConversationDocument::from_stream_parts(
                chunk.has_conversation_form,
                converted_blocks,
                status,
                chunk.revision,
                agent_sent_files,
                chunk.queued_previews,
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
        });
        for block in &converted_blocks {
            state.seen_block_ids.insert(block.id.line());
        }
        state.blocks.extend(converted_blocks);
        self.budget.commit(next_totals);
        state.next_chunk_index += 1;

        if state.next_chunk_index == state.chunk_count {
            let status = conversation_status_into_model(chunk.status)?;
            let agent_sent_files = chunk.agent_sent_files.into_iter().map(AssetRef::new).collect();
            self.budget.reset();
            if let Some(done) = self.active.take() {
                return Ok(Some(ConversationDocument::from_stream_parts(
                    done.has_conversation_form,
                    done.blocks,
                    status,
                    done.revision,
                    agent_sent_files,
                    chunk.queued_previews,
                )));
            }
        }

        Ok(None)
    }
}
