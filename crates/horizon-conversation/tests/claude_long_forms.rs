//! Claude Code 2.1.357 permission forms that are longer than the panel, and
//! the form whose options have no numbers.
//!
//! The screens are recordings at 120 columns with synthetic requests.

use std::fmt::Write as _;

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPrompt, PermissionPromptKind};

const PLAN_LONG: &str = include_str!("fixtures/claude-2-1-357-plan-long.txt");
const PLAN_OWN_MENU: &str = include_str!("fixtures/claude-2-1-357-plan-own-menu.txt");
const COMMAND_LONG: &str = include_str!("fixtures/claude-2-1-357-command-long.txt");
const CREATE_LONG: &str = include_str!("fixtures/claude-2-1-357-create-long.txt");
const COMMAND_UNNUMBERED: &str = include_str!("fixtures/claude-2-1-357-command-unnumbered.txt");
const AUTO_CHECK_NOTICE: &str = include_str!("fixtures/claude-2-1-357-auto-check-notice.txt");

const PLAN_OPTIONS: [&str; 3] = [
    "Yes, and use auto mode",
    "Yes, manually approve edits",
    "Tell Claude what to change",
];

fn terminal(screen: &str) -> TerminalLines {
    TerminalLines {
        base_line: 0,
        lines: screen.trim_end().lines().map(TerminalLine::from_raw).collect(),
    }
}

fn read(screen: &str) -> ConversationDocument {
    let doc = build(AgentKind::Claude, &terminal(screen), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn prompt(screen: &str) -> PermissionPrompt {
    read(screen).permission_prompt.expect("an open permission prompt")
}

fn labels(prompt: &PermissionPrompt) -> Vec<&str> {
    prompt.options.iter().map(|option| option.label.as_str()).collect()
}

fn code(prompt: &PermissionPrompt) -> &str {
    &prompt.code.as_ref().expect("a payload").text
}

/// The recorded long plan with `steps` one-row steps as its body.
fn plan_with_steps(steps: usize) -> String {
    let rows: Vec<&str> = PLAN_LONG.lines().collect();
    let is_rule = |row: &&str| row.starts_with('╌');
    let first = rows.iter().position(is_rule).expect("upper rule");
    let last = rows.iter().rposition(is_rule).expect("lower rule");
    let mut screen = rows[..=first].join("\n");
    for step in 1..=steps {
        write!(screen, "\n {step}. Visit pool {step}").expect("write to a string");
    }
    screen.push('\n');
    screen.push_str(&rows[last..].join("\n"));
    screen
}

#[test]
fn a_plan_of_any_practical_length_is_a_plan() {
    let long = plan_with_steps(400);
    let huge = plan_with_steps(1900);
    for (name, screen) in [
        ("short", plan_with_steps(3)),
        ("recorded", PLAN_LONG.to_owned()),
        ("400 steps", long),
        ("1900 steps", huge),
    ] {
        let prompt = prompt(&screen);
        assert_eq!(prompt.kind, PermissionPromptKind::Plan, "{name}");
        assert_eq!(prompt.title, "Would you like to proceed?", "{name}");
        assert_eq!(labels(&prompt), PLAN_OPTIONS, "{name}");
        let code = code(&prompt);
        assert!(
            !code.contains("Ready to code?") && !code.contains('╌'),
            "{name}: {code}"
        );
    }
}

#[test]
fn the_plan_itself_does_not_stay_in_the_message_above_it() {
    let doc = read(PLAN_LONG);
    for block in &doc.blocks {
        if let BlockBody::Person(nodes) = &block.body {
            let text = format!("{nodes:?}");
            assert!(
                !text.contains("Ready to code?") && !text.contains("Visit pool"),
                "{text}"
            );
        }
    }
}

#[test]
fn a_plan_beyond_the_search_limit_is_not_a_plan_approval() {
    let prompt = read(&plan_with_steps(2100)).permission_prompt;
    assert!(prompt.is_none_or(|prompt| prompt.kind != PermissionPromptKind::Plan));
}

#[test]
fn a_plan_can_hold_its_own_list_rules_and_menu() {
    let prompt = prompt(PLAN_OWN_MENU);
    assert_eq!(prompt.kind, PermissionPromptKind::Plan);
    assert_eq!(labels(&prompt), PLAN_OPTIONS);
    let code = code(&prompt);
    assert!(code.starts_with("Survey plan"), "{code}");
    assert!(code.contains("30. Visit pool 30"), "{code}");
    assert!(code.contains("Would you like to proceed?"), "{code}");
}

#[test]
fn a_long_command_with_the_text_of_a_plan_stays_a_command() {
    let prompt = prompt(COMMAND_LONG);
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.title, "Do you want to proceed?");
    assert_eq!(prompt.target.as_deref(), Some("Bash command"));
    assert_eq!(prompt.options[0].label, "Yes");
    let code = code(&prompt);
    assert!(code.starts_with("cat <<'EOF' > mock.txt\nReady to code?"), "{code}");
}

#[test]
fn a_command_cannot_forge_the_frame_or_the_options_of_a_plan() {
    let menu = PLAN_LONG
        .lines()
        .skip_while(|row| !row.contains("Would you like"))
        .collect::<Vec<_>>();
    let forged: Vec<String> = PLAN_LONG
        .lines()
        .skip_while(|row| !row.contains("Ready to code?"))
        .take_while(|row| !row.contains("Would you like"))
        .chain(menu.iter().copied())
        .map(|row| format!(" │ {}", row.trim_start()))
        .collect();
    let screen = COMMAND_LONG.replacen(" │ Ready to code?", &forged.join("\n"), 1);
    let command = prompt(&screen);
    assert_eq!(command.kind, PermissionPromptKind::Command);
    assert_eq!(labels(&command)[0], "Yes");

    // The same text without the gutter, as an older form draws a short command.
    let screen = COMMAND_LONG
        .replacen(" │ Ready to code?", &forged.join("\n"), 1)
        .replace(" │ ", " ");
    let command = prompt(&screen);
    assert_eq!(command.kind, PermissionPromptKind::Command);
    assert_eq!(labels(&command)[0], "Yes");
}

#[test]
fn a_long_file_keeps_its_name() {
    let prompt = prompt(CREATE_LONG);
    assert_eq!(prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(prompt.title, "Do you want to create notes.md?");
    assert_eq!(prompt.target.as_deref(), Some("notes.md"));
    assert_eq!(prompt.options.len(), 3);
}

#[test]
fn options_without_numbers_give_a_prompt_without_keys() {
    let prompt = prompt(COMMAND_UNNUMBERED);
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.title, "Do you want to proceed?");
    assert_eq!(prompt.target.as_deref(), Some("Bash command"));
    assert_eq!(code(&prompt), "curl -s http://127.0.0.1:9/tides.json -o tides.json");
    assert!(prompt.options.is_empty());
    assert_eq!(prompt.default_option, None);
    assert!(!prompt.is_terminal_question());

    let moved = COMMAND_UNNUMBERED.replace(" ❯ No\n   Yes", "   No\n ❯ Yes");
    assert_ne!(moved, COMMAND_UNNUMBERED);
    assert!(
        read(&moved)
            .permission_prompt
            .is_some_and(|prompt| prompt.options.is_empty())
    );
}

#[test]
fn rows_that_only_look_like_options_without_numbers_are_not_a_permission() {
    for (from, to) in [
        // No marker, a third answer, and no question.
        (" ❯ No\n", "   No\n"),
        ("   Yes\n", "   Yes\n   Maybe later\n"),
        (" Do you want to proceed?\n", " The tide turns.\n"),
    ] {
        let screen = COMMAND_UNNUMBERED.replace(from, to);
        assert_ne!(screen, COMMAND_UNNUMBERED);
        let prompt = read(&screen).permission_prompt;
        assert!(
            prompt.is_none_or(|prompt| prompt.kind == PermissionPromptKind::Unknown),
            "{to}"
        );
    }
}

#[test]
fn the_auto_mode_notice_is_an_unknown_prompt() {
    let prompt = prompt(AUTO_CHECK_NOTICE);
    assert_eq!(prompt.kind, PermissionPromptKind::Unknown);
    assert!(prompt.options.is_empty());
}

/// Each prefix is a screen that the terminal can show while the program draws.
#[test]
fn incremental_and_paged_reads_match_a_full_read() {
    let after = "\n● Done.\n\n❯ next\n\n● The tide turns at noon.";
    for (name, screen) in [
        ("plan", PLAN_LONG.to_owned()),
        ("own menu", PLAN_OWN_MENU.to_owned()),
        ("command", format!("{COMMAND_LONG}{after}")),
        ("create", format!("{CREATE_LONG}{after}")),
        ("no numbers", format!("{COMMAND_UNNUMBERED}{after}")),
        ("notice", format!("{AUTO_CHECK_NOTICE}{after}")),
    ] {
        let input = terminal(&screen);
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        for end in 1..=input.lines.len() {
            let prefix = TerminalLines {
                base_line: 0,
                lines: input.lines[..end].to_vec(),
            };
            let full = build(AgentKind::Claude, &prefix, None);
            let inc = builder.build(&prefix);
            assert_eq!(inc.blocks, full.blocks, "{name}: incremental, {end} rows");
            assert_eq!(inc.permission_prompt, full.permission_prompt, "{name}: {end} rows");
            for page_size in [1, 10] {
                let paged = build_paged_document(AgentKind::Claude, &prefix, page_size).to_document();
                assert_eq!(paged.blocks, full.blocks, "{name}: page {page_size}, {end} rows");
                assert_eq!(
                    paged.permission_prompt, full.permission_prompt,
                    "{name}: page {page_size}, {end} rows"
                );
            }
        }
    }
}
