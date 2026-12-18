//! Centralized size bounds, typed errors, and validated builder for
//! [`ConversationDocument`].

use std::collections::HashSet;

use thiserror::Error;

use super::{
    AssetRef, Block, BlockBody, BlockId, CodeToken, ConversationDocument, Embed, EmbedKind, Inline, ListItem, Node,
    PermissionPrompt, Question, StatusLine, ToolCall,
};

/// Finite, generous structural limits enforced by [`ConversationDocumentBuilder`]
/// and [`ConversationDocument::validate`].
pub struct DocumentLimits;

impl DocumentLimits {
    /// Maximum number of blocks in a single document.
    pub const MAX_BLOCKS: usize = 4_096;
    /// Maximum byte length of one text field (inline span, code text, fallback,
    /// tool argument, preview line, or question text).
    pub const MAX_TEXT_BYTES: usize = 256 * 1024;
    /// Maximum number of direct child nodes in a block, list item, or quote.
    pub const MAX_NODES_PER_CONTAINER: usize = 1_024;
    /// Maximum nesting depth for recursive nodes (`Quote` and `List`).
    pub const MAX_NESTING_DEPTH: usize = 32;
    /// Maximum number of tool calls inside a single [`BlockBody::ToolRun`].
    pub const MAX_TOOL_CALLS_PER_RUN: usize = 256;
    /// Maximum number of preview lines inside a single [`ToolCall`].
    pub const MAX_TOOL_PREVIEW_LINES: usize = 64;
    /// Maximum number of selectable options inside a [`Question`].
    pub const MAX_QUESTION_OPTIONS: usize = 64;
    /// Maximum number of tab headers inside a [`Question`].
    pub const MAX_QUESTION_TABS: usize = 64;
    /// Maximum number of review answers inside a [`Question`].
    pub const MAX_QUESTION_REVIEW_ANSWERS: usize = 64;
    /// Maximum number of inline spans inside one paragraph, heading, or cell.
    pub const MAX_INLINES_PER_SPAN: usize = 1_024;
    /// Maximum number of syntax or diff tokens inside one [`Node::Code`].
    pub const MAX_CODE_TOKENS: usize = 32_768;
    /// Maximum number of columns in a [`Node::Table`].
    pub const MAX_TABLE_COLUMNS: usize = 64;
    /// Maximum number of body rows in a [`Node::Table`].
    pub const MAX_TABLE_ROWS: usize = 1_024;
    /// Maximum byte length of a [`StatusLine::text`].
    pub const MAX_STATUS_BYTES: usize = 1_024;
    /// Maximum number of pending items carried on the live tail.
    pub const MAX_QUEUED_PREVIEWS: usize = 32;
    /// Maximum byte length of an [`super::AssetRef`] or unknown embed kind name.
    pub const MAX_ASSET_REF_BYTES: usize = 512;
    /// Maximum number of [`Embed`] nodes inside a single [`Block`].
    pub const MAX_EMBEDS_PER_BLOCK: usize = 16;
    /// Maximum total number of [`Embed`] nodes across a single [`ConversationDocument`].
    pub const MAX_EMBEDS_PER_DOCUMENT: usize = 512;
    /// Maximum number of selectable options inside a [`PermissionPrompt`].
    pub const MAX_PERMISSION_OPTIONS: usize = 16;
    /// Maximum number of structured fields inside a [`PermissionPrompt`].
    pub const MAX_PERMISSION_FIELDS: usize = 16;
    /// Maximum byte length of a [`super::PermissionPromptOption::key`].
    pub const MAX_PERMISSION_KEY_BYTES: usize = 16;
    /// Maximum byte length of a [`super::PermissionPromptOption::send_bytes`].
    pub const MAX_PERMISSION_SEND_BYTES: usize = 32;
    /// Maximum number of lines retained in a [`super::PermissionPromptCode::text`].
    pub const MAX_PERMISSION_CODE_LINES: usize = 64;
    /// Minimum valid Markdown heading level.
    pub const MIN_HEADING_LEVEL: u8 = 1;
    /// Maximum valid Markdown heading level.
    pub const MAX_HEADING_LEVEL: u8 = 6;
}

/// Error returned when a conversation document exceeds [`DocumentLimits`] or
/// violates a structural invariant.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum DocumentError {
    #[error("document has {count} blocks, exceeding limit of {max}")]
    TooManyBlocks { count: usize, max: usize },
    #[error("too many pending conversation previews")]
    TooManyQueuedPreviews,
    #[error("pending conversation preview must be a nonblank single line")]
    InvalidQueuedPreview,
    #[error("duplicate block id {id:?}")]
    DuplicateBlockId { id: BlockId },
    #[error("{field} length {len} bytes exceeds limit of {max} bytes")]
    TextTooLong {
        field: &'static str,
        len: usize,
        max: usize,
    },
    #[error("container has {count} nodes, exceeding limit of {max}")]
    TooManyNodes { count: usize, max: usize },
    #[error("node nesting depth {depth} exceeds limit of {max}")]
    NestingTooDeep { depth: usize, max: usize },
    #[error("tool run has {count} calls, exceeding limit of {max}")]
    TooManyToolCalls { count: usize, max: usize },
    #[error("tool call has {count} preview lines, exceeding limit of {max}")]
    TooManyPreviewLines { count: usize, max: usize },
    #[error("question has {count} options, exceeding limit of {max}")]
    TooManyQuestionOptions { count: usize, max: usize },
    #[error("question has {count} tabs, exceeding limit of {max}")]
    TooManyQuestionTabs { count: usize, max: usize },
    #[error("question has {count} review answers, exceeding limit of {max}")]
    TooManyQuestionReviewAnswers { count: usize, max: usize },
    #[error("inline sequence has {count} spans, exceeding limit of {max}")]
    TooManyInlines { count: usize, max: usize },
    #[error("code block has {count} tokens, exceeding limit of {max}")]
    TooManyCodeTokens { count: usize, max: usize },
    #[error("code token range {start}..{end} is invalid for code of {text_len} bytes")]
    InvalidCodeTokenRange { start: u32, end: u32, text_len: usize },
    #[error("table row has {count} columns, exceeding limit of {max}")]
    TooManyTableColumns { count: usize, max: usize },
    #[error("table has {count} rows, exceeding limit of {max}")]
    TooManyTableRows { count: usize, max: usize },
    #[error("heading level {level} is outside 1..=6")]
    InvalidHeadingLevel { level: u8 },
    #[error("inline link target is not an allowed https URL")]
    InvalidLinkTarget,
    #[error("block has {count} embeds, exceeding limit of {max}")]
    TooManyEmbedsInBlock { count: usize, max: usize },
    #[error("document has {count} embeds, exceeding limit of {max}")]
    TooManyEmbedsInDocument { count: usize, max: usize },
    #[error("permission prompt has {count} options, exceeding limit of {max}")]
    TooManyPermissionOptions { count: usize, max: usize },
    #[error("permission prompt has {count} fields, exceeding limit of {max}")]
    TooManyPermissionFields { count: usize, max: usize },
    #[error("permission option send bytes length {len} exceeds limit of {max}")]
    PermissionSendBytesTooLong { len: usize, max: usize },
    #[error("permission prompt default option {index} is out of bounds for {count} options")]
    InvalidPermissionDefaultOption { index: usize, count: usize },
}

/// Validated builder for [`ConversationDocument`].
#[derive(Clone, Debug, Default)]
pub struct ConversationDocumentBuilder {
    has_conversation_form: bool,
    blocks: Vec<Block>,
    seen_ids: HashSet<BlockId>,
    total_embeds: usize,
    status: Option<StatusLine>,
    queued_previews: Vec<String>,
    revision: u64,
    agent_sent_files: Vec<AssetRef>,
    permission_prompt: Option<PermissionPrompt>,
}

impl ConversationDocumentBuilder {
    /// Start building a document for `revision`.
    #[must_use]
    pub fn new(revision: u64) -> Self {
        Self {
            revision,
            ..Self::default()
        }
    }

    /// Record whether the terminal content had recognizable conversation form.
    #[must_use]
    pub const fn has_conversation_form(mut self, has_conversation_form: bool) -> Self {
        self.has_conversation_form = has_conversation_form;
        self
    }

    /// Set the optional trailing status line after checking its length bound.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::TextTooLong`] if `status.text` exceeds
    /// [`DocumentLimits::MAX_STATUS_BYTES`].
    pub fn status(mut self, status: StatusLine) -> Result<Self, DocumentError> {
        validate_status(&status)?;
        self.status = Some(status);
        Ok(self)
    }

    /// Replace the display-only queue on this live document.
    ///
    /// # Errors
    ///
    /// Returns a [`DocumentError`] if a preview is invalid or the list is too long.
    pub fn queued_previews(mut self, previews: Vec<String>) -> Result<Self, DocumentError> {
        validate_queued_previews(&previews)?;
        self.queued_previews = previews;
        Ok(self)
    }

    /// Append one block after validating its contents, unique id, and document
    /// block count.
    ///
    /// # Errors
    ///
    /// Returns a [`DocumentError`] if the block exceeds any limit in
    /// [`DocumentLimits`] or reuses an existing [`BlockId`].
    pub fn push_block(&mut self, block: Block) -> Result<&mut Self, DocumentError> {
        let next_count = self.blocks.len() + 1;
        if next_count > DocumentLimits::MAX_BLOCKS {
            return Err(DocumentError::TooManyBlocks {
                count: next_count,
                max: DocumentLimits::MAX_BLOCKS,
            });
        }
        if self.seen_ids.contains(&block.id) {
            return Err(DocumentError::DuplicateBlockId { id: block.id });
        }
        let block_embeds = validate_block(&block)?;
        let next_embeds = self.total_embeds.saturating_add(block_embeds);
        if next_embeds > DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
            return Err(DocumentError::TooManyEmbedsInDocument {
                count: next_embeds,
                max: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            });
        }
        self.seen_ids.insert(block.id);
        self.total_embeds = next_embeds;
        self.blocks.push(block);
        Ok(self)
    }

    /// Append multiple blocks in order, validating each one.
    ///
    /// # Errors
    ///
    /// Returns the first [`DocumentError`] encountered.
    pub fn push_blocks(&mut self, blocks: impl IntoIterator<Item = Block>) -> Result<&mut Self, DocumentError> {
        for block in blocks {
            self.push_block(block)?;
        }
        Ok(self)
    }

    /// Record the bounded list of files explicitly sent by the agent in this
    /// conversation (collected from non-code, non-quote agent blocks).
    #[must_use]
    pub fn agent_sent_files(mut self, files: Vec<AssetRef>) -> Self {
        self.agent_sent_files = files
            .into_iter()
            .filter(|asset| asset.as_str().len() <= DocumentLimits::MAX_ASSET_REF_BYTES)
            .take(DocumentLimits::MAX_EMBEDS_PER_DOCUMENT)
            .collect();
        self
    }

    /// Set the optional trailing [`PermissionPrompt`] after validating its bounds.
    ///
    /// # Errors
    ///
    /// Returns a [`DocumentError`] if any field exceeds [`DocumentLimits`].
    pub fn permission_prompt(mut self, prompt: PermissionPrompt) -> Result<Self, DocumentError> {
        validate_permission_prompt(&prompt)?;
        self.permission_prompt = Some(prompt);
        Ok(self)
    }

    /// Finish building the validated [`ConversationDocument`].
    #[must_use]
    pub fn build(self) -> ConversationDocument {
        ConversationDocument {
            has_conversation_form: self.has_conversation_form,
            blocks: self.blocks,
            status: self.status,
            revision: self.revision,
            queued_previews: self.queued_previews,
            agent_sent_files: self.agent_sent_files,
            permission_prompt: self.permission_prompt,
        }
    }
}

pub(super) fn validate_document(document: &ConversationDocument) -> Result<(), DocumentError> {
    if document.blocks.len() > DocumentLimits::MAX_BLOCKS {
        return Err(DocumentError::TooManyBlocks {
            count: document.blocks.len(),
            max: DocumentLimits::MAX_BLOCKS,
        });
    }
    if let Some(status) = &document.status {
        validate_status(status)?;
    }
    validate_queued_previews(&document.queued_previews)?;
    if let Some(prompt) = &document.permission_prompt {
        validate_permission_prompt(prompt)?;
    }
    let mut seen_ids = HashSet::with_capacity(document.blocks.len());
    let mut total_embeds = 0usize;
    for block in &document.blocks {
        if !seen_ids.insert(block.id) {
            return Err(DocumentError::DuplicateBlockId { id: block.id });
        }
        let block_embeds = validate_block(block)?;
        total_embeds = total_embeds.saturating_add(block_embeds);
        if total_embeds > DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
            return Err(DocumentError::TooManyEmbedsInDocument {
                count: total_embeds,
                max: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            });
        }
    }
    if document.agent_sent_files.len() > DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
        return Err(DocumentError::TooManyEmbedsInDocument {
            count: document.agent_sent_files.len(),
            max: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
        });
    }
    for asset in &document.agent_sent_files {
        check_text_len("agent_sent_file", asset.as_str(), DocumentLimits::MAX_ASSET_REF_BYTES)?;
    }
    Ok(())
}

/// Check pending preview bounds for both local documents and wire messages.
///
/// # Errors
///
/// Returns a [`DocumentError`] for a long queue, oversized line, blank or control text.
pub fn validate_queued_previews(previews: &[String]) -> Result<(), DocumentError> {
    if previews.len() > DocumentLimits::MAX_QUEUED_PREVIEWS {
        return Err(DocumentError::TooManyQueuedPreviews);
    }
    for text in previews {
        check_text_len("queued_preview", text, DocumentLimits::MAX_STATUS_BYTES)?;
        if text.trim().is_empty()
            || text.chars().any(|ch| {
                ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') || super::is_deceptive_display_char(ch)
            })
        {
            return Err(DocumentError::InvalidQueuedPreview);
        }
    }
    Ok(())
}

fn validate_status(status: &StatusLine) -> Result<(), DocumentError> {
    check_text_len("status.text", &status.text, DocumentLimits::MAX_STATUS_BYTES)
}

fn validate_permission_prompt(prompt: &PermissionPrompt) -> Result<(), DocumentError> {
    check_text_len("permission.title", &prompt.title, DocumentLimits::MAX_TEXT_BYTES)?;
    if let Some(target) = &prompt.target {
        check_text_len("permission.target", target, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    if let Some(environment) = &prompt.environment {
        check_text_len("permission.environment", environment, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    if let Some(description) = &prompt.description {
        check_text_len("permission.description", description, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    if let Some(code) = &prompt.code {
        if let Some(language) = &code.language {
            check_text_len(
                "permission.code.language",
                language,
                DocumentLimits::MAX_ASSET_REF_BYTES,
            )?;
        }
        check_text_len("permission.code.text", &code.text, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    if prompt.fields.len() > DocumentLimits::MAX_PERMISSION_FIELDS {
        return Err(DocumentError::TooManyPermissionFields {
            count: prompt.fields.len(),
            max: DocumentLimits::MAX_PERMISSION_FIELDS,
        });
    }
    for field in &prompt.fields {
        check_text_len(
            "permission.field.label",
            &field.label,
            DocumentLimits::MAX_ASSET_REF_BYTES,
        )?;
        check_text_len("permission.field.value", &field.value, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    if prompt.options.len() > DocumentLimits::MAX_PERMISSION_OPTIONS {
        return Err(DocumentError::TooManyPermissionOptions {
            count: prompt.options.len(),
            max: DocumentLimits::MAX_PERMISSION_OPTIONS,
        });
    }
    for option in &prompt.options {
        check_text_len(
            "permission.option.key",
            &option.key,
            DocumentLimits::MAX_PERMISSION_KEY_BYTES,
        )?;
        check_text_len("permission.option.label", &option.label, DocumentLimits::MAX_TEXT_BYTES)?;
        if option.send_bytes.len() > DocumentLimits::MAX_PERMISSION_SEND_BYTES {
            return Err(DocumentError::PermissionSendBytesTooLong {
                len: option.send_bytes.len(),
                max: DocumentLimits::MAX_PERMISSION_SEND_BYTES,
            });
        }
    }
    if let Some(default_index) = prompt.default_option
        && default_index >= prompt.options.len()
    {
        return Err(DocumentError::InvalidPermissionDefaultOption {
            index: default_index,
            count: prompt.options.len(),
        });
    }
    Ok(())
}

fn validate_block(block: &Block) -> Result<usize, DocumentError> {
    match &block.body {
        BlockBody::Person(nodes) | BlockBody::Agent(nodes) => {
            let mut block_embeds = 0usize;
            validate_nodes(nodes, 0, &mut block_embeds)?;
            Ok(block_embeds)
        }
        BlockBody::ToolRun(calls) => {
            validate_tool_run(calls)?;
            Ok(0)
        }
        BlockBody::Question(question) => {
            validate_question(question)?;
            Ok(0)
        }
        BlockBody::Divider(label) => {
            check_text_len("divider.label", label, DocumentLimits::MAX_STATUS_BYTES)?;
            Ok(0)
        }
        BlockBody::QuestionsWaiting(count) => {
            let count = usize::from(*count);
            if count == 0 || count > DocumentLimits::MAX_QUESTION_TABS {
                return Err(DocumentError::TooManyQuestionTabs {
                    count,
                    max: DocumentLimits::MAX_QUESTION_TABS,
                });
            }
            Ok(0)
        }
    }
}

fn validate_tool_run(calls: &[ToolCall]) -> Result<(), DocumentError> {
    if calls.len() > DocumentLimits::MAX_TOOL_CALLS_PER_RUN {
        return Err(DocumentError::TooManyToolCalls {
            count: calls.len(),
            max: DocumentLimits::MAX_TOOL_CALLS_PER_RUN,
        });
    }
    for call in calls {
        check_text_len("tool_call.name", &call.name, DocumentLimits::MAX_TEXT_BYTES)?;
        check_text_len("tool_call.argument", &call.argument, DocumentLimits::MAX_TEXT_BYTES)?;
        if call.preview.len() > DocumentLimits::MAX_TOOL_PREVIEW_LINES {
            return Err(DocumentError::TooManyPreviewLines {
                count: call.preview.len(),
                max: DocumentLimits::MAX_TOOL_PREVIEW_LINES,
            });
        }
        for line in &call.preview {
            check_text_len("tool_call.preview", line, DocumentLimits::MAX_TEXT_BYTES)?;
        }
    }
    Ok(())
}

fn validate_question(question: &Question) -> Result<(), DocumentError> {
    check_text_len("question.title", &question.title, DocumentLimits::MAX_TEXT_BYTES)?;
    if let Some(prompt) = &question.prompt {
        check_text_len("question.prompt", prompt, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    if question.options.len() > DocumentLimits::MAX_QUESTION_OPTIONS {
        return Err(DocumentError::TooManyQuestionOptions {
            count: question.options.len(),
            max: DocumentLimits::MAX_QUESTION_OPTIONS,
        });
    }
    for option in &question.options {
        check_text_len("question.option.label", &option.label, DocumentLimits::MAX_TEXT_BYTES)?;
        if let Some(description) = &option.description {
            check_text_len(
                "question.option.description",
                description,
                DocumentLimits::MAX_TEXT_BYTES,
            )?;
        }
    }
    if question.tabs.len() > DocumentLimits::MAX_QUESTION_TABS {
        return Err(DocumentError::TooManyQuestionTabs {
            count: question.tabs.len(),
            max: DocumentLimits::MAX_QUESTION_TABS,
        });
    }
    for tab in &question.tabs {
        check_text_len("question.tab.title", &tab.title, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    if question.review.len() > DocumentLimits::MAX_QUESTION_REVIEW_ANSWERS {
        return Err(DocumentError::TooManyQuestionReviewAnswers {
            count: question.review.len(),
            max: DocumentLimits::MAX_QUESTION_REVIEW_ANSWERS,
        });
    }
    for item in &question.review {
        check_text_len(
            "question.review.question",
            &item.question,
            DocumentLimits::MAX_TEXT_BYTES,
        )?;
        check_text_len("question.review.answer", &item.answer, DocumentLimits::MAX_TEXT_BYTES)?;
    }
    Ok(())
}

fn validate_nodes(nodes: &[Node], depth: usize, block_embeds: &mut usize) -> Result<(), DocumentError> {
    if depth > DocumentLimits::MAX_NESTING_DEPTH {
        return Err(DocumentError::NestingTooDeep {
            depth,
            max: DocumentLimits::MAX_NESTING_DEPTH,
        });
    }
    if nodes.len() > DocumentLimits::MAX_NODES_PER_CONTAINER {
        return Err(DocumentError::TooManyNodes {
            count: nodes.len(),
            max: DocumentLimits::MAX_NODES_PER_CONTAINER,
        });
    }
    for node in nodes {
        validate_node(node, depth, block_embeds)?;
    }
    Ok(())
}

fn validate_node(node: &Node, depth: usize, block_embeds: &mut usize) -> Result<(), DocumentError> {
    match node {
        Node::Paragraph(inlines) => validate_inlines(inlines),
        Node::Heading { level, text } => {
            if !(DocumentLimits::MIN_HEADING_LEVEL..=DocumentLimits::MAX_HEADING_LEVEL).contains(level) {
                return Err(DocumentError::InvalidHeadingLevel { level: *level });
            }
            validate_inlines(text)
        }
        Node::List { items, .. } => validate_list_items(items, depth, block_embeds),
        Node::Quote(children) => validate_nodes(children, depth + 1, block_embeds),
        Node::Code { language, text, tokens } => validate_code(language.as_deref(), text, tokens),
        Node::Table { head, rows } => validate_table(head, rows),
        Node::Embed(embed) => {
            *block_embeds = block_embeds.saturating_add(1);
            if *block_embeds > DocumentLimits::MAX_EMBEDS_PER_BLOCK {
                return Err(DocumentError::TooManyEmbedsInBlock {
                    count: *block_embeds,
                    max: DocumentLimits::MAX_EMBEDS_PER_BLOCK,
                });
            }
            validate_embed(embed)
        }
    }
}

fn validate_list_items(items: &[ListItem], depth: usize, block_embeds: &mut usize) -> Result<(), DocumentError> {
    if items.len() > DocumentLimits::MAX_NODES_PER_CONTAINER {
        return Err(DocumentError::TooManyNodes {
            count: items.len(),
            max: DocumentLimits::MAX_NODES_PER_CONTAINER,
        });
    }
    for item in items {
        validate_nodes(&item.nodes, depth + 1, block_embeds)?;
    }
    Ok(())
}

fn validate_inlines(inlines: &[Inline]) -> Result<(), DocumentError> {
    if inlines.len() > DocumentLimits::MAX_INLINES_PER_SPAN {
        return Err(DocumentError::TooManyInlines {
            count: inlines.len(),
            max: DocumentLimits::MAX_INLINES_PER_SPAN,
        });
    }
    for inline in inlines {
        check_text_len("inline.text", &inline.text, DocumentLimits::MAX_TEXT_BYTES)?;
        if let Some(link) = &inline.link {
            check_text_len("inline.link", link, DocumentLimits::MAX_TEXT_BYTES)?;
            if !crate::links::is_allowed_link_target(link) {
                return Err(DocumentError::InvalidLinkTarget);
            }
        }
    }
    Ok(())
}

fn validate_code(language: Option<&str>, text: &str, tokens: &[CodeToken]) -> Result<(), DocumentError> {
    if let Some(language) = language {
        check_text_len("code.language", language, DocumentLimits::MAX_ASSET_REF_BYTES)?;
    }
    check_text_len("code.text", text, DocumentLimits::MAX_TEXT_BYTES)?;
    if tokens.len() > DocumentLimits::MAX_CODE_TOKENS {
        return Err(DocumentError::TooManyCodeTokens {
            count: tokens.len(),
            max: DocumentLimits::MAX_CODE_TOKENS,
        });
    }
    for token in tokens {
        let start = usize::try_from(token.range.start).unwrap_or(usize::MAX);
        let end = usize::try_from(token.range.end).unwrap_or(usize::MAX);
        if start > end || end > text.len() || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return Err(DocumentError::InvalidCodeTokenRange {
                start: token.range.start,
                end: token.range.end,
                text_len: text.len(),
            });
        }
    }
    Ok(())
}

fn validate_table(head: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>]) -> Result<(), DocumentError> {
    if head.len() > DocumentLimits::MAX_TABLE_COLUMNS {
        return Err(DocumentError::TooManyTableColumns {
            count: head.len(),
            max: DocumentLimits::MAX_TABLE_COLUMNS,
        });
    }
    for cell in head {
        validate_inlines(cell)?;
    }
    if rows.len() > DocumentLimits::MAX_TABLE_ROWS {
        return Err(DocumentError::TooManyTableRows {
            count: rows.len(),
            max: DocumentLimits::MAX_TABLE_ROWS,
        });
    }
    for row in rows {
        if row.len() > DocumentLimits::MAX_TABLE_COLUMNS {
            return Err(DocumentError::TooManyTableColumns {
                count: row.len(),
                max: DocumentLimits::MAX_TABLE_COLUMNS,
            });
        }
        for cell in row {
            validate_inlines(cell)?;
        }
    }
    Ok(())
}

fn validate_embed(embed: &Embed) -> Result<(), DocumentError> {
    if let EmbedKind::Other(kind) = &embed.kind {
        check_text_len("embed.kind", kind, DocumentLimits::MAX_ASSET_REF_BYTES)?;
    }
    check_text_len("embed.asset", embed.asset.as_str(), DocumentLimits::MAX_ASSET_REF_BYTES)?;
    check_text_len("embed.fallback", &embed.fallback, DocumentLimits::MAX_TEXT_BYTES)
}

fn check_text_len(field: &'static str, value: &str, max: usize) -> Result<(), DocumentError> {
    if value.len() > max {
        return Err(DocumentError::TextTooLong {
            field,
            len: value.len(),
            max,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AssetRef, InlineStyle, TokenClass};

    fn text_block(id: u64, text: &str) -> Block {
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
    fn builder_accepts_valid_document() {
        let mut builder = ConversationDocumentBuilder::new(3)
            .has_conversation_form(true)
            .status(StatusLine {
                text: "Thinking".to_owned(),
            })
            .expect("status fits limit");
        builder.push_block(text_block(10, "hello")).expect("block fits limits");
        let doc = builder.build();

        assert!(doc.has_conversation_form);
        assert_eq!(doc.revision, 3);
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.validate(), Ok(()));
    }

    #[test]
    fn pending_previews_do_not_create_messages_actions_or_file_access() {
        let items = vec!["/tmp/example.png".to_owned(), "/tmp/example.png".to_owned()];
        let doc = ConversationDocumentBuilder::new(1)
            .has_conversation_form(true)
            .queued_previews(items.clone())
            .expect("valid previews")
            .build();
        assert_eq!(doc.queued_previews, items);
        assert!(doc.blocks.is_empty() && doc.status.is_none() && doc.permission_prompt.is_none());
        assert!(!doc.has_embeds() && doc.agent_sent_files.is_empty());
        assert_eq!(doc.validate(), Ok(()));
    }

    #[test]
    fn pending_previews_share_display_and_wire_limits() {
        let max = DocumentLimits::MAX_QUEUED_PREVIEWS;
        let line = "ø".repeat(DocumentLimits::MAX_STATUS_BYTES / 2);
        let mut lines = vec![line.clone(); max];
        assert_eq!(validate_queued_previews(&lines), Ok(()));
        lines.push(line.clone());
        assert_eq!(
            validate_queued_previews(&lines),
            Err(DocumentError::TooManyQueuedPreviews)
        );
        for text in [
            "",
            "  ",
            "\nline",
            "\t",
            "a\u{2028}b",
            "\u{2029}",
            "a\u{202e}",
            "a\0",
            &format!("{line}x"),
        ] {
            let bad = vec![text.to_owned()];
            assert!(
                ConversationDocumentBuilder::new(1)
                    .queued_previews(bad.clone())
                    .is_err()
            );
            let doc = ConversationDocument {
                queued_previews: bad,
                ..ConversationDocument::default()
            };
            assert!(doc.validate().is_err());
        }
    }

    #[test]
    fn builder_rejects_too_many_blocks() {
        let mut builder = ConversationDocumentBuilder::new(1);
        for line in 0..DocumentLimits::MAX_BLOCKS {
            let line_u64 = u64::try_from(line).expect("usize fits u64");
            builder.push_block(text_block(line_u64, "ok")).expect("within limit");
        }
        let err = builder
            .push_block(text_block(99_999, "overflow"))
            .expect_err("must reject block above limit");
        assert_eq!(
            err,
            DocumentError::TooManyBlocks {
                count: DocumentLimits::MAX_BLOCKS + 1,
                max: DocumentLimits::MAX_BLOCKS,
            }
        );
    }

    #[test]
    fn builder_rejects_duplicate_block_id() {
        let mut builder = ConversationDocumentBuilder::new(1);
        builder.push_block(text_block(42, "first")).expect("first");
        let err = builder
            .push_block(text_block(42, "second"))
            .expect_err("duplicate id must fail");
        assert_eq!(err, DocumentError::DuplicateBlockId { id: BlockId(42) });
    }

    #[test]
    fn builder_rejects_oversized_text_and_status() {
        let big = "a".repeat(DocumentLimits::MAX_TEXT_BYTES + 1);
        let mut builder = ConversationDocumentBuilder::new(1);
        let err = builder
            .push_block(text_block(1, &big))
            .expect_err("oversized inline must fail");
        assert_eq!(
            err,
            DocumentError::TextTooLong {
                field: "inline.text",
                len: DocumentLimits::MAX_TEXT_BYTES + 1,
                max: DocumentLimits::MAX_TEXT_BYTES,
            }
        );

        let long_status = "s".repeat(DocumentLimits::MAX_STATUS_BYTES + 1);
        let status_err = ConversationDocumentBuilder::new(1)
            .status(StatusLine { text: long_status })
            .expect_err("oversized status must fail");
        assert_eq!(
            status_err,
            DocumentError::TextTooLong {
                field: "status.text",
                len: DocumentLimits::MAX_STATUS_BYTES + 1,
                max: DocumentLimits::MAX_STATUS_BYTES,
            }
        );
    }

    #[test]
    fn builder_rejects_excessive_nesting_and_invalid_code_token_range() {
        let mut node = Node::Paragraph(vec![]);
        for _ in 0..=DocumentLimits::MAX_NESTING_DEPTH {
            node = Node::Quote(vec![node]);
        }
        let mut builder = ConversationDocumentBuilder::new(1);
        let nest_err = builder
            .push_block(Block {
                id: BlockId(1),
                body: BlockBody::Agent(vec![node]),
            })
            .expect_err("deep quote must fail");
        assert_eq!(
            nest_err,
            DocumentError::NestingTooDeep {
                depth: DocumentLimits::MAX_NESTING_DEPTH + 1,
                max: DocumentLimits::MAX_NESTING_DEPTH,
            }
        );

        let code_err = builder
            .push_block(Block {
                id: BlockId(2),
                body: BlockBody::Agent(vec![Node::Code {
                    language: Some("rust".to_owned()),
                    text: "let x = 1;".to_owned(),
                    tokens: vec![CodeToken {
                        range: 0..99,
                        class: TokenClass::Keyword,
                    }],
                }]),
            })
            .expect_err("out of bounds code token must fail");
        assert_eq!(
            code_err,
            DocumentError::InvalidCodeTokenRange {
                start: 0,
                end: 99,
                text_len: 10,
            }
        );
    }

    #[test]
    fn builder_rejects_code_token_inside_a_character() {
        for range in [0..1, 1..2] {
            let mut builder = ConversationDocumentBuilder::new(1);
            let err = builder
                .push_block(Block {
                    id: BlockId(1),
                    body: BlockBody::Agent(vec![Node::Code {
                        language: None,
                        text: "\u{e9}".to_owned(),
                        tokens: vec![CodeToken {
                            range: range.clone(),
                            class: TokenClass::String,
                        }],
                    }]),
                })
                .expect_err("a token range inside a character must fail");
            assert_eq!(
                err,
                DocumentError::InvalidCodeTokenRange {
                    start: range.start,
                    end: range.end,
                    text_len: 2,
                }
            );
        }
    }

    #[test]
    fn builder_validates_heading_level_and_unknown_embed() {
        let mut builder = ConversationDocumentBuilder::new(1);
        let heading_err = builder
            .push_block(Block {
                id: BlockId(1),
                body: BlockBody::Agent(vec![Node::Heading { level: 7, text: vec![] }]),
            })
            .expect_err("level 7 heading must fail");
        assert_eq!(heading_err, DocumentError::InvalidHeadingLevel { level: 7 });

        builder
            .push_block(Block {
                id: BlockId(2),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Other("chart".to_owned()),
                    asset: AssetRef::new("asset-42"),
                    width: 640,
                    height: 360,
                    fallback: "Chart preview unavailable".to_owned(),
                })]),
            })
            .expect("unknown embed kind with fallback is valid");
    }

    #[test]
    fn inline_style_bitflags_combine_and_query() {
        let mut style = InlineStyle::BOLD | InlineStyle::CODE;
        assert!(style.is_bold());
        assert!(style.is_code());
        assert!(!style.is_italic());
        assert!(!style.is_strikethrough());

        style |= InlineStyle::ITALIC;
        assert!(style.is_italic());
        assert_eq!(
            InlineStyle::from_bits_truncate(0xFF),
            InlineStyle::BOLD | InlineStyle::ITALIC | InlineStyle::CODE | InlineStyle::STRIKETHROUGH
        );
    }

    #[test]
    fn validate_rejects_disallowed_link_targets_and_accepts_clean_https() {
        let valid_doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId(1),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                    text: "docs".to_owned(),
                    style: InlineStyle::NONE,
                    link: Some("HTTPS://example.com/guide".to_owned()),
                }])]),
            }],
            revision: 1,
            ..ConversationDocument::default()
        };
        assert_eq!(valid_doc.validate(), Ok(()));

        let bad_links = [
            "http://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://",
            "https:///empty-host",
            "https://example.com/a b",
            "https://example.com/\u{0085}x",
            "https://example.com/\u{202E}x",
            "https://example.com/\u{200B}x",
            "https://example.com/\u{FEFF}x",
        ];
        for bad in bad_links {
            let doc = ConversationDocument {
                has_conversation_form: true,
                blocks: vec![Block {
                    id: BlockId(2),
                    body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                        text: "bad".to_owned(),
                        style: InlineStyle::NONE,
                        link: Some(bad.to_owned()),
                    }])]),
                }],
                revision: 1,
                ..ConversationDocument::default()
            };
            assert_eq!(
                doc.validate(),
                Err(DocumentError::InvalidLinkTarget),
                "bad link {bad:?} must fail validate"
            );
            let mut builder = ConversationDocumentBuilder::new(1);
            let builder_err = builder
                .push_block(doc.blocks[0].clone())
                .expect_err("bad link must fail builder");
            assert_eq!(
                builder_err,
                DocumentError::InvalidLinkTarget,
                "bad link {bad:?} must fail builder"
            );
        }
    }

    #[test]
    fn builder_and_validate_enforce_embed_per_block_limit() {
        let make_embed = |idx: usize| {
            Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new(format!("out/img-{idx}.png")),
                width: 100,
                height: 80,
                fallback: format!("img-{idx}.png"),
            })
        };

        let ok_nodes: Vec<Node> = (0..DocumentLimits::MAX_EMBEDS_PER_BLOCK).map(make_embed).collect();
        let mut builder = ConversationDocumentBuilder::new(1);
        builder
            .push_block(Block {
                id: BlockId::new(1),
                body: BlockBody::Agent(ok_nodes),
            })
            .expect("block at embed limit fits");

        let too_many_nodes: Vec<Node> = (0..=DocumentLimits::MAX_EMBEDS_PER_BLOCK).map(make_embed).collect();
        let overflow_block = Block {
            id: BlockId::new(2),
            body: BlockBody::Agent(too_many_nodes),
        };
        let err = builder
            .push_block(overflow_block.clone())
            .expect_err("must reject block over embed limit");
        assert_eq!(
            err,
            DocumentError::TooManyEmbedsInBlock {
                count: DocumentLimits::MAX_EMBEDS_PER_BLOCK + 1,
                max: DocumentLimits::MAX_EMBEDS_PER_BLOCK,
            }
        );

        let invalid_doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![overflow_block],
            status: None,
            revision: 1,
            ..ConversationDocument::default()
        };
        assert_eq!(
            invalid_doc.validate(),
            Err(DocumentError::TooManyEmbedsInBlock {
                count: DocumentLimits::MAX_EMBEDS_PER_BLOCK + 1,
                max: DocumentLimits::MAX_EMBEDS_PER_BLOCK,
            })
        );
    }

    #[test]
    fn builder_and_validate_enforce_embed_per_document_limit() {
        let mut builder = ConversationDocumentBuilder::new(1);
        let mut blocks = Vec::new();
        for i in 0..DocumentLimits::MAX_EMBEDS_PER_DOCUMENT {
            let block = Block {
                id: BlockId::new(u64::try_from(i).expect("usize fits u64")),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new(format!("out/doc-{i}.png")),
                    width: 64,
                    height: 64,
                    fallback: format!("doc-{i}.png"),
                })]),
            };
            builder.push_block(block.clone()).expect("within document embed limit");
            blocks.push(block);
        }

        let extra_block = Block {
            id: BlockId::new(99_999),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("out/overflow.png"),
                width: 64,
                height: 64,
                fallback: "overflow.png".to_owned(),
            })]),
        };
        let err = builder
            .push_block(extra_block.clone())
            .expect_err("must reject document over embed limit");
        assert_eq!(
            err,
            DocumentError::TooManyEmbedsInDocument {
                count: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT + 1,
                max: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            }
        );

        blocks.push(extra_block);
        let invalid_doc = ConversationDocument {
            has_conversation_form: true,
            blocks,
            status: None,
            revision: 1,
            ..ConversationDocument::default()
        };
        assert_eq!(
            invalid_doc.validate(),
            Err(DocumentError::TooManyEmbedsInDocument {
                count: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT + 1,
                max: DocumentLimits::MAX_EMBEDS_PER_DOCUMENT,
            })
        );
    }
}
