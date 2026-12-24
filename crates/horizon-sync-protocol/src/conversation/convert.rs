use horizon_conversation::document::{agent_report_from_tool_calls, agent_report_tool_call};
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, CodeToken, DocumentLimits, Embed, EmbedKind, Inline, InlineStyle, ListItem,
    Node, Question, QuestionFocus, QuestionOption, QuestionReviewAnswer, QuestionTab, StatusLine, TokenClass, ToolCall,
    questions_waiting_label,
};

use super::validate::{divider_label, waiting_questions};
use crate::{
    ConversationBlock, ConversationBlockKind, ConversationCodeToken, ConversationEmbed, ConversationInline,
    ConversationListItem, ConversationNode, ConversationNodeKind, ConversationQuestion, ConversationQuestionFocus,
    ConversationQuestionOption, ConversationQuestionReviewAnswer, ConversationQuestionTab, ConversationStatusLine,
    ConversationTableCell, ConversationTableRow, ConversationTokenClass, ConversationToolCall, ProtocolValidationError,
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
/// Returns [`ProtocolValidationError::FieldTooLong`] if the status exceeds [`DocumentLimits::MAX_STATUS_BYTES`].
pub fn conversation_status_to_model(
    status: Option<&ConversationStatusLine>,
) -> Result<Option<StatusLine>, ProtocolValidationError> {
    let Some(s) = status else {
        return Ok(None);
    };
    if s.text.len() > DocumentLimits::MAX_STATUS_BYTES {
        return Err(VErr::FieldTooLong(
            "conversation.status",
            DocumentLimits::MAX_STATUS_BYTES,
        ));
    }
    Ok(Some(StatusLine { text: s.text.clone() }))
}

/// Convert an owned wire [`ConversationStatusLine`] into a [`StatusLine`] without cloning its text.
///
/// # Errors
/// Returns [`ProtocolValidationError::FieldTooLong`] if the status exceeds [`DocumentLimits::MAX_STATUS_BYTES`].
pub fn conversation_status_into_model(
    status: Option<ConversationStatusLine>,
) -> Result<Option<StatusLine>, ProtocolValidationError> {
    let Some(s) = status else {
        return Ok(None);
    };
    if s.text.len() > DocumentLimits::MAX_STATUS_BYTES {
        return Err(VErr::FieldTooLong(
            "conversation.status",
            DocumentLimits::MAX_STATUS_BYTES,
        ));
    }
    Ok(Some(StatusLine { text: s.text }))
}

/// Convert a model [`Block`] into its protobuf wire representation.
#[must_use]
pub fn conversation_block_from_model(block: &Block) -> ConversationBlock {
    if let Some(report) = agent_report_tool_call(&block.body) {
        return tool_run_block(block.id, &[report]);
    }
    match &block.body {
        BlockBody::Person(nodes) => ConversationBlock {
            id: block.id.line(),
            kind: ConversationBlockKind::Person as i32,
            nodes: nodes.iter().map(node_from_model).collect(),
            tool_calls: Vec::new(),
            question: None,
            divider: false,
            waiting_questions: 0,
            run: 0,
        },
        BlockBody::Agent(nodes) => ConversationBlock {
            id: block.id.line(),
            kind: ConversationBlockKind::Agent as i32,
            nodes: nodes.iter().map(node_from_model).collect(),
            tool_calls: Vec::new(),
            question: None,
            divider: false,
            waiting_questions: 0,
            run: 0,
        },
        BlockBody::ToolRun(calls) => tool_run_block(block.id, calls),
        BlockBody::Question(q) => ConversationBlock {
            id: block.id.line(),
            kind: ConversationBlockKind::Question as i32,
            nodes: Vec::new(),
            tool_calls: Vec::new(),
            question: Some(question_from_model(q)),
            divider: false,
            waiting_questions: 0,
            run: 0,
        },
        BlockBody::Divider(label) => divider_block(block.id, label.clone(), 0),
        BlockBody::QuestionsWaiting(count) => {
            divider_block(block.id, questions_waiting_label(*count), u32::from(*count))
        }
    }
}

fn tool_run_block(id: BlockId, calls: &[ToolCall]) -> ConversationBlock {
    ConversationBlock {
        id: id.line(),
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
        divider: false,
        waiting_questions: 0,
        run: 0,
    }
}

/// The report of a finished agent is an event for a client and agent text in a document.
fn tool_run_body(calls: Vec<ToolCall>) -> BlockBody {
    agent_report_from_tool_calls(&calls).unwrap_or(BlockBody::ToolRun(calls))
}

/// A peer that does not know `waiting_questions` shows the label as a divider.
fn divider_block(id: BlockId, label: String, waiting_questions: u32) -> ConversationBlock {
    ConversationBlock {
        id: id.line(),
        kind: ConversationBlockKind::Agent as i32,
        nodes: vec![ConversationNode {
            kind: ConversationNodeKind::Paragraph as i32,
            inlines: vec![ConversationInline {
                text: label,
                style_bits: u32::from(InlineStyle::ITALIC.bits()),
                link: None,
            }],
            ..Default::default()
        }],
        tool_calls: Vec::new(),
        question: None,
        divider: true,
        waiting_questions,
        run: 0,
    }
}

/// Convert a validated protobuf [`ConversationBlock`] into a model [`Block`].
///
/// # Errors
/// Returns [`ProtocolValidationError`] if any enum discriminant, nesting depth, divider, or required submessage is invalid.
pub fn conversation_block_to_model(pb: &ConversationBlock) -> Result<Block, ProtocolValidationError> {
    let kind = ConversationBlockKind::try_from(pb.kind).unwrap_or(ConversationBlockKind::Unspecified);
    let waiting = waiting_questions(pb)?;
    let body = match kind {
        _ if pb.divider => {
            let label = divider_label(pb)?;
            match waiting {
                Some(count) => BlockBody::QuestionsWaiting(count),
                None => BlockBody::Divider(label.to_owned()),
            }
        }
        ConversationBlockKind::Person => BlockBody::Person(
            pb.nodes
                .iter()
                .map(|node| node_to_model(node, 0))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        ConversationBlockKind::Agent => BlockBody::Agent(
            pb.nodes
                .iter()
                .map(|node| node_to_model(node, 0))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        ConversationBlockKind::ToolRun => tool_run_body(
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

/// Convert an owned validated protobuf [`ConversationBlock`] into a model [`Block`] without cloning strings.
///
/// # Errors
/// Returns [`ProtocolValidationError`] if any enum discriminant, nesting depth, divider, or required submessage is invalid.
pub fn conversation_block_into_model(mut pb: ConversationBlock) -> Result<Block, ProtocolValidationError> {
    let kind = ConversationBlockKind::try_from(pb.kind).unwrap_or(ConversationBlockKind::Unspecified);
    let waiting = waiting_questions(&pb)?;
    let body = match kind {
        _ if pb.divider => {
            divider_label(&pb)?;
            match waiting {
                Some(count) => BlockBody::QuestionsWaiting(count),
                None => BlockBody::Divider(std::mem::take(&mut pb.nodes[0].inlines[0].text)),
            }
        }
        ConversationBlockKind::Person => BlockBody::Person(
            pb.nodes
                .into_iter()
                .map(|node| node_into_model(node, 0))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        ConversationBlockKind::Agent => BlockBody::Agent(
            pb.nodes
                .into_iter()
                .map(|node| node_into_model(node, 0))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        ConversationBlockKind::ToolRun => tool_run_body(
            pb.tool_calls
                .into_iter()
                .map(|c| ToolCall {
                    name: c.name,
                    argument: c.argument,
                    preview: c.preview,
                })
                .collect(),
        ),
        ConversationBlockKind::Question => {
            let q = pb.question.ok_or(VErr::InvalidPayload("conversation_block.question"))?;
            BlockBody::Question(question_into_model(q))
        }
        ConversationBlockKind::Unspecified => return Err(VErr::InvalidPayload("conversation_block.kind")),
    };
    Ok(Block {
        id: BlockId::new(pb.id),
        body,
    })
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

fn node_to_model(pb: &ConversationNode, depth: usize) -> Result<Node, ProtocolValidationError> {
    if depth > DocumentLimits::MAX_NESTING_DEPTH {
        return Err(VErr::CountExceeded(
            "conversation.nesting_depth",
            depth,
            DocumentLimits::MAX_NESTING_DEPTH,
        ));
    }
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
                        nodes: item
                            .nodes
                            .iter()
                            .map(|node| node_to_model(node, depth + 1))
                            .collect::<Result<Vec<_>, _>>()?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        }),
        ConversationNodeKind::Quote => Ok(Node::Quote(
            pb.quote_children
                .iter()
                .map(|node| node_to_model(node, depth + 1))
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

fn node_into_model(pb: ConversationNode, depth: usize) -> Result<Node, ProtocolValidationError> {
    if depth > DocumentLimits::MAX_NESTING_DEPTH {
        return Err(VErr::CountExceeded(
            "conversation.nesting_depth",
            depth,
            DocumentLimits::MAX_NESTING_DEPTH,
        ));
    }
    let kind = ConversationNodeKind::try_from(pb.kind).unwrap_or(ConversationNodeKind::Unspecified);
    match kind {
        ConversationNodeKind::Paragraph => Ok(Node::Paragraph(pb.inlines.into_iter().map(inline_into_model).collect())),
        ConversationNodeKind::Heading => {
            let level =
                u8::try_from(pb.heading_level).map_err(|_| VErr::InvalidPayload("conversation_node.heading_level"))?;
            Ok(Node::Heading {
                level,
                text: pb.inlines.into_iter().map(inline_into_model).collect(),
            })
        }
        ConversationNodeKind::List => Ok(Node::List {
            ordered: pb.list_ordered,
            start: pb.list_start,
            items: pb
                .list_items
                .into_iter()
                .map(|item| {
                    Ok(ListItem {
                        task: item.task,
                        nodes: item
                            .nodes
                            .into_iter()
                            .map(|node| node_into_model(node, depth + 1))
                            .collect::<Result<Vec<_>, _>>()?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
        }),
        ConversationNodeKind::Quote => Ok(Node::Quote(
            pb.quote_children
                .into_iter()
                .map(|node| node_into_model(node, depth + 1))
                .collect::<Result<Vec<_>, _>>()?,
        )),
        ConversationNodeKind::Code => Ok(Node::Code {
            language: pb.code_language,
            text: pb.code_text,
            tokens: pb
                .code_tokens
                .into_iter()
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
                .into_iter()
                .map(|c| c.inlines.into_iter().map(inline_into_model).collect())
                .collect(),
            rows: pb
                .table_rows
                .into_iter()
                .map(|r| {
                    r.cells
                        .into_iter()
                        .map(|c| c.inlines.into_iter().map(inline_into_model).collect())
                        .collect()
                })
                .collect(),
        }),
        ConversationNodeKind::Embed => {
            let embed = pb.embed.ok_or(VErr::InvalidPayload("conversation_node.embed"))?;
            Ok(Node::Embed(embed_into_model(embed)))
        }
        ConversationNodeKind::Unspecified => Err(VErr::InvalidPayload("conversation_node.kind")),
    }
}

fn inline_from_model(inline: &Inline) -> ConversationInline {
    ConversationInline {
        text: inline.text.clone(),
        style_bits: u32::from(InlineStyle::from_bits_truncate(inline.style.bits()).bits()),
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

fn inline_into_model(pb: ConversationInline) -> Inline {
    let raw_bits = u8::try_from(pb.style_bits & 0xFF).unwrap_or(0);
    Inline {
        text: pb.text,
        style: InlineStyle::from_bits_truncate(raw_bits),
        link: pb.link,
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

fn embed_into_model(pb: ConversationEmbed) -> Embed {
    let kind = if pb.is_image {
        EmbedKind::Image
    } else {
        EmbedKind::Other(pb.other_kind)
    };
    Embed {
        kind,
        asset: AssetRef::new(pb.asset),
        width: pb.width,
        height: pb.height,
        fallback: pb.fallback,
    }
}

const fn focus_from_model(focus: QuestionFocus) -> ConversationQuestionFocus {
    match focus {
        QuestionFocus::Choice => ConversationQuestionFocus::Unspecified,
        QuestionFocus::OwnAnswer => ConversationQuestionFocus::OwnAnswer,
        QuestionFocus::Submit => ConversationQuestionFocus::Submit,
    }
}

fn focus_to_model(focus: i32) -> QuestionFocus {
    match ConversationQuestionFocus::try_from(focus) {
        Ok(ConversationQuestionFocus::OwnAnswer) => QuestionFocus::OwnAnswer,
        Ok(ConversationQuestionFocus::Submit) => QuestionFocus::Submit,
        Ok(ConversationQuestionFocus::Unspecified) | Err(_) => QuestionFocus::Choice,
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
        active_tab: q.active_tab.and_then(|idx| u32::try_from(idx).ok()),
        focus: focus_from_model(q.focus) as i32,
        cursor: q.cursor.and_then(|index| u32::try_from(index).ok()),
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
        active_tab: pb.active_tab.map(|idx| idx as usize),
        review: pb
            .review
            .iter()
            .map(|r| QuestionReviewAnswer {
                question: r.question.clone(),
                answer: r.answer.clone(),
            })
            .collect(),
        allow_free_text: pb.allow_free_text,
        focus: focus_to_model(pb.focus),
        cursor: pb.cursor.map(|index| index as usize),
    }
}

fn question_into_model(pb: ConversationQuestion) -> Question {
    Question {
        title: pb.title,
        prompt: pb.prompt,
        options: pb
            .options
            .into_iter()
            .map(|o| QuestionOption {
                label: o.label,
                description: o.description,
                selected: o.selected,
            })
            .collect(),
        multi_select: pb.multi_select,
        tabs: pb
            .tabs
            .into_iter()
            .map(|t| QuestionTab {
                title: t.title,
                answered: t.answered,
            })
            .collect(),
        active_tab: pb.active_tab.map(|idx| idx as usize),
        review: pb
            .review
            .into_iter()
            .map(|r| QuestionReviewAnswer {
                question: r.question,
                answer: r.answer,
            })
            .collect(),
        allow_free_text: pb.allow_free_text,
        focus: focus_to_model(pb.focus),
        cursor: pb.cursor.map(|index| index as usize),
    }
}
