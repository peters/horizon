//! Claude Code history integrity tests over real recordings and negative cases.
//!
//! Verifies:
//! - Start-screen and redrawn-banner chrome never leaks into conversation blocks.
//! - Multi-turn and single-turn Ink viewport redraw replays deduplicate without
//!   dropping any real turn or genuine repeated user prompt.
//! - A clear and `/compact` emit `BlockBody::Divider` blocks and handle
//!   redrawn banner model evidence truthfully.
//! - Every drop rule has a negative test proving equal-looking real content is
//!   kept intact.

#[path = "common/clear_mark.rs"]
mod clear_mark;

use std::fs;
use std::path::PathBuf;

use clear_mark::{MARK, marked_lines};
use horizon_conversation::document::build;
use horizon_conversation::reader::{ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{
    AgentKind, Block, BlockBody, ConversationDocument, ModelInfo, Node, PermissionPromptKind, extract_model_info,
};

fn load_claude_fixture(file: &str) -> (TerminalLines, ConversationDocument) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let lines: Vec<String> = raw.lines().map(|l| l.replace("\\x1b", "\x1b")).collect();
    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()), "{file}: document must validate");
    (input, doc)
}

/// The recording of a clear with the row that Horizon marks above the new logo.
/// Claude Code 2.1.340 still showed `❯ /clear` below that logo.
fn cleared_recording(file: &str) -> Vec<String> {
    let mut lines = load_raw_fixture_lines(file);
    let banner = find_redrawn_banner_start_idx(&lines);
    lines.insert(banner, MARK.to_owned());
    lines
}

fn load_cleared_recording(file: &str) -> (TerminalLines, ConversationDocument) {
    let input = marked_lines(0, &cleared_recording(file));
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()), "{file}: document must validate");
    (input, doc)
}

fn flatten_nodes_text(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                if !out.is_empty() {
                    out.push('\n');
                }
                for inline in inlines {
                    out.push_str(&inline.text);
                }
            }
            Node::List { items, .. } => {
                for item in items {
                    flatten_nodes_text(&item.nodes, out);
                }
            }
            Node::Quote(children) => flatten_nodes_text(children, out),
            Node::Code { text, .. } => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
            Node::Table { head, rows } => {
                for cell in head {
                    for inline in cell {
                        out.push_str(&inline.text);
                    }
                }
                for row in rows {
                    for cell in row {
                        for inline in cell {
                            out.push_str(&inline.text);
                        }
                    }
                }
            }
            Node::Embed(e) => {
                out.push_str(e.asset.as_str());
            }
        }
    }
}

fn person_prompts(doc: &ConversationDocument) -> Vec<String> {
    doc.blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Person(nodes) => {
                let mut text = String::new();
                flatten_nodes_text(nodes, &mut text);
                Some(text)
            }
            _ => None,
        })
        .collect()
}

fn agent_texts(doc: &ConversationDocument) -> Vec<String> {
    doc.blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Agent(nodes) => {
                let mut text = String::new();
                flatten_nodes_text(nodes, &mut text);
                Some(text)
            }
            _ => None,
        })
        .collect()
}

fn dividers(doc: &ConversationDocument) -> Vec<&str> {
    doc.blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Divider(label) => Some(label.as_str()),
            _ => None,
        })
        .collect()
}

/// The blocks above and below the newest clear line.
fn around_clear(doc: &ConversationDocument) -> (ConversationDocument, ConversationDocument) {
    let line = doc
        .blocks
        .iter()
        .rposition(Block::is_clear_divider)
        .expect("clear line");
    let part = |blocks: &[Block]| ConversationDocument {
        blocks: blocks.to_vec(),
        ..ConversationDocument::default()
    };
    (part(&doc.blocks[..line]), part(&doc.blocks[line + 1..]))
}

fn build_claude(lines: &[&str]) -> (TerminalLines, ConversationDocument) {
    let input = TerminalLines::from_raw_lines(0, lines.iter().copied());
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()), "built document must validate");
    (input, doc)
}

#[test]
fn property_every_real_claude_recording_has_no_banner_chrome_or_doubled_prompts() {
    let recordings = [
        "c17-input-draft.txt",
        "c17-notices.txt",
        "c20-claude-layout.txt",
        "c21-claude-wrapped-table.txt",
        "c23-claude-inline.txt",
        "c25-claude-start-screen.txt",
        "c26-claude-plain-answer.txt",
        "c27-claude-perm-bash-open.txt",
        "c28-claude-perm-edit-open.txt",
        "c29-claude-scrollback-redraw.txt",
        "claude-model-picker-open.txt",
        "claude-model-picker-expanded.txt",
        "claude-overlays-dismissed.txt",
        "claude-question-ask-open.txt",
        "claude-question-ask-after.txt",
        "claude-status-overlay.txt",
        "claude-start-notices.txt",
        "claude-plain-turn1.txt",
        "claude-model-confirmed.txt",
        "claude-scrollback-turn1.txt",
        "claude-long-33turns.txt",
        "claude-after-compact.txt",
        "claude-after-clear.txt",
        "claude-resumed.txt",
        "claude-model-confirm-dialog.txt",
        "claude-model-confirmed-expanded.txt",
        "claude-model-session-only.txt",
        "claude-rewind-overlay.txt",
        "claude-long-60turns.txt",
        "claude-effort-confirm-and-dismiss.txt",
        "claude-bash-model-spoof.txt",
        "claude-resize-repaint-seam.txt",
        "claude-partial-banner-repaint.txt",
        "claude-resize-orphan-echo-seam.txt",
    ];

    for file in recordings {
        let (_, doc) = load_claude_fixture(file);

        // No start-screen or redrawn-banner chrome leaks into any block.
        for block in &doc.blocks {
            match &block.body {
                BlockBody::Agent(nodes) | BlockBody::Person(nodes) => {
                    let mut text = String::new();
                    flatten_nodes_text(nodes, &mut text);
                    for forbidden in [
                        "Fable 5.2 is here",
                        "more notice hidden",
                        "MCP servers need authentication",
                        "Auto mode lets Claude",
                    ] {
                        assert!(
                            !text.contains(forbidden),
                            "{file}: start-screen chrome {forbidden:?} leaked into block {}",
                            block.id.line()
                        );
                    }
                }
                BlockBody::ToolRun(calls) => {
                    for call in calls {
                        assert_ne!(
                            call.name, "1",
                            "{file}: phantom tool call named '1' from hidden notice line"
                        );
                        assert!(
                            !call.argument.contains("more notice hidden"),
                            "{file}: hidden notice line became tool call"
                        );
                    }
                }
                BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => {}
            }
        }

        // Recordings where the person genuinely sent the same prompt twice in
        // a row with distinct replies and timestamps must keep both turns; all
        // other real recordings must have zero consecutive duplicate prompts.
        let genuine_repeat_fixtures = [
            "c26-claude-plain-answer.txt",
            "c27-claude-perm-bash-open.txt",
            "c28-claude-perm-edit-open.txt",
            "c29-claude-scrollback-redraw.txt",
            "claude-model-picker-open.txt",
            "claude-model-picker-expanded.txt",
            "claude-overlays-dismissed.txt",
            "claude-question-ask-open.txt",
            "claude-question-ask-after.txt",
            "claude-status-overlay.txt",
            "claude-bash-model-spoof.txt",
            "claude-resize-repaint-seam.txt",
            "claude-resize-orphan-echo-seam.txt",
        ];
        if !genuine_repeat_fixtures.contains(&file) {
            let prompts = person_prompts(&doc);
            for pair in prompts.windows(2) {
                assert_ne!(
                    pair[0], pair[1],
                    "{file}: adjacent duplicate person prompt {:?}",
                    pair[0]
                );
            }
        }
    }
}

#[test]
fn real_claude_model_confirmed_has_exact_turns_once_and_sonnet_model() {
    let (input, doc) = load_claude_fixture("claude-model-confirmed.txt");
    assert!(doc.has_conversation_form);
    assert!(
        doc.permission_prompt.is_none(),
        "ghost overlay footer below idle composer must not open a prompt"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        })
    );

    let prompts = person_prompts(&doc);
    let expected_prefixes = [
        "Reply with markdown only (no tools):",
        "Read README.md and run ls -la in this directory",
        "Use the AskUserQuestion tool to ask me one single-select question about which tide zone",
        "Use AskUserQuestion to ask one single-select question: pick tool",
        "Call AskUserQuestion ONCE with TWO questions",
        "Call AskUserQuestion with ONE question where multiSelect is true",
    ];
    assert_eq!(
        prompts.len(),
        expected_prefixes.len(),
        "expected exactly {} unique turns, got {:?}",
        expected_prefixes.len(),
        prompts
    );
    for (prompt, prefix) in prompts.iter().zip(expected_prefixes) {
        assert!(
            prompt.starts_with(prefix),
            "prompt {prompt:?} did not start with expected {prefix:?}"
        );
    }
}

#[test]
fn real_claude_turn1_numbered_list_preserved_in_plain_and_scrollback() {
    for file in ["claude-plain-turn1.txt", "claude-scrollback-turn1.txt"] {
        let (_, doc) = load_claude_fixture(file);
        let first_agent = doc
            .blocks
            .iter()
            .find_map(|b| match &b.body {
                BlockBody::Agent(nodes) => Some(nodes),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{file}: expected Turn 1 agent block"));

        let ordered_list = first_agent.iter().find_map(|n| match n {
            Node::List {
                ordered: true, items, ..
            } => Some(items),
            _ => None,
        });
        let items = ordered_list.unwrap_or_else(|| panic!("{file}: Turn 1 ordered list missing"));
        assert_eq!(items.len(), 2, "{file}: expected 2 numbered items in Turn 1");
        let mut text = String::new();
        for item in items {
            flatten_nodes_text(&item.nodes, &mut text);
        }
        assert!(text.contains("Look for animals under rocks and seaweed."));
        assert!(text.contains("Put every rock back exactly where you found it."));
    }
}

#[test]
fn real_claude_long_session_preserves_every_marker_in_order() {
    let (_, doc) = load_claude_fixture("claude-long-33turns.txt");
    let prompts = person_prompts(&doc);
    let answers = agent_texts(&doc);

    let marker_prompts: Vec<&String> = prompts.iter().filter(|p| p.contains("MARKER_")).collect();
    let expected_prompts: Vec<String> = (1..=18).map(|i| format!("MARKER_{i:02}")).collect();
    assert_eq!(marker_prompts.len(), 18, "expected 18 marker prompts");
    for (prompt, expected) in marker_prompts.iter().zip(&expected_prompts) {
        assert!(
            prompt.contains(expected.as_str()),
            "expected prompt containing {expected}, got {prompt:?}"
        );
    }

    let marker_answers: Vec<&String> = answers.iter().filter(|a| a.starts_with("MARKER_")).collect();
    assert_eq!(marker_answers.len(), 18, "expected 18 marker answers");
    for (answer, expected) in marker_answers.iter().zip(&expected_prompts) {
        assert_eq!(answer.trim(), expected.as_str());
    }
}

#[test]
fn real_claude_after_compact_emits_divider_and_strips_chrome_and_echo() {
    let (_, doc) = load_claude_fixture("claude-after-compact.txt");
    assert_eq!(dividers(&doc), vec!["Conversation compacted"]);

    let prompts = person_prompts(&doc);
    assert!(
        !prompts.iter().any(|p| p.trim() == "/compact"),
        "/compact echo must not appear as a person bubble"
    );
    let divider_pos = doc
        .blocks
        .iter()
        .position(|b| matches!(&b.body, BlockBody::Divider(l) if l == "Conversation compacted"))
        .expect("expected Conversation compacted divider");
    for block in &doc.blocks[divider_pos..] {
        if let BlockBody::ToolRun(calls) = &block.body {
            assert!(
                !calls.iter().any(|c| c.name.is_empty()),
                "compact result must not become an unnamed tool call"
            );
        }
    }
    for block in &doc.blocks {
        if let BlockBody::ToolRun(calls) = &block.body {
            for call in calls {
                assert!(
                    !call
                        .preview
                        .iter()
                        .any(|line| line.contains("Compacted (ctrl+o to see full summary)")),
                    "compact result preview must not leak as a tool call"
                );
            }
        }
    }
    let answers = agent_texts(&doc);
    assert!(
        answers.iter().any(|a| a.trim() == "MARKER_18"),
        "post-compact MARKER_18 answer must be preserved"
    );
}

#[test]
fn real_claude_after_clear_and_resumed_emit_divider_and_keep_redrawn_banner_model() {
    let (_, unmarked) = load_claude_fixture("claude-after-clear.txt");
    assert!(dividers(&unmarked).is_empty(), "the text of the command proves nothing");
    let (clear_input, clear_doc) = load_cleared_recording("claude-after-clear.txt");
    assert!(clear_doc.has_conversation_form);
    assert_eq!(dividers(&clear_doc), vec!["Conversation cleared"]);
    assert!(
        clear_doc.blocks.last().is_some_and(Block::is_clear_divider),
        "the clear is the newest block"
    );
    assert!(
        !person_prompts(&clear_doc).is_empty(),
        "the old turns stay above the line"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &clear_input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        })
    );

    let (resumed_input, resumed_doc) = load_cleared_recording("claude-resumed.txt");
    assert!(resumed_doc.has_conversation_form);
    assert_eq!(dividers(&resumed_doc), vec!["Conversation cleared"]);
    assert_eq!(
        person_prompts(&resumed_doc),
        vec!["Remember the keyword BARNACLE_42 and reply ONLY with BARNACLE_42."]
    );
    assert_eq!(agent_texts(&resumed_doc), vec!["BARNACLE_42"]);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &resumed_input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        })
    );
}

#[test]
fn negative_genuine_repeated_user_turns_are_kept() {
    // Same prompt + same reply sent twice by a real person: both must stay.
    let (_, doc) = build_claude(&[
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:11 AM",
    ]);
    assert_eq!(person_prompts(&doc), vec!["status", "status"]);
    assert_eq!(agent_texts(&doc), vec!["All good.", "All good."]);

    // Same 2-turn sequence repeated with different timestamps: all 4 turns stay.
    let (_, doc_multi) = build_claude(&[
        "❯ check A",
        "● A ok",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ check B",
        "● B ok",
        "✻ Worked for 1s · done 1:11 AM",
        "❯ check A",
        "● A ok",
        "✻ Worked for 1s · done 1:15 AM",
        "❯ check B",
        "● B ok",
        "✻ Worked for 1s · done 1:16 AM",
    ]);
    assert_eq!(
        person_prompts(&doc_multi),
        vec!["check A", "check B", "check A", "check B"]
    );
    assert_eq!(agent_texts(&doc_multi), vec!["A ok", "B ok", "A ok", "B ok"]);
}

#[test]
fn negative_unfenced_compacted_notice_and_saved_path_in_answer_are_kept() {
    // Unfenced 2-space continuation lines quoting the compact notice and its
    // saved-path line (both plain and with muted/italic SGR styling) must stay
    // inside one unbroken agent answer with zero dividers.
    let (_, doc) = build_claude(&[
        "❯ What does Claude print after /compact?",
        "● After compacting, Claude prints these two lines:",
        "  ∷ Conversation compacted (ctrl+o to see the summary)",
        "  Earlier messages are saved in ~/.claude/projects/-home-demo-tide-pool/session.jsonl",
        "  \x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mConversation compacted (ctrl+o to see the summary)\x1b[0m",
        "  \x1b[38;2;153;153;153mEarlier messages are saved in ~/.claude/projects/-home-demo-tide-pool/session2.jsonl\x1b[39m",
        "  Then your next turn continues below.",
    ]);
    assert!(
        dividers(&doc).is_empty(),
        "quoted compact notice in an active answer must not emit a divider"
    );
    let answers = agent_texts(&doc);
    assert_eq!(
        answers.len(),
        1,
        "agent answer quoting compact notice must stay one unbroken block, got {answers:?}"
    );
    assert!(answers[0].contains("Conversation compacted (ctrl+o to see the summary)"));
    assert!(answers[0].contains("Earlier messages are saved in ~/.claude/projects/-home-demo-tide-pool/session.jsonl"));
    assert!(answers[0].contains("session2.jsonl"));
    assert!(answers[0].contains("Then your next turn continues below."));
}

#[test]
fn negative_unfenced_banner_notices_and_clear_quoted_in_answer_are_kept() {
    // Unfenced agent answer quoting the 3-line banner, a boxed banner, all
    // start-screen notices (including singular and plural hidden-notice counts),
    // and `/clear` must stay intact without emitting a divider or dropping prior turns.
    let (_, doc) = build_claude(&[
        "❯ Earlier question",
        "● Earlier answer stays visible.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ Quote the banner, notices, and /clear",
        "● Here are the literal lines:",
        "   ▐▛███▛█   Claude Code v2.1.340",
        "  ▝▜██████▀  Haiku 5.5 · Claude Ultra",
        "   ▝▝   ▝▝   ~/tide-pool",
        "  Claude Code v2.1.340",
        "  Welcome to Claude Code!",
        "  Tip: use /help for commands",
        "  ╭──────────────────────────────────────────╮",
        "  │ ✻ Welcome to Claude Code!                │",
        "  ╰──────────────────────────────────────────╯",
        "  Fable 5.2 is here for your longest and toughest coding tasks. Switch with /model.",
        "  1 more notice hidden (ctrl+o to expand)",
        "  2 more notices hidden (ctrl+o to expand)",
        "  ⚠ 5 MCP servers need authentication · run /mcp",
        "  ∷ Auto mode lets Claude handle permission prompts automatically.",
        "",
        "  ❯ /clear",
        "  End of quote.",
    ]);
    assert!(
        dividers(&doc).is_empty(),
        "quoted banner + /clear inside an answer must not emit a divider"
    );
    assert_eq!(
        person_prompts(&doc),
        vec!["Earlier question", "Quote the banner, notices, and /clear"]
    );
    let answers = agent_texts(&doc);
    assert_eq!(answers.len(), 2, "expected prior answer + one unbroken quote answer");
    assert_eq!(answers[0], "Earlier answer stays visible.");
    for expected in [
        "Claude Code v2.1.340",
        "Haiku 5.5",
        "Welcome to Claude Code!",
        "Tip: use /help for commands",
        "Fable 5.2 is here",
        "1 more notice hidden (ctrl+o to expand)",
        "2 more notices hidden (ctrl+o to expand)",
        "5 MCP servers need authentication",
        "Auto mode lets Claude",
        "❯ /clear",
        "End of quote.",
    ] {
        assert!(
            answers[1].contains(expected),
            "quoted line {expected:?} was dropped from answer: {:?}",
            answers[1]
        );
    }
    for block in &doc.blocks {
        if let BlockBody::ToolRun(calls) = &block.body {
            panic!("quoted notices must not become tool calls: {calls:?}");
        }
    }
}

#[test]
fn negative_quoted_compact_echo_unfenced_and_fenced_is_kept() {
    // Unfenced continuation lines quoting `/compact` + `⎿ Compacted` and a
    // fenced code block containing column-0 styled `/compact` + `⎿ Compacted`
    // must both be kept with zero dividers.
    let (_, doc) = build_claude(&[
        "❯ Show what /compact echoes",
        "● Unfenced quote:",
        "  ❯ /compact",
        "    ⎿ Compacted (ctrl+o to see full summary)",
        "",
        "  Fenced example:",
        "  ```",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/compact\x1b[39m",
        "  \x1b[38;2;153;153;153m⎿\x1b[39m \x1b[2mCompacted (ctrl+o to see full summary)\x1b[0m",
        "  ```",
    ]);
    assert!(dividers(&doc).is_empty());
    let answers = agent_texts(&doc);
    assert_eq!(answers.len(), 1, "answer quoting /compact must stay one block");
    assert!(answers[0].contains("/compact"));
    assert!(answers[0].contains("Compacted (ctrl+o to see full summary)"));
}

#[test]
fn negative_genuine_repeated_tool_only_turns_and_completed_prefix_turn_are_kept() {
    // Two identical tool-only turns repeated twice in a row with no redraw seam
    // between them must all stay.
    let (_, doc_tool_pair) = build_claude(&[
        "❯ run check A",
        "● Bash(check_a)",
        "  ⎿ ok A",
        "❯ run check B",
        "● Bash(check_b)",
        "  ⎿ ok B",
        "❯ run check A",
        "● Bash(check_a)",
        "  ⎿ ok A",
        "❯ run check B",
        "● Bash(check_b)",
        "  ⎿ ok B",
    ]);
    assert_eq!(
        person_prompts(&doc_tool_pair),
        vec!["run check A", "run check B", "run check A", "run check B"]
    );

    // A completed tool-only turn with its own distinct completion status
    // followed by a second turn with the same prompt that also writes an agent
    // reply must keep both turns.
    let (_, doc_completed) = build_claude(&[
        "❯ run tests",
        "● Bash(cargo test)",
        "  ⎿ failed",
        "✻ Worked for 2s · done 1:10 AM",
        "❯ run tests",
        "● Bash(cargo test)",
        "  ⎿ failed",
        "● Fixed the failure.",
        "✻ Worked for 3s · done 1:11 AM",
    ]);
    assert_eq!(person_prompts(&doc_completed), vec!["run tests", "run tests"]);
    assert_eq!(agent_texts(&doc_completed), vec!["Fixed the failure."]);
}

#[test]
fn negative_clear_and_compact_without_proved_signal_are_kept() {
    // `/clear` without a preceding Claude Code startup banner does not clear
    // history, and still invalidates a stale earlier banner model.
    // Unstyled column-0 `∷ Conversation compacted` without a redrawn banner also
    // does not emit a divider.
    let (input, doc) = build_claude(&[
        " ▐▛███▛█   Claude Code v2.1.340",
        "▝▜██████▀  Haiku 5.5 · Claude Ultra",
        " ▝▝   ▝▝   ~/tide-pool",
        "",
        "❯ First question",
        "● First answer",
        "∷ Conversation compacted (ctrl+o to see the summary)",
        "❯ /clear",
        "❯ /compact",
    ]);
    assert!(dividers(&doc).is_empty());
    assert_eq!(person_prompts(&doc), vec!["First question", "/clear", "/compact"]);
    assert!(
        agent_texts(&doc)
            .join("\n")
            .contains("Conversation compacted (ctrl+o to see the summary)"),
        "unstyled compact notice without redrawn banner must be kept"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        None,
        "mid-session /clear without a redrawn banner must still drop model to neutral"
    );
}

#[test]
fn long_input_over_max_parsed_lines_preserves_windowed_cell_and_line_indexing() {
    let prefix_len = ReaderLimits::MAX_PARSED_LINES + 100;
    let make_prefixed = |file: &str| -> (TerminalLines, ConversationDocument) {
        let (fixture, _) = if file == "claude-after-clear.txt" {
            load_cleared_recording(file)
        } else {
            load_claude_fixture(file)
        };
        // Use a single multi-line prefix block so `slice_start > 0` without
        // saturating `ReaderLimits::MAX_BLOCKS`.
        let mut lines = Vec::with_capacity(prefix_len + fixture.lines.len());
        lines.push(TerminalLine::from_raw("● Prefix header"));
        for i in 1..prefix_len {
            lines.push(TerminalLine::from_raw(&format!("  prefix continuation {i}")));
        }
        lines.extend(fixture.lines);
        assert!(lines.len() > ReaderLimits::MAX_PARSED_LINES);
        let input = TerminalLines { base_line: 50, lines };
        let doc = build(AgentKind::Claude, &input, None);
        assert_eq!(doc.validate(), Ok(()), "{file} (prefixed): document must validate");
        (input, doc)
    };

    // 1. Claude `/clear` with styled redrawn banner and notices beyond 2,000 lines.
    let (clear_input, clear_doc) = make_prefixed("claude-after-clear.txt");
    let (_, baseline_clear_doc) = load_cleared_recording("claude-after-clear.txt");
    assert_eq!(dividers(&clear_doc), vec!["Conversation cleared"]);
    assert_eq!(person_prompts(&clear_doc), person_prompts(&baseline_clear_doc));
    assert!(
        agent_texts(&clear_doc).ends_with(&agent_texts(&baseline_clear_doc)),
        "the prefix is one more old answer above the line"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &clear_input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        })
    );
    let expected_window_base =
        clear_input.base_line + (clear_input.lines.len() - ReaderLimits::MAX_PARSED_LINES) as u64;
    assert!(
        clear_doc.blocks.iter().all(|b| b.id.line() >= expected_window_base),
        "block IDs must reflect base_line + slice_start"
    );

    // 2. Claude `/compact` with styled redrawn banner, muted italic divider,
    //    muted saved-path line, and styled `/compact` + `⎿ Compacted` echo beyond 2,000 lines.
    let (_, compact_doc) = make_prefixed("claude-after-compact.txt");
    let (_, baseline_compact_doc) = load_claude_fixture("claude-after-compact.txt");
    assert_eq!(dividers(&compact_doc), vec!["Conversation compacted"]);
    assert_eq!(person_prompts(&compact_doc), person_prompts(&baseline_compact_doc));
    let compact_answers = agent_texts(&compact_doc);
    let baseline_answers = agent_texts(&baseline_compact_doc);
    assert!(
        compact_answers.ends_with(&baseline_answers),
        "post-prefix compacted answers must match baseline exactly"
    );
    assert!(
        !compact_answers
            .iter()
            .any(|text| text.contains("Earlier messages are saved in") || text.contains("/compact")),
        "saved-path line and /compact echo must stay stripped past MAX_PARSED_LINES"
    );

    // 3. Claude permission prompt with dim-styled description beyond 2,000 lines.
    let (_, perm_doc) = make_prefixed("c27-claude-perm-bash-open.txt");
    let (_, baseline_perm_doc) = load_claude_fixture("c27-claude-perm-bash-open.txt");
    let perm = perm_doc
        .permission_prompt
        .as_ref()
        .expect("long-input Bash permission prompt must be detected");
    let baseline_perm = baseline_perm_doc
        .permission_prompt
        .as_ref()
        .expect("baseline Bash permission prompt");
    assert_eq!(perm.kind, PermissionPromptKind::Command);
    assert_eq!(perm, baseline_perm);
}

fn terminal_unique_prompt_first_lines(input: &TerminalLines) -> Vec<String> {
    let overlay_cmds = [
        "/model",
        "/effort",
        "/status",
        "/config",
        "/rewind",
        "/usage",
        "/stats",
        "/permissions",
        "/mcp",
        "/help",
        "/compact",
    ];
    let mut prompts: Vec<String> = Vec::new();
    for (idx, line) in input.lines.iter().enumerate() {
        let raw = line.text.trim_end();
        let Some(rest) = raw.strip_prefix("❯ ").or_else(|| raw.strip_prefix("❯\u{00A0}")) else {
            continue;
        };
        let body = rest.trim();
        if body.is_empty() {
            continue;
        }
        // Skip numbered option cursor lines (`❯ 1. ...`) and bare overlay/model commands.
        let is_numbered_opt = body.bytes().take_while(u8::is_ascii_digit).count() > 0
            && body.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(". ");
        if is_numbered_opt {
            continue;
        }
        let is_hidden_arg_cmd = ["/model ", "/effort "].iter().any(|prefix| {
            body.strip_prefix(prefix)
                .is_some_and(|rest| rest.split_whitespace().count() == 1)
        });
        let is_bare_overlay = overlay_cmds.contains(&body);
        if is_hidden_arg_cmd || is_bare_overlay {
            // Keep bare overlay commands that have no result line yet (e.g. an
            // open `/model` picker or `Switch model?` confirmation dialog).
            let has_result_below = input
                .lines
                .get((idx + 1)..input.lines.len().min(idx + 3))
                .and_then(|slice| slice.iter().find(|l| !l.text.trim().is_empty()))
                .is_some_and(|l| {
                    let t = l.text.trim();
                    t.contains("Set model to ")
                        || t.contains("Kept model as ")
                        || t.contains("Set effort level to ")
                        || t.ends_with("Cancelled")
                        || t.to_lowercase().ends_with("dialog dismissed")
                });
            // A repainted echo repeats on the next row before its one result row.
            let is_repainted_copy = input.lines.get(idx + 1).is_some_and(|next| next.text.trim_end() == raw);
            if is_hidden_arg_cmd || body == "/compact" || has_result_below || is_repainted_copy {
                continue;
            }
        }
        // Skip active input box draft at the bottom (bracketed by horizontal rules,
        // allowing multi-line wrapped drafts).
        let prev_is_rule = idx > 0 && input.lines[idx - 1].text.contains("────────");
        let next_is_rule = input
            .lines
            .get((idx + 1)..input.lines.len().min(idx + 6))
            .is_some_and(|slice| slice.iter().any(|l| l.text.contains("────────")));
        if prev_is_rule && next_is_rule {
            continue;
        }
        // Join immediately following 2-space wrapped continuation lines of the
        // prompt so a prompt re-wrapped at a narrower width matches its full text.
        let mut full_prompt = body.to_owned();
        let mut cont = idx + 1;
        while cont < input.lines.len() {
            let next_raw = input.lines[cont].text.trim_end();
            let Some(next_rest) = next_raw.strip_prefix("  ") else {
                break;
            };
            let next_trimmed = next_rest.trim();
            if next_trimmed.is_empty() || next_trimmed.starts_with('⎿') || next_trimmed.contains("more notice hidden")
            {
                break;
            }
            full_prompt.push(' ');
            full_prompt.push_str(next_trimmed);
            cont += 1;
        }
        if !prompts.iter().any(|p| p == &full_prompt) {
            prompts.push(full_prompt);
        }
    }
    prompts
}

#[test]
fn property_every_real_claude_recording_person_prompts_equal_terminal_history_in_order_each_once() {
    let recordings = [
        "c17-input-draft.txt",
        "c17-notices.txt",
        "c20-claude-layout.txt",
        "c21-claude-wrapped-table.txt",
        "c23-claude-inline.txt",
        "c25-claude-start-screen.txt",
        "claude-start-notices.txt",
        "claude-plain-turn1.txt",
        "claude-model-confirmed.txt",
        "claude-scrollback-turn1.txt",
        "claude-long-33turns.txt",
        "claude-after-compact.txt",
        "claude-after-clear.txt",
        "claude-resumed.txt",
        "claude-model-confirm-dialog.txt",
        "claude-model-confirmed-expanded.txt",
        "claude-model-session-only.txt",
        "claude-rewind-overlay.txt",
        "claude-long-60turns.txt",
        "claude-effort-confirm-and-dismiss.txt",
        "claude-partial-banner-repaint.txt",
    ];

    for file in recordings {
        let (input, doc) = load_claude_fixture(file);
        let expected_first_lines = terminal_unique_prompt_first_lines(&input);
        let actual_prompts = person_prompts(&doc);
        assert_eq!(
            actual_prompts.len(),
            expected_first_lines.len(),
            "{file}: person prompt count {} != unique terminal prompt count {}\nactual: {actual_prompts:?}\nexpected first lines: {expected_first_lines:?}",
            actual_prompts.len(),
            expected_first_lines.len()
        );
        for (actual, expected_first) in actual_prompts.iter().zip(&expected_first_lines) {
            let norm_actual: String = actual.split_whitespace().collect::<Vec<_>>().join(" ");
            let norm_expected: String = expected_first.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                norm_actual.starts_with(norm_expected.as_str()),
                "{file}: person prompt {actual:?} does not start with expected terminal prompt line {expected_first:?}"
            );
        }
    }
}

#[test]
fn real_claude_expanded_model_confirm_and_session_only_have_exact_turns_once() {
    let expected_four = [
        "Reply concisely with: a sentence with bold",
        "Read README.md and run ls -la in this directory, then summarize in one sentence.",
        "Use AskUserQuestion to ask TWO questions in one call:",
        "Use AskUserQuestion with TWO questions: Q1 Zone (High, Low) and Q2 Tool (Net, Bucket).",
    ];
    let (dialog_input, dialog_doc) = load_claude_fixture("claude-model-confirm-dialog.txt");
    assert_eq!(extract_model_info(AgentKind::Claude, &dialog_input), None);
    let dialog_prompts: Vec<String> = person_prompts(&dialog_doc)
        .into_iter()
        .filter(|p| p.trim() != "/model")
        .collect();
    assert_eq!(
        dialog_prompts.len(),
        expected_four.len(),
        "claude-model-confirm-dialog.txt: got {dialog_prompts:?}"
    );
    for (actual, prefix) in dialog_prompts.iter().zip(expected_four) {
        assert!(actual.starts_with(prefix), "{actual:?} !starts_with {prefix:?}");
    }

    let (confirmed_input, confirmed_doc) = load_claude_fixture("claude-model-confirmed-expanded.txt");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &confirmed_input),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        })
    );
    let confirmed_prompts = person_prompts(&confirmed_doc);
    assert_eq!(
        confirmed_prompts.len(),
        expected_four.len(),
        "claude-model-confirmed-expanded.txt: got {confirmed_prompts:?}"
    );
    for (actual, prefix) in confirmed_prompts.iter().zip(expected_four) {
        assert!(actual.starts_with(prefix), "{actual:?} !starts_with {prefix:?}");
    }
    let answers = agent_texts(&confirmed_doc);
    let readme_count = answers
        .iter()
        .filter(|a| a.contains("The README describes \"Tide Pool Explorer,\""))
        .count();
    assert_eq!(
        readme_count, 1,
        "orphan README agent tail must not leak into Turn 3: {answers:?}"
    );
    let evening_count = answers
        .iter()
        .filter(|a| a.contains("You chose Evening for the tide time and Foggy for the weather."))
        .count();
    assert_eq!(
        evening_count, 1,
        "Turn 3 answer must appear once after /model confirmation: {answers:?}"
    );

    let (session_input, session_doc) = load_claude_fixture("claude-model-session-only.txt");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &session_input),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        })
    );
    let session_prompts = person_prompts(&session_doc);
    let expected_six = [
        "Reply concisely with: a sentence with bold",
        "Read README.md and run ls -la in this directory, then summarize in one sentence.",
        "Use AskUserQuestion to ask TWO questions in one call:",
        "Use AskUserQuestion with TWO questions: Q1 Zone (High, Low) and Q2 Tool (Net, Bucket).",
        "Use WebFetch to fetch https://example.com/ and tell me the page title.",
        "Enter plan mode, write a 3-line plan to add Station D to notes.txt, then call ExitPlanMode to ask for plan approval.",
    ];
    assert_eq!(
        session_prompts.len(),
        expected_six.len(),
        "session-only model switch must keep each of the 6 turns once: {session_prompts:?}"
    );
    for (actual, prefix) in session_prompts.iter().zip(expected_six) {
        assert!(actual.starts_with(prefix), "{actual:?} !starts_with {prefix:?}");
    }
}

#[test]
fn real_claude_long_60turns_and_scrolled_off_start_notices_have_no_leaked_code_block() {
    let (full_input, full_doc) = load_claude_fixture("claude-long-60turns.txt");
    assert!(
        matches!(full_doc.blocks.first().map(|b| &b.body), Some(BlockBody::Person(_))),
        "first block in 60+ turn session must be Turn 1 person prompt, got {:?}",
        full_doc.blocks.first()
    );
    let prompts = person_prompts(&full_doc);
    let turn1_count = prompts
        .iter()
        .filter(|p| p.starts_with("Give a 2-item numbered list of tide-pool tips:"))
        .count();
    assert_eq!(turn1_count, 1, "Turn 1 must appear once in 60+ turn session");
    for n in 1..=52 {
        let marker = format!("Reply only: M{n:02}");
        let count = prompts.iter().filter(|p| p.trim() == marker).count();
        assert_eq!(count, 1, "marker prompt {marker} must appear once");
    }

    // Slice off the 3-line logo banner so the parse window begins directly at
    // the recorded ANSI-styled start-screen notices (`Fable 5.2...` +
    // `1 more notice hidden (ctrl+o to expand)`) before Turn 1.
    let scrolled_input = TerminalLines {
        base_line: 4,
        lines: full_input.lines[4..].to_vec(),
    };
    let scrolled_doc = build(AgentKind::Claude, &scrolled_input, None);
    assert_eq!(scrolled_doc.validate(), Ok(()));
    assert!(
        matches!(scrolled_doc.blocks.first().map(|b| &b.body), Some(BlockBody::Person(_))),
        "scrolled-off logo before Turn 1 must not leak start notices as a code block: {:?}",
        scrolled_doc.blocks.first()
    );
}

#[test]
fn negative_resumed_session_real_content_before_first_prompt_survives() {
    // On a resumed session or scrollback window starting mid-output before the
    // first visible `❯` prompt, real unstyled content (including indented code
    // or plain text mentioning models or notices without the proved ANSI
    // start-screen notice signals) must survive intact.
    let (_, doc) = build_claude(&[
        "  Fable 5.2 is here for your longest and toughest coding tasks. Switch with /model.",
        "  1 more notice hidden (ctrl+o to expand)",
        "  let tide_cm = 42;",
        "",
        "❯ Continue from the resumed session.",
        "● Continuing where we left off.",
    ]);
    assert!(
        matches!(doc.blocks.first().map(|b| &b.body), Some(BlockBody::Agent(_))),
        "real content before the first prompt on a resumed session must survive: {:?}",
        doc.blocks.first()
    );
    let first_agent = agent_texts(&doc).into_iter().next().expect("leading agent block");
    assert!(first_agent.contains("Fable 5.2 is here"));
    assert!(first_agent.contains("1 more notice hidden (ctrl+o to expand)"));
    assert!(first_agent.contains("let tide_cm = 42;"));
}

#[test]
fn negative_unstyled_orphaned_model_result_in_answer_is_kept() {
    let (_, doc) = build_claude(&[
        "❯ Show what Claude prints after switching models.",
        "● Claude prints this confirmation line:",
        "  ⎿  Set model to Sonnet 5.5 and saved as your default for new sessions",
        "  ⎿  Kept model as Haiku 5.5",
        "  Then returns to the prompt.",
    ]);
    let answers = agent_texts(&doc);
    let joined = answers.join("\n");
    assert!(
        joined.contains("Set model to Sonnet 5.5")
            || doc.blocks.iter().any(|b| matches!(b.body, BlockBody::ToolRun(_))),
        "unstyled quoted model result lines must not be stripped: {:?}",
        doc.blocks
    );
}

#[test]
fn negative_same_prompt_and_same_answer_twice_in_a_row_stays_two_turns() {
    // Same prompt and same answer twice in a row with the exact same completion
    // timestamp (same minute, same duration) and no redraw seam: stays 2 turns.
    let (_, doc_same_minute) = build_claude(&[
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(person_prompts(&doc_same_minute), vec!["status", "status"]);
    assert_eq!(agent_texts(&doc_same_minute), vec!["All good.", "All good."]);

    // Same prompt and same answer twice with no completion footers at all and
    // no redraw seam: stays 2 turns.
    let (_, doc_no_status) = build_claude(&["❯ ping", "● pong", "❯ ping", "● pong"]);
    assert_eq!(person_prompts(&doc_no_status), vec!["ping", "ping"]);
    assert_eq!(agent_texts(&doc_no_status), vec!["pong", "pong"]);

    // Same prompt where the second answer extends the first (at a space or a
    // newline) with no redraw seam between them: stays 2 turns (no prefix drop).
    let (_, doc_prefix_space) = build_claude(&["❯ check", "● OK", "❯ check", "● OK, all 4 checks passed."]);
    assert_eq!(person_prompts(&doc_prefix_space), vec!["check", "check"]);
    assert_eq!(agent_texts(&doc_prefix_space), vec!["OK", "OK, all 4 checks passed."]);

    let (_, doc_prefix_newline) = build_claude(&["❯ check", "● OK", "❯ check", "● OK", "  All 4 checks passed."]);
    assert_eq!(person_prompts(&doc_prefix_newline), vec!["check", "check"]);
    assert_eq!(agent_texts(&doc_prefix_newline).len(), 2);
}

#[test]
fn negative_agent_repeating_earlier_paragraph_verbatim_keeps_both() {
    // An agent repeating an earlier paragraph verbatim within one turn keeps both.
    let (_, doc_same_turn) = build_claude(&[
        "❯ summarize twice",
        "● Tide pool station A is healthy.",
        "● Tide pool station A is healthy.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(
        agent_texts(&doc_same_turn),
        vec!["Tide pool station A is healthy.", "Tide pool station A is healthy.",]
    );

    // A later turn with a different prompt ending with the exact same paragraph
    // and completion timestamp as an earlier turn keeps both paragraphs, even
    // when that later prompt is sent twice in a row.
    let (_, doc_cross_turn) = build_claude(&[
        "❯ check station A",
        "● All checks passed.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ check station B",
        "● Station B scanned.",
        "● All checks passed.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ check station B",
        "● Station B scanned.",
        "● All checks passed.",
        "✻ Worked for 1s · done 1:11 AM",
    ]);
    assert_eq!(
        person_prompts(&doc_cross_turn),
        vec!["check station A", "check station B", "check station B"]
    );
    let passed_count = agent_texts(&doc_cross_turn)
        .iter()
        .filter(|a| a.trim() == "All checks passed.")
        .count();
    assert_eq!(
        passed_count,
        3,
        "verbatim repeated agent paragraphs across turns must all be kept: {:?}",
        agent_texts(&doc_cross_turn)
    );
}

#[test]
fn negative_tool_running_twice_with_identical_output_keeps_both() {
    // Same tool call with identical output twice inside one turn keeps both calls.
    let (_, doc_within_turn) = build_claude(&[
        "❯ check twice",
        "● Bash(ls -la)",
        "  ⎿ README.md",
        "● Bash(ls -la)",
        "  ⎿ README.md",
        "● Both runs matched.",
        "✻ Worked for 2s · done 1:10 AM",
    ]);
    let tool_calls: Vec<&str> = doc_within_turn
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        tool_calls,
        vec!["Bash", "Bash"],
        "two identical tool runs in one turn must both be kept: {:?}",
        doc_within_turn.blocks
    );

    // Same tool call with identical output across two consecutive identical
    // prompts (no redraw seam) keeps both turns and both tool runs.
    let (_, doc_two_turns) = build_claude(&[
        "❯ run ls",
        "● Bash(ls -la)",
        "  ⎿ README.md",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ run ls",
        "● Bash(ls -la)",
        "  ⎿ README.md",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(person_prompts(&doc_two_turns), vec!["run ls", "run ls"]);
    let two_turn_tools: Vec<&str> = doc_two_turns
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        two_turn_tools,
        vec!["Bash", "Bash"],
        "two identical tool runs across two turns must both be kept: {:?}",
        doc_two_turns.blocks
    );
}

const ANSI_SET_MODEL_RESULT: &str = "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mSonnet 5.5\x1b[39m and saved as your default for new sessions";
const ANSI_CONFIG_ECHO: &str =
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/config\x1b[39m";
const ANSI_STATUS_ECHO: &str =
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/status\x1b[39m";
const ANSI_MODEL_ECHO: &str = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m";

#[test]
fn local_command_config_and_status_with_model_result_pair_cleanly_without_redraw_seam() {
    for cmd_echo in [ANSI_CONFIG_ECHO, ANSI_STATUS_ECHO] {
        let (_, doc) = build_claude(&[
            "❯ status",
            "● All good.",
            "✻ Worked for 1s · done 1:10 AM",
            cmd_echo,
            ANSI_SET_MODEL_RESULT,
            "❯ status",
            "● All good.",
            "✻ Worked for 1s · done 1:10 AM",
        ]);
        assert_eq!(
            person_prompts(&doc),
            vec!["status", "status"],
            "paired overlay command + model result must hide both without leaking a fake turn or setting a redraw seam"
        );
        assert_eq!(agent_texts(&doc), vec!["All good.", "All good."]);
    }
}

#[test]
fn local_command_status_then_nothing_stays_visible_without_redraw_seam() {
    let (_, doc_eof) = build_claude(&["❯ status", "● All good.", ANSI_STATUS_ECHO]);
    assert_eq!(person_prompts(&doc_eof), vec!["status", "/status"]);

    let (_, doc_followed) = build_claude(&[
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
        ANSI_STATUS_ECHO,
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(person_prompts(&doc_followed), vec!["status", "/status", "status"]);
    assert_eq!(agent_texts(&doc_followed), vec!["All good.", "All good."]);
}

#[test]
fn person_typing_model_command_text_inside_normal_message_is_preserved() {
    let (_, doc) = build_claude(&[
        "❯ Explain what /model does in Claude Code.",
        "● It opens the model picker.",
        "❯ /model is not switching models properly",
        "● Let me check your configuration.",
        "❯ Look at this command:",
        "  /model",
        "● That command opens the picker.",
        "❯ /model",
        "● The /model command switches the active model.",
    ]);
    let prompts = person_prompts(&doc);
    assert_eq!(prompts.len(), 4, "all four normal messages must survive: {prompts:?}");
    assert!(prompts[0].contains("/model"));
    assert!(prompts[1].contains("/model is not switching"));
    assert!(prompts[2].contains("/model"));
    assert_eq!(prompts[3].trim(), "/model");
}

#[test]
fn result_row_at_top_of_parse_window_is_not_a_repaint_seam() {
    // ANSI-styled model result at line 0 (cut off from its `❯ /model` by the
    // top of the parse window, not orphaned by a mid-body Ink repaint):
    // chrome is stripped without marking a redraw seam, so both turns stay.
    let (_, doc_line0) = build_claude(&[
        ANSI_SET_MODEL_RESULT,
        "",
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert!(
        matches!(doc_line0.blocks.first().map(|b| &b.body), Some(BlockBody::Person(_))),
        "top-of-window ANSI model result must not leak as a stray leading block: {:?}",
        doc_line0.blocks.first()
    );
    assert_eq!(person_prompts(&doc_line0), vec!["status", "status"]);
    assert_eq!(agent_texts(&doc_line0), vec!["All good.", "All good."]);

    // Same with a leading blank line before the window-cut result row.
    let (_, doc_line1) = build_claude(&["", ANSI_SET_MODEL_RESULT, "❯ ping", "● pong", "❯ ping", "● pong"]);
    assert_eq!(person_prompts(&doc_line1), vec!["ping", "ping"]);
    assert_eq!(agent_texts(&doc_line1), vec!["pong", "pong"]);

    // Unstyled result text at line 0 is kept intact and sets no seam.
    let (_, doc_unstyled) = build_claude(&[
        "  ⎿  Set model to Sonnet 5.5 and saved as your default for new sessions",
        "",
        "❯ ping",
        "● pong",
        "❯ ping",
        "● pong",
    ]);
    assert_eq!(person_prompts(&doc_unstyled), vec!["ping", "ping"]);
    assert!(
        doc_unstyled
            .blocks
            .first()
            .is_some_and(|b| !matches!(b.body, BlockBody::Person(_))),
        "unstyled leading text must survive: {:?}",
        doc_unstyled.blocks
    );
}

#[test]
fn negative_paired_local_command_echo_never_unlocks_single_prefix_or_multi_dedup() {
    // 1. Paired `/model` echo between two identical turns (same completion
    // status) must NOT set a seam or unlock single-turn `seam_replay`.
    let (_, doc_single_completed) = build_claude(&[
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
        ANSI_MODEL_ECHO,
        ANSI_SET_MODEL_RESULT,
        "❯ status",
        "● All good.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(person_prompts(&doc_single_completed), vec!["status", "status"]);
    assert_eq!(agent_texts(&doc_single_completed), vec!["All good.", "All good."]);

    // 2. Paired `/model` echo between an unfinished turn and a prefix-extended
    // answer must NOT unlock continuation-boundary `allow_prefix`.
    let (_, doc_prefix) = build_claude(&[
        "❯ check",
        "● OK",
        ANSI_MODEL_ECHO,
        ANSI_SET_MODEL_RESULT,
        "❯ check",
        "● OK, all 4 checks passed.",
    ]);
    assert_eq!(person_prompts(&doc_prefix), vec!["check", "check"]);
    assert_eq!(agent_texts(&doc_prefix), vec!["OK", "OK, all 4 checks passed."]);

    // 3. Paired `/model` echo between a repeated 2-turn sequence `[A, B, A, B]`
    // with no completion footers must NOT unlock multi-turn `seam_replay`.
    let (_, doc_multi) = build_claude(&[
        "❯ alpha",
        "● one",
        "❯ beta",
        "● two",
        ANSI_MODEL_ECHO,
        ANSI_SET_MODEL_RESULT,
        "❯ alpha",
        "● one",
        "❯ beta",
        "● two",
    ]);
    assert_eq!(person_prompts(&doc_multi), vec!["alpha", "beta", "alpha", "beta"]);
    assert_eq!(agent_texts(&doc_multi), vec!["one", "two", "one", "two"]);
}

#[test]
fn negative_non_repaint_flow_never_triggers_orphan_banner_or_tail_seams() {
    // 1. ANSI-styled model result line inside a fenced code block between two
    // identical turns must NOT be stripped or set an orphaned-result seam.
    let (_, doc_fenced) = build_claude(&[
        "❯ show snippet",
        "● Example output:",
        "  ```text",
        ANSI_SET_MODEL_RESULT,
        "  ```",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ show snippet",
        "● Example output:",
        "  ```text",
        ANSI_SET_MODEL_RESULT,
        "  ```",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(person_prompts(&doc_fenced), vec!["show snippet", "show snippet"]);
    assert!(
        agent_texts(&doc_fenced)
            .iter()
            .all(|a| a.contains("Set model to Sonnet 5.5")),
        "fenced model result lines must survive: {:?}",
        agent_texts(&doc_fenced)
    );

    // 2. Unstyled start-screen notice text in ordinary prose between two
    // identical turns must NOT trigger a redrawn-banner seam.
    let (_, doc_notice_prose) = build_claude(&[
        "❯ quote notice",
        "● Claude prints:",
        "  Fable 5.2 is here for your longest and toughest coding tasks. Switch with /model.",
        "  1 more notice hidden (ctrl+o to expand)",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ quote notice",
        "● Claude prints:",
        "  Fable 5.2 is here for your longest and toughest coding tasks. Switch with /model.",
        "  1 more notice hidden (ctrl+o to expand)",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(person_prompts(&doc_notice_prose), vec!["quote notice", "quote notice"]);
    assert_eq!(agent_texts(&doc_notice_prose).len(), 2);

    // 3. Collapse-orphan Case 1 negative: the same collapsed tool row inside a
    // real person turn (not standalone after a completion footer) sets no seam.
    let (_, doc_tool_turn) = build_claude(&[
        "❯ inspect",
        "  Read 1 file, listed 1 directory (ctrl+o to expand)",
        "● Looks fine.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ quick check",
        "  Read 1 file, listed 1 directory (ctrl+o to expand)",
        "❯ inspect",
        "  Read 1 file, listed 1 directory (ctrl+o to expand)",
        "● Looks fine.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(
        person_prompts(&doc_tool_turn),
        vec!["inspect", "quick check", "inspect"]
    );

    // 4. Collapse-orphan Case 2 negative (non-adjacent `k + 1 < i` in same
    // minute): a later turn legitimately ending with the same paragraph and
    // timestamp as an earlier turn must keep its paragraph and set no seam.
    let (_, doc_case2_non_adj) = build_claude(&[
        "❯ check A",
        "● All checks passed.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ check C",
        "● C ok.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ check B",
        "● B scanned.",
        "● All checks passed.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ check C",
        "● C ok.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(
        person_prompts(&doc_case2_non_adj),
        vec!["check A", "check C", "check B", "check C"]
    );
    let passed_count = agent_texts(&doc_case2_non_adj)
        .iter()
        .filter(|a| a.trim() == "All checks passed.")
        .count();
    assert_eq!(
        passed_count, 2,
        "non-adjacent same-minute trailing paragraph must not be stripped as an orphan suffix"
    );
}

#[test]
fn negative_bash_tool_printing_set_model_in_muted_default_or_forged_accent_stays_and_sets_no_seam() {
    let muted_grey = "\x1b[38;2;153;153;153m  ⎿ \u{00A0}Set model to gpt-4o in config.yaml\x1b[39m";
    let default_color = "  ⎿  Set model to gpt-4o in config.yaml";
    let forged_accent =
        "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mgpt-4o\x1b[39m in config.yaml";
    let person_prompt =
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255mrun set-model script\x1b[39m";

    for (label, tool_row) in [
        ("muted grey", muted_grey),
        ("default color", default_color),
        ("forged accent SGR", forged_accent),
    ] {
        let (_, doc) = build_claude(&[
            person_prompt,
            "● Bash(./set-model.sh)",
            tool_row,
            "● Updated config.yaml.",
            "✻ Worked for 1s · done 1:10 AM",
            person_prompt,
            "● Bash(./set-model.sh)",
            tool_row,
            "● Updated config.yaml.",
            "✻ Worked for 1s · done 1:10 AM",
        ]);

        assert_eq!(
            person_prompts(&doc),
            vec!["run set-model script", "run set-model script"],
            "{label}: Bash tool output must never set a redraw seam or delete a repeated person turn"
        );
        let previews: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::ToolRun(calls) => {
                    Some(calls.iter().flat_map(|c| c.preview.iter().cloned()).collect::<Vec<_>>())
                }
                _ => None,
            })
            .flatten()
            .collect();
        let matching_rows = previews
            .iter()
            .filter(|line| line.contains("Set model to gpt-4o in config.yaml"))
            .count();
        assert_eq!(
            matching_rows, 2,
            "{label}: Bash tool output row must stay visible in both turns, got previews: {previews:?}"
        );
    }
}

#[test]
fn negative_person_sending_same_message_twice_with_model_change_or_seam_between_keeps_both() {
    let person_prompt = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255mcheck tide\x1b[39m";

    // 1. Real person sends the same message twice with a paired `/model` switch between them.
    let (_, doc_paired_switch) = build_claude(&[
        person_prompt,
        "● Tide is rising.",
        "✻ Worked for 1s · done 1:10 AM",
        ANSI_MODEL_ECHO,
        ANSI_SET_MODEL_RESULT,
        person_prompt,
        "● Tide is rising.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(
        person_prompts(&doc_paired_switch),
        vec!["check tide", "check tide"],
        "genuine repeated message across a /model switch must keep both turns"
    );
    assert_eq!(
        agent_texts(&doc_paired_switch),
        vec!["Tide is rising.", "Tide is rising."]
    );

    // 2. Even when an ANSI-proved orphaned local command result sits between
    //    two repeated person turns (setting a redraw seam), the seam alone
    //    must never delete the earlier person turn.
    let (_, doc_orphan_seam) = build_claude(&[
        person_prompt,
        "● Tide is rising.",
        "✻ Worked for 1s · done 1:10 AM",
        ANSI_SET_MODEL_RESULT,
        person_prompt,
        "● Tide is rising.",
        "✻ Worked for 1s · done 1:10 AM",
    ]);
    assert_eq!(
        person_prompts(&doc_orphan_seam),
        vec!["check tide", "check tide"],
        "a redraw seam alone must never delete a repeated person turn"
    );
    assert_eq!(
        agent_texts(&doc_orphan_seam),
        vec!["Tide is rising.", "Tide is rising."]
    );

    // 3. Unfinished repeated turn with a redraw seam between them also stays
    //    two turns (no single-turn seam_replay deletion).
    let (_, doc_unfinished_seam) = build_claude(&[
        person_prompt,
        "● Tide is rising.",
        ANSI_SET_MODEL_RESULT,
        person_prompt,
        "● Tide is rising. High tide at 14:00.",
    ]);
    assert_eq!(
        person_prompts(&doc_unfinished_seam),
        vec!["check tide", "check tide"],
        "a redraw seam alone must never delete an earlier person turn even without completion footers"
    );

    // 4. Plain (unstyled) recording with `/model` and `Set model to ...` never
    //    fires ANSI strip rules or seam deletion.
    let (_, doc_plain) = build_claude(&[
        "❯ check tide",
        "● Tide is rising.",
        "❯ /model",
        "  ⎿  Set model to Sonnet 5.5 and saved as your default for new sessions",
        "❯ check tide",
        "● Tide is rising.",
    ]);
    assert_eq!(
        person_prompts(&doc_plain),
        vec!["check tide", "/model", "check tide"],
        "plain unstyled recording must not strip local command echoes or delete repeated turns"
    );
}

struct ColorDepthModelCase {
    label: &'static str,
    person_hi: &'static str,
    person_next: &'static str,
    bare_model_echo: &'static str,
    arg_model_echo: &'static str,
    set_model_result: &'static str,
    kept_model_result: &'static str,
    effort_result: &'static str,
}

const COLOR_DEPTH_MODEL_CASES: &[ColorDepthModelCase] = &[
    ColorDepthModelCase {
        label: "truecolor (RGB 55/153/177,185,249)",
        person_hi: "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255mhi\x1b[39m",
        person_next: "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255mnext\x1b[39m",
        bare_model_echo: "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m",
        arg_model_echo: "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model haiku\x1b[39m",
        set_model_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m",
        kept_model_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mKept model as \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m",
        effort_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet effort level to \x1b[38;2;177;185;249mhigh\x1b[39m",
    },
    ColorDepthModelCase {
        // Exact palette recorded in tests/fixtures/terminal/c20-claude-layout.txt:
        // prompt band 48;5;237, muted text 38;5;246, accent 38;5;153.
        label: "256-color (c20 palette: bg=237, muted=246, accent=153)",
        person_hi: "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mhi\x1b[39m\x1b[49m",
        person_next: "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mnext\x1b[39m\x1b[49m",
        bare_model_echo: "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231m/model\x1b[39m\x1b[49m",
        arg_model_echo: "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231m/model haiku\x1b[39m\x1b[49m",
        set_model_result: "\x1b[38;5;246m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;5;153mHaiku 5.5\x1b[39m",
        kept_model_result: "\x1b[38;5;246m  ⎿ \u{00A0}\x1b[39mKept model as \x1b[38;5;153mHaiku 5.5\x1b[39m",
        effort_result: "\x1b[38;5;246m  ⎿ \u{00A0}\x1b[39mSet effort level to \x1b[38;5;153mhigh\x1b[39m",
    },
    ColorDepthModelCase {
        // 16-color palette: prompt band bg=100 (Ansi 8), muted fg=90 (Ansi 8),
        // chromatic accent fg=94 (bright blue, Ansi 12) / fg=36 (cyan, Ansi 6).
        label: "16-color (bg=100, muted=90, accent=94/36)",
        person_hi: "\x1b[90;100m❯ \x1b[39mhi\x1b[49m",
        person_next: "\x1b[90;100m❯ \x1b[39mnext\x1b[49m",
        bare_model_echo: "\x1b[90;100m❯ \x1b[39m/model\x1b[49m",
        arg_model_echo: "\x1b[90;100m❯ \x1b[39m/model haiku\x1b[49m",
        set_model_result: "\x1b[90m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[94mHaiku 5.5\x1b[39m",
        kept_model_result: "\x1b[90m  ⎿ \u{00A0}\x1b[39mKept model as \x1b[36mHaiku 5.5\x1b[39m",
        effort_result: "\x1b[90m  ⎿ \u{00A0}\x1b[39mSet effort level to \x1b[94mhigh\x1b[39m",
    },
];

#[test]
fn local_command_model_switch_hides_echo_and_result_across_color_depths() {
    for case in COLOR_DEPTH_MODEL_CASES {
        // 1. Bare `/model` + `Set model to <accent>Haiku 5.5`
        let (_, doc_bare) = build_claude(&[
            case.person_hi,
            "● hello",
            case.bare_model_echo,
            case.set_model_result,
            case.person_next,
            "● done",
        ]);
        assert_eq!(
            person_prompts(&doc_bare),
            vec!["hi", "next"],
            "{}: bare /model echo must be hidden, not shown as a fake person turn",
            case.label
        );
        assert!(
            agent_texts(&doc_bare).iter().all(|text| !text.contains("Set model to")),
            "{}: Set model to result row must be hidden, got {:?}",
            case.label,
            agent_texts(&doc_bare)
        );

        // 2. `/model haiku` + `Set model to <accent>Haiku 5.5`
        let (_, doc_arg) = build_claude(&[
            case.person_hi,
            "● hello",
            case.arg_model_echo,
            case.set_model_result,
            case.person_next,
            "● done",
        ]);
        assert_eq!(
            person_prompts(&doc_arg),
            vec!["hi", "next"],
            "{}: arg /model",
            case.label
        );
        assert!(
            agent_texts(&doc_arg).iter().all(|text| !text.contains("Set model to")),
            "{}: arg /model result row must be hidden, got {:?}",
            case.label,
            agent_texts(&doc_arg)
        );

        // 3. Bare `/model` + `Kept model as <accent>Haiku 5.5` and `Set effort level to <accent>high`
        let (_, doc_other) = build_claude(&[
            case.person_hi,
            "● hello",
            case.bare_model_echo,
            case.kept_model_result,
            case.bare_model_echo,
            case.effort_result,
            case.person_next,
            "● done",
        ]);
        assert_eq!(
            person_prompts(&doc_other),
            vec!["hi", "next"],
            "{}: Kept model / Set effort echoes must be hidden",
            case.label
        );
        assert!(
            agent_texts(&doc_other)
                .iter()
                .all(|text| !text.contains("Kept model as") && !text.contains("Set effort level to")),
            "{}: Kept model / Set effort result rows must be hidden, got {:?}",
            case.label,
            agent_texts(&doc_other)
        );
    }
}

#[test]
fn negative_non_accent_colors_rejected_for_orphaned_local_command_result_across_color_depths() {
    let hook_256 = "\x1b[38;5;246m  ⎿ \u{00A0}\x1b[39mSet model to ";

    let mut rejected_sgrs: Vec<(String, String)> = vec![
        ("DefaultForeground".to_string(), "\x1b[39m".to_string()),
        (
            "truecolor muted RGB(153,153,153)".to_string(),
            "\x1b[38;2;153;153;153m".to_string(),
        ),
        (
            "truecolor near-grey RGB(180,185,180)".to_string(),
            "\x1b[38;2;180;185;180m".to_string(),
        ),
        ("16-color black (30 / Ansi 0)".to_string(), "\x1b[30m".to_string()),
        ("16-color white (37 / Ansi 7)".to_string(), "\x1b[37m".to_string()),
        ("16-color muted grey (90 / Ansi 8)".to_string(), "\x1b[90m".to_string()),
        (
            "16-color bright white (97 / Ansi 15)".to_string(),
            "\x1b[97m".to_string(),
        ),
        (
            "DIM + 256-color accent (2;38;5;153)".to_string(),
            "\x1b[2;38;5;153m".to_string(),
        ),
    ];
    // Every grey cube entry: 16, 59, 102, 145, 188, 231.
    for grey_cube in [16u8, 59, 102, 145, 188, 231] {
        rejected_sgrs.push((
            format!("256-color grey cube {grey_cube}"),
            format!("\x1b[38;5;{grey_cube}m"),
        ));
    }
    // Every greyscale ramp entry: 232..=255 (including recorded muted 246 and rule 244).
    for grey_ramp in 232u8..=255 {
        rejected_sgrs.push((
            format!("256-color greyscale ramp {grey_ramp}"),
            format!("\x1b[38;5;{grey_ramp}m"),
        ));
    }

    for (label, sgr) in &rejected_sgrs {
        // Without a paired local command echo row above it, an orphaned result
        // row with a non-accent value color must NOT be stripped.
        let result_row = format!("{hook_256}{sgr}Haiku 5.5\x1b[0m");
        let (_, doc) = build_claude(&[
            "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mhi\x1b[39m\x1b[49m",
            "● hello",
            &result_row,
            "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mnext\x1b[39m\x1b[49m",
            "● done",
        ]);
        let has_result_preview = doc.blocks.iter().any(|b| match &b.body {
            BlockBody::ToolRun(calls) => calls
                .iter()
                .any(|c| c.preview.iter().any(|l| l.contains("Set model to Haiku 5.5"))),
            BlockBody::Agent(nodes) => {
                let mut text = String::new();
                flatten_nodes_text(nodes, &mut text);
                text.contains("Set model to Haiku 5.5")
            }
            _ => false,
        });
        assert!(
            has_result_preview,
            "{label}: orphaned non-accent result row without a paired echo must NOT be stripped"
        );
    }
}

#[test]
fn real_claude_effort_cancelled_and_confirmed_hide_cleanly_with_plain_fg_results() {
    let (input, doc) = load_claude_fixture("claude-effort-confirm-and-dismiss.txt");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: Some("low".to_owned()),
        })
    );
    let prompts = person_prompts(&doc);
    assert_eq!(
        prompts,
        vec![
            "Reply with only: T1_ALPHA",
            "Reply with only: T2_BRAVO\n●PT2_BRAVO",
            "Reply with only: T3_CHARLIE",
            "Reply with only: T4_DELTA",
            "Reply with only: T5_ECHO",
            "Reply with only: T6_FOXTROT",
            "Reply with only: T7_GOLF",
        ],
        "/effort cancelled/confirmed, /config, /status, and /model must never leak as person turns"
    );
    assert!(
        !doc.blocks.iter().any(|b| matches!(b.body, BlockBody::ToolRun(_))),
        "/effort cancelled/confirmed must not leak a phantom '1 tool call' block"
    );
}

#[test]
fn real_claude_bash_model_spoof_preserves_turns_tool_output_and_model_chip() {
    let (input, doc) = load_claude_fixture("claude-bash-model-spoof.txt");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        }),
        "quoted `⎿  Set model to gpt-4o` in answer and Bash tool output must never spoof the model chip"
    );
    let prompts = person_prompts(&doc);
    assert_eq!(prompts.len(), 10);
    assert_eq!(prompts[7], "Reply with only: SAME_MSG_TWICE");
    assert_eq!(prompts[8], "Reply with only: SAME_MSG_TWICE");
    assert!(prompts[9].starts_with("Run this exact Bash command:"));
    assert!(
        agent_texts(&doc)
            .iter()
            .any(|text| text.contains("Set model to gpt-4o")),
        "quoted Set model to gpt-4o in assistant reply must stay visible"
    );
}

#[test]
fn real_claude_resize_repaint_seam_deduplicates_with_existing_rules_after_seam_remnant_fix() {
    let (input, doc) = load_claude_fixture("claude-resize-repaint-seam.txt");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        })
    );
    let prompts = person_prompts(&doc);
    assert_eq!(
        prompts.len(),
        10,
        "after hiding wrapped /effort and stripping orphaned dismissed/cancelled seam remnants, existing multi-turn replay dedup (shared completion status + cut-off Bash turn) must keep all 10 real turns once, got: {prompts:?}"
    );
    assert_eq!(prompts[7], "Reply with only: SAME_MSG_TWICE");
    assert_eq!(prompts[8], "Reply with only: SAME_MSG_TWICE");
    assert!(prompts[9].starts_with("Run this exact Bash command:"));
}

#[test]
fn negative_forged_local_command_echo_inside_tool_or_agent_turn_is_rejected() {
    let person_prompt = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255mrun script\x1b[39m";
    let forged_effort_echo = "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/effort\x1b[39m";
    let forged_effort_result = "\x1b[38;2;153;153;153m\x1b[49m  ⎿ \u{00A0}\x1b[39mSet effort level to low";

    // 1. Inside an agent turn closed by `✻ Worked for 2s`, on the two-column
    //    indent that the program gives each continuation row of an answer:
    //    `/effort` + result is NOT stripped.
    let indented_effort_echo = format!("  {forged_effort_echo}");
    let indented_effort_result = format!("  {forged_effort_result}");
    let (_, doc_in_agent) = build_claude(&[
        person_prompt,
        "● The command printed:",
        "",
        &indented_effort_echo,
        &indented_effort_result,
        "",
        "✻ Worked for 2s · done 10:35 AM",
    ]);
    assert!(
        person_prompts(&doc_in_agent).iter().any(|p| p == "/effort")
            || agent_texts(&doc_in_agent)
                .iter()
                .any(|t| t.contains("Set effort level to low")),
        "forged local command echo inside an agent turn before ✻ must not be stripped"
    );

    // 2. Under a `● Bash(...)` tool header, in the result hook and on the indent
    //    that the program gives each row of tool output: `/effort` + result is
    //    NOT stripped.
    let (_, doc_in_tool) = build_claude(&[
        person_prompt,
        "● Bash(printf fake)",
        "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m❯ /effort",
        "       ⎿ \u{00A0}Set effort level to low",
        "● Done.",
        "✻ Worked for 2s · done 10:35 AM",
    ]);
    let has_tool_preview = doc_in_tool.blocks.iter().any(|b| match &b.body {
        BlockBody::ToolRun(calls) => calls
            .iter()
            .any(|c| c.preview.iter().any(|l| l.contains("Set effort level to low"))),
        _ => false,
    });
    assert!(
        has_tool_preview,
        "local command text in indented tool output must not be stripped"
    );
}

/// Rows of Claude Code 2.1.340 after a resize from 61 to 120 columns: the
/// program repaints from scrollback, leaves a stale status footer below a
/// real echo and its result, and repeats one echo before its one result row.
#[test]
fn repainted_local_command_pairs_stay_hidden_and_update_the_chip() {
    let prompt = |text: &str| {
        format!("\x1b[38;2;153;153;153;48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m{text}\x1b[39m \x1b[0m")
    };
    let hook = |body: &str| {
        format!(
            "\x1b[38;2;153;153;153m \x1b[39m \x1b[38;2;153;153;153m⎿\x1b[39m \x1b[38;2;153;153;153m\u{00A0}\x1b[39m{body}"
        )
    };
    let footer = "\x1b[38;2;153;153;153m✻\x1b[39m \x1b[38;2;153;153;153mWorked for 1s · done 4:34 PM\x1b[0m";
    let kept = hook("Kept model as \x1b[38;2;177;185;249mOpus\x1b[39m \x1b[38;2;177;185;249m5.5\x1b[39m");
    let lines = [
        prompt("Reply with only: W61_P2"),
        String::new(),
        "\x1b[38;2;255;255;255m●\x1b[39m W61_P2".to_owned(),
        String::new(),
        footer.to_owned(),
        String::new(),
        prompt("/model"),
        prompt("/model"),
        kept,
        String::new(),
        prompt("/effort low"),
        hook(
            "Set effort level to low (saved as your default for new sessions): Quick, straightforward implementation with",
        ),
        "     minimal overhead".to_owned(),
        footer.to_owned(),
        String::new(),
        "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(printf done)".to_owned(),
        hook("done"),
        prompt("/config"),
        hook("Config dialog dismissed"),
        String::new(),
        prompt("Reply with only: W61_P3"),
    ];
    let line_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (input, doc) = build_claude(&line_refs);
    assert_eq!(
        person_prompts(&doc),
        vec!["Reply with only: W61_P2", "Reply with only: W61_P3"],
        "each echo with a result row is a local command, not a person turn"
    );
    let text = collect_all_doc_text(&doc);
    for hidden in [
        "Kept model as",
        "Set effort level",
        "minimal overhead",
        "dialog dismissed",
    ] {
        assert!(
            !text.contains(hidden),
            "result text {hidden:?} must be hidden: {text:?}"
        );
    }
    assert!(
        text.contains("W61_P2") && text.contains("printf done"),
        "real content must stay: {text:?}"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        Some(ModelInfo {
            model: "Opus 5.5".to_owned(),
            effort: Some("low".to_owned()),
        }),
        "each hidden model or effort result must change the chip"
    );
}

struct DepthNegativeCase {
    label: &'static str,
    person_prompt: &'static str,
    muted_tool_row: &'static str,
    forged_accent_tool_row: &'static str,
    orphaned_proved_result: &'static str,
}

const DEPTH_NEGATIVE_CASES: &[DepthNegativeCase] = &[
    DepthNegativeCase {
        label: "truecolor",
        person_prompt: "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255mrun script\x1b[39m",
        muted_tool_row: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}Set model to Haiku 5.5\x1b[39m",
        forged_accent_tool_row: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m",
        orphaned_proved_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m",
    },
    DepthNegativeCase {
        label: "256-color",
        person_prompt: "\x1b[38;5;246m\x1b[48;5;237m❯ \x1b[38;5;231mrun script\x1b[39m\x1b[49m",
        muted_tool_row: "\x1b[38;5;246m  ⎿ \u{00A0}Set model to Haiku 5.5\x1b[39m",
        forged_accent_tool_row: "\x1b[38;5;246m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;5;153mHaiku 5.5\x1b[39m",
        orphaned_proved_result: "\x1b[38;5;246m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;5;153mHaiku 5.5\x1b[39m",
    },
    DepthNegativeCase {
        label: "16-color",
        person_prompt: "\x1b[90;100m❯ \x1b[39mrun script\x1b[49m",
        muted_tool_row: "\x1b[90m  ⎿ \u{00A0}Set model to Haiku 5.5\x1b[39m",
        forged_accent_tool_row: "\x1b[90m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[94mHaiku 5.5\x1b[39m",
        orphaned_proved_result: "\x1b[90m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[94mHaiku 5.5\x1b[39m",
    },
];

#[test]
fn negative_tool_output_and_forged_accent_per_color_depth_and_plain() {
    for case in DEPTH_NEGATIVE_CASES {
        for (variant, tool_row) in [
            ("muted grey tool output", case.muted_tool_row),
            ("forged accent under tool header", case.forged_accent_tool_row),
        ] {
            let (_, doc) = build_claude(&[
                case.person_prompt,
                "● Bash(./set-model.sh)",
                tool_row,
                "● Done.",
                "✻ Worked for 1s · done 1:10 AM",
                case.person_prompt,
                "● Bash(./set-model.sh)",
                tool_row,
                "● Done.",
                "✻ Worked for 1s · done 1:10 AM",
            ]);
            assert_eq!(
                person_prompts(&doc),
                vec!["run script", "run script"],
                "{} / {variant}: must keep both repeated person turns",
                case.label
            );
            let matching_previews = doc
                .blocks
                .iter()
                .filter_map(|b| match &b.body {
                    BlockBody::ToolRun(calls) => Some(calls),
                    _ => None,
                })
                .flatten()
                .flat_map(|c| c.preview.iter())
                .filter(|line| line.contains("Set model to Haiku 5.5"))
                .count();
            assert_eq!(
                matching_previews, 2,
                "{} / {variant}: tool output must stay visible in both turns",
                case.label
            );
        }

        // Even an orphaned proved result of that depth between two repeated turns
        // (setting a redraw seam) must never delete a person turn on its own.
        let (_, doc_seam) = build_claude(&[
            case.person_prompt,
            "● Done.",
            "✻ Worked for 1s · done 1:10 AM",
            case.orphaned_proved_result,
            case.person_prompt,
            "● Done.",
            "✻ Worked for 1s · done 1:10 AM",
        ]);
        assert_eq!(
            person_prompts(&doc_seam),
            vec!["run script", "run script"],
            "{}: redraw seam alone must never delete a person turn",
            case.label
        );
    }

    // Plain (unstyled) recording: neither tool output nor bare `/model` + result is stripped.
    let (_, doc_plain) = build_claude(&[
        "❯ run script",
        "● Bash(./set-model.sh)",
        "  ⎿ \u{00A0}Set model to Haiku 5.5",
        "● Done.",
        "❯ /model",
        "  ⎿ \u{00A0}Set model to Haiku 5.5",
        "❯ run script",
        "● Done.",
    ]);
    assert_eq!(
        person_prompts(&doc_plain),
        vec!["run script", "/model", "run script"],
        "plain unstyled recording must never fire local command stripping or turn deletion"
    );
}

#[test]
fn negative_styled_agent_prose_ending_with_inline_code_slash_model_before_next_prompt() {
    // Recorded Claude Code 2.1.340 styling: banner, agent bullet, inline-code
    // accent `RGB(177, 185, 249)` on `/model`, and prompt band `RGB(55, 55, 55)`.
    let lines = [
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku\x1b[39m \x1b[38;2;153;153;153m5.5\x1b[39m \x1b[38;2;153;153;153mwith\x1b[39m \x1b[38;2;153;153;153mmedium\x1b[39m \x1b[38;2;153;153;153meffort\x1b[39m \x1b[38;2;153;153;153m·\x1b[39m \x1b[38;2;153;153;153mClaude\x1b[39m \x1b[38;2;153;153;153mUltra\x1b[39m",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/workspace/tide-pool\x1b[39m",
        "",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mWhich model should I use?\x1b[39m",
        "",
        "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Haiku is faster for this task.",
        "  If you want a faster model, switch with \x1b[38;2;177;185;249m/model\x1b[39m.",
        "",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mnext prompt\x1b[39m",
        "",
        "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Ready.",
    ];
    let (input, doc) = build_claude(&lines);
    assert_eq!(person_prompts(&doc), vec!["Which model should I use?", "next prompt"]);
    let answers = agent_texts(&doc);
    assert_eq!(answers.len(), 2);
    assert!(
        answers[0].contains("If you want a faster model, switch with /model."),
        "styled agent prose ending in inline-code /model. before next prompt must stay visible: {answers:?}"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: Some("medium".to_owned()),
        })
    );
    assert!(doc.permission_prompt.is_none());
}

#[derive(Clone, Copy, Debug)]
enum MatrixRule {
    MidBodyStartNotice,
    ProvedLocalCommandPair,
    UnpairedDismissedOrCancelledHook,
    MultiTurnReplayDedupAtResizeSeam,
    RewindOverlay,
    ModelInfoAcceptance,
    LongScrollbackStartNotice,
    ClearAfterNoticesOrFence,
}

impl MatrixRule {
    const ALL: [Self; 8] = [
        Self::MidBodyStartNotice,
        Self::ProvedLocalCommandPair,
        Self::UnpairedDismissedOrCancelledHook,
        Self::MultiTurnReplayDedupAtResizeSeam,
        Self::RewindOverlay,
        Self::ModelInfoAcceptance,
        Self::LongScrollbackStartNotice,
        Self::ClearAfterNoticesOrFence,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::MidBodyStartNotice => "mid-body start-notice strip",
            Self::ProvedLocalCommandPair => "proved local command pair",
            Self::UnpairedDismissedOrCancelledHook => "unpaired dismissed/cancelled hook remnant",
            Self::MultiTurnReplayDedupAtResizeSeam => "multi-turn replay dedup at resize seam",
            Self::RewindOverlay => "rewind overlay",
            Self::ModelInfoAcceptance => "model info acceptance",
            Self::LongScrollbackStartNotice => "long-scrollback start notice handling",
            Self::ClearAfterNoticesOrFence => "clear after notices or unclosed fence",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MatrixPosition {
    EndOfAgentParagraph,
    InlineCodeInProse,
    InsideCodeFence,
    InToolResult,
    InPersonMessage,
    LastLineBeforeNextPrompt,
}

impl MatrixPosition {
    const ALL: [Self; 6] = [
        Self::EndOfAgentParagraph,
        Self::InlineCodeInProse,
        Self::InsideCodeFence,
        Self::InToolResult,
        Self::InPersonMessage,
        Self::LastLineBeforeNextPrompt,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::EndOfAgentParagraph => "(a) end of agent paragraph",
            Self::InlineCodeInProse => "(b) inline code in prose",
            Self::InsideCodeFence => "(c) inside fenced code block",
            Self::InToolResult => "(d) in tool result",
            Self::InPersonMessage => "(e) in person message",
            Self::LastLineBeforeNextPrompt => "(f) last line before next prompt",
        }
    }
}

const MATRIX_BANNER: [&str; 4] = [
    "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
    "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku\x1b[39m \x1b[38;2;153;153;153m5.5\x1b[39m \x1b[38;2;153;153;153mwith\x1b[39m \x1b[38;2;153;153;153mmedium\x1b[39m \x1b[38;2;153;153;153meffort\x1b[39m \x1b[38;2;153;153;153m·\x1b[39m \x1b[38;2;153;153;153mClaude\x1b[39m \x1b[38;2;153;153;153mUltra\x1b[39m",
    "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/workspace/tide-pool\x1b[39m",
    "",
];
const MATRIX_FOOTER: &str = "\x1b[38;2;153;153;153m✻\x1b[39m \x1b[38;2;153;153;153mCrunched\x1b[39m \x1b[38;2;153;153;153mfor\x1b[39m \x1b[38;2;153;153;153m1s\x1b[39m \x1b[38;2;153;153;153m·\x1b[39m \x1b[38;2;153;153;153mdone\x1b[39m \x1b[38;2;153;153;153m10:34\x1b[39m \x1b[38;2;153;153;153mAM\x1b[39m";
const MATRIX_PERSON_NEXT: &str =
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mFollow up prompt\x1b[39m";
const MATRIX_PERSON_SAME: &str =
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mCheck sample\x1b[39m";

fn matrix_prompt_band_line(body: &str) -> String {
    format!("\x1b[48;2;55;55;55m  \x1b[38;2;255;255;255m{body}\x1b[39m\x1b[49m")
}

fn matrix_notice_trigger(pos: MatrixPosition, with_hidden_count: bool) -> (Vec<String>, Vec<&'static str>) {
    match pos {
        MatrixPosition::InlineCodeInProse if with_hidden_count => (
            vec![
                "  Notice line: \x1b[38;2;177;185;249mSwitch with /model.\x1b[39m".to_owned(),
                "  Count line: \x1b[38;2;177;185;249m1 more notice hidden (ctrl+o to expand)\x1b[39m".to_owned(),
            ],
            vec!["Switch with /model.", "1 more notice hidden"],
        ),
        MatrixPosition::InlineCodeInProse => (
            vec!["  Example inline notice: \x1b[38;2;177;185;249mSwitch with /model.\x1b[39m".to_owned()],
            vec!["Switch with /model."],
        ),
        MatrixPosition::InPersonMessage if with_hidden_count => (
            vec![
                matrix_prompt_band_line("Fable 5.2 is here. Switch with /model."),
                matrix_prompt_band_line("1 more notice hidden (ctrl+o to expand)"),
            ],
            vec!["Switch with /model.", "1 more notice hidden"],
        ),
        MatrixPosition::InPersonMessage => (
            vec![matrix_prompt_band_line("Fable 5.2 is here. Switch with /model.")],
            vec!["Switch with /model."],
        ),
        _ if with_hidden_count => (
            vec![
                "  Fable 5.2 is here for your longest and toughest coding tasks. Switch with \x1b[38;2;177;185;249m/model\x1b[39m."
                    .to_owned(),
                "  \x1b[38;2;153;153;153m1\x1b[39m \x1b[38;2;153;153;153mmore\x1b[39m \x1b[38;2;153;153;153mnotice\x1b[39m \x1b[38;2;153;153;153mhidden\x1b[39m \x1b[38;2;153;153;153m(ctrl+o\x1b[39m \x1b[38;2;153;153;153mto\x1b[39m \x1b[38;2;153;153;153mexpand)\x1b[39m"
                    .to_owned(),
            ],
            vec!["Switch with /model.", "1 more notice hidden"],
        ),
        _ => (
            vec![
                "  Fable 5.2 is here for your longest and toughest coding tasks. Switch with \x1b[38;2;177;185;249m/model\x1b[39m."
                    .to_owned(),
            ],
            vec!["Switch with /model."],
        ),
    }
}

fn matrix_local_cmd_trigger(pos: MatrixPosition) -> (Vec<String>, Vec<&'static str>) {
    match pos {
        MatrixPosition::InlineCodeInProse => (
            vec![
                "  Run \x1b[38;2;177;185;249m❯ /model\x1b[39m to see \x1b[38;2;177;185;249m⎿  Set model to Sonnet 5.5\x1b[39m."
                    .to_owned(),
            ],
            vec!["/model", "Set model to Sonnet 5.5"],
        ),
        MatrixPosition::InPersonMessage => (
            vec![
                matrix_prompt_band_line("❯ /model"),
                matrix_prompt_band_line("  ⎿  Set model to Sonnet 5.5"),
            ],
            vec!["/model", "Set model to Sonnet 5.5"],
        ),
        // The program indents each continuation row of an answer by two columns.
        MatrixPosition::EndOfAgentParagraph | MatrixPosition::LastLineBeforeNextPrompt => (
            vec![
                "  \x1b[38;2;177;185;249m❯ /model\x1b[39m".to_owned(),
                "  \x1b[38;2;177;185;249m  ⎿  Set model to Sonnet 5.5\x1b[39m".to_owned(),
            ],
            vec!["/model", "Set model to Sonnet 5.5"],
        ),
        // The program indents each row of tool output by five columns.
        MatrixPosition::InToolResult => (
            vec![
                "     \x1b[38;2;153;153;153m❯ /model\x1b[39m".to_owned(),
                "     \x1b[38;2;153;153;153m  ⎿  Set model to Sonnet 5.5\x1b[39m".to_owned(),
            ],
            vec!["/model", "Set model to Sonnet 5.5"],
        ),
        MatrixPosition::InsideCodeFence => (
            vec![
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m \x1b[49m"
                    .to_owned(),
                "\x1b[38;2;153;153;153m \x1b[39m \x1b[38;2;153;153;153m⎿\x1b[39m \x1b[38;2;153;153;153m\u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mSonnet\x1b[39m \x1b[38;2;177;185;249m5.5\x1b[39m"
                    .to_owned(),
            ],
            vec!["/model", "Set model to Sonnet 5.5"],
        ),
    }
}

fn matrix_clear_after_notices_or_fence_trigger(pos: MatrixPosition) -> (Vec<String>, Vec<&'static str>) {
    match pos {
        MatrixPosition::InlineCodeInProse => (
            vec![
                "  Quoted \x1b[38;2;177;185;249mClaude Code v2.1.340\x1b[39m notice \x1b[38;2;177;185;249mreview your privacy settings\x1b[39m and \x1b[38;2;177;185;249m❯ /clear\x1b[39m."
                    .to_owned(),
            ],
            vec!["Claude Code v2.1.340", "review your privacy settings", "/clear"],
        ),
        MatrixPosition::InPersonMessage => (
            vec![
                matrix_prompt_band_line(" ▐▛███▛█   Claude Code v2.1.340"),
                matrix_prompt_band_line("▝▜██████▀  Sonnet 5.5 · Claude Ultra"),
                matrix_prompt_band_line(" ▝▝   ▝▝   /workspace/tide-pool"),
                matrix_prompt_band_line("As we enter the new year, review your privacy settings in Claude."),
                matrix_prompt_band_line("❯ /clear"),
            ],
            vec!["Claude Code v2.1.340", "review your privacy settings", "/clear"],
        ),
        MatrixPosition::InsideCodeFence => (
            vec![
                "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m"
                    .to_owned(),
                "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mSonnet 5.5 · Claude Ultra\x1b[39m"
                    .to_owned(),
                "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/workspace/tide-pool\x1b[39m"
                    .to_owned(),
                "  As we enter the new year, review your privacy settings in Claude.".to_owned(),
                "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m"
                    .to_owned(),
            ],
            vec!["Claude Code v2.1.340", "review your privacy settings", "/clear"],
        ),
        _ => (
            vec![
                "  \x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m"
                    .to_owned(),
                "  \x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mSonnet 5.5 · Claude Ultra\x1b[39m"
                    .to_owned(),
                "  \x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/workspace/tide-pool\x1b[39m"
                    .to_owned(),
                "  As we enter the new year, review your privacy settings in Claude.".to_owned(),
                "  \x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m"
                    .to_owned(),
            ],
            vec!["Claude Code v2.1.340", "review your privacy settings", "/clear"],
        ),
    }
}

fn matrix_trigger_lines(rule: MatrixRule, pos: MatrixPosition) -> (Vec<String>, Vec<&'static str>) {
    match rule {
        MatrixRule::MidBodyStartNotice | MatrixRule::MultiTurnReplayDedupAtResizeSeam => {
            matrix_notice_trigger(pos, false)
        }
        MatrixRule::LongScrollbackStartNotice => matrix_notice_trigger(pos, true),
        MatrixRule::ProvedLocalCommandPair | MatrixRule::ModelInfoAcceptance => matrix_local_cmd_trigger(pos),
        MatrixRule::UnpairedDismissedOrCancelledHook => match pos {
            MatrixPosition::InlineCodeInProse => (
                vec![
                    "  Claude prints \x1b[38;2;177;185;249m  ⎿  Config dialog dismissed\x1b[39m when closed.".to_owned(),
                ],
                vec!["Config dialog dismissed"],
            ),
            MatrixPosition::InPersonMessage => (
                vec![matrix_prompt_band_line("  ⎿  Config dialog dismissed")],
                vec!["Config dialog dismissed"],
            ),
            MatrixPosition::LastLineBeforeNextPrompt => (
                vec!["  \x1b[38;2;177;185;249m  ⎿  Config dialog dismissed\x1b[39m".to_owned()],
                vec!["Config dialog dismissed"],
            ),
            _ => (
                vec![
                    "\x1b[38;2;153;153;153m \x1b[39m \x1b[38;2;153;153;153m⎿\x1b[39m \x1b[38;2;153;153;153m\u{00A0}\x1b[39mConfig dialog dismissed"
                        .to_owned(),
                ],
                vec!["Config dialog dismissed"],
            ),
        },
        MatrixRule::ClearAfterNoticesOrFence => matrix_clear_after_notices_or_fence_trigger(pos),
        MatrixRule::RewindOverlay => match pos {
            MatrixPosition::InlineCodeInProse => (
                vec![
                    "  The menu shows \x1b[38;2;177;185;249mRewind\x1b[39m and \x1b[38;2;177;185;249m↑/↓ to navigate · Enter to continue · Esc to cancel\x1b[39m."
                        .to_owned(),
                ],
                vec!["Rewind", "Enter to continue"],
            ),
            MatrixPosition::InPersonMessage => (
                vec![
                    matrix_prompt_band_line("────────────────────────────────────────────────────────"),
                    matrix_prompt_band_line("Rewind"),
                    matrix_prompt_band_line("↑/↓ to navigate · Enter to continue · Esc to cancel"),
                ],
                vec!["Rewind", "Enter to continue"],
            ),
            _ => (
                vec![
                    "  ────────────────────────────────────────────────────────".to_owned(),
                    "  \x1b[1mRewind\x1b[0m".to_owned(),
                    "  Restore the code and/or conversation to the point before…".to_owned(),
                    "  \x1b[38;2;177;185;249m❯\x1b[39m \x1b[3m\x1b[38;2;177;185;249m(current)\x1b[0m".to_owned(),
                    "  \x1b[38;2;153;153;153m↑/↓\x1b[39m \x1b[38;2;153;153;153mto\x1b[39m \x1b[38;2;153;153;153mnavigate\x1b[39m \x1b[38;2;153;153;153m·\x1b[39m \x1b[38;2;153;153;153mEnter\x1b[39m \x1b[38;2;153;153;153mto\x1b[39m \x1b[38;2;153;153;153mcontinue\x1b[39m \x1b[38;2;153;153;153m·\x1b[39m \x1b[38;2;153;153;153mEsc\x1b[39m \x1b[38;2;153;153;153mto\x1b[39m \x1b[38;2;153;153;153mcancel\x1b[39m"
                        .to_owned(),
                ],
                vec!["Rewind", "Enter to continue"],
            ),
        },
    }
}

fn collect_all_doc_text(doc: &ConversationDocument) -> String {
    let mut out = String::new();
    for block in &doc.blocks {
        match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => flatten_nodes_text(nodes, &mut out),
            BlockBody::ToolRun(calls) => {
                for call in calls {
                    out.push('\n');
                    out.push_str(&call.name);
                    out.push(' ');
                    out.push_str(&call.argument);
                    for line in &call.preview {
                        out.push('\n');
                        out.push_str(line);
                    }
                }
            }
            BlockBody::Divider(label) => {
                out.push('\n');
                out.push_str(label);
            }
            BlockBody::Question(_) | BlockBody::QuestionsWaiting(_) => {}
        }
    }
    out
}

fn build_matrix_prefix(rule: MatrixRule, pos: MatrixPosition, trigger: &[String]) -> (Vec<String>, Vec<&'static str>) {
    let mut lines: Vec<String> = MATRIX_BANNER.iter().map(|s| (*s).to_owned()).collect();
    let mut expected_prompts: Vec<&str> = Vec::new();
    let keeps_forged_col0_model = matches!(
        rule,
        MatrixRule::ProvedLocalCommandPair | MatrixRule::ModelInfoAcceptance
    );

    if matches!(rule, MatrixRule::MultiTurnReplayDedupAtResizeSeam) {
        lines.push("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mCheck alpha\x1b[39m".to_owned());
        expected_prompts.push("Check alpha");
        lines.push(String::new());
        lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Alpha done.".to_owned());
        lines.push(String::new());
        lines.push(MATRIX_FOOTER.to_owned());
        lines.push(String::new());
    }

    lines.push(MATRIX_PERSON_SAME.to_owned());
    expected_prompts.push("Check sample");
    match pos {
        MatrixPosition::EndOfAgentParagraph => {
            lines.push(String::new());
            lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m First paragraph of the answer.".to_owned());
            lines.extend(trigger.iter().cloned());
            lines.push(String::new());
            lines.push(MATRIX_FOOTER.to_owned());
        }
        MatrixPosition::InlineCodeInProse => {
            lines.push(String::new());
            lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Summary with inline code:".to_owned());
            lines.extend(trigger.iter().cloned());
            lines.push(String::new());
            lines.push(MATRIX_FOOTER.to_owned());
        }
        MatrixPosition::InsideCodeFence => {
            if keeps_forged_col0_model {
                expected_prompts.push("/model");
            } else if matches!(rule, MatrixRule::ClearAfterNoticesOrFence) {
                expected_prompts.push("/clear");
            }
            lines.push(String::new());
            lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Example snippet:".to_owned());
            lines.push("  ```text".to_owned());
            lines.extend(trigger.iter().cloned());
            lines.push("  ```".to_owned());
            lines.push(String::new());
            lines.push(MATRIX_FOOTER.to_owned());
        }
        MatrixPosition::InToolResult => {
            lines.push(String::new());
            lines.push("\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(cat sample.log)".to_owned());
            lines.push("\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mLog output:".to_owned());
            lines.extend(trigger.iter().cloned());
            lines.push(String::new());
            lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Done reading the log.".to_owned());
            lines.push(String::new());
            lines.push(MATRIX_FOOTER.to_owned());
        }
        MatrixPosition::InPersonMessage => {
            lines.extend(trigger.iter().cloned());
            lines.push(String::new());
            lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Noted.".to_owned());
            lines.push(String::new());
            lines.push(MATRIX_FOOTER.to_owned());
        }
        MatrixPosition::LastLineBeforeNextPrompt => {
            lines.push(String::new());
            lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Short answer without footer.".to_owned());
            lines.extend(trigger.iter().cloned());
        }
    }

    (lines, expected_prompts)
}

fn assert_matrix_cell(rule: MatrixRule, pos: MatrixPosition, expected_model: Option<&ModelInfo>) {
    let (trigger, needles) = matrix_trigger_lines(rule, pos);
    let (mut lines, mut expected_prompts) = build_matrix_prefix(rule, pos, &trigger);

    if matches!(rule, MatrixRule::RewindOverlay) {
        let tail_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (_, tail_doc) = build_claude(&tail_refs);
        let tail_text = collect_all_doc_text(&tail_doc);
        let cell = format!("[{} x {} (tail)]", rule.name(), pos.name());
        assert_ne!(
            tail_doc.permission_prompt.as_ref().map(|p| p.kind),
            Some(PermissionPromptKind::AgentOverlay),
            "{cell}: trailing content must not be reclassified as AgentOverlay"
        );
        for needle in &needles {
            assert!(
                tail_text.contains(needle),
                "{cell}: trigger text {needle:?} was removed at tail! tail_text={tail_text:?}"
            );
        }
    }

    lines.push(String::new());
    if matches!(rule, MatrixRule::MultiTurnReplayDedupAtResizeSeam) {
        lines.push("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mCheck alpha\x1b[39m".to_owned());
        expected_prompts.push("Check alpha");
        lines.push(String::new());
        lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Alpha done.".to_owned());
        lines.push(String::new());
        lines.push(MATRIX_FOOTER.to_owned());
        lines.push(String::new());
        lines.push(MATRIX_PERSON_SAME.to_owned());
        expected_prompts.push("Check sample");
        lines.push(String::new());
        lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m First paragraph of the answer.".to_owned());
        lines.push(String::new());
        lines.push(MATRIX_FOOTER.to_owned());
    } else {
        lines.push(MATRIX_PERSON_NEXT.to_owned());
        expected_prompts.push("Follow up prompt");
        lines.push(String::new());
        lines.push("\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Next answer.".to_owned());
    }

    let line_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (input, doc) = build_claude(&line_refs);
    let full_text = collect_all_doc_text(&doc);
    let prompts = person_prompts(&doc);
    let cell = format!("[{} x {}]", rule.name(), pos.name());

    for needle in needles {
        assert!(
            full_text.contains(needle),
            "{cell}: trigger text {needle:?} was removed! full_text={full_text:?}"
        );
    }
    assert_ne!(
        doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::AgentOverlay),
        "{cell}: must not reclassify real content as AgentOverlay"
    );
    assert!(
        dividers(&doc).is_empty(),
        "{cell}: must not emit a spurious divider: {:?}",
        dividers(&doc)
    );
    assert_eq!(
        prompts.len(),
        expected_prompts.len(),
        "{cell}: person prompt count changed (spurious seam or dedup): {prompts:?}"
    );
    for (actual, expected_prefix) in prompts.iter().zip(expected_prompts.iter()) {
        assert!(
            actual.starts_with(expected_prefix),
            "{cell}: expected prompt starting with {expected_prefix:?}, got {actual:?}"
        );
    }
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input).as_ref(),
        expected_model,
        "{cell}: model chip must stay unchanged"
    );
}

#[test]
fn negative_styled_rule_by_position_matrix_preserves_real_content() {
    let expected_model = Some(ModelInfo {
        model: "Haiku 5.5".to_owned(),
        effort: Some("medium".to_owned()),
    });
    let mut cells_checked = 0usize;
    for rule in MatrixRule::ALL {
        for pos in MatrixPosition::ALL {
            cells_checked += 1;
            assert_matrix_cell(rule, pos, expected_model.as_ref());
        }
    }
    assert_eq!(
        cells_checked,
        MatrixRule::ALL.len() * MatrixPosition::ALL.len(),
        "every (rule x position) cell must be exercised"
    );
}

fn load_raw_fixture_lines(file: &str) -> Vec<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    raw.lines().map(|l| l.replace("\\x1b", "\x1b")).collect()
}

fn find_last_clear_line_idx(lines: &[String]) -> usize {
    lines
        .iter()
        .rposition(|l| l.contains("/clear"))
        .expect("claude-after-clear.txt must contain /clear")
}

fn find_redrawn_banner_start_idx(lines: &[String]) -> usize {
    let clear_idx = find_last_clear_line_idx(lines);
    let mut idx = clear_idx;
    while idx > 0 {
        idx -= 1;
        if lines[idx].contains("Claude") && lines[idx].contains("v2.1.340") {
            // Walk back to the first of consecutive redrawn banners.
            let mut first = idx;
            while first >= 3 && lines[first - 3].contains("Claude") && lines[first - 3].contains("v2.1.340") {
                first -= 3;
            }
            return first;
        }
    }
    panic!("claude-after-clear.txt must contain redrawn banner before /clear");
}

#[test]
fn clear_after_redrawn_banner_with_unknown_privacy_notice_keeps_old_history_and_model() {
    let base = cleared_recording("claude-after-clear.txt");
    let clear_idx = find_last_clear_line_idx(&base);
    let (_, base_doc) = load_cleared_recording("claude-after-clear.txt");

    let variants: &[(&str, &[&str])] = &[
        (
            "indent2_blue_url",
            &[
                "  As we enter the new year, take a moment to review your privacy settings in Claude.",
                "  You can update them anytime. \x1b[38;2;177;185;249mhttps://claude.ai/settings/data-privacy-controls\x1b[39m",
                "",
            ],
        ),
        (
            "indent2_osc8_url",
            &[
                "  As we enter the new year, take a moment to review your privacy settings in Claude.",
                "  You can update them anytime.",
                "  \x1b]8;;https://claude.ai/settings/data-privacy-controls\x1b\\https://claude.ai/settings/data-privacy-controls\x1b]8;;\x1b\\",
                "",
            ],
        ),
        (
            "left_bar_glyph",
            &[
                "  │ As we enter the new year, take a moment to review your privacy settings in Claude.",
                "  │ You can update them anytime. https://claude.ai/settings/data-privacy-controls",
                "",
            ],
        ),
        (
            "col0_left_bar_glyph",
            &[
                "│ As we enter the new year, take a moment to review your privacy settings in Claude.",
                "│ You can update them anytime. https://claude.ai/settings/data-privacy-controls",
                "",
            ],
        ),
    ];

    for (name, notice_lines) in variants {
        let mut lines = base.clone();
        lines.splice(clear_idx..clear_idx, notice_lines.iter().map(|s| (*s).to_owned()));
        let input = marked_lines(0, &lines);
        let doc = build(AgentKind::Claude, &input, None);
        assert_eq!(doc.validate(), Ok(()), "{name}: document must validate");
        assert_eq!(
            dividers(&doc),
            vec!["Conversation cleared"],
            "{name}: expected Conversation cleared divider"
        );
        assert_eq!(
            person_prompts(&doc),
            person_prompts(&base_doc),
            "{name}: the old turns stay as they are"
        );
        assert_eq!(
            agent_texts(&doc),
            agent_texts(&base_doc),
            "{name}: the notice text is in no answer"
        );
        assert_eq!(
            extract_model_info(AgentKind::Claude, &input),
            Some(ModelInfo {
                model: "Haiku 5.5".to_owned(),
                effort: None,
            }),
            "{name}: redrawn banner model must be kept"
        );
    }
}

#[test]
fn clear_after_unclosed_fence_in_old_session_keeps_old_history_and_restarts_fence() {
    let base = cleared_recording("claude-after-clear.txt");
    let mark_idx = base.iter().position(|row| row == MARK).expect("mark");

    let variants: &[(&str, &[&str])] = &[
        (
            "unclosed_backtick_in_answer",
            &[
                "❯ Show a Rust snippet",
                "● Here is the start of the snippet:",
                "  ```rust",
                "  fn tide_level() -> u32 { 42 }",
                "",
            ],
        ),
        (
            "unclosed_backtick_in_tool_result",
            &[
                "❯ Check file",
                "● Bash(head -n 5 notes.md)",
                "  ⎿  # Notes",
                "     ```markdown",
                "     # Unclosed excerpt from tool output",
                "",
            ],
        ),
        (
            "unclosed_tilde_in_answer",
            &[
                "❯ Show a tilde snippet",
                "● Here is a tilde-fenced snippet:",
                "  ~~~toml",
                "  zone = \"intertidal\"",
                "",
            ],
        ),
    ];

    for (name, old_turn_lines) in variants {
        let mut lines = base.clone();
        lines.splice(mark_idx..mark_idx, old_turn_lines.iter().map(|s| (*s).to_owned()));
        // Also append a new turn after `/clear` to verify fence state restarts.
        let after_clear = find_last_clear_line_idx(&lines) + 1;
        lines.splice(
            after_clear..after_clear,
            [
                String::new(),
                "❯ Fresh prompt after clear".to_owned(),
                "● Fresh answer after clear.".to_owned(),
                String::new(),
            ],
        );
        let input = marked_lines(0, &lines);
        let doc = build(AgentKind::Claude, &input, None);
        assert_eq!(doc.validate(), Ok(()), "{name}: document must validate");
        assert_eq!(
            dividers(&doc),
            vec!["Conversation cleared"],
            "{name}: expected Conversation cleared divider"
        );
        let (old, new) = around_clear(&doc);
        assert!(
            person_prompts(&old).contains(&old_turn_lines[0].trim_start_matches("❯ ").to_owned()),
            "{name}: the old turn stays above the line"
        );
        assert_eq!(
            person_prompts(&new),
            vec!["Fresh prompt after clear"],
            "{name}: only the new prompt is below the line"
        );
        assert_eq!(
            agent_texts(&new),
            vec!["Fresh answer after clear."],
            "{name}: only the new answer is below the line"
        );
    }
}

#[test]
fn clear_after_unclosed_fence_and_unknown_privacy_notice_keeps_old_history_and_model() {
    let base = cleared_recording("claude-after-clear.txt");
    let mark_idx = base.iter().position(|row| row == MARK).expect("mark");
    let mut lines = base;
    lines.splice(
        mark_idx..mark_idx,
        [
            "❯ Earlier question with unclosed code".to_owned(),
            "● Here is a truncated snippet:".to_owned(),
            "  ```rust".to_owned(),
            "  fn old_session() -> bool { true }".to_owned(),
            String::new(),
        ],
    );
    let clear_idx = find_last_clear_line_idx(&lines);
    lines.splice(
        clear_idx..clear_idx,
        [
            "  │ As we enter the new year, take a moment to review your privacy settings in Claude.".to_owned(),
            "  │ You can update them anytime. https://claude.ai/settings/data-privacy-controls".to_owned(),
            String::new(),
        ],
    );
    let after_clear = find_last_clear_line_idx(&lines) + 1;
    lines.splice(
        after_clear..after_clear,
        [
            String::new(),
            "❯ New session prompt".to_owned(),
            "● New session answer.".to_owned(),
            String::new(),
        ],
    );
    let input = marked_lines(0, &lines);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(dividers(&doc), vec!["Conversation cleared"]);
    let (old, new) = around_clear(&doc);
    assert!(person_prompts(&old).contains(&"Earlier question with unclosed code".to_owned()));
    assert_eq!(person_prompts(&new), vec!["New session prompt"]);
    assert_eq!(agent_texts(&new), vec!["New session answer."]);
    assert!(
        !agent_texts(&doc).iter().any(|text| text.contains("privacy settings")),
        "the notice text is in no answer"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        })
    );
}

#[test]
fn compact_after_redrawn_banner_with_unknown_notice_and_unclosed_fence_emits_divider() {
    let base = load_raw_fixture_lines("claude-after-compact.txt");
    let compacted_idx = base
        .iter()
        .rposition(|l| l.contains("Conversation") && l.contains("compacted"))
        .expect("claude-after-compact.txt must contain Conversation compacted");
    let banner_idx = (0..compacted_idx)
        .rev()
        .find(|&i| base[i].contains("Claude") && base[i].contains("v2.1.340"))
        .expect("claude-after-compact.txt must contain redrawn banner before compacted divider");
    let mut lines = base;
    lines.splice(
        compacted_idx..compacted_idx,
        [
            "  As we enter the new year, take a moment to review your privacy settings in Claude.".to_owned(),
            "  You can update them anytime. https://claude.ai/settings/data-privacy-controls".to_owned(),
            String::new(),
        ],
    );
    lines.splice(
        banner_idx..banner_idx,
        [
            "❯ Earlier turn with open fence".to_owned(),
            "● Truncated code:".to_owned(),
            "  ```rust".to_owned(),
            "  let tide = 1;".to_owned(),
            String::new(),
        ],
    );
    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(dividers(&doc), vec!["Conversation compacted"]);
    let answers = agent_texts(&doc);
    assert!(
        !answers.iter().any(|a| a.contains("review your privacy settings")),
        "start-screen privacy notice before compacted divider must be stripped"
    );
}

#[test]
fn negative_fenced_banner_notices_and_clear_quoted_in_answer_are_kept() {
    // Both an indented unstyled fenced banner and a column-0/1 styled fenced
    // banner followed by a closing fence must stay content with zero dividers.
    let (_, doc) = build_claude(&[
        "❯ Earlier question",
        "● Earlier answer stays visible.",
        "✻ Worked for 1s · done 1:10 AM",
        "❯ Show fenced examples of the banner and /clear",
        "● Unstyled fenced example:",
        "  ```",
        "   ▐▛███▛█   Claude Code v2.1.340",
        "  ▝▜██████▀  Haiku 5.5 · Claude Ultra",
        "   ▝▝   ▝▝   ~/tide-pool",
        "",
        "  ❯ /clear",
        "  ```",
        "",
        "  Styled column-0 fenced example:",
        "  ```",
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m~/tide-pool\x1b[39m",
        "",
        "  As we enter the new year, take a moment to review your privacy settings in Claude.",
        "",
        "  \x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m",
        "  ```",
        "  End of fenced examples.",
    ]);
    assert!(
        dividers(&doc).is_empty(),
        "fenced banner + /clear inside an answer must not emit a divider"
    );
    assert_eq!(
        person_prompts(&doc),
        vec!["Earlier question", "Show fenced examples of the banner and /clear"]
    );
    let answers = agent_texts(&doc);
    assert_eq!(answers.len(), 2);
    assert_eq!(answers[0], "Earlier answer stays visible.");
    assert!(answers[1].contains("Claude Code v2.1.340"));
    assert!(answers[1].contains("❯ /clear"));
    assert!(answers[1].contains("End of fenced examples."));

    // Even if a closed fence holds both a column-0/1 styled 3-row banner and a
    // column-0 styled `❯ /clear`, the closing fence proves it is quoted: old
    // turns stay and zero `Conversation cleared` dividers are emitted.
    let (_, col0_doc) = build_claude(&[
        "❯ Earlier question",
        "● Earlier answer stays visible.",
        "❯ Show raw column-0 fenced quote",
        "● Raw example:",
        "  ```",
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m~/tide-pool\x1b[39m",
        "",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m",
        "  ```",
    ]);
    assert!(dividers(&col0_doc).is_empty());
    assert!(person_prompts(&col0_doc).iter().any(|p| p == "Earlier question"));
    assert!(
        agent_texts(&col0_doc)
            .iter()
            .any(|a| a.contains("Claude Code v2.1.340"))
    );
}

#[test]
fn negative_clear_after_real_turn_or_oversized_notice_block_keeps_old_turns() {
    // 1. Real redrawn banner followed by a real conversation turn and only then `/clear`.
    let (turn_input, turn_doc) = build_claude(&[
        "❯ Old question",
        "● Old answer",
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m~/tide-pool\x1b[39m",
        "",
        "❯ Real turn after banner",
        "● Real answer after banner",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m",
    ]);
    assert!(dividers(&turn_doc).is_empty());
    assert_eq!(
        person_prompts(&turn_doc),
        vec!["Old question", "Real turn after banner", "/clear"]
    );
    assert_eq!(extract_model_info(AgentKind::Claude, &turn_input), None);

    // 2. Real redrawn banner followed by more generic notice-like lines than the bound (9 > 8).
    let (oversized_input, oversized_doc) = build_claude(&[
        "❯ Old question",
        "● Old answer",
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m~/tide-pool\x1b[39m",
        "",
        "  Notice line 1",
        "  Notice line 2",
        "  Notice line 3",
        "  Notice line 4",
        "  Notice line 5",
        "  Notice line 6",
        "  Notice line 7",
        "  Notice line 8",
        "  Notice line 9",
        "",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/clear\x1b[39m",
    ]);
    assert!(
        dividers(&oversized_doc).is_empty(),
        "oversized generic notice block (> 8 lines) must not clear history"
    );
    assert_eq!(person_prompts(&oversized_doc), vec!["Old question", "/clear"]);
    assert_eq!(
        extract_model_info(AgentKind::Claude, &oversized_input),
        None,
        "oversized generic notice block must not keep redrawn banner model across /clear"
    );
}

#[test]
fn real_claude_partial_banner_repaint_and_resize_orphan_echo_seam_deduplicate_cleanly() {
    // Case 1: `/model` confirm repainted from scrollback starting at banner row 2
    // (` ▝▝   ▝▝   /home/demo/tide-pool`) after footer-less `● T2_BRAVO`.
    let (partial_input, partial_doc) = load_claude_fixture("claude-partial-banner-repaint.txt");
    assert_eq!(
        person_prompts(&partial_doc),
        vec![
            "Reply with only: T1_ALPHA",
            "Reply with only: T2_BRAVO",
            "Reply with only: T3_CHARLIE",
            "Reply with only: T4_DELTA",
            "Reply with only: T5_ECHO",
            "Reply with only: T6_FOXTROT",
            "Reply with only: T7_GOLF",
        ],
        "partial-banner repaint seam must not double T1_ALPHA/T2_BRAVO or leak /model"
    );
    let partial_text = collect_all_doc_text(&partial_doc);
    for leaked in [
        "▝▝",
        "/home/demo/tide-pool",
        "Fable 5.2 is here",
        "Auto mode lets Claude",
    ] {
        assert!(
            !partial_text.contains(leaked),
            "partial banner or notice chrome {leaked:?} leaked into Turn 2: {partial_text:?}"
        );
    }
    assert_eq!(
        extract_model_info(AgentKind::Claude, &partial_input),
        Some(ModelInfo {
            model: "Sonnet 5.5".to_owned(),
            effort: None,
        })
    );

    // Case 7: resize cut off the `⎿` result row of `❯ /model` at a 6-turn
    // repainted seam (plus the earlier Case 1 partial-banner seam).
    let (resize_input, resize_doc) = load_claude_fixture("claude-resize-orphan-echo-seam.txt");
    let resize_prompts = person_prompts(&resize_doc);
    assert_eq!(
        resize_prompts.len(),
        16,
        "all 16 sent prompts must appear once with zero orphan /model or doubled tail turns: {resize_prompts:?}"
    );
    assert!(
        !resize_prompts.iter().any(|p| p.trim() == "/model"),
        "cut-off /model echo at proved multi-turn resize seam must not leak: {resize_prompts:?}"
    );
    assert_eq!(
        extract_model_info(AgentKind::Claude, &resize_input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        })
    );
}

#[test]
fn partial_banner_starting_at_row_1_strips_and_unpaired_partial_banner_stays_content() {
    // Repaint starting at banner row 1 (`▝▜██████▀  ...`) + row 2 + notices.
    let (_, doc) = build_claude(&[
        "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/home/demo/tide-pool\x1b[39m",
        "",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mTurn one\x1b[39m",
        "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m One.",
        "\x1b[38;2;153;153;153m✻ Baked for 1s · done 12:50 PM\x1b[39m",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mTurn two\x1b[39m",
        "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Two.",
        "",
        "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mHaiku 5.5 · Claude Ultra\x1b[39m",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/home/demo/tide-pool\x1b[39m",
        "",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mTurn one\x1b[39m",
        "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m One.",
        "\x1b[38;2;153;153;153m✻ Baked for 1s · done 12:50 PM\x1b[39m",
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mTurn two\x1b[39m",
        "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Two.",
        "\x1b[38;2;153;153;153m✻ Brewed for 1s · done 12:50 PM\x1b[39m",
    ]);
    assert_eq!(person_prompts(&doc), vec!["Turn one", "Turn two"]);
    let text = collect_all_doc_text(&doc);
    assert!(!text.contains("▝▜") && !text.contains("▝▝"));

    // Negative: row 2 NOT followed by a proved person prompt (followed by prose)
    // must NOT be stripped.
    let (_, neg_doc) = build_claude(&[
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mShow glyph\x1b[39m",
        "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Logo line:",
        "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/home/demo/tide-pool\x1b[39m",
        "  More prose after the quoted logo line.",
        "\x1b[38;2;153;153;153m✻ Worked for 1s · done 12:50 PM\x1b[39m",
    ]);
    let neg_text = collect_all_doc_text(&neg_doc);
    assert!(
        neg_text.contains("/home/demo/tide-pool"),
        "partial banner row followed by prose must not be stripped: {neg_text:?}"
    );
}

const TRUNCATED_UNBALANCED_CASES: &[(&str, &[&str])] = &[
    (
        "unclosed_fence_in_prose_with_footer",
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mShow snippet\x1b[39m",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Incomplete code:",
            "  ```rust",
            "  fn truncated() {",
            "",
            "\x1b[38;2;153;153;153m✻ Worked for 2s · done 10:00 AM\x1b[39m",
        ],
    ),
    (
        "unclosed_fence_in_prose_without_footer",
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mShow snippet\x1b[39m",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Incomplete code:",
            "  ```rust",
            "  fn truncated_no_footer() {",
        ],
    ),
    (
        "opening_fence_in_truncated_bash_output",
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mCheck README\x1b[39m",
            "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(cat README.md)",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m# Tide pools",
            "     ```bash",
            "     cargo build",
            "     … +20 lines (ctrl+o to expand)",
            "",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m The README describes the build.",
            "",
            "\x1b[38;2;153;153;153m✻ Worked for 3s · done 10:00 AM\x1b[39m",
        ],
    ),
    (
        "odd_number_of_fences_across_turns",
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mFirst snippet\x1b[39m",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m One unclosed fence:",
            "  ```rust",
            "  let x = 1;",
            "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mSecond snippet\x1b[39m",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Balanced fence:",
            "  ```rust",
            "  let y = 2;",
            "  ```",
            "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:01 AM\x1b[39m",
        ],
    ),
    (
        "fence_inside_person_message",
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mLook at this:\x1b[39m",
            "\x1b[48;2;55;55;55m  \x1b[38;2;255;255;255m```rust\x1b[39m",
            "\x1b[48;2;55;55;55m  \x1b[38;2;255;255;255mfn pasted() {}\x1b[39m",
            "",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m That looks fine.",
            "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
        ],
    ),
    (
        "ellipsis_truncation_marker_in_read_output",
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mRead file\x1b[39m",
            "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mRead\x1b[0m(docs/guide.md)",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m~~~markdown",
            "     # Guide",
            "     … +42 lines (ctrl+o to expand)",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Guide loaded.",
            "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
        ],
    ),
    (
        "tool_result_ending_before_next_turn_without_prose",
        &[
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mRun command\x1b[39m",
            "\x1b[38;2;78;186;101m●\x1b[39m \x1b[1mBash\x1b[0m(head -n 3 README.md)",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m```bash",
            "     echo hi",
            "     … +10 lines (ctrl+o to expand)",
            "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[39m",
        ],
    ),
];

#[test]
fn truncated_and_unbalanced_regions_do_not_bleed_into_next_turn() {
    for &(name, body) in TRUNCATED_UNBALANCED_CASES {
        let mut lines: Vec<&str> = vec![
            "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[39m",
            "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mOpus 5.5 · Claude Ultra\x1b[39m",
            "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m~/tide-pool\x1b[39m",
            "",
        ];
        lines.extend_from_slice(body);
        lines.extend_from_slice(&[
            "",
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m/model\x1b[39m",
            "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m",
            "",
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mNext normal turn\x1b[39m",
            "\x1b[38;2;255;255;255m\x1b[49m●\x1b[39m Next normal answer.",
            "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:02 AM\x1b[39m",
        ]);
        let (input, doc) = build_claude(&lines);
        let prompts = person_prompts(&doc);
        assert!(
            !prompts.iter().any(|p| p.trim() == "/model"),
            "[{name}] /model echo leaked as a fake person turn: {prompts:?}"
        );
        assert_eq!(
            prompts.last().map(String::as_str),
            Some("Next normal turn"),
            "[{name}] next turn did not classify normally: {prompts:?}"
        );
        let all_text = collect_all_doc_text(&doc);
        assert!(
            !all_text.contains("Set model to Haiku 5.5"),
            "[{name}] /model result leaked into document: {all_text:?}"
        );
        assert!(
            all_text.contains("Next normal answer."),
            "[{name}] next answer missing: {all_text:?}"
        );
        assert_eq!(
            extract_model_info(AgentKind::Claude, &input),
            Some(ModelInfo {
                model: "Haiku 5.5".to_owned(),
                effort: None,
            }),
            "[{name}] model chip failed to update to Haiku 5.5"
        );
    }
}

/// Wrap an ANSI-styled line into physical rows of `width` display columns
/// (preserving active SGR prefix across row breaks), matching terminal reflow.
fn wrap_ansi_line_at_width(raw: &str, width: usize) -> Vec<String> {
    assert!(width > 0);
    let mut rows = Vec::new();
    let mut cur = String::new();
    let mut col = 0usize;
    let mut active_sgr = String::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let start = i;
            i += 2;
            while i < bytes.len() && !(0x40..=0x7E).contains(&bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            let seq = &raw[start..i];
            cur.push_str(seq);
            if seq == "\x1b[0m" || seq == "\x1b[m" {
                active_sgr.clear();
            } else if seq == "\x1b[39m" {
                // Keep non-fg SGR simple: clear active SGR when fg resets on default bg.
                if !active_sgr.contains("48;") {
                    active_sgr.clear();
                }
            } else {
                active_sgr.push_str(seq);
            }
            continue;
        }
        let ch = raw[i..].chars().next().expect("valid utf-8");
        i += ch.len_utf8();
        if col == width {
            rows.push(cur);
            cur = String::new();
            cur.clone_from(&active_sgr);
            col = 0;
        }
        cur.push(ch);
        col += 1;
    }
    if !cur.is_empty() || rows.is_empty() {
        rows.push(cur);
    }
    rows
}

fn padded_prompt_echo_rows(cmd: &str, panel_width: usize) -> Vec<String> {
    // Claude Code pads the prompt band to 120 cols and wraps to panel_width.
    let prefix = format!("❯ {cmd}");
    let total = 120usize.max(panel_width);
    let pad = total.saturating_sub(prefix.chars().count());
    let full = format!(
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯\x1b[39m \x1b[38;2;255;255;255m{cmd}\x1b[39m{}\x1b[0m",
        " ".repeat(pad)
    );
    wrap_ansi_line_at_width(&full, panel_width)
}

const WRAP_MATRIX_WIDTHS: &[usize] = &[40, 61, 62, 80, 100, 120, 200];
const WRAP_BANNER_0: &str = "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;153;153;153mv2.1.340\x1b[0m";
const WRAP_BANNER_1: &str = "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;153;153;153mOpus 5.5 with medium effort · Claude Ultra\x1b[0m";
const WRAP_BANNER_2: &str = "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;153;153;153m/home/demo/tide-pool\x1b[0m";
const WRAP_TURN_1: &[&str] = &[
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mFirst real prompt\x1b[39m",
    "\x1b[38;2;255;255;255m●\x1b[39m First answer.",
    "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:00 AM\x1b[0m",
];
const WRAP_TURN_2: &[&str] = &[
    "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mSecond real prompt\x1b[39m",
    "\x1b[38;2;255;255;255m●\x1b[39m Second answer.",
    "\x1b[38;2;153;153;153m✻ Worked for 1s · done 10:01 AM\x1b[0m",
];

struct LocalCommandWrapCase<'a> {
    name: &'a str,
    cmd: &'a str,
    styled_result: &'a str,
    plain_result_len: usize,
    expected_chip: Option<(&'a str, Option<&'a str>)>,
}

const LOCAL_COMMAND_WRAP_CASES: &[LocalCommandWrapCase<'static>] = &[
    LocalCommandWrapCase {
        name: "model_saved_default",
        cmd: "/model",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mSonnet 5.5\x1b[39m and saved as your default for new sessions",
        plain_result_len: 71,
        expected_chip: Some(("Sonnet 5.5", None)),
    },
    LocalCommandWrapCase {
        name: "model_session_only",
        cmd: "/model",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet model to \x1b[38;2;177;185;249mHaiku 5.5\x1b[39m for this session only",
        plain_result_len: 49,
        expected_chip: Some(("Haiku 5.5", None)),
    },
    LocalCommandWrapCase {
        name: "model_kept",
        cmd: "/model",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mKept model as \x1b[38;2;177;185;249mSonnet 5.5\x1b[39m",
        plain_result_len: 29,
        expected_chip: Some(("Sonnet 5.5", None)),
    },
    LocalCommandWrapCase {
        name: "effort_low",
        cmd: "/effort low",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet effort level to low (saved as your default for new sessions): Quick, straightforward implementation with minimal overhead",
        plain_result_len: 130,
        expected_chip: Some(("Opus 5.5", Some("low"))),
    },
    LocalCommandWrapCase {
        name: "effort_medium",
        cmd: "/effort medium",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet effort level to medium (saved as your default for new sessions): Balanced approach with standard implementation and testing",
        plain_result_len: 132,
        expected_chip: Some(("Opus 5.5", Some("medium"))),
    },
    LocalCommandWrapCase {
        name: "effort_high",
        cmd: "/effort high",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSet effort level to high (saved as your default for new sessions): Comprehensive implementation with extensive testing and documentation",
        plain_result_len: 141,
        expected_chip: Some(("Opus 5.5", Some("high"))),
    },
    LocalCommandWrapCase {
        name: "effort_cancelled",
        cmd: "/effort",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mCancelled",
        plain_result_len: 14,
        expected_chip: Some(("Opus 5.5", None)),
    },
    LocalCommandWrapCase {
        name: "config_dismissed",
        cmd: "/config",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mConfig dialog dismissed",
        plain_result_len: 28,
        expected_chip: Some(("Opus 5.5", Some("medium"))),
    },
    LocalCommandWrapCase {
        name: "status_dismissed",
        cmd: "/status",
        styled_result: "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39mSettings dialog dismissed",
        plain_result_len: 30,
        expected_chip: Some(("Opus 5.5", Some("medium"))),
    },
];

#[test]
fn wrapped_local_commands_at_every_width_and_break_position() {
    for case in LOCAL_COMMAND_WRAP_CASES {
        let mut break_widths: Vec<usize> = WRAP_MATRIX_WIDTHS.to_vec();
        for break_col in 10..case.plain_result_len {
            if !break_widths.contains(&break_col) {
                break_widths.push(break_col);
            }
        }
        for &width in &break_widths {
            if case.plain_result_len.div_ceil(width) > 7 {
                continue;
            }
            let mut lines: Vec<String> = vec![
                WRAP_BANNER_0.to_owned(),
                WRAP_BANNER_1.to_owned(),
                WRAP_BANNER_2.to_owned(),
                String::new(),
            ];
            lines.extend(WRAP_TURN_1.iter().map(|s| (*s).to_owned()));
            lines.push(String::new());
            lines.extend(padded_prompt_echo_rows(case.cmd, width));
            lines.extend(wrap_ansi_line_at_width(case.styled_result, width));
            lines.push(String::new());
            lines.extend(WRAP_TURN_2.iter().map(|s| (*s).to_owned()));

            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            let (input, doc) = build_claude(&refs);
            let prompts = person_prompts(&doc);
            assert_eq!(
                prompts,
                vec!["First real prompt", "Second real prompt"],
                "[{} @ width={width}] wrapped local command leaked into person turns: {prompts:?}",
                case.name
            );
            let all_text = collect_all_doc_text(&doc);
            assert!(
                !all_text.contains("sessions")
                    && !all_text.contains("Set model to")
                    && !all_text.contains("Kept model as")
                    && !all_text.contains("Set effort level")
                    && !all_text.contains("dialog dismissed")
                    && !all_text.contains("Cancelled"),
                "[{} @ width={width}] wrapped result tail leaked into document: {all_text:?}",
                case.name
            );
            let expected_model = case.expected_chip.map(|(m, e)| ModelInfo {
                model: m.to_owned(),
                effort: e.map(str::to_owned),
            });
            assert_eq!(
                extract_model_info(AgentKind::Claude, &input),
                expected_model,
                "[{} @ width={width}] model chip disagreed with hidden wrapped pair",
                case.name
            );
        }
    }
}

#[test]
fn wrapped_banner_repaints_notices_and_negative_guard_at_every_width() {
    const HOOK: &str = "\x1b[38;2;153;153;153m  ⎿ \u{00A0}\x1b[39m";
    let update_notice = "  Fable 5.2 is here for your longest and toughest coding tasks. It draws down usage faster than Opus 5.5. Switch with \x1b[38;2;177;185;249m/model\x1b[39m.";
    let hidden_notice = "  \x1b[38;2;153;153;153m1 more notice hidden (ctrl+o to expand)\x1b[0m";
    let auto_notice = "\x1b[38;2;153;153;153m∷\x1b[39m \x1b[3m\x1b[38;2;153;153;153mAuto mode lets Claude handle permission prompts automatically — Claude checks each tool call for risky actions\x1b[0m";

    for &width in WRAP_MATRIX_WIDTHS {
        let mut lines: Vec<String> = vec![
            WRAP_BANNER_0.to_owned(),
            WRAP_BANNER_1.to_owned(),
            WRAP_BANNER_2.to_owned(),
            String::new(),
        ];
        lines.extend(WRAP_TURN_1.iter().map(|s| (*s).to_owned()));
        lines.push(String::new());
        lines.extend(wrap_ansi_line_at_width(WRAP_BANNER_0, width));
        lines.extend(wrap_ansi_line_at_width(WRAP_BANNER_1, width));
        lines.extend(wrap_ansi_line_at_width(WRAP_BANNER_2, width));
        lines.push(String::new());
        lines.extend(wrap_ansi_line_at_width(update_notice, width));
        lines.extend(wrap_ansi_line_at_width(hidden_notice, width));
        lines.push(String::new());
        lines.extend(wrap_ansi_line_at_width(auto_notice, width));
        lines.push(String::new());
        lines.extend(WRAP_TURN_2.iter().map(|s| (*s).to_owned()));

        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (_, doc) = build_claude(&refs);
        assert_eq!(
            person_prompts(&doc),
            vec!["First real prompt", "Second real prompt"],
            "[banner_repaint @ width={width}] person prompts mismatch"
        );
        let all_text = collect_all_doc_text(&doc);
        assert!(
            !all_text.contains("Claude Ultra")
                && !all_text.contains("Fable 5.2")
                && !all_text.contains("more notice hidden")
                && !all_text.contains("Auto mode lets Claude")
                && !all_text.contains("risky actions"),
            "[banner_repaint @ width={width}] wrapped banner or notice chrome leaked: {all_text:?}"
        );
    }

    let mut neg_lines: Vec<String> = vec![
        WRAP_BANNER_0.to_owned(),
        WRAP_BANNER_1.to_owned(),
        WRAP_BANNER_2.to_owned(),
        String::new(),
    ];
    neg_lines.extend(WRAP_TURN_1.iter().map(|s| (*s).to_owned()));
    neg_lines.push(String::new());
    neg_lines.extend(padded_prompt_echo_rows("/model", 61));
    neg_lines.push(format!("{HOOK}Set model to \x1b[38;2;177;185;249mSonnet 5.5\x1b[39m"));
    neg_lines.push("Unrelated text that must never be swallowed.".to_owned());
    neg_lines.extend(WRAP_TURN_2.iter().map(|s| (*s).to_owned()));
    let neg_refs: Vec<&str> = neg_lines.iter().map(String::as_str).collect();
    let (_, neg_doc) = build_claude(&neg_refs);
    assert_eq!(
        person_prompts(&neg_doc),
        vec!["First real prompt", "Second real prompt"],
        "real person prompts must stay intact and /model must not leak"
    );
    let neg_text = collect_all_doc_text(&neg_doc);
    assert!(
        neg_text.contains("Unrelated text that must never be swallowed."),
        "unproved col-0 text after a complete result row must never be swallowed: {neg_text:?}"
    );
}

#[test]
fn differential_real_narrow_and_wide_resize_recordings_never_worse_than_main() {
    // Pinned origin/main person turn counts measured directly on origin/main
    // against these exact sanitized real Claude Code 2.1.340 recordings.
    const CASES: &[(&str, usize, bool)] = &[
        ("claude-resize-r6-conv-62.txt", 8, true),
        ("claude-resize-r6-conv-120.txt", 13, false),
        ("claude-resize-r18-conv-62.txt", 34, true),
        ("claude-resize-r18-conv-120.txt", 34, false),
        ("claude-resize-r18-term-62.txt", 38, true),
        ("claude-resize-r18-term-120.txt", 38, false),
        ("claude-resize-r18-term-62-orphan-wrap.txt", 38, true),
    ];

    // Real prompts sent during the 6-turn and 18-turn resize test sessions.
    let is_real_session_prompt = |text: &str| -> bool {
        let t = text.trim();
        t.starts_with("Reply with only: M0")
            || t.starts_with("Reply with only: M1")
            || t == "Reply with only: SAME_MSG_TWICE"
            || t == "Reply with only: AFTER_INLINE_MODEL"
            || t == "Reply with only: AFTER_INLINE_EFFORT"
            || t == "Reply with only: AFTER_FENCE_BASH"
            || t.starts_with("Run this exact Bash command: printf")
            || t.starts_with("Write exactly one short sentence whose last token is the in")
            || t.starts_with("Run Bash: printf '/model\\n/effort\\n'")
            // Narrow-reflow prompt fragment recorded verbatim in the 18-turn session:
            || t.contains("LATER_PROSE_STA")
    };

    for &(fixture, main_person_count, is_narrow) in CASES {
        let (input, doc) = load_claude_fixture(fixture);
        let prompts = person_prompts(&doc);
        assert!(
            prompts.len() <= main_person_count,
            "[{fixture}] person turn count {} exceeded origin/main baseline {main_person_count}: {prompts:?}",
            prompts.len()
        );
        for prompt in &prompts {
            assert!(
                !prompt.contains("\nw sessions")
                    && !prompt.contains("\nsessions")
                    && !prompt.contains("\nnew sessions")
                    && prompt.trim() != "/model"
                    && prompt.trim() != "/effort",
                "[{fixture}] leaked wrapped local command bubble or suffix: {prompt:?}"
            );
            if is_narrow {
                assert!(
                    is_real_session_prompt(prompt),
                    "[{fixture}] narrow recording emitted non-prompt person turn: {prompt:?}"
                );
            } else {
                // On 120-col resize reflow, Claude merged `❯ /model   ⎿ Kept model as Sonnet 5.5`
                // onto a single line (also emitted by origin/main). No other non-prompt turn may appear.
                let is_main_merged_reflow_row =
                    prompt.starts_with("/model") && prompt.contains("Kept model as Sonnet 5.5");
                assert!(
                    is_real_session_prompt(prompt) || is_main_merged_reflow_row,
                    "[{fixture}] wide recording emitted unexpected non-prompt person turn: {prompt:?}"
                );
            }
        }
        assert_eq!(
            extract_model_info(AgentKind::Claude, &input),
            Some(ModelInfo {
                model: "Haiku 5.5".to_owned(),
                effort: None,
            }),
            "[{fixture}] model chip must remain Haiku 5.5"
        );
    }
}
