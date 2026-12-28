//! Codex wraps a long status line to two rows while its input box holds text. The two rows stay outside the draft
//! and the chat, so the text of the box stays readable (CONV-192).

use horizon_conversation::document::build;
use horizon_conversation::model::AgentKind;
use horizon_conversation::reader::{AgentInputField, TerminalLines, extract_agent_input_field};

const EIGHTY_COLUMNS: &str = include_str!("fixtures/codex-0-180-0-status-80-columns.txt");
const SIXTY_COLUMNS: &str = include_str!("fixtures/codex-0-180-0-status-60-columns.txt");
const FORTY_FIVE_COLUMNS: &str = include_str!("fixtures/codex-0-180-0-status-45-columns.txt");

const STATUS: [&str; 2] = ["  sample-model default · /home/sample/", "  green-garden/windows"];

fn lines(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(0, screen.lines())
}

fn field(screen: &str) -> AgentInputField {
    extract_agent_input_field(AgentKind::Codex, &lines(screen))
}

/// Text of the input box with one space between its words, or `None` when the box cannot be read.
fn words(screen: &str) -> Option<String> {
    match field(screen) {
        AgentInputField::NonEmpty { text, .. } => Some(text.split_whitespace().collect::<Vec<_>>().join(" ")),
        AgentInputField::Empty => Some(String::new()),
        AgentInputField::Unavailable => None,
    }
}

/// A window of `columns` with `draft` in the input box of Codex and `below` under the box.
fn window(columns: usize, draft: &[&str], below: &[&str]) -> String {
    let mut rows = vec!["• The parcel is ready.".to_owned(), String::new(), box_row(columns, "")];
    rows.extend(draft.iter().enumerate().map(|(index, text)| {
        let mark = if index == 0 { '›' } else { ' ' };
        box_row(columns, &format!("{mark} {text}"))
    }));
    rows.push(box_row(columns, ""));
    rows.extend(below.iter().map(|&row| row.to_owned()));
    rows.join("\n")
}

/// A row of the box in the colors of the recorded windows. Only the mark of the prompt is bold.
fn box_row(columns: usize, text: &str) -> String {
    const COLORS: &str = "38;2;224;230;241;48;2;43;47;55m";
    let mark = format!("\x1b[0;1;{COLORS}›\x1b[0;{COLORS}");
    format!("\x1b[0;{COLORS}{text:<columns$}\x1b[0m").replace('›', &mark)
}

#[test]
fn text_above_a_wrapped_status_line_is_readable_in_recorded_windows() {
    let long_text: String = "parcel sample yellow garden window silver table "
        .repeat(7)
        .chars()
        .take(300)
        .collect();
    for (name, screen, text) in [
        (
            "80 columns",
            EIGHTY_COLUMNS,
            "First line of the sample Second line of the sample Third line of the sample",
        ),
        ("60 columns", SIXTY_COLUMNS, "Check the sample parcel"),
        ("45 columns", FORTY_FIVE_COLUMNS, long_text.as_str()),
    ] {
        assert_eq!(words(screen).as_deref(), Some(text), "{name}");
    }
}

#[test]
fn draft_and_wrapped_status_line_are_no_text_of_the_chat() {
    for (name, screen) in [
        ("80 columns", EIGHTY_COLUMNS),
        ("60 columns", SIXTY_COLUMNS),
        ("45 columns", FORTY_FIVE_COLUMNS),
    ] {
        let doc = build(AgentKind::Codex, &lines(screen), None);
        doc.validate().expect("valid document");
        let shown = format!("{:?}", doc.blocks);
        for hidden in [
            "probe-model",
            "windows",
            "of the sample",
            "sample parcel",
            "parcel sampl",
        ] {
            assert!(!shown.contains(hidden), "{name}: {hidden} in {shown}");
        }
    }
}

#[test]
fn hint_row_can_stand_below_a_wrapped_status_line() {
    for hint in ["  tab to queue message", "  tab to queue message · esc to interrupt"] {
        let screen = window(40, &["Check the parcel"], &[STATUS[0], STATUS[1], hint]);
        assert_eq!(words(&screen).as_deref(), Some("Check the parcel"), "{hint}");
    }
}

#[test]
fn rows_of_the_draft_that_look_like_a_status_line_stay_in_the_draft() {
    let draft = [
        "Check these rows",
        "sample-model default · /home/sample/",
        "green-garden/windows",
    ];
    let screen = window(40, &draft, &STATUS);
    assert_eq!(words(&screen), Some(draft.join(" ")));
}

/// While Codex does not take keys, its empty box has a dim marker. Then the place of the rows is no proof (CONV-339),
/// and only a wrapped status line shows that the box is empty. Other rows do not leave the text of the box.
fn quiet_window(columns: usize, below: &[&str]) -> String {
    const SHADE: &str = "\x1b[0;48;2;43;47;55m";
    let edge = format!("{SHADE}{:columns$}\x1b[0m", "");
    let prompt = format!(
        "\x1b[0;2;48;2;43;47;55m{:<columns$}\x1b[0m",
        "› Ask Codex to do anything"
    );
    let rows = ["• The parcel is ready.", "", &edge, &prompt, &edge];
    [&rows[..], below].concat().join("\n")
}

#[test]
fn break_that_the_window_does_not_force_is_no_wrapped_status_line() {
    assert_eq!(words(&quiet_window(40, &STATUS)).as_deref(), Some(""));
    assert_ne!(words(&quiet_window(60, &STATUS)).as_deref(), Some(""));

    // Each of the four characters is two columns wide: 38 + 8 columns do not fit, 38 + 4 columns do.
    let wide = [STATUS[0], "  庭園門窓"];
    assert_eq!(words(&quiet_window(45, &wide)).as_deref(), Some(""));
    assert_ne!(words(&quiet_window(46, &wide)).as_deref(), Some(""));
}

#[test]
fn only_two_rows_directly_below_the_box_are_a_wrapped_status_line() {
    let three_rows = [STATUS[0], STATUS[1], "  north-garden/windows/and/more/windows"];
    assert_ne!(words(&quiet_window(40, &three_rows)).as_deref(), Some(""));

    let after_an_empty_row = ["", STATUS[0], STATUS[1]];
    assert_ne!(words(&quiet_window(40, &after_an_empty_row)).as_deref(), Some(""));
    assert_eq!(words(&window(40, &["Check the parcel"], &after_an_empty_row)), None);

    let plain_rows = [
        "  The first plain row has no status in",
        "  it-and-the-second-one-has-none",
    ];
    assert_ne!(words(&quiet_window(40, &plain_rows)).as_deref(), Some(""));
}
