//! A home can send a long tool run in pieces (SYNC-205). An away device shows one run, and no number
//! from the wire can hide a call.

use std::ops::Range;

use horizon_conversation::{AssetRef, BlockDelta, DocumentLimits, Embed, EmbedKind, ToolCall, changed_blocks};
use horizon_sync_protocol::{
    ConversationBlock, ConversationDelta, ConversationFull, conversation_delta_from_diff,
    conversation_full_chunks_from_document, conversation_history_page_chunks_from_blocks,
};

use super::property::Rng;
use super::*;
use crate::sync::conversation::document_size::document_bytes;
use crate::sync::conversation::receiver::{DeltaApplyOutcome, RemoteConversationStatus};

const EPOCH: u64 = 9;
const DEVICE: u64 = 7;

/// Call `n` of a session. No two calls are equal.
fn call(n: usize) -> ToolCall {
    ToolCall {
        name: "Bash".to_owned(),
        argument: format!("step {n}"),
        preview: vec![format!("result {n}")],
    }
}

fn run(id: u64, calls: Range<usize>) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::ToolRun(calls.map(call).collect()),
    }
}

fn picture(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(format!("/home/demo/picture-{id}.png")),
            width: 0,
            height: 0,
            fallback: "picture".to_owned(),
        })]),
    }
}

/// A document as a home sends it: `runs` has the number of each block that names a run.
#[derive(Clone)]
struct Sent {
    document: Arc<ConversationDocument>,
    runs: HashMap<u64, u64>,
}

impl Sent {
    fn new(revision: u64, blocks: Vec<Block>, runs: &[(u64, u64)]) -> Self {
        Self {
            document: doc_with(revision, blocks, Some("Working")),
            runs: runs.iter().copied().collect(),
        }
    }

    fn number(&self, id: BlockId) -> u64 {
        self.runs.get(&id.line()).copied().unwrap_or(0)
    }

    fn stamp(&self, blocks: &mut [ConversationBlock]) {
        for block in blocks {
            block.run = self.number(BlockId::new(block.id));
        }
    }

    fn full(&self) -> Vec<ConversationFull> {
        let mut chunks =
            conversation_full_chunks_from_document(NODE_ID, "p1", DEVICE, EPOCH, &self.document).expect("chunks");
        for chunk in &mut chunks {
            chunk.has_more_above = true;
            chunk.unloaded_older_rows = 500;
            self.stamp(&mut chunk.blocks);
        }
        chunks
    }

    /// The change from `old`: also each block that has only another number.
    fn delta(&self, old: &Self) -> ConversationDelta {
        let changed = changed_blocks(&old.document, &self.document);
        let upsert = self
            .document
            .blocks
            .iter()
            .filter(|block| {
                changed.upsert.iter().any(|up| up.id == block.id) || old.number(block.id) != self.number(block.id)
            })
            .cloned()
            .collect();
        let delta = BlockDelta {
            upsert,
            remove: changed.remove,
        };
        let mut delta =
            conversation_delta_from_diff(NODE_ID, "p1", DEVICE, EPOCH, &old.document, &self.document, &delta)
                .expect("a valid delta")
                .expect("a delta that fits in one message");
        delta.has_more_above = true;
        delta.unloaded_older_rows = 500;
        self.stamp(&mut delta.upsert_blocks);
        delta
    }

    /// A device that got only this document.
    fn received(&self) -> RemoteConversationState {
        let mut away = RemoteConversationState::new();
        for chunk in self.full() {
            away.apply_full(chunk).expect("a valid chunk");
        }
        assert_eq!(
            away.document().as_deref(),
            Some(self.document.as_ref()),
            "stays as it came"
        );
        away
    }
}

fn shown(away: &RemoteConversationState) -> Arc<ConversationDocument> {
    let RemoteConversationStatus::Document(document) = away.snapshot().status else {
        panic!("no document");
    };
    document
}

fn apply(away: &mut RemoteConversationState, old: &Sent, new: &Sent) {
    assert_eq!(away.apply_delta(new.delta(old)), Ok(DeltaApplyOutcome::Applied));
    assert_eq!(
        away.document().as_deref(),
        Some(new.document.as_ref()),
        "stays as it came"
    );
}

#[test]
fn sync_a_tool_run_in_pieces_is_one_run_in_the_view() {
    let sent = Sent::new(
        1,
        vec![
            text_block(1, "I look at the files."),
            run(10, 0..3),
            run(13, 3..6),
            picture(15),
            run(16, 6..8),
            text_block(40, "Done."),
            run(50, 8..9),
        ],
        &[(13, 10), (16, 10)],
    );
    let away = sent.received();
    let whole = vec![
        text_block(1, "I look at the files."),
        run(10, 0..8),
        picture(15),
        text_block(40, "Done."),
        run(50, 8..9),
    ];
    assert_eq!(shown(&away), doc_with(1, whole, Some("Working")));
    assert!(
        Arc::ptr_eq(&shown(&away), &shown(&away)),
        "the view compares documents by address"
    );
}

#[test]
fn sync_each_change_of_a_tool_run_in_pieces_shows_one_run() {
    let before = || text_block(1, "I look at the files.");
    let steps = [
        // One block that grows over the limit of a piece.
        (vec![before(), run(10, 0..3)], vec![], vec![before(), run(10, 0..3)]),
        (
            vec![before(), run(10, 0..3), run(13, 3..4)],
            vec![(13, 10)],
            vec![before(), run(10, 0..4)],
        ),
        // The last piece grows, and then a new one starts.
        (
            vec![before(), run(10, 0..3), run(13, 3..6)],
            vec![(13, 10)],
            vec![before(), run(10, 0..6)],
        ),
        (
            vec![before(), run(10, 0..3), run(13, 3..6), run(16, 6..7)],
            vec![(13, 10), (16, 10)],
            vec![before(), run(10, 0..7)],
        ),
        // A picture of the second piece comes later.
        (
            vec![before(), run(10, 0..3), run(13, 3..6), picture(14), run(16, 6..7)],
            vec![(13, 10), (16, 10)],
            vec![before(), run(10, 0..7), picture(14)],
        ),
        // The run is shorter.
        (
            vec![before(), run(10, 0..3), run(13, 3..5)],
            vec![(13, 10)],
            vec![before(), run(10, 0..5)],
        ),
        // The first piece goes away, and the later pieces still name it. Then it comes back.
        (
            vec![before(), run(13, 3..5), run(16, 5..9)],
            vec![(13, 10), (16, 10)],
            vec![before(), run(13, 3..5), run(16, 5..9)],
        ),
        (
            vec![before(), run(10, 0..3), run(13, 3..5), run(16, 5..9)],
            vec![(13, 10), (16, 10)],
            vec![before(), run(10, 0..9)],
        ),
        // The first piece leaves the tail, and the same block becomes the first piece.
        (vec![run(13, 3..5), run(16, 5..9)], vec![(16, 13)], vec![run(13, 3..9)]),
        // Two runs with the same blocks as before, and no number.
        (
            vec![run(13, 3..5), run(16, 5..9)],
            vec![],
            vec![run(13, 3..5), run(16, 5..9)],
        ),
        // The run becomes text.
        (
            vec![text_block(13, "Done."), run(16, 5..9)],
            vec![],
            vec![text_block(13, "Done."), run(16, 5..9)],
        ),
    ];
    let mut old: Option<Sent> = None;
    let mut away = RemoteConversationState::new();
    for (revision, (blocks, runs, whole)) in (1..).zip(steps) {
        let new = Sent::new(revision, blocks, &runs);
        match &old {
            Some(old) => apply(&mut away, old, &new),
            None => away = new.received(),
        }
        let whole = doc_with(revision, whole, Some("Working"));
        assert_eq!(shown(&away), whole, "after change {revision}");
        assert_eq!(shown(&new.received()), whole, "the same document in one message");
        old = Some(new);
    }
}

#[test]
fn sync_a_tool_run_in_pieces_joins_the_older_pages_as_one_run() {
    let sent = Sent::new(
        1,
        vec![run(100, 4..6), run(102, 6..8), text_block(120, "Done.")],
        &[(102, 100)],
    );
    let mut away = sent.received();
    // The run starts on the page. A number has no meaning there.
    let mut page = conversation_history_page_chunks_from_blocks(
        NODE_ID,
        "p1",
        DEVICE,
        1,
        EPOCH,
        100,
        &[run(80, 0..2), run(90, 2..4)],
        false,
        0,
        20,
    )
    .expect("a valid page")
    .remove(0);
    page.blocks[1].run = 80;
    away.apply_history_page(page).expect("a valid page");
    let history = |away: &RemoteConversationState| away.snapshot().history_document.expect("older pages");
    assert_eq!(
        history(&away).blocks,
        [run(80, 0..2), run(90, 2..4), run(100, 4..8), text_block(120, "Done.")]
    );
    let next = Sent::new(2, vec![run(100, 4..6), run(102, 6..9)], &[(102, 100)]);
    apply(&mut away, &sent, &next);
    assert_eq!(
        history(&away).blocks,
        [run(80, 0..2), run(90, 2..4), run(100, 4..9)],
        "the page joins the new tail"
    );
    assert_eq!(away.oldest_loaded_line(), Some(80));
}

/// Name, blocks, and the number of each block that has one.
type Case<'a> = (&'a str, Vec<Block>, &'a [(u64, u64)]);

#[test]
fn sync_a_run_number_that_does_not_fit_leaves_the_block_as_a_run() {
    let text = || text_block(5, "text");
    // Each block stays as it came.
    let apart: [Case<'_>; 7] = [
        ("no such block", vec![run(10, 0..2), run(20, 2..4)], &[(20, 11)]),
        ("a later block", vec![run(10, 0..2), run(20, 2..4)], &[(10, 20)]),
        ("the block itself", vec![run(10, 0..2), run(20, 2..4)], &[(20, 20)]),
        (
            "two blocks that name each other",
            vec![run(10, 0..2), run(20, 2..4)],
            &[(10, 20), (20, 10)],
        ),
        ("a block of text", vec![text(), run(10, 0..2)], &[(10, 5)]),
        ("text that names a run", vec![run(4, 0..2), text()], &[(5, 4)]),
        (
            "a number that is too large",
            vec![run(10, 0..2), run(20, 2..4)],
            &[(20, u64::MAX)],
        ),
    ];
    for (name, blocks, runs) in apart {
        let sent = Sent::new(1, blocks, runs);
        assert_eq!(shown(&sent.received()), sent.document, "{name}");
    }
    // A block that has a number is not the first piece of a run.
    let chain = Sent::new(
        1,
        vec![run(10, 0..2), run(20, 2..4), run(30, 4..6)],
        &[(20, 10), (30, 20)],
    );
    assert_eq!(shown(&chain.received()).blocks, [run(10, 0..4), run(30, 4..6)]);
}

#[test]
fn sync_a_joined_run_has_at_most_the_calls_of_one_run() {
    let most = DocumentLimits::MAX_TOOL_CALLS_PER_RUN;
    let exact = Sent::new(1, vec![run(10, 0..200), run(300, 200..most)], &[(300, 10)]);
    assert_eq!(shown(&exact.received()).blocks, [run(10, 0..most)]);

    // As many pieces as calls, and one more.
    let small = Sent::new(
        1,
        (0..=most).map(|n| run(10 + n as u64, n..n + 1)).collect(),
        &(1..=most as u64).map(|n| (10 + n, 10)).collect::<Vec<_>>(),
    );
    assert_eq!(
        shown(&small.received()).blocks,
        [run(10, 0..most), run(10 + most as u64, most..most + 1)]
    );

    // The third piece has room, but its calls would then be before the calls of the second one.
    let over = Sent::new(
        1,
        vec![run(10, 0..200), run(300, 200..most + 1), run(600, most + 1..most + 2)],
        &[(300, 10), (600, 10)],
    );
    assert_eq!(shown(&over.received()), over.document);
}

#[test]
fn sync_run_numbers_of_an_incomplete_document_have_no_effect() {
    let long = |id: u64, calls: Range<usize>| {
        let mut block = run(id, calls);
        if let BlockBody::ToolRun(calls) = &mut block.body {
            for call in calls {
                call.preview = vec!["x".repeat(6_000)];
            }
        }
        block
    };
    let first = Sent::new(1, vec![run(10, 0..2), run(20, 2..4)], &[]);
    let mut away = first.received();
    let second = Sent::new(
        2,
        (0..8).map(|n| long(10 + 10 * n, 0..2)).collect(),
        &[(20, 10), (30, 10), (80, 10)],
    );
    let chunks = second.full();
    assert!(chunks.len() > 1, "the document needs more than one message");
    assert_eq!(away.apply_full(chunks[0].clone()), Ok(false));
    assert_eq!(
        shown(&away),
        first.document,
        "one message of the document shows nothing"
    );

    // The delta is for the document that the device has.
    let third = Sent::new(3, vec![run(10, 0..2), run(20, 2..5)], &[]);
    apply(&mut away, &first, &third);
    assert_eq!(shown(&away), third.document);

    let mut away = first.received();
    for chunk in chunks {
        away.apply_full(chunk).expect("a valid chunk");
    }
    let ids: Vec<u64> = shown(&away).blocks.iter().map(|block| block.id.line()).collect();
    assert_eq!(
        ids,
        [10, 40, 50, 60, 70],
        "a number counts in each message of the document"
    );
}

#[test]
fn sync_a_panel_without_a_document_forgets_its_run_numbers() {
    let sent = Sent::new(1, vec![run(10, 0..2), run(20, 2..4)], &[(20, 10)]);
    let mut away = sent.received();
    let joined = shown(&away);
    let bytes = away.prepare_to_hold().expect("a document that can stay");
    assert!(
        bytes >= document_bytes(&sent.document) + document_bytes(&joined),
        "the limit for panels off the screen counts both documents"
    );
    assert_eq!(shown(&away), joined, "the panel shows the same run when it comes back");

    away.apply_fallback(ConversationFallbackReason::Unavailable);
    assert_eq!(
        away.snapshot().status,
        RemoteConversationStatus::Fallback(ConversationFallbackReason::Unavailable)
    );
    let plain = Sent::new(1, vec![run(10, 0..2), run(20, 2..4)], &[]);
    for chunk in plain.full() {
        away.apply_full(chunk).expect("a valid chunk");
    }
    assert_eq!(shown(&away), plain.document);
}

/// A document with any blocks, and any number on any of them.
fn any_document(rng: &mut Rng, revision: u64) -> Sent {
    let mut next_call = 0;
    let mut line = 0;
    let mut blocks = Vec::new();
    for _ in 0..rng.gen_range(14) {
        line += 1 + rng.gen_range(3) as u64;
        blocks.push(match rng.gen_range(6) {
            0 => text_block(line, "text"),
            1 => picture(line),
            kind => {
                let calls = 1 + rng.gen_range(if kind == 2 { 140 } else { 4 });
                next_call += calls;
                run(line, next_call - calls..next_call)
            }
        });
    }
    let runs: Vec<(u64, u64)> = blocks
        .iter()
        .filter_map(|block| {
            let number = rng.gen_range(14) as u64;
            (number < 9).then_some((block.id.line(), number))
        })
        .collect();
    Sent::new(revision, blocks, &runs)
}

fn calls(blocks: &[Block]) -> impl Iterator<Item = &ToolCall> {
    blocks.iter().flat_map(|block| match &block.body {
        BlockBody::ToolRun(calls) => calls.as_slice(),
        _ => &[],
    })
}

#[test]
fn sync_no_run_number_hides_a_call_or_moves_text() {
    let mut joined_runs = 0;
    for seed in 1..=300 {
        let mut rng = Rng(seed);
        let mut old = any_document(&mut rng, 1);
        let mut away = old.received();
        for revision in 2..8 {
            let new = any_document(&mut rng, revision);
            apply(&mut away, &old, &new);
            let view = shown(&away);
            assert_eq!(
                view,
                shown(&new.received()),
                "deltas and one full document agree, seed {seed}"
            );
            assert_eq!(view.validate(), Ok(()), "seed {seed}");
            assert!(view.blocks.is_sorted_by(|a, b| a.id < b.id), "seed {seed}");

            let names = |blocks: &[Block]| {
                let mut names: Vec<String> = calls(blocks).map(|call| call.argument.clone()).collect();
                names.sort();
                names
            };
            assert_eq!(names(&view.blocks), names(&new.document.blocks), "seed {seed}");
            let text = |blocks: &[Block]| {
                let mut blocks = blocks.to_vec();
                blocks.retain(|block| !matches!(block.body, BlockBody::ToolRun(_)));
                blocks
            };
            assert_eq!(text(&view.blocks), text(&new.document.blocks), "seed {seed}");
            joined_runs += new.document.blocks.len() - view.blocks.len();
            old = new;
        }
    }
    assert!(joined_runs > 100, "the test joined only {joined_runs} pieces");
}
