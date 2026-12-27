//! Local actions in Claude Code do not create turns or extend replies (CONV-114).

#[path = "common/clear_mark.rs"]
mod clear_mark;

use clear_mark::{MARK, marked_lines};
use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, ToolCall, derive_why_summary, sanitize_outline_row_text,
};

fn document(lines: &[&str]) -> ConversationDocument {
    build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, lines), None)
}

fn assert_one_turn(doc: &ConversationDocument, prompt: &str) {
    let outline: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Person(nodes) => Some(sanitize_outline_row_text(nodes)),
            _ => None,
        })
        .collect();
    assert_eq!(outline, [prompt]);
    let why = derive_why_summary(doc, false);
    assert_eq!(why.asks.len(), 1);
    assert_eq!(why.asks[0].text, prompt);
}

fn shell_call(command: &str, output: &[&str]) -> ToolCall {
    ToolCall {
        name: "Shell (you)".to_owned(),
        argument: command.to_owned(),
        preview: output.iter().map(|line| (*line).to_owned()).collect(),
    }
}

#[test]
fn local_controls_leave_only_the_submitted_turn() {
    let doc = document(&[
        "❯ /rename Notes",
        "  ⎿  Session renamed to Notes",
        "",
        "❯ /remote-control",
        "",
        "❯ Check",
        "",
        "● Ready",
    ]);
    assert_one_turn(&doc, "Check");
    let expected = document(&["", "", "", "", "", "❯ Check", "", "● Ready"]);
    assert_eq!(doc.blocks, expected.blocks);
}

#[test]
fn shell_command_and_output_stay_out_of_the_reply() {
    let doc = document(&["❯ Test", "", "● Ready", "", "! echo hello", "  ⎿  hello"]);
    assert_one_turn(&doc, "Test");
    assert_eq!(doc.blocks.len(), 3);
    assert_eq!(doc.blocks[..2], document(&["❯ Test", "", "● Ready"]).blocks);
    assert_eq!(doc.blocks[2].id.line(), 4);
    assert_eq!(
        doc.blocks[2].body,
        BlockBody::ToolRun(vec![shell_call("echo hello", &["hello"])])
    );
}

// Synthetic prompt bands and hooks in the inline layout of Claude Code 2.1.346.
const RENAME: &str = "\x1b[38;5;246;48;5;237m❯ \x1b[38;5;231m/rename Field Notes\x1b[0m";
const RENAMED: &str = "\x1b[38;5;246m  ⎿ \u{a0}\x1b[0mSession renamed to: Field Notes";
const REMOTE: &str = "\x1b[38;5;246;48;5;237m❯ \x1b[38;5;231m/remote-control            \x1b[0m";
const REMOTE_RESULT: &str = "\x1b[38;5;246m  ⎿ \u{a0}\x1b[0m/remote-control is available with";
const CHECK: &str = "\x1b[38;5;246;48;5;237m❯ \x1b[38;5;231mCheck\x1b[0m";
const SHELL: &str = "\x1b[38;5;213;48;5;237m! \x1b[38;5;231mecho hello       \x1b[0m";
const OUTPUT: &str = "\x1b[38;5;246m  ⎿ \u{a0}\x1b[0mhello";

#[test]
fn prompt_band_controls_hide_their_wrapped_results_and_only_their_results() {
    for lines in [
        &[RENAME, RENAMED][..],
        &[REMOTE],
        &[REMOTE, REMOTE_RESULT, "     this plan."],
    ] {
        let doc = document(lines);
        assert!(!doc.has_conversation_form, "{:?}", doc.blocks);
        assert_eq!(doc.blocks, []);
    }
    let doc = document(&[
        CHECK,
        "● Ready",
        RENAME,
        RENAMED,
        REMOTE,
        REMOTE_RESULT,
        "     this plan.",
        "",
        REMOTE,
    ]);
    assert_one_turn(&doc, "Check");
    assert_eq!(doc.blocks, document(&[CHECK, "● Ready"]).blocks);
}

#[test]
fn shell_call_keeps_both_real_replies_even_when_the_command_appears_in_prose() {
    let reply = "● Try echo hello!";
    let doc = document(&[CHECK, reply, "", RENAME, RENAMED, REMOTE, SHELL, OUTPUT, "", "● Done"]);
    assert_one_turn(&doc, "Check");
    assert_eq!(doc.blocks.len(), 4, "{:?}", doc.blocks);
    assert_eq!(doc.blocks[..2], document(&[CHECK, reply]).blocks);
    assert_eq!(doc.blocks[2].id.line(), 6);
    assert_eq!(
        doc.blocks[2].body,
        BlockBody::ToolRun(vec![shell_call("echo hello", &["hello"])])
    );
    assert_eq!(doc.blocks[3].body, document(&["● Done"]).blocks[0].body);
}

#[test]
fn shell_output_does_not_join_the_previous_tool_or_set_the_model() {
    let model = "\x1b[38;5;246;48;5;237m❯ /model\x1b[0m";
    let current = "\x1b[38;5;246m  ⎿ \u{a0}\x1b[0mSet model to \x1b[38;5;153mSonnet\x1b[0m";
    let fake = "\x1b[38;5;246m  ⎿ \u{a0}\x1b[0mSet model to \x1b[38;5;153mOpus\x1b[0m";
    let input = TerminalLines::from_raw_lines(
        50,
        [
            model,
            current,
            CHECK,
            "● Bash(echo first)",
            "  ⎿  first",
            SHELL,
            fake,
            "     more text",
            "● Done",
        ],
    );
    let doc = build(AgentKind::Claude, &input, None);
    assert_one_turn(&doc, "Check");
    let info = horizon_conversation::extract_model_info(AgentKind::Claude, &input);
    assert_eq!(info.as_ref().map(|info| info.model.as_str()), Some("Sonnet"));
    let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
        panic!("{:?}", doc.blocks)
    };
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].name, "Bash");
    assert_eq!(calls[0].preview, ["first"]);
    assert_eq!(calls[1], shell_call("echo hello", &["Set model to Opus", "more text"]));
}

#[test]
fn custom_prompts_and_unproved_controls_stay_visible() {
    let custom = "\x1b[38;5;246;48;5;237m❯ /tide now\x1b[0m";
    for (echo, result, expected) in [
        (custom, "", "/tide now"),
        (custom, OUTPUT, "/tide now"),
        (RENAME, "", "/rename Field Notes"),
        (RENAME, "  ⎿  Session renamed to Field Notes", "/rename Field Notes"),
        ("❯ /rename Notes", "  ⎿  Session renamed to Other", "/rename Notes"),
        ("❯ /remote-control please", "", "/remote-control please"),
        ("❯ /remote-control", OUTPUT, "/remote-control"),
    ] {
        let doc = document(&[echo, result, "● Done"]);
        let BlockBody::Person(nodes) = &doc.blocks[0].body else {
            panic!("{:?}", doc.blocks)
        };
        assert_eq!(sanitize_outline_row_text(nodes), expected);
        assert_eq!(
            doc.blocks.last().map(|block| &block.body),
            Some(&document(&["● Done"]).blocks[0].body)
        );
    }
}

#[test]
fn ordinary_exclamations_and_quoted_examples_are_not_shell_calls() {
    for (echo, result) in [
        ("! echo hello", ""),
        ("! echo hello", "  ⎿ hello"),
        ("!echo hello", "  ⎿  hello"),
        ("  ! echo hello", "  ⎿  hello"),
        ("\x1b[38;5;213m! echo hello\x1b[0m", OUTPUT),
        ("\x1b[48;5;237m! echo hello\x1b[0m", OUTPUT),
        ("\x1b[38;5;213;48;5;237m!\x1b[0m echo hello", OUTPUT),
        (SHELL, "  ⎿  hello"),
    ] {
        let doc = document(&["● Example!", "", echo, result]);
        let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
            panic!("{:?}", doc.blocks)
        };
        assert!(sanitize_outline_row_text(nodes).contains("echo hello"), "{echo:?}");
        assert!(doc.blocks.iter().all(|b| {
            !matches!(&b.body, BlockBody::ToolRun(calls) if calls.iter().any(|call| call.name == "Shell (you)"))
        }));
    }
}

#[test]
fn local_action_rows_in_a_fenced_example_stay_in_the_example() {
    let doc = document(&[
        CHECK,
        "● Example",
        "  ```text",
        SHELL,
        OUTPUT,
        RENAME,
        RENAMED,
        REMOTE,
        "  ```",
    ]);
    assert_one_turn(&doc, "Check");
    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("{:?}", doc.blocks)
    };
    let text = sanitize_outline_row_text(nodes);
    for fragment in [
        "echo hello",
        "/rename Field Notes",
        "Session renamed to",
        "/remote-control",
    ] {
        assert!(text.contains(fragment), "{text}");
    }
    assert_eq!(doc.blocks.len(), 2);
}

#[test]
fn streamed_and_paged_actions_agree_with_a_single_pass() {
    let mut input = TerminalLines::from_raw_lines(
        90,
        [
            CHECK,
            "● Ready",
            "",
            RENAME,
            RENAMED,
            REMOTE,
            REMOTE_RESULT,
            "     this plan.",
            "",
            SHELL,
            OUTPUT,
            "",
            "● Done",
            REMOTE,
        ],
    );
    let mut builder = horizon_conversation::IncrementalDocumentBuilder::new(AgentKind::Claude);
    for row in std::mem::take(&mut input.lines) {
        input.lines.push(row);
        let full = build(AgentKind::Claude, &input, None);
        assert_eq!(builder.build(&input).blocks, full.blocks);
        for size in [1, 2, 3, 5, 8] {
            let paged = horizon_conversation::build_paged_document(AgentKind::Claude, &input, size).to_document();
            assert_eq!(paged.blocks, full.blocks);
        }
    }
}

#[test]
fn shell_alone_creates_no_turn_or_agent_picture() {
    let doc = document(&["! echo chart.png", "  ⎿  image.png"]);
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 1, "{:?}", doc.blocks);
    assert_eq!(
        doc.blocks[0].body,
        BlockBody::ToolRun(vec![shell_call("echo chart.png", &["image.png"])])
    );
    assert!(derive_why_summary(&doc, false).is_empty());
    assert!(document(&["● Bash(echo chart.png)", "  ⎿  image.png"]).has_embeds());
}

#[test]
fn a_fence_on_the_reply_marker_protects_control_examples() {
    let doc = document(&[CHECK, "● ```text", RENAME, RENAMED, REMOTE, SHELL, OUTPUT, "  ```"]);
    assert_one_turn(&doc, "Check");
    assert_eq!(doc.blocks.len(), 2);
    let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
        panic!("{:?}", doc.blocks)
    };
    let text = sanitize_outline_row_text(nodes);
    assert!(text.contains("/rename Field Notes"), "{text}");
    assert!(text.contains("/remote-control"), "{text}");
}

#[test]
fn remote_control_on_the_first_line_of_a_longer_prompt_stays_visible() {
    let doc = document(&[REMOTE, "\x1b[48;5;237m  What does it do?\x1b[0m", "", "● Answer"]);
    assert_one_turn(&doc, "/remote-control What does it do?");
}

#[test]
fn shell_calls_are_distinct_from_each_other_and_from_indented_tool_output() {
    let doc = document(&[
        CHECK,
        "● Bash(example)",
        "  ⎿  first",
        "     ! echo hello",
        "       ⎿  hello",
        SHELL,
        OUTPUT,
        SHELL,
        OUTPUT,
    ]);
    let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
        panic!("{:?}", doc.blocks)
    };
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].preview, ["first", "! echo hello", "  ⎿  hello"]);
    assert_eq!(calls[1], shell_call("echo hello", &["hello"]));
    assert_eq!(calls[1], calls[2]);
}

#[test]
fn a_shell_command_at_the_top_can_mention_the_program() {
    let doc = document(&["! echo Claude Code", "  ⎿  Claude Code"]);
    assert_eq!(doc.blocks.len(), 1);
    assert_eq!(
        doc.blocks[0].body,
        BlockBody::ToolRun(vec![shell_call("echo Claude Code", &["Claude Code"])])
    );
}

#[test]
fn a_shell_call_keeps_the_preview_of_the_adjacent_agent_tool() {
    let doc = document(&[
        "● Bash(echo chart.png)",
        "  ⎿  chart.png",
        "! echo other.png",
        "  ⎿  other.png",
    ]);
    let expected = document(&["● Bash(echo chart.png)", "  ⎿  chart.png"]);
    assert_eq!(doc.blocks.len(), 2);
    assert_eq!(doc.blocks[1].body, expected.blocks[1].body);
}

#[test]
fn a_plain_prompt_continuation_stays_with_the_prompt() {
    let doc = document(&[
        "❯ Explain these examples",
        "  ! echo hello",
        "    ⎿  hello",
        "  ❯ /remote-control",
        "",
        "● Done",
    ]);
    assert_one_turn(&doc, "Explain these examples ! echo hello ⎿ hello ❯ /remote-control");
    assert_eq!(doc.blocks.len(), 2);
}

#[test]
fn a_clear_still_marks_the_new_session() {
    let rows = [
        MARK,
        "Claude Code v2.1.346",
        "",
        RENAME,
        RENAMED,
        REMOTE,
        "",
        CHECK,
        "● Ready",
    ];
    let doc = build(AgentKind::Claude, &marked_lines(0, &rows), None);
    assert_one_turn(&doc, "Check");
    assert_eq!(doc.blocks.len(), 3, "{:?}", doc.blocks);
    assert_eq!(
        doc.blocks[0].body,
        BlockBody::Divider("Conversation cleared".to_owned())
    );
}

#[test]
fn a_later_change_does_not_disturb_local_actions_on_previous_pages() {
    let mut rows = Vec::new();
    for n in 0..32 {
        rows.push(format!("\x1b[38;5;246;48;5;237m❯ Check {n}\x1b[0m"));
        rows.extend(["● Ready", RENAME, RENAMED, REMOTE, SHELL, OUTPUT, "● Done", ""].map(str::to_owned));
    }
    let mut builder = horizon_conversation::IncrementalDocumentBuilder::new(AgentKind::Claude);
    for end in [160, 231, 240, 241, 256, rows.len()] {
        let input = TerminalLines::from_raw_lines(800, &rows[..end]);
        let full = build(AgentKind::Claude, &input, None);
        assert_eq!(builder.build(&input).blocks, full.blocks, "window {end}");
        for size in [54, 89, 128] {
            let paged = horizon_conversation::build_paged_document(AgentKind::Claude, &input, size).to_document();
            assert_eq!(paged.blocks, full.blocks, "window {end} page {size}");
        }
    }
}
