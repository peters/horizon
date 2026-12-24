//! Codex draws a rule above and below its input box when it does not know the background color. The status line below
//! the box wraps in a narrow window, and none of its rows is a part of the chat or the draft (CONV-303).

use horizon_conversation::document::build;
use horizon_conversation::model::{AgentKind, ConversationDocument, PermissionPromptKind};
use horizon_conversation::reader::{AgentInputField, TerminalLines, extract_agent_input_field};

const STATUS: &str = "\x1b[38;2;246;226;183mSample-Model persistent fast\x1b[39m · \x1b[38;2;242;181;144mContext 96% \
                      left\x1b[39m · \x1b[38;2;171;223;167m/home/sample/green-garden/ parcel-window/ silver-table/ \
                      yellow-door/\x1b[39m · weekly 62% left · 0.180.0 · 258K window · Context 4% used · Fast · \
                      sample-branch · north-garden · parcel task with a long name · 12 files changed · 4 tasks open \
                      · the window with the silver table and the yellow door by the garden";
const HINTS: [Option<&str>; 5] = [
    None,
    Some("  ← for agents            ∞ Persistent · ⚠ 4 · f2"),
    Some("         ∞ Persistent · ⚠ 4 warnings · f2 to view"),
    Some("  ← for agents | ? for shortcuts    Persistent (1s)"),
    Some("  ← for agents · ? for shortcuts"),
];
const REPLY: [&str; 2] = ["• The parcel is ready.", ""];
const WORKING: [&str; 4] = [
    "• The parcel is ready.",
    "",
    "\x1b[2m•\x1b[0m \x1b[1mWorking\x1b[0m \x1b[2m(3s • esc to interrupt)\x1b[0m",
    "",
];

fn visible_width(text: &str) -> usize {
    let mut is_escape = false;
    text.chars()
        .filter(|&ch| {
            let is_hidden = is_escape || ch == '\x1b';
            is_escape = is_hidden && ch != 'm';
            !is_hidden
        })
        .count()
}

/// The first `count` rows of the status line, wrapped at the spaces as Codex does it.
fn status_rows(columns: usize, count: usize) -> Vec<String> {
    let mut rows = vec![" ".to_owned()];
    for word in STATUS.split(' ') {
        let last = rows.last_mut().expect("one row");
        if visible_width(last) + 1 + visible_width(word) <= columns {
            last.push(' ');
            last.push_str(word);
        } else {
            rows.push(format!("  {word}"));
        }
    }
    assert!(rows.len() >= count, "{columns} columns give {count} rows");
    rows.truncate(count);
    rows
}

/// A screen with `above`, the drawn input box with `draft`, and the rows `below` it.
fn screen(columns: usize, above: &[&str], draft: &str, below: &[String]) -> TerminalLines {
    let rule = format!("\x1b[38;2;128;128;128m{}\x1b[39m", "─".repeat(columns));
    let mut rows = vec!["› Check the parcel".to_owned(), String::new()];
    rows.extend(above.iter().map(|&row| row.to_owned()));
    rows.extend([rule.clone(), format!("\x1b[1m›\x1b[0m {draft}"), rule]);
    rows.extend_from_slice(below);
    TerminalLines::from_raw_lines(0, rows)
}

fn read(lines: &TerminalLines) -> ConversationDocument {
    let doc = build(AgentKind::Codex, lines, None);
    doc.validate().expect("valid document");
    doc
}

fn shown(lines: &TerminalLines) -> String {
    format!("{:?}", read(lines).blocks)
}

#[test]
fn wrapped_status_rows_are_no_part_of_the_chat_or_the_draft() {
    for columns in [40, 50, 80, 100] {
        for (state, above) in [("idle", &REPLY[..]), ("working", &WORKING[..])] {
            let expected = read(&screen(columns, above, "Read the list", &[]));
            for count in 1..=4 {
                for hint in HINTS {
                    let mut below = status_rows(columns, count);
                    below.extend(hint.map(str::to_owned));
                    let name = format!("{columns} columns, {state}, {count} rows, hint {hint:?}");
                    let lines = screen(columns, above, "Read the list", &below);
                    let doc = read(&lines);
                    assert_eq!(doc.blocks, expected.blocks, "{name}");
                    assert_eq!(doc.status, expected.status, "{name}");
                    match extract_agent_input_field(AgentKind::Codex, &lines) {
                        AgentInputField::NonEmpty { text, .. } => assert_eq!(text.trim(), "Read the list", "{name}"),
                        other => panic!("{name}: {other:?}"),
                    }
                }
            }
        }
    }
}

#[test]
fn an_empty_box_keeps_the_wrapped_status_rows_out_of_the_chat() {
    let placeholder = "\x1b[2mAsk Codex to do anything\x1b[0m";
    let lines = screen(50, &REPLY, placeholder, &status_rows(50, 3));
    let text = shown(&lines);
    assert!(text.contains("The parcel is ready."), "{text}");
    assert!(!text.contains("garden") && !text.contains("Ask Codex"), "{text}");
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &lines),
        AgentInputField::Empty
    );
}

#[test]
fn a_reply_that_ends_like_a_status_row_keeps_its_last_row() {
    let reply = [
        "• The parcel is ready:",
        "",
        "  green-garden · 5 windows",
        "  · Context 96% left",
        "",
    ];
    for below in [Vec::new(), status_rows(50, 1), status_rows(50, 3)] {
        let text = shown(&screen(50, &reply, "Read the list", &below));
        assert!(
            text.contains("5 windows") && text.contains("Context 96% left"),
            "{text}"
        );
    }
}

#[test]
fn rows_below_a_rule_of_a_reply_stay_in_the_reply() {
    let rule = "─".repeat(48);
    for indent in ["  ", ""] {
        let rows = [
            "› Check the parcel".to_owned(),
            String::new(),
            "• The parcel is ready:".to_owned(),
            String::new(),
            format!("{indent}{rule}"),
            "  the green garden".to_owned(),
            format!("{indent}{rule}"),
            "  north-garden · silver".to_owned(),
        ];
        let text = shown(&TerminalLines::from_raw_lines(0, rows));
        assert!(text.contains("north-garden · silver"), "{text}");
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
        let below: Vec<String> = rows.iter().map(|&row| row.to_owned()).collect();
        let prompt = read(&screen(80, &REPLY, "Read the list", &below)).permission_prompt;
        assert_eq!(prompt.map(|prompt| prompt.kind), Some(kind), "{rows:?}");
    }
}
