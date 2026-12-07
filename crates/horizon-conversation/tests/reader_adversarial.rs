//! Adversarial tests verifying that marker and separator glyphs are only
//! recognized in their legal leading positions and that plain and raw views of
//! every line agree.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::{RawBlockContent, RawQuestionState, TerminalLine, TerminalLines, read};

fn assert_result_plain_and_raw_agree(plain_lines: &[String], raw_lines: &[String]) {
    assert_eq!(
        plain_lines.len(),
        raw_lines.len(),
        "plain_lines and raw_lines length mismatch"
    );
    for (idx, (plain, raw)) in plain_lines.iter().zip(raw_lines.iter()).enumerate() {
        let stripped_raw = TerminalLine::from_raw(raw)
            .text
            .trim_end_matches([' ', '\t', '\r', '\u{00A0}'])
            .to_owned();
        assert_eq!(
            &stripped_raw, plain,
            "result line {idx} disagrees between plain ({plain:?}) and stripped raw ({stripped_raw:?}; raw={raw:?})"
        );
    }
}

#[test]
fn result_continuation_with_midline_hook_and_osc8_hook_keeps_plain_and_raw_in_sync() {
    let lines = [
        "● Bash(git diff)",
        "  \x1b[2m⎿\x1b[0m  diff --git a/f b/f",
        "     \x1b[32m+  ⎿  Read 10 lines\x1b[0m",
        "     \x1b]8;;https://example.com/hook/\u{23bf}\x1b\\linked output\x1b]8;;\x1b\\",
        "  \x1b[33m⎿no-space-after-hook\x1b[0m",
    ];
    let input = TerminalLines::from_raw_lines(1, lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 2);

    let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[1].content else {
        panic!("expected Result block, got {:?}", doc.blocks[1].content);
    };

    assert_eq!(
        plain_lines,
        &[
            "diff --git a/f b/f",
            "+  ⎿  Read 10 lines",
            "linked output",
            "⎿no-space-after-hook",
        ]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
    assert!(raw_lines[1].contains("\x1b[32m+  ⎿  Read 10 lines\x1b[0m"));
    assert!(raw_lines[2].contains("https://example.com/hook/\u{23bf}"));
}

#[test]
fn agent_paragraph_quoting_prompt_marker_in_middle_keeps_content_and_style() {
    let lines = [
        "● The user typed \x1b[1m❯ run checks\x1b[0m in the terminal.",
        "  See also: \x1b[36m❯ second prompt\x1b[0m on the continuation line.",
    ];
    let input = TerminalLines::from_raw_lines(1, lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 1);

    let RawBlockContent::Agent {
        paragraphs,
        is_monospace,
    } = &doc.blocks[0].content
    else {
        panic!("expected Agent block, got {:?}", doc.blocks[0].content);
    };
    assert!(!is_monospace);
    assert_eq!(paragraphs.len(), 1);
    assert!(paragraphs[0].text.contains("❯ run checks"));
    assert!(paragraphs[0].text.contains("❯ second prompt"));

    let row_text = paragraphs[0]
        .rows()
        .into_iter()
        .map(|row| row.runs.into_iter().map(|run| run.text).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(row_text, paragraphs[0].text);
}

#[test]
fn code_block_with_agent_bullet_and_result_hook_lines_stays_in_agent_block() {
    // Indented syntax-highlighted code block (4-space nested lines) plus a
    // fenced code block whose lines start with the agent bullet and result hook.
    let lines = [
        "● Here is a transcript sample:",
        "",
        "  \x1b[36mfn\x1b[39m \x1b[33msample\x1b[39m() {",
        "    \x1b[32m● nested agent bullet\x1b[39m",
        "    \x1b[32m⎿ nested result hook\x1b[39m",
        "    \x1b[36mlet\x1b[39m hint = \x1b[31m\"(ctrl+o to expand)\"\x1b[39m;",
        "  }",
        "",
        "  ```text",
        "  ● fenced agent bullet",
        "  ⎿ fenced result hook",
        "  ```",
    ];
    let input = TerminalLines::from_raw_lines(1, lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    assert_eq!(
        doc.blocks.len(),
        1,
        "code lines starting with ● or ⎿ must not split into new Agent/Result blocks: {:?}",
        doc.blocks
    );

    let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[0].content else {
        panic!("expected Agent block, got {:?}", doc.blocks[0].content);
    };
    let joined: String = paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("● nested agent bullet"));
    assert!(joined.contains("⎿ nested result hook"));
    assert!(joined.contains("\"(ctrl+o to expand)\""));
    assert!(joined.contains("● fenced agent bullet"));
    assert!(joined.contains("⎿ fenced result hook"));

    for para in paragraphs {
        let verbatim_text: String = para
            .runs_in(0, para.text.len(), true)
            .into_iter()
            .map(|run| run.text)
            .collect();
        assert_eq!(verbatim_text, para.text);
    }
}

#[test]
fn person_message_with_agent_bullet_at_start_of_second_line_stays_person() {
    let lines = [
        "❯ Please inspect this pasted log:",
        "  ● This bullet came from another session",
        "  and should remain inside the person message.",
        "",
        "● Understood, I see the pasted bullet.",
    ];
    let input = TerminalLines::from_raw_lines(1, lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 2);

    let RawBlockContent::Person { paragraphs } = &doc.blocks[0].content else {
        panic!("expected Person block, got {:?}", doc.blocks[0].content);
    };
    let person_text: String = paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(person_text.contains("Please inspect this pasted log:"));
    assert!(person_text.contains("● This bullet came from another session"));
    assert!(person_text.contains("and should remain inside the person message."));

    for para in paragraphs {
        let verbatim_text: String = para
            .runs_in(0, para.text.len(), true)
            .into_iter()
            .map(|run| run.text)
            .collect();
        assert_eq!(verbatim_text, para.text);
    }
}

#[test]
fn table_cell_containing_hook_and_following_prose_with_bar_are_preserved() {
    let lines = [
        "● Marker reference:",
        "",
        "  ┌────────┬──────────────────┐",
        "  │ Marker │ Meaning          │",
        "  ├────────┼──────────────────┤",
        "  │ ⎿      │ tool result hook │",
        "  │ ●      │ agent bullet     │",
        "  └────────┴──────────────────┘",
        "  Note: the vertical bar │ is prose, not a table row.",
    ];
    let input = TerminalLines::from_raw_lines(1, lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 1);

    let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[0].content else {
        panic!("expected Agent block, got {:?}", doc.blocks[0].content);
    };
    let joined: String = paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("| ⎿ | tool result hook |"), "table text: {joined}");
    assert!(joined.contains("| ● | agent bullet |"), "table text: {joined}");
    assert!(
        joined.contains("Note: the vertical bar │ is prose, not a table row."),
        "prose after boxed table must not be converted into a table row: {joined}"
    );
    assert!(
        !joined.contains("| Note: the vertical bar |"),
        "prose line must not be split on │: {joined}"
    );
}

#[test]
fn diff_of_a_transcript_keeps_every_marker_line_in_plain_and_raw() {
    let lines = [
        "● Bash(git diff transcript.txt)",
        "  ⎿  diff --git a/transcript.txt b/transcript.txt",
        "     --- a/transcript.txt",
        "     +++ b/transcript.txt",
        "     @@ -1,4 +1,4 @@",
        "     \x1b[31m-❯ old prompt\x1b[0m",
        "     \x1b[32m+❯ new prompt\x1b[0m",
        "     \x1b[31m-● old reply\x1b[0m",
        "     \x1b[32m+● new reply\x1b[0m",
        "     \x1b[31m-  ⎿  old result\x1b[0m",
        "     \x1b[32m+  ⎿  new result\x1b[0m",
        "        ⎿  unchanged context result",
    ];
    let input = TerminalLines::from_raw_lines(1, lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);
    assert_eq!(
        doc.blocks.len(),
        2,
        "diff lines must stay in one Result block: {:?}",
        doc.blocks
    );

    let RawBlockContent::Tool { name, argument, .. } = &doc.blocks[0].content else {
        panic!("expected Tool block, got {:?}", doc.blocks[0].content);
    };
    assert_eq!(name, "Bash");
    assert_eq!(argument, "git diff transcript.txt");

    let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[1].content else {
        panic!("expected Result block, got {:?}", doc.blocks[1].content);
    };
    assert_eq!(
        plain_lines,
        &[
            "diff --git a/transcript.txt b/transcript.txt",
            "--- a/transcript.txt",
            "+++ b/transcript.txt",
            "@@ -1,4 +1,4 @@",
            "-❯ old prompt",
            "+❯ new prompt",
            "-● old reply",
            "+● new reply",
            "-  ⎿  old result",
            "+  ⎿  new result",
            "   ⎿  unchanged context result",
        ]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
}

#[test]
fn question_with_midline_checkbox_is_not_misread_as_tab_bar() {
    let lines = [
        "● Ready to confirm.",
        "",
        "What does ☐ mean in the status output?",
        "❯ 1. Unchecked item",
        "  2. Checked item",
        "  3. Type something.",
        "Enter to select · ↑/↓ to navigate · Esc to cancel",
    ];
    let input = TerminalLines::from_raw_lines(1, lines);
    let doc = read(AgentKind::Claude, &input);
    assert!(doc.has_conversation_form);

    let Some(RawBlockContent::Question(RawQuestionState::Parsed(form))) = doc.blocks.last().map(|b| &b.content) else {
        panic!("expected Parsed question form, got {:?}", doc.blocks.last());
    };
    assert!(
        form.tabs.is_empty(),
        "question text must not be parsed as tabs: {:?}",
        form.tabs
    );
    assert_eq!(form.question, "What does ☐ mean in the status output?");
}

#[test]
fn line_format_result_with_midline_hook_and_osc8_keeps_plain_and_raw_in_sync() {
    let lines = [
        "› run diff",
        "• Ran git diff",
        "  \x1b[2m└\x1b[0m diff --git a/f b/f",
        "    \x1b[32m+  └  Read 10 lines\x1b[0m",
        "    \x1b]8;;https://example.com/hook/\u{2514}\x1b\\linked output\x1b]8;;\x1b\\",
        "  \x1b[33m└no-space-after-hook\x1b[0m",
    ];
    let doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 3);

    let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[2].content else {
        panic!("expected Result block, got {:?}", doc.blocks[2].content);
    };
    assert_eq!(
        plain_lines,
        &[
            "diff --git a/f b/f",
            "+  └  Read 10 lines",
            "linked output",
            "└no-space-after-hook",
        ]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
    assert!(raw_lines[2].contains("https://example.com/hook/\u{2514}"));
}

#[test]
fn line_format_content_quoting_another_agent_transcript_stays_in_block() {
    let lines = [
        "› compare transcripts",
        "• The other agent printed \x1b[1m❯ run checks\x1b[0m and \x1b[36m● Done.\x1b[0m inline.",
        "  It also showed \x1b[33m┃  boxed rail\x1b[0m in its summary.",
    ];
    let doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 2);

    let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[1].content else {
        panic!("expected Agent block, got {:?}", doc.blocks[1].content);
    };
    assert_eq!(paragraphs.len(), 1);
    assert!(paragraphs[0].text.contains("❯ run checks"));
    assert!(paragraphs[0].text.contains("● Done."));
    assert!(paragraphs[0].text.contains("┃  boxed rail"));
}

#[test]
fn line_format_diff_of_transcript_keeps_every_marker_line_in_plain_and_raw() {
    let lines = [
        "› show diff",
        "• Ran git diff transcript.txt",
        "  └ diff --git a/transcript.txt b/transcript.txt",
        "    \x1b[31m-› old prompt\x1b[0m",
        "    \x1b[32m+› new prompt\x1b[0m",
        "    \x1b[31m-• old reply\x1b[0m",
        "    \x1b[32m+• new reply\x1b[0m",
        "    \x1b[31m-  └ old result\x1b[0m",
        "    \x1b[32m+  └ new result\x1b[0m",
        "       └ unchanged context result",
    ];
    let doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(
        doc.blocks.len(),
        3,
        "diff lines must stay in one Result block: {:?}",
        doc.blocks
    );

    let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[2].content else {
        panic!("expected Result block, got {:?}", doc.blocks[2].content);
    };
    assert_eq!(
        plain_lines,
        &[
            "diff --git a/transcript.txt b/transcript.txt",
            "-› old prompt",
            "+› new prompt",
            "-• old reply",
            "+• new reply",
            "-  └ old result",
            "+  └ new result",
            "   └ unchanged context result",
        ]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
}

#[test]
fn line_format_code_printing_glyphs_and_table_cells_stay_in_agent_block() {
    let lines = [
        "› show markers",
        "• Marker code and table:",
        "",
        "  ```text",
        "  › prompt inside fence",
        "  • bullet inside fence",
        "  └ hook inside fence",
        "  ```",
        "",
        "  ┌────────┬────────────────┐",
        "  │ Marker │ Meaning        │",
        "  ├────────┼────────────────┤",
        "  │ └      │ result hook    │",
        "  │ •      │ agent bullet   │",
        "  └────────┴────────────────┘",
    ];
    let doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(
        doc.blocks.len(),
        2,
        "fenced code and table must not split blocks: {:?}",
        doc.blocks
    );

    let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[1].content else {
        panic!("expected Agent block, got {:?}", doc.blocks[1].content);
    };
    let joined: String = paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("› prompt inside fence"));
    assert!(joined.contains("• bullet inside fence"));
    assert!(joined.contains("└ hook inside fence"));
    assert!(joined.contains("| └ | result hook |"));
    assert!(joined.contains("| • | agent bullet |"));
}

#[test]
fn line_format_box_drawn_inside_agent_output_stays_in_agent_block() {
    let lines = [
        "❯ draw a diagram",
        "",
        "Here is a diagram box:",
        "",
        "    ┃ ◆ Read fake.txt",
        "    ┃   not a real grok tool rail",
        "",
        "    ┌──────────┐",
        "    │ diagram  │",
        "    └──────────┘",
    ];
    let doc = read(AgentKind::Grok, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(
        doc.blocks.len(),
        2,
        "indented rail and box inside Grok agent output must not split into Tool blocks: {:?}",
        doc.blocks
    );
    let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[1].content else {
        panic!("expected Agent block, got {:?}", doc.blocks[1].content);
    };
    let joined: String = paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("┃ ◆ Read fake.txt"));
    assert!(joined.contains("diagram"));
}

#[test]
fn boxed_result_with_midline_rail_and_osc8_keeps_plain_and_raw_in_sync() {
    let lines = [
        "  ┃  run diff",
        "",
        "  ┃  $ git diff",
        "  ┃  diff --git a/f b/f",
        "  ┃  \x1b[32m+  ┃  nested rail\x1b[0m",
        "  ┃      \x1b[36mprintln!(\"indented\");\x1b[0m",
        "  ┃  \x1b]8;;https://example.com/rail/\u{2503}\x1b\\linked rail\x1b]8;;\x1b\\",
    ];
    let doc = read(AgentKind::OpenCode, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 3);

    let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[2].content else {
        panic!("expected Result block, got {:?}", doc.blocks[2].content);
    };
    assert_eq!(
        plain_lines,
        &[
            "diff --git a/f b/f",
            "+  ┃  nested rail",
            "    println!(\"indented\");",
            "linked rail",
        ]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
    assert!(raw_lines[3].contains("https://example.com/rail/\u{2503}"));
}

#[test]
fn boxed_content_quoting_another_agent_and_diff_stays_in_blocks() {
    let lines = [
        "  ┃  inspect transcript",
        "",
        "     The log contained \x1b[1m❯ prompt\x1b[0m, \x1b[36m● reply\x1b[0m, and ┃ rail mid-line.",
        "",
        "  ┃  $ git diff transcript.txt",
        "  ┃  \x1b[31m-  ┃  old user box\x1b[0m",
        "  ┃  \x1b[32m+  ┃  new user box\x1b[0m",
        "  ┃  \x1b[31m-     → Read old.txt\x1b[0m",
        "  ┃  \x1b[32m+     → Read new.txt\x1b[0m",
    ];
    let doc = read(AgentKind::OpenCode, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 4, "blocks: {:?}", doc.blocks);

    let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[1].content else {
        panic!("expected Agent block, got {:?}", doc.blocks[1].content);
    };
    assert!(paragraphs[0].text.contains("❯ prompt"));
    assert!(paragraphs[0].text.contains("● reply"));
    assert!(paragraphs[0].text.contains("┃ rail mid-line."));

    let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[3].content else {
        panic!("expected Result block, got {:?}", doc.blocks[3].content);
    };
    assert_eq!(
        plain_lines,
        &[
            "-  ┃  old user box",
            "+  ┃  new user box",
            "-     → Read old.txt",
            "+     → Read new.txt",
        ]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
}

#[test]
fn boxed_code_printing_glyphs_table_cells_and_drawn_box_stay_in_agent_block() {
    let lines = [
        "  ┃  show examples",
        "",
        "     ```text",
        "  ┃  fenced rail must stay code",
        "     → Read fenced.txt",
        "     $ echo fenced",
        "     ▣ Build · fenced",
        "     ```",
        "",
        "     ┌────────┬──────────────┐",
        "     │ Glyph  │ Role         │",
        "     ├────────┼──────────────┤",
        "     │ →      │ inline tool  │",
        "     │ ▣      │ footer       │",
        "     └────────┴──────────────┘",
        "",
        "     ┃  indented box inside agent output",
        "     ┃  second line of drawn box",
        "         $ indented_code_line",
    ];
    let doc = read(AgentKind::OpenCode, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(
        doc.blocks.len(),
        2,
        "fenced rails, tables, and drawn boxes inside agent output must stay in one Agent block: {:?}",
        doc.blocks
    );
    let RawBlockContent::Agent { paragraphs, .. } = &doc.blocks[1].content else {
        panic!("expected Agent block, got {:?}", doc.blocks[1].content);
    };
    let joined: String = paragraphs
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("┃  fenced rail must stay code"));
    assert!(joined.contains("→ Read fenced.txt"));
    assert!(joined.contains("$ echo fenced"));
    assert!(joined.contains("| → | inline tool |"));
    assert!(joined.contains("| ▣ | footer |"));
    assert!(joined.contains("┃  indented box inside agent output"));
    assert!(joined.contains("$ indented_code_line"));
}

#[test]
fn claude_indented_result_rows_keep_indentation_and_sync_plain_with_raw() {
    let lines = [
        "● Bash(cat main.rs)",
        "  \x1b[2m⎿\x1b[0m  fn main() {",
        "         \x1b[36mprintln!(\"hi\");\x1b[0m",
        "  \x1b[2m⎿\x1b[0m      \x1b[32mreturn 0;\x1b[0m",
        "     }",
    ];
    let doc = read(AgentKind::Claude, &TerminalLines::from_raw_lines(1, lines));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.blocks.len(), 2);

    let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[1].content else {
        panic!("expected Result block, got {:?}", doc.blocks[1].content);
    };
    assert_eq!(
        plain_lines,
        &["fn main() {", "    println!(\"hi\");", "    return 0;", "}"]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
}

#[test]
fn line_format_indented_result_rows_keep_indentation_and_sync_plain_with_raw() {
    // Codex hook (`└`) + 4-space continuation.
    let codex_lines = [
        "› show file",
        "• Ran cat main.rs",
        "  \x1b[2m└\x1b[0m  fn main() {",
        "        \x1b[36mprintln!(\"hi\");\x1b[0m",
        "    }",
    ];
    let codex_doc = read(AgentKind::Codex, &TerminalLines::from_raw_lines(1, codex_lines));
    let RawBlockContent::Result { plain_lines, raw_lines } = &codex_doc.blocks[2].content else {
        panic!("expected Codex Result block, got {:?}", codex_doc.blocks);
    };
    assert_eq!(plain_lines, &["fn main() {", "    println!(\"hi\");", "}"]);
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);

    // Grok heavy tool rail (`┃`) + `└` hook: tool header `┃ ◆ Read` pads
    // result lines with 3 spaces after `┃` to align under the tool verb.
    let grok_lines = [
        "❯ show file",
        "  ┃ ◆ Read main.rs",
        "  ┃   fn main() {",
        "  ┃       \x1b[36mprintln!(\"hi\");\x1b[0m",
        "  ┃   }",
        "  \x1b[2m└\x1b[0m      \x1b[32m// trailing indented hook\x1b[0m",
    ];
    let grok_doc = read(AgentKind::Grok, &TerminalLines::from_raw_lines(1, grok_lines));
    let RawBlockContent::Result { plain_lines, raw_lines } = &grok_doc.blocks[2].content else {
        panic!("expected Grok Result block, got {:?}", grok_doc.blocks);
    };
    assert_eq!(
        plain_lines,
        &[
            "fn main() {",
            "    println!(\"hi\");",
            "}",
            "    // trailing indented hook",
        ]
    );
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
}

#[test]
fn boxed_indented_result_rows_keep_indentation_and_sync_plain_with_raw() {
    // OpenCode / Kilo Code heavy rail (`┃`) tool box.
    for kind in [AgentKind::OpenCode, AgentKind::KiloCode] {
        let lines = [
            "  ┃  show file",
            "",
            "  ┃  $ cat main.rs",
            "  ┃  fn main() {",
            "  ┃      \x1b[36mprintln!(\"hi\");\x1b[0m",
            "  ┃  }",
        ];
        let doc = read(kind, &TerminalLines::from_raw_lines(1, lines));
        assert!(doc.has_conversation_form);
        let RawBlockContent::Result { plain_lines, raw_lines } = &doc.blocks[2].content else {
            panic!("expected {kind:?} Result block, got {:?}", doc.blocks);
        };
        assert_eq!(plain_lines, &["fn main() {", "    println!(\"hi\");", "}"]);
        assert_result_plain_and_raw_agree(plain_lines, raw_lines);
    }

    // Pi full-row background band tool box.
    let user_bg = "\x1b[48;5;236m";
    let tool_bg = "\x1b[48;5;238m";
    let pad = " ".repeat(30);
    let pi_lines = [
        format!("{user_bg}{pad}\x1b[0m"),
        format!("{user_bg} show app.py{pad}\x1b[0m"),
        format!("{user_bg}{pad}\x1b[0m"),
        String::new(),
        format!("{tool_bg}{pad}\x1b[0m"),
        format!("{tool_bg} \x1b[1mread\x1b[22m app.py{pad}\x1b[0m"),
        format!("{tool_bg} def f():{pad}\x1b[0m"),
        format!("{tool_bg}     \x1b[32mreturn 1\x1b[39m{pad}\x1b[0m"),
        format!("{tool_bg}{pad}\x1b[0m"),
    ];
    let pi_doc = read(AgentKind::Pi, &TerminalLines::from_raw_lines(1, &pi_lines));
    assert!(pi_doc.has_conversation_form);
    let RawBlockContent::Result { plain_lines, raw_lines } = &pi_doc.blocks[2].content else {
        panic!("expected Pi Result block, got {:?}", pi_doc.blocks);
    };
    assert_eq!(plain_lines, &["def f():", "    return 1"]);
    assert_result_plain_and_raw_agree(plain_lines, raw_lines);
}
