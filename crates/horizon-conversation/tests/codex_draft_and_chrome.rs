//! Real-program fixtures, keystroke-prefix property test, and Class Audit
//! regression tests keeping live drafts, popups, overlays, footers, and
//! ambiguous half-drawn frames from becoming submitted turns, prose, tools,
//! questions, permission prompts, file embeds, or false working states.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use horizon_conversation::build_paged_document;
use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::model::{
    AgentKind, BlockBody, ConversationDocument, Node, PermissionPromptKind, questions_waiting_label,
};
use horizon_conversation::reader::{AgentInputField, TerminalLines, extract_agent_input_field};

fn load_draft_fixture(file: &str) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("draft-chrome")
        .join(file);
    let raw =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read fixture {}: {err}", path.display()));
    let decoded = raw.replace("\\x1b", "\x1b");
    TerminalLines::from_raw_lines(0, decoded.lines())
}

fn person_texts(doc: &ConversationDocument) -> Vec<String> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Person(nodes) => Some(nodes_plain_text(nodes)),
            _ => None,
        })
        .collect()
}

fn all_document_text(doc: &ConversationDocument) -> String {
    let mut out = String::new();
    for block in &doc.blocks {
        match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => {
                out.push_str(&nodes_plain_text(nodes));
                out.push('\n');
            }
            BlockBody::ToolRun(calls) => {
                for call in calls {
                    out.push_str(&call.name);
                    out.push(' ');
                    out.push_str(&call.argument);
                    for line in &call.preview {
                        out.push('\n');
                        out.push_str(line);
                    }
                    out.push('\n');
                }
            }
            BlockBody::Question(q) => {
                let _ = writeln!(out, "{q:?}");
            }
            BlockBody::Divider(label) => {
                out.push_str(label);
                out.push('\n');
            }
            BlockBody::QuestionsWaiting(count) => {
                out.push_str(&questions_waiting_label(*count));
                out.push('\n');
            }
        }
    }
    out
}

fn nodes_plain_text(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                for inline in inlines {
                    out.push_str(&inline.text);
                }
            }
            Node::Code { text, .. } => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
            Node::List { items, .. } => {
                for item in items {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&nodes_plain_text(&item.nodes));
                }
            }
            Node::Quote(children) => {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&nodes_plain_text(children));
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
                out.push(' ');
                out.push_str(&embed.fallback);
            }
        }
    }
    out
}

fn total_embeds(doc: &ConversationDocument) -> usize {
    fn count_nodes(nodes: &[Node]) -> usize {
        nodes
            .iter()
            .map(|node| match node {
                Node::Embed(_) => 1,
                Node::Quote(children) => count_nodes(children),
                Node::List { items, .. } => items.iter().map(|item| count_nodes(&item.nodes)).sum(),
                _ => 0,
            })
            .sum()
    }
    doc.blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(nodes) | BlockBody::Agent(nodes) => count_nodes(nodes),
            BlockBody::ToolRun(_) | BlockBody::Question(_) | BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => {
                0
            }
        })
        .sum()
}

fn assert_no_forbidden_substrings(doc: &ConversationDocument, label: &str, forbidden: &[&str]) {
    let text = all_document_text(doc);
    for needle in forbidden {
        assert!(
            !text.contains(needle),
            "{label}: forbidden chrome/draft text {needle:?} leaked into document:\n{text}"
        );
    }
}

struct NewSessionCase {
    file: &'static str,
    forbidden: &'static [&'static str],
    expected_field: AgentInputField,
}

fn codex_new_session_draft_cases() -> Vec<NewSessionCase> {
    let three_para_p1 = "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the\nparser: read the module that decodes a reading.";
    let three_para_p2 = format!(
        "{three_para_p1}\n\nThen look at the export step. It writes a CSV file and a JSON file for each station, and I think the two files do not\nalways agree."
    );
    let three_para_full =
        format!("{three_para_p2}\n\nDo not change any file yet. Give me a short list of what you found.");
    vec![
        NewSessionCase {
            file: "codex-01-empty-placeholder.txt",
            forbidden: &["Ask Codex to do anything", "? for shortcuts", "OpenAI Codex"],
            expected_field: AgentInputField::Empty,
        },
        NewSessionCase {
            file: "codex-02-one-line-draft.txt",
            forbidden: &[
                "List the files in this project.",
                "gpt-5.4-nano",
                "1 warning",
                "f2 to view",
                "To get started",
                "/init",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: "List the files in this project.".to_owned(),
                line_count: 1,
            },
        },
        NewSessionCase {
            file: "codex-03a-three-para-after-p1.txt",
            forbidden: &[
                "I want to understand",
                "Start with the parser",
                "gpt-5.4-nano",
                "1 warning",
                "To get started",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: three_para_p1.to_owned(),
                line_count: 2,
            },
        },
        NewSessionCase {
            file: "codex-03b-three-para-after-p2.txt",
            forbidden: &[
                "I want to understand",
                "Then look at the export step",
                "gpt-5.4-nano",
                "1 warning",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: three_para_p2,
                line_count: 5,
            },
        },
        NewSessionCase {
            file: "codex-03c-three-para-full-draft.txt",
            forbidden: &[
                "I want to understand",
                "Then look at the export step",
                "Do not change any file yet",
                "gpt-5.4-nano",
                "1 warning",
                "f2 to view",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: three_para_full.clone(),
                line_count: 7,
            },
        },
        NewSessionCase {
            file: "codex-03d-after-escape-idle-draft.txt",
            forbidden: &[
                "I want to understand",
                "Do not change any file yet",
                "gpt-5.4-nano",
                "1 warning",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: three_para_full,
                line_count: 7,
            },
        },
    ]
}

fn codex_new_session_paste_and_popup_cases() -> Vec<NewSessionCase> {
    vec![
        NewSessionCase {
            file: "codex-04-wrapped-long-line-draft.txt",
            forbidden: &[
                "This is a single continuous wrapped line",
                "across multiple display rows",
                "gpt-5.4-nano",
                "1 warning",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: "This is a single continuous wrapped line without any explicit newline characters that is deliberately longer than one\nhundred and twenty terminal columns so that Codex wraps it across multiple display rows in the input box.".to_owned(),
                line_count: 2,
            },
        },
        NewSessionCase {
            file: "codex-05a-pasted-short-block-draft.txt",
            forbidden: &[
                "First pasted line about parser.py",
                "Second pasted line about export.py",
                "Third pasted line about summary.py",
                "gpt-5.4-nano",
                "1 warning",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: "First pasted line about parser.py.\n\nSecond pasted line about export.py.\nThird pasted line about summary.py.".to_owned(),
                line_count: 4,
            },
        },
        NewSessionCase {
            file: "codex-05b-pasted-large-block-draft.txt",
            forbidden: &["Pasted Content 1362 chars", "gpt-5.4-nano", "1 warning"],
            expected_field: AgentInputField::NonEmpty {
                text: "[Pasted Content 1362 chars]".to_owned(),
                line_count: 1,
            },
        },
        NewSessionCase {
            file: "codex-06a-slash-popup-status.txt",
            forbidden: &[
                "/status",
                "show current session configuration",
                "/statusline",
                "gpt-5.4-nano",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: "/status".to_owned(),
                line_count: 1,
            },
        },
        NewSessionCase {
            file: "codex-06b-slash-popup-after-escape.txt",
            forbidden: &["/status", "gpt-5.4-nano", "1 warning", "f2 to view"],
            expected_field: AgentInputField::NonEmpty {
                text: "/status".to_owned(),
                line_count: 1,
            },
        },
        NewSessionCase {
            file: "codex-06c-at-file-popup.txt",
            forbidden: &[
                "Mentions",
                "Files, directories, plugins",
                "All Results",
                "parser.py",
                "enter/tab insert",
                "@par",
                "gpt-5.4-nano",
            ],
            expected_field: AgentInputField::NonEmpty {
                text: "@par".to_owned(),
                line_count: 1,
            },
        },
    ]
}

#[test]
fn real_codex_new_session_drafts_popups_and_footers_never_produce_turns_or_switch_view() {
    let cases = codex_new_session_draft_cases()
        .into_iter()
        .chain(codex_new_session_paste_and_popup_cases());
    for case in cases {
        let input = load_draft_fixture(case.file);
        let doc = build(AgentKind::Codex, &input, None);
        assert!(
            !doc.has_conversation_form,
            "{}: new session before submit must not switch to conversation view (blocks={:?})",
            case.file, doc.blocks
        );
        assert!(
            doc.blocks.is_empty(),
            "{}: expected zero blocks before submit, got {:?}",
            case.file,
            doc.blocks
        );
        assert_eq!(person_texts(&doc).len(), 0, "{}: expected 0 person turns", case.file);
        assert_eq!(total_embeds(&doc), 0, "{}: expected 0 embeds", case.file);
        assert!(
            doc.permission_prompt.is_none(),
            "{}: unexpected permission prompt {:?}",
            case.file,
            doc.permission_prompt
        );
        assert!(
            doc.status.is_none(),
            "{}: unexpected status {:?}",
            case.file,
            doc.status
        );
        assert_no_forbidden_substrings(&doc, case.file, case.forbidden);
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &input),
            case.expected_field,
            "{}: input field observation mismatch",
            case.file
        );
    }
}

fn assert_codex_working_and_escape_drafts(turn1: &str) {
    let empty_working = load_draft_fixture("codex-07a-working-empty-draft.txt");
    let empty_doc = build(AgentKind::Codex, &empty_working, None);
    assert!(empty_doc.has_conversation_form);
    assert_eq!(person_texts(&empty_doc), vec![turn1]);
    assert!(empty_doc.status.is_some(), "07a must stay working");
    assert_no_forbidden_substrings(
        &empty_doc,
        "07a",
        &["To get started", "/init", "Ask Codex", "gpt-5.4-nano"],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &empty_working),
        AgentInputField::Empty
    );

    let one_line_working = load_draft_fixture("codex-07b-working-one-line-draft.txt");
    let one_line_doc = build(AgentKind::Codex, &one_line_working, None);
    assert_eq!(person_texts(&one_line_doc), vec![turn1]);
    assert!(one_line_doc.status.is_some(), "07b must stay working");
    assert_no_forbidden_substrings(
        &one_line_doc,
        "07b",
        &["Also mention whether height_m", "tab to queue message", "gpt-5.4-nano"],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &one_line_working),
        AgentInputField::NonEmpty {
            text: "Also mention whether height_m can be None.".to_owned(),
            line_count: 1,
        }
    );

    let multi_working = load_draft_fixture("codex-07c-working-multiline-draft.txt");
    let multi_doc = build(AgentKind::Codex, &multi_working, None);
    assert_eq!(person_texts(&multi_doc), vec![turn1]);
    assert!(multi_doc.status.is_some(), "07c must stay working");
    assert_no_forbidden_substrings(
        &multi_doc,
        "07c",
        &[
            "Also mention whether height_m",
            "Keep it under five bullets",
            "tab to queue message",
            "gpt-5.4-nano",
        ],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &multi_working),
        AgentInputField::NonEmpty {
            text: "Also mention whether height_m can be None.\n\nKeep it under five bullets.".to_owned(),
            line_count: 3,
        }
    );

    let after_esc = load_draft_fixture("codex-07d-working-after-escape.txt");
    let esc_doc = build(AgentKind::Codex, &after_esc, None);
    assert_eq!(person_texts(&esc_doc), vec![turn1]);
    assert!(esc_doc.status.is_none(), "07d after Escape must be idle");
    assert_no_forbidden_substrings(
        &esc_doc,
        "07d",
        &[
            "Also mention whether height_m",
            "Keep it under five bullets",
            "gpt-5.4-nano",
            "2 warnings",
            "f2 to view",
        ],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &after_esc),
        AgentInputField::NonEmpty {
            text: "Also mention whether height_m can be None.\n\nKeep it under five bullets.".to_owned(),
            line_count: 3,
        }
    );
}

fn assert_codex_three_para_submit_and_short_draft(turn1: &str, turn2: &str) {
    let before_submit = load_draft_fixture("codex-08a-before-submit-three-para-after-history.txt");
    let before_doc = build(AgentKind::Codex, &before_submit, None);
    assert_eq!(person_texts(&before_doc), vec![turn1]);
    assert_no_forbidden_substrings(
        &before_doc,
        "08a",
        &[
            "I want to understand",
            "Then look at the export step",
            "Do not change any file yet",
            "gpt-5.4-nano",
            "2 warnings",
        ],
    );

    let after_submit = load_draft_fixture("codex-08b-after-submit-three-para-idle.txt");
    let after_doc = build(AgentKind::Codex, &after_submit, None);
    assert_eq!(person_texts(&after_doc), vec![turn1, turn2]);
    assert!(after_doc.status.is_none());
    assert_no_forbidden_substrings(
        &after_doc,
        "08b",
        &[
            "To get started",
            "/init",
            "Ask Codex",
            "gpt-5.4-nano default",
            "2 warnings",
            "f2 to view",
        ],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &after_submit),
        AgentInputField::Empty
    );

    let short_draft = load_draft_fixture("codex-09-after-history-short-draft.txt");
    let short_doc = build(AgentKind::Codex, &short_draft, None);
    assert_eq!(person_texts(&short_doc), vec![turn1, turn2]);
    assert_no_forbidden_substrings(
        &short_doc,
        "09",
        &["I wan\n", "gpt-5.4-nano default", "2 warnings", "f2 to view"],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &short_draft),
        AgentInputField::NonEmpty {
            text: "I wan".to_owned(),
            line_count: 1,
        }
    );
}

fn assert_codex_queued_popups_and_overlays() {
    let queued = load_draft_fixture("codex-10-working-queued-via-tab.txt");
    let queued_doc = build(AgentKind::Codex, &queued, None);
    assert_eq!(
        queued_doc.queued_previews,
        ["Queued follow-up: check whether height_m can be None."]
    );
    assert_eq!(person_texts(&queued_doc).len(), 1);
    assert!(
        queued_doc.status.as_ref().is_some_and(|s| s.text.contains("Working")),
        "10 must preserve live Working status above queued widget, got {:?}",
        queued_doc.status
    );
    assert_no_forbidden_substrings(
        &queued_doc,
        "10",
        &[
            "Queued follow-up inputs",
            "edit last queued message",
            "Queued follow-up: check whether height_m",
            "gpt-5.4-nano default",
            "2 warnings",
        ],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &queued),
        AgentInputField::Empty
    );

    let slash_model = load_draft_fixture("codex-11-slash-popup-model-after-history.txt");
    let slash_doc = build(AgentKind::Codex, &slash_model, None);
    assert_eq!(person_texts(&slash_doc).len(), 2);
    assert!(
        slash_doc.status.as_ref().is_some_and(|s| s.text.contains("Working")),
        "11 must preserve Working status above slash popup, got {:?}",
        slash_doc.status
    );
    assert_no_forbidden_substrings(
        &slash_doc,
        "11",
        &[
            "/model",
            "choose what model and reasoning effort",
            "gpt-5.4-nano default",
        ],
    );
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &slash_model),
        AgentInputField::NonEmpty {
            text: "/model".to_owned(),
            line_count: 1,
        }
    );

    let picker = load_draft_fixture("codex-12-model-picker-open.txt");
    let picker_doc = build(AgentKind::Codex, &picker, None);
    assert_eq!(person_texts(&picker_doc).len(), 2);
    assert_eq!(
        picker_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::AgentOverlay),
        "12 model picker with scroll arrow should classify as AgentOverlay, got {:?}",
        picker_doc.permission_prompt
    );
    assert_no_forbidden_substrings(&picker_doc, "12", &["Select Model and Effort", "enter select"]);

    let status_overlay = load_draft_fixture("codex-13-status-overlay-after-submit.txt");
    let status_doc = build(AgentKind::Codex, &status_overlay, None);
    assert_eq!(person_texts(&status_doc).len(), 2);
    assert_no_forbidden_substrings(
        &status_doc,
        "13",
        &[
            "Session status",
            "Local background server",
            "Context window:",
            "esc close",
        ],
    );
}

#[test]
fn real_codex_after_history_working_queued_popups_and_submit_preserve_only_submitted_turns() {
    let turn1 = "Read README.md, parser.py, summary.py, and export.py, then write a 20-line plain-English explanation of how tide-pool works.";
    let turn2 = "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the parser: read the module that decodes a reading.\n\nThen look at the export step. It writes a CSV file and a JSON file for each station, and I think the two files do not always agree.\n\nDo not change any file yet. Give me a short list of what you found.";
    assert_codex_working_and_escape_drafts(turn1);
    assert_codex_three_para_submit_and_short_draft(turn1, turn2);
    assert_codex_queued_popups_and_overlays();
}

#[test]
fn real_claude_code_step0_drafts_slash_popup_and_working_states_never_leak() {
    for (file, expected_field) in [
        ("claude-01-empty.txt", AgentInputField::Empty),
        (
            "claude-02-multiline-draft-new-session.txt",
            AgentInputField::NonEmpty {
                text: "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary.\n\nThen look at the export step. It writes a CSV file and a JSON file for each station.\n\nDo not change any file yet. Keep the list short.".to_owned(),
                line_count: 5,
            },
        ),
        (
            "claude-03-slash-popup-new-session.txt",
            AgentInputField::NonEmpty {
                text: "/status".to_owned(),
                line_count: 1,
            },
        ),
    ] {
        let input = load_draft_fixture(file);
        let doc = build(AgentKind::Claude, &input, None);
        assert!(!doc.has_conversation_form, "{file}: must stay on Terminal fallback");
        assert!(doc.blocks.is_empty(), "{file}: expected 0 blocks");
        assert_eq!(extract_agent_input_field(AgentKind::Claude, &input), expected_field);
    }

    let expected_turn =
        "Read README.md, parser.py, summary.py, and export.py, then write a 20-line explanation of tide-pool.";
    for (file, expect_working, expected_field) in [
        ("claude-04a-working-empty-draft.txt", true, AgentInputField::Empty),
        (
            "claude-04b-working-multiline-draft.txt",
            true,
            AgentInputField::NonEmpty {
                text: "Also check whether height_m can be None.\n\nSecond line while working.".to_owned(),
                line_count: 3,
            },
        ),
        (
            "claude-05-after-escape.txt",
            false,
            AgentInputField::NonEmpty {
                text: "Also check whether height_m can be None.\n\nSecond line while working.".to_owned(),
                line_count: 3,
            },
        ),
    ] {
        let input = load_draft_fixture(file);
        let doc = build(AgentKind::Claude, &input, None);
        assert!(doc.has_conversation_form, "{file}: should show conversation");
        assert_eq!(person_texts(&doc), vec![expected_turn], "{file}: only submitted turn");
        assert_eq!(doc.status.is_some(), expect_working, "{file}: status mismatch");
        assert_no_forbidden_substrings(
            &doc,
            file,
            &[
                "Also check whether height_m",
                "Second line while working",
                "auto mode on",
            ],
        );
        assert_eq!(extract_agent_input_field(AgentKind::Claude, &input), expected_field);
    }
}

/// Render a typed prefix into real Codex 120-column input-box rows using the
/// recorded cell styles of dark truecolor, light truecolor, 16-color, no-color,
/// plain-text, or half-drawn frames.
fn render_codex_draft_frame(
    prefix: &str,
    bg_sgr: Option<&str>,
    styled: bool,
    include_bottom_pad: bool,
    footer: &[&str],
) -> TerminalLines {
    let mut lines: Vec<String> = if styled {
        vec![
            String::new(),
            "  \x1b[0;38;2;99;168;248m>_ \x1b[0;1mOpenAI Codex\x1b[0;2m (v0.176.0)\x1b[0m".to_owned(),
            "     \x1b[0;2m/home/demo/tide-pool\x1b[0m".to_owned(),
            String::new(),
            "\x1b[0;2m  To get started, describe a task or try one of these commands:\x1b[0m".to_owned(),
            String::new(),
            "  /init\x1b[0;2m - create an AGENTS.md file with instructions for Codex\x1b[0m".to_owned(),
            "  /status\x1b[0;2m - show current session configuration\x1b[0m".to_owned(),
            String::new(),
        ]
    } else {
        vec![
            String::new(),
            "  >_ OpenAI Codex (v0.176.0)".to_owned(),
            "     /home/demo/tide-pool".to_owned(),
            String::new(),
            "  To get started, describe a task or try one of these commands:".to_owned(),
            String::new(),
            "  /init - create an AGENTS.md file with instructions for Codex".to_owned(),
            "  /status - show current session configuration".to_owned(),
            String::new(),
        ]
    };

    let pad_row = bg_sgr.map(|bg| format!("\x1b[0;{bg}m{:120}\x1b[0m", ""));
    if let Some(pad) = &pad_row {
        lines.push(pad.clone());
    }

    let mut visual_rows: Vec<String> = Vec::new();
    for para in prefix.split('\n') {
        if para.is_empty() {
            visual_rows.push(String::new());
            continue;
        }
        let mut cur = String::new();
        for word in para.split(' ') {
            if !cur.is_empty() && cur.len() + 1 + word.len() > 116 {
                visual_rows.push(cur);
                cur = String::new();
                word.clone_into(&mut cur);
            } else {
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(word);
            }
        }
        visual_rows.push(cur);
    }
    if visual_rows.is_empty() {
        visual_rows.push(String::new());
    }

    for (i, row) in visual_rows.iter().enumerate() {
        if i == 0 {
            if let Some(bg) = bg_sgr {
                let pad = 118usize.saturating_sub(row.len());
                lines.push(format!("\x1b[0;1;{bg}m›\x1b[0;{bg}m {row}{:pad$}\x1b[0m", ""));
            } else if styled {
                lines.push(format!("\x1b[0;1m›\x1b[0m {row}"));
            } else {
                lines.push(format!("› {row}"));
            }
        } else if row.is_empty() {
            lines.push(pad_row.clone().unwrap_or_default());
        } else if let Some(bg) = bg_sgr {
            let pad = 118usize.saturating_sub(row.len());
            lines.push(format!("\x1b[0;{bg}m  {row}{:pad$}\x1b[0m", ""));
        } else {
            lines.push(format!("  {row}"));
        }
    }
    if include_bottom_pad && let Some(pad) = pad_row {
        lines.push(pad);
    }
    for f in footer {
        lines.push((*f).to_owned());
    }
    TerminalLines::from_raw_lines(0, lines)
}

struct PrefixVariant<'a> {
    label: &'a str,
    bg_sgr: Option<&'a str>,
    styled: bool,
    bottom_pad: bool,
    footer: &'a [&'a str],
}

fn assert_codex_prefix_variant(prompt: &str, char_boundaries: &[usize], v: &PrefixVariant<'_>) {
    for &end_byte in char_boundaries {
        let prefix = &prompt[..end_byte];
        let frame = render_codex_draft_frame(prefix, v.bg_sgr, v.styled, v.bottom_pad, v.footer);
        let doc = build(AgentKind::Codex, &frame, None);
        assert!(
            !doc.has_conversation_form,
            "variant={} prefix_len={end_byte}: switched to conversation view mid-typing (blocks={:?})",
            v.label, doc.blocks
        );
        assert_eq!(
            person_texts(&doc).len(),
            0,
            "variant={} prefix_len={end_byte}: emitted false person turn",
            v.label
        );
        assert!(
            doc.blocks.is_empty(),
            "variant={} prefix_len={end_byte}: emitted blocks {:?}",
            v.label,
            doc.blocks
        );
        assert!(doc.permission_prompt.is_none());
        assert!(doc.status.is_none());
    }
}

#[test]
fn codex_three_paragraph_every_keystroke_prefix_has_zero_person_turns() {
    let prompt = "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the parser: read the module that decodes a reading.\n\nThen look at the export step. It writes a CSV file and a JSON file for each station, and I think the two files do not always agree.\n\nDo not change any file yet. Give me a short list of what you found.";

    let footer_model_only = [
        "  \x1b[0;38;2;246;226;183mgpt-5.4-nano default\x1b[0;38;2;140;145;155m · \x1b[0;38;2;171;223;167m/home/demo/tide-pool\x1b[0m",
    ];
    let footer_with_warning = [
        "  \x1b[0;38;2;246;226;183mgpt-5.4-nano default\x1b[0;38;2;140;145;155m · \x1b[0;38;2;171;223;167m/home/demo/tide-pool\x1b[0m",
        "                                                                                               \x1b[0;38;2;140;145;155m⚠ \x1b[0;38;2;196;167;103m1 warning\x1b[0;38;2;140;145;155m · \x1b[0;1;38;2;224;230;241mf2\x1b[0;38;2;140;145;155m to view\x1b[0m",
    ];
    let footer_16_color = [
        "  \x1b[0;38;5;6mgpt-5.4-nano default\x1b[0m · \x1b[0;38;5;2m/home/demo/tide-pool\x1b[0m",
        "                                                                                               ⚠ 1 warning · \x1b[0;1mf2\x1b[0m to view",
    ];
    let footer_no_color = [
        "  gpt-5.4-nano default · /home/demo/tide-pool",
        "                                                                                               ⚠ 1 warning · \x1b[0;1mf2\x1b[0m to view",
    ];
    let footer_plain = [
        "  gpt-5.4-nano default · /home/demo/tide-pool",
        "                                                                                               ⚠ 1 warning · f2 to view",
    ];
    let variants = [
        PrefixVariant {
            label: "dark-warning",
            bg_sgr: Some("48;2;43;47;55"),
            styled: true,
            bottom_pad: true,
            footer: &footer_with_warning,
        },
        PrefixVariant {
            label: "dark-model-only",
            bg_sgr: Some("48;2;43;47;55"),
            styled: true,
            bottom_pad: true,
            footer: &footer_model_only,
        },
        PrefixVariant {
            label: "light-warning",
            bg_sgr: Some("48;2;232;234;237"),
            styled: true,
            bottom_pad: true,
            footer: &footer_with_warning,
        },
        PrefixVariant {
            label: "half-drawn-no-footer",
            bg_sgr: Some("48;2;43;47;55"),
            styled: true,
            bottom_pad: false,
            footer: &[],
        },
        PrefixVariant {
            label: "16-color-warning",
            bg_sgr: None,
            styled: true,
            bottom_pad: false,
            footer: &footer_16_color,
        },
        PrefixVariant {
            label: "16-color-no-footer",
            bg_sgr: None,
            styled: true,
            bottom_pad: false,
            footer: &[],
        },
        PrefixVariant {
            label: "no-color-warning",
            bg_sgr: None,
            styled: true,
            bottom_pad: false,
            footer: &footer_no_color,
        },
        PrefixVariant {
            label: "plain-warning",
            bg_sgr: None,
            styled: false,
            bottom_pad: false,
            footer: &footer_plain,
        },
        PrefixVariant {
            label: "plain-no-footer",
            bg_sgr: None,
            styled: false,
            bottom_pad: false,
            footer: &[],
        },
    ];

    let char_boundaries: Vec<usize> = prompt.char_indices().map(|(idx, ch)| idx + ch.len_utf8()).collect();
    assert!(char_boundaries.len() > 300);

    for variant in &variants {
        assert_codex_prefix_variant(prompt, &char_boundaries, variant);
    }
}

struct ThemeSpec {
    name: &'static str,
    sub_bg: Option<&'static str>,
    draft_bg: Option<&'static str>,
    styled: bool,
    footer: &'static [&'static str],
}

fn format_theme_turn(rows: &[&str], bg: Option<&str>, styled: bool, submitted: bool) -> Vec<String> {
    let mut out = Vec::new();
    let pad = bg.map(|b| format!("\x1b[0;{b}m{:120}\x1b[0m", ""));
    if let Some(p) = &pad {
        out.push(p.clone());
    }
    for (i, r) in rows.iter().enumerate() {
        if i == 0 {
            if !styled {
                out.push(format!("› {r}"));
            } else if let Some(b) = bg {
                let tail = 118usize.saturating_sub(r.chars().count());
                if submitted {
                    out.push(format!("\x1b[0;1;2;{b}m› \x1b[0;{b}m{r}{:tail$}\x1b[0m", ""));
                } else {
                    out.push(format!("\x1b[0;1;{b}m›\x1b[0;{b}m {r}{:tail$}\x1b[0m", ""));
                }
            } else if submitted {
                out.push(format!("\x1b[0;1;2m› \x1b[0m{r}"));
            } else {
                out.push(format!("\x1b[0;1m›\x1b[0m {r}"));
            }
        } else if r.is_empty() {
            out.push(pad.clone().unwrap_or_default());
        } else if let Some(b) = bg {
            let tail = 118usize.saturating_sub(r.chars().count());
            out.push(format!("\x1b[0;{b}m  {r}{:tail$}\x1b[0m", ""));
        } else {
            out.push(format!("  {r}"));
        }
    }
    if let Some(p) = pad {
        out.push(p);
    }
    out
}

fn assert_theme_mode(mode: &ThemeSpec) {
    let sub_multi = ["First submitted paragraph.", "", "Second submitted paragraph."];
    let draft_multi = ["Unsent draft paragraph one.", "", "Unsent draft paragraph two."];
    let bullet = if mode.styled {
        "\x1b[0;2m• \x1b[0mDone."
    } else {
        "• Done."
    };

    // 1. Bare single-line and multi-paragraph drafts (with and without footer) emit zero turns.
    for (tag, draft_rows) in [
        ("one-line", &["Unsent follow-up draft."][..]),
        ("multi-para", &draft_multi[..]),
    ] {
        let mut with_footer = format_theme_turn(draft_rows, mode.draft_bg, mode.styled, false);
        with_footer.extend(mode.footer.iter().map(|s| (*s).to_owned()));
        let d_ftr = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, with_footer), None);
        assert!(
            !d_ftr.has_conversation_form && d_ftr.blocks.is_empty(),
            "{} {tag} draft+footer must produce zero turns: {:?}",
            mode.name,
            d_ftr.blocks
        );

        let bare = format_theme_turn(draft_rows, mode.draft_bg, mode.styled, false);
        let d_bare = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, bare), None);
        assert!(
            !d_bare.has_conversation_form && d_bare.blocks.is_empty(),
            "{} {tag} bare draft must produce zero turns: {:?}",
            mode.name,
            d_bare.blocks
        );
    }

    // 2. Single-line submitted + reply + one-line draft.
    let mut single_lines = format_theme_turn(&["Summarize tide-pool."], mode.sub_bg, mode.styled, true);
    single_lines.push(String::new());
    single_lines.push(bullet.to_owned());
    single_lines.push(String::new());
    single_lines.extend(format_theme_turn(
        &["Unsent follow-up draft."],
        mode.draft_bg,
        mode.styled,
        false,
    ));
    single_lines.extend(mode.footer.iter().map(|s| (*s).to_owned()));
    let single_doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, single_lines), None);
    assert!(single_doc.has_conversation_form, "{}: single submitted", mode.name);
    assert_eq!(person_texts(&single_doc), vec!["Summarize tide-pool."], "{}", mode.name);
    assert_no_forbidden_substrings(&single_doc, mode.name, &["Unsent follow-up draft"]);

    // 3. Multi-paragraph submitted + reply + multi-paragraph draft.
    let mut multi_lines = format_theme_turn(&sub_multi, mode.sub_bg, mode.styled, true);
    multi_lines.push(String::new());
    multi_lines.push(bullet.to_owned());
    multi_lines.push(String::new());
    multi_lines.extend(format_theme_turn(&draft_multi, mode.draft_bg, mode.styled, false));
    multi_lines.extend(mode.footer.iter().map(|s| (*s).to_owned()));
    let multi_doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, multi_lines), None);
    assert!(multi_doc.has_conversation_form, "{}: multi submitted", mode.name);
    assert_eq!(
        person_texts(&multi_doc),
        vec!["First submitted paragraph.\n\nSecond submitted paragraph."],
        "{}: multi-paragraph submitted must stay one complete person turn",
        mode.name
    );
    let agent_count = multi_doc
        .blocks
        .iter()
        .filter(|b| matches!(b.body, BlockBody::Agent(_)))
        .count();
    assert_eq!(agent_count, 1, "{}: only the real agent reply may appear", mode.name);
    assert_no_forbidden_substrings(&multi_doc, mode.name, &["Unsent draft paragraph"]);

    // 4. Hard cell: multi-paragraph submitted DIRECTLY above live multi-paragraph draft + footer.
    let mut hard_lines = format_theme_turn(&sub_multi, mode.sub_bg, mode.styled, true);
    hard_lines.push(String::new());
    hard_lines.extend(format_theme_turn(&draft_multi, mode.draft_bg, mode.styled, false));
    hard_lines.extend(mode.footer.iter().map(|s| (*s).to_owned()));
    let hard_doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, hard_lines), None);
    assert!(hard_doc.has_conversation_form, "{}: hard cell + footer", mode.name);
    assert_eq!(
        person_texts(&hard_doc),
        vec!["First submitted paragraph.\n\nSecond submitted paragraph."],
        "{}: hard cell + footer must keep submitted turn and drop draft",
        mode.name
    );
    assert_eq!(
        hard_doc.blocks.len(),
        1,
        "{}: hard cell must produce only the submitted person turn",
        mode.name
    );
    assert_no_forbidden_substrings(&hard_doc, mode.name, &["Unsent draft paragraph"]);
}

#[test]
fn codex_submitted_turn_recognized_across_dark_light_256_and_16_color_while_drafts_rejected() {
    let modes = [
        ThemeSpec {
            name: "dark-truecolor",
            sub_bg: Some("48;2;53;56;64"),
            draft_bg: Some("48;2;43;47;55"),
            styled: true,
            footer: &[
                "  \x1b[0;38;2;246;226;183mgpt-5.4-nano default\x1b[0;38;2;140;145;155m · \x1b[0;38;2;171;223;167m/home/demo/tide-pool\x1b[0m",
            ],
        },
        ThemeSpec {
            name: "light-truecolor",
            sub_bg: Some("48;2;239;240;242"),
            draft_bg: Some("48;2;234;235;237"),
            styled: true,
            footer: &[
                "  \x1b[0;38;2;152;102;34mgpt-5.4-nano default\x1b[0;38;2;110;112;117m · \x1b[0;38;2;59;127;44m/home/demo/tide-pool\x1b[0m",
            ],
        },
        ThemeSpec {
            name: "dark-256",
            sub_bg: Some("48;5;237"),
            draft_bg: Some("48;5;236"),
            styled: true,
            footer: &[
                "  \x1b[0;38;5;223mgpt-5.4-nano default\x1b[0;38;5;246m · \x1b[0;38;5;151m/home/demo/tide-pool\x1b[0m",
            ],
        },
        ThemeSpec {
            name: "dark-16",
            sub_bg: None,
            draft_bg: None,
            styled: true,
            footer: &["  \x1b[0;38;5;6mgpt-5.4-nano default\x1b[0m · \x1b[0;38;5;2m/home/demo/tide-pool\x1b[0m"],
        },
        ThemeSpec {
            name: "no-color",
            sub_bg: None,
            draft_bg: None,
            styled: true,
            footer: &["  gpt-5.4-nano default · /home/demo/tide-pool"],
        },
        ThemeSpec {
            name: "plain-text",
            sub_bg: None,
            draft_bg: None,
            styled: false,
            footer: &["  gpt-5.4-nano default · /home/demo/tide-pool"],
        },
    ];

    for mode in &modes {
        assert_theme_mode(mode);
    }
}

#[test]
fn codex_reviewer_case_unbanded_multi_paragraph_submitted_stays_one_person_turn() {
    let cases = [
        (
            "16-color",
            [
                "\x1b[0;1;2m› \x1b[0mCheck parser.py for height_m decoding.",
                "",
                "  Then check export.py for CSV and JSON drift.",
                "",
                "\x1b[0;2m• \x1b[0mDone.",
            ],
        ),
        (
            "plain-text",
            [
                "› Check parser.py for height_m decoding.",
                "",
                "  Then check export.py for CSV and JSON drift.",
                "",
                "• Done.",
            ],
        ),
    ];

    for (label, rows) in cases {
        let doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, rows), None);
        assert!(doc.has_conversation_form, "{label}: expected conversation form");
        assert_eq!(
            person_texts(&doc),
            vec!["Check parser.py for height_m decoding.\n\nThen check export.py for CSV and JSON drift."],
            "{label}: both paragraphs must stay in one person turn"
        );
        let agent_texts: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::Agent(nodes) => Some(nodes_plain_text(nodes)),
                _ => None,
            })
            .collect();
        assert_eq!(
            agent_texts,
            vec!["Done."],
            "{label}: paragraph 2 must never leak into an agent block"
        );
    }
}

#[test]
fn real_codex_16_color_no_color_and_dark_numbered_fixtures_preserve_full_turns_and_reject_drafts() {
    let three_para = "I want to understand how the tide-pool project turns raw buoy readings into the daily harbour summary. Start with the parser: read the module that decodes a reading.\n\nThen look at the export step. It writes a CSV file and a JSON file for each station, and I think the two files do not always agree.\n\nDo not change any file yet. Give me a short list of what you found.";
    let special_text = "Check these lines and reply with OK only:\n\nindented two spaces on its own\n\n• dash item line\n\n| col_a | col_b |\n\n> quote line\n\n1. numbered item";

    // New-session drafts in 16-color, NO_COLOR=1, and dark-truecolor numbered-start.
    for (file, expected_lines) in [
        ("codex-14-xterm16-three-para-draft.txt", 7usize),
        ("codex-19-xterm16-paste-marker-draft.txt", 1),
        ("codex-20-nocolor-three-para-draft.txt", 7),
        ("codex-23-darktc-nump1-draft.txt", 2),
    ] {
        let input = load_draft_fixture(file);
        let doc = build(AgentKind::Codex, &input, None);
        assert!(
            !doc.has_conversation_form && doc.blocks.is_empty() && doc.permission_prompt.is_none(),
            "{file}: draft must emit zero blocks and no permission prompt, got blocks={:?} perm={:?}",
            doc.blocks,
            doc.permission_prompt
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &input).line_count(),
            expected_lines,
            "{file}: input field line count mismatch"
        );
    }

    // Submitted multi-paragraph and special-prefix turns in 16-color, NO_COLOR=1, and dark truecolor.
    for (file, expected_person, expect_working, expected_field_lines) in [
        (
            "codex-15-xterm16-three-para-submitted-working.txt",
            three_para,
            true,
            0usize,
        ),
        (
            "codex-16-xterm16-three-para-after-esc-plus-draft.txt",
            three_para,
            false,
            3,
        ),
        ("codex-17-xterm16-special-submitted.txt", special_text, false, 0),
        (
            "codex-18-xterm16-special-submitted-plus-draft.txt",
            special_text,
            false,
            3,
        ),
        ("codex-21-nocolor-three-para-submitted-working.txt", three_para, true, 0),
        (
            "codex-22-nocolor-special-submitted-plus-draft.txt",
            special_text,
            false,
            3,
        ),
        (
            "codex-24-darktc-nump1-submitted.txt",
            "1. Check parser.py\n2. Check export.py",
            false,
            0,
        ),
        ("codex-25-darktc-special-esc-edit-footer.txt", special_text, false, 0),
    ] {
        let input = load_draft_fixture(file);
        let doc = build(AgentKind::Codex, &input, None);
        assert!(doc.has_conversation_form, "{file}: expected conversation form");
        assert_eq!(
            person_texts(&doc),
            vec![expected_person],
            "{file}: submitted prompt must stay one complete person turn"
        );
        assert_eq!(doc.status.is_some(), expect_working, "{file}: status mismatch");
        assert!(doc.permission_prompt.is_none(), "{file}: unexpected permission prompt");
        assert_no_forbidden_substrings(
            &doc,
            file,
            &[
                "Second draft first paragraph",
                "Second draft second paragraph",
                "Ask Codex to do anything",
                "esc again to edit previous message",
                "gpt-5.4-nano default",
                "f2 to view",
            ],
        );
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &input).line_count(),
            expected_field_lines,
            "{file}: input field mismatch"
        );
    }
}

#[test]
fn class_audit_codex_reachable_chrome_and_ambiguous_frame_cases_stay_clean() {
    let bg = "48;2;43;47;55";
    let pad = format!("\x1b[0;{bg}m{:120}\x1b[0m", "");

    // 1. Draft containing collapsed_tool text, esc to interrupt in para 2, @file embed, and [y/N]
    let adversarial_draft = TerminalLines::from_raw_lines(
        0,
        [
            pad.as_str(),
            &format!(
                "\x1b[0;1;{bg}m›\x1b[0;{bg}m Check @parser.py and [file: summary.py]{:78}\x1b[0m",
                ""
            ),
            pad.as_str(),
            &format!("\x1b[0;{bg}m  Read 2 files (ctrl+o to expand){:87}\x1b[0m", ""),
            pad.as_str(),
            &format!("\x1b[0;{bg}m  esc to interrupt{:102}\x1b[0m", ""),
            &format!("\x1b[0;{bg}m  Confirm overwrite? [y/N]{:94}\x1b[0m", ""),
            pad.as_str(),
            "  \x1b[0;38;2;246;226;183mgpt-5.4-nano default\x1b[0;38;2;140;145;155m · \x1b[0;38;2;171;223;167m/home/demo/tide-pool\x1b[0m",
        ],
    );
    let doc = build(AgentKind::Codex, &adversarial_draft, None);
    assert!(!doc.has_conversation_form);
    assert!(doc.blocks.is_empty());
    assert_eq!(total_embeds(&doc), 0);
    assert!(doc.status.is_none());
    assert!(doc.permission_prompt.is_none());

    // 2. Same draft AFTER an existing turn must not set Working status or Unknown permission prompt
    let after_turn = TerminalLines::from_raw_lines(
        0,
        [
            "\x1b[0;48;2;53;56;64m                                                                                                                        \x1b[0m",
            "\x1b[0;1;2;48;2;53;56;64m› \x1b[0;48;2;53;56;64mPrevious prompt                                                                                                       \x1b[0m",
            "\x1b[0;48;2;53;56;64m                                                                                                                        \x1b[0m",
            "",
            "\x1b[0;2m• \x1b[0mPrevious reply.",
            "",
            pad.as_str(),
            &format!(
                "\x1b[0;1;{bg}m›\x1b[0;{bg}m Would you like to run the following command?{:74}\x1b[0m",
                ""
            ),
            pad.as_str(),
            &format!("\x1b[0;{bg}m  esc to interrupt{:102}\x1b[0m", ""),
            &format!("\x1b[0;{bg}m  1. Yes  2. No - esc to cancel [y/N]{:83}\x1b[0m", ""),
            pad.as_str(),
            "  \x1b[0;38;2;246;226;183mgpt-5.4-nano default\x1b[0;38;2;140;145;155m · \x1b[0;38;2;171;223;167m/home/demo/tide-pool\x1b[0m",
        ],
    );
    let doc2 = build(AgentKind::Codex, &after_turn, None);
    assert_eq!(person_texts(&doc2), vec!["Previous prompt"]);
    assert!(
        doc2.status.is_none(),
        "draft para 2 esc to interrupt must not set Working"
    );
    assert!(
        doc2.permission_prompt.is_none(),
        "draft must not trigger permission prompt"
    );

    // 3. Narrow wrapped slash popup (like live screenshot 06-default-repro-c.png)
    let narrow_slash = TerminalLines::from_raw_lines(
        0,
        [
            "\x1b[0;1;38;2;0;0;46;48;2;99;168;248m› /status   \x1b[0;38;2;0;0;46;48;2;99;168;248mshow current session configuration and\x1b[0m",
            "            token usage",
            "  /statusline configure which items appear",
            "              in the status line",
            pad.as_str(),
            &format!("\x1b[0;1;{bg}m›\x1b[0;{bg}m /s{:116}\x1b[0m", ""),
            pad.as_str(),
        ],
    );
    let doc3 = build(AgentKind::Codex, &narrow_slash, None);
    assert!(!doc3.has_conversation_form);
    assert!(doc3.blocks.is_empty());

    // 4. Half-drawn slash popup without composer box below it yet
    let half_slash = TerminalLines::from_raw_lines(
        0,
        [
            "\x1b[0;1;38;2;0;0;46;48;2;99;168;248m› /status      \x1b[0;38;2;0;0;46;48;2;99;168;248mshow current session configuration\x1b[0m",
            "  /statusline  configure which items appear in the status line",
        ],
    );
    let doc4 = build(AgentKind::Codex, &half_slash, None);
    assert!(!doc4.has_conversation_form);
    assert!(doc4.blocks.is_empty());

    // 5. Ambiguous styled `› ` lacking BOLD|DIM -> emits nothing and waits for next frame
    let ambiguous = TerminalLines::from_raw_lines(0, ["\x1b[0;38;2;200;200;200m› Ambiguous partial redraw\x1b[0m"]);
    let doc5 = build(AgentKind::Codex, &ambiguous, None);
    assert!(!doc5.has_conversation_form);
    assert!(doc5.blocks.is_empty());
}

fn assert_claude_half_drawn_and_tall_popup(rule: &str) {
    let half_drawn = TerminalLines::from_raw_lines(
        0,
        [
            rule,
            "\x1b[0;38;5;246m❯\u{00A0}\x1b[0mDraft caught mid-redraw before lower border",
            "  Second line of half-drawn draft",
        ],
    );
    let half_doc = build(AgentKind::Claude, &half_drawn, None);
    assert!(!half_doc.has_conversation_form);
    assert!(half_doc.blocks.is_empty());

    let bare_nbsp =
        TerminalLines::from_raw_lines(0, ["\x1b[0;38;5;246m❯\u{00A0}\x1b[0mLive draft line without borders"]);
    let bare_doc = build(AgentKind::Claude, &bare_nbsp, None);
    assert!(!bare_doc.has_conversation_form);
    assert!(bare_doc.blocks.is_empty());

    let mut tall_popup = vec![
        rule.to_owned(),
        "\x1b[0;38;5;246m❯\u{00A0}\x1b[0;38;5;153m/\x1b[0m".to_owned(),
        rule.to_owned(),
    ];
    for idx in 0..16 {
        tall_popup.push(format!("  /cmd{idx}   description row {idx}"));
    }
    let popup_doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, tall_popup), None);
    assert!(!popup_doc.has_conversation_form);
    assert!(popup_doc.blocks.is_empty());
}

fn assert_claude_live_box_suppresses_cards(rule: &str) {
    let box_in_draft = TerminalLines::from_raw_lines(
        0,
        [
            rule,
            "\x1b[0;38;5;246m❯\u{00A0}\x1b[0mCheck this ASCII diagram:",
            "  ┌──────────┐",
            "  │ tide     │",
            "  ❯ 1. Option A",
            "    2. Type something.",
            rule,
            "  \x1b[0;38;5;220m⏵⏵ auto mode on\x1b[0;38;5;246m (shift+tab to cycle)\x1b[0m",
        ],
    );
    let box_doc = build(AgentKind::Claude, &box_in_draft, None);
    assert!(
        !box_doc.has_conversation_form,
        "draft diagram must not produce Question card"
    );
    assert!(box_doc.blocks.is_empty());
    assert!(extract_agent_input_field(AgentKind::Claude, &box_in_draft).is_non_empty());

    let perm_in_draft = TerminalLines::from_raw_lines(
        0,
        [
            rule,
            "\x1b[0;38;5;246m❯\u{00A0}\x1b[0mDo you want to proceed?",
            "  ❯ 1. Yes",
            "    2. No",
            "  Esc to cancel · Confirm [y/N]",
            rule,
            "  \x1b[0;38;5;220m⏵⏵ auto mode on\x1b[0;38;5;246m (shift+tab to cycle)\x1b[0m",
        ],
    );
    let perm_doc = build(AgentKind::Claude, &perm_in_draft, None);
    assert!(
        !perm_doc.has_conversation_form,
        "draft must not produce Permission prompt"
    );
    assert!(perm_doc.permission_prompt.is_none());
    assert!(perm_doc.blocks.is_empty());
    assert!(extract_agent_input_field(AgentKind::Claude, &perm_in_draft).is_non_empty());
}

fn assert_claude_trailing_cards_after_old_border_still_parse(rule: &str) {
    let mut review_after_old_box = vec![
        rule.to_owned(),
        "❯\u{00A0}".to_owned(),
        rule.to_owned(),
        "❯ Call AskUserQuestion with two questions.".to_owned(),
    ];
    review_after_old_box.extend(std::iter::repeat_n(String::new(), 12));
    review_after_old_box.extend([
        rule.to_owned(),
        "←  ☒ Color  ☒ Size  ✔ Submit  →".to_owned(),
        String::new(),
        "Review your answers".to_owned(),
        String::new(),
        " ● Which color?".to_owned(),
        "   → Blue".to_owned(),
        String::new(),
        "❯ 1. Submit answers".to_owned(),
        "  2. Cancel".to_owned(),
    ]);
    let review_doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, review_after_old_box),
        None,
    );
    assert!(
        review_doc.has_conversation_form,
        "trailing Question review card must parse"
    );
    assert!(
        review_doc
            .blocks
            .iter()
            .any(|b| matches!(b.body, BlockBody::Question(_))),
        "expected Question block, got {:?}",
        review_doc.blocks
    );

    let short_shaded_question = TerminalLines::from_raw_lines(
        0,
        [
            rule,
            "❯\u{00A0}",
            rule,
            "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255mAsk tide zone.\x1b[39m\x1b[49m",
            "",
            rule,
            "  \x1b[1mAsk\x1b[0m\x1b[38;2;153;153;153m ·\x1b[39m Tide zone",
            "",
            "  Which tide zone?",
            "  ❯ 1. High",
            "    2. Low",
            "Enter to select · ↑/↓ to navigate · Esc to cancel",
        ],
    );
    let ask_doc = build(AgentKind::Claude, &short_shaded_question, None);
    assert!(
        ask_doc.has_conversation_form,
        "short shaded prompt + Ask card must parse"
    );
    assert!(
        ask_doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Question(_))),
        "expected Question block for short shaded prompt, got {:?}",
        ask_doc.blocks
    );
}

#[test]
fn class_audit_claude_half_drawn_tall_popup_and_live_box_guards_stay_clean() {
    let rule = "\x1b[0;38;5;244m────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────\x1b[0m";
    assert_claude_half_drawn_and_tall_popup(rule);
    assert_claude_live_box_suppresses_cards(rule);
    assert_claude_trailing_cards_after_old_border_still_parse(rule);
}

#[test]
fn real_draft_chrome_fixtures_match_one_shot_under_incremental_and_paged_join() {
    let cases = [
        (AgentKind::Codex, "codex-03c-three-para-full-draft.txt"),
        (AgentKind::Codex, "codex-06a-slash-popup-status.txt"),
        (AgentKind::Codex, "codex-06c-at-file-popup.txt"),
        (AgentKind::Codex, "codex-08b-after-submit-three-para-idle.txt"),
        (AgentKind::Codex, "codex-09-after-history-short-draft.txt"),
        (AgentKind::Codex, "codex-10-working-queued-via-tab.txt"),
        (AgentKind::Codex, "codex-11-slash-popup-model-after-history.txt"),
        (AgentKind::Codex, "codex-13-status-overlay-after-submit.txt"),
        (AgentKind::Codex, "codex-14-xterm16-three-para-draft.txt"),
        (AgentKind::Codex, "codex-15-xterm16-three-para-submitted-working.txt"),
        (AgentKind::Codex, "codex-16-xterm16-three-para-after-esc-plus-draft.txt"),
        (AgentKind::Codex, "codex-18-xterm16-special-submitted-plus-draft.txt"),
        (AgentKind::Codex, "codex-20-nocolor-three-para-draft.txt"),
        (AgentKind::Codex, "codex-21-nocolor-three-para-submitted-working.txt"),
        (AgentKind::Codex, "codex-22-nocolor-special-submitted-plus-draft.txt"),
        (AgentKind::Codex, "codex-24-darktc-nump1-submitted.txt"),
        (AgentKind::Codex, "codex-25-darktc-special-esc-edit-footer.txt"),
        (AgentKind::Claude, "claude-02-multiline-draft-new-session.txt"),
        (AgentKind::Claude, "claude-03-slash-popup-new-session.txt"),
        (AgentKind::Claude, "claude-04b-working-multiline-draft.txt"),
        (AgentKind::Claude, "claude-05-after-escape.txt"),
    ];

    for (kind, file) in cases {
        let input = load_draft_fixture(file);
        let one_shot = build(kind, &input, None);

        // Incremental line-by-line parity
        let mut inc = IncrementalDocumentBuilder::new(kind);
        let mut last = None;
        for end in 1..=input.lines.len() {
            let prefix = TerminalLines {
                base_line: input.base_line,
                lines: input.lines[..end].to_vec(),
            };
            last = Some(inc.build(&prefix).clone());
        }
        let inc_doc = last.expect("non-empty fixture");
        assert_eq!(inc_doc.blocks, one_shot.blocks, "{file}: incremental blocks diverged");
        assert_eq!(inc_doc.status, one_shot.status, "{file}: incremental status diverged");
        assert_eq!(
            inc_doc.has_conversation_form, one_shot.has_conversation_form,
            "{file}: incremental has_conversation_form diverged"
        );

        // Paged-join parity across small & medium page sizes
        for page_size in [12usize, 24, 48] {
            let joined = build_paged_document(kind, &input, page_size).to_document();
            assert_eq!(
                joined.blocks, one_shot.blocks,
                "{file} (page_size={page_size}): paged join blocks diverged"
            );
            assert_eq!(
                joined.has_conversation_form, one_shot.has_conversation_form,
                "{file} (page_size={page_size}): paged join has_conversation_form diverged"
            );
            assert_eq!(
                joined.status, one_shot.status,
                "{file} (page_size={page_size}): paged join status diverged"
            );
            assert_eq!(
                joined.permission_prompt, one_shot.permission_prompt,
                "{file} (page_size={page_size}): paged join permission_prompt diverged"
            );
        }
    }
}
