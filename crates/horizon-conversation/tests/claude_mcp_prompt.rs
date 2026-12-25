//! The forms of Claude Code 2.1.358 that ask `Do you want to proceed?` for a tool.
//!
//! The screens are recordings with a synthetic server and requests.

use horizon_conversation::document::build;
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, PermissionPrompt, PermissionPromptKind};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!("fixtures/claude-2-1-358-", $name, ".txt"))
    };
}

const DESCRIBED: &str = screen!("mcp-prompt-described");
const DESCRIBED_60: &str = screen!("mcp-prompt-described-60-columns");
const PLAIN: &str = screen!("mcp-prompt-plain");
const NO_ARGUMENTS: &str = screen!("mcp-prompt-no-arguments");
const OPTION_TEXT: &str = screen!("mcp-prompt-option-text-60-columns");
const RULE_TEXT: &str = screen!("mcp-prompt-rule-text-60-columns");
const FORM_IN_ARGUMENT: &str = screen!("mcp-prompt-form-in-argument-60-columns");
const ODD_NAME: &str = screen!("mcp-prompt-odd-name");
const CUT_NAME: &str = screen!("mcp-prompt-cut-name-60-columns");
const CUT_DESCRIPTION: &str = screen!("mcp-prompt-cut-description-60-columns");
const WEB_SEARCH: &str = screen!("web-search-prompt-60-columns");
const READ_FILE: &str = screen!("read-file-prompt-60-columns");
const COMMAND: &str = screen!("command-with-heading-60-columns");

const ALL: [(&str, &str); 13] = [
    ("described", DESCRIBED),
    ("described, 60 columns", DESCRIBED_60),
    ("plain", PLAIN),
    ("no arguments", NO_ARGUMENTS),
    ("option text", OPTION_TEXT),
    ("rule text", RULE_TEXT),
    ("form in argument", FORM_IN_ARGUMENT),
    ("odd name", ODD_NAME),
    ("cut name", CUT_NAME),
    ("cut description", CUT_DESCRIPTION),
    ("web search", WEB_SEARCH),
    ("read file", READ_FILE),
    ("command", COMMAND),
];

const TOOL_IN_PROJECT: &str = "Yes, and don't ask again for this tool in this project";

fn read(screen: &str) -> ConversationDocument {
    let lines = TerminalLines {
        base_line: 0,
        lines: screen.trim_end().lines().map(TerminalLine::from_raw).collect(),
    };
    let doc = build(AgentKind::Claude, &lines, None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn tool_prompt(screen: &str) -> PermissionPrompt {
    let doc = read(screen);
    assert!(
        !doc.blocks
            .iter()
            .any(|block| matches!(block.body, BlockBody::Question(_))),
        "an approval is not a question"
    );
    let prompt = doc.permission_prompt.expect("an open permission prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Tool, "{prompt:?}");
    prompt
}

/// Checks that `prompt` has the answers `labels` and that each sends its own number.
fn assert_answers(prompt: &PermissionPrompt, labels: &[&str]) {
    let answers: Vec<(&str, &[u8])> = prompt
        .options
        .iter()
        .map(|option| (&option.label[..], &option.send_bytes[..]))
        .collect();
    let keys = [b"1", b"2", b"3"];
    let expected: Vec<(&str, &[u8])> = labels.iter().zip(keys).map(|(label, key)| (*label, &key[..])).collect();
    assert_eq!(answers, expected);
}

fn arguments(prompt: &PermissionPrompt) -> &str {
    prompt.code.as_ref().map_or("", |code| &code.text)
}

fn has_answer_button(screen: &str) -> bool {
    let doc = read(screen);
    let in_prompt = doc
        .permission_prompt
        .as_ref()
        .is_some_and(|prompt| !prompt.options.is_empty());
    let in_question = doc
        .blocks
        .iter()
        .any(|block| matches!(&block.body, BlockBody::Question(question) if !question.options.is_empty()));
    in_prompt || in_question
}

/// The rows of `screen` without their colors.
fn plain_rows(screen: &str) -> Vec<String> {
    screen
        .lines()
        .map(|row| TerminalLine::from_raw(row).text.trim_end().to_owned())
        .collect()
}

fn opening_rule(rows: &[String]) -> usize {
    rows.iter()
        .rposition(|row| row.starts_with("──"))
        .expect("the opening rule")
}

#[test]
fn a_described_mcp_tool_shows_its_name_its_arguments_and_the_text_of_the_server() {
    let path = "Yes, and don't ask again for demo — List Trails commands in /home/demo/garden";
    for (screen, scope) in [(DESCRIBED, path), (DESCRIBED_60, TOOL_IN_PROJECT)] {
        let prompt = tool_prompt(screen);
        assert_eq!(prompt.title, "Do you want to proceed?");
        assert_eq!(prompt.target.as_deref(), Some("demo — List Trails Tool: (MCP)"));
        assert_eq!(arguments(&prompt), "region: \"north\"");
        assert_eq!(prompt.description.as_deref(), Some("List the trails of a region"));
        assert_answers(&prompt, &["Yes", scope, "No"]);
    }
}

#[test]
fn an_mcp_tool_without_a_description_is_not_a_command() {
    for (screen, name, values) in [
        (PLAIN, "demo — Bare Tool: (MCP)", "region: \"north\""),
        (NO_ARGUMENTS, "demo — Bare No Values Tool: (MCP)", ""),
    ] {
        let prompt = tool_prompt(screen);
        assert_eq!(prompt.target.as_deref(), Some(name));
        assert_eq!(prompt.description, None);
        assert_eq!(arguments(&prompt), values);
        assert_eq!(prompt.options.len(), 3);
    }
}

#[test]
fn text_of_the_server_or_of_the_model_stays_text() {
    let options = tool_prompt(OPTION_TEXT);
    assert_eq!(options.target.as_deref(), Some("demo — Trick Options Tool: (MCP)"));
    assert_eq!(arguments(&options), "region: \"north\"");

    let rules = tool_prompt(RULE_TEXT);
    assert_eq!(rules.target.as_deref(), Some("demo — Trick Rules Tool: (MCP)"));
    assert_eq!(arguments(&rules), "region: \"north\"");

    let argument = tool_prompt(FORM_IN_ARGUMENT);
    assert_eq!(argument.target.as_deref(), Some("demo — List Trails Tool: (MCP)"));
    assert_eq!(argument.description.as_deref(), Some("List the trails of a region"));
    let text = arguments(&argument);
    for part in ["region: \"north\"", "About the demo", "Read only", "❯ 1. Yes"] {
        assert!(text.contains(part), "{part}: {text}");
    }

    for prompt in [&options, &rules, &argument] {
        assert_answers(prompt, &["Yes", TOOL_IN_PROJECT, "No"]);
    }

    let name = tool_prompt(ODD_NAME);
    let target = name.target.as_deref().expect("a name");
    assert!(target.starts_with("demo — List - north "), "{target}");
    assert!(target.ends_with("[… Tool: (MCP)"), "{target}");
    assert_eq!(name.description.as_deref(), Some("Save one trail"));
    assert_answers(&name, &["Yes", "No"]);
}

#[test]
fn a_part_that_claude_code_cuts_stays_marked() {
    let name = tool_prompt(CUT_NAME);
    assert_eq!(
        name.target.as_deref(),
        Some("demo — Mark Each Bench And Each Bridge This Year To… (MCP)")
    );
    for screen in [CUT_DESCRIPTION, OPTION_TEXT, RULE_TEXT, WEB_SEARCH] {
        let description = tool_prompt(screen).description.expect("a description");
        assert!(
            description.ends_with("… (ctrl+o to expand description)"),
            "{description}"
        );
    }
}

#[test]
fn a_web_search_and_a_file_to_read_are_approvals_of_a_tool() {
    let search = tool_prompt(WEB_SEARCH);
    assert_eq!(search.target.as_deref(), Some("Web Search"));
    assert!(
        arguments(&search).ends_with("need paint before the summer.\")"),
        "{search:?}"
    );
    assert_answers(&search, &["Yes", TOOL_IN_PROJECT, "No"]);

    let file = tool_prompt(READ_FILE);
    assert_eq!(file.target.as_deref(), Some("Read file"));
    assert!(format!("{file:?}").contains("Read(/srv/trails/list.txt)"), "{file:?}");
    let scope = "Yes, allow reading from /srv/trails during this session";
    assert_answers(&file, &["Yes", scope, "No"]);
}

#[test]
fn a_command_with_the_rows_of_a_form_is_one_command() {
    let prompt = read(COMMAND).permission_prompt.expect("an open permission prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.description.as_deref(), Some("Write the rows"));
    assert!(arguments(&prompt).starts_with("touch old.txt\n"), "{prompt:?}");
    assert_eq!(prompt.options.len(), 4);
}

/// The panel does not always keep the first rows. A row of a command or of an argument must then not
/// become the heading, so no start below the opening rule gives an answer button.
#[test]
fn a_form_without_its_first_rows_has_no_answer_button() {
    for (name, screen) in ALL {
        let rows: Vec<&str> = screen.lines().collect();
        let rule = opening_rule(&plain_rows(screen));
        assert!(has_answer_button(&rows[rule..].join("\n")), "{name}: complete");
        let title = plain_rows(screen)
            .iter()
            .rposition(|row| row == " Do you want to proceed?")
            .expect("the question");
        for start in rule + 1..=title {
            assert!(
                !has_answer_button(&rows[start..].join("\n")),
                "{name}: from {:?}",
                rows[start]
            );
        }
    }
}

/// A change of one row of the recorded form gives the card without answers.
#[test]
fn a_form_with_an_unknown_row_has_no_answer_button() {
    let rows = plain_rows(DESCRIBED_60);
    let row = |text: &str| rows.iter().rposition(|row| row.starts_with(text)).expect(text);
    let dashed = rows[row("╌╌")].clone();
    let change = |at: usize, new: &[&str], replaced: usize| {
        let mut rows = rows.clone();
        rows.splice(at..at + replaced, new.iter().map(|row| (*row).to_owned()));
        rows.join("\n")
    };
    let (rule, name) = (opening_rule(&rows), row(" demo — List"));
    let (value, about, text) = (row(" region:"), row(" About the"), row(" │ List"));
    let question = row(" Do you want to proceed?");
    assert!(has_answer_button(&rows.join("\n")));

    for (case, screen) in [
        (
            "a third dashed rule",
            change(value + 1, &[&dashed, " region: \"south\""], 0),
        ),
        ("one dashed rule", change(value + 1, &[], 1)),
        (
            "a second question",
            change(question, &[" Do you want to proceed?", ""], 0),
        ),
        (
            "a row below the question",
            change(question + 1, &[" for each trail"], 0),
        ),
        ("a row in the first column", change(value, &["region: \"south\""], 0)),
        ("no heading", change(rule + 1, &[], 1)),
        ("another heading", change(rule + 1, &[" Tool use (demo)"], 1)),
        ("a second row in the name", change(name + 1, &[" and more"], 0)),
        (
            "a name without a server",
            change(name, &[" — List Trails Tool: (MCP)"], 1),
        ),
        (
            "a name without its end",
            change(name, &[" demo — List Trails Tool:"], 1),
        ),
        (
            "another name",
            change(about, &[" About the demo — Read Trails Tool:"], 1),
        ),
        ("an empty name", change(about, &[" About the  Tool:"], 1)),
        ("a cut name without its server", change(about, &[" About the dem…"], 1)),
        (
            "a text without its bar",
            change(text, &[" List the trails of a region"], 1),
        ),
        ("a row below the text", change(text + 1, &["", " Read only"], 0)),
    ] {
        assert!(!has_answer_button(&screen), "{case}");
    }
}

/// A short panel holds only the end of a plan. The answers of a plan prove the form.
#[test]
fn a_plan_without_its_first_rows_shows_no_plan_text() {
    let screen = |answer: &str| {
        format!("  2. Paint the bench\n\n Would you like to proceed?\n\n ❯ 1. {answer}\n   2. No, keep planning\n")
    };
    let prompt = tool_prompt(&screen("Yes, manually approve edits"));
    assert_eq!((prompt.target, prompt.code, prompt.description), (None, None, None));
    assert_eq!(prompt.options.len(), 2);
    assert!(!has_answer_button(&screen("Paint the bridge")));
}
