//! The short form of the replies in a document.

use horizon_conversation::model::{BlockBody, ConversationDocument, Inline, Node};

fn joined(spans: &[Inline]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

/// One entry for each block of the reply, `code:` or `text:` and its text.
pub fn outline(document: &ConversationDocument) -> Vec<String> {
    let replies = document.blocks.iter().filter_map(|block| match &block.body {
        BlockBody::Agent(nodes) => Some(nodes),
        _ => None,
    });
    let mut entries = Vec::new();
    for nodes in replies {
        push_entries(nodes, &mut entries);
    }
    entries
}

fn push_entries(nodes: &[Node], entries: &mut Vec<String>) {
    for node in nodes {
        match node {
            Node::Code { text, .. } => entries.push(format!("code:{text}")),
            Node::Paragraph(spans) => entries.push(format!("text:{}", joined(spans))),
            Node::Heading { text, .. } => entries.push(format!("text:{}", joined(text))),
            Node::List { items, .. } => {
                for item in items {
                    push_entries(&item.nodes, entries);
                }
            }
            Node::Quote(_) => entries.push("quote".to_owned()),
            Node::Table { .. } => entries.push("table".to_owned()),
            Node::Embed(_) => entries.push("embed".to_owned()),
        }
    }
}
