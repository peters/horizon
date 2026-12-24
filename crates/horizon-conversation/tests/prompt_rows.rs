//! Rows of an approval prompt as the programs draw them (CONV-30).
use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPrompt, PermissionPromptKind};

const MUTED: &str = "\x1b[0;38;2;168;168;168m";
const LAVENDER: &str = "\x1b[0;38;2;177;185;249m";
const COMMAND: [&str; 8] = [
    "cat > shed/list <<'END'",
    "│ Rake for the north bed",
    "",
    "  Hose, 30 m",
    "END",
    "for tool in rake hose; do",
    "    echo \"$tool\"",
    "done",
];

fn read(kind: AgentKind, screen: &str) -> ConversationDocument {
    build(kind, &TerminalLines::from_raw_lines(0, screen.lines()), None)
}

fn prompt(doc: &ConversationDocument) -> &PermissionPrompt {
    doc.permission_prompt.as_ref().expect("the approval prompt is typed")
}

/// Claude Code 2.1.355 with the command between two dashed rules.
fn claude_bash(rows: &[String], options: &str) -> String {
    let rule = "─".repeat(60);
    let dashes = "╌".repeat(60);
    format!(
        "\x1b[0;38;2;168;168;168;48;2;50;50;50m❯ \x1b[0;38;2;255;255;255;48;2;50;50;50mClean the shed.\x1b[0m\n\n\
         \x1b[0;38;2;255;255;255m●\x1b[0m I write the list.\n\n\
         {MUTED}●\x1b[0m \x1b[0;1mBash\x1b[0m(cat > shed/list)\n{MUTED}  ⎿ \u{a0}Waiting…\x1b[0m\n\n\
         {LAVENDER}{rule}\x1b[0m\n \x1b[0;1;38;2;177;185;249mBash command\x1b[0m\n \
         {MUTED}Write the tools to the list\x1b[0m\n\n\x1b[0;38;2;80;80;80m{dashes}\x1b[0m\n{}\n\
         \x1b[0;38;2;80;80;80m{dashes}\x1b[0m\n\n A variable in this command can't be checked\n\n \
         Do you want to proceed?\n {LAVENDER}❯\x1b[0m {MUTED}1.\x1b[0m {LAVENDER}Yes\x1b[0m\n{options}\n\n \
         {MUTED}tab to amend · esc to cancel\x1b[0m",
        rows.join("\n")
    )
}

fn gutter(rows: &[&str]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            if row.is_empty() {
                " \x1b[0;2m│\x1b[0m".to_owned()
            } else {
                format!(" \x1b[0;2m│\x1b[0m {row}")
            }
        })
        .collect()
}

#[test]
fn a_command_with_a_gutter_is_a_typed_prompt_with_the_exact_command() {
    let options = "   2. Yes, and switch to auto mode · auto mode handles\n      these prompts for you\n   3. No";
    let doc = read(AgentKind::Claude, &claude_bash(&gutter(&COMMAND), options));
    let prompt = prompt(&doc);
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(
        prompt.code.as_ref().map(|code| code.text.as_str()),
        Some(COMMAND.join("\n").as_str())
    );
    assert_eq!(
        prompt.description.as_deref(),
        Some("Write the tools to the list. A variable in this command can't be checked")
    );
    let labels: Vec<&str> = prompt.options.iter().map(|option| option.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Yes",
            "Yes, and switch to auto mode · auto mode handles these prompts for you",
            "No"
        ]
    );
    assert_eq!(prompt.default_option, Some(0));

    assert!(
        !doc.blocks
            .iter()
            .any(|block| matches!(block.body, BlockBody::Question(_)))
    );
    let previews: Vec<&str> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls),
            _ => None,
        })
        .flatten()
        .flat_map(|call| call.preview.iter().map(|row| row.trim()))
        .collect();
    assert_eq!(previews, ["Waiting…"], "the prompt stays out of the tool row");
}

#[test]
fn a_gutter_that_is_not_on_each_row_stays_in_the_command() {
    let mut rows = gutter(&COMMAND);
    rows[1] = " plain row".to_owned();
    let doc = read(AgentKind::Claude, &claude_bash(&rows, "   2. No"));
    let text = &prompt(&doc).code.as_ref().expect("command").text;
    assert!(
        text.starts_with("│ cat > shed/list") && text.contains("plain row"),
        "{text}"
    );
}

#[test]
fn a_frame_outside_the_dashed_rules_is_not_an_approval_prompt() {
    let screen = claude_bash(&gutter(&["ls"]), "   2. No").replace(" Do you want", " │ Do you want");
    assert!(read(AgentKind::Claude, &screen).permission_prompt.is_none());
}

#[test]
fn a_hint_below_an_option_with_room_is_not_a_part_of_its_label() {
    let options = "   2. No, change it\n      shift+tab to approve with this feedback";
    let doc = read(AgentKind::Claude, &claude_bash(&gutter(&["ls"]), options));
    assert_eq!(prompt(&doc).options[1].label, "No, change it");
}

fn codex(title: &str, rows: &str, options: &str) -> String {
    let pad = " ".repeat(60);
    format!(
        "\x1b[1;2m› \x1b[0mWrite the list.\n\n\x1b[2m• \x1b[0mI write the list.\n\n{pad}\n  \x1b[1m{title}\x1b[0m\n{pad}\n\
         {rows}\n{pad}\n\x1b[1m› 1. Yes, proceed (y)\x1b[0m\n{options}\n{pad}\n  \x1b[2mPress enter to confirm or esc to cancel\x1b[0m"
    )
}

#[test]
fn a_codex_command_keeps_its_indentation_and_its_wrapped_option() {
    let doc = read(
        AgentKind::Codex,
        &codex(
            "Would you like to run the following command?",
            "  Environment: local\n\n  Reason: Write the tools?\n\n  $ for tool in rake hose; do\n      echo \"$tool\"\n\n  done",
            "  2. Yes, and don't ask again for commands that start with\n     `for tool` (p)\n  3. No, and tell Codex what to do differently (esc)",
        ),
    );
    let prompt = prompt(&doc);
    assert_eq!(
        prompt.code.as_ref().map(|code| code.text.as_str()),
        Some("for tool in rake hose; do\n    echo \"$tool\"\n\ndone")
    );
    assert_eq!(
        prompt.options[1].label,
        "Yes, and don't ask again for commands that start with `for tool` (p)"
    );
    assert_eq!(
        prompt.options[2].label,
        "No, and tell Codex what to do differently (esc)"
    );
}

#[test]
fn a_codex_edit_prompt_shows_its_destination_as_a_field() {
    let title = "Would you like to make the following edits?";
    let options = "  2. No, and tell Codex what to do differently (esc)";
    let rows = "  Description: Apply proposed file edits\n  Destination:\n  /work/garden/beds.txt";
    let doc = read(AgentKind::Codex, &codex(title, rows, options));
    let edit = prompt(&doc);
    assert_eq!(edit.kind, PermissionPromptKind::Edit);
    assert_eq!(edit.description.as_deref(), Some("Apply proposed file edits"));
    assert!(edit.code.is_none());
    let fields: Vec<_> = edit
        .fields
        .iter()
        .map(|field| (field.label.as_str(), field.value.as_str()))
        .collect();
    assert_eq!(fields, [("Destination", "/work/garden/beds.txt")]);

    let diff = format!("{rows}\n  -north\n  +south");
    let doc = read(AgentKind::Codex, &codex(title, &diff, options));
    let edit = prompt(&doc);
    assert!(
        edit.fields.is_empty()
            && edit
                .code
                .as_ref()
                .is_some_and(|code| code.text.contains("Description:"))
    );
}

/// Claude Code 2.1.355 at 60 columns leaves two columns free in some rows.
#[test]
fn a_long_answer_is_complete_in_a_narrow_panel() {
    let screen = include_str!("fixtures/claude-2-1-355-command-60-columns.txt");
    let doc = read(AgentKind::Claude, screen);
    let labels: Vec<&str> = prompt(&doc)
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(
        labels,
        [
            "Yes",
            "Yes, and don't ask again for printf '%s\\n' alpha beta gamma delta epsilon zeta eta theta iota kappa \
             lambda mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega and rm p0-long.txt commands in \
             /home/demo/work",
            "Yes, and switch to auto mode · auto mode handles these prompts for you",
            "No",
        ]
    );
}

#[test]
fn a_space_in_the_code_colour_stays_outside_the_code_of_a_plan() {
    let (border, rule) = ("─".repeat(60), "╌".repeat(60));
    let code = |text: &str| format!("\x1b[0;38;2;177;185;249m{text}\x1b[0m");
    let screen = format!(
        "❯ Plan the shed.\n\n{border}\n Ready to code?\n Here is Claude's plan:\n\n{rule}\n \
         Add a {}script and run{}once.\n {}first\n{rule}\n\n{border}\n \
         Would you like to proceed?\n\n \
         ❯ 1. Yes, and use auto mode\n   2. Yes, manually approve edits\n   3. Tell Claude what to change\n\n \
         ctrl+g to edit in Vim · esc to cancel",
        code("hello.sh "),
        code(" sh hello.sh "),
        code("ls "),
    );
    let doc = read(AgentKind::Claude, &screen);
    let plan = prompt(&doc);
    assert_eq!(plan.kind, PermissionPromptKind::Plan);
    assert_eq!(
        plan.code.as_ref().map(|code| code.text.as_str()),
        Some("Add a `hello.sh` script and run `sh hello.sh` once.\n`ls` first")
    );
}

/// The plan form of Claude Code 2.1.358. `rows` are its options and all rows below them.
fn claude_plan(columns: usize, rows: &str) -> String {
    let (border, rule) = ("─".repeat(columns), "╌".repeat(columns));
    format!(
        "❯ Plan the pools.\n\n● Updated plan\n  ⎿  /plan to preview\n\n{border}\n Ready to code?\n \
         Here is Claude's plan:\n\n{rule}\n 1. Visit pool 1.\n 2. Visit pool 2.\n{rule}\n\n{border}\n \
         Would you like to proceed?\n\n{rows}\n\n ctrl+g to edit in Vim ·\n esc to cancel"
    )
}

const PLAN_CHOICES: &str = "   1. Yes, and use auto mode\n   2. Yes, manually approve edits\n";

/// Claude Code shows the text of the person in the place of the name of the option.
#[test]
fn the_text_field_of_a_plan_keeps_its_name_when_it_has_text() {
    const FIRST: &str = "   \x1b[38;5;248m1. \x1b[39mYes, and use auto mode\n";
    const CURSOR: &str = "\x1b[38;5;153m❯\x1b[39m";
    const HINT: &str = "\n      \x1b[38;5;248mshift+tab to approve with this feedback\x1b[39m";
    const HINT_40: &str = "\n      shift+tab to approve with this\n      feedback";
    const HINT_30: &str = "\n      shift+tab to approve\n      with this feedback";
    let second = "   \x1b[38;5;248m2. \x1b[39mYes, manually approve edits\n";
    let second_30 = "   2. Yes, manually approve\n      edits\n";
    let wrapped = "use fewer steps, and give the reason for each\n      of the steps that stay in the plan";
    let wrapped_30 = "use fewer steps and\n      explain each line";
    for (columns, rows, in_field) in [
        (
            60,
            format!("{FIRST}{second} {CURSOR} 3. Tell Claude what to change{HINT}"),
            true,
        ),
        (60, format!("{FIRST}{second} {CURSOR} 3. use fewer steps{HINT}"), true),
        (60, format!("{FIRST}{second} {CURSOR} 3. 2{HINT}"), true),
        (60, format!("{FIRST}{second} {CURSOR} 3. {wrapped}{HINT}"), true),
        (
            60,
            format!("{FIRST} {CURSOR} 2. Yes, manually approve edits\n   3. use fewer steps{HINT}"),
            false,
        ),
        // The hint wraps in a narrow terminal, and a short one writes the count of the hidden rows below it.
        (
            40,
            format!("{FIRST}{second} {CURSOR} 3. use fewer steps{HINT_40}"),
            true,
        ),
        (
            30,
            format!("{FIRST}{second_30} {CURSOR} 3. use fewer steps{HINT_30}"),
            true,
        ),
        (
            30,
            format!("{FIRST}{second_30} {CURSOR} 3. {wrapped_30}{HINT_30}\n ↑ 5 more lines"),
            true,
        ),
        (
            30,
            format!(" {CURSOR} 1. Yes, and use auto mode\n{second_30}   3. use fewer steps{HINT_30}"),
            false,
        ),
    ] {
        let doc = read(AgentKind::Claude, &claude_plan(columns, &rows));
        let plan = prompt(&doc);
        assert_eq!(plan.kind, PermissionPromptKind::Plan, "{rows}");
        let labels: Vec<&str> = plan.options.iter().map(|option| option.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Yes, and use auto mode",
                "Yes, manually approve edits",
                "Tell Claude what to change"
            ],
            "{rows}"
        );
        for option in 0..3 {
            assert_eq!(plan.choice_needs_terminal(option), in_field || option == 2, "{rows}");
            assert_eq!(plan.choice_writes_no_key(option), in_field, "{rows}");
        }
    }
}

/// A short terminal does not show the first rows of the form, so the reader cannot prove its frame. A very narrow one
/// also wraps the question and the name of the field.
#[test]
fn the_text_field_of_a_plan_keeps_its_name_in_a_terminal_that_hides_the_top_of_the_form() {
    let short = format!(
        " 2. Visit pool 2.\n{}\n\n{}\n Would you like to proceed?\n\n{PLAN_CHOICES}",
        "╌".repeat(60),
        "─".repeat(60)
    );
    let narrow = format!(
        "{}\n Would you like to\n proceed?\n\n   1. Yes, and use auto\n      mode\n   2. Yes, manually\n      approve edits\n",
        "─".repeat(24)
    );
    let hint = "      shift+tab to approve with this feedback\n ↑ 13 more lines\n esc to cancel";
    let narrow_hint = "      shift+tab to\n      approve with this\n      feedback\n ↑ 7 more lines\n esc to cancel";
    for (screen, named) in [
        (format!("{short} ❯ 3. use fewer steps\n{hint}"), true),
        (format!("{short} ❯ 3. use fewer steps\n esc to cancel"), false),
        (format!("{narrow} ❯ 3. use fewer steps\n{narrow_hint}"), true),
        (
            format!("{narrow} ❯ 3. Tell Claude what\n      to change\n{narrow_hint}"),
            true,
        ),
    ] {
        let doc = read(AgentKind::Claude, &screen);
        let plan = prompt(&doc);
        assert_eq!(plan.options.len(), 3, "{screen}");
        assert_eq!(plan.options[2].label == "Tell Claude what to change", named, "{screen}");
        for option in 0..3 {
            assert!(plan.choice_needs_terminal(option), "{screen}");
            assert!(plan.choice_writes_no_key(option), "{screen}");
        }
    }
}

/// The text of the plan can have the words of the hint, so only the rows directly below the option count.
#[test]
fn a_last_plan_option_that_the_reader_cannot_name_gets_no_key() {
    let hint = "shift+tab to approve with this feedback";
    for (below, in_field) in [
        ("", true),
        ("", false),
        (&*format!("\n\n {hint}"), true),
        (&*format!("\n\n      {hint}"), false),
        (&*format!("\n {hint}"), true),
        ("\n      shift+tab to go on", false),
        // The program can read a row of the text as an option of its own.
        ("\n      4. and a last check", true),
    ] {
        let rows = if in_field {
            format!("{PLAN_CHOICES} ❯ 3. use fewer steps{below}")
        } else {
            format!("{}   3. use fewer steps{below}", PLAN_CHOICES.replace("   2.", " ❯ 2."))
        };
        let doc = read(AgentKind::Claude, &claude_plan(60, &rows));
        let plan = prompt(&doc);
        assert_eq!(plan.kind, PermissionPromptKind::Plan, "{rows}");
        assert_eq!(plan.options[2].label, "use fewer steps", "{rows}");
        for option in 0..3 {
            let field = in_field || option == 2;
            assert_eq!(plan.choice_needs_terminal(option), field, "{rows}");
            assert_eq!(plan.choice_writes_no_key(option), field, "{rows}");
        }
    }
}

#[test]
fn a_last_plan_option_with_a_known_answer_keeps_its_label_and_its_key() {
    for last in ["No, keep planning", "Yes, and bypass permissions"] {
        for rows in [
            format!("{PLAN_CHOICES} ❯ 3. {last}"),
            format!("{PLAN_CHOICES} ❯ 3. {last}\n\n shift+tab to approve with this feedback"),
        ] {
            let doc = read(AgentKind::Claude, &claude_plan(60, &rows));
            let plan = prompt(&doc);
            assert_eq!(plan.kind, PermissionPromptKind::Plan);
            assert_eq!(plan.options[2].label, last);
            assert!((0..3).all(|option| !plan.choice_needs_terminal(option) && !plan.choice_writes_no_key(option)));
        }
    }
}
