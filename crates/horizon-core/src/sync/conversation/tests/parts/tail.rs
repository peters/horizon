//! A device that asks for only the end of a conversation (SYNC-244): what it shows is always the
//! end of what a device with the complete document shows.

use horizon_conversation::ToolCall;
use horizon_sync_protocol::{
    AssembledConversationHistoryPage, ConversationHistoryOutcome, ConversationHistoryPageReassembler,
    ConversationHistoryRequest, ConversationTail,
};

use super::*;
use crate::sync::conversation::receiver::RemoteConversationStatus;

const COMPLETE: u64 = 8;
const TAIL_BYTES: u32 = 4 * 1024;

fn tail(max_bytes: u32, first_line: u64) -> ConversationTail {
    ConversationTail { max_bytes, first_line }
}

fn first_line(mirror: &RemoteConversationState) -> u64 {
    shown(mirror).blocks.first().expect("a block").id.line()
}

fn run(id: u64, calls: std::ops::Range<usize>) -> Block {
    let call = |n| ToolCall {
        name: "Bash".to_owned(),
        argument: format!("step {n} {}", "x".repeat(400)),
        preview: Vec::new(),
    };
    Block {
        id: BlockId::new(id),
        body: BlockBody::ToolRun(calls.map(call).collect()),
    }
}

/// `file_block` without its text.
fn picture(id: u64) -> Block {
    let mut block = file_block(id, "chart.pdf", 0);
    if let BlockBody::Agent(nodes) = &mut block.body {
        nodes.remove(0);
    }
    block
}

impl Home {
    fn subscribe_tail(&mut self, device: u64, cursor: (u64, u64), tail: ConversationTail) {
        self.subscribe(device, cursor);
        self.publisher.set_tail_synthetic("p1", device, cursor, tail);
    }

    fn connect_tail(&mut self, device: u64, max_bytes: u32) -> RemoteConversationState {
        self.subscribe_tail(device, (0, 0), tail(max_bytes, 0));
        let messages = self.step();
        assert!(matches!(messages.first(), Some(EnvelopePayload::ConversationFull(_))));
        mirror_after(&messages)
    }

    fn page(&mut self, before_line: u64) -> AssembledConversationHistoryPage {
        let request = ConversationHistoryRequest {
            node_id: NODE_ID.into(),
            panel_id: "p1".into(),
            subscriber_id: DEVICE,
            request_id: before_line,
            stream_epoch: self.publisher.panel_stream_epoch("p1").expect("a panel"),
            before_line,
        };
        let messages = self.publisher.handle_history_request(NODE_ID, &request);
        let mut reassembler = ConversationHistoryPageReassembler::new();
        let mut pages = messages.into_iter().filter_map(|message| match message {
            EnvelopePayload::ConversationHistoryPage(page) => reassembler.push(page).expect("a valid page"),
            other => panic!("not a page: {other:?}"),
        });
        pages.next().expect("the page comes at once")
    }

    /// The messages of the next step for each of the two devices.
    fn step_for_both(&mut self) -> (Vec<EnvelopePayload>, Vec<EnvelopePayload>) {
        self.step()
            .into_iter()
            .partition(|message| payload_panel_and_sub(message).is_some_and(|(_, device)| device == DEVICE))
    }
}

/// `short` shows the blocks of `complete` from `line` on, and the same end of the conversation.
fn assert_end_of(short: &ConversationDocument, complete: &ConversationDocument, line: u64) {
    let end: Vec<Block> = (complete.blocks.iter())
        .filter(|block| block.id.line() >= line)
        .cloned()
        .collect();
    let expected = ConversationDocument {
        blocks: end,
        ..complete.clone()
    };
    assert_eq!(*short, expected);
}

#[test]
fn sync_tail_first_visit_gets_the_newest_blocks_and_the_same_end() {
    let blocks: Vec<Block> = (1..=100).map(|at| block_of(10 * at, "text", 1_000)).collect();
    let mut new = document(1, blocks);
    new.queued_previews = vec!["next".to_owned()];
    let mut home = Home::new(new.clone());
    home.subscribe(COMPLETE, (0, 0));
    home.subscribe_tail(DEVICE, (0, 0), tail(TAIL_BYTES, 0));
    let (short, complete) = home.step_for_both();
    let bytes = |messages: &[EnvelopePayload]| messages.iter().map(EnvelopePayload::encoded_len).sum::<usize>();
    assert!(bytes(&complete) > 100_000);
    assert!(bytes(&short) < TAIL_BYTES as usize + 512, "{} bytes", bytes(&short));

    let EnvelopePayload::ConversationFull(full) = &short[0] else {
        panic!("not a document")
    };
    // The 970 rows above line 980 are older rows for this device.
    assert_eq!((full.has_more_above, full.unloaded_older_rows), (true, 970));
    let mirror = mirror_after(&short);
    assert_eq!(first_line(&mirror), 980);
    assert_end_of(&shown(&mirror), &new, 980);
    assert_eq!(*shown(&mirror_after(&complete)), new);
}

#[test]
fn sync_tail_that_fits_is_the_complete_document() {
    let mut home = Home::new(document(1, (1..=3).map(|at| block_of(10 * at, "text", 100)).collect()));
    let complete = home.full(COMPLETE);
    home.subscribe_tail(DEVICE, (0, 0), tail(TAIL_BYTES, 0));
    let short = home.step();
    assert_eq!(*shown(&mirror_after(&short)), *shown(&mirror_after(&complete)));
    assert!(matches!(&short[0], EnvelopePayload::ConversationFull(full) if !full.has_more_above));

    // Nothing is left out, so the device also gets a block that comes above the others.
    home.show(document(2, vec![block_of(5, "early", 10), block_of(10, "text", 100)]));
    let mut mirror = mirror_after(&short);
    apply(&mut mirror, home.step_for_both().0);
    assert_eq!(first_line(&mirror), 5);
}

#[test]
fn sync_tail_has_at_least_one_block_and_never_a_part_of_a_run() {
    let mut home = Home::new(document(
        1,
        vec![block_of(10, "old", 100), block_of(20, "large", 20_000)],
    ));
    assert_eq!(first_line(&home.connect_tail(DEVICE, 0)), 20);

    // The run of 60 calls goes in pieces. A tail that starts inside it starts below it instead.
    let blocks = vec![block_of(10, "old", 100), run(100, 0..60), block_of(300, "new", 100)];
    let mut home = Home::new(document(1, blocks.clone()));
    assert_eq!(first_line(&home.connect_tail(DEVICE, 12_000)), 300);

    // Without a block below the run, the device gets all of the run.
    let mut home = Home::new(document(1, blocks[..2].to_vec()));
    let RemoteConversationStatus::Document(view) = home.connect_tail(DEVICE, 12_000).snapshot().status else {
        panic!("no document");
    };
    assert_eq!(view.blocks, [run(100, 0..60)]);
}

#[test]
fn sync_tail_follows_each_change_like_the_end_of_the_complete_document() {
    let mut rng = Rng(0x7A11);
    let (mut left_out_changes, mut divided) = (0, 0);
    for _ in 0..40 {
        let mut blocks: Vec<Block> = (1..=40)
            .map(|at| block_of(1_000 * at, "start", rng.gen_range(600)))
            .collect();
        blocks[5] = run(6_000, 0..rng.gen_range(80) + 1);
        let mut home = Home::new(document(1, blocks.clone()));
        let mut complete = home.connect(COMPLETE);
        let mut short = home.connect_tail(DEVICE, TAIL_BYTES);
        let start = first_line(&short);
        assert!(start > 1_000);
        for revision in 2..12 {
            // Change some blocks anywhere, remove one, and add some at the end.
            for _ in 0..rng.gen_range(6) {
                let at = rng.gen_range(blocks.len());
                left_out_changes += usize::from(blocks[at].id.line() < start);
                blocks[at] = block_of(
                    blocks[at].id.line(),
                    &format!("change {revision}"),
                    rng.gen_range(2_500),
                );
            }
            if rng.gen_range(3) == 0 {
                blocks.remove(rng.gen_range(blocks.len() - 1));
            }
            for _ in 0..rng.gen_range(12) {
                let line = blocks.last().expect("a block").id.line() + 1_000;
                blocks.push(block_of(line, "new", rng.gen_range(2_500)));
            }
            home.show(document(revision, blocks.clone()));
            let (to_short, to_complete) = home.step_for_both();
            assert_eq!(to_short.len(), to_complete.len(), "one message for each revision");
            divided += usize::from(to_short.len() > 1);
            for (part, complete_part) in to_short.into_iter().zip(to_complete) {
                apply(&mut short, [part]);
                apply(&mut complete, [complete_part]);
                assert_end_of(&shown(&short), &shown(&complete), start);
            }
        }
    }
    assert!(left_out_changes > 100 && divided > 100, "{left_out_changes} {divided}");
}

#[test]
fn sync_tail_continues_from_its_cursor_and_first_line() {
    let blocks: Vec<Block> = (1..=60).map(|at| block_of(10 * at, "text", 1_000)).collect();
    let mut home = Home::new(document(1, blocks.clone()));
    let mut mirror = home.connect_tail(DEVICE, TAIL_BYTES);
    let start = first_line(&mirror);
    home.unsubscribe(DEVICE);
    let mut changed = blocks.clone();
    changed[0] = block_of(10, "left out", 1_000);
    changed.push(block_of(610, "new", 100));
    home.show(document(2, changed.clone()));
    home.subscribe_tail(DEVICE, cursor(&mirror), tail(TAIL_BYTES, start));
    let messages = home.step();
    assert_eq!(messages.len(), 1);
    assert_eq!(delta(&messages[0]).upsert_blocks.len(), 1, "not the left out block");
    apply(&mut mirror, messages);
    assert_eq!(first_line(&mirror), start);
    assert_eq!(shown(&mirror).blocks.last(), changed.last());
}

#[test]
fn sync_tail_starts_at_a_new_line_after_a_return_without_a_base_and_keeps_it_after_a_lost_message() {
    let mut blocks: Vec<Block> = (1..=60).map(|at| block_of(10 * at, "text", 1_000)).collect();
    let mut home = Home::new(document(1, blocks.clone()));
    let mirror = home.connect_tail(DEVICE, TAIL_BYTES);
    let start = first_line(&mirror);
    blocks.extend((61..=90).map(|at| block_of(10 * at, "new", 1_000)));
    home.show(document(2, blocks));
    let _ = home.step();

    // The hub lost a message and asks for a full document. The device can show pages above `start`.
    home.publisher.handle_resync(
        NODE_ID,
        &ConversationResync {
            node_id: NODE_ID.into(),
            panel_id: "p1".into(),
            subscriber_id: DEVICE,
            ..ConversationResync::default()
        },
    );
    assert_eq!(first_line(&mirror_after(&home.step())), start);

    // The home does not have the revision of this cursor.
    let unknown = (mirror.stream_epoch(), 9_999);
    home.subscribe_tail(DEVICE, unknown, tail(TAIL_BYTES, start));
    let returned = mirror_after(&home.step());
    assert!(first_line(&returned) > start + 200);
}

#[test]
fn sync_tail_gets_a_new_document_when_no_block_is_left_or_the_epoch_ends() {
    let blocks: Vec<Block> = (1..=60).map(|at| block_of(10 * at, "text", 1_000)).collect();
    let mut home = Home::new(document(1, blocks.clone()));
    let _ = home.connect_tail(DEVICE, TAIL_BYTES);
    home.show(document(2, blocks[..30].to_vec()));
    let messages = home.step();
    assert!(matches!(messages[0], EnvelopePayload::ConversationFull(_)));
    assert_eq!(first_line(&mirror_after(&messages)), 280);

    home.publisher.reset_panel_chain_synthetic("p1");
    home.show(document(1, blocks[..10].to_vec()));
    assert_eq!(first_line(&mirror_after(&home.step())), 80);
}

/// The picture of call 30 is between two pieces of the run.
#[test]
fn sync_tail_of_each_size_has_all_or_nothing_of_a_run_with_a_picture() {
    let above = vec![block_of(10, "old", 100), run(100, 0..60), picture(130)];
    let mut below = above.clone();
    below.extend([block_of(300, "below", 100), block_of(400, "new", 3_000)]);
    for (blocks, lines) in [(above, vec![10, 100]), (below, vec![10, 100, 300, 400])] {
        let mut home = Home::new(document(1, blocks.clone()));
        let pieces = shown(&home.connect(COMPLETE)).blocks.clone();
        assert!(pieces.iter().any(|block| (131..200).contains(&block.id.line())));
        let mut starts = Vec::new();
        for max_bytes in (0..40_000).step_by(250) {
            let first = first_line(&home.connect_tail(DEVICE, max_bytes));
            starts.push(first);
            let mut before_line = first;
            let mut all: Vec<Block> = blocks
                .iter()
                .filter(|block| block.id.line() >= first)
                .cloned()
                .collect();
            while before_line > 10 {
                let page = home.page(before_line);
                assert_eq!(page.outcome, ConversationHistoryOutcome::Ok);
                before_line = page.blocks[0].id.line();
                all.splice(0..0, page.blocks);
            }
            assert_eq!(all, blocks, "{max_bytes} bytes");
        }
        starts.sort_unstable();
        starts.dedup();
        assert_eq!(starts, lines);
    }
}

#[test]
fn sync_tail_page_has_a_long_run_as_one_block() {
    let blocks = vec![
        block_of(10, "old", 100),
        run(100, 0..60),
        block_of(300, "below", 100),
        block_of(400, "new", 4_000),
    ];
    let mut home = Home::new(document(1, blocks.clone()));
    let mirror = home.connect_tail(DEVICE, TAIL_BYTES);
    assert_eq!(first_line(&mirror), 400);

    let page = home.page(400);
    assert_eq!(
        (page.outcome, page.has_more_above),
        (ConversationHistoryOutcome::Ok, true)
    );
    assert_eq!(page.blocks, blocks[2..3], "the run does not fit below the size");
    let page = home.page(300);
    assert_eq!(
        (page.outcome, page.has_more_above),
        (ConversationHistoryOutcome::Ok, true)
    );
    assert_eq!(page.blocks, blocks[1..2], "a page has at least one block");
    let page = home.page(100);
    assert_eq!(
        (page.outcome, page.has_more_above),
        (ConversationHistoryOutcome::Ok, false)
    );
    assert_eq!(page.blocks, blocks[..1]);
}
