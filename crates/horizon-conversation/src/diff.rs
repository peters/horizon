//! Incremental block delta calculation between two [`ConversationDocument`]s.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::model::{Block, BlockId, ConversationDocument};

/// Minimal block-level delta from an older [`ConversationDocument`] to a newer
/// one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDelta {
    /// Blocks that were added or whose content changed, in the order they
    /// appear in the newer document.
    pub upsert: Vec<Block>,
    /// Identifiers of blocks that existed in the older document and are absent
    /// from the newer document, in the order they appeared in the older
    /// document.
    pub remove: Vec<BlockId>,
}

impl BlockDelta {
    /// Return `true` when there are no upserts and no removals.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.upsert.is_empty() && self.remove.is_empty()
    }
}

/// Compute the changed, added, and removed blocks between `old` and `new`.
///
/// Blocks are matched by [`Block::id`] and compared by full content equality.
/// Upserts preserve the order of `new.blocks`; removals preserve the order of
/// `old.blocks`.
#[must_use]
pub fn changed_blocks(old: &ConversationDocument, new: &ConversationDocument) -> BlockDelta {
    let old_by_id: HashMap<BlockId, &Block> = old.blocks.iter().map(|block| (block.id, block)).collect();

    let mut upsert = Vec::new();
    let mut new_ids = HashSet::with_capacity(new.blocks.len());
    for block in &new.blocks {
        new_ids.insert(block.id);
        let unchanged = old_by_id.get(&block.id).is_some_and(|previous| *previous == block);
        if !unchanged {
            upsert.push(block.clone());
        }
    }

    let remove = old
        .blocks
        .iter()
        .filter(|block| !new_ids.contains(&block.id))
        .map(|block| block.id)
        .collect();

    BlockDelta { upsert, remove }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BlockBody, Inline, InlineStyle, Node};

    fn paragraph_block(id: u64, text: &str) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        }
    }

    fn doc(revision: u64, blocks: Vec<Block>) -> ConversationDocument {
        ConversationDocument {
            has_conversation_form: true,
            blocks,
            status: None,
            revision,
            agent_sent_files: Vec::new(),
            permission_prompt: None,
        }
    }

    #[test]
    fn equal_documents_produce_empty_delta() {
        let a = doc(1, vec![paragraph_block(1, "hello"), paragraph_block(12, "world")]);
        let b = doc(2, vec![paragraph_block(1, "hello"), paragraph_block(12, "world")]);

        let delta = changed_blocks(&a, &b);
        assert!(delta.is_empty());
        assert!(delta.upsert.is_empty());
        assert!(delta.remove.is_empty());
    }

    #[test]
    fn changed_tail_returns_only_tail_in_order() {
        let old = doc(
            1,
            vec![paragraph_block(1, "prompt"), paragraph_block(5, "streaming...")],
        );
        let new = doc(
            2,
            vec![
                paragraph_block(1, "prompt"),
                paragraph_block(5, "streaming complete"),
                paragraph_block(20, "follow-up"),
            ],
        );

        let delta = changed_blocks(&old, &new);
        assert_eq!(
            delta.upsert,
            vec![
                paragraph_block(5, "streaming complete"),
                paragraph_block(20, "follow-up"),
            ]
        );
        assert!(delta.remove.is_empty());
    }

    #[test]
    fn removed_blocks_are_listed_and_order_is_kept() {
        let old = doc(
            1,
            vec![
                paragraph_block(1, "first"),
                paragraph_block(10, "second"),
                paragraph_block(20, "third"),
                paragraph_block(30, "fourth"),
            ],
        );
        let new = doc(
            2,
            vec![
                paragraph_block(10, "second"),
                paragraph_block(20, "third updated"),
                paragraph_block(40, "fifth"),
            ],
        );

        let delta = changed_blocks(&old, &new);
        assert_eq!(
            delta.upsert,
            vec![paragraph_block(20, "third updated"), paragraph_block(40, "fifth"),]
        );
        assert_eq!(delta.remove, vec![BlockId::new(1), BlockId::new(30)]);
    }
}
