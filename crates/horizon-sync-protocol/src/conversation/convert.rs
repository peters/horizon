use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockDelta, BlockId, CodeToken, ConversationDocument, Embed, EmbedKind, Inline,
    InlineStyle, ListItem, Node, Question, QuestionOption, QuestionReviewAnswer, QuestionTab, StatusLine, TokenClass,
    ToolCall,
};
use prost::Message as _;

use super::{
    MAX_CONVERSATION_FULL_CHUNKS, MAX_CONVERSATION_MESSAGE_BYTES, sanitize_conversation_delta,
    sanitize_conversation_full,
};
use crate::{
    ConversationBlock, ConversationBlockKind, ConversationCodeToken, ConversationDelta, ConversationEmbed,
    ConversationFull, ConversationInline, ConversationListItem, ConversationNode, ConversationNodeKind,
    ConversationQuestion, ConversationQuestionOption, ConversationQuestionReviewAnswer, ConversationQuestionTab,
    ConversationStatusLine, ConversationTableCell, ConversationTableRow, ConversationTokenClass, ConversationToolCall,
    ProtocolValidationError,
};

use ProtocolValidationError as VErr;

/// Convert a [`StatusLine`] into its wire form.
#[must_use]
pub fn conversation_status_from_model(status: Option<&StatusLine>) -> Option<ConversationStatusLine> {
    status.map(|s| ConversationStatusLine { text: s.text.clone() })
}

/// Convert a wire [`ConversationStatusLine`] into a [`StatusLine`].
///
/// # Errors
/// Returns [`ProtocolValidationError::FieldTooLong`] if the status exceeds [`horizon_conversation::DocumentLimits::MAX_STATUS_BYTES`].
pub fn conversation_status_to_model(
    status: Option<&ConversationStatusLine>,
) -> Result<Option<StatusLine>, ProtocolValidationError> {
    let Some(s) = status else {
        return Ok(None);
    };
    if s.text.len() > horizon_conversation::DocumentLimits::MAX_STATUS_BYTES {
        return Err(VErr::FieldTooLong(
            "conversation.status",
            horizon_conversation::DocumentLimits::MAX_STATUS_BYTES,
        ));
    }
    Ok(Some(StatusLine { text: s.text.clone() }))
}

/// Convert a model [`Block`] into its protobuf wire representation.
#[must_use]
pub fn conversation_block_from_model(block: &Block) -> ConversationBlock {
    match &block.body {
        BlockBody::Person(nodes) => ConversationBlock {
            id: block.id.line(),
            kind: ConversationBlockKind::Person as i32,
            nodes: nodes.iter().map(node_from_model).collect(),
            tool_calls: Vec::new(),
            question: None,
        },
        BlockBody::Agent(nodes) => ConversationBlock {
            id: block.id.line(),
            kind: ConversationBlockKind::Agent as i32,
            nodes: nodes.iter().map(node_from_model).collect(),
            tool_calls: Vec::new(),
            question: None,
        },
        BlockBody::ToolRun(calls) => ConversationBlock {
            id: block.id.line(),
            kind: ConversationBlockKind::ToolRun as i32,
            nodes: Vec::new(),
            tool_calls: calls
                .iter()
                .map(|c| ConversationToolCall {
                    name: c.name.clone(),
                    argument: c.argument.clone(),
                    preview: c.preview.clone(),
                })
                .collect(),
            question: None,
        },
        BlockBody::Question(q) => ConversationBlock {
            id: block.id.line(),
            kind: ConversationBlockKind::Question as i32,
            nodes: Vec::new(),
            tool_calls: Vec::new(),
            question: Some(question_from_model(q)),
        },
    }
}

/// Convert a validated protobuf [`ConversationBlock`] into a model [`Block`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if any enum discriminant or required submessage is invalid.
pub fn conversation_block_to_model(pb: &ConversationBlock) -> Result<Block, ProtocolValidationError> {
    let kind = ConversationBlockKind::try_from(pb.kind).unwrap_or(ConversationBlockKind::Unspecified);
    let body = match kind {
        ConversationBlockKind::Person => {
            BlockBody::Person(pb.nodes.iter().map(node_to_model).collect::<Result<Vec<_>, _>>()?)
        }
        ConversationBlockKind::Agent => {
            BlockBody::Agent(pb.nodes.iter().map(node_to_model).collect::<Result<Vec<_>, _>>()?)
        }
        ConversationBlockKind::ToolRun => BlockBody::ToolRun(
            pb.tool_calls
                .iter()
                .map(|c| ToolCall {
                    name: c.name.clone(),
                    argument: c.argument.clone(),
                    preview: c.preview.clone(),
                })
                .collect(),
        ),
        ConversationBlockKind::Question => {
            let q = pb
                .question
                .as_ref()
                .ok_or(VErr::InvalidPayload("conversation_block.question"))?;
            BlockBody::Question(question_to_model(q))
        }
        ConversationBlockKind::Unspecified => return Err(VErr::InvalidPayload("conversation_block.kind")),
    };
    Ok(Block {
        id: BlockId::new(pb.id),
        body,
    })
}

/// Encode a validated [`ConversationDocument`] into one or more ordered [`ConversationFull`]
/// chunks, each bounded by [`MAX_CONVERSATION_MESSAGE_BYTES`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if identifiers are invalid, the document has `revision == 0`,
/// a single block exceeds [`MAX_CONVERSATION_MESSAGE_BYTES`], or more than
/// [`MAX_CONVERSATION_FULL_CHUNKS`] chunks are required.
pub fn conversation_full_chunks_from_document(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    doc: &ConversationDocument,
) -> Result<Vec<ConversationFull>, ProtocolValidationError> {
    let pb_blocks: Vec<ConversationBlock> = doc.blocks.iter().map(conversation_block_from_model).collect();
    let status = conversation_status_from_model(doc.status.as_ref());

    let mut chunk_blocks: Vec<Vec<ConversationBlock>> = Vec::new();
    let mut current: Vec<ConversationBlock> = Vec::new();

    for block in pb_blocks {
        let mut candidate = ConversationFull {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            subscriber_id,
            revision: doc.revision,
            chunk_index: u32::try_from(chunk_blocks.len()).unwrap_or(u32::MAX),
            chunk_count: MAX_CONVERSATION_FULL_CHUNKS,
            has_conversation_form: doc.has_conversation_form,
            blocks: current.clone(),
            status: status.clone(),
        };
        candidate.blocks.push(block.clone());
        if candidate.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES {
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
        }
        let solo = ConversationFull {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            subscriber_id,
            revision: doc.revision,
            chunk_index: u32::try_from(chunk_blocks.len()).unwrap_or(u32::MAX),
            chunk_count: MAX_CONVERSATION_FULL_CHUNKS,
            has_conversation_form: doc.has_conversation_form,
            blocks: vec![block.clone()],
            status: status.clone(),
        };
        if solo.encoded_len() > MAX_CONVERSATION_MESSAGE_BYTES {
            return Err(VErr::FieldTooLong("conversation_full", MAX_CONVERSATION_MESSAGE_BYTES));
        }
        current.push(block);
    }

    if !current.is_empty() || chunk_blocks.is_empty() {
        chunk_blocks.push(current);
    }
    let total = u32::try_from(chunk_blocks.len()).unwrap_or(u32::MAX);
    if total > MAX_CONVERSATION_FULL_CHUNKS {
        return Err(VErr::CountExceeded(
            "conversation_full.chunks",
            chunk_blocks.len(),
            MAX_CONVERSATION_FULL_CHUNKS as usize,
        ));
    }

    let mut out = Vec::with_capacity(chunk_blocks.len());
    for (idx, blocks) in chunk_blocks.into_iter().enumerate() {
        let chunk_index = u32::try_from(idx).unwrap_or(u32::MAX);
        let is_last = chunk_index + 1 == total;
        let msg = ConversationFull {
            node_id: node_id.to_owned(),
            panel_id: panel_id.to_owned(),
            subscriber_id,
            revision: doc.revision,
            chunk_index,
            chunk_count: total,
            has_conversation_form: doc.has_conversation_form,
            blocks,
            status: if is_last { status.clone() } else { None },
        };
        out.push(sanitize_conversation_full(msg)?);
    }
    Ok(out)
}

/// Build a [`ConversationDelta`] from a [`BlockDelta`] and target document.
///
/// Returns `Ok(None)` when the encoded delta exceeds [`MAX_CONVERSATION_MESSAGE_BYTES`],
/// signaling the caller to fall back to [`conversation_full_chunks_from_document`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] when identifiers, revisions, or block contents are invalid.
pub fn conversation_delta_from_diff(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    base_revision: u64,
    new_doc: &ConversationDocument,
    delta: &BlockDelta,
) -> Result<Option<ConversationDelta>, ProtocolValidationError> {
    let msg = ConversationDelta {
        node_id: node_id.to_owned(),
        panel_id: panel_id.to_owned(),
        subscriber_id,
        base_revision,
        revision: new_doc.revision,
        removed_block_ids: delta.remove.iter().map(|id| id.line()).collect(),
        upsert_blocks: delta.upsert.iter().map(conversation_block_from_model).collect(),
        status: conversation_status_from_model(new_doc.status.as_ref()),
    };
    if msg.encoded_len() > MAX_CONVERSATION_MESSAGE_BYTES {
        return Ok(None);
    }
    sanitize_conversation_delta(msg).map(Some)
}

fn node_from_model(node: &Node) -> ConversationNode {
    match node {
        Node::Paragraph(inlines) => ConversationNode {
            kind: ConversationNodeKind::Paragraph as i32,
            inlines: inlines.iter().map(inline_from_model).collect(),
            ..Default::default()
        },
        Node::Heading { level, text } => ConversationNode {
            kind: ConversationNodeKind::Heading as i32,
            inlines: text.iter().map(inline_from_model).collect(),
            heading_level: u32::from(*level),
            ..Default::default()
        },
        Node::List { ordered, start, items } => ConversationNode {
            kind: ConversationNodeKind::List as i32,
            list_ordered: *ordered,
            list_start: *start,
            list_items: items
                .iter()
                .map(|item| ConversationListItem {
                    task: item.task,
                    nodes: item.nodes.iter().map(node_from_model).collect(),
                })
                .collect(),
            ..Default::default()
        },
        Node::Quote(children) => ConversationNode {
            kind: ConversationNodeKind::Quote as i32,
            quote_children: children.iter().map(node_from_model).collect(),
            ..Default::default()
        },
        Node::Code { language, text, tokens } => ConversationNode {
            kind: ConversationNodeKind::Code as i32,
            code_language: language.clone(),
            code_text: text.clone(),
            code_tokens: tokens
                .iter()
                .map(|t| ConversationCodeToken {
                    start: t.range.start,
                    end: t.range.end,
                    token_class: token_class_from_model(t.class) as i32,
                })
                .collect(),
            ..Default::default()
        },
        Node::Table { head, rows } => ConversationNode {
            kind: ConversationNodeKind::Table as i32,
            table_head: head
                .iter()
                .map(|cell| ConversationTableCell {
                    inlines: cell.iter().map(inline_from_model).collect(),
                })
                .collect(),
            table_rows: rows
                .iter()
                .map(|row| ConversationTableRow {
                    cells: row
                        .iter()
                        .map(|cell| ConversationTableCell {
                            inlines: cell.iter().map(inline_from_model).collect(),
                        })
                        .collect(),
                })
                .collect(),
            ..Default::default()
        },
        Node::Embed(embed) => ConversationNode {
            kind: ConversationNodeKind::Embed as i32,
            embed: Some(embed_from_model(embed)),
            ..Default::default()
        },
    }
}

fn node_to_model(pb: &ConversationNode) -> Result<Node, ProtocolValidationError> {
    let kind = ConversationNodeKind::try_from(pb.kind).unwrap_or(ConversationNodeKind::Unspecified);
    match kind {
        ConversationNodeKind::Paragraph => Ok(Node::Paragraph(pb.inlines.iter().map(inline_to_model).collect())),
        ConversationNodeKind::Heading => {
            let level =
                u8::try_from(pb.heading_level).map_err(|_| VErr::InvalidPayload("conversation_node.heading_level"))?;
            Ok(Node::Heading {
                level,
                text: pb.inlines.iter().map(inline_to_model).collect(),
            })
        }
        ConversationNodeKind::List => Ok(Node::List {
            ordered: pb.list_ordered,
            start: pb.list_start,
            items: pb
                .list_items
                .iter()
                .map(|item| {
                    Ok(ListItem {
                        task: item.task,
                        nodes: item.nodes.iter().map(node_to_model).collect::<Result<Vec<_>, _>>()?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        }),
        ConversationNodeKind::Quote => Ok(Node::Quote(
            pb.quote_children
                .iter()
                .map(node_to_model)
                .collect::<Result<Vec<_>, _>>()?,
        )),
        ConversationNodeKind::Code => Ok(Node::Code {
            language: pb.code_language.clone(),
            text: pb.code_text.clone(),
            tokens: pb
                .code_tokens
                .iter()
                .map(|t| {
                    Ok(CodeToken {
                        range: t.start..t.end,
                        class: token_class_to_model(t.token_class)?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        }),
        ConversationNodeKind::Table => Ok(Node::Table {
            head: pb
                .table_head
                .iter()
                .map(|c| c.inlines.iter().map(inline_to_model).collect())
                .collect(),
            rows: pb
                .table_rows
                .iter()
                .map(|r| {
                    r.cells
                        .iter()
                        .map(|c| c.inlines.iter().map(inline_to_model).collect())
                        .collect()
                })
                .collect(),
        }),
        ConversationNodeKind::Embed => {
            let embed = pb
                .embed
                .as_ref()
                .ok_or(VErr::InvalidPayload("conversation_node.embed"))?;
            Ok(Node::Embed(embed_to_model(embed)))
        }
        ConversationNodeKind::Unspecified => Err(VErr::InvalidPayload("conversation_node.kind")),
    }
}

fn inline_from_model(inline: &Inline) -> ConversationInline {
    ConversationInline {
        text: inline.text.clone(),
        style_bits: u32::from(inline.style.bits()),
        link: inline.link.clone(),
    }
}

fn inline_to_model(pb: &ConversationInline) -> Inline {
    let raw_bits = u8::try_from(pb.style_bits & 0xFF).unwrap_or(0);
    Inline {
        text: pb.text.clone(),
        style: InlineStyle::from_bits_truncate(raw_bits),
        link: pb.link.clone(),
    }
}

fn token_class_from_model(cls: TokenClass) -> ConversationTokenClass {
    match cls {
        TokenClass::Keyword => ConversationTokenClass::Keyword,
        TokenClass::String => ConversationTokenClass::String,
        TokenClass::Number => ConversationTokenClass::Number,
        TokenClass::Type => ConversationTokenClass::Type,
        TokenClass::Function => ConversationTokenClass::Function,
        TokenClass::Comment => ConversationTokenClass::Comment,
        TokenClass::Punctuation => ConversationTokenClass::Punctuation,
        TokenClass::Added => ConversationTokenClass::Added,
        TokenClass::Removed => ConversationTokenClass::Removed,
        TokenClass::Hunk => ConversationTokenClass::Hunk,
    }
}

fn token_class_to_model(raw: i32) -> Result<TokenClass, ProtocolValidationError> {
    match ConversationTokenClass::try_from(raw).unwrap_or(ConversationTokenClass::Unspecified) {
        ConversationTokenClass::Keyword => Ok(TokenClass::Keyword),
        ConversationTokenClass::String => Ok(TokenClass::String),
        ConversationTokenClass::Number => Ok(TokenClass::Number),
        ConversationTokenClass::Type => Ok(TokenClass::Type),
        ConversationTokenClass::Function => Ok(TokenClass::Function),
        ConversationTokenClass::Comment => Ok(TokenClass::Comment),
        ConversationTokenClass::Punctuation => Ok(TokenClass::Punctuation),
        ConversationTokenClass::Added => Ok(TokenClass::Added),
        ConversationTokenClass::Removed => Ok(TokenClass::Removed),
        ConversationTokenClass::Hunk => Ok(TokenClass::Hunk),
        ConversationTokenClass::Unspecified => Err(VErr::InvalidPayload("code.token_class")),
    }
}

fn embed_from_model(embed: &Embed) -> ConversationEmbed {
    let (is_image, other_kind) = match &embed.kind {
        EmbedKind::Image => (true, String::new()),
        EmbedKind::Other(k) => (false, k.clone()),
    };
    ConversationEmbed {
        is_image,
        other_kind,
        asset: embed.asset.as_str().to_owned(),
        width: embed.width,
        height: embed.height,
        fallback: embed.fallback.clone(),
    }
}

fn embed_to_model(pb: &ConversationEmbed) -> Embed {
    let kind = if pb.is_image {
        EmbedKind::Image
    } else {
        EmbedKind::Other(pb.other_kind.clone())
    };
    Embed {
        kind,
        asset: AssetRef::new(pb.asset.clone()),
        width: pb.width,
        height: pb.height,
        fallback: pb.fallback.clone(),
    }
}

fn question_from_model(q: &Question) -> ConversationQuestion {
    ConversationQuestion {
        title: q.title.clone(),
        prompt: q.prompt.clone(),
        options: q
            .options
            .iter()
            .map(|o| ConversationQuestionOption {
                label: o.label.clone(),
                description: o.description.clone(),
                selected: o.selected,
            })
            .collect(),
        multi_select: q.multi_select,
        tabs: q
            .tabs
            .iter()
            .map(|t| ConversationQuestionTab {
                title: t.title.clone(),
                answered: t.answered,
            })
            .collect(),
        review: q
            .review
            .iter()
            .map(|r| ConversationQuestionReviewAnswer {
                question: r.question.clone(),
                answer: r.answer.clone(),
            })
            .collect(),
        allow_free_text: q.allow_free_text,
    }
}

fn question_to_model(pb: &ConversationQuestion) -> Question {
    Question {
        title: pb.title.clone(),
        prompt: pb.prompt.clone(),
        options: pb
            .options
            .iter()
            .map(|o| QuestionOption {
                label: o.label.clone(),
                description: o.description.clone(),
                selected: o.selected,
            })
            .collect(),
        multi_select: pb.multi_select,
        tabs: pb
            .tabs
            .iter()
            .map(|t| QuestionTab {
                title: t.title.clone(),
                answered: t.answered,
            })
            .collect(),
        review: pb
            .review
            .iter()
            .map(|r| QuestionReviewAnswer {
                question: r.question.clone(),
                answer: r.answer.clone(),
            })
            .collect(),
        allow_free_text: pb.allow_free_text,
    }
}
