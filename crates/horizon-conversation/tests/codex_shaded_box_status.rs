//! Codex draws its input box as a shaded block when it knows the background color. All rows directly below the block are
//! status and hint rows of the program, whatever their words, so no row of them is a part of the chat or the draft
//! (CONV-339).

use horizon_conversation::document::build;
use horizon_conversation::model::{AgentKind, ConversationDocument, PermissionPromptKind};
use horizon_conversation::reader::{AgentInputField, TerminalLines, extract_agent_input_field};

/// The attributes of the marker and the colors of the box. Codex sets the text color only when it knows that color.
type Look = (&'static str, &'static str);
const WITH_TEXT_COLOR: &str = "38;2;224;230;241;48;2;43;47;55m";
const WITHOUT_TEXT_COLOR: &str = "48;2;43;47;55m";
const LIVE: Look = ("1", WITH_TEXT_COLOR);
const STATUS: &str = "Sample-Model persistent fast · Context 39% left · ~/sample/garden-windows · sample-branch · parcel \
                      task with a long name · 12 files changed · 4 tasks open · the silver table by the yellow door";
/// The left and the right part of the hint row of Codex 0.180.0.
const HINTS: [(&str, &str); 15] = [
    ("", "∞ Persistent"),
    ("", "∞ Persistent · ⚠ 4 · f2"),
    ("", "∞ Persistent · ⚠ 4 warnings · f2 to view"),
    ("", "  Persistent (34s)"),
    ("", "  Persistent (4m 14s) | ⚠ 4 · f2"),
    ("← for agents", "  Persistent (34s)"),
    ("← for agents · ? for shortcuts", ""),
    ("tab to queue message", ""),
    ("tab to queue", "Plan mode"),
    ("", "∞ Sleeping"),
    ("", "Pursuing goal (12m)"),
    ("", "Goal paused (/goal resume)"),
    ("", "⚠ 4 · f2"),
    ("", "IDE context"),
    ("", "INSERT"),
];
const DRAFTS: [&str; 5] = [
    "",
    "Read the list",
    "Check the sample parcel på bordet and tell me what the label says",
    "Check the sample parcel på bordet and tell me what the label says. Then look at the yellow door by the garden, \
     count the windows, and write the number on the silver table for me today.",
    "Check 庭の窓を見て the sample 銀のテーブル parcel and tell me what 黄色い扉 says",
];
const REPLY: [&str; 2] = ["• The parcel is ready.", ""];
const WORKING: [&str; 4] = [
    "• The parcel is ready.",
    "",
    "\x1b[2m•\x1b[0m \x1b[1mWorking\x1b[0m \x1b[2m(34s • esc to interrupt)\x1b[0m",
    "",
];
const PERSISTENT: &str = "                       Persistent (34s)";

fn width(text: &str) -> usize {
    text.chars()
        .map(|ch| if ('\u{3000}'..='\u{9fff}').contains(&ch) { 2 } else { 1 })
        .sum()
}

/// The rows of `text` that Codex wraps at the spaces.
fn wrap(text: &str, columns: usize) -> Vec<String> {
    let mut rows = vec![String::new()];
    for word in text.split(' ') {
        let last = rows.last_mut().expect("one row");
        if last.is_empty() {
            last.push_str(word);
        } else if width(last) + 1 + width(word) <= columns {
            last.push(' ');
            last.push_str(word);
        } else {
            rows.push(word.to_owned());
        }
    }
    rows
}

/// The first `count` rows of the status line. The last visible row ends with `…` when more text follows.
fn status_rows(columns: usize, count: usize) -> Vec<String> {
    let mut rows = wrap(STATUS, columns - 3);
    if rows.len() > count {
        rows.truncate(count);
        rows[count - 1].push('…');
    }
    rows.iter().map(|row| format!("  {row}")).collect()
}

/// The hint row, or `None` when the two parts do not fit in the window.
fn hint_row(columns: usize, (left, right): (&str, &str)) -> Option<String> {
    let gap = (columns - 3).checked_sub(width(left) + width(right))?;
    Some(format!("  {left}{}{right}", " ".repeat(gap)).trim_end().to_owned())
}

fn box_row(columns: usize, (mark, colors): Look, text: &str) -> String {
    let marker = format!("\x1b[0;{mark};{colors}›\x1b[0;{colors}");
    let fill = " ".repeat(columns.saturating_sub(width(text)));
    format!("\x1b[0;{colors}{text}{fill}\x1b[0m").replace('›', &marker)
}

/// The shaded box with `draft`, or with the dim text that Codex shows in an empty box.
fn shaded_box(columns: usize, look: Look, draft: &str) -> Vec<String> {
    let mut rows = vec![box_row(columns, look, "")];
    if draft.is_empty() {
        let row = box_row(columns, look, "› Ask Codex to do anything");
        rows.push(row.replace("Ask Codex to do anything", "\x1b[2mAsk Codex to do anything\x1b[22m"));
    } else {
        rows.extend(wrap(draft, columns - 3).iter().enumerate().map(|(index, row)| {
            let lead = if index == 0 { '›' } else { ' ' };
            box_row(columns, look, &format!("{lead} {row}"))
        }));
    }
    rows.push(box_row(columns, look, ""));
    rows
}

fn owned(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|&row| row.to_owned()).collect()
}

fn lines(parts: &[Vec<String>]) -> TerminalLines {
    let turn = owned(&["› Check the parcel", ""]);
    TerminalLines::from_raw_lines(0, [turn, parts.concat()].concat())
}

/// A screen with `above`, the live box with `draft`, and the rows `below` it.
fn screen(columns: usize, above: &[&str], draft: &str, below: &[String]) -> TerminalLines {
    lines(&[owned(above), shaded_box(columns, LIVE, draft), below.to_vec()])
}

fn read(lines: &TerminalLines) -> ConversationDocument {
    let doc = build(AgentKind::Codex, lines, None);
    doc.validate().expect("valid document");
    doc
}

fn shown(lines: &TerminalLines) -> String {
    format!("{:?}", read(lines).blocks)
}

fn field(lines: &TerminalLines) -> AgentInputField {
    extract_agent_input_field(AgentKind::Codex, lines)
}

fn assert_field_is(lines: &TerminalLines, draft: &str, name: &str) {
    let without_spaces = |text: &str| text.split_whitespace().collect::<String>();
    match field(lines) {
        AgentInputField::Empty => assert!(draft.is_empty(), "{name}: the box is not empty"),
        AgentInputField::NonEmpty { text, .. } => {
            assert_eq!(without_spaces(&text), without_spaces(draft), "{name}");
        }
        AgentInputField::Unavailable => panic!("{name}: no box"),
    }
}

/// Each form of the rows below the box for a window: one to three rows of the status line with a hint row, and one to
/// four rows without it.
fn rows_below(columns: usize) -> Vec<Vec<String>> {
    let mut forms: Vec<Vec<String>> = (1..=4).map(|count| status_rows(columns, count)).collect();
    for hint in HINTS.iter().filter_map(|&hint| hint_row(columns, hint)) {
        forms.push(vec![hint.clone()]);
        forms.extend((1..=3).map(|count| [status_rows(columns, count), vec![hint.clone()]].concat()));
    }
    forms
}

fn assert_rows_below_change_nothing(columns: usize, colors: &'static str) {
    for (state, above) in [("idle", &REPLY[..]), ("working", &WORKING[..])] {
        for draft in DRAFTS {
            let with = |below: Vec<String>| lines(&[owned(above), shaded_box(columns, ("1", colors), draft), below]);
            let expected = read(&with(Vec::new()));
            assert!(format!("{:?}", expected.blocks).contains("The parcel is ready."));
            assert_eq!(expected.status.is_some(), state == "working");
            for below in rows_below(columns) {
                let name = format!("{columns} columns, {colors}, {state}, draft {draft:?}, below {below:?}");
                let lines = with(below);
                let doc = read(&lines);
                assert_field_is(&lines, draft, &name);
                assert_eq!(doc.blocks, expected.blocks, "{name}");
                assert_eq!(doc.status, expected.status, "{name}");
                assert_eq!(doc.permission_prompt, None, "{name}");
            }
        }
    }
}

#[test]
fn rows_below_the_shaded_box_are_no_part_of_the_chat_or_the_draft() {
    for columns in [40, 44, 48, 60, 80, 120] {
        assert_rows_below_change_nothing(columns, WITH_TEXT_COLOR);
        assert_rows_below_change_nothing(columns, WITHOUT_TEXT_COLOR);
    }
}

#[test]
fn a_list_above_the_box_stays_a_list_with_each_hint_row() {
    for (columns, recorded) in [
        (50, include_str!("fixtures/codex-0-180-0-clear-menu-50-columns.txt")),
        (100, include_str!("fixtures/codex-0-180-0-clear-menu-100-columns.txt")),
    ] {
        let recorded = recorded.replace("\\x1b", "\x1b");
        let expected = TerminalLines::from_raw_lines(0, recorded.lines());
        assert_field_is(&expected, "/clear", "recorded");
        for hint in HINTS.iter().filter_map(|&hint| hint_row(columns, hint)) {
            let lines = TerminalLines::from_raw_lines(0, recorded.lines().chain([hint.as_str()]));
            assert_field_is(&lines, "/clear", &hint);
            assert_eq!(read(&lines).blocks, read(&expected).blocks, "{hint}");
        }
    }
}

/// Codex draws the names that fit a word with `@` directly above the box.
#[test]
fn a_list_of_names_above_the_box_reads_the_same_with_each_hint_row() {
    let names = [
        "• The parcel is ready.",
        "",
        "  \x1b[1;36mlabel-list.md\x1b[0m   \x1b[2mFile\x1b[0m",
        "  label-notes.md  \x1b[2mFile\x1b[0m",
        "  \x1b[2menter insert · esc close\x1b[0m",
        "",
    ];
    for columns in [40, 60, 100] {
        for draft in [
            "Read @label",
            "Read @label and tell me what the note says about the yellow door",
        ] {
            let expected = screen(columns, &names, draft, &owned(&["  tab to queue message"]));
            assert_field_is(&expected, draft, "known hint row");
            for below in rows_below(columns) {
                let lines = screen(columns, &names, draft, &below);
                assert_field_is(&lines, draft, &format!("{below:?}"));
                assert_eq!(read(&lines), read(&expected), "{columns} columns: {below:?}");
            }
        }
    }
}

#[test]
fn a_question_or_a_list_below_the_box_stays_open() {
    let approval = [
        "  Would you like to run the following command?",
        "  $ parcel --check",
        "  › 1. Yes, proceed (y)",
        "    2. No (esc)",
        "  Press enter to confirm or esc to cancel",
    ];
    let models = [
        "  Select Model and Effort",
        "  › 1. Sample-Model (current)",
        "    2. Sample-Model small",
        "  enter select · esc back",
    ];
    for (rows, kind) in [
        (&approval[..], PermissionPromptKind::Command),
        (&models[..], PermissionPromptKind::AgentOverlay),
        (&["  Delete the parcel? [y/N]"][..], PermissionPromptKind::Unknown),
    ] {
        for draft in ["", "Read the list"] {
            let lines = screen(80, &REPLY, draft, &owned(rows));
            let prompt = read(&lines).permission_prompt;
            assert_eq!(prompt.map(|prompt| prompt.kind), Some(kind), "{rows:?}");
            assert_eq!(field(&lines), AgentInputField::Unavailable, "{rows:?}");

            let with_hint = [owned(rows), owned(&[PERSISTENT])].concat();
            let lines = screen(80, &REPLY, draft, &with_hint);
            assert_eq!(field(&lines), AgentInputField::Unavailable, "{with_hint:?}");
        }
    }
}

/// In these states Codex reads the keys for a search, so Enter does not send the text in the box.
#[test]
fn an_open_search_below_the_box_is_the_field_and_no_text_of_the_chat() {
    let rule = "─".repeat(80);
    let ruled = [rule.clone(), "\x1b[1m›\x1b[0m Read the list".to_owned(), rule];
    for (search, words) in [
        (
            "  \x1b[2mreverse-i-search: \x1b[0;36mlist\x1b[0;2m  \x1b[0menter\x1b[2m accept · \x1b[0mesc\x1b[2m cancel\x1b[0m",
            "reverse-i-search",
        ),
        (
            "  \x1b[2mreverse-i-search: \x1b[0;36mlist\x1b[0;2m  searching\x1b[0m",
            "reverse-i-search",
        ),
        ("  \x1b[2mreverse-i-search: \x1b[0m", "reverse-i-search"),
        ("  \x1b[36m/\x1b[0mlist", "/list"),
        ("  \x1b[38;5;6m?\x1b[39mlist", "?list"),
    ] {
        let below = [status_rows(80, 1), owned(&[search])].concat();
        for (name, input) in [
            ("shaded", shaded_box(80, LIVE, "Read the list")),
            ("ruled", ruled.to_vec()),
        ] {
            let lines = lines(&[owned(&REPLY), input, below.clone()]);
            let AgentInputField::NonEmpty { text, line_count: 1 } = field(&lines) else {
                panic!("{name}: {search:?} gives {:?}", field(&lines));
            };
            assert!(text.starts_with(words), "{name}: {text}");
            let text = shown(&lines);
            assert!(text.contains("The parcel is ready."), "{name}: {text}");
            assert!(
                !text.contains(words) && !text.contains("Read the list"),
                "{name}: {text}"
            );
        }
    }
}

/// A wrapped status line can start a row with a path from the root of the disk. That is no search.
#[test]
fn a_path_at_the_start_of_a_status_row_is_no_search() {
    for path in [
        "  /sample/garden",
        "  \x1b[32m/sample/garden\x1b[0m",
        "  \x1b[36m/sample/garden\x1b[0m",
    ] {
        let below = owned(&["  Sample-Model persistent fast · Context 39% left", path]);
        assert_field_is(&screen(60, &REPLY, "Read the list", &below), "Read the list", path);
    }
}

/// While its transcript or another part of the window has the keys, Codex draws the whole box dim or without bold. Then
/// the box never reads as an empty box or as a box with exactly the draft.
#[test]
fn a_box_without_the_keys_is_no_field_for_a_message() {
    let below = owned(&["  Select text · v mark · arrows move · c copy · Esc back"]);
    for colors in [WITH_TEXT_COLOR, WITHOUT_TEXT_COLOR] {
        for mark in ["1;2", "2", "0"] {
            for draft in ["", "Read the list"] {
                let lines = lines(&[owned(&REPLY), shaded_box(80, (mark, colors), draft), below.clone()]);
                let name = format!("{mark}, {colors}: {draft:?}");
                match field(&lines) {
                    AgentInputField::Unavailable => {}
                    AgentInputField::Empty => panic!("{name}: an empty box"),
                    AgentInputField::NonEmpty { text, .. } => assert_ne!(text.trim(), "Read the list", "{name}"),
                }
            }
        }
    }
}

#[test]
fn rows_below_a_sent_message_stay_in_the_reply() {
    for colors in [WITH_TEXT_COLOR, WITHOUT_TEXT_COLOR] {
        for below in [
            vec!["  north-garden · silver"],
            vec!["  The label says north.", PERSISTENT],
            vec!["", "  The label says north.", "  north-garden · silver"],
        ] {
            let sent = shaded_box(80, ("1;2", colors), "Read the list");
            let lines = lines(&[owned(&REPLY), sent, owned(&below)]);
            let text = shown(&lines);
            for row in below.iter().filter(|row| !row.is_empty()) {
                assert!(text.contains(row.trim()), "{row:?} is not in {text}");
            }
            assert_eq!(field(&lines), AgentInputField::Unavailable, "{below:?}");
        }
    }
}

#[test]
fn rows_without_the_place_directly_below_the_box_are_not_taken_for_status_rows() {
    let row = "  The label says north.";
    let shaded = box_row(80, LIVE, "  The label says north.");
    for (name, below) in [
        ("an empty row between", vec!["", row]),
        ("a row at the left edge", vec![row, "The table is silver."]),
        ("a reply at the end of the screen", vec![row, "• The table is silver."]),
        ("a shaded row", vec![row, shaded.as_str()]),
        ("seven rows", vec![row; 7]),
    ] {
        let lines = screen(80, &REPLY, "Read the list", &owned(&below));
        assert_eq!(field(&lines), AgentInputField::Unavailable, "{name}");
        let text = shown(&lines);
        assert!(text.contains("The label says north."), "{name}: {text}");
    }
}

/// The reader has no memory. If a row below the box is in truth text of the agent, it is text again on the first
/// screen where the box stands below it.
#[test]
fn a_row_that_left_the_place_below_the_box_is_text_of_the_chat() {
    let row = "  The label says north.";
    let below = screen(80, &REPLY, "", &owned(&[row]));
    assert!(!shown(&below).contains("The label says north."));

    let status = owned(&["  Sample-Model persistent fast · Context 39% left", PERSISTENT]);
    let above = screen(80, &[REPLY[0], "", row, ""], "", &status);
    assert!(shown(&above).contains("The label says north."), "{}", shown(&above));
}
