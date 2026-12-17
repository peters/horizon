//! Codex 0.178 in a terminal with a color theme (CONV-127). The live
//! status, its detail, the queued count and the empty input field must
//! not stay in the reply.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, Block, BlockBody, ConversationDocument, IncrementalDocumentBuilder};

const WORKING: &str = include_str!("fixtures/codex-themed-working.txt");
const WORKING_RULE: &str = include_str!("fixtures/codex-themed-working-rule.txt");
const WORKING_DETAIL: &str = include_str!("fixtures/codex-themed-working-detail.txt");
const QUEUE: &str = include_str!("fixtures/codex-themed-queue.txt");
const QUEUE_DETAIL: &str = include_str!("fixtures/codex-themed-queue-detail.txt");
const ALL: [&str; 5] = [WORKING, WORKING_RULE, WORKING_DETAIL, QUEUE, QUEUE_DETAIL];
const NOTICE: &str = "3 questions waiting. Use Shift+Left in Terminal.";
const THEMED_KEY: &str = "\x1b[0;1;38;2;224;230;241m";
const LIVE_TEXT: [&str; 6] = [
    "esc to interrupt",
    "/bin/bash",
    "Queued follow-up inputs",
    "shift+←",
    "Ask Codex to do anything",
    "for shortcuts",
];

fn read(screen: &str) -> ConversationDocument {
    build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    )
}

fn text(doc: &ConversationDocument) -> String {
    format!("{:?}", doc.blocks)
}

fn reply_blocks(doc: &ConversationDocument) -> &[Block] {
    match doc.blocks.last().map(|b| &b.body) {
        Some(BlockBody::Divider(_)) => &doc.blocks[..doc.blocks.len() - 1],
        _ => &doc.blocks,
    }
}

#[test]
fn codex_themed_live_tail_leaves_only_the_reply() {
    let reference = read(WORKING);
    assert_eq!(reference.blocks.len(), 3, "{reference:?}");
    assert!(matches!(reference.blocks[0].body, BlockBody::Person(_)));
    assert!(matches!(reference.blocks[1].body, BlockBody::Agent(_)));
    assert!(text(&reference).contains("level 3"));
    for screen in ALL {
        let doc = read(screen);
        assert_eq!(doc.validate(), Ok(()));
        assert!(doc.permission_prompt.is_none());
        assert_eq!(reply_blocks(&doc), reference.blocks, "{doc:?}");
        for live in LIVE_TEXT {
            assert!(!text(&doc).contains(live), "{live:?} in {doc:?}");
        }
    }
}

#[test]
fn codex_themed_live_status_stays_the_status() {
    for (screen, label) in [
        (WORKING, "Working (6m 13s • esc to interrupt)"),
        (WORKING_RULE, "Working (6m 13s • esc to interrupt)"),
        (
            WORKING_DETAIL,
            "Reviewing the sample tide request for the north pier (9h 02m 51s • esc to interrupt)",
        ),
        (
            QUEUE,
            "Reviewing the sample tide request for the north pier (9h 02m 51s • esc to interrupt)",
        ),
        (
            QUEUE_DETAIL,
            "Reviewing the sample tide request for the north pier (9h 02m 51s • esc to interrupt)",
        ),
    ] {
        let status = read(screen).status.expect("status");
        assert_eq!(status.text, label);
        assert!(status.is_active_work());
    }
}

#[test]
fn codex_themed_count_only_queue_points_to_terminal() {
    for screen in [QUEUE, QUEUE_DETAIL] {
        let doc = read(screen);
        let last = doc.blocks.last().expect("notice");
        assert_eq!(last.body, BlockBody::Divider(NOTICE.to_owned()), "{doc:?}");
        assert!(!doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Question(_))));
        // Any count of questions gives the same notice.
        for count in ["1 question", "12 questions"] {
            let changed = read(&screen.replace("3 questions", count));
            let notice = format!("{count} waiting. Use Shift+Left in Terminal.");
            assert_eq!(
                changed.blocks.last().map(|b| &b.body),
                Some(&BlockBody::Divider(notice))
            );
            assert_eq!(changed.blocks.last().map(|b| b.id), Some(last.id));
        }
    }
}

#[test]
fn codex_themed_updates_match_a_full_read_while_output_grows() {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for screen in [WORKING, QUEUE, QUEUE_DETAIL, WORKING_DETAIL] {
        for extra in ["", "  └ level 4\n", "  └ level 4\n  └ level 5\n"] {
            let grown = screen.replace("level 3\n", &format!("level 3\n{extra}"));
            let input = TerminalLines::from_raw_lines(0, grown.lines());
            let doc = build(AgentKind::Codex, &input, previous.as_ref());
            assert_eq!(builder.build(&input), &doc);
            assert_eq!(doc.blocks, read(&grown).blocks);
            assert!(!text(&doc).contains("esc to interrupt"));
            previous = Some(doc);
        }
    }
}

#[test]
fn codex_themed_rows_need_program_styles() {
    for (screen, change) in [
        // A chromatic key is not the program's own key.
        (QUEUE, THEMED_KEY.replace("224;230;241", "99;168;248")),
        // A key without bold is plain text.
        (QUEUE, THEMED_KEY.replace("0;1;", "0;")),
    ] {
        let changed = screen.replace(THEMED_KEY, &change);
        let doc = read(&changed);
        assert!(
            !doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Divider(_))),
            "{change:?}"
        );
        assert!(text(&doc).contains("shift+←"), "{doc:?}");
    }
    // A detail row that is not dim stays in the reply.
    let plain = WORKING_DETAIL.replace("\x1b[0;2m  └ /bin", "  └ /bin");
    assert_ne!(plain, WORKING_DETAIL);
    assert!(text(&read(&plain)).contains("/bin/bash"));
}
