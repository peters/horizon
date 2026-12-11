//! Wire validation, chunking, and bounded reassembly for the
//! `conversation-history-v1` capability.

use horizon_conversation::{Block, DocumentLimits};
use prost::Message as _;

use crate::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_HISTORY_V1, CAPABILITY_CONVERSATION_V1,
    ConversationBlock, ConversationHistoryOutcome, ConversationHistoryPage, ConversationHistoryRequest,
    MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_MESSAGE_BYTES, ProtocolValidationError, validate_sync_id,
};

use super::convert::{conversation_block_from_model, conversation_block_into_model};
use super::validate::{ChunkedDocumentBudget, WholeDocumentLimitFields, check_count, sanitize_block};

const HISTORY_PAGE_LIMIT_FIELDS: WholeDocumentLimitFields = WholeDocumentLimitFields {
    chunk_count: "conversation_history_page.chunk_count",
    chunk_index: "conversation_history_page.chunk_index",
    total_bytes: "conversation_history_page.total_bytes",
    blocks: "conversation_history_page.blocks",
    embeds: "conversation_history_page.embeds",
};

/// Upper bound on physical row counts reported in `ConversationFull`,
/// `ConversationDelta`, and `ConversationHistoryPage` history extent fields.
pub const CONVERSATION_HISTORY_MAX_ROWS: u32 = 100_000;

/// Timeout in seconds for one in-flight `ConversationHistoryRequest` on an away device.
pub const CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS: u64 = 15;

type VResult<T = ()> = Result<T, ProtocolValidationError>;

/// Returns `true` when `capabilities` carries `conversation-v1`,
/// `conversation-epoch-v1`, and `conversation-history-v1`.
#[must_use]
pub fn has_conversation_history_capabilities<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut has_v1 = false;
    let mut has_epoch = false;
    let mut has_history = false;
    for cap in capabilities {
        match cap.as_ref() {
            CAPABILITY_CONVERSATION_V1 => has_v1 = true,
            CAPABILITY_CONVERSATION_EPOCH_V1 => has_epoch = true,
            CAPABILITY_CONVERSATION_HISTORY_V1 => has_history = true,
            _ => {}
        }
        if has_v1 && has_epoch && has_history {
            return true;
        }
    }
    false
}

/// Decides whether older-history paging over sync is usable on a connection.
#[must_use]
pub fn conversation_history_usable_on_connection<I, S>(peer_has_conversation: bool, welcome_capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    peer_has_conversation && has_conversation_history_capabilities(welcome_capabilities)
}

/// Validate and sanitize an inbound [`ConversationHistoryRequest`].
///
/// # Errors
///
/// Returns [`ProtocolValidationError`] when identifiers, `request_id`, or `stream_epoch` are invalid.
pub fn sanitize_conversation_history_request(msg: ConversationHistoryRequest) -> VResult<ConversationHistoryRequest> {
    validate_sync_id(&msg.node_id, "conversation_history_request.node_id")?;
    validate_sync_id(&msg.panel_id, "conversation_history_request.panel_id")?;
    if msg.request_id == 0 {
        return Err(ProtocolValidationError::InvalidPayload(
            "conversation_history_request.request_id",
        ));
    }
    if msg.stream_epoch == 0 {
        return Err(ProtocolValidationError::InvalidPayload(
            "conversation_history_request.stream_epoch",
        ));
    }
    Ok(msg)
}

/// Validate and sanitize an inbound [`ConversationHistoryPage`].
///
/// # Errors
///
/// Returns [`ProtocolValidationError`] when identifiers, outcome, chunk bounds, or blocks are invalid.
pub fn sanitize_conversation_history_page(msg: ConversationHistoryPage) -> VResult<ConversationHistoryPage> {
    sanitize_conversation_history_page_with_stats(msg).map(|(clean, _, _)| clean)
}

fn sanitize_conversation_history_page_with_stats(
    mut msg: ConversationHistoryPage,
) -> VResult<(ConversationHistoryPage, usize, usize)> {
    validate_sync_id(&msg.node_id, "conversation_history_page.node_id")?;
    validate_sync_id(&msg.panel_id, "conversation_history_page.panel_id")?;
    if msg.request_id == 0 {
        return Err(ProtocolValidationError::InvalidPayload(
            "conversation_history_page.request_id",
        ));
    }
    let outcome = ConversationHistoryOutcome::try_from(msg.outcome)
        .map_err(|_| ProtocolValidationError::InvalidPayload("conversation_history_page.outcome"))?;
    let (encoded_len, total_embeds) = if outcome == ConversationHistoryOutcome::Ok {
        if msg.stream_epoch == 0 {
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.stream_epoch",
            ));
        }
        if msg.chunk_count == 0 || msg.chunk_count > MAX_CONVERSATION_FULL_CHUNKS {
            return Err(ProtocolValidationError::CountExceeded(
                "conversation_history_page.chunk_count",
                msg.chunk_count as usize,
                MAX_CONVERSATION_FULL_CHUNKS as usize,
            ));
        }
        if msg.chunk_index >= msg.chunk_count {
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.chunk_index",
            ));
        }
        let encoded_len = msg.encoded_len();
        if encoded_len > MAX_CONVERSATION_MESSAGE_BYTES {
            return Err(ProtocolValidationError::FieldTooLong(
                "conversation_history_page",
                MAX_CONVERSATION_MESSAGE_BYTES,
            ));
        }
        check_count(
            msg.blocks.len(),
            DocumentLimits::MAX_BLOCKS,
            "conversation_history_page.blocks",
        )?;
        let mut prev_id: Option<u64> = None;
        let mut total_embeds = 0usize;
        for block in &mut msg.blocks {
            if prev_id.is_some_and(|prev| block.id <= prev) {
                return Err(ProtocolValidationError::InvalidPayload(
                    "conversation_history_page.blocks",
                ));
            }
            if block.id >= msg.before_line && msg.before_line > 0 {
                return Err(ProtocolValidationError::InvalidPayload(
                    "conversation_history_page.blocks",
                ));
            }
            prev_id = Some(block.id);
            total_embeds = total_embeds.saturating_add(sanitize_block(block)?);
            check_count(
                total_embeds,
                DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
                "conversation_history_page.embeds",
            )?;
        }
        (encoded_len, total_embeds)
    } else {
        if !msg.blocks.is_empty() {
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.blocks",
            ));
        }
        msg.chunk_index = 0;
        msg.chunk_count = 1;
        msg.has_more_above = false;
        msg.unloaded_older_rows = 0;
        msg.page_rows = 0;
        (0, 0)
    };
    msg.unloaded_older_rows = msg.unloaded_older_rows.min(CONVERSATION_HISTORY_MAX_ROWS);
    msg.page_rows = msg.page_rows.min(CONVERSATION_HISTORY_MAX_ROWS);
    Ok((msg, encoded_len, total_embeds))
}

/// Build a single terminal non-Ok [`ConversationHistoryPage`] reply.
#[must_use]
pub fn conversation_history_error_page(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    request_id: u64,
    stream_epoch: u64,
    before_line: u64,
    outcome: ConversationHistoryOutcome,
) -> ConversationHistoryPage {
    ConversationHistoryPage {
        node_id: node_id.to_owned(),
        panel_id: panel_id.to_owned(),
        subscriber_id,
        request_id,
        stream_epoch,
        before_line,
        outcome: outcome as i32,
        chunk_index: 0,
        chunk_count: 1,
        blocks: Vec::new(),
        has_more_above: false,
        unloaded_older_rows: 0,
        page_rows: 0,
    }
}

fn validate_history_blocks_for_encoding(blocks: &[Block], before_line: u64) -> VResult<Vec<ConversationBlock>> {
    check_count(
        blocks.len(),
        DocumentLimits::MAX_BLOCKS,
        "conversation_history_page.blocks",
    )?;
    let mut wire_blocks = Vec::with_capacity(blocks.len());
    let mut prev_id: Option<u64> = None;
    let mut total_embeds = 0usize;
    for model_block in blocks {
        let mut block = conversation_block_from_model(model_block);
        if prev_id.is_some_and(|prev| block.id <= prev) {
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.blocks",
            ));
        }
        if block.id >= before_line && before_line > 0 {
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.blocks",
            ));
        }
        prev_id = Some(block.id);
        total_embeds = total_embeds.saturating_add(sanitize_block(&mut block)?);
        check_count(
            total_embeds,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            "conversation_history_page.embeds",
        )?;
        wire_blocks.push(block);
    }
    Ok(wire_blocks)
}

/// Split an older history page's blocks into ordered [`ConversationHistoryPage`] chunks
/// each bounded by [`MAX_CONVERSATION_MESSAGE_BYTES`].
///
/// # Errors
///
/// Returns [`ProtocolValidationError`] when identifiers or metadata are invalid, or when chunks exceed protocol limits.
#[allow(clippy::too_many_arguments)]
pub fn conversation_history_page_chunks_from_blocks(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    request_id: u64,
    stream_epoch: u64,
    before_line: u64,
    blocks: &[Block],
    has_more_above: bool,
    unloaded_older_rows: u32,
    page_rows: u32,
) -> VResult<Vec<ConversationHistoryPage>> {
    validate_sync_id(node_id, "conversation_history_page.node_id")?;
    validate_sync_id(panel_id, "conversation_history_page.panel_id")?;
    if request_id == 0 {
        return Err(ProtocolValidationError::InvalidPayload(
            "conversation_history_page.request_id",
        ));
    }
    if stream_epoch == 0 {
        return Err(ProtocolValidationError::InvalidPayload(
            "conversation_history_page.stream_epoch",
        ));
    }

    let wire_blocks = validate_history_blocks_for_encoding(blocks, before_line)?;
    let header_overhead = ConversationHistoryPage {
        node_id: node_id.to_owned(),
        panel_id: panel_id.to_owned(),
        subscriber_id,
        request_id,
        stream_epoch,
        before_line,
        outcome: ConversationHistoryOutcome::Ok as i32,
        chunk_index: MAX_CONVERSATION_FULL_CHUNKS,
        chunk_count: MAX_CONVERSATION_FULL_CHUNKS,
        blocks: Vec::new(),
        has_more_above,
        unloaded_older_rows: unloaded_older_rows.min(CONVERSATION_HISTORY_MAX_ROWS),
        page_rows: page_rows.min(CONVERSATION_HISTORY_MAX_ROWS),
    }
    .encoded_len();

    let mut groups: Vec<Vec<ConversationBlock>> = Vec::new();
    let mut current: Vec<ConversationBlock> = Vec::new();
    let mut current_bytes = header_overhead;

    for block in wire_blocks {
        let block_bytes = prost::encoding::message::encoded_len(10, &block);
        if header_overhead.saturating_add(block_bytes) > MAX_CONVERSATION_MESSAGE_BYTES {
            return Err(ProtocolValidationError::FieldTooLong(
                "conversation_history_page.blocks",
                MAX_CONVERSATION_MESSAGE_BYTES,
            ));
        }
        if !current.is_empty() && current_bytes.saturating_add(block_bytes) > MAX_CONVERSATION_MESSAGE_BYTES {
            groups.push(current);
            current = Vec::new();
            current_bytes = header_overhead;
        }
        current_bytes = current_bytes.saturating_add(block_bytes);
        current.push(block);
    }
    if !current.is_empty() || groups.is_empty() {
        groups.push(current);
    }
    if groups.len() > MAX_CONVERSATION_FULL_CHUNKS as usize {
        return Err(ProtocolValidationError::CountExceeded(
            "conversation_history_page.chunk_count",
            groups.len(),
            MAX_CONVERSATION_FULL_CHUNKS as usize,
        ));
    }

    let chunk_count = u32::try_from(groups.len()).unwrap_or(MAX_CONVERSATION_FULL_CHUNKS);
    let clamped_unloaded = unloaded_older_rows.min(CONVERSATION_HISTORY_MAX_ROWS);
    let clamped_page_rows = page_rows.min(CONVERSATION_HISTORY_MAX_ROWS);
    let mut out = Vec::with_capacity(groups.len());
    for (idx, chunk_blocks) in groups.into_iter().enumerate() {
        let chunk_index = u32::try_from(idx).unwrap_or(0);
        out.push(ConversationHistoryPage {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            subscriber_id,
            request_id,
            stream_epoch,
            before_line,
            outcome: ConversationHistoryOutcome::Ok as i32,
            chunk_index,
            chunk_count,
            blocks: chunk_blocks,
            has_more_above,
            unloaded_older_rows: clamped_unloaded,
            page_rows: clamped_page_rows,
        });
    }
    Ok(out)
}

/// Completed older history page assembled by [`ConversationHistoryPageReassembler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssembledConversationHistoryPage {
    pub request_id: u64,
    pub stream_epoch: u64,
    pub before_line: u64,
    pub outcome: ConversationHistoryOutcome,
    pub blocks: Vec<Block>,
    pub has_more_above: bool,
    pub unloaded_older_rows: u32,
    pub page_rows: u32,
}

/// Bounded reassembler for ordered multi-chunk [`ConversationHistoryPage`] frames.
#[derive(Clone, Debug)]
pub struct ConversationHistoryPageReassembler {
    budget: ChunkedDocumentBudget,
    node_id: String,
    panel_id: String,
    request_id: u64,
    stream_epoch: u64,
    before_line: u64,
    chunk_count: u32,
    next_index: u32,
    blocks: Vec<Block>,
    last_block_id: Option<u64>,
}

impl Default for ConversationHistoryPageReassembler {
    fn default() -> Self {
        Self::new()
    }
}

impl ConversationHistoryPageReassembler {
    /// Create a reassembler using the protocol ceilings ([`MAX_CONVERSATION_FULL_CHUNKS`] and
    /// [`super::MAX_CONVERSATION_FULL_BYTES`]).
    #[must_use]
    pub fn new() -> Self {
        Self {
            budget: ChunkedDocumentBudget::new(),
            node_id: String::new(),
            panel_id: String::new(),
            request_id: 0,
            stream_epoch: 0,
            before_line: 0,
            chunk_count: 0,
            next_index: 0,
            blocks: Vec::new(),
            last_block_id: None,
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
            ..Self::new()
        }
    }

    pub fn clear(&mut self) {
        self.budget.reset();
        self.node_id.clear();
        self.panel_id.clear();
        self.request_id = 0;
        self.stream_epoch = 0;
        self.before_line = 0;
        self.chunk_count = 0;
        self.next_index = 0;
        self.blocks.clear();
        self.last_block_id = None;
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chunk_count == 0
    }

    #[must_use]
    pub fn buffered_chunks(&self) -> u32 {
        self.next_index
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

    /// Push one validated chunk; returns `Ok(Some(page))` when the page completes.
    ///
    /// Any error clears all buffered partial state.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolValidationError`] when the chunk is invalid, out of order,
    /// mismatched, or exceeds whole-page byte, block, or embed limits.
    pub fn push(&mut self, msg: ConversationHistoryPage) -> VResult<Option<AssembledConversationHistoryPage>> {
        let result = self.push_inner(msg);
        if result.is_err() {
            self.clear();
        }
        result
    }

    fn validate_or_start_chunk_header(&mut self, msg: &ConversationHistoryPage) -> VResult {
        if msg.chunk_index == 0 {
            if self.chunk_count > 0
                && msg.node_id == self.node_id
                && msg.panel_id == self.panel_id
                && msg.request_id == self.request_id
                && msg.stream_epoch == self.stream_epoch
            {
                return Err(ProtocolValidationError::InvalidPayload(
                    "conversation_history_page.chunk_order",
                ));
            }
            self.clear();
            self.node_id.clone_from(&msg.node_id);
            self.panel_id.clone_from(&msg.panel_id);
            self.request_id = msg.request_id;
            self.stream_epoch = msg.stream_epoch;
            self.before_line = msg.before_line;
            self.chunk_count = msg.chunk_count;
            self.next_index = 0;
            return Ok(());
        }
        if self.chunk_count == 0 {
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.chunk_order",
            ));
        }
        let header_matches = msg.node_id == self.node_id
            && msg.panel_id == self.panel_id
            && msg.request_id == self.request_id
            && msg.stream_epoch == self.stream_epoch
            && msg.before_line == self.before_line
            && msg.chunk_count == self.chunk_count;
        if !header_matches {
            return Err(ProtocolValidationError::IdentityConflict(
                "conversation_history_page.chunk_header",
            ));
        }
        if msg.chunk_index != self.next_index {
            return Err(ProtocolValidationError::InvalidPayload(
                "conversation_history_page.chunk_order",
            ));
        }
        Ok(())
    }

    fn push_inner(&mut self, msg: ConversationHistoryPage) -> VResult<Option<AssembledConversationHistoryPage>> {
        let (msg, chunk_bytes, chunk_embeds) = sanitize_conversation_history_page_with_stats(msg)?;
        let outcome = ConversationHistoryOutcome::try_from(msg.outcome)
            .map_err(|_| ProtocolValidationError::InvalidPayload("conversation_history_page.outcome"))?;
        if outcome != ConversationHistoryOutcome::Ok {
            self.clear();
            return Ok(Some(AssembledConversationHistoryPage {
                request_id: msg.request_id,
                stream_epoch: msg.stream_epoch,
                before_line: msg.before_line,
                outcome,
                blocks: Vec::new(),
                has_more_above: false,
                unloaded_older_rows: 0,
                page_rows: 0,
            }));
        }

        self.budget
            .validate_chunk_bounds(msg.chunk_index, msg.chunk_count, &HISTORY_PAGE_LIMIT_FIELDS)?;
        self.validate_or_start_chunk_header(&msg)?;

        let next_totals =
            self.budget
                .check_next_chunk(chunk_bytes, msg.blocks.len(), chunk_embeds, &HISTORY_PAGE_LIMIT_FIELDS)?;

        for wire_block in msg.blocks {
            if self.last_block_id.is_some_and(|prev| wire_block.id <= prev) {
                return Err(ProtocolValidationError::InvalidPayload(
                    "conversation_history_page.blocks",
                ));
            }
            self.last_block_id = Some(wire_block.id);
            let block = conversation_block_into_model(wire_block)?;
            self.blocks.push(block);
        }

        self.budget.commit(next_totals);
        self.next_index = self.next_index.saturating_add(1);
        if self.next_index < self.chunk_count {
            return Ok(None);
        }

        let assembled = AssembledConversationHistoryPage {
            request_id: self.request_id,
            stream_epoch: self.stream_epoch,
            before_line: self.before_line,
            outcome: ConversationHistoryOutcome::Ok,
            blocks: std::mem::take(&mut self.blocks),
            has_more_above: msg.has_more_above,
            unloaded_older_rows: msg.unloaded_older_rows,
            page_rows: msg.page_rows,
        };
        self.clear();
        Ok(Some(assembled))
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{Block, BlockBody, BlockId, Inline, InlineStyle, Node};

    use super::*;

    fn sample_block(id: u64, text: &str) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        }
    }

    #[test]
    fn conversation_history_messages_roundtrip_and_validate() {
        assert!(conversation_history_usable_on_connection(
            true,
            [
                CAPABILITY_CONVERSATION_V1,
                CAPABILITY_CONVERSATION_EPOCH_V1,
                CAPABILITY_CONVERSATION_HISTORY_V1,
            ]
        ));
        assert!(!conversation_history_usable_on_connection(
            true,
            [CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_EPOCH_V1]
        ));

        let req = ConversationHistoryRequest {
            node_id: "home-1".into(),
            panel_id: "p-1".into(),
            subscriber_id: 7,
            request_id: 1,
            stream_epoch: 42,
            before_line: 3000,
        };
        assert!(sanitize_conversation_history_request(req.clone()).is_ok());

        let mut bad_req = req;
        bad_req.request_id = 0;
        assert!(sanitize_conversation_history_request(bad_req).is_err());

        let blocks = vec![sample_block(100, "Earlier turn 1"), sample_block(120, "Earlier turn 2")];
        let chunks =
            conversation_history_page_chunks_from_blocks("home-1", "p-1", 7, 1, 42, 3000, &blocks, true, 1500, 512)
                .expect("chunks");
        assert_eq!(chunks.len(), 1);
        let mut reassembler = ConversationHistoryPageReassembler::new();
        let assembled = reassembler.push(chunks[0].clone()).expect("push").expect("complete");
        assert_eq!(assembled.blocks, blocks);
        assert!(assembled.has_more_above);
        assert_eq!(assembled.unloaded_older_rows, 1500);
        assert_eq!(assembled.page_rows, 512);

        let err_page = conversation_history_error_page(
            "home-1",
            "p-1",
            7,
            2,
            42,
            100,
            ConversationHistoryOutcome::NoMoreHistory,
        );
        let assembled_err = reassembler.push(err_page).expect("push err").expect("complete err");
        assert_eq!(assembled_err.outcome, ConversationHistoryOutcome::NoMoreHistory);
        assert!(assembled_err.blocks.is_empty());
    }
}
