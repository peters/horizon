//! Regression and property tests for position-based, positive-structure
//! working-state detection across all supported conversation readers.

use std::fs;
use std::path::PathBuf;

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node, StatusLine};
use proptest::prelude::*;

fn load_working_fixture(file: &str) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("working_state")
        .join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let decoded = raw.replace("\\x1b", "\x1b");
    TerminalLines::from_raw_lines(0, decoded.lines())
}

fn load_terminal_fixture(file: &str) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let decoded = raw.replace("\\x1b", "\x1b");
    TerminalLines::from_raw_lines(0, decoded.lines())
}

fn build_from_lines(kind: AgentKind, lines: &[&str]) -> ConversationDocument {
    let input = TerminalLines::from_raw_lines(0, lines.iter().copied());
    build(kind, &input, None)
}

fn collect_all_text(doc: &ConversationDocument) -> String {
    let mut out = String::new();
    for block in &doc.blocks {
        match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => collect_nodes(nodes, &mut out),
            BlockBody::ToolRun(calls) => {
                for call in calls {
                    out.push_str(&call.name);
                    out.push(' ');
                    out.push_str(&call.argument);
                    out.push('\n');
                    for line in &call.preview {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
            }
            BlockBody::Divider(text) => {
                out.push_str(text);
                out.push('\n');
            }
            BlockBody::QuestionsWaiting(count) => {
                out.push_str(&horizon_conversation::questions_waiting_label(*count));
                out.push('\n');
            }
            BlockBody::Question(q) => {
                out.push_str(&q.title);
                out.push('\n');
            }
        }
    }
    out
}

fn collect_nodes(nodes: &[Node], out: &mut String) {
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
            Node::Quote(children) => collect_nodes(children, out),
            Node::List { items, .. } => {
                for item in items {
                    collect_nodes(&item.nodes, out);
                }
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
            Node::Embed(embed) => {
                out.push_str(embed.asset.as_str());
                out.push('\n');
            }
        }
    }
}

fn is_active_work(doc: &ConversationDocument) -> bool {
    doc.status.as_ref().is_some_and(StatusLine::is_active_work)
}

#[test]
fn sanitized_real_false_working_fixtures_stay_idle_and_preserve_answer_text() {
    for (kind, file, expected_snippets) in [
        (
            AgentKind::Codex,
            "codex-false-working-120col.txt",
            &["✽ esc to interrupt", "✻ Working (12s) esc to interrupt"][..],
        ),
        (
            AgentKind::Codex,
            "codex-false-working-62col.txt",
            &["✽ esc to interrupt", "✻ Working (12s) esc to interrupt"][..],
        ),
        (
            AgentKind::Claude,
            "claude-false-working-120col.txt",
            &["esc to interrupt", "Thinking... esc to interrupt"][..],
        ),
        (
            AgentKind::Claude,
            "claude-false-working-62col.txt",
            &["✽ esc to interrupt", "✻ Thinking... esc to interrupt"][..],
        ),
    ] {
        let input = load_working_fixture(file);
        let doc = build(kind, &input, None);
        assert!(doc.has_conversation_form, "{file} must have conversation form");
        assert!(
            !is_active_work(&doc),
            "{file} ({kind:?}) must stay idle, got status {:?}",
            doc.status
        );
        let text = collect_all_text(&doc);
        for snippet in expected_snippets {
            assert!(
                text.contains(snippet),
                "{file} ({kind:?}) must preserve answer snippet `{snippet}` in transcript, got:\n{text}"
            );
        }
    }
}

fn assert_codex_and_claude_idle_for_line(line: &str) {
    // Codex: prose, quote, tool result, indented code block, fenced code block above Worked for + idle footer.
    let codex_screen = vec![
        "› Show status examples.".to_owned(),
        String::new(),
        format!("• {line}"),
        String::new(),
        format!("  │ {line}"),
        String::new(),
        "• Ran echo status".to_owned(),
        format!("  └ {line}"),
        String::new(),
        format!("  {line}"),
        String::new(),
        "  ```".to_owned(),
        format!("  {line}"),
        "  ```".to_owned(),
        String::new(),
        "\x1b[2m  Worked for 2s · 3:08 PM\x1b[0m".to_owned(),
        String::new(),
        "────────────────────────────────────────────────────────────────".to_owned(),
        "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m".to_owned(),
        "────────────────────────────────────────────────────────────────".to_owned(),
        "  GPT-6.2-Sol default · /home/demo/tide-pool".to_owned(),
        "  ← for agents · ? for shortcuts".to_owned(),
    ];
    let codex_refs: Vec<&str> = codex_screen.iter().map(String::as_str).collect();
    let codex_doc = build_from_lines(AgentKind::Codex, &codex_refs);
    assert!(
        !is_active_work(&codex_doc),
        "idle Codex answer with `{line}` must not be Working: {:?}",
        codex_doc.status
    );

    // Claude Code: prose, quote, tool result, fenced code block above idle input box + ? for shortcuts.
    let claude_screen = vec![
        "❯ Show status examples.".to_owned(),
        String::new(),
        format!("● {line}"),
        format!("  {line}"),
        String::new(),
        format!("  │ {line}"),
        String::new(),
        "● Bash(echo status)".to_owned(),
        format!("  ⎿  {line}"),
        String::new(),
        "  ```".to_owned(),
        format!("  {line}"),
        "  ```".to_owned(),
        String::new(),
        "────────────────────────────────────────────────────────────────".to_owned(),
        "❯ ".to_owned(),
        "────────────────────────────────────────────────────────────────".to_owned(),
        "  ⏵⏵ auto mode on (shift+tab to cycle) · ? for shortcuts".to_owned(),
    ];
    let claude_refs: Vec<&str> = claude_screen.iter().map(String::as_str).collect();
    let claude_doc = build_from_lines(AgentKind::Claude, &claude_refs);
    assert!(
        !is_active_work(&claude_doc),
        "idle Claude answer with `{line}` must not be Working: {:?}",
        claude_doc.status
    );
}

#[test]
fn idle_answers_with_every_status_phrase_and_spinner_in_prose_quote_tool_and_code_stay_idle() {
    const SPINNERS: &[&str] = &[
        "·", "✢", "✳", "✶", "✻", "✽", "*", "⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "◦",
    ];
    const PHRASES: &[&str] = &[
        "esc to interrupt",
        "Working (12s) esc to interrupt",
        "Working (12s • esc to interrupt)",
        "Working… (4s)",
        "Thinking…",
        "Thinking...",
        "Pondering…",
        "Running... (5s)",
        "Unraveling… (7s · ↓ 275 tokens)",
    ];

    for glyph in SPINNERS {
        for phrase in PHRASES {
            assert_codex_and_claude_idle_for_line(&format!("{glyph} {phrase}"));
        }
    }

    // Also verify Agy, Grok, OpenCode, KiloCode, and Pi never trigger Working
    // from status phrases inside prose, quotes, code fences, or above completed footers.
    let agy_idle = [
        "> Show status examples.",
        "",
        "  ✽ Working… (4s)",
        "  │ ✻ Thinking... esc to interrupt",
        "  ```",
        "  ⠋ Working (12s • esc to interrupt)",
        "  ```",
        "  ▸ Thought for 5s",
        "",
        "────────────────────────────────────────────────────────────────",
        "> ",
        "────────────────────────────────────────────────────────────────",
        "? for shortcuts",
    ];
    assert!(!is_active_work(&build_from_lines(AgentKind::Agy, &agy_idle)));

    let grok_idle = [
        "❯ Show status examples.",
        "",
        "Here is an example:",
        "  ✽ Working… (4s)",
        "  │ ✻ Thinking... (ctrl+c to cancel)",
        "  ```",
        "  ⠋ Working (12s • esc to interrupt)",
        "  ```",
        "Done.",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ? for shortcuts · ⇣ 1.2k tokens",
    ];
    assert!(!is_active_work(&build_from_lines(AgentKind::Grok, &grok_idle)));

    let opencode_idle = [
        "  ┃  Show status examples.",
        "",
        "     ✽ Working… (4s)",
        "     │ ✻ Thinking... (esc to interrupt)",
        "     ```",
        "     ⠋ Working (12s • esc to interrupt)",
        "     ```",
        "     ▣  Build · example · 90ms",
        "",
        "  ┃  ",
        "  ╹▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀",
        "     ctrl+p commands",
    ];
    assert!(!is_active_work(&build_from_lines(AgentKind::OpenCode, &opencode_idle)));
    assert!(!is_active_work(&build_from_lines(AgentKind::KiloCode, &opencode_idle)));

    let pi_idle = [
        "\x1b[48;2;33;59;73m                                                                \x1b[49m",
        "\x1b[48;2;33;59;73m Show status examples.                                          \x1b[49m",
        "\x1b[48;2;33;59;73m                                                                \x1b[49m",
        "",
        " ✽ Working… (4s)",
        " │ ✻ Thinking... (esc to interrupt)",
        " ```",
        " ⠋ Working (12s • esc to interrupt)",
        " ```",
        " Done.",
    ];
    assert!(!is_active_work(&build_from_lines(AgentKind::Pi, &pi_idle)));
}

#[test]
fn completed_marker_below_active_looking_line_wins() {
    // Claude Code: completed summary below an active-looking line wins.
    let claude_completed = [
        "❯ Run checks.",
        "",
        "✽ Thinking…",
        "",
        "✻ Worked for 42s",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ? for shortcuts",
    ];
    let claude_doc = build_from_lines(AgentKind::Claude, &claude_completed);
    assert!(
        !is_active_work(&claude_doc),
        "completed Claude summary must win over active-looking line above it: {:?}",
        claude_doc.status
    );

    // Codex: Worked for timing line below an active-looking bullet wins even if
    // the bullet matches Codex's live status syntax.
    let codex_completed = [
        "› Run checks.",
        "",
        "• Working (12s • esc to interrupt)",
        "",
        "\x1b[2m  Worked for 12s · 3:08 PM\x1b[0m",
        "",
        "────────────────────────────────────────────────────────────────",
        "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
        "────────────────────────────────────────────────────────────────",
        "  ← for agents · ? for shortcuts",
    ];
    let codex_doc = build_from_lines(AgentKind::Codex, &codex_completed);
    assert!(
        !is_active_work(&codex_doc),
        "completed Codex Worked-for line must win over status-like line above it: {:?}",
        codex_doc.status
    );

    // Claude Code: column-0 markdown bullet `* Working...` must never count as active work.
    let claude_markdown_bullet = [
        "❯ List your tasks.",
        "",
        "● Tasks:",
        "",
        "* Working...",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ? for shortcuts",
    ];
    assert!(!is_active_work(&build_from_lines(
        AgentKind::Claude,
        &claude_markdown_bullet
    )));
}

fn assert_claude_working_phases() {
    let claude_thinking = [
        "❯ Explain tide pools.",
        "",
        "✽ Pondering…",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt",
    ];
    assert!(is_active_work(&build_from_lines(AgentKind::Claude, &claude_thinking)));

    let claude_tool_running = [
        "❯ Run a 20s command.",
        "",
        "● Bash(sleep 20 && echo tool1-done)",
        "",
        "✻ Running… (5s)",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  esc to interrupt",
    ];
    assert!(is_active_work(&build_from_lines(
        AgentKind::Claude,
        &claude_tool_running
    )));

    let claude_between_tools = [
        "❯ Run two commands.",
        "",
        "● Bash(echo tool1-done)",
        "  ⎿  tool1-done",
        "",
        "✽ Working… (23s)",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  esc to interrupt",
    ];
    assert!(is_active_work(&build_from_lines(
        AgentKind::Claude,
        &claude_between_tools
    )));

    let claude_streaming = [
        "❯ Write an essay about tide pools.",
        "",
        "● Tide pools form along rocky shorelines where ocean water collects",
        "  between high and low tide.",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt",
    ];
    assert!(is_active_work(&build_from_lines(AgentKind::Claude, &claude_streaming)));
}

#[test]
fn true_positives_for_every_real_working_phase_and_interactive_cards() {
    assert_claude_working_phases();

    let codex_thinking = [
        "› Explain tide pools.",
        "",
        "• Thinking (3s • esc to interrupt)",
        "",
        "────────────────────────────────────────────────────────────────",
        "› ",
        "────────────────────────────────────────────────────────────────",
        "  ← for agents · esc to interrupt",
    ];
    assert!(is_active_work(&build_from_lines(AgentKind::Codex, &codex_thinking)));

    let codex_tool_running = [
        "› Run a 20s command.",
        "",
        "\x1b[1m\x1b[38;5;2m•\x1b[0m \x1b[1mRunning\x1b[0m \x1b[38;2;137;180;250msleep\x1b[0m 20",
        "",
        "• Working (5s • esc to interrupt)",
        "",
        "────────────────────────────────────────────────────────────────",
        "› ",
        "────────────────────────────────────────────────────────────────",
        "  ← for agents · esc to interrupt",
    ];
    assert!(is_active_work(&build_from_lines(AgentKind::Codex, &codex_tool_running)));

    let codex_between_tools = [
        "› Run two commands.",
        "",
        "• Ran echo tool1-done",
        "  └ tool1-done",
        "",
        "• Working (23s • esc to interrupt)",
        "",
        "────────────────────────────────────────────────────────────────",
        "› ",
        "────────────────────────────────────────────────────────────────",
        "  ← for agents · esc to interrupt",
    ];
    assert!(is_active_work(&build_from_lines(
        AgentKind::Codex,
        &codex_between_tools
    )));

    let codex_streaming = load_terminal_fixture("codex-streaming-busy.txt");
    let codex_streaming_doc = build(AgentKind::Codex, &codex_streaming, None);
    assert!(is_active_work(&codex_streaming_doc));

    // Permission cards stay their own state (permission_prompt = Some, not Working).
    let claude_perm = load_terminal_fixture("claude-perm-webfetch.txt");
    let claude_perm_doc = build(AgentKind::Claude, &claude_perm, None);
    assert!(claude_perm_doc.permission_prompt.is_some());
    assert!(!is_active_work(&claude_perm_doc));

    let codex_perm = load_terminal_fixture("codex-perm-command-open.txt");
    let codex_perm_doc = build(AgentKind::Codex, &codex_perm, None);
    assert!(codex_perm_doc.permission_prompt.is_some());
    assert!(!is_active_work(&codex_perm_doc));

    // Question card stays its own state (trailing BlockBody::Question, not Working).
    let claude_question = load_terminal_fixture("claude-question-ask-open.txt");
    let claude_question_doc = build(AgentKind::Claude, &claude_question, None);
    assert!(matches!(
        claude_question_doc.blocks.last().map(|b| &b.body),
        Some(BlockBody::Question(_))
    ));
    assert!(!is_active_work(&claude_question_doc));
}

fn status_fragment_strategy() -> impl Strategy<Value = String> {
    let glyphs = prop_oneof![
        Just(""),
        Just("• "),
        Just("● "),
        Just("✽ "),
        Just("✻ "),
        Just("✳ "),
        Just("✢ "),
        Just("✶ "),
        Just("· "),
        Just("* "),
        Just("⠋ "),
        Just("  │ "),
        Just("  └ "),
        Just("  ⎿  "),
        Just("  "),
    ];
    let bodies = prop_oneof![
        Just("esc to interrupt"),
        Just("Working (12s) esc to interrupt"),
        Just("Working (12s • esc to interrupt)"),
        Just("Working… (4s)"),
        Just("Thinking…"),
        Just("Thinking..."),
        Just("Pondering…"),
        Just("Running..."),
        Just("← for agents · esc to interrupt"),
        Just("Ordinary answer sentence about tide pools."),
    ];
    (glyphs, bodies).prop_map(|(g, b)| format!("{g}{b}"))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn random_answer_text_with_status_phrases_above_idle_input_never_yields_working(
        fragments in prop::collection::vec(status_fragment_strategy(), 1..8),
        wrap_in_fence in any::<bool>(),
    ) {
        // Codex idle screen: arbitrary answer lines (optionally fenced) above
        // dim `Worked for 2s · 3:08 PM` and idle input box + `? for shortcuts`.
        let mut codex_lines = vec!["› Answer with status examples.".to_owned(), String::new()];
        if wrap_in_fence {
            codex_lines.push("• ```".to_owned());
            for frag in &fragments {
                codex_lines.push(format!("  {frag}"));
            }
            codex_lines.push("  ```".to_owned());
        } else {
            for (idx, frag) in fragments.iter().enumerate() {
                if idx == 0 {
                    codex_lines.push(format!("• {frag}"));
                } else {
                    codex_lines.push(format!("  {frag}"));
                }
            }
        }
        codex_lines.push(String::new());
        codex_lines.push("\x1b[2m  Worked for 2s · 3:08 PM\x1b[0m".to_owned());
        codex_lines.push(String::new());
        codex_lines.push("────────────────────────────────────────────────────────────────".to_owned());
        codex_lines.push("\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m".to_owned());
        codex_lines.push("────────────────────────────────────────────────────────────────".to_owned());
        codex_lines.push("  ← for agents · ? for shortcuts".to_owned());
        let codex_refs: Vec<&str> = codex_lines.iter().map(String::as_str).collect();
        let codex_doc = build_from_lines(AgentKind::Codex, &codex_refs);
        prop_assert!(
            !is_active_work(&codex_doc),
            "random idle Codex answer must never yield Working: {:?}",
            codex_doc.status
        );

        // Claude Code idle screen: arbitrary answer lines (optionally fenced)
        // above idle input box + `? for shortcuts`.
        let mut claude_lines = vec!["❯ Answer with status examples.".to_owned(), String::new()];
        if wrap_in_fence {
            claude_lines.push("● ```".to_owned());
            for frag in &fragments {
                claude_lines.push(format!("  {frag}"));
            }
            claude_lines.push("  ```".to_owned());
        } else {
            for (idx, frag) in fragments.iter().enumerate() {
                if idx == 0 {
                    claude_lines.push(format!("● {frag}"));
                } else {
                    claude_lines.push(format!("  {frag}"));
                }
            }
        }
        claude_lines.push(String::new());
        claude_lines.push("────────────────────────────────────────────────────────────────".to_owned());
        claude_lines.push("❯ ".to_owned());
        claude_lines.push("────────────────────────────────────────────────────────────────".to_owned());
        claude_lines.push("  ⏵⏵ auto mode on (shift+tab to cycle) · ? for shortcuts".to_owned());
        let claude_refs: Vec<&str> = claude_lines.iter().map(String::as_str).collect();
        let claude_doc = build_from_lines(AgentKind::Claude, &claude_refs);
        prop_assert!(
            !is_active_work(&claude_doc),
            "random idle Claude answer must never yield Working: {:?}",
            claude_doc.status
        );
    }
}

#[test]
fn claude_spinner_with_many_todo_sublines_stays_working_and_omits_todos_from_transcript() {
    for (file, forbidden_snippets) in [
        (
            "claude-todos-3rows.txt",
            &["Pondering…", "Step one", "Step two", "Step three", "☐"][..],
        ),
        (
            "claude-todos-6rows.txt",
            &["Pondering…", "Step one", "Step six", "☐"][..],
        ),
        (
            "claude-todos-20rows.txt",
            &["Pondering…", "Step 01", "Step 10", "Step 20", "☐"][..],
        ),
    ] {
        let input = load_working_fixture(file);
        let doc = build(AgentKind::Claude, &input, None);
        assert!(doc.has_conversation_form, "{file} must have conversation form");
        assert!(
            is_active_work(&doc),
            "{file} must remain Working with 3+ todo sublines, got {:?}",
            doc.status
        );
        let status = doc.status.as_ref().expect("active status");
        assert!(
            status.text.contains("Pondering…"),
            "{file} status text should contain Pondering…, got {:?}",
            status.text
        );
        let text = collect_all_text(&doc);
        assert!(
            text.contains("Starting the checklist now."),
            "{file} must preserve prior answer text"
        );
        for snippet in forbidden_snippets {
            assert!(
                !text.contains(snippet),
                "{file} must not leak live status/todo snippet `{snippet}` into transcript:\n{text}"
            );
        }
    }

    // A blank row between a spinner-like row and trailing indented rows breaks the
    // contiguous indented sub-line span, so the earlier spinner does not claim them.
    let broken_span = [
        "❯ Check the checklist.",
        "",
        "✻ Pondering… (12s)",
        "",
        "  Separate indented line after blank row.",
        "",
        "────────────────────────────────────────────────────────────────",
        "❯ ",
        "────────────────────────────────────────────────────────────────",
        "  ? for shortcuts",
    ];
    let doc = build_from_lines(AgentKind::Claude, &broken_span);
    assert!(
        !is_active_work(&doc),
        "blank row must end the Claude live status sub-line span, got {:?}",
        doc.status
    );
}

fn assert_claude_spinner_glyphs_across_draft_heights() {
    for glyph in ["·", "✢", "*", "✶", "✻", "✽"] {
        for draft_lines in [1usize, 5, 12] {
            let mut screen = vec![
                "❯ Run python3 -c \"import time; time.sleep(16)\"".to_owned(),
                String::new(),
                "● Bash(python3 -c \"import time; time.sleep(16)\")".to_owned(),
                String::new(),
                format!("{glyph} Bootstrapping… (5s · ↓ 21 tokens)"),
                "  ⎿  Tip: Use /help to see available commands".to_owned(),
                String::new(),
                "────────────────────────────────────────────────────────────────────────────────".to_owned(),
                "❯ own draft line 1".to_owned(),
            ];
            for idx in 2..=draft_lines {
                screen.push(format!("  own draft line {idx}"));
            }
            screen.push("────────────────────────────────────────────────────────────────────────────────".to_owned());
            screen.push("  ▸▸ auto mode on (shift+tab to cycle)                      ctrl+g to edit in Vim".to_owned());
            let refs: Vec<&str> = screen.iter().map(String::as_str).collect();
            let doc = build_from_lines(AgentKind::Claude, &refs);
            assert!(
                is_active_work(&doc),
                "glyph `{glyph}` above {draft_lines}-line draft must be Working, got {:?}",
                doc.status
            );
            let text = collect_all_text(&doc);
            assert!(
                !text.contains("Bootstrapping…"),
                "glyph `{glyph}` status must not leak into transcript:\n{text}"
            );
            assert!(
                !text.contains("Tip: Use /help"),
                "glyph `{glyph}` tip subline must not leak into transcript:\n{text}"
            );
        }
    }
}

#[test]
fn claude_asterisk_spinner_and_markdown_bullet_discrimination() {
    assert_claude_spinner_glyphs_across_draft_heights();

    for file in [
        "claude-case96-asterisk-5line-draft.txt",
        "claude-case96-asterisk-12line-draft.txt",
        "claude-hooks-asterisk-spinner.txt",
    ] {
        let doc = build(AgentKind::Claude, &load_working_fixture(file), None);
        assert!(is_active_work(&doc), "{file} must be Working, got {:?}", doc.status);
    }

    // Negative direction: Markdown bullets must stay Idle and remain in transcript.
    let idle_bullet_cases = [
        (
            "plain markdown bullet",
            "* Check the tide-pool config",
            "  ? for shortcuts",
        ),
        (
            "indented bullet mimicking spinner",
            "  * Bootstrapping… (5s · ↓ 21 tokens)",
            "  ▸▸ auto mode on (shift+tab to cycle)                      ctrl+g to edit in Vim",
        ),
        (
            "ascii triple-dot bullet",
            "* Working...",
            "  ▸▸ auto mode on (shift+tab to cycle)                      ctrl+g to edit in Vim",
        ),
        (
            "non-status parenthesised note with idle footer",
            "* Loading… (see below)",
            "  ? for shortcuts",
        ),
        (
            "non-status parenthesised note above multi-line draft",
            "* Loading… (see below)",
            "  ▸▸ auto mode on (shift+tab to cycle)                      ctrl+g to edit in Vim",
        ),
        (
            "trailing prose after ellipsis",
            "* Loading… wait for the next step",
            "  ▸▸ auto mode on (shift+tab to cycle)                      ctrl+g to edit in Vim",
        ),
    ];
    for (label, bullet_line, footer) in idle_bullet_cases {
        let screen = [
            "❯ Summarize the steps.",
            "",
            "● Steps:",
            "",
            bullet_line,
            "",
            "────────────────────────────────────────────────────────────────────────────────",
            "❯ own draft line 1",
            "  own draft line 2",
            "────────────────────────────────────────────────────────────────────────────────",
            footer,
        ];
        let doc = build_from_lines(AgentKind::Claude, &screen);
        assert!(
            !is_active_work(&doc),
            "{label} (`{bullet_line}`) must stay Idle, got {:?}",
            doc.status
        );
        let text = collect_all_text(&doc);
        assert!(
            text.contains(bullet_line.trim_start_matches(' ').trim_start_matches("* ")),
            "{label} must preserve bullet text in transcript:\n{text}"
        );
    }

    // Documented limit: a bare column-0 `* Loading…` (Unicode ellipsis, no
    // parenthesised clause) directly above the input box with no completed
    // summary below is structurally identical to a bare Claude `*` spinner
    // frame and reports Working (bounded by the 2 s Stop fallback release).
    let ambiguous_bare_ellipsis = [
        "❯ List states.",
        "",
        "● States:",
        "",
        "* Loading…",
        "",
        "────────────────────────────────────────────────────────────────────────────────",
        "❯ own draft line 1",
        "  own draft line 2",
        "────────────────────────────────────────────────────────────────────────────────",
        "  ▸▸ auto mode on (shift+tab to cycle)                      ctrl+g to edit in Vim",
    ];
    assert!(is_active_work(&build_from_lines(
        AgentKind::Claude,
        &ambiguous_bare_ellipsis
    )));
}

#[derive(serde::Deserialize)]
struct DifferentialManifestEntry {
    dir: String,
    file: String,
    agent_kind: String,
    main_working: bool,
    #[serde(default)]
    proved_false_working_reason: Option<String>,
}

fn parse_manifest_agent_kind(name: &str) -> AgentKind {
    match name {
        "claude" => AgentKind::Claude,
        "codex" => AgentKind::Codex,
        "agy" => AgentKind::Agy,
        "grok" => AgentKind::Grok,
        "opencode" => AgentKind::OpenCode,
        "kilocode" => AgentKind::KiloCode,
        "pi" => AgentKind::Pi,
        other => panic!("unexpected agent_kind in differential manifest: {other}"),
    }
}

#[test]
fn differential_guard_never_regresses_working_to_idle_against_origin_main() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures");
    let manifest_path = base.join("working_state").join("main_differential_manifest.json");
    let raw_manifest = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    let entries: Vec<DifferentialManifestEntry> =
        serde_json::from_str(&raw_manifest).unwrap_or_else(|err| panic!("failed to parse manifest: {err}"));
    assert!(
        entries.len() >= 110,
        "expected full recorded fixture coverage, got {}",
        entries.len()
    );

    // Every .txt fixture in fixtures/working_state/ must be listed in the manifest.
    let listed_ws: std::collections::BTreeSet<&str> = entries
        .iter()
        .filter(|e| e.dir == "working_state")
        .map(|e| e.file.as_str())
        .collect();
    for entry in fs::read_dir(base.join("working_state")).expect("read working_state dir") {
        let name = entry.expect("dir entry").file_name().to_string_lossy().into_owned();
        if std::path::Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        {
            assert!(
                listed_ws.contains(name.as_str()),
                "working_state fixture {name} is missing from main_differential_manifest.json"
            );
        }
    }

    for entry in &entries {
        let path = base.join(&entry.dir).join(&entry.file);
        let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let decoded = raw.replace("\\x1b", "\x1b");
        let input = TerminalLines::from_raw_lines(0, decoded.lines());
        let kind = parse_manifest_agent_kind(&entry.agent_kind);
        let doc = build(kind, &input, None);
        let branch_working = is_active_work(&doc);

        if entry.main_working && !branch_working {
            let reason = entry
                .proved_false_working_reason
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty());
            assert!(
                reason.is_some(),
                "FALSE IDLE regression vs origin/main on {}/{} ({kind:?}): main=Working, branch=Idle (status={:?})",
                entry.dir,
                entry.file,
                doc.status
            );
        } else if let Some(reason) = &entry.proved_false_working_reason {
            panic!(
                "stale proved_false_working_reason on {}/{} ({kind:?}): main_working={}, branch_working={}, reason={reason}",
                entry.dir, entry.file, entry.main_working, branch_working
            );
        }
    }
}
