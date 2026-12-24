//! Size of a conversation document, for its limits: estimated heap bytes and number of embeds.

use std::mem::size_of;

use horizon_conversation::{
    AssetRef, Block, BlockBody, CodeToken, ConversationDocument, Embed, EmbedKind, Inline, ListItem, Node,
    PermissionPrompt, PermissionPromptCode, PermissionPromptField, PermissionPromptOption, Question, QuestionOption,
    QuestionReviewAnswer, QuestionTab, StatusLine, ToolCall,
};

/// Bytes that a document keeps in memory: the document itself and all that it owns.
pub(in crate::sync) fn document_bytes(doc: &ConversationDocument) -> usize {
    let ConversationDocument {
        has_conversation_form: _,
        blocks,
        status,
        queued_previews,
        revision: _,
        agent_sent_files,
        permission_prompt,
    } = doc;
    size_of::<ConversationDocument>()
        + blocks.heap()
        + status.heap()
        + queued_previews.heap()
        + agent_sent_files.heap()
        + permission_prompt.heap()
}

/// Number of embeds in a block, at each depth.
pub(super) fn count_block_embeds(block: &Block) -> usize {
    match &block.body {
        BlockBody::Person(nodes) | BlockBody::Agent(nodes) => count_nodes_embeds(nodes),
        BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => 0,
    }
}

fn count_nodes_embeds(nodes: &[Node]) -> usize {
    let mut total = 0usize;
    for node in nodes {
        match node {
            Node::Embed(_) => total = total.saturating_add(1),
            Node::Quote(children) => total = total.saturating_add(count_nodes_embeds(children)),
            Node::List { items, .. } => {
                for item in items {
                    total = total.saturating_add(count_nodes_embeds(&item.nodes));
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
    total
}

/// Heap bytes that a value owns, without the value itself.
trait Heap {
    fn heap(&self) -> usize;
}

impl Heap for String {
    fn heap(&self) -> usize {
        self.capacity()
    }
}

impl<T: Heap> Heap for Vec<T> {
    fn heap(&self) -> usize {
        self.capacity() * size_of::<T>() + self.iter().map(Heap::heap).sum::<usize>()
    }
}

impl<T: Heap> Heap for Option<T> {
    fn heap(&self) -> usize {
        self.as_ref().map_or(0, Heap::heap)
    }
}

impl Heap for u8 {
    fn heap(&self) -> usize {
        0
    }
}

impl Heap for CodeToken {
    fn heap(&self) -> usize {
        0
    }
}

impl Heap for AssetRef {
    fn heap(&self) -> usize {
        self.as_str().len()
    }
}

impl Heap for StatusLine {
    fn heap(&self) -> usize {
        self.text.heap()
    }
}

impl Heap for Block {
    fn heap(&self) -> usize {
        match &self.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => nodes.heap(),
            BlockBody::ToolRun(calls) => calls.heap(),
            BlockBody::Question(question) => question.heap(),
            BlockBody::Divider(text) => text.heap(),
            BlockBody::QuestionsWaiting(_) => 0,
        }
    }
}

impl Heap for ToolCall {
    fn heap(&self) -> usize {
        self.name.heap() + self.argument.heap() + self.preview.heap()
    }
}

impl Heap for Question {
    fn heap(&self) -> usize {
        self.title.heap() + self.prompt.heap() + self.options.heap() + self.tabs.heap() + self.review.heap()
    }
}

impl Heap for QuestionTab {
    fn heap(&self) -> usize {
        self.title.heap()
    }
}

impl Heap for QuestionReviewAnswer {
    fn heap(&self) -> usize {
        self.question.heap() + self.answer.heap()
    }
}

impl Heap for QuestionOption {
    fn heap(&self) -> usize {
        self.label.heap() + self.description.heap()
    }
}

impl Heap for Node {
    fn heap(&self) -> usize {
        match self {
            Node::Paragraph(text) | Node::Heading { text, .. } => text.heap(),
            Node::List { items, .. } => items.heap(),
            Node::Quote(nodes) => nodes.heap(),
            Node::Code { language, text, tokens } => language.heap() + text.heap() + tokens.heap(),
            Node::Table { head, rows } => head.heap() + rows.heap(),
            Node::Embed(embed) => embed.heap(),
        }
    }
}

impl Heap for ListItem {
    fn heap(&self) -> usize {
        self.nodes.heap()
    }
}

impl Heap for Inline {
    fn heap(&self) -> usize {
        self.text.heap() + self.link.heap()
    }
}

impl Heap for Embed {
    fn heap(&self) -> usize {
        let kind = match &self.kind {
            EmbedKind::Image => 0,
            EmbedKind::Other(name) => name.heap(),
        };
        kind + self.asset.heap() + self.fallback.heap()
    }
}

impl Heap for PermissionPrompt {
    fn heap(&self) -> usize {
        self.title.heap()
            + self.target.heap()
            + self.environment.heap()
            + self.description.heap()
            + self.fields.heap()
            + self.code.heap()
            + self.options.heap()
    }
}

impl Heap for PermissionPromptField {
    fn heap(&self) -> usize {
        self.label.heap() + self.value.heap()
    }
}

impl Heap for PermissionPromptCode {
    fn heap(&self) -> usize {
        self.language.heap() + self.text.heap()
    }
}

impl Heap for PermissionPromptOption {
    fn heap(&self) -> usize {
        self.key.heap() + self.send_bytes.heap() + self.label.heap()
    }
}
