//! Codex paints `[Image #n]` in the accent color of its theme. A sent message
//! with pictures is one message of the person (CONV-73).

use horizon_conversation::document::build;
use horizon_conversation::reader::{AgentInputField, TerminalLines, extract_agent_input_field};
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Inline, Node, build_paged_history,
};

/// Real screens: each message has its reply, and the input field is empty.
const SENT: &str = include_str!("fixtures/codex-0-180-0-sent-pictures.txt");
/// The first row of the eleven pictures ends inside `[Image #11]`. The other
/// messages have no blank between their two pictures.
const SENT_WRAPPED: &str = include_str!("fixtures/codex-0-180-0-sent-pictures-wrapped.txt");

const TEXT: &str = "38;2;224;230;241";
const ACCENT: &str = "38;2;99;168;248";
const BAND: &str = "48;2;53;56;64";
const MARKER: &str = "1;2;38;2;224;230;241";
const WIDTH: usize = 88;

fn rows(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(40, screen.lines())
}

fn read(input: &TerminalLines) -> ConversationDocument {
    let doc = build(AgentKind::Codex, input, None);
    assert_eq!(doc.validate(), Ok(()));
    for page in 1..=24 {
        let paged = build_paged_history(AgentKind::Codex, input, page);
        assert_eq!(paged.blocks, doc.blocks, "pages of {page} rows");
    }
    let mut reader = IncrementalDocumentBuilder::new(AgentKind::Codex);
    for len in 1..=input.lines.len() {
        let mut start = input.clone();
        start.lines.truncate(len);
        let step = reader.build(&start).blocks.clone();
        assert_eq!(step, build(AgentKind::Codex, &start, None).blocks, "{len} rows");
    }
    doc
}

/// Who says what, one entry for each block.
fn said(doc: &ConversationDocument) -> Vec<(&'static str, String)> {
    let inline = |text: &[Inline]| text.iter().map(|part| part.text.as_str()).collect::<String>();
    let text = |nodes: &[Node]| {
        let parts = nodes.iter().map(|node| match node {
            Node::Paragraph(text) => inline(text),
            other => format!("{other:?}"),
        });
        parts.collect::<Vec<_>>().join("\n")
    };
    let blocks = doc.blocks.iter().map(|block| match &block.body {
        BlockBody::Person(nodes) => ("person", text(nodes)),
        BlockBody::Agent(nodes) => ("agent", text(nodes)),
        other => ("other", format!("{other:?}")),
    });
    blocks.collect()
}

fn owned(expected: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    expected.iter().map(|(who, text)| (*who, (*text).to_owned())).collect()
}

/// A row in the band of a sent message, each part in its own style.
fn band_row(band: &str, parts: &[(&str, &str)]) -> String {
    let used: usize = parts.iter().map(|(_, text)| text.chars().count()).sum();
    let mut cells: Vec<_> = parts
        .iter()
        .map(|(style, text)| format!("\x1b[0;{style};{band}m{text}"))
        .collect();
    cells.push(format!("\x1b[0;{band}m{:1$}\x1b[0m", "", WIDTH - used));
    cells.concat()
}

fn sent_row(marker: &str, band: &str, parts: &[(&str, &str)]) -> String {
    band_row(band, &[&[(marker, "› ")], parts].concat())
}

/// A reply, the rows between two empty rows of the band, and a later reply.
fn screen(band: &str, message: &[String]) -> TerminalLines {
    let edge = band_row(band, &[]);
    let reply = |text: &str| format!("\x1b[0;2m• \x1b[0m{text}");
    rows(
        &[
            &reply("Ready."),
            "",
            &edge,
            &message.join("\n"),
            &edge,
            "",
            &reply("Received."),
        ]
        .join("\n"),
    )
}

fn is_person(input: &TerminalLines) -> bool {
    said(&read(input)).iter().any(|(who, _)| *who == "person")
}

#[test]
fn a_sent_message_with_pictures_is_one_message_of_the_person() {
    let words = [
        ("person", "[Image #1] What is in this picture?"),
        ("agent", "Done: tide pool checked. 103"),
        ("person", "[Image #1] [Image #2] What is new in the second one?"),
        ("agent", "Done: tide pool checked. 108"),
        ("person", "[Image #1]"),
        ("agent", "Done: tide pool checked. 111"),
        ("person", "[Image #1] [Image #2]"),
        ("agent", "Done: tide pool checked. 116"),
        ("person", "[Image #1] [Image #2] [Image #3]"),
        ("agent", "Done: tide pool checked. 123"),
        ("person", "Compare [Image #1] with the last one."),
        ("agent", "Done: tide pool checked. 126"),
        ("person", "Compare [Image #1] with [Image #2] and name the older one."),
        ("agent", "Done: tide pool checked. 131"),
    ];
    let eleven = "[Image #1] [Image #2] [Image #3] [Image #4] [Image #5] [Image #6] \
                  [Image #7] [Image #8] [Image #9] [Image #10] [Image #11]";
    let wrapped = [
        ("person", eleven),
        ("agent", "Done: tide pool checked. 243"),
        ("person", "[Image #1][Image #2]"),
        ("agent", "Done: tide pool checked. 248"),
        ("person", "[Image #1][Image #2] What changed between them?"),
        ("agent", "Done: tide pool checked. 253"),
    ];
    for (screen, expected) in [(SENT, &words[..]), (SENT_WRAPPED, &wrapped)] {
        let input = rows(screen);
        assert_eq!(said(&read(&input)), owned(expected));
        let field = extract_agent_input_field(AgentKind::Codex, &input);
        assert_eq!(field, AgentInputField::Empty);
    }
}

#[test]
fn the_color_of_a_picture_comes_from_the_theme() {
    let light = ("38;2;40;42;48", "1;2;38;2;40;42;48", "48;2;232;234;238");
    let dark = (TEXT, MARKER, BAND);
    for (text, marker, band) in [dark, light] {
        for accent in [ACCENT, "38;2;9;105;218", "38;2;226;135;67", "38;5;75", "38;5;6", text] {
            for (parts, words) in [
                (&[(accent, "[Image #1]")][..], "[Image #1]"),
                (
                    &[(accent, "[Image #1]"), (text, " "), (accent, "[Image #12]")],
                    "[Image #1] [Image #12]",
                ),
                (&[(accent, "[Image #1][Image #2]")], "[Image #1][Image #2]"),
                (
                    &[(accent, "[Image #1]"), (text, " Name the fish.")],
                    "[Image #1] Name the fish.",
                ),
                (
                    &[(text, "Compare "), (accent, "[Image #1]"), (text, " with it.")],
                    "Compare [Image #1] with it.",
                ),
            ] {
                let message = sent_row(marker, band, parts);
                assert_eq!(
                    said(&read(&screen(band, &[message]))),
                    owned(&[("agent", "Ready."), ("person", words), ("agent", "Received.")]),
                    "{accent} {parts:?}"
                );
            }
        }
    }
}

#[test]
fn a_picture_text_without_the_style_of_a_sent_message_is_not_of_the_person() {
    let picture = (ACCENT, "[Image #1]");
    // The band and the marker of a sent message, but the first text is no picture of Codex.
    for text in [
        "Look at this",
        "[Image #1] and this",
        "[Image #0]",
        "[Image #01]",
        "[Image #]",
        "[Image #one]",
        "[Image #1",
        "[Image",
        "[Image 1]",
        "[image #1]",
        "@notes.md",
    ] {
        let input = screen(BAND, &[sent_row(MARKER, BAND, &[(ACCENT, text)])]);
        assert!(!is_person(&input), "{text}");
    }
    let bold = format!("1;{ACCENT}");
    let dim = format!("2;{ACCENT}");
    let bold_text = format!("1;{TEXT}");
    for parts in [
        &[(bold.as_str(), "[Image #1]")][..],
        &[(&dim, "[Image #1]")],
        // The words behind a picture have another style than the text of the person.
        &[picture, (ACCENT, " Name the fish.")],
        &[picture, ("38;2;226;135;67", " Name the fish.")],
        &[picture, (&bold_text, " Name the fish.")],
        &[picture, (TEXT, " "), (&bold, "[Image #2]")],
    ] {
        let input = screen(BAND, &[sent_row(MARKER, BAND, parts)]);
        assert!(!is_person(&input), "{parts:?}");
    }
    // Another marker.
    for marker in [
        "1;38;2;224;230;241",
        "2;38;2;224;230;241",
        "38;2;224;230;241",
        "1;2;38;2;99;168;248",
    ] {
        let input = screen(BAND, &[sent_row(marker, BAND, &[picture])]);
        assert!(!is_person(&input), "{marker}");
    }
    // The band does not cover the row.
    let short = format!(
        "\x1b[0;{MARKER};{BAND}m› \x1b[0;{ACCENT};{BAND}m[Image #1]\x1b[0m{:70}",
        ""
    );
    assert!(!is_person(&screen(BAND, &[short])));
    // A reply with the same characters, as Codex draws it.
    let reply = "\x1b[0;2m• \x1b[0m[Image #1] [Image #2]\n\n  › [Image #1]\n\n  [Image #1] What is in this picture?";
    let words = "[Image #1] [Image #2]\n› [Image #1]\n[Image #1] What is in this picture?";
    assert_eq!(said(&read(&rows(reply))), owned(&[("agent", words)]));
    // The recorded rows without the band.
    for recorded in [SENT, SENT_WRAPPED] {
        let no_band = recorded.replace(&format!(";{BAND}"), "");
        assert!(no_band.contains("[Image #1]") && !no_band.contains(BAND));
        assert!(!is_person(&rows(&no_band)));
    }
}

#[test]
fn a_picture_that_the_row_cuts_needs_its_rest_in_the_next_row() {
    let names: Vec<_> = (1..=8).map(|number| format!("[Image #{number}]")).collect();
    let beside = format!("{}[Image", names.concat());
    let whole = names[..7]
        .iter()
        .flat_map(|name| [(ACCENT, name.as_str()), (TEXT, " ")]);
    let cut: Vec<_> = whole.chain([(ACCENT, "[Image")]).collect();
    let message = |parts: &[(&str, &str)], next: Option<String>| {
        let mut message = vec![sent_row(MARKER, BAND, parts)];
        message.extend(next);
        screen(BAND, &message)
    };
    let rest = |style: &str, text: &str| Some(band_row(BAND, &[(TEXT, "  "), (style, text)]));
    for (parts, end, words) in [
        (&cut[..], "#8]", names.join(" ")),
        (&[(ACCENT, beside.as_str())], "#9]", format!("{beside} #9]")),
    ] {
        assert_eq!(
            said(&read(&message(parts, rest(ACCENT, end)))),
            owned(&[("agent", "Ready."), ("person", &words), ("agent", "Received.")])
        );
    }
    // The first message of a session, before Codex answers.
    let mut first = message(&cut, rest(ACCENT, "#8]"));
    first.lines.drain(..2);
    first.lines.truncate(4);
    assert_eq!(said(&read(&first)), owned(&[("person", &names.join(" "))]));
    // No whole picture stands before the cut, or the row has text behind it.
    let behind = [&cut[..], &[(TEXT, " a")]].concat();
    for (parts, end) in [(&cut[14..], "#1]"), (&behind, "#8]")] {
        assert!(!is_person(&message(parts, rest(ACCENT, end))), "{parts:?}");
    }
    let bold = format!("1;{ACCENT}");
    for (style, text) in [
        (ACCENT, "8]"),
        (ACCENT, "#8"),
        (ACCENT, "#0]"),
        (ACCENT, "#two]"),
        (ACCENT, " #8]"),
        (ACCENT, "[Image #8]"),
        (ACCENT, "Name the fish."),
        (TEXT, "#8]"),
        (&bold, "#8]"),
    ] {
        assert!(!is_person(&message(&cut, rest(style, text))), "{style} {text}");
    }
    // The next row has other text in front, is not in the band of the message, or does not exist.
    let other_text = band_row(BAND, &[(TEXT, "a "), (ACCENT, "#8]")]);
    let other_band = band_row("48;2;32;34;40", &[(TEXT, "  "), (ACCENT, "#8]")]);
    let no_band = format!("\x1b[0;{TEXT}m  \x1b[0;{ACCENT}m#8]\x1b[0m");
    for next in [Some(other_text), Some(other_band), Some(no_band), None] {
        assert!(!is_person(&message(&cut, next.clone())), "{next:?}");
    }
    let mut last = message(&cut, None);
    last.lines.truncate(4);
    assert!(!is_person(&last));
}

#[test]
fn a_sent_message_with_pictures_is_never_the_input_field() {
    let field = |input: &TerminalLines| extract_agent_input_field(AgentKind::Codex, input);
    for (live, text) in [
        (
            include_str!("fixtures/codex-0-180-0-field-one-picture.txt"),
            "[Image #1]",
        ),
        (
            include_str!("fixtures/codex-0-180-0-field-two-pictures.txt"),
            "[Image #1] [Image #2]",
        ),
    ] {
        let input = rows(live);
        assert_eq!(field(&input).text(), Some(text));
        assert!(!is_person(&input));
    }
    for (recorded, messages) in [(SENT, 7), (SENT_WRAPPED, 3)] {
        let input = rows(recorded);
        let sent = input.lines.iter().enumerate().filter(|(_, line)| {
            let marker = line.runs.first().is_some_and(|run| run.end == "› ".len());
            marker && line.text.starts_with("› ")
        });
        let sent: Vec<_> = sent.map(|(row, _)| row).collect();
        assert_eq!(sent.len(), messages);
        // The rows end in or directly below the message, as in a frame that is not complete.
        for row in sent {
            for more in 1..=3 {
                let mut cut = input.clone();
                cut.lines.truncate(row + more);
                assert_eq!(field(&cut), AgentInputField::Unavailable, "row {row}, {more} rows");
            }
        }
    }
}

#[test]
fn a_sent_message_between_two_rules_is_not_the_input_box() {
    // Codex draws such rules around its input box when it does not know the background color (CONV-303).
    let rule = "─".repeat(WIDTH);
    let between_rules = |message: &[String]| {
        let message = message.join("\n");
        rows(&format!(
            "\x1b[0;2m• \x1b[0mReady.\n\n{rule}\n{message}\n{rule}\n  north-garden · silver"
        ))
    };
    let field = |input: &TerminalLines| extract_agent_input_field(AgentKind::Codex, input);
    let sent = |parts: &[(&str, &str)]| sent_row(MARKER, BAND, parts);
    let picture = (ACCENT, "[Image #1]");
    let cut = "[Image #1][Image #2][Image #3][Image #4][Image #5][Image #6][Image #7][Image #8][Image";
    let rest = band_row(BAND, &[(TEXT, "  "), (ACCENT, "#9]")]);
    let nine = format!("{cut} #9]");
    for (message, words) in [
        (vec![sent(&[(TEXT, "Name the fish.")])], "Name the fish."),
        (vec![sent(&[picture])], "[Image #1]"),
        (
            vec![sent(&[picture, (TEXT, " Name the fish.")])],
            "[Image #1] Name the fish.",
        ),
        (vec![sent(&[(ACCENT, cut)]), rest], &nine),
    ] {
        let input = between_rules(&message);
        assert_eq!(field(&input), AgentInputField::Unavailable, "{words}");
        assert_eq!(
            said(&read(&input)),
            owned(&[
                ("agent", "Ready."),
                ("person", words),
                ("agent", "north-garden · silver")
            ]),
        );
    }
    // The marker of the box is bold and not dim, and the rows below the box are not in the chat.
    let live = between_rules(&[format!("\x1b[0;1m›\x1b[0m \x1b[0;{ACCENT}m[Image #1]\x1b[0m")]);
    assert_eq!(field(&live).text(), Some("[Image #1]"));
    assert_eq!(said(&read(&live)), owned(&[("agent", "Ready.")]));
}
