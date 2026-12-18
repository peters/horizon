//! Codex 0.178 can compact its context while a question waits (CONV-127).
//! The status then has a second, dim row: `  └ Making room to continue.`

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder};

const PREVIEWS: &str = include_str!("fixtures/codex-compaction-queue-previews.txt");
const HIDDEN: &str = include_str!("fixtures/codex-compaction-queue-hidden.txt");
const DETAIL: &str = "\x1b[2m  └ Making room to continue.\x1b[0m\n";

fn lines(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(0, screen.lines())
}

fn read(screen: &str) -> ConversationDocument {
    build(AgentKind::Codex, &lines(screen), None)
}

fn has_card_or_notice(doc: &ConversationDocument) -> bool {
    doc.blocks.iter().any(|b| match &b.body {
        BlockBody::Question(_) => true,
        BlockBody::QuestionsWaiting(count) => *count == 1,
        _ => false,
    })
}

/// No live control may stay in the reply as text.
fn assert_no_live_rows(doc: &ConversationDocument) {
    let text = format!("{:?}", doc.blocks);
    for row in [
        "Compacting context",
        "Making room",
        "Queued follow-up",
        "shift+←",
        "Ask Codex",
    ] {
        assert!(!text.contains(row), "{row:?} in {doc:?}");
    }
}

/// The capture with the rows between the preview and the status removed:
/// Codex can start to compact directly after it asks.
fn adjacent() -> String {
    let rows: Vec<&str> = PREVIEWS.lines().collect();
    let pear = rows.iter().position(|row| row.ends_with("Pear")).expect("choice");
    let status = rows
        .iter()
        .position(|row| row.contains("Compacting context"))
        .expect("status");
    assert!(rows[pear + 1].is_empty());
    let mut screen = [&rows[..pear + 2], &rows[status..]].concat().join("\n");
    screen.push('\n');
    screen
}

#[test]
fn codex_compaction_above_the_queue_keeps_the_waiting_card() {
    let screen = adjacent();
    assert!(screen.contains(DETAIL));
    let doc = read(&screen);
    assert_eq!(doc.validate(), Ok(()));
    let BlockBody::Question(card) = &doc.blocks.last().expect("card").body else {
        panic!("expected a waiting card in {doc:?}");
    };
    assert_eq!(card.title, "The agent asks 1 question");
    let titles: Vec<_> = card.tabs.iter().map(|tab| tab.title.as_str()).collect();
    assert_eq!(titles, ["Which fruit?"]);
    // The proved status stays with the card, so that Stop and Escape work.
    assert!(
        doc.status
            .as_ref()
            .is_some_and(horizon_conversation::StatusLine::is_active_work)
            && doc.permission_prompt.is_none()
    );
    assert_no_live_rows(&doc);

    // A one-row status gives the same card.
    assert_eq!(read(&screen.replace(DETAIL, "")).blocks, doc.blocks);
}

#[test]
fn codex_compaction_above_the_queue_keeps_the_terminal_notice() {
    // Without the preview, and with replies between the preview and the status.
    assert!(!HIDDEN.contains("Which fruit?") && PREVIEWS.contains("Which fruit?"));
    for screen in [HIDDEN, PREVIEWS] {
        assert!(screen.contains(DETAIL));
        let doc = read(screen);
        assert_eq!(doc.validate(), Ok(()));
        let (last, earlier) = doc.blocks.split_last().expect("notice");
        assert_eq!(last.body, BlockBody::QuestionsWaiting(1), "{doc:?}");
        assert!(earlier.iter().all(|b| !matches!(b.body, BlockBody::Question(_))));
        assert!(doc.permission_prompt.is_none());
        assert_no_live_rows(&doc);
        assert_eq!(read(&screen.replace(DETAIL, "")).blocks, doc.blocks);
    }
}

#[test]
fn codex_compaction_detail_must_be_one_dim_detail_row() {
    let adjacent = adjacent();
    for screen in [adjacent.as_str(), PREVIEWS, HIDDEN] {
        for detail in [
            "  └ Making room to continue.\n",
            "\x1b[2m    └ Making room to continue.\x1b[0m\n",
            "\x1b[2m  └ \x1b]8;;https://example.org\x1b\\Making room to continue.\x1b]8;;\x1b\\\x1b[0m\n",
            "\x1b[2m  └ Making room to continue.\x1b[0m\n\x1b[2m  └ Making room to continue.\x1b[0m\n",
            "\x1b[2m  └  Making room to continue.\x1b[0m\n",
        ] {
            let changed = screen.replace(DETAIL, detail);
            assert!(!has_card_or_notice(&read(&changed)), "{detail:?}");
        }
        // Codex 0.178 writes other dim details below a status too, for
        // example the command that runs. Its text is not checked.
        for detail in [
            "\x1b[2m  └ Making room.\x1b[0m\n",
            "\x1b[2m  └ Making room to continue. Now.\x1b[0m\n",
            "\x1b[2m  └ /bin/bash -lc 'tide check'\x1b[0m\n\x1b[2m    --pier north\x1b[0m\n",
        ] {
            let changed = screen.replace(DETAIL, detail);
            assert!(has_card_or_notice(&read(&changed)), "{detail:?}");
        }
        let other = screen.replace("Compacting context", "Checking colors");
        assert!(has_card_or_notice(&read(&other)));
    }
}

#[test]
fn codex_compaction_queue_updates_match_a_full_read() {
    let single = HIDDEN.replace(DETAIL, "");
    let adjacent = adjacent();
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for screen in [
        adjacent.as_str(),
        PREVIEWS,
        HIDDEN,
        single.as_str(),
        HIDDEN,
        adjacent.as_str(),
    ] {
        let input = lines(screen);
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert!(has_card_or_notice(&full));
        previous = Some(full);
    }
}
