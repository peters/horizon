//! Where the pieces of a tool run start. The messages and the view of a device are in
//! `sync/conversation/tests/parts/tool_runs.rs`.

use horizon_conversation::{AssetRef, Embed, EmbedKind, Inline, InlineStyle};
use horizon_sync_protocol::{EnvelopePayload, conversation_block_from_model};

use super::*;

fn call(bytes: usize) -> ToolCall {
    ToolCall {
        name: "Edit".to_owned(),
        argument: String::new(),
        preview: vec!["x".repeat(bytes), String::new()],
    }
}

/// A call that uses `bytes` bytes in its message.
fn call_of(bytes: usize) -> ToolCall {
    let fits = |text: &usize| call_bytes(&call(*text)) == bytes;
    call((0..bytes).rev().find(fits).expect("a text of this size"))
}

fn run(id: u64, calls: Vec<ToolCall>) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::ToolRun(calls),
    }
}

fn picture(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new("/home/demo/picture.png"),
            width: 0,
            height: 0,
            fallback: "picture".to_owned(),
        })]),
    }
}

fn text(id: u64) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: "text".to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    }
}

fn published(blocks: Vec<Block>) -> PublishedDocument {
    PublishedDocument::with_runs_in_pieces(Arc::new(ConversationDocument {
        blocks,
        ..ConversationDocument::default()
    }))
}

/// Line, run number and number of calls of each block.
fn pieces(document: &PublishedDocument) -> Vec<(u64, u64, usize)> {
    let piece = |block: &Block| {
        let calls = match &block.body {
            BlockBody::ToolRun(calls) => calls.len(),
            _ => 0,
        };
        let line = block.id.line();
        (line, document.runs().get(&line).copied().unwrap_or(0), calls)
    };
    document.blocks.iter().map(piece).collect()
}

#[test]
fn sync_the_size_of_a_call_is_its_size_in_the_message() {
    let block_bytes = |calls: Vec<ToolCall>| {
        let block = conversation_block_from_model(&run(1, calls));
        let delta = horizon_sync_protocol::ConversationDelta {
            upsert_blocks: vec![block],
            ..Default::default()
        };
        EnvelopePayload::ConversationDelta(delta).encoded_len()
    };
    for bytes in [0, 1, 100, 130, 5_000, 20_000] {
        for name in ["", "Edit"] {
            let mut call = call(bytes);
            call.name = name.to_owned();
            call.argument = "é".repeat(bytes / 100);
            // The first calls make the lengths around the call long enough for the next one.
            let before = vec![call_of(6_000), call_of(6_000), call_of(6_000)];
            let mut with_call = before.clone();
            with_call.push(call.clone());
            assert_eq!(
                block_bytes(with_call) - block_bytes(before),
                call_bytes(&call),
                "{bytes}"
            );
        }
    }
}

#[test]
fn sync_a_run_is_divided_above_the_size_of_one_part() {
    let half = PART_BYTES / 2;
    let whole = published(vec![run(10, vec![call_of(half), call_of(half)]), text(20)]);
    assert_eq!(pieces(&whole), [(10, 0, 2), (20, 0, 0)]);
    let over = published(vec![run(10, vec![call_of(half), call_of(half + 1)]), text(20)]);
    assert_eq!(pieces(&over), [(10, 0, 1), (11, 10, 1), (20, 0, 0)]);

    // A call that is larger than a piece is a piece by itself, and one call is never divided.
    let large = || call_of(3 * PART_BYTES);
    let small = || call_of(20);
    assert_eq!(pieces(&published(vec![run(10, vec![large()])])), [(10, 0, 1)]);
    let mixed = published(vec![run(
        10,
        vec![small(), large(), small(), small(), large(), large()],
    )]);
    assert_eq!(
        pieces(&mixed),
        [(10, 0, 1), (11, 10, 1), (12, 10, 2), (14, 10, 1), (15, 10, 1)]
    );
}

#[test]
fn sync_each_piece_stays_between_its_run_and_the_next_block() {
    let calls = |count: usize| vec![call_of(PART_BYTES); count];
    // Each call uses one row, so the next block is directly after the last call.
    let close = published(vec![run(10, calls(5)), text(15), run(16, calls(2))]);
    assert_eq!(
        pieces(&close),
        [
            (10, 0, 1),
            (11, 10, 1),
            (12, 10, 1),
            (13, 10, 1),
            (14, 10, 1),
            (15, 0, 0),
            (16, 0, 1),
            (17, 16, 1)
        ]
    );
    // No piece starts at the line of the pictures.
    let with_pictures = published(vec![run(10, calls(5)), picture(12), text(15)]);
    assert_eq!(
        pieces(&with_pictures),
        [
            (10, 0, 1),
            (11, 10, 2),
            (12, 0, 0),
            (13, 10, 1),
            (14, 10, 1),
            (15, 0, 0)
        ]
    );
    // Text ends a run. Its calls stay together when there is no line for a piece.
    let no_room = published(vec![run(10, calls(5)), text(12)]);
    assert_eq!(pieces(&no_room), [(10, 0, 1), (11, 10, 4), (12, 0, 0)]);
    let end = published(vec![run(u64::MAX - 1, calls(4))]);
    assert_eq!(pieces(&end), [(u64::MAX - 1, 0, 4)]);
    // The number 0 names no run.
    let start = published(vec![run(0, calls(4)), run(10, calls(2))]);
    assert_eq!(pieces(&start), [(0, 0, 4), (10, 0, 1), (11, 10, 1)]);
}

#[test]
fn sync_a_document_that_cannot_have_more_blocks_keeps_its_runs() {
    let long = || run(10, vec![call_of(PART_BYTES); 4]);
    let with_blocks = |count: usize| {
        let mut blocks = vec![long()];
        blocks.extend((1..count).map(|at| text(100 + at as u64)));
        published(blocks)
    };
    let most = DocumentLimits::MAX_BLOCKS;
    let full = with_blocks(most - 3);
    assert_eq!((full.blocks.len(), full.runs().len()), (most, 3));
    assert_eq!(full.validate(), Ok(()));
    let over = with_blocks(most - 2);
    assert_eq!((over.blocks.len(), over.runs().len()), (most - 2, 0));

    // Blocks that are not in the order of their lines.
    let unordered = published(vec![long(), text(5)]);
    assert_eq!(pieces(&unordered), [(10, 0, 4), (5, 0, 0)]);
}
