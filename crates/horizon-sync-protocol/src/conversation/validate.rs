use std::collections::HashSet;

use horizon_conversation::{
    DocumentLimits, InlineStyle, MAX_PROMPT_SUGGESTION_BYTES, is_allowed_link_target, is_deceptive_display_char,
    is_valid_embed_path_syntax,
};
use prost::Message as _;

use super::{MAX_CONVERSATION_FULL_BYTES, MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_MESSAGE_BYTES};
use crate::{
    ConversationBlock, ConversationBlockKind, ConversationCodeToken, ConversationDelta, ConversationEmbed,
    ConversationFallback, ConversationFallbackReason, ConversationFull, ConversationInline, ConversationListItem,
    ConversationNode, ConversationNodeKind, ConversationQuestion, ConversationResync, ConversationStatusLine,
    ConversationSubscribe, ConversationTableCell, ConversationTableRow, ConversationTokenClass, ConversationToolCall,
    ConversationUnsubscribe, ProtocolValidationError, validate_sync_id,
};

use ProtocolValidationError as VErr;

type VResult<T = ()> = Result<T, ProtocolValidationError>;

pub(crate) fn ensure(cond: bool, err: VErr) -> VResult {
    cond.then_some(()).ok_or(err)
}

pub(crate) fn check_count(len: usize, max: usize, field: &'static str) -> VResult {
    ensure(len <= max, VErr::CountExceeded(field, len, max))
}

pub(crate) fn check_bytes(value: &str, max: usize, field: &'static str) -> VResult {
    ensure(value.len() <= max, VErr::FieldTooLong(field, max))
}

pub(crate) fn validate_panel_ids(node_id: &str, panel_id: &str, ctx: &'static str) -> VResult {
    validate_sync_id(node_id, ctx)?;
    validate_sync_id(panel_id, ctx)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WholeDocumentLimitFields {
    pub(crate) chunk_count: &'static str,
    pub(crate) chunk_index: &'static str,
    pub(crate) total_bytes: &'static str,
    pub(crate) blocks: &'static str,
    pub(crate) embeds: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ChunkedDocumentTotals {
    bytes: usize,
    blocks: usize,
    embeds: usize,
}

/// Shared whole-document and whole-page limit tracker used by both
/// `ConversationFullReassembler` and `ConversationHistoryPageReassembler`.
///
/// Enforces chunk count/index bounds and cumulative byte, block, and embed
/// ceilings without mutating state until [`Self::commit`] is called.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ChunkedDocumentBudget {
    max_chunks: u32,
    max_total_bytes: usize,
    total_bytes: usize,
    total_blocks: usize,
    total_embeds: usize,
}

impl ChunkedDocumentBudget {
    pub(crate) const fn new() -> Self {
        Self {
            max_chunks: MAX_CONVERSATION_FULL_CHUNKS,
            max_total_bytes: MAX_CONVERSATION_FULL_BYTES,
            total_bytes: 0,
            total_blocks: 0,
            total_embeds: 0,
        }
    }

    pub(crate) fn with_limits(max_chunks: u32, max_total_bytes: usize) -> Self {
        Self {
            max_chunks: max_chunks.clamp(1, MAX_CONVERSATION_FULL_CHUNKS),
            max_total_bytes: max_total_bytes.min(MAX_CONVERSATION_FULL_BYTES),
            total_bytes: 0,
            total_blocks: 0,
            total_embeds: 0,
        }
    }

    pub(crate) const fn reset(&mut self) {
        self.total_bytes = 0;
        self.total_blocks = 0;
        self.total_embeds = 0;
    }

    pub(crate) const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub(crate) const fn total_blocks(&self) -> usize {
        self.total_blocks
    }

    pub(crate) const fn total_embeds(&self) -> usize {
        self.total_embeds
    }

    pub(crate) fn validate_chunk_bounds(
        &self,
        chunk_index: u32,
        chunk_count: u32,
        fields: &WholeDocumentLimitFields,
    ) -> VResult {
        ensure(
            (1..=self.max_chunks).contains(&chunk_count),
            VErr::InvalidPayload(fields.chunk_count),
        )?;
        ensure(chunk_index < chunk_count, VErr::InvalidPayload(fields.chunk_index))
    }

    pub(crate) fn check_next_chunk(
        &self,
        chunk_bytes: usize,
        chunk_blocks: usize,
        chunk_embeds: usize,
        fields: &WholeDocumentLimitFields,
    ) -> VResult<ChunkedDocumentTotals> {
        let bytes = self.total_bytes.saturating_add(chunk_bytes);
        ensure(
            bytes <= self.max_total_bytes,
            VErr::FieldTooLong(fields.total_bytes, self.max_total_bytes),
        )?;
        let blocks = self.total_blocks.saturating_add(chunk_blocks);
        check_count(blocks, DocumentLimits::MAX_BLOCKS, fields.blocks)?;
        let embeds = self.total_embeds.saturating_add(chunk_embeds);
        check_count(embeds, DocumentLimits::MAX_EMBEDS_PER_DOCUMENT, fields.embeds)?;
        Ok(ChunkedDocumentTotals { bytes, blocks, embeds })
    }

    pub(crate) const fn commit(&mut self, totals: ChunkedDocumentTotals) {
        self.total_bytes = totals.bytes;
        self.total_blocks = totals.blocks;
        self.total_embeds = totals.embeds;
    }
}

/// # Errors
/// Returns [`ProtocolValidationError`] when panel identifiers are invalid.
pub fn sanitize_conversation_subscribe(msg: ConversationSubscribe) -> VResult<ConversationSubscribe> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_subscribe")?;
    Ok(msg)
}

/// # Errors
/// Returns [`ProtocolValidationError`] when panel identifiers are invalid.
pub fn sanitize_conversation_unsubscribe(msg: ConversationUnsubscribe) -> VResult<ConversationUnsubscribe> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_unsubscribe")?;
    Ok(msg)
}

/// # Errors
/// Returns [`ProtocolValidationError`] when panel identifiers are invalid.
pub fn sanitize_conversation_resync(msg: ConversationResync) -> VResult<ConversationResync> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_resync")?;
    Ok(msg)
}

/// # Errors
/// Returns [`ProtocolValidationError`] for invalid panel identifiers, an unknown or unspecified
/// reason, an open approval with a reason other than `Unavailable`, or a start page with a reason other than
/// `NoConversationForm`.
pub fn sanitize_conversation_fallback(msg: ConversationFallback) -> VResult<ConversationFallback> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_fallback")?;
    let reason = ConversationFallbackReason::try_from(msg.reason).unwrap_or(ConversationFallbackReason::Unspecified);
    ensure(
        reason != ConversationFallbackReason::Unspecified,
        VErr::InvalidPayload("conversation_fallback.reason"),
    )?;
    ensure(
        !msg.approval_open || reason == ConversationFallbackReason::Unavailable,
        VErr::InvalidPayload("conversation_fallback.approval_open"),
    )?;
    ensure(
        !msg.start_page || reason == ConversationFallbackReason::NoConversationForm,
        VErr::InvalidPayload("conversation_fallback.start_page"),
    )?;
    Ok(msg)
}

/// # Errors
/// Returns [`ProtocolValidationError`] when identifiers, chunk bounds, message size, or document limits fail.
pub fn sanitize_conversation_full(msg: ConversationFull) -> VResult<ConversationFull> {
    sanitize_conversation_full_with_stats(msg).map(|(clean, _, _)| clean)
}

pub(crate) fn sanitize_conversation_full_with_stats(
    mut msg: ConversationFull,
) -> VResult<(ConversationFull, usize, usize)> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_full")?;
    ensure(
        msg.stream_epoch > 0,
        VErr::InvalidPayload("conversation_full.stream_epoch"),
    )?;
    ensure(msg.revision > 0, VErr::InvalidPayload("conversation_full.revision"))?;
    ensure(
        (1..=MAX_CONVERSATION_FULL_CHUNKS).contains(&msg.chunk_count),
        VErr::InvalidPayload("conversation_full.chunk_count"),
    )?;
    ensure(
        msg.chunk_index < msg.chunk_count,
        VErr::InvalidPayload("conversation_full.chunk_index"),
    )?;
    if msg.chunk_index + 1 < msg.chunk_count {
        ensure(msg.status.is_none(), VErr::InvalidPayload("conversation_full.status"))?;
        ensure(
            msg.queued_previews.is_empty(),
            VErr::InvalidPayload("conversation_full.queued_previews"),
        )?;
        ensure(
            msg.prompt_suggestion.is_empty(),
            VErr::InvalidPayload("conversation_full.prompt_suggestion"),
        )?;
        ensure(
            msg.agent_sent_files.is_empty(),
            VErr::InvalidPayload("conversation_full.agent_sent_files"),
        )?;
    }
    validate_queued_previews(&msg.queued_previews)?;
    validate_prompt_suggestion(&msg.prompt_suggestion)?;
    if let Some(status) = &msg.status {
        validate_status(status)?;
    }
    validate_agent_sent_files(&msg.agent_sent_files)?;
    check_count(msg.blocks.len(), DocumentLimits::MAX_BLOCKS, "conversation_full.blocks")?;
    let encoded_len = msg.encoded_len();
    ensure(
        encoded_len <= MAX_CONVERSATION_MESSAGE_BYTES,
        VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES),
    )?;
    let total_embeds = sanitize_blocks(&mut msg.blocks, "conversation_full.blocks")?;
    msg.unloaded_older_rows = msg.unloaded_older_rows.min(super::CONVERSATION_HISTORY_MAX_ROWS);
    msg.loaded_history_rows = msg.loaded_history_rows.min(super::CONVERSATION_HISTORY_MAX_ROWS);
    Ok((msg, encoded_len, total_embeds))
}

/// # Errors
/// Returns [`ProtocolValidationError`] when identifiers, revision order, message size, or document limits fail.
pub fn sanitize_conversation_delta(mut msg: ConversationDelta) -> VResult<ConversationDelta> {
    validate_panel_ids(&msg.node_id, &msg.panel_id, "conversation_delta")?;
    ensure(
        msg.stream_epoch > 0,
        VErr::InvalidPayload("conversation_delta.stream_epoch"),
    )?;
    ensure(
        msg.base_revision > 0 && msg.revision > msg.base_revision,
        VErr::InvalidPayload("conversation_delta.revision"),
    )?;
    check_count(
        msg.removed_block_ids.len(),
        DocumentLimits::MAX_BLOCKS,
        "conversation_delta.removed_block_ids",
    )?;
    check_count(
        msg.upsert_blocks.len(),
        DocumentLimits::MAX_BLOCKS,
        "conversation_delta.upsert_blocks",
    )?;
    validate_queued_previews(&msg.queued_previews)?;
    validate_prompt_suggestion(&msg.prompt_suggestion)?;
    if let Some(status) = &msg.status {
        validate_status(status)?;
    }
    if let Some(sent) = &msg.agent_sent_files {
        validate_agent_sent_files(&sent.files)?;
    }
    ensure(
        msg.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES,
        VErr::FieldTooLong("conversation_delta", MAX_CONVERSATION_MESSAGE_BYTES),
    )?;
    let mut seen_removed = HashSet::with_capacity(msg.removed_block_ids.len());
    for &id in &msg.removed_block_ids {
        ensure(
            seen_removed.insert(id),
            VErr::IdentityConflict("conversation_delta.removed_block_ids"),
        )?;
    }
    let _ = sanitize_blocks(&mut msg.upsert_blocks, "conversation_delta.upsert_blocks")?;
    msg.unloaded_older_rows = msg.unloaded_older_rows.min(super::CONVERSATION_HISTORY_MAX_ROWS);
    msg.loaded_history_rows = msg.loaded_history_rows.min(super::CONVERSATION_HISTORY_MAX_ROWS);
    Ok(msg)
}

pub(crate) fn validate_queued_previews(previews: &[String]) -> VResult {
    horizon_conversation::model::limits::validate_queued_previews(previews)
        .map_err(|_| VErr::InvalidPayload("conversation.queued_previews"))
}

pub(crate) fn validate_prompt_suggestion(suggestion: &str) -> VResult {
    if suggestion.is_empty() {
        return Ok(());
    }
    check_bytes(
        suggestion,
        MAX_PROMPT_SUGGESTION_BYTES,
        "conversation.prompt_suggestion",
    )?;
    ensure(
        !suggestion.trim().is_empty()
            && !suggestion
                .chars()
                .any(|ch| ch.is_control() || is_deceptive_display_char(ch)),
        VErr::InvalidPayload("conversation.prompt_suggestion"),
    )
}

fn validate_status(status: &ConversationStatusLine) -> VResult {
    check_bytes(&status.text, DocumentLimits::MAX_STATUS_BYTES, "conversation.status")
}

pub(crate) fn validate_agent_sent_files(files: &[String]) -> VResult {
    check_count(
        files.len(),
        DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
        "conversation.agent_sent_files",
    )?;
    for path in files {
        check_bytes(
            path,
            DocumentLimits::MAX_ASSET_REF_BYTES,
            "conversation.agent_sent_file",
        )?;
        ensure(
            is_valid_embed_path_syntax(path),
            VErr::InvalidPayload("conversation.agent_sent_file"),
        )?;
    }
    Ok(())
}

fn sanitize_blocks(blocks: &mut [ConversationBlock], field: &'static str) -> VResult<usize> {
    check_count(blocks.len(), DocumentLimits::MAX_BLOCKS, field)?;
    let mut seen_ids = HashSet::with_capacity(blocks.len());
    let mut total_embeds = 0usize;
    for block in blocks {
        ensure(seen_ids.insert(block.id), VErr::IdentityConflict(field))?;
        let block_embeds = sanitize_block(block)?;
        total_embeds = total_embeds.saturating_add(block_embeds);
        check_count(
            total_embeds,
            DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            "conversation.embeds_per_document",
        )?;
    }
    Ok(total_embeds)
}

/// A marked block must also be a complete fallback paragraph for older peers.
/// Check the model's smaller label limit before a full, delta or page can use it.
pub(super) fn divider_label(block: &ConversationBlock) -> VResult<&str> {
    let invalid = VErr::InvalidPayload("conversation_block.divider");
    let [node] = block.nodes.as_slice() else {
        return Err(invalid);
    };
    let [inline] = node.inlines.as_slice() else {
        return Err(invalid);
    };
    ensure(
        block.kind == ConversationBlockKind::Agent as i32
            && block.tool_calls.is_empty()
            && block.question.is_none()
            && node.kind == ConversationNodeKind::Paragraph as i32
            && !has_unused_fields_for(node, ConversationNodeKind::Paragraph)
            && inline.style_bits == u32::from(InlineStyle::ITALIC.bits())
            && inline.link.is_none(),
        invalid,
    )?;
    let label = inline.text.as_str();
    check_bytes(label, DocumentLimits::MAX_STATUS_BYTES, "divider.label")?;
    ensure(
        !label.trim().is_empty()
            && !label
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')),
        VErr::InvalidPayload("divider.label"),
    )?;
    Ok(label)
}

/// The count of a waiting-questions notice, or `None` for an ordinary block.
/// Only a divider can carry a count, and the count must fit the question form.
pub(super) fn waiting_questions(block: &ConversationBlock) -> VResult<Option<u8>> {
    if block.waiting_questions == 0 {
        return Ok(None);
    }
    let count = u8::try_from(block.waiting_questions)
        .ok()
        .filter(|count| block.divider && usize::from(*count) <= DocumentLimits::MAX_QUESTION_TABS)
        .ok_or(VErr::InvalidPayload("conversation_block.waiting_questions"))?;
    Ok(Some(count))
}

pub(crate) fn sanitize_block(block: &mut ConversationBlock) -> VResult<usize> {
    waiting_questions(block)?;
    let kind = ConversationBlockKind::try_from(block.kind).unwrap_or(ConversationBlockKind::Unspecified);
    match kind {
        ConversationBlockKind::Person | ConversationBlockKind::Agent => {
            ensure(
                block.tool_calls.is_empty() && block.question.is_none(),
                VErr::InvalidPayload("conversation_block.unused_fields"),
            )?;
            let mut block_embeds = 0usize;
            sanitize_nodes(&mut block.nodes, 0, &mut block_embeds)?;
            if block.divider {
                divider_label(block)?;
            }
            Ok(block_embeds)
        }
        ConversationBlockKind::ToolRun => {
            ensure(
                block.nodes.is_empty() && block.question.is_none() && !block.divider,
                VErr::InvalidPayload("conversation_block.unused_fields"),
            )?;
            validate_tool_calls(&block.tool_calls)?;
            Ok(0)
        }
        ConversationBlockKind::Question => {
            ensure(
                block.nodes.is_empty() && block.tool_calls.is_empty() && !block.divider,
                VErr::InvalidPayload("conversation_block.unused_fields"),
            )?;
            let Some(question) = &block.question else {
                return Err(VErr::InvalidPayload("conversation_block.question"));
            };
            validate_question(question)?;
            Ok(0)
        }
        ConversationBlockKind::Unspecified => Err(VErr::InvalidPayload("conversation_block.kind")),
    }
}

fn validate_tool_calls(calls: &[ConversationToolCall]) -> VResult {
    check_count(
        calls.len(),
        DocumentLimits::MAX_TOOL_CALLS_PER_RUN,
        "conversation.tool_calls",
    )?;
    for call in calls {
        check_bytes(&call.name, DocumentLimits::MAX_TEXT_BYTES, "tool_call.name")?;
        check_bytes(&call.argument, DocumentLimits::MAX_TEXT_BYTES, "tool_call.argument")?;
        check_count(
            call.preview.len(),
            DocumentLimits::MAX_TOOL_PREVIEW_LINES,
            "tool_call.preview",
        )?;
        for line in &call.preview {
            check_bytes(line, DocumentLimits::MAX_TEXT_BYTES, "tool_call.preview_line")?;
        }
    }
    Ok(())
}

fn validate_question(question: &ConversationQuestion) -> VResult {
    check_bytes(&question.title, DocumentLimits::MAX_TEXT_BYTES, "question.title")?;
    if let Some(prompt) = &question.prompt {
        check_bytes(prompt, DocumentLimits::MAX_TEXT_BYTES, "question.prompt")?;
    }
    check_count(
        question.options.len(),
        DocumentLimits::MAX_QUESTION_OPTIONS,
        "question.options",
    )?;
    for opt in &question.options {
        check_bytes(&opt.label, DocumentLimits::MAX_TEXT_BYTES, "question.option.label")?;
        if let Some(desc) = &opt.description {
            check_bytes(desc, DocumentLimits::MAX_TEXT_BYTES, "question.option.description")?;
        }
    }
    check_count(question.tabs.len(), DocumentLimits::MAX_QUESTION_TABS, "question.tabs")?;
    for tab in &question.tabs {
        check_bytes(&tab.title, DocumentLimits::MAX_TEXT_BYTES, "question.tab.title")?;
    }
    check_count(
        question.review.len(),
        DocumentLimits::MAX_QUESTION_REVIEW_ANSWERS,
        "question.review",
    )?;
    for item in &question.review {
        check_bytes(
            &item.question,
            DocumentLimits::MAX_TEXT_BYTES,
            "question.review.question",
        )?;
        check_bytes(&item.answer, DocumentLimits::MAX_TEXT_BYTES, "question.review.answer")?;
    }
    Ok(())
}

fn sanitize_nodes(nodes: &mut [ConversationNode], depth: usize, block_embeds: &mut usize) -> VResult {
    ensure(
        depth <= DocumentLimits::MAX_NESTING_DEPTH,
        VErr::CountExceeded("conversation.nesting_depth", depth, DocumentLimits::MAX_NESTING_DEPTH),
    )?;
    check_count(
        nodes.len(),
        DocumentLimits::MAX_NODES_PER_CONTAINER,
        "conversation.nodes",
    )?;
    for node in nodes {
        sanitize_node(node, depth, block_embeds)?;
    }
    Ok(())
}

fn has_unused_fields_for(node: &ConversationNode, kind: ConversationNodeKind) -> bool {
    let inlines_ok = matches!(kind, ConversationNodeKind::Paragraph | ConversationNodeKind::Heading);
    let heading_ok = kind == ConversationNodeKind::Heading;
    let list_ok = kind == ConversationNodeKind::List;
    let quote_ok = kind == ConversationNodeKind::Quote;
    let code_ok = kind == ConversationNodeKind::Code;
    let table_ok = kind == ConversationNodeKind::Table;
    let embed_ok = kind == ConversationNodeKind::Embed;

    (!inlines_ok && !node.inlines.is_empty())
        || (!heading_ok && node.heading_level != 0)
        || (!list_ok && (node.list_ordered || node.list_start != 0 || !node.list_items.is_empty()))
        || (!quote_ok && !node.quote_children.is_empty())
        || (!code_ok && (node.code_language.is_some() || !node.code_text.is_empty() || !node.code_tokens.is_empty()))
        || (!table_ok && (!node.table_head.is_empty() || !node.table_rows.is_empty()))
        || (!embed_ok && node.embed.is_some())
}

fn sanitize_node(node: &mut ConversationNode, depth: usize, block_embeds: &mut usize) -> VResult {
    let kind = ConversationNodeKind::try_from(node.kind).unwrap_or(ConversationNodeKind::Unspecified);
    ensure(
        kind != ConversationNodeKind::Unspecified,
        VErr::InvalidPayload("conversation_node.kind"),
    )?;
    ensure(
        !has_unused_fields_for(node, kind),
        VErr::InvalidPayload("conversation_node.unused_fields"),
    )?;
    match kind {
        ConversationNodeKind::Paragraph => sanitize_inlines(&mut node.inlines),
        ConversationNodeKind::Heading => {
            let min = u32::from(DocumentLimits::MIN_HEADING_LEVEL);
            let max = u32::from(DocumentLimits::MAX_HEADING_LEVEL);
            ensure(
                (min..=max).contains(&node.heading_level),
                VErr::InvalidPayload("conversation_node.heading_level"),
            )?;
            sanitize_inlines(&mut node.inlines)
        }
        ConversationNodeKind::List => sanitize_list_items(&mut node.list_items, depth, block_embeds),
        ConversationNodeKind::Quote => sanitize_nodes(&mut node.quote_children, depth + 1, block_embeds),
        ConversationNodeKind::Code => validate_code(node.code_language.as_deref(), &node.code_text, &node.code_tokens),
        ConversationNodeKind::Table => sanitize_table(&mut node.table_head, &mut node.table_rows),
        ConversationNodeKind::Embed => {
            *block_embeds = block_embeds.saturating_add(1);
            check_count(
                *block_embeds,
                DocumentLimits::MAX_EMBEDS_PER_BLOCK,
                "conversation.embeds_per_block",
            )?;
            let Some(embed) = &node.embed else {
                return Err(VErr::InvalidPayload("conversation_node.embed"));
            };
            validate_embed(embed)
        }
        ConversationNodeKind::Unspecified => Err(VErr::InvalidPayload("conversation_node.kind")),
    }
}

fn sanitize_list_items(items: &mut [ConversationListItem], depth: usize, block_embeds: &mut usize) -> VResult {
    check_count(
        items.len(),
        DocumentLimits::MAX_NODES_PER_CONTAINER,
        "conversation.list_items",
    )?;
    for item in items {
        sanitize_nodes(&mut item.nodes, depth + 1, block_embeds)?;
    }
    Ok(())
}

fn sanitize_inlines(inlines: &mut [ConversationInline]) -> VResult {
    check_count(
        inlines.len(),
        DocumentLimits::MAX_INLINES_PER_SPAN,
        "conversation.inlines",
    )?;
    for inline in inlines {
        check_bytes(&inline.text, DocumentLimits::MAX_TEXT_BYTES, "inline.text")?;
        let raw_bits = u8::try_from(inline.style_bits & 0xFF).unwrap_or(0);
        inline.style_bits = u32::from(InlineStyle::from_bits_truncate(raw_bits).bits());
        if let Some(link) = &inline.link {
            check_bytes(link, DocumentLimits::MAX_TEXT_BYTES, "inline.link")?;
            ensure(
                is_allowed_link_target(link),
                VErr::InvalidPayload("conversation_inline.link"),
            )?;
        }
    }
    Ok(())
}

fn validate_code(language: Option<&str>, text: &str, tokens: &[ConversationCodeToken]) -> VResult {
    if let Some(lang) = language {
        check_bytes(lang, DocumentLimits::MAX_ASSET_REF_BYTES, "code.language")?;
    }
    check_bytes(text, DocumentLimits::MAX_TEXT_BYTES, "code.text")?;
    check_count(tokens.len(), DocumentLimits::MAX_CODE_TOKENS, "code.tokens")?;
    for tok in tokens {
        let cls = ConversationTokenClass::try_from(tok.token_class).unwrap_or(ConversationTokenClass::Unspecified);
        ensure(
            cls != ConversationTokenClass::Unspecified,
            VErr::InvalidPayload("code.token_class"),
        )?;
        let start = usize::try_from(tok.start).unwrap_or(usize::MAX);
        let end = usize::try_from(tok.end).unwrap_or(usize::MAX);
        let valid_range =
            start <= end && end <= text.len() && text.is_char_boundary(start) && text.is_char_boundary(end);
        ensure(valid_range, VErr::InvalidPayload("code.token_range"))?;
    }
    Ok(())
}

fn sanitize_table(head: &mut [ConversationTableCell], rows: &mut [ConversationTableRow]) -> VResult {
    check_count(head.len(), DocumentLimits::MAX_TABLE_COLUMNS, "table.head")?;
    for cell in head {
        sanitize_inlines(&mut cell.inlines)?;
    }
    check_count(rows.len(), DocumentLimits::MAX_TABLE_ROWS, "table.rows")?;
    for row in rows {
        check_count(row.cells.len(), DocumentLimits::MAX_TABLE_COLUMNS, "table.row.cells")?;
        for cell in &mut row.cells {
            sanitize_inlines(&mut cell.inlines)?;
        }
    }
    Ok(())
}

fn validate_embed(embed: &ConversationEmbed) -> VResult {
    if embed.is_image {
        ensure(embed.other_kind.is_empty(), VErr::InvalidPayload("embed.other_kind"))?;
    } else {
        check_bytes(&embed.other_kind, DocumentLimits::MAX_ASSET_REF_BYTES, "embed.kind")?;
    }
    check_bytes(&embed.asset, DocumentLimits::MAX_ASSET_REF_BYTES, "embed.asset")?;
    check_bytes(&embed.fallback, DocumentLimits::MAX_TEXT_BYTES, "embed.fallback")
}
