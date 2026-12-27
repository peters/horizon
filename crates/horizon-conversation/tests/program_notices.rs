//! Integration tests for program-authored notices, collapsed thinking
//! previews, and parenthesised key hints (`CONV-44`).
//!
//! Uses scrubbed real recordings from Claude Code and Codex in the synthetic
//! `tide-pool` demo project alongside structural counterexamples and
//! incremental/paged parity checks.

use std::path::PathBuf;

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{
    AgentKind, BACKGROUND_NOTICE_TOOL_NAME, BlockBody, Inline, InlineStyle, Node, is_background_notice_failure,
    is_background_notice_tool_call,
};

fn load_fixture(name: &str) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/program-notices")
        .join(name);
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let lines = raw
        .lines()
        .map(|line| {
            let unescaped = line.replace("\\x1b", "\x1b");
            TerminalLine::from_raw(&unescaped)
        })
        .collect();
    TerminalLines { base_line: 0, lines }
}

fn plain_text_of_nodes(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                for inline in inlines {
                    out.push_str(&inline.text);
                }
                out.push('\n');
            }
            Node::Code { text, .. } => {
                out.push_str(text);
                out.push('\n');
            }
            Node::Quote(children) => {
                out.push_str(&plain_text_of_nodes(children));
            }
            Node::List { items, .. } => {
                for item in items {
                    out.push_str(&plain_text_of_nodes(&item.nodes));
                }
            }
            Node::Table { .. } | Node::Embed(_) => {}
        }
    }
    out
}

#[test]
fn real_claude_background_notices_become_tool_events_and_strip_hints() {
    let input = load_fixture("claude-background-commands-and-agent.txt");
    let doc = build(AgentKind::Claude, &input, None);
    assert!(doc.has_conversation_form);

    // Every Agent paragraph must be real agent prose: never a background
    // completion notice, never a muted inter-agent message, and never a
    // program-appended key hint.
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            let text = plain_text_of_nodes(nodes);
            assert!(
                !text.contains("Background command \""),
                "background command notice leaked into Agent block: {text:?}"
            );
            assert!(
                !text.contains("Agent \"Read main.rs printed string\" finished"),
                "background agent notice leaked into Agent block: {text:?}"
            );
            assert!(
                !text.contains("Message from @general-purpose"),
                "muted agent message notice leaked into Agent block: {text:?}"
            );
            assert!(
                !text.contains("(ctrl+o to expand)"),
                "key hint leaked into Agent block: {text:?}"
            );
        }
        if let BlockBody::Person(nodes) = &block.body {
            let text = plain_text_of_nodes(nodes);
            assert!(
                !text.contains("completed (exit code 0)") && !text.contains("failed with exit code 1"),
                "background notice leaked into Person block: {text:?}"
            );
        }
    }

    // Collect all background notice tool calls across ToolRun blocks.
    let bg_calls: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(calls.as_slice()),
            _ => None,
        })
        .flatten()
        .filter(|call| is_background_notice_tool_call(call))
        .collect();

    assert_eq!(
        bg_calls.len(),
        3,
        "expected 3 background completion notices (success command, finished agent, wrapped failed command): {bg_calls:#?}"
    );

    assert_eq!(bg_calls[0].name, BACKGROUND_NOTICE_TOOL_NAME);
    assert_eq!(bg_calls[0].argument, "Check tide pool sensor readings");
    assert_eq!(bg_calls[0].preview, vec!["completed (exit code 0)"]);
    assert!(!is_background_notice_failure(bg_calls[0]));

    assert_eq!(bg_calls[1].name, BACKGROUND_NOTICE_TOOL_NAME);
    assert_eq!(bg_calls[1].argument, "Read main.rs printed string");
    assert_eq!(bg_calls[1].preview, vec!["finished · 3s"]);
    assert!(!is_background_notice_failure(bg_calls[1]));

    assert_eq!(bg_calls[2].name, BACKGROUND_NOTICE_TOOL_NAME);
    assert_eq!(
        bg_calls[2].argument,
        "Verify the long-running tide pool deployment pipeline against the staging harbour configuration and report any drift"
    );
    assert_eq!(bg_calls[2].preview, vec!["failed with exit code 1"]);
    assert!(is_background_notice_failure(bg_calls[2]));

    // Initial tool run previews must have `(↓ to manage)` and `(↓ to manage · ctrl+o to expand)` stripped.
    let first_tool_run = doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(calls.as_slice()),
            _ => None,
        })
        .expect("expected initial ToolRun");
    for call in first_tool_run {
        for line in &call.preview {
            assert!(
                !line.contains("(↓ to manage") && !line.contains("ctrl+o to expand"),
                "key hint not stripped from tool preview: {line:?}"
            );
        }
    }
}

/// The rows of one agent text block, and each background notice as its label
/// and its outcome.
fn agent_texts_and_notices(input: &TerminalLines) -> (Vec<String>, Vec<(String, String)>) {
    let doc = build(AgentKind::Claude, input, None);
    let mut texts = Vec::new();
    let mut notices = Vec::new();
    for block in &doc.blocks {
        match &block.body {
            BlockBody::Agent(nodes) => texts.push(plain_text_of_nodes(nodes).trim().to_owned()),
            BlockBody::ToolRun(calls) => notices.extend(
                calls
                    .iter()
                    .filter(|call| is_background_notice_tool_call(call))
                    .map(|call| (call.argument.clone(), call.preview.join(" "))),
            ),
            _ => {}
        }
    }
    (texts, notices)
}

#[test]
fn a_long_background_notice_is_one_tool_event() {
    // The outcome wraps at another place in each of the two widths.
    for name in [
        "claude-long-background-notice-48.txt",
        "claude-long-background-notice-56.txt",
    ] {
        let (texts, notices) = agent_texts_and_notices(&load_fixture(name));
        assert_eq!(texts, ["OK", "DONE"], "{name}");
        assert_eq!(notices.len(), 1, "{name}");
        let (label, outcome) = &notices[0];
        assert!(
            label.starts_with("cat > /dev/null <<'EOF' first row"),
            "{name}: {label}"
        );
        assert!(label.ends_with("echo the last row"), "{name}: {label}");
        assert_eq!(outcome, "completed (exit code 0)", "{name}");
    }
}

fn synthetic_notice(marker: &str, rows: usize) -> TerminalLines {
    let mut lines = vec![
        "\u{1b}[48;2;55;55;55m❯ Check the pool\u{1b}[0m".to_owned(),
        String::new(),
        format!("{marker}Background command \"echo row 1"),
    ];
    lines.extend((2..rows).map(|row| format!("  echo \"tide\" completed row {row}")));
    lines.push("  echo last\" failed with exit code 2".to_owned());
    lines.extend([
        String::new(),
        "\u{1b}[38;2;255;255;255m● \u{1b}[39mThe pool is ready.".to_owned(),
    ]);
    TerminalLines {
        base_line: 0,
        lines: lines.iter().map(|line| TerminalLine::from_raw(line)).collect(),
    }
}

#[test]
fn an_outcome_word_inside_the_command_does_not_end_the_notice() {
    let (texts, notices) = agent_texts_and_notices(&synthetic_notice("\u{1b}[38;2;78;186;101m● \u{1b}[39m", 40));
    assert_eq!(texts, ["The pool is ready."]);
    assert_eq!(notices.len(), 1);
    assert!(notices[0].0.ends_with("echo last"), "{}", notices[0].0);
    assert_eq!(notices[0].1, "failed with exit code 2");
}

#[test]
fn a_long_reply_with_the_words_of_a_notice_stays_a_reply() {
    // The marker of a reply has the color of text, so the row is no notice.
    let (texts, notices) = agent_texts_and_notices(&synthetic_notice("\u{1b}[38;2;255;255;255m● \u{1b}[39m", 40));
    assert!(notices.is_empty(), "{notices:?}");
    assert!(texts.concat().contains("Background command"), "{texts:?}");
}

/// The first word of the command does not fit after `Background command`, so
/// the program puts it on the next row together with the opening quote.
const QUOTE_ON_NEXT_ROW: &str = "claude-background-notice-quote-on-next-row.txt";

#[test]
fn a_notice_with_its_quote_on_the_next_row_is_one_tool_event() {
    let (texts, notices) = agent_texts_and_notices(&load_fixture(QUOTE_ON_NEXT_ROW));
    assert_eq!(texts, ["The probe runs in the background.", "The pool is 3 m deep."]);
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (label, outcome) = &notices[0];
    assert!(
        label.starts_with("PROBE=/srv/tide-pool") && label.ends_with("| head"),
        "{label}"
    );
    assert_eq!(outcome, "completed (exit code 0)");
}

fn notice_after_prompt(rows: &[&str]) -> TerminalLines {
    let mut lines = vec![
        TerminalLine::from_raw("\u{1b}[48;2;55;55;55m❯ Check the pool\u{1b}[0m"),
        TerminalLine::from_raw(""),
    ];
    lines.extend(rows.iter().map(|row| TerminalLine::from_raw(row)));
    TerminalLines { base_line: 0, lines }
}

#[test]
fn each_notice_name_can_stand_alone_on_the_first_row() {
    for name in ["Background command", "Agent", "Monitor", "Task"] {
        let first = format!("\u{1b}[38;2;78;186;101m● \u{1b}[39m{name}");
        let (texts, notices) = agent_texts_and_notices(&notice_after_prompt(&[&first, "  \"tide\" completed"]));
        assert!(texts.is_empty(), "{name}: {texts:?}");
        assert_eq!(notices, [("tide".to_owned(), "completed".to_owned())], "{name}");
    }
}

#[test]
fn a_notice_name_without_the_program_marker_or_quote_stays_a_reply() {
    let quoted = "  \"tide\" completed";
    for (first, next) in [
        // The marker has the color of text.
        ("\u{1b}[38;2;255;255;255m● \u{1b}[39mBackground command", quoted),
        // No styles, so nothing proves that the program wrote the row.
        ("● Background command", quoted),
        // The next row does not open the quote.
        (
            "\u{1b}[38;2;78;186;101m● \u{1b}[39mBackground command",
            "  the \"tide\" completed",
        ),
    ] {
        let (texts, notices) = agent_texts_and_notices(&notice_after_prompt(&[first, next]));
        assert!(notices.is_empty(), "{first:?}: {notices:?}");
        assert!(texts.concat().contains("Background command"), "{first:?}: {texts:?}");
    }
}

#[test]
fn background_notice_adjacent_to_tool_group_joins_group_count() {
    let lines = vec![
        "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mCheck tide-pool\x1b[39m",
        "",
        "\x1b[38;5;114m●\x1b[39m \x1b[1mBash\x1b[0m(echo step-1)",
        "\x1b[38;5;246m  ⎿  \x1b[39mstep-1",
        "\x1b[38;5;211m●\x1b[39m Background command \"Deploy tide-pool staging pipeline and verify",
        "  harbour configuration\" failed with exit code 1",
        "\x1b[38;5;114m●\x1b[39m \x1b[1mBash\x1b[0m(echo step-2)",
        "\x1b[38;5;246m  ⎿  \x1b[39mstep-2",
        "",
        "\x1b[38;5;231m●\x1b[39m Done checking tide-pool.",
    ];
    let input = TerminalLines::from_raw_lines(0, lines);
    let doc = build(AgentKind::Claude, &input, None);

    assert_eq!(doc.blocks.len(), 3, "expected Person, single merged ToolRun, Agent");
    let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
        panic!("expected merged ToolRun at index 1, got {:?}", doc.blocks[1]);
    };
    assert_eq!(calls.len(), 3, "background notice must join adjacent tool group count");
    assert_eq!(calls[0].name, "Bash");
    assert_eq!(calls[1].name, BACKGROUND_NOTICE_TOOL_NAME);
    assert_eq!(
        calls[1].argument,
        "Deploy tide-pool staging pipeline and verify harbour configuration"
    );
    assert_eq!(calls[1].preview, vec!["failed with exit code 1"]);
    assert!(is_background_notice_failure(&calls[1]));
    assert_eq!(calls[2].name, "Bash");
}

#[test]
fn claude_collapsed_thinking_previews_and_thought_for_are_dropped() {
    // 1. Scrubbed real Claude Code recording with `  Thought for 41s `.
    let real_input = load_fixture("claude-thinking-summaries.txt");
    let real_doc = build(AgentKind::Claude, &real_input, None);
    assert_eq!(real_doc.blocks.len(), 2, "expected only Person and Agent");
    let BlockBody::Person(person_nodes) = &real_doc.blocks[0].body else {
        panic!("expected Person block");
    };
    assert!(
        !plain_text_of_nodes(person_nodes).contains("Thought for 41s"),
        "Thought for 41s must not leak into Person block"
    );

    // 2. Collapsed italic thinking preview with `(ctrl+o to expand)` at tail
    //    after a tool run (and `∴` form), plus active spinner below.
    let lines = vec![
        "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mCheck tide-pool\x1b[39m",
        "",
        "\x1b[38;5;114m●\x1b[39m \x1b[1mBash\x1b[0m(echo ok)",
        "\x1b[38;5;246m  ⎿  \x1b[39mok",
        "",
        "  \x1b[3;38;5;246mchecking the harbour tables, and I have merged...\x1b[0m \x1b[38;5;246m(ctrl+o to expand)\x1b[39m",
        "",
        "\x1b[38;5;246m∴ \x1b[3mstill verifying tide-pool...\x1b[0m \x1b[38;5;246m(ctrl+o to expand)\x1b[39m",
        "",
        "\x1b[38;5;174m✽\x1b[39m \x1b[38;5;174mFlowing… \x1b[38;5;246m(2m 38s · ↓ 7.4k tokens)\x1b[39m",
    ];
    let input = TerminalLines::from_raw_lines(0, lines);
    let doc = build(AgentKind::Claude, &input, None);

    assert_eq!(
        doc.blocks.len(),
        2,
        "collapsed thinking previews must be dropped (not Agent prose and not bogus tool calls): {:#?}",
        doc.blocks
    );
    assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
    assert!(matches!(doc.blocks[1].body, BlockBody::ToolRun(_)));
    assert_eq!(
        doc.status.as_ref().map(|s| s.text.as_str()),
        Some("Flowing… (2m 38s · ↓ 7.4k tokens)")
    );
}

#[test]
fn counterexamples_agent_prose_and_code_blocks_stay_verbatim() {
    let lines = vec![
        "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mQuote the exact strings in prose and code\x1b[39m",
        "",
        "\x1b[38;5;231m●\x1b[39m Background command \"tide-pool\" failed with exit code 1",
        "",
        "\x1b[38;5;231m●\x1b[39m \x1b[3mchecking the harbour tables, and I have merged...\x1b[0m (ctrl+o to expand)",
        "",
        "  Press (ctrl+o to expand) or (^t to view transcript) or (↓ to manage) to inspect.",
        "",
        "  ```text",
        "  \x1b[38;5;211m●\x1b[39m Background command \"tide-pool\" failed with exit code 1",
        "  \x1b[3;38;5;246mchecking the harbour tables, and I have merged...\x1b[0m \x1b[38;5;246m(ctrl+o to expand)\x1b[39m",
        "  \x1b[38;5;246mThought for \x1b[1m5s\x1b[0m",
        "  +12 lines (^t to view transcript)",
        "  ```",
    ];
    let input = TerminalLines::from_raw_lines(0, lines);
    let doc = build(AgentKind::Claude, &input, None);

    // Zero ToolRun blocks: the white-bullet agent prose and fenced code block
    // must NOT be reclassified as background notices or stripped.
    assert!(
        !doc.blocks.iter().any(|b| matches!(b.body, BlockBody::ToolRun(_))),
        "normal agent prose / code block must not become ToolRun: {:#?}",
        doc.blocks
    );

    let all_agent_text: String = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(plain_text_of_nodes(nodes)),
            _ => None,
        })
        .collect();

    assert!(
        all_agent_text.contains("Background command \"tide-pool\" failed with exit code 1"),
        "prose background notice quote must stay verbatim: {all_agent_text:?}"
    );
    assert!(
        all_agent_text.contains("checking the harbour tables, and I have merged... (ctrl+o to expand)"),
        "prose thinking/hint quote must stay verbatim: {all_agent_text:?}"
    );
    assert!(
        all_agent_text.contains("Press (ctrl+o to expand) or (^t to view transcript) or (↓ to manage) to inspect."),
        "prose key hint quote must stay verbatim: {all_agent_text:?}"
    );
    assert!(
        all_agent_text.contains("Thought for 5s"),
        "fenced Thought for line must stay verbatim: {all_agent_text:?}"
    );
    assert!(
        all_agent_text.contains("+12 lines (^t to view transcript)"),
        "fenced transcript hint must stay verbatim: {all_agent_text:?}"
    );
}

#[test]
fn codex_background_terminal_and_transcript_hint_behavior() {
    let real_input = load_fixture("codex-background-terminals.txt");
    let real_doc = build(AgentKind::Codex, &real_input, None);
    assert!(real_doc.has_conversation_form);
    for block in &real_doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            let text = plain_text_of_nodes(nodes);
            assert!(
                !text.contains("Worked for 8s"),
                "Codex Worked for timing chrome leaked into Agent block: {text:?}"
            );
        }
    }

    // Tool result preview strips muted `(^t to view transcript)`, while prose
    // quoting `(^t to view transcript)` stays verbatim.
    let lines = vec![
        "\x1b[1;2m› \x1b[0m\x1b[48;2;53;56;64mCheck tide-pool\x1b[0m",
        "",
        "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mRan\x1b[0m \x1b[38;2;137;180;250mls\x1b[0m",
        "  └ main.rs",
        "    \x1b[2m+12 lines (^t to view transcript)\x1b[0m",
        "",
        "\x1b[2m• \x1b[0mUse (^t to view transcript) in Codex if you want the full log.",
    ];
    let input = TerminalLines::from_raw_lines(0, lines);
    let doc = build(AgentKind::Codex, &input, None);

    let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
        panic!("expected ToolRun at index 1, got {:?}", doc.blocks);
    };
    assert_eq!(calls[0].preview, vec!["main.rs", "+12 lines"]);

    let BlockBody::Agent(agent_nodes) = &doc.blocks[2].body else {
        panic!("expected Agent at index 2, got {:?}", doc.blocks);
    };
    assert!(
        plain_text_of_nodes(agent_nodes).contains("Use (^t to view transcript) in Codex"),
        "prose key hint must stay verbatim"
    );
}

fn notice_paragraphs<'a>(nodes: &'a [Node], needle: &str, out: &mut Vec<&'a [Inline]>) {
    for node in nodes {
        match node {
            Node::Paragraph(inlines) => {
                let text: String = inlines.iter().map(|inline| inline.text.as_str()).collect();
                if text.contains(needle) {
                    out.push(inlines);
                }
            }
            Node::Quote(children) => notice_paragraphs(children, needle, out),
            Node::List { items, .. } => {
                for item in items {
                    notice_paragraphs(&item.nodes, needle, out);
                }
            }
            Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } | Node::Embed(_) => {}
        }
    }
}

#[test]
fn muted_task_notice_after_compact_has_no_inline_code() {
    let input = load_fixture("claude-task-still-running.txt");
    let doc = build(AgentKind::Claude, &input, None);
    assert!(doc.has_conversation_form);

    let mut paragraphs = Vec::new();
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) | BlockBody::Person(nodes) = &block.body {
            notice_paragraphs(nodes, "still running in background", &mut paragraphs);
        }
    }
    assert!(!paragraphs.is_empty(), "task notice is missing: {:#?}", doc.blocks);
    for inlines in paragraphs {
        let text: String = inlines.iter().map(|inline| inline.text.as_str()).collect();
        assert!(
            text.contains("Task \"Nightly check sample\" still running in background"),
            "notice text changed: {text:?}"
        );
        assert!(
            inlines.iter().all(|inline| !inline.style.contains(InlineStyle::CODE)),
            "muted notice words became inline code: {inlines:#?}"
        );
        assert!(
            inlines
                .iter()
                .any(|inline| inline.text == "Nightly check sample" && inline.style == InlineStyle::BOLD),
            "the bold title lost its style: {inlines:#?}"
        );
    }
}

#[test]
fn paged_and_incremental_parity_on_all_program_notice_fixtures() {
    let cases = [
        (AgentKind::Claude, "claude-background-commands-and-agent.txt"),
        (AgentKind::Claude, "claude-long-background-notice-48.txt"),
        (AgentKind::Claude, "claude-long-background-notice-56.txt"),
        (AgentKind::Claude, "claude-background-notice-quote-on-next-row.txt"),
        (AgentKind::Claude, "claude-thinking-summaries.txt"),
        (AgentKind::Claude, "claude-task-still-running.txt"),
        (AgentKind::Claude, "claude-agent-reports.txt"),
        (AgentKind::Claude, "claude-agent-reports-styled-space.txt"),
        (AgentKind::Codex, "codex-background-terminals.txt"),
    ];

    for (kind, name) in cases {
        let input = load_fixture(name);
        let one_shot = build(kind, &input, None);

        // Incremental parity (line-by-line).
        let mut inc = IncrementalDocumentBuilder::new(kind);
        let mut last_inc = None;
        for end in 1..=input.lines.len() {
            let prefix = TerminalLines {
                base_line: input.base_line,
                lines: input.lines[..end].to_vec(),
            };
            last_inc = Some(inc.build(&prefix).clone());
        }
        let inc_doc = last_inc.expect("non-empty fixture");
        assert_eq!(inc_doc.blocks, one_shot.blocks, "{name}: incremental blocks mismatch");
        assert_eq!(inc_doc.status, one_shot.status, "{name}: incremental status mismatch");
        assert_eq!(
            inc_doc.has_conversation_form, one_shot.has_conversation_form,
            "{name}: incremental form mismatch"
        );

        // Paged parity across small and default page sizes.
        for page_size in [10, 20, 40, 512] {
            let paged = build_paged_document(kind, &input, page_size).to_document();
            assert_eq!(
                paged.blocks, one_shot.blocks,
                "{name}: paged(page_size={page_size}) blocks mismatch"
            );
            assert_eq!(
                paged.status, one_shot.status,
                "{name}: paged(page_size={page_size}) status mismatch"
            );
            assert_eq!(
                paged.has_conversation_form, one_shot.has_conversation_form,
                "{name}: paged(page_size={page_size}) form mismatch"
            );
        }
    }
}
