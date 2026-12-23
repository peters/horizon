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

const DETAIL: &str = "\n\x1b[2m  └ Connection failed: error sending\x1b[0m\n\x1b[2m    request\x1b[0m";

/// Codex 0.179 on a color band. `label` and `clock` are the visible parts of
/// the row that the program cut at the width of the box.
fn band_screen(label: &str, clock: &str, detail: &str, width: usize) -> String {
    let band = |bg: &str| format!("\x1b[48;2;{bg}m{:width$}\x1b[0m", "");
    let (turn, field) = (band("53;56;64"), band("43;47;55"));
    let pad = width - 2;
    format!(
        "{turn}\n\x1b[1;2;38;2;224;230;241;48;2;53;56;64m› \x1b[22m{:pad$}\x1b[0m\n{turn}\n\n\
         \x1b[1;38;2;224;230;241m•\x1b[0m \x1b[38;2;119;124;134m{label}\x1b[0m{clock}{detail}\n\n\
         {field}\n\x1b[1;38;2;224;230;241;48;2;43;47;55m›\x1b[22m {:pad$}\x1b[0m\n{field}\n  model low · ~/demo\n  ← for agents · ? for shortcuts",
        "Water the garden", "Then rake"
    )
}

#[test]
fn a_row_cut_at_the_box_width_stays_the_activity() {
    let esc = " \x1b[2m(6s • \x1b[0;1;38;2;224;230;241mesc\x1b[0;2m";
    for (label, clock, width) in [
        ("Reconnecting to the pier", &*format!("{esc} to interrup…\x1b[0m"), 49),
        ("Reconnecting to the pier", &*format!("{esc} t…\x1b[0m"), 39),
        ("Reconnecting to the pier", " \x1b[2m(…\x1b[0m", 29),
        ("Reconnecting to the pier", " …", 28),
        ("Reconnecting to the pi…", "", 25),
    ] {
        for detail in ["", DETAIL] {
            let text = band_screen(label, clock, detail, width);
            let doc = read(&text);
            assert_eq!(doc.blocks.len(), 1, "{width} {:?}", doc.blocks);
            let status = doc.status.map(|status| status.text).unwrap_or_default();
            assert!(
                status.starts_with("Reconnecting to the pi") && status.ends_with('…'),
                "{status:?}"
            );

            let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
            let streamed = builder.build(&TerminalLines::from_raw_lines(0, text.lines()));
            assert_eq!((streamed.blocks.len(), streamed.status.is_some()), (1, true));
        }
    }
}

#[test]
fn a_cut_row_without_the_program_style_or_width_stays_in_the_reply() {
    let label = "Reconnecting to the pi…";
    let good = band_screen(label, "", DETAIL, 25);
    for text in [
        band_screen(label, "", DETAIL, 26),
        band_screen(label, "", DETAIL, 24),
        good.replace("\x1b[38;2;119;124;134m", ""),
        good.replace("\x1b[38;2;119;124;134m", "\x1b[38;2;166;227;161m"),
        good.replace("\x1b[1;38;2;224;230;241m•", "\x1b[2m•"),
        good.replace(
            label,
            &format!("\x1b]8;;https://example.org\x1b\\{label}\x1b]8;;\x1b\\"),
        ),
        good.replace("    request\x1b[0m", "    request\x1b[0m\n\n  The pier is open."),
    ] {
        assert_ne!(text, good);
        let doc = read(&text);
        assert!(format!("{:?}", doc.blocks).contains("Reconnecting"), "{text:?}");
    }
}
