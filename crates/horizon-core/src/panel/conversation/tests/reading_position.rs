use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

use super::super::{ReadingPosition, ReadingTarget};
use crate::board::Board;
use crate::panel::{PanelId, PanelKind, PanelOptions};

fn paragraph(text: &str) -> Vec<Node> {
    vec![Node::Paragraph(vec![Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }])]
}

fn agent(id: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(paragraph(text)),
    }
}

fn doc(blocks: Vec<Block>, revision: u64) -> ConversationDocument {
    ConversationDocument::from_parts(true, blocks, None, revision, Vec::new())
}

fn tide_doc(first_id: u64, revision: u64) -> ConversationDocument {
    doc(
        vec![
            agent(first_id, "The tide table shifts by one hour on 25 October."),
            agent(first_id + 4, "The harbour gauge reads 1.2 m at low water."),
            agent(first_id + 9, "The pilot boat leaves at 06:40."),
        ],
        revision,
    )
}

#[test]
fn position_names_the_same_message_when_the_block_ids_are_new() {
    let before_restart = tide_doc(120, 7);
    let position = ReadingPosition::capture(&before_restart, BlockId::new(124), 0.25).expect("block is in the doc");

    // A new process numbers the lines of the terminal log from zero.
    let after_restart = tide_doc(0, 1);
    assert_eq!(
        position.resolve(&after_restart),
        Some(ReadingTarget {
            block_id: BlockId::new(4),
            fraction: 0.25,
        })
    );
}

#[test]
fn position_of_a_message_that_is_gone_resolves_to_nothing() {
    let before_restart = tide_doc(0, 1);
    let position = ReadingPosition::capture(&before_restart, BlockId::new(4), 0.5).expect("block is in the doc");

    let after_restart = doc(vec![agent(0, "The pilot boat leaves at 06:40.")], 1);
    assert_eq!(position.resolve(&after_restart), None);
    assert_eq!(
        ReadingPosition::capture(&before_restart, BlockId::new(77), 0.5),
        None,
        "a block that the document does not hold has no position"
    );
}

#[test]
fn the_message_before_selects_between_messages_with_the_same_content() {
    let repeated = "Done.";
    let before_restart = doc(
        vec![
            agent(0, "First task: read the tide table."),
            agent(3, repeated),
            agent(5, "Second task: read the harbour gauge."),
            agent(8, repeated),
            agent(10, "Third task: read the pilot plan."),
            agent(13, repeated),
        ],
        4,
    );
    let position = ReadingPosition::capture(&before_restart, BlockId::new(8), 0.0).expect("block is in the doc");

    let after_restart = doc(
        vec![
            agent(20, "First task: read the tide table."),
            agent(23, repeated),
            agent(25, "Second task: read the harbour gauge."),
            agent(28, repeated),
            agent(30, "Third task: read the pilot plan."),
            agent(33, repeated),
        ],
        1,
    );
    assert_eq!(
        position.resolve(&after_restart).map(|target| target.block_id),
        Some(BlockId::new(28))
    );

    // Without the message before it, the newest message with the content wins.
    let trimmed = doc(
        vec![agent(40, repeated), agent(42, "Other text."), agent(44, repeated)],
        1,
    );
    assert_eq!(
        position.resolve(&trimmed).map(|target| target.block_id),
        Some(BlockId::new(44))
    );
}

#[test]
fn offset_is_a_clamped_part_of_the_message_height() {
    let source = tide_doc(0, 1);
    for (given, expected) in [(-3.0, 0), (0.3334, 333), (7.0, 1000), (f32::NAN, 0)] {
        let position = ReadingPosition::capture(&source, BlockId::new(0), given).expect("block is in the doc");
        assert_eq!(position.offset, expected, "offset for {given}");
    }
}

#[test]
fn saved_position_holds_fingerprints_and_no_message_text() {
    let source = tide_doc(0, 1);
    let position = ReadingPosition::capture(&source, BlockId::new(4), 0.5).expect("block is in the doc");
    let yaml = serde_yaml::to_string(&position).expect("serialize position");
    assert!(!yaml.contains("harbour"), "saved position leaked message text: {yaml}");
    let loaded: ReadingPosition = serde_yaml::from_str(&yaml).expect("deserialize position");
    assert_eq!(loaded, position);
}

#[test]
fn long_messages_that_differ_after_the_byte_limit_still_resolve() {
    let long = "tide ".repeat(40_000);
    let source = doc(vec![agent(0, "Start."), agent(2, &long)], 1);
    let position = ReadingPosition::capture(&source, BlockId::new(2), 1.0).expect("block is in the doc");
    let later = doc(vec![agent(10, "Start."), agent(12, &long)], 1);
    assert_eq!(
        position.resolve(&later).map(|target| target.block_id),
        Some(BlockId::new(12))
    );
}

fn board_with_saved_position(position: ReadingPosition) -> (Board, PanelId) {
    let mut board = Board::new();
    let workspace = board.create_workspace("tide-pool");
    let panel = board
        .create_panel(
            PanelOptions {
                name: Some("Claude Code".to_string()),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "sleep 30".to_string()],
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("spawn agent panel");
    board
        .panel_mut(panel)
        .expect("agent panel")
        .restore_reading_position(Some(position));
    (board, panel)
}

#[test]
fn saved_position_is_given_one_time_when_the_program_ran_on() {
    let shown = tide_doc(0, 1);
    let position = ReadingPosition::capture(&tide_doc(300, 9), BlockId::new(304), 0.5).expect("block is in the doc");
    let (mut board, id) = board_with_saved_position(position);
    let panel = board.panel_mut(id).expect("agent panel");
    panel
        .terminal_mut()
        .expect("terminal panel")
        .mark_kept_through_restart();

    assert_eq!(panel.conversation_reading_position(), Some(position));
    assert_eq!(
        panel.take_restored_reading_target(&doc(Vec::new(), 1)),
        None,
        "a conversation with no message yet does not use the saved position"
    );
    assert_eq!(panel.conversation_reading_position(), Some(position));
    assert_eq!(
        panel.take_restored_reading_target(&shown),
        Some(ReadingTarget {
            block_id: BlockId::new(4),
            fraction: 0.5,
        })
    );
    assert_eq!(panel.take_restored_reading_target(&shown), None, "given one time only");
    assert_eq!(panel.conversation_reading_position(), None);
    board.shutdown_terminal_panels();
}

#[test]
fn saved_position_is_dropped_for_a_new_program() {
    let shown = tide_doc(0, 1);
    let position = ReadingPosition::capture(&shown, BlockId::new(4), 0.5).expect("block is in the doc");
    let (mut board, id) = board_with_saved_position(position);
    let panel = board.panel_mut(id).expect("agent panel");

    assert_eq!(panel.take_restored_reading_target(&shown), None);
    assert_eq!(
        panel.conversation_reading_position(),
        None,
        "a new program does not keep the saved position"
    );
    board.shutdown_terminal_panels();
}

#[test]
fn saved_position_is_dropped_when_the_message_is_gone() {
    let position = ReadingPosition::capture(&tide_doc(0, 1), BlockId::new(4), 0.5).expect("block is in the doc");
    let (mut board, id) = board_with_saved_position(position);
    let panel = board.panel_mut(id).expect("agent panel");
    panel
        .terminal_mut()
        .expect("terminal panel")
        .mark_kept_through_restart();

    let shown = doc(vec![agent(0, "Only a new message.")], 1);
    assert_eq!(panel.take_restored_reading_target(&shown), None);
    assert_eq!(panel.conversation_reading_position(), None);
    board.shutdown_terminal_panels();
}

#[test]
fn view_position_replaces_itself_and_clears_at_the_live_tail() {
    let shown = tide_doc(0, 3);
    let (mut board, id) = {
        let mut board = Board::new();
        let workspace = board.create_workspace("tide-pool");
        let panel = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some("/bin/sh".to_string()),
                    args: vec!["-c".to_string(), "sleep 30".to_string()],
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("spawn agent panel");
        (board, panel)
    };
    let panel = board.panel_mut(id).expect("agent panel");

    panel.record_conversation_reading_position(&shown, Some((BlockId::new(4), 0.2)));
    let first = panel.conversation_reading_position().expect("position off the tail");
    assert_eq!(first.offset, 200);
    panel.record_conversation_reading_position(&shown, Some((BlockId::new(4), 0.8)));
    let moved = panel.conversation_reading_position().expect("position off the tail");
    assert_eq!(
        (moved.message, moved.before, moved.offset),
        (first.message, first.before, 800)
    );
    panel.record_conversation_reading_position(&shown, Some((BlockId::new(9), 0.0)));
    assert_ne!(
        panel.conversation_reading_position().map(|position| position.message),
        Some(first.message)
    );
    panel.record_conversation_reading_position(&shown, None);
    assert_eq!(panel.conversation_reading_position(), None);
    board.shutdown_terminal_panels();
}

#[test]
fn the_same_exchange_in_two_places_keeps_its_neighbours_when_line_numbers_change() {
    fn question(id: u64) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Person(paragraph("Read the tide.")),
        }
    }
    fn exchange(first: u64) -> ConversationDocument {
        doc(
            vec![
                agent(first, "Morning"),
                question(first + 1),
                agent(first + 2, "High water."),
                agent(first + 3, "Evening"),
                question(first + 4),
                agent(first + 5, "High water."),
                agent(first + 6, "Tomorrow"),
            ],
            1,
        )
    }

    let original = exchange(120);
    let replay = exchange(1);
    for line in [1, 2, 4, 5] {
        let saved = ReadingPosition::capture(&original, BlockId::new(120 + line), 0.5).expect("reply");
        assert_eq!(
            saved.resolve(&replay),
            Some(ReadingTarget {
                block_id: BlockId::new(1 + line),
                fraction: 0.5,
            })
        );
    }
}

#[test]
fn the_streaming_reply_after_a_saved_question_does_not_delay_restoration() {
    fn exchange(first: u64, reply: &str) -> ConversationDocument {
        doc(
            vec![
                agent(first, "Morning"),
                agent(first + 1, "The tide is low."),
                Block {
                    id: BlockId::new(first + 2),
                    body: BlockBody::Person(paragraph("When is the next ferry?")),
                },
                agent(first + 3, reply),
            ],
            1,
        )
    }

    let partial = exchange(100, "It leaves at");
    let saved = ReadingPosition::capture(&partial, BlockId::new(102), 0.5).expect("question above a live reply");
    let mut resumed = exchange(200, "It leaves at noon.");
    let target = Some(ReadingTarget {
        block_id: BlockId::new(202),
        fraction: 0.5,
    });
    assert_eq!(saved.resolve_loaded(&resumed, true), target);
    resumed.blocks.push(agent(204, "The next day"));
    assert_eq!(saved.resolve_loaded(&resumed, true), target);
    assert_eq!(saved.after, 0);

    // Once another block follows it, the same reply can distinguish two copies.
    let settled = ReadingPosition::capture(&resumed, BlockId::new(202), 0.5).expect("question above a settled reply");
    assert_ne!(settled.after, 0);
    assert_eq!(settled.resolve_loaded(&partial, true), None);
}

#[test]
fn the_first_loaded_block_restores_before_the_predecessor_page_arrives() {
    // The mirror stopped at the first loaded reply and disconnected during prefetch.
    let page = doc(vec![agent(1, "Tide"), agent(2, "West"), agent(3, "Tomorrow")], 1);
    let saved = ReadingPosition::capture(&page, BlockId::new(1), 0.5).expect("top of the page");
    assert_eq!(saved.before, 0);
    let mut resumed = doc(
        vec![
            agent(30, "Monday"),
            agent(31, "Tide"),
            agent(32, "West"),
            agent(33, "Tuesday"),
            agent(34, "Tide"),
            agent(35, "East"),
        ],
        2,
    );
    let target = Some(ReadingTarget {
        block_id: BlockId::new(31),
        fraction: 0.5,
    });
    let newer = doc(resumed.blocks[3..].to_vec(), 2);
    assert_eq!(saved.resolve_loaded(&newer, true), None);
    assert_eq!(saved.resolve_loaded(&resumed, true), target);
    // Finishing the last page must not change the choice of copy.
    assert_eq!(saved.resolve_loaded(&resumed, false), target);

    // At the known history start, a real first block still breaks a tie.
    resumed.blocks.splice(0..0, page.blocks);
    assert_eq!(saved.resolve(&resumed).expect("first reply").block_id, BlockId::new(1));
}

#[test]
fn older_saved_positions_and_truncated_neighbours_still_resolve() {
    let repeated = vec![agent(1, "Ask"), agent(2, "Done")];
    let mut both = vec![agent(0, "Start")];
    both.extend(repeated.clone());
    both.extend([agent(3, "Next"), agent(4, "Ask"), agent(5, "Done")]);
    let history = doc(both, 1);
    let saved = ReadingPosition::capture(&history, BlockId::new(2), 0.5).expect("first pair");
    let old = format!("message: {}\nbefore: {}\noffset: 500", saved.message, saved.before);
    let legacy: ReadingPosition = serde_yaml::from_str(&old).expect("position from an older build");
    assert_eq!(legacy.resolve(&history).expect("newest pair").block_id, BlockId::new(5));
    let cut = doc(repeated, 2);
    assert_eq!(saved.resolve_loaded(&cut, true), None);
    assert_eq!(saved.resolve_loaded(&cut, false), legacy.resolve(&cut));
}

#[test]
fn either_neighbour_can_distinguish_an_otherwise_repeated_exchange() {
    for (before, after) in [("Second", "Tide"), ("First", "Clouds")] {
        let history = doc(
            vec![
                agent(0, "First"),
                agent(1, "Ask"),
                agent(2, "Done"),
                agent(3, "Tide"),
                agent(4, before),
                agent(5, "Ask"),
                agent(6, "Done"),
                agent(7, after),
            ],
            1,
        );
        let position = ReadingPosition::capture(&history, BlockId::new(2), 0.5).expect("earlier reply");
        let tail = doc(history.blocks[4..].to_vec(), 2);
        assert!(position.resolve_loaded(&tail, true).is_none());
        assert_eq!(position.resolve(&history).expect("match").block_id, BlockId::new(2));
    }
}

#[test]
fn a_match_with_a_neighbour_outside_the_part_is_undecided() {
    let texts = ["Tide table.", "Harbour gauge.", "Done.", "Pilot plan.", "Return ferry."];
    let blocks: Vec<Block> = (0..).zip(texts).map(|(id, text)| agent(id, text)).collect();
    let whole = doc(blocks.clone(), 1);
    let position = ReadingPosition::capture(&whole, BlockId::new(2), 0.5).expect("block is in the doc");
    let undecided = |part: &[Block]| position.undecided_matches(part).collect::<Vec<_>>();

    assert!(undecided(&blocks).is_empty(), "all neighbours are in the part");
    assert_eq!(undecided(&blocks[2..]), [0], "both messages above are missing");
    assert_eq!(undecided(&blocks[1..]), [1], "one message above is missing");
    assert_eq!(undecided(&blocks[..3]), [2], "the message below is missing");
    assert_eq!(undecided(&blocks[2..3]), [0]);
    assert!(undecided(&blocks[3..]).is_empty(), "the message is not in the part");
    assert!(undecided(&[]).is_empty());

    let other = agent(9, "Second gauge.");
    let copy = [blocks[2].clone(), other.clone()];
    assert!(undecided(&copy).is_empty(), "a different message below proves a copy");
    let copy = [other, blocks[2].clone(), blocks[3].clone()];
    assert!(undecided(&copy).is_empty(), "a different message above proves a copy");
}
