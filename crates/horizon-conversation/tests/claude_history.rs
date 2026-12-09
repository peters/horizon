//! Claude Code history integrity tests over real recordings and negative cases.
//!
//! Verifies:
//! - Start-screen and redrawn-banner chrome never leaks into conversation blocks.
//! - Multi-turn and single-turn Ink viewport redraw replays deduplicate without
//!   dropping any real turn or genuine repeated user prompt.
//! - `/clear` and `/compact` emit quiet `BlockBody::Divider` blocks and handle
//!   redrawn banner model evidence truthfully.
//! - Every drop rule has a negative test proving equal-looking real content is
//!   kept intact.

use std::fs;
use std::path::PathBuf;

use horizon_conversation::document::build;
use horizon_conversation::reader::{ReaderLimits, TerminalLine, TerminalLines};
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, ModelInfo, Node, PermissionPromptKind, extract_model_info,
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
                BlockBody::Question(_) | BlockBody::Divider(_) => {}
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
    let (clear_input, clear_doc) = load_claude_fixture("claude-after-clear.txt");
    assert!(clear_doc.has_conversation_form);
    assert_eq!(dividers(&clear_doc), vec!["Conversation cleared"]);
    assert_eq!(clear_doc.blocks.len(), 1, "old turns before /clear must be removed");
    assert_eq!(
        extract_model_info(AgentKind::Claude, &clear_input),
        Some(ModelInfo {
            model: "Haiku 5.5".to_owned(),
            effort: None,
        })
    );

    let (resumed_input, resumed_doc) = load_claude_fixture("claude-resumed.txt");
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
        let (fixture, _) = load_claude_fixture(file);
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
    let (_, baseline_clear_doc) = load_claude_fixture("claude-after-clear.txt");
    assert_eq!(dividers(&clear_doc), vec!["Conversation cleared"]);
    assert_eq!(person_prompts(&clear_doc), person_prompts(&baseline_clear_doc));
    assert_eq!(agent_texts(&clear_doc), agent_texts(&baseline_clear_doc));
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
fn clear_after_redrawn_banner_with_unknown_privacy_notice_removes_old_history_and_keeps_model() {
    let base = load_raw_fixture_lines("claude-after-clear.txt");
    let clear_idx = find_last_clear_line_idx(&base);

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
        let input = TerminalLines::from_raw_lines(0, &lines);
        let doc = build(AgentKind::Claude, &input, None);
        assert_eq!(doc.validate(), Ok(()), "{name}: document must validate");
        assert_eq!(
            dividers(&doc),
            vec!["Conversation cleared"],
            "{name}: expected Conversation cleared divider"
        );
        assert_eq!(
            doc.blocks.len(),
            1,
            "{name}: old turns and notice chrome must be removed, got blocks: {:?}",
            doc.blocks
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
fn clear_after_unclosed_fence_in_old_session_removes_old_history_and_restarts_fence() {
    let base = load_raw_fixture_lines("claude-after-clear.txt");
    let banner_idx = find_redrawn_banner_start_idx(&base);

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
        lines.splice(banner_idx..banner_idx, old_turn_lines.iter().map(|s| (*s).to_owned()));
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
        let input = TerminalLines::from_raw_lines(0, &lines);
        let doc = build(AgentKind::Claude, &input, None);
        assert_eq!(doc.validate(), Ok(()), "{name}: document must validate");
        assert_eq!(
            dividers(&doc),
            vec!["Conversation cleared"],
            "{name}: expected Conversation cleared divider"
        );
        assert_eq!(
            person_prompts(&doc),
            vec!["Fresh prompt after clear"],
            "{name}: only post-clear prompt should remain"
        );
        assert_eq!(
            agent_texts(&doc),
            vec!["Fresh answer after clear."],
            "{name}: only post-clear answer should remain"
        );
    }
}

#[test]
fn clear_after_unclosed_fence_and_unknown_privacy_notice_removes_old_history_and_keeps_model() {
    let base = load_raw_fixture_lines("claude-after-clear.txt");
    let banner_idx = find_redrawn_banner_start_idx(&base);
    let mut lines = base;
    lines.splice(
        banner_idx..banner_idx,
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
    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(dividers(&doc), vec!["Conversation cleared"]);
    assert_eq!(person_prompts(&doc), vec!["New session prompt"]);
    assert_eq!(agent_texts(&doc), vec!["New session answer."]);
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
