//! A hub joins changes for a subscriber that is slower than the home. The subscriber gets the same
//! state from the joined change as from each change alone.

use horizon_conversation::{AssetRef, changed_blocks};
use horizon_sync_protocol::{
    ConversationDelta, ConversationRunNumbers, conversation_delta_with_prompt_suggestion,
    conversation_full_chunks_from_document, join_conversation_deltas, sanitize_conversation_delta,
};

use super::property::Rng;
use super::*;
use crate::sync::conversation::receiver::{DeltaApplyOutcome, RemoteConversationSnapshot, RemoteConversationStatus};

const BLOCK_IDS: std::ops::RangeInclusive<u64> = 1..=12;

fn block_ids(document: &ConversationDocument) -> Vec<u64> {
    document.blocks.iter().map(|block| block.id.line()).collect()
}

/// The next document of a home. The ids are few, so a block often goes and comes back.
fn next_document(rng: &mut Rng, before: &ConversationDocument) -> Arc<ConversationDocument> {
    let revision = before.revision + 1 + rng.gen_range(3) as u64;
    let same_blocks = rng.gen_range(5) == 0;
    let mut blocks = Vec::new();
    for id in BLOCK_IDS {
        let held = before.blocks.iter().find(|block| block.id == BlockId::new(id));
        blocks.extend(match (held, rng.gen_range(4)) {
            (Some(_), 0) if !same_blocks => None,
            (Some(_), 1) | (None, 0) if !same_blocks => {
                Some(text_block(id, &format!("block {id} of revision {revision}")))
            }
            _ => held.cloned(),
        });
    }
    let agent_sent_files = match rng.gen_range(4) {
        0 => vec![AssetRef::new(format!("~/work/out/chart-{revision}.png"))],
        1 => Vec::new(),
        _ => before.agent_sent_files.clone(),
    };
    Arc::new(ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: (rng.gen_range(3) > 0).then(|| StatusLine {
            text: format!("Working {revision}"),
        }),
        revision,
        agent_sent_files,
        queued_previews: (0..rng.gen_range(3))
            .map(|index| format!("question {index} of revision {revision}"))
            .collect(),
        ..ConversationDocument::default()
    })
}

fn change(rng: &mut Rng, before: &ConversationDocument, after: &ConversationDocument) -> ConversationDelta {
    let suggestion = [None, Some("run the tests"), Some("show the log")][rng.gen_range(3)];
    let diff = changed_blocks(before, after);
    let delta = conversation_delta_with_prompt_suggestion(
        NODE_ID,
        "p1",
        0,
        100,
        before,
        after,
        &diff,
        &ConversationRunNumbers::new(),
        suggestion,
    );
    ConversationDelta {
        has_more_above: rng.gen_range(2) == 0,
        unloaded_older_rows: u32::try_from(rng.gen_range(100)).expect("rows"),
        loaded_history_rows: u32::try_from(rng.gen_range(100)).expect("rows"),
        ..delta.expect("valid").expect("fits in one message")
    }
}

fn mirror_of(document: &ConversationDocument) -> RemoteConversationState {
    let mut mirror = RemoteConversationState::new();
    let chunks = conversation_full_chunks_from_document(NODE_ID, "p1", 0, 100, document).expect("chunks");
    assert!(mirror.apply_full(chunks[0].clone()).expect("one chunk"));
    mirror
}

/// Applies `changes` one after the other. A view that holds the document makes the mirror copy it.
fn state_after(
    document: &ConversationDocument,
    changes: impl IntoIterator<Item = ConversationDelta>,
    view_holds_document: bool,
) -> RemoteConversationSnapshot {
    let mut mirror = mirror_of(document);
    for change in changes {
        let held = mirror.document().filter(|_| view_holds_document);
        assert_eq!(mirror.apply_delta(change), Ok(DeltaApplyOutcome::Applied));
        drop(held);
    }
    // Each mirror counts its complete documents with numbers of its own.
    RemoteConversationSnapshot {
        full_generation: 0,
        ..mirror.snapshot()
    }
}

/// How often the changes that are joined contain each case of the join rules.
#[derive(Debug, Default)]
struct Cases {
    insert_in_the_middle: usize,
    block_comes_back: usize,
    block_comes_and_goes: usize,
    no_block_changes: usize,
    three_or_more: usize,
}

impl Cases {
    fn count(&mut self, held: &[u64], changes: &[ConversationDelta]) {
        self.three_or_more += usize::from(changes.len() >= 3);
        for (index, later) in changes.iter().enumerate() {
            let earlier = &changes[..index];
            let stored: Vec<u64> = later.upsert_blocks.iter().map(|block| block.id).collect();
            self.no_block_changes += usize::from(stored.is_empty() && later.removed_block_ids.is_empty());
            self.insert_in_the_middle += usize::from(stored.iter().any(|id| {
                !held.contains(id) && held.iter().any(|other| other < id) && held.iter().any(|other| other > id)
            }));
            self.block_comes_back += usize::from(
                stored
                    .iter()
                    .any(|id| earlier.iter().any(|change| change.removed_block_ids.contains(id))),
            );
            self.block_comes_and_goes += usize::from(later.removed_block_ids.iter().any(|id| {
                !held.contains(id)
                    && earlier
                        .iter()
                        .any(|change| change.upsert_blocks.iter().any(|block| block.id == *id))
            }));
        }
    }
}

#[test]
fn sync_conversation_joined_changes_give_the_state_of_each_change_alone() {
    let mut cases = Cases::default();
    for seed in 1..=400u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let start = next_document(&mut rng, &doc_with(1, Vec::new(), None));
        let mut documents = vec![start];
        let mut changes = Vec::new();
        for _ in 0..2 + rng.gen_range(5) {
            let before = documents.last().expect("document");
            let after = next_document(&mut rng, before);
            changes.push(change(&mut rng, before, &after));
            documents.push(after);
        }
        // The hub keeps the first changes as they are and joins the others.
        let alone = rng.gen_range(changes.len() - 1);
        cases.count(&block_ids(&documents[alone]), &changes[alone..]);
        let joined = changes[alone..]
            .iter()
            .cloned()
            .reduce(|older, newer| join_conversation_deltas(older, newer).expect("changes that follow each other"))
            .expect("two changes or more");

        let stored: Vec<u64> = joined.upsert_blocks.iter().map(|block| block.id).collect();
        assert!(stored.is_sorted_by(|a, b| a < b), "seed {seed}: {stored:?}");
        assert!(
            !joined.removed_block_ids.iter().any(|id| stored.contains(id)),
            "seed {seed}: a block is in both lists"
        );
        assert_eq!(
            sanitize_conversation_delta(joined.clone()),
            Ok(joined.clone()),
            "seed {seed}"
        );

        for view_holds_document in [false, true] {
            let one_by_one = state_after(&documents[0], changes.clone(), view_holds_document);
            let with_join = state_after(
                &documents[0],
                changes[..alone].iter().cloned().chain([joined.clone()]),
                view_holds_document,
            );
            assert_eq!(with_join, one_by_one, "seed {seed}");
            let home = documents.last().expect("document");
            assert_eq!(with_join.status, RemoteConversationStatus::Document(Arc::clone(home)));
        }

        // A subscriber that already has one of the joined changes asks for the document.
        let mut ahead = mirror_of(&documents[alone + 1]);
        assert_eq!(
            ahead.apply_delta(joined),
            Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch: 100,
                last_revision: documents[alone + 1].revision,
            })
        );
    }
    for count in [
        cases.insert_in_the_middle,
        cases.block_comes_back,
        cases.block_comes_and_goes,
        cases.no_block_changes,
        cases.three_or_more,
    ] {
        assert!(count >= 50, "a case is rare: {cases:?}");
    }
}
