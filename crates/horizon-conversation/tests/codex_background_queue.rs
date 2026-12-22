//! Codex 0.178 adds its background terminals to the live status (CONV-127).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder};

const PREVIEWS: &str = include_str!("fixtures/codex-background-queue-previews.txt");
const STATUS: &str = include_str!("fixtures/codex-background-queue-status.txt");
const NOTE: &str = " · 1 background terminal running · /ps to view · /stop to close";

fn lines(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(0, screen.lines())
}

fn read(screen: &str) -> ConversationDocument {
    build(AgentKind::Codex, &lines(screen), None)
}

fn has_card_or_notice(doc: &ConversationDocument) -> bool {
    doc.blocks
        .iter()
        .any(|b| matches!(&b.body, BlockBody::Question(_) | BlockBody::QuestionsWaiting(_)))
}

#[test]
fn codex_queue_background_note_keeps_the_waiting_card() {
    assert!(PREVIEWS.contains(NOTE));
    let doc = read(PREVIEWS);
    assert_eq!(doc.validate(), Ok(()));
    let BlockBody::Question(card) = &doc.blocks.last().expect("card").body else {
        panic!("expected a waiting card in {doc:?}");
    };
    assert_eq!(card.title, "The agent asks 2 questions");
    let titles: Vec<_> = card.tabs.iter().map(|tab| tab.title.as_str()).collect();
    assert_eq!(titles, ["Which fruit?", "Which drink?"]);
    assert_eq!(card.prompt.as_deref(), Some("14s remaining"));
    assert_eq!(card.cursor, None, "a queued question takes no keys");
    assert!(
        doc.status
            .as_ref()
            .is_some_and(horizon_conversation::StatusLine::is_active_work)
            && doc.permission_prompt.is_none()
    );

    // The note changes nothing that the earlier layout gave.
    for note in [
        "",
        " · 2 background terminals running · /ps to view · /stop to close",
        " · 1 background terminal running · /ps to view · /stop to …",
        " · 1 background terminal running · /ps to v…",
        " · 3 background termi…",
    ] {
        assert_eq!(read(&PREVIEWS.replace(NOTE, note)).blocks, doc.blocks, "{note:?}");
    }
}

#[test]
fn codex_queue_background_note_keeps_the_terminal_notice() {
    assert!(STATUS.contains(NOTE));
    let doc = read(STATUS);
    assert_eq!(doc.validate(), Ok(()));
    let last = &doc.blocks.last().expect("notice").body;
    assert_eq!(last, &BlockBody::QuestionsWaiting(2), "{doc:?}");
    assert_eq!(
        horizon_conversation::questions_waiting_label(2),
        "2 questions waiting. Use Shift+Left in Terminal."
    );
    assert!(!doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Question(_))));
    assert_eq!(read(&STATUS.replace(NOTE, "")).blocks, doc.blocks);
}

#[test]
fn codex_queue_background_note_must_match_exactly() {
    for screen in [PREVIEWS, STATUS] {
        for note in [
            " · 1 background terminals running · /ps to view · /stop to close",
            " · 2 background terminal running · /ps to view · /stop to close",
            " · 0 background terminals running · /ps to view · /stop to close",
            " · 01 background terminal running · /ps to view · /stop to close",
            " · 1 background terminal running · /ps to view · /stop to close twice",
            " · 1 background terminal running · /ps to view · /stop to close · /x",
            " · 1 background terminal running · /ps to vi…x",
            " · 1 background terminal stopped · /ps to view · /stop to close",
            " · background terminal running · /ps to view · /stop to close",
            " · …",
            " ·",
        ] {
            let changed = screen.replace(NOTE, note);
            assert!(!has_card_or_notice(&read(&changed)), "{note:?}");
        }
    }
}

#[test]
fn codex_queue_background_note_updates_match_a_full_read() {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for screen in [PREVIEWS, STATUS, PREVIEWS] {
        let input = lines(screen);
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert!(has_card_or_notice(&full));
        previous = Some(full);
    }
}

#[test]
fn codex_queue_allows_one_empty_row_above_the_input_box() {
    const GAP: &str = "to answer\x1b[0m\n\n";
    for screen in [PREVIEWS, STATUS] {
        assert!(screen.contains(GAP));
        let doc = read(screen);
        assert!(has_card_or_notice(&doc));
        // The 0.177 layout has no gap. It gives the same blocks.
        assert_eq!(read(&screen.replace(GAP, "to answer\x1b[0m\n")).blocks, doc.blocks);
        for row in ["\n\n", " x\n", "\x1b]8;;https://example.com\x1b\\ \x1b]8;;\x1b\\\n"] {
            let changed = screen.replace(GAP, &format!("to answer\x1b[0m\n{row}"));
            assert!(!has_card_or_notice(&read(&changed)), "{row:?}");
        }
    }
}
