//! One change made from two that follow each other, for a receiver that is slower than its home.

use std::collections::HashSet;

use horizon_conversation::DocumentLimits;
use prost::Message as _;

use super::MAX_CONVERSATION_MESSAGE_BYTES;
use crate::ConversationDelta;

/// Joins two changes of one document that follow each other into one change with the same result.
///
/// A receiver removes the blocks of a change first and stores its blocks after that. So the newest
/// statement about a block is the one that counts, and no block is in both lists of the joined
/// change. The blocks keep the ascending order of their ids. A field that a change replaces as a
/// whole comes from `newer`; the list of sent files comes from `older` when `newer` has none.
///
/// Returns `None` when `newer` does not start where `older` ends, or when the joined change is
/// larger than one message can be. The receiver needs a complete document then.
#[must_use]
pub fn join_conversation_deltas(older: ConversationDelta, newer: ConversationDelta) -> Option<ConversationDelta> {
    if older.node_id != newer.node_id
        || older.panel_id != newer.panel_id
        || older.subscriber_id != newer.subscriber_id
        || older.stream_epoch != newer.stream_epoch
        || older.revision != newer.base_revision
    {
        return None;
    }

    let mut upsert_blocks = older.upsert_blocks;
    let replaced: HashSet<u64> = newer
        .removed_block_ids
        .iter()
        .copied()
        .chain(newer.upsert_blocks.iter().map(|block| block.id))
        .collect();
    upsert_blocks.retain(|block| !replaced.contains(&block.id));
    upsert_blocks.extend(newer.upsert_blocks);
    upsert_blocks.sort_by_key(|block| block.id);

    let stored: HashSet<u64> = upsert_blocks.iter().map(|block| block.id).collect();
    let mut removed_block_ids = older.removed_block_ids;
    removed_block_ids.extend(newer.removed_block_ids);
    removed_block_ids.retain(|id| !stored.contains(id));
    removed_block_ids.sort_unstable();
    removed_block_ids.dedup();

    if upsert_blocks.len() > DocumentLimits::MAX_BLOCKS || removed_block_ids.len() > DocumentLimits::MAX_BLOCKS {
        return None;
    }
    let joined = ConversationDelta {
        base_revision: older.base_revision,
        removed_block_ids,
        upsert_blocks,
        agent_sent_files: newer.agent_sent_files.or(older.agent_sent_files),
        ..newer
    };
    (joined.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES).then_some(joined)
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{Block, BlockBody, BlockId, Inline, InlineStyle, Node};

    use super::*;
    use crate::{
        ConversationAgentSentFiles, ConversationStatusLine, conversation_block_from_model, sanitize_conversation_delta,
    };

    fn change(base: u64, revision: u64, removed: &[u64], stored: &[(u64, &str)]) -> ConversationDelta {
        let block = |(id, text): &(u64, &str)| {
            conversation_block_from_model(&Block {
                id: BlockId::new(*id),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                    text: (*text).to_owned(),
                    style: InlineStyle::NONE,
                    link: None,
                }])]),
            })
        };
        ConversationDelta {
            node_id: "node-home".into(),
            panel_id: "panel-1".into(),
            subscriber_id: 7,
            base_revision: base,
            revision,
            removed_block_ids: removed.to_vec(),
            upsert_blocks: stored.iter().map(block).collect(),
            stream_epoch: 100,
            ..ConversationDelta::default()
        }
    }

    #[test]
    fn the_newest_statement_about_a_block_counts() {
        let older = change(4, 5, &[2, 9], &[(3, "three"), (5, "five"), (8, "eight")]);
        let newer = change(5, 6, &[8, 4], &[(2, "two is back"), (3, "three again"), (6, "six")]);
        let expected = change(
            4,
            6,
            &[4, 8, 9],
            &[(2, "two is back"), (3, "three again"), (5, "five"), (6, "six")],
        );
        let joined = join_conversation_deltas(older, newer).expect("joined");
        assert_eq!(joined, expected);
        assert_eq!(sanitize_conversation_delta(joined.clone()), Ok(joined));

        // Both changes can remove the same block, because a sender counts from its own document.
        let twice = join_conversation_deltas(change(1, 2, &[3], &[]), change(2, 3, &[3], &[]));
        assert_eq!(twice, Some(change(1, 3, &[3], &[])));
    }

    #[test]
    fn a_field_that_a_change_replaces_as_a_whole_is_the_newer_one() {
        let sent = |file: &str| {
            Some(ConversationAgentSentFiles {
                files: vec![file.to_owned()],
            })
        };
        let older = ConversationDelta {
            status: Some(ConversationStatusLine { text: "Working".into() }),
            queued_previews: vec!["first question".into()],
            prompt_suggestion: "run the tests".into(),
            has_more_above: true,
            unloaded_older_rows: 30,
            loaded_history_rows: 40,
            agent_sent_files: sent("~/work/older.png"),
            ..change(1, 2, &[], &[])
        };
        let newer = ConversationDelta {
            loaded_history_rows: 41,
            ..change(2, 3, &[], &[])
        };
        let joined = join_conversation_deltas(older.clone(), newer.clone()).expect("joined");
        let expected = ConversationDelta {
            base_revision: 1,
            agent_sent_files: sent("~/work/older.png"),
            ..newer.clone()
        };
        assert_eq!(joined, expected);

        for newer_files in [sent("~/work/newer.png"), Some(ConversationAgentSentFiles::default())] {
            let newer = ConversationDelta {
                agent_sent_files: newer_files.clone(),
                ..newer.clone()
            };
            let joined = join_conversation_deltas(older.clone(), newer).expect("joined");
            assert_eq!(joined.agent_sent_files, newer_files);
        }
    }

    #[test]
    fn a_change_that_does_not_follow_the_older_one_is_not_joined() {
        let older = change(4, 5, &[], &[(1, "one")]);
        let newer = change(5, 6, &[], &[(1, "one again")]);
        assert!(join_conversation_deltas(older.clone(), newer.clone()).is_some());
        let other_ids = [
            ConversationDelta {
                node_id: "node-other".into(),
                ..newer.clone()
            },
            ConversationDelta {
                panel_id: "panel-2".into(),
                ..newer.clone()
            },
            ConversationDelta {
                subscriber_id: 8,
                ..newer.clone()
            },
            ConversationDelta {
                stream_epoch: 101,
                ..newer.clone()
            },
            change(4, 6, &[], &[(1, "one again")]),
            change(6, 7, &[], &[(1, "one again")]),
        ];
        for other in other_ids {
            assert_eq!(join_conversation_deltas(older.clone(), other), None);
        }
        assert_eq!(join_conversation_deltas(newer, older), None);
    }

    #[test]
    fn a_joined_change_fits_in_one_message() {
        let text = "x".repeat(10_000);
        let blocks = |ids: std::ops::Range<u64>| ids.map(|id| (id, text.as_str())).collect::<Vec<_>>();
        let older = change(1, 2, &[], &blocks(0..30));
        assert_eq!(
            join_conversation_deltas(older.clone(), change(2, 3, &[], &blocks(30..60))),
            None,
            "two changes of 300 KB"
        );
        let same_blocks = join_conversation_deltas(older, change(2, 3, &[], &blocks(0..30))).expect("one change");
        assert!(same_blocks.encoded_len() <= MAX_CONVERSATION_MESSAGE_BYTES);
    }

    #[test]
    fn a_joined_change_names_no_more_blocks_than_a_document_can_have() {
        let half = DocumentLimits::MAX_BLOCKS as u64 / 2;
        let removed = |base: u64, first: u64, count: u64| {
            let ids: Vec<u64> = (first..first + count).collect();
            change(base, base + 1, &ids, &[])
        };
        let stored = |base: u64, first: u64, count: u64| {
            let blocks: Vec<(u64, &str)> = (first..first + count).map(|id| (id, "x")).collect();
            change(base, base + 1, &[], &blocks)
        };
        let all = join_conversation_deltas(removed(1, 0, half), removed(2, half, half)).expect("all removed");
        assert!(sanitize_conversation_delta(all).is_ok());
        assert_eq!(
            join_conversation_deltas(removed(1, 0, half), removed(2, half, half + 1)),
            None
        );
        let all = join_conversation_deltas(stored(1, 0, half), stored(2, half, half)).expect("all stored");
        assert!(sanitize_conversation_delta(all).is_ok());
        assert_eq!(
            join_conversation_deltas(stored(1, 0, half), stored(2, half, half + 1)),
            None
        );
    }
}
