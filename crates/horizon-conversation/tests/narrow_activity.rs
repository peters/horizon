//! Terminal activity at the right edge of a narrow panel (CONV-141).
use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, ConversationDocument, IncrementalDocumentBuilder};

const TURN: &str = "\x1b[1;2m› \x1b[0mCheck the tide chart.\n\n• The chart is ready.\n\n";
const NARROW: &str = "• Working (14h 42m 50s • esc to interru…";
const TIP: &str = "\x1b[2m  └ Tip: Start a message with / to\x1b[0m\n\x1b[2m    autocomplete slash commands.\x1b[0m";
const QUEUE: &str = "\n\n\x1b[2m• \x1b[0mMessages to be submitted\n  at end of turn\n\x1b[2m  ↳ Keep the chart.\x1b[0m";

fn screen(row: &str, extra: &str, width: usize) -> String {
    let line = "─".repeat(width);
    format!("{TURN}{row}\n{TIP}{extra}\n\n{line}\n›\n{line}")
}

fn read(s: &str) -> ConversationDocument {
    build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, s.lines()), None)
}

#[test]
fn narrow_tip_keeps_the_current_activity_once_as_pending_items_change() {
    let expected = read(TURN);
    assert_eq!(expected.blocks.len(), 2);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    for extra in ["", QUEUE, ""] {
        let text = screen(NARROW, extra, 40);
        let doc = read(&text);
        assert_eq!(doc.blocks, expected.blocks);
        assert_eq!(doc.status.as_ref().map(|s| s.text.as_str()), NARROW.strip_prefix("• "));
        if extra.is_empty() {
            assert!(doc.queued_previews.is_empty());
        } else {
            assert_eq!(doc.queued_previews, ["Keep the chart."]);
        }
        let streamed = builder.build(&TerminalLines::from_raw_lines(0, text.lines()));
        assert_eq!(streamed.blocks, doc.blocks);
        assert_eq!(streamed.status, doc.status);
        assert_eq!(streamed.queued_previews, doc.queued_previews);
    }
}

#[test]
fn narrow_tip_counts_display_columns_and_retains_the_visible_words() {
    let text = "◦ Checking 表格 (3s • esc to int…";
    let width = text.chars().count() + 2;
    let doc = read(&screen(text, "", width));
    assert_eq!(doc.blocks, read(TURN).blocks);
    assert_eq!(doc.status.as_ref().map(|s| s.text.as_str()), text.strip_prefix("◦ "));
    assert_ne!(read(&screen(text, "", width - 2)).blocks, doc.blocks);
}

#[test]
fn narrow_tip_preserves_unconfirmed_examples() {
    let correct = screen(NARROW, "", 40);
    for text in [
        screen(NARROW, "", 39),
        screen(NARROW, "", 41),
        format!("{correct}─"),
        correct.replace("interru…", "interrup"),
        correct.replace("interru…", "example…"),
        correct.replace("42m", "70m"),
        correct.replace("Working", "Ran map"),
        correct.replace(NARROW, &format!("  > {NARROW}")),
        correct.replace("Tip:", "\x1b]8;;https://example.org\x1b\\Tip:\x1b]8;;\x1b\\"),
        correct.replace(NARROW, &format!("• Ran map\n  └ output\n  {NARROW}")),
        correct.replace(NARROW, &format!("  ~~~\n{NARROW}")),
        correct.replace(
            NARROW,
            &format!("\x1b]8;;https://example.org\x1b\\{NARROW}\x1b]8;;\x1b\\"),
        ),
        format!("{TURN}{NARROW}\n{TIP}"),
    ] {
        let doc = read(&text);
        assert!(format!("{:?}", doc.blocks).contains("Tip:"), "{text:?}");
    }
}
