//! Pictures that Horizon only guessed from the text of a tool call.
//!
//! A command can name a picture on another computer, or a file that does not exist. The home
//! publishes such a picture only when an observation job found it, thus when it has a stamp. The
//! publisher keeps the worker document with all guesses, so the picture comes back into the
//! published document when the file appears.
//!
//! A guess is always a top-level node of an agent block that holds only guesses
//! (`horizon_conversation` makes one such block after a tool run). A block that becomes empty is
//! left out.

use std::borrow::Cow;
use std::sync::Arc;

use horizon_conversation::{Block, BlockBody, ConversationDocument, Node};

/// The document to publish for a stamped worker document: without each guess that has no stamp.
pub(crate) fn without_unfound_guesses(doc: &Arc<ConversationDocument>) -> Arc<ConversationDocument> {
    match filtered(&doc.blocks, is_unfound_guess) {
        Cow::Borrowed(_) => Arc::clone(doc),
        Cow::Owned(blocks) => Arc::new(ConversationDocument {
            blocks,
            ..doc.as_ref().clone()
        }),
    }
}

/// The blocks of an older history page: without guesses. The home observes only the pictures of
/// the live document, so it does not know if the file of an older guess exists.
pub(crate) fn without_guesses(blocks: &[Block]) -> Cow<'_, [Block]> {
    filtered(blocks, is_guess)
}

fn is_guess(node: &Node) -> bool {
    matches!(node, Node::Embed(embed) if embed.asset.is_guess())
}

fn is_unfound_guess(node: &Node) -> bool {
    matches!(node, Node::Embed(embed) if embed.asset.is_guess() && (embed.width == 0 || embed.height == 0))
}

fn filtered(blocks: &[Block], leave_out: fn(&Node) -> bool) -> Cow<'_, [Block]> {
    let affected = |block: &Block| matches!(&block.body, BlockBody::Agent(nodes) if nodes.iter().any(leave_out));
    if !blocks.iter().any(affected) {
        return Cow::Borrowed(blocks);
    }
    let kept = blocks.iter().filter_map(|block| match &block.body {
        BlockBody::Agent(nodes) if affected(block) => {
            let nodes: Vec<Node> = nodes.iter().filter(|node| !leave_out(node)).cloned().collect();
            (!nodes.is_empty()).then_some(Block {
                id: block.id,
                body: BlockBody::Agent(nodes),
            })
        }
        _ => Some(block.clone()),
    });
    Cow::Owned(kept.collect())
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{AssetRef, BlockId, Embed, EmbedKind};

    use super::*;

    fn picture(name: &str, guess: bool, width: u32) -> Node {
        let asset = AssetRef::new(name);
        Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: if guess { asset.into_guess() } else { asset },
            width,
            height: width,
            fallback: name.to_owned(),
        })
    }

    fn block(id: u64, nodes: Vec<Node>) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(nodes),
        }
    }

    #[test]
    fn an_older_page_leaves_out_each_guess_and_keeps_sent_pictures() {
        let blocks = [
            block(1, vec![picture("sent.png", false, 0)]),
            block(2, vec![picture("guess.png", true, 0), picture("found.png", true, 8)]),
        ];
        assert_eq!(without_guesses(&blocks).as_ref(), &blocks[..1]);
        assert!(matches!(without_guesses(&blocks[..1]), Cow::Borrowed(_)));
    }

    #[test]
    fn a_document_without_an_unfound_guess_is_not_copied() {
        let doc = Arc::new(ConversationDocument {
            blocks: vec![block(2, vec![picture("found.png", true, 8)])],
            ..ConversationDocument::default()
        });
        assert!(Arc::ptr_eq(&without_unfound_guesses(&doc), &doc));
    }
}
