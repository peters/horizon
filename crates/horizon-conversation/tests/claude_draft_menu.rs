//! The permission prompt of Claude Code 2.1.358 that is open above a message field with text.
//!
//! The layout follows recordings of the real program. The commands and texts are synthetic.

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, ConversationDocument, PermissionPrompt, PermissionPromptKind};

const HINT: &str = "  Send or clear your message to answer · ctrl+s to stash";
const TWO_OPTIONS: [&str; 2] = ["   1. Yes", "   2. No"];
const FOUR_OPTIONS: [&str; 4] = [
    "   1. Yes",
    "   2. Yes, and don’t ask again for: ls harbor",
    "   3. Yes, and switch to auto mode · auto mode handles these prompts for you",
    "   4. No",
];
const COLUMNS: usize = 100;

fn rule(columns: usize) -> String {
    "─".repeat(columns)
}

fn rows(text: &[&str]) -> Vec<String> {
    text.iter().map(ToString::to_string).collect()
}

fn turn() -> Vec<String> {
    rows(&[
        "❯ List the harbor.",
        "",
        "● I start with the first step.",
        "",
        "● Bash(ls harbor)",
        "  ⎿  Waiting…",
        "",
    ])
}

/// The rows of the form down to its question.
fn form(columns: usize) -> Vec<String> {
    let dashed = "╌".repeat(columns);
    let mut form = vec![rule(columns)];
    form.extend(rows(&[" Bash command", " List the harbor files", ""]));
    form.extend([dashed.clone(), " ls harbor".into(), dashed]);
    form.extend(rows(&[
        "",
        " Rule Bash(ls:*) from user settings says to ask.",
        " /permissions to update rules",
        "",
        " Do you want to proceed?",
    ]));
    form
}

fn field(columns: usize, draft: &[&str]) -> Vec<String> {
    let mut field = vec![rule(columns)];
    field.extend(rows(draft));
    field.extend([rule(columns), "  ⏸ manual mode on".into()]);
    field
}

fn draft_screen(options: &[&str], hint: &[&str], columns: usize, draft: &[&str]) -> Vec<String> {
    let mut screen = turn();
    screen.extend(form(columns));
    screen.extend(rows(options));
    screen.push(String::new());
    screen.extend(rows(hint));
    screen.push(String::new());
    screen.extend(field(columns, draft));
    screen
}

/// Reads the complete screen, and proves that a read after each new row gives the same document.
fn read(rows: &[String]) -> ConversationDocument {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut last: Option<ConversationDocument> = None;
    for count in 1..=rows.len() {
        let lines = TerminalLines::from_raw_lines(0, &rows[..count]);
        let document = build(AgentKind::Claude, &lines, last.as_ref());
        assert_eq!(document.validate(), Ok(()));
        assert_eq!(
            builder.build(&lines),
            &document,
            "after row {count}: {}",
            rows[count - 1]
        );
        last = Some(document);
    }
    last.expect("rows")
}

fn open_command(screen: &[String]) -> PermissionPrompt {
    let prompt = read(screen).permission_prompt.expect("an open permission prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command, "{prompt:?}");
    prompt
}

#[test]
fn a_menu_above_a_draft_is_an_open_prompt_without_options() {
    for options in [&TWO_OPTIONS[..], &FOUR_OPTIONS] {
        for draft in [
            &["❯\u{a0}tell me more"][..],
            &["❯\u{a0}first row", "  second row"],
            &["❯\u{a0}1. Yes", "  2. No"],
        ] {
            let prompt = open_command(&draft_screen(options, &[HINT], COLUMNS, draft));
            assert_eq!(prompt.title, "Do you want to proceed?");
            assert!(prompt.options.is_empty(), "the key 1 goes into the text: {prompt:?}");
            assert_eq!(prompt.default_option, None);
            let code = prompt.code.expect("the command");
            assert!(code.text.contains("ls harbor"), "{code:?}");
            assert!(
                !code.text.contains("Yes") && !code.text.contains("Send or clear"),
                "{code:?}"
            );
        }
    }
}

/// The same request must keep its ID while a draft comes and goes.
#[test]
fn a_draft_changes_nothing_but_the_options_of_the_prompt() {
    let mut menu = turn();
    menu.extend(form(COLUMNS));
    menu.extend(rows(&[" ❯ 1. Yes", "   2. No", "", " Esc to cancel · Tab to amend"]));
    let mut with_menu = open_command(&menu);
    assert_eq!(with_menu.options.len(), 2);
    with_menu.options.clear();
    with_menu.default_option = None;
    let with_draft = open_command(&draft_screen(&TWO_OPTIONS, &[HINT], COLUMNS, &["❯\u{a0}tell me more"]));
    assert_eq!(with_draft, with_menu);
}

#[test]
fn the_conversation_keeps_no_row_of_the_menu_above_a_draft() {
    let document = read(&draft_screen(&TWO_OPTIONS, &[HINT], COLUMNS, &["❯\u{a0}tell me more"]));
    let body = format!("{:?}", document.blocks);
    for row in [
        "Do you want to proceed",
        "Send or clear",
        "Bash command",
        "tell me more",
    ] {
        assert!(!body.contains(row), "{row}: {body}");
    }
    assert!(body.contains("I start with the first step."), "{body}");
}

#[test]
fn a_narrow_panel_wraps_the_hint() {
    let hint = ["  Send or clear your message to", "  answer · ctrl+s to stash"];
    let screen = draft_screen(&TWO_OPTIONS, &hint, 34, &["❯\u{a0}tell me more"]);
    assert!(open_command(&screen).options.is_empty());
}

/// Without the complete layout the field decides, as before.
#[test]
fn a_part_of_the_layout_above_a_field_is_no_prompt() {
    let draft = &["❯\u{a0}tell me more"][..];
    let full = draft_screen(&TWO_OPTIONS, &[HINT], COLUMNS, draft);
    let without = |text: &str| -> Vec<String> { full.iter().filter(|row| !row.contains(text)).cloned().collect() };

    let replaced = |from: &str, to: &str| -> Vec<String> { full.iter().map(|row| row.replace(from, to)).collect() };

    let mut hint_alone = turn();
    hint_alone.extend(rows(&[HINT, ""]));
    hint_alone.extend(field(COLUMNS, draft));

    let mut quoted = rows(&[
        "❯ How do I answer?",
        "",
        "● The program asks this:",
        "",
        "  Do you want to proceed?",
    ]);
    quoted.extend(rows(&["  1. Yes", "  2. No", "", HINT, ""]));
    quoted.extend(field(COLUMNS, draft));

    let mut quoted_below_a_rule = rows(&["❯ How do I answer?", "", "● The program asks this:", ""]);
    quoted_below_a_rule.push(format!("  {}", rule(COLUMNS - 2)));
    quoted_below_a_rule.extend(rows(&["  Bash command", "", "  Do you want to proceed?"]));
    quoted_below_a_rule.extend(rows(&["  1. Yes", "  2. No", "", HINT, ""]));
    quoted_below_a_rule.extend(field(COLUMNS, draft));

    let mut text_below_the_hint = full.clone();
    let hint = full.iter().position(|row| row == HINT).expect("hint");
    text_below_the_hint.insert(hint + 1, "  One more row of text.".into());
    text_below_the_hint.insert(hint + 1, String::new());

    let mut answered = full.clone();
    answered.splice(hint..=hint, rows(&["● Bash(ls harbor)", "  ⎿  quay.txt", "", HINT]));

    let marked: Vec<String> = full.iter().map(|row| row.replace("   1. Yes", " ❯ 1. Yes")).collect();

    for (name, screen) in [
        ("the hint alone", hint_alone),
        ("the layout in an answer", quoted),
        ("the layout in an answer below a rule", quoted_below_a_rule),
        ("text below the hint", text_below_the_hint),
        ("output below the menu", answered),
        ("an option with the cursor", marked),
        ("no hint", without("Send or clear")),
        (
            "another sentence",
            replaced("message to answer", "message to answer the harbor"),
        ),
        (
            "another question",
            replaced("Do you want to proceed?", "Is this the right harbor?"),
        ),
        ("no question", without("Do you want to proceed?")),
        ("one option", without("2. No")),
    ] {
        let prompt = read(&screen).permission_prompt;
        assert_eq!(prompt, None, "{name}");
    }
}

/// A form without its field is a screen that the terminal still draws.
#[test]
fn the_layout_without_a_field_has_no_options() {
    let full = draft_screen(&TWO_OPTIONS, &[HINT], COLUMNS, &["❯\u{a0}tell me more"]);
    let hint = full.iter().position(|row| row == HINT).expect("hint");
    let prompt = read(&full[..=hint]).permission_prompt;
    assert!(prompt.is_none_or(|prompt| prompt.options.is_empty()));
}
