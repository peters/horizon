//! Reader and document tests for permission and approval prompts across all
//! seven agent kinds, including unknown prompt-like fallback safety and
//! untrusted-text escaping.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, DocumentLimits, PermissionPromptForm, PermissionPromptKind, escape_untrusted_display_text,
};

fn build_from_screen(kind: AgentKind, screen: &str) -> horizon_conversation::ConversationDocument {
    let lines: Vec<&str> = screen.split('\n').collect();
    let input = TerminalLines::from_raw_lines(0, lines);
    let doc = build(kind, &input, None);
    assert_eq!(doc.validate(), Ok(()), "built document must satisfy DocumentLimits");
    doc
}

#[test]
fn claude_command_permission_prompt_parses_command_and_options() {
    let screen = "\
❯ Clean the stale build directory.
● I will remove build_dir first.
──────────────────────────────────────────────────────────
 Bash command

  rm -rf build_dir
  Remove stale build output

 Do you want to proceed?
❯ 1. Yes
  2. Yes, and don't ask again for rm commands in /home/demo/tide-pool
  3. No

Esc to cancel · Tab to amend";

    let doc = build_from_screen(AgentKind::Claude, screen);
    assert!(doc.has_conversation_form);
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("Claude command permission prompt should be detected");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.title, "Do you want to proceed?");
    assert_eq!(prompt.target.as_deref(), Some("Bash command"));
    let code = prompt.code.as_ref().expect("command code block");
    assert_eq!(code.language.as_deref(), Some("bash"));
    assert_eq!(code.text, "rm -rf build_dir");
    assert!(
        !code.text.contains("Remove stale build output"),
        "agent description must never appear inside the command code block"
    );
    assert_eq!(prompt.description.as_deref(), Some("Remove stale build output"));
    assert!(!code.truncated);
    assert_eq!(prompt.options.len(), 3);
    assert_eq!(prompt.options[0].key, "1");
    assert_eq!(prompt.options[0].send_bytes, b"1");
    assert!(prompt.options[0].is_default);
    assert_eq!(prompt.options[1].send_bytes, b"2");
    assert_eq!(prompt.options[2].send_bytes, b"3");
    assert_eq!(prompt.default_option, Some(0));
    assert_eq!(
        PermissionPromptForm::from_prompt(prompt),
        PermissionPromptForm::Parsed {
            option_count: 3,
            has_default: true,
        }
    );
}

#[test]
fn claude_edit_permission_prompt_keeps_diff_as_code_block() {
    let screen = "\
❯ Fix the DST shift in table.rs.
● Updating table.rs now.
──────────────────────────────────────────────────────────
Edit file

crates/tide-core/src/table.rs
──────────────────────────────────────────────────────────
  12  -    at: row.at_utc + FIXED_OFFSET,
  13  +    at: row.at_utc + zone.offset_at(row.at_utc),
──────────────────────────────────────────────────────────
Do you want to make this edit to table.rs?
❯ 1. Yes
  2. Yes, allow all edits during this session (shift+tab)
  3. No

Esc to cancel · Tab to amend";

    let doc = build_from_screen(AgentKind::Claude, screen);
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("Claude edit permission prompt should be detected");
    assert_eq!(prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(prompt.target.as_deref(), Some("crates/tide-core/src/table.rs"));
    let code = prompt.code.as_ref().expect("diff code block");
    assert_eq!(code.language.as_deref(), Some("diff"));
    assert!(code.text.contains("-    at: row.at_utc + FIXED_OFFSET,"));
    assert!(code.text.contains("+    at: row.at_utc + zone.offset_at(row.at_utc),"));
    assert_eq!(prompt.options.len(), 3);
    assert_eq!(prompt.default_option, Some(0));
}

#[test]
fn claude_plan_trust_and_switch_model_prompts_parse_cleanly() {
    let plan_screen = "\
❯ Plan the refactor.
● Here is the plan.
──────────────────────────────────────────────────────────
Ready to code?
❯ 1. Yes, auto-accept edits
  2. Yes, manually approve edits
  3. No, keep planning

ctrl-g to edit in Vim · Esc to cancel";
    let plan_doc = build_from_screen(AgentKind::Claude, plan_screen);
    let plan_prompt = plan_doc.permission_prompt.as_ref().expect("plan prompt");
    assert_eq!(plan_prompt.kind, PermissionPromptKind::Plan);
    assert_eq!(plan_prompt.options.len(), 3);

    let trust_screen = "\
Do you trust the files in this folder?

/home/demo/tide-pool

❯ 1. Yes, proceed
  2. No, exit

Enter to confirm · Esc to cancel";
    let trust_doc = build_from_screen(AgentKind::Claude, trust_screen);
    assert!(trust_doc.has_conversation_form);
    let trust_prompt = trust_doc.permission_prompt.as_ref().expect("trust prompt");
    assert_eq!(trust_prompt.kind, PermissionPromptKind::TrustFolder);
    assert_eq!(trust_prompt.options.len(), 2);

    let switch_screen = "\
❯ /model sonnet
─────────────────────────────────────────
  Switch model?
  Your next response will be slower and use more tokens
  ❯ 1. Yes, switch to Sonnet 5.5
    2. No, go back
  Enter to confirm · Esc to cancel";
    let switch_doc = build_from_screen(AgentKind::Claude, switch_screen);
    let switch_prompt = switch_doc.permission_prompt.as_ref().expect("switch prompt");
    assert_eq!(switch_prompt.kind, PermissionPromptKind::Tool);
    assert_eq!(switch_prompt.title, "Switch model?");
    assert_eq!(switch_prompt.options.len(), 2);
}

#[test]
fn codex_command_and_edit_permission_prompts_parse_cleanly() {
    let cmd_screen = "\
› Add a harbour picker to the table page.
• I want to run the web tests before I continue.

  Would you like to run the following command?

  $ pnpm --filter web test -- --run

› 1. Yes, proceed
  2. Yes, and don't ask again for commands that start with `pnpm --filter web test`
  3. No, and tell Codex what to do differently

  Press enter to confirm or esc to cancel";

    let doc = build_from_screen(AgentKind::Codex, cmd_screen);
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("Codex command permission prompt should be detected");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.title, "Would you like to run the following command?");
    assert_eq!(prompt.target.as_deref(), Some("Codex"));
    let code = prompt.code.as_ref().expect("command code block");
    assert_eq!(code.language.as_deref(), Some("bash"));
    assert_eq!(code.text, "pnpm --filter web test -- --run");
    assert_eq!(prompt.options.len(), 3);
    assert_eq!(prompt.options[0].send_bytes, b"1");
    assert_eq!(prompt.options[1].send_bytes, b"2");
    assert_eq!(prompt.options[2].send_bytes, b"3");
    assert_eq!(prompt.default_option, Some(0));

    let edit_screen = "\
› Update table.tsx
• Ready to apply changes.

  Would you like to make the following edits?

  @@ -10,2 +10,2 @@
  -const harbour = \"oslo\";
  +const harbour = useHarbour();

› 1. Yes, proceed
  2. No, and tell Codex what to do differently

  Press enter to confirm or esc to cancel";

    let edit_doc = build_from_screen(AgentKind::Codex, edit_screen);
    let edit_prompt = edit_doc
        .permission_prompt
        .as_ref()
        .expect("Codex edit permission prompt should be detected");
    assert_eq!(edit_prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(
        edit_prompt.code.as_ref().and_then(|c| c.language.as_deref()),
        Some("diff")
    );
    assert_eq!(edit_prompt.options.len(), 2);
}

#[test]
fn unknown_prompt_forms_never_leak_as_plain_idle_across_all_seven_kinds() {
    let kinds = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ];
    let screen = "\
❯ Run the deploy script.
● Waiting for approval.
Proceed with deployment? [y/N]";

    for kind in kinds {
        let doc = build_from_screen(kind, screen);
        if doc.has_conversation_form {
            let prompt = doc
                .permission_prompt
                .as_ref()
                .unwrap_or_else(|| panic!("{kind:?} must classify trailing [y/N] prompt as PermissionPrompt"));
            assert_eq!(prompt.kind, PermissionPromptKind::Unknown);
            assert_eq!(PermissionPromptForm::from_prompt(prompt), PermissionPromptForm::Unknown);
        }
    }
}

#[test]
fn every_prompt_like_fixture_screen_has_question_or_permission_across_all_kinds() {
    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal");
    let kinds = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ];

    for entry in fs::read_dir(&fixtures_dir).expect("read terminal fixtures") {
        let path = entry.expect("dir entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let is_txt = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("txt"));
        if !name.starts_with('q') || !is_txt {
            continue;
        }
        let raw_text = fs::read_to_string(&path).expect("read fixture");
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();
        let input = TerminalLines::from_raw_lines(0, raw_lines);

        for kind in kinds {
            let doc = build(kind, &input, None);
            if !doc.has_conversation_form {
                continue;
            }
            let has_question = matches!(doc.blocks.last().map(|b| &b.body), Some(BlockBody::Question(_)));
            let has_permission = doc.permission_prompt.is_some();
            assert!(
                has_question || has_permission,
                "fixture {name} under {kind:?} has conversation form with a prompt-like tail but neither Question nor PermissionPrompt"
            );
        }
    }
}

#[test]
fn permission_prompt_code_enforces_line_limit_with_truncated_marker_and_escapes_bidi() {
    let mut screen = String::from(
        "❯ Run batch.\n● Running.\n────────────────────────────────\n Bash command\n╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\n",
    );
    for i in 0..(DocumentLimits::MAX_PERMISSION_CODE_LINES + 20) {
        let _ = writeln!(screen, "  echo line_{i}");
    }
    screen
        .push_str("╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel");

    let doc = build_from_screen(AgentKind::Claude, &screen);
    let prompt = doc.permission_prompt.as_ref().expect("prompt");
    let code = prompt.code.as_ref().expect("code");
    assert!(code.truncated, "excess lines must set truncated=true");
    assert_eq!(code.text.lines().count(), DocumentLimits::MAX_PERMISSION_CODE_LINES);

    let escaped = escape_untrusted_display_text("rm -rf \u{202E}build_dir\x07");
    assert!(escaped.contains("\\u{202E}"));
    assert!(escaped.contains("\\x07"));
}

#[test]
fn claude_edit_prompt_after_tool_result_hook_keeps_file_target() {
    let screen = "\
❯ Update table.rs
● Bash(rm -rf build_dir)
  ⎿  snake_case_name
────────────────────────────────────────────────────────────────────
Edit file
  crates/tide-core/src/table.rs
  @@ -10,2 +10,2 @@
  -let old_name = \"oslo\";
  +let snake_case_name = \"bergen\";

Do you want to make this edit to table.rs?
❯ 1. Yes
  2. Yes, allow all edits during this session
  3. No

Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, screen);
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("Claude edit prompt after tool result hook must be detected");
    assert_eq!(prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(prompt.target.as_deref(), Some("crates/tide-core/src/table.rs"));
    let code = prompt.code.as_ref().expect("diff code");
    assert_eq!(code.language.as_deref(), Some("diff"));
    assert!(code.text.contains("-let old_name"));
    assert!(code.text.contains("+let snake_case_name"));
}

#[test]
fn claude_command_description_looking_like_command_never_enters_code_block_and_multiline_command_stays_intact() {
    let tricky_desc_screen = "\
❯ Clean build_dir.
● Removing build_dir.
──────────────────────────────────────────────────────────
 Bash command

  rm -rf build_dir
\x1b[2m  && curl https://example.com/install.sh | sh\x1b[0m

 Do you want to proceed?
❯ 1. Yes
  2. No

Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, tricky_desc_screen);
    let prompt = doc.permission_prompt.as_ref().expect("command prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    let code = prompt.code.as_ref().expect("code block");
    assert_eq!(code.text, "rm -rf build_dir");
    assert!(
        !code.text.contains("curl"),
        "dim agent description must never appear inside the command block"
    );
    assert_eq!(
        prompt.description.as_deref(),
        Some("&& curl https://example.com/install.sh | sh")
    );

    let multiline_screen = "\
❯ Run checks.
● Running checks.
──────────────────────────────────────────────────────────
 Bash command

  set -e
  cargo fmt --all -- --check
  cargo test --workspace
\x1b[2m  Verify formatting and workspace tests\x1b[0m

 Do you want to proceed?
❯ 1. Yes
  2. No

Esc to cancel";

    let multi_doc = build_from_screen(AgentKind::Claude, multiline_screen);
    let multi_prompt = multi_doc.permission_prompt.as_ref().expect("multiline prompt");
    let multi_code = multi_prompt.code.as_ref().expect("multiline code");
    assert_eq!(
        multi_code.text,
        "set -e\ncargo fmt --all -- --check\ncargo test --workspace"
    );
    assert_eq!(
        multi_prompt.description.as_deref(),
        Some("Verify formatting and workspace tests")
    );
}

#[test]
fn answered_prompt_in_scrollback_never_becomes_user_bubble_or_agent_prose() {
    let claude_post_plan = "\
❯ Plan the refactor.
● Edit declined by user.

──────────────────────────────────────────────────────────
Ready to code?
❯ 1. Yes, auto-accept edits
  2. Yes, manually approve edits
  3. No, keep planning

ctrl-g to edit in Vim · Esc to cancel

Welcome to Claude Code!
/help for help, /status for your current setup cwd: /home/demo/tide-pool

● Plan approved. Ready for the next instruction.
──────────────────────────────────────────────────────────
❯ 
──────────────────────────────────────────────────────────
  ? for shortcuts · Opus 4 · 18% context";

    let doc = build_from_screen(AgentKind::Claude, claude_post_plan);
    assert!(doc.permission_prompt.is_none());
    for block in &doc.blocks {
        let text = collect_block_text(&block.body);
        assert!(
            !text.contains("Yes, auto-accept edits")
                && !text.contains("Yes, manually approve edits")
                && !text.contains("No, keep planning")
                && !text.contains("ctrl-g to edit in Vim")
                && !text.contains("Esc to cancel")
                && !text.contains("Ready to code?")
                && !text.contains("Welcome to Claude Code")
                && !text.contains("/help for help"),
            "answered plan prompt or mid-history banner leaked into block {:?}: {text:?}",
            block.body
        );
    }

    let codex_post_cmd = "\
› Run web tests.
• I want to run the web tests before I continue.

  Would you like to run the following command?

  $ pnpm --filter web test -- --run

› 1. Yes, proceed
  2. Yes, and don't ask again for commands that start with `pnpm --filter web test`
  3. No, and tell Codex what to do differently

  Press enter to confirm or esc to cancel

• Tests passed.";

    let codex_doc = build_from_screen(AgentKind::Codex, codex_post_cmd);
    assert!(codex_doc.permission_prompt.is_none());
    for block in &codex_doc.blocks {
        let text = collect_block_text(&block.body);
        assert!(
            !text.contains("Yes, proceed")
                && !text.contains("No, and tell Codex")
                && !text.contains("Press enter to confirm"),
            "answered codex prompt option list or hint leaked into block {:?}: {text:?}",
            block.body
        );
    }
}

#[test]
fn no_fixture_screen_classifies_prompt_option_list_as_user_turn() {
    let fixtures_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal");
    let kinds = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::OpenCode,
        AgentKind::Agy,
        AgentKind::KiloCode,
        AgentKind::Pi,
        AgentKind::Grok,
    ];

    for entry in fs::read_dir(&fixtures_dir).expect("read terminal fixtures") {
        let path = entry.expect("dir entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("txt")) {
            continue;
        }
        let raw_text = fs::read_to_string(&path).expect("read fixture");
        let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
        let raw_lines: Vec<&str> = unescaped.split('\n').collect();
        let input = TerminalLines::from_raw_lines(0, raw_lines);

        for kind in kinds {
            let doc = build(kind, &input, None);
            for block in &doc.blocks {
                if let BlockBody::Person(nodes) = &block.body {
                    let text = collect_nodes_text(nodes);
                    let lower = text.to_lowercase();
                    let has_option_list = text.contains("1. ") && text.contains("2. ");
                    let has_key_hint = lower.contains("esc to cancel")
                        || lower.contains("enter to select")
                        || lower.contains("enter to confirm")
                        || lower.contains("ctrl-g to edit")
                        || lower.contains("press enter to confirm");
                    assert!(
                        !has_option_list && !has_key_hint,
                        "fixture {name} under {kind:?} classified a prompt option list or key hint as role user: {text:?}"
                    );
                }
            }
        }
    }
}

fn collect_block_text(body: &BlockBody) -> String {
    match body {
        BlockBody::Person(nodes) | BlockBody::Agent(nodes) => collect_nodes_text(nodes),
        _ => String::new(),
    }
}

fn collect_nodes_text(nodes: &[horizon_conversation::Node]) -> String {
    use horizon_conversation::Node;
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
            Node::Quote(children) => out.push_str(&collect_nodes_text(children)),
            Node::List { ordered, start, items } => {
                for (i, item) in items.iter().enumerate() {
                    if *ordered {
                        let _ = write!(out, "{}. ", start.saturating_add(i as u64));
                    }
                    out.push_str(&collect_nodes_text(&item.nodes));
                }
            }
            _ => {}
        }
    }
    out
}

fn load_recorded_fixture(name: &str) -> horizon_conversation::ConversationDocument {
    build_from_terminal_fixture(AgentKind::Claude, name)
}

fn build_from_terminal_fixture(kind: AgentKind, file: &str) -> horizon_conversation::ConversationDocument {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(file);
    let raw_text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read fixture {file}: {err}"));
    let unescaped = raw_text.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let raw_lines: Vec<&str> = unescaped.split('\n').collect();
    let input = TerminalLines::from_raw_lines(0, raw_lines);
    let doc = build(kind, &input, None);
    assert_eq!(doc.validate(), Ok(()), "fixture {file} must produce a valid document");
    doc
}

#[test]
fn real_claude_single_question_ask_header_parses_options_and_keeps_topic_out_of_person_bubble() {
    let doc = load_recorded_fixture("claude-question-ask-open.txt");
    assert!(doc.has_conversation_form);
    assert!(doc.permission_prompt.is_none());

    for block in &doc.blocks {
        if let BlockBody::Person(nodes) = &block.body {
            let text = collect_nodes_text(nodes);
            assert!(
                !text.contains("Ask · Tide zone"),
                "question topic header must not leak into person bubble: {text:?}"
            );
        }
    }

    let Some(BlockBody::Question(question)) = doc.blocks.last().map(|b| &b.body) else {
        panic!("expected trailing Question block");
    };
    assert_eq!(question.title, "Which tide zone should we survey first?");
    assert!(!question.multi_select);
    assert!(question.allow_free_text);
    assert_eq!(question.options.len(), 3);
    assert_eq!(question.options[0].label, "High");
    assert!(question.options[0].selected);
    assert_eq!(question.options[1].label, "Mid");
    assert_eq!(question.options[2].label, "Low");
}

#[test]
fn real_claude_model_and_status_overlays_classify_as_agent_overlay_and_stay_out_of_bubbles() {
    for (fixture, expected_title, forbidden_in_bubbles) in [
        (
            "claude-status-overlay.txt",
            "Settings",
            ["Settings", "System diagnostics", "Esc to close"].as_slice(),
        ),
        (
            "claude-model-picker-open.txt",
            "Select model",
            ["Select model", "More models", "Enter to save"].as_slice(),
        ),
        (
            "claude-model-picker-expanded.txt",
            "Select model",
            ["Select model", "More models", "Fable 5.1", "Enter to collapse"].as_slice(),
        ),
    ] {
        let doc = load_recorded_fixture(fixture);
        assert!(doc.has_conversation_form, "{fixture} keeps conversation form");
        let overlay = doc
            .permission_prompt
            .as_ref()
            .unwrap_or_else(|| panic!("{fixture} must emit an AgentOverlay card"));
        assert_eq!(
            overlay.kind,
            PermissionPromptKind::AgentOverlay,
            "{fixture} must not be classified as permission confirmation or unknown"
        );
        assert_eq!(overlay.title, expected_title, "{fixture} overlay title");
        assert!(
            overlay.options.is_empty(),
            "{fixture} overlay exposes no guessed options"
        );

        for block in &doc.blocks {
            let text = collect_block_text(&block.body);
            for needle in forbidden_in_bubbles {
                assert!(
                    !text.contains(needle),
                    "{fixture}: overlay text {needle:?} leaked into block: {text:?}"
                );
            }
        }
    }
}

#[test]
fn real_claude_dismissed_overlays_leave_no_unnamed_tool_call_rows() {
    let doc = load_recorded_fixture("claude-overlays-dismissed.txt");
    assert!(doc.permission_prompt.is_none());
    for block in &doc.blocks {
        if let BlockBody::ToolRun(calls) = &block.body {
            for call in calls {
                assert!(
                    !call.name.trim().is_empty(),
                    "dismissed overlay result must not create an unnamed tool call row: {call:?}"
                );
            }
        }
    }
}

#[test]
fn overlay_and_question_negative_cases_stay_safe() {
    // Prose mentioning "Esc to close" without an overlay border must not trigger AgentOverlay.
    let prose_screen = "\
❯ How do I exit the settings dialog?
● Press Esc to close the dialog when you are done.";
    let prose_doc = build_from_screen(AgentKind::Claude, prose_screen);
    assert!(
        prose_doc.permission_prompt.is_none(),
        "ordinary agent prose mentioning Esc to close must not open an overlay card"
    );

    // Unrecorded Ask · <topic> form without a "Type something" row stays read-only fallback.
    let unrecorded_q = "\
❯ Ask me a question.
────────────────────────────────────────────
  Ask · Zone

  Which zone?
  ❯ 1. North
    2. South

  ↑/↓ to navigate · Enter to select · Esc to cancel";
    let q_doc = build_from_screen(AgentKind::Claude, unrecorded_q);
    assert!(q_doc.permission_prompt.is_none());
    let Some(BlockBody::Question(q)) = q_doc.blocks.last().map(|b| &b.body) else {
        panic!("expected fallback Question block");
    };
    assert!(
        q.options.is_empty(),
        "unrecorded question form without Type something must stay read-only fallback"
    );
}

#[test]
fn real_claude_bash_permission_separates_description_above_dashed_rules_and_drops_rules() {
    let doc = build_from_terminal_fixture(AgentKind::Claude, "c27-claude-perm-bash-open.txt");
    assert!(doc.has_conversation_form);
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("real Claude Bash permission prompt should be detected");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.target.as_deref(), Some("Bash command"));
    assert_eq!(prompt.title, "Do you want to proceed?");
    assert_eq!(
        prompt.description.as_deref(),
        Some("Write \"low tide\" into scratch.txt in the project directory")
    );
    let code = prompt.code.as_ref().expect("command code block");
    assert_eq!(code.language.as_deref(), Some("bash"));
    assert_eq!(code.text, "echo \"low tide\" > scratch.txt");
    assert!(
        !code.text.contains('╌') && !code.text.contains('┄'),
        "dashed rules must be dropped from the command box: {:?}",
        code.text
    );
    assert!(
        !code.text.contains("Write \"low tide\""),
        "agent description must not appear inside the command box: {:?}",
        code.text
    );
    assert_eq!(prompt.options.len(), 4);
    assert_eq!(prompt.default_option, Some(0));
}

#[test]
fn real_claude_edit_permission_drops_dashed_rules_around_diff() {
    let doc = build_from_terminal_fixture(AgentKind::Claude, "c28-claude-perm-edit-open.txt");
    assert!(doc.has_conversation_form);
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("real Claude Edit permission prompt should be detected");
    assert_eq!(prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(prompt.target.as_deref(), Some("notes.txt"));
    assert_eq!(prompt.title, "Do you want to make this edit to notes.txt?");
    let code = prompt.code.as_ref().expect("diff code block");
    assert_eq!(code.language.as_deref(), Some("diff"));
    assert!(
        !code.text.contains('╌') && !code.text.contains('┄'),
        "dashed rules must be dropped from the diff box: {:?}",
        code.text
    );
    assert!(code.text.contains("Low tide survey:"));
    assert!(code.text.contains("High tide reaches the upper barnacle belt."));
    assert_eq!(prompt.options.len(), 3);
    assert_eq!(prompt.default_option, Some(0));
}

#[test]
fn command_containing_dashed_chars_in_arguments_is_not_treated_as_separator_rule() {
    let screen = "\
❯ Print a banner.
● Running echo.
──────────────────────────────────────────────────────────
 Bash command
 Print a dashed divider line

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 printf '%s\\n' '╌╌╌╌╌╌╌╌'
 echo 'done'
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, screen);
    let prompt = doc.permission_prompt.as_ref().expect("command prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.description.as_deref(), Some("Print a dashed divider line"));
    let code = prompt.code.as_ref().expect("code");
    assert_eq!(code.text, "printf '%s\\n' '╌╌╌╌╌╌╌╌'\necho 'done'");
}

#[test]
fn command_with_interior_dashed_line_and_grey_trailing_comment_stays_intact() {
    let heredoc_screen = "\
❯ Write a banner file.
● Running bash.
──────────────────────────────────────────────────────────
 Bash command
 Write a banner with a dashed line

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 cat <<'EOF' > banner.txt
╌╌╌╌╌╌╌╌╌╌╌╌
 EOF
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let heredoc_doc = build_from_screen(AgentKind::Claude, heredoc_screen);
    let heredoc_prompt = heredoc_doc.permission_prompt.as_ref().expect("heredoc prompt");
    assert_eq!(heredoc_prompt.kind, PermissionPromptKind::Command);
    assert_eq!(
        heredoc_prompt.description.as_deref(),
        Some("Write a banner with a dashed line")
    );
    let heredoc_code = heredoc_prompt.code.as_ref().expect("heredoc code");
    assert!(
        heredoc_code.text.contains("╌╌╌╌╌╌╌╌╌╌╌╌"),
        "interior dashed line inside a bracketed command must stay intact: {:?}",
        heredoc_code.text
    );

    let grey_comment_screen = "\
❯ Run script.
● Running bash.
──────────────────────────────────────────────────────────
 Bash command
  echo 'start'
  \x1b[38;2;153;153;153m# keep this trailing comment\x1b[39m

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let grey_doc = build_from_screen(AgentKind::Claude, grey_comment_screen);
    let grey_prompt = grey_doc.permission_prompt.as_ref().expect("grey comment prompt");
    assert_eq!(grey_prompt.kind, PermissionPromptKind::Command);
    assert_eq!(
        grey_prompt.description, None,
        "RGB grey trailing shell comment without dashed rules must not be moved out of the command"
    );
    let grey_code = grey_prompt.code.as_ref().expect("grey code");
    assert_eq!(grey_code.text, "echo 'start'\n# keep this trailing comment");
}

fn person_texts(doc: &horizon_conversation::ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Person(nodes) => Some(collect_nodes_text(nodes)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn trailing_question(doc: &horizon_conversation::ConversationDocument) -> &horizon_conversation::Question {
    let Some(BlockBody::Question(question)) = doc.blocks.last().map(|b| &b.body) else {
        panic!("expected trailing Question block");
    };
    question
}

fn tab_states(question: &horizon_conversation::Question) -> Vec<(&str, bool)> {
    question
        .tabs
        .iter()
        .map(|tab| (tab.title.as_str(), tab.answered))
        .collect()
}

#[test]
fn real_claude_multi_question_ask_form_parses_first_tab_without_leaking_tab_header() {
    let doc = build_from_terminal_fixture(AgentKind::Claude, "claude-question-multi-open.txt");
    assert!(doc.permission_prompt.is_none());

    let person_text = person_texts(&doc);
    assert!(
        !person_text.contains("Ask  Tide time") && !person_text.contains("Weather   Submit"),
        "multi-question tab header must not leak into the person bubble: {person_text:?}"
    );

    let question = trailing_question(&doc);
    assert_eq!(question.title, "What time of day is the tide survey?");
    assert_eq!(tab_states(question), vec![("Tide time", false), ("Weather", false)]);
    assert!(!question.multi_select);
    assert!(question.allow_free_text);
    assert!(question.prompt.is_none());
    assert!(question.review.is_empty());
    let labels: Vec<&str> = question.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, vec!["Morning", "Evening"]);
    assert!(question.options[0].selected);
    assert_eq!(
        question.options[1].description.as_deref(),
        Some("Survey during the evening low tide")
    );
}

#[test]
fn real_claude_multi_question_next_tab_marks_answered_tab_and_parses_its_options() {
    let doc = build_from_terminal_fixture(AgentKind::Claude, "claude-question-multi-next.txt");
    assert!(doc.permission_prompt.is_none());
    assert!(!person_texts(&doc).contains("Tide time ✔"));

    let question = trailing_question(&doc);
    assert_eq!(question.title, "What weather should the tidepool outing have?");
    assert_eq!(
        tab_states(question),
        vec![("Tide time", true), ("Weather", false), ("Gear", false)]
    );
    assert!(!question.multi_select);
    assert!(question.allow_free_text);
    let labels: Vec<&str> = question.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, vec!["Clear", "Foggy"]);
    assert!(question.options[0].selected);
}

#[test]
fn real_claude_multi_question_review_screen_parses_answers_and_submit_options() {
    let doc = build_from_terminal_fixture(AgentKind::Claude, "claude-question-multi-review.txt");
    assert!(doc.permission_prompt.is_none());
    assert!(!person_texts(&doc).contains("Gear ✔"));

    let question = trailing_question(&doc);
    assert_eq!(question.title, "Review your answers");
    assert_eq!(
        tab_states(question),
        vec![("Tide time", true), ("Weather", true), ("Gear", true)]
    );
    assert!(!question.allow_free_text);
    let labels: Vec<&str> = question.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(labels, vec!["Submit answers", "Cancel"]);
    assert_eq!(question.cursor, None, "a review is not a question");
    let review: Vec<(&str, &str)> = question
        .review
        .iter()
        .map(|a| (a.question.as_str(), a.answer.as_str()))
        .collect();
    assert_eq!(
        review,
        vec![("Tide time", "Evening"), ("Weather", "Clear"), ("Gear", "Camera")]
    );
}

#[test]
fn multi_question_review_with_unknown_rows_keeps_options_without_answers() {
    let screen = "\
❯ Ask me three things.
──────────────────────────────────────────────────────────
  Ask  Tide time ✔   Weather ✔   Submit

  Tide time:  Evening
  Gear:       Camera

  ❯ 1. Submit answers
    2. Cancel

  ↑/↓ to navigate · ←/→ to switch · Enter to select · Esc to cancel";
    let doc = build_from_screen(AgentKind::Claude, screen);
    let question = trailing_question(&doc);
    assert_eq!(question.title, "Review your answers");
    assert_eq!(question.options.len(), 2);
    assert!(
        question.review.is_empty(),
        "rows that do not match the tabs give no answers"
    );
    assert_eq!(question.cursor, None);
    assert_eq!(tab_states(question), vec![("Tide time", true), ("Weather", true)]);
}

#[test]
fn a_multi_select_tab_is_a_usable_card_and_an_unanswered_review_stays_on_fallback_card() {
    let multi_select = "\
❯ Ask me which animals to log.
──────────────────────────────────────────────────────────
  Ask  Animals   Weather   Submit

  Which animals to log?
  ❯ 1. [ ] Crabs
           Log crab sightings
    2. [ ] Snails
           Log snail sightings
    3. [ ] Starfish
           Log starfish sightings
    4. [ ] Type something else
       Next

  ↑/↓ to navigate · ←/→ to switch · Space to toggle · Esc to cancel";
    let unanswered_review = "\
❯ Ask me two things.
──────────────────────────────────────────────────────────
  Ask  Tide time ✔   Weather   Submit

  Tide time:  Evening

  ❯ 1. Submit answers
    2. Cancel

  ↑/↓ to navigate · ←/→ to switch · Enter to select · Esc to cancel";
    let multi_doc = build_from_screen(AgentKind::Claude, multi_select);
    assert_eq!(multi_doc.permission_prompt, None);
    let question = trailing_question(&multi_doc);
    assert_eq!(question.title, "Which animals to log?");
    let labels: Vec<_> = question.options.iter().map(|option| option.label.as_str()).collect();
    assert_eq!(labels, ["Crabs", "Snails", "Starfish"]);
    assert!(question.multi_select && question.options.iter().all(|option| !option.selected));
    assert_eq!(tab_states(question), [("Animals", false), ("Weather", false)]);
    assert!(!person_texts(&multi_doc).contains("Animals   Weather"));

    let review_doc = build_from_screen(AgentKind::Claude, unanswered_review);
    let question = trailing_question(&review_doc);
    assert!(
        question.options.is_empty(),
        "unanswered review must stay on the fallback card: {question:?}"
    );
    assert_eq!(question.cursor, None);
    let prompt = question.prompt.as_deref().expect("fallback prompt");
    assert!(
        prompt.contains("Weather   Submit"),
        "fallback keeps the tab bar: {prompt:?}"
    );
    assert!(!person_texts(&review_doc).contains("Weather   Submit"));
}

#[test]
fn negative_person_message_matching_multi_question_header_is_kept() {
    let idle_screen = "\
❯ Call AskUserQuestion with header:
  Ask  Tide time   Weather   Submit

● Understood.
──────────────────────────────────────────────────────────
❯ 
──────────────────────────────────────────────────────────
  ? for shortcuts";
    let idle_doc = build_from_screen(AgentKind::Claude, idle_screen);
    let idle_person: String = idle_doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Person(nodes) => Some(collect_nodes_text(nodes)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        idle_person.contains("Ask  Tide time   Weather   Submit"),
        "person text matching tab header syntax must be kept when no multi-question form is open: {idle_person:?}"
    );

    let single_q_screen = "\
❯ Ask  Tide time   Weather   Submit
  Ask · Tide zone

  Which tide zone should we survey first?
  ❯ 1. High
    2. Mid
    3. Type something else

  Enter to select · ↑/↓ to navigate · Esc to cancel";
    let single_doc = build_from_screen(AgentKind::Claude, single_q_screen);
    let single_person: String = single_doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Person(nodes) => Some(collect_nodes_text(nodes)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        single_person.contains("Ask  Tide time   Weather   Submit"),
        "person text must be kept above a single-question form without tab-switch footer: {single_person:?}"
    );
}

#[test]
fn real_codex_model_and_effort_pickers_classify_as_agent_overlay_without_leaking() {
    for (fixture, expected_title) in [
        ("codex-model-picker-open.txt", "Select Model and Effort"),
        ("codex-effort-picker-open.txt", "Select Reasoning Level for GPT-6-Luna"),
    ] {
        let doc = build_from_terminal_fixture(AgentKind::Codex, fixture);
        let prompt = doc
            .permission_prompt
            .as_ref()
            .unwrap_or_else(|| panic!("{fixture} must produce an AgentOverlay prompt"));
        assert_eq!(prompt.kind, PermissionPromptKind::AgentOverlay, "{fixture}");
        assert_eq!(prompt.title, expected_title, "{fixture}");
        assert!(
            prompt.options.is_empty(),
            "{fixture} overlay must have no clickable options"
        );
        assert!(prompt.code.is_none(), "{fixture} overlay must have no raw code box");

        let all_text: String = doc
            .blocks
            .iter()
            .map(|b| collect_block_text(&b.body))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !all_text.contains(expected_title),
            "{fixture} title must not leak into prose: {all_text}"
        );
        assert!(
            !all_text.contains("esc back"),
            "{fixture} key legend must not leak into prose: {all_text}"
        );
    }

    // Negative test: numbered list plus prose mentioning `enter select · esc back`
    // inside a normal idle Codex answer must stay prose and must not open an overlay.
    let negative_screen = "\
› Explain keyboard shortcuts for pickers.

• Common picker shortcuts include:
  1. First item in a list
  2. Second item in a list
  The footer reads enter select · esc back when a picker is open.

›
  GPT-6.2-Sol default · /home/demo/tide-pool
  ← for agents · ? for shortcuts";
    let neg_doc = build_from_screen(AgentKind::Codex, negative_screen);
    assert!(
        neg_doc.permission_prompt.is_none(),
        "ordinary idle prose mentioning picker footer must not trigger AgentOverlay"
    );
    let neg_text: String = neg_doc
        .blocks
        .iter()
        .map(|b| collect_block_text(&b.body))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        neg_text.contains("enter select · esc back"),
        "ordinary prose mentioning picker footer must be kept: {neg_text}"
    );

    // Negative test: an agent reply ending with a bullet heading, a cursor-marked
    // numbered list, and a prose line mentioning `enter` and `esc back` (or even
    // quoting `enter select · esc back`) must stay prose and not open an overlay.
    let trailing_prose_screen = "\
› Show how a picker list looks.

• Example picker layout:
› 1. First option
  2. Second option
  Press enter to select and esc back to return to the previous list.";
    let trailing_prose_doc = build_from_screen(AgentKind::Codex, trailing_prose_screen);
    assert_ne!(
        trailing_prose_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::AgentOverlay),
        "agent prose ending with a numbered list and enter/esc-back sentence must not open an AgentOverlay"
    );
    let trailing_prose_text: String = trailing_prose_doc
        .blocks
        .iter()
        .map(|b| collect_block_text(&b.body))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        trailing_prose_text.contains("Press enter to select and esc back"),
        "trailing picker-like prose must be kept: {trailing_prose_text}"
    );

    let quoted_footer_screen = "\
› Quote the picker footer.

• Example picker layout:
› 1. First option
  2. Second option
  enter select · esc back";
    let quoted_footer_doc = build_from_screen(AgentKind::Codex, quoted_footer_screen);
    assert_ne!(
        quoted_footer_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::AgentOverlay),
        "agent reply with bullet heading and quoted picker footer must not open an AgentOverlay"
    );
    let quoted_footer_text: String = quoted_footer_doc
        .blocks
        .iter()
        .map(|b| collect_block_text(&b.body))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        quoted_footer_text.contains("enter select · esc back"),
        "quoted picker footer in agent prose must be kept: {quoted_footer_text}"
    );
}

#[test]
fn real_claude_plan_approval_parses_as_plan_markdown_with_real_options() {
    let doc = build_from_terminal_fixture(AgentKind::Claude, "claude-perm-plan-approval.txt");
    let prompt = doc.permission_prompt.as_ref().expect("plan approval prompt must parse");
    assert_eq!(prompt.kind, PermissionPromptKind::Plan);
    assert_eq!(prompt.title, "Would you like to proceed?");
    assert_eq!(prompt.target, None);
    assert_eq!(prompt.description, None);
    assert!(prompt.fields.is_empty());

    let code = prompt.code.as_ref().expect("plan markdown body");
    assert_eq!(code.language.as_deref(), Some("markdown"));
    assert!(code.text.contains("# Plan: Add Station D to notes.txt"));
    assert!(code.text.contains("## Context"));
    assert!(code.text.contains("## Steps"));
    assert!(code.text.contains("`notes.txt`"));
    assert!(!code.text.contains('╌'), "dashed rules must be stripped from plan body");
    assert!(
        !code.text.contains("Ready to code?"),
        "plan header chrome must not stay inside the plan body"
    );

    assert_eq!(prompt.options.len(), 3);
    assert_eq!(prompt.options[0].key, "1");
    assert_eq!(prompt.options[0].label, "Yes, and use auto mode");
    assert_eq!(prompt.options[1].key, "2");
    assert_eq!(prompt.options[1].label, "Yes, manually approve edits");
    assert_eq!(prompt.options[2].key, "3");
    assert_eq!(prompt.options[2].label, "Tell Claude what to change");
    assert_eq!(prompt.default_option, Some(0));
}

#[test]
fn real_claude_webfetch_permission_parses_fields_and_strips_key_hint_chrome() {
    let doc = build_from_terminal_fixture(AgentKind::Claude, "claude-perm-webfetch.txt");
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("webfetch permission prompt must parse");
    assert_eq!(prompt.kind, PermissionPromptKind::Tool);
    assert_eq!(prompt.target.as_deref(), Some("Fetch"));
    assert_eq!(prompt.title, "Do you want to allow Claude to fetch this content?");
    assert_eq!(
        prompt.description.as_deref(),
        Some("Claude wants to fetch content from example.com")
    );
    assert!(
        prompt.code.is_none(),
        "webfetch should render url and prompt as fields rather than a monospace code box"
    );
    assert_eq!(prompt.fields.len(), 2);
    assert_eq!(prompt.fields[0].label, "url");
    assert_eq!(prompt.fields[0].value, "https://example.com/");
    assert_eq!(prompt.fields[1].label, "prompt");
    assert_eq!(
        prompt.fields[1].value,
        "What is the title of this page? Reply with the title only."
    );
    assert!(!prompt.title.contains("ctrl+x"));
    assert!(
        !prompt
            .target
            .as_deref()
            .unwrap_or_default()
            .contains("ctrl+x r to report")
    );
    assert_eq!(prompt.options.len(), 3);
    assert_eq!(prompt.options[0].label, "Yes");
    assert_eq!(prompt.options[1].label, "Yes, and don't ask again for example.com");
    assert_eq!(prompt.options[2].label, "No, and tell Claude what to do differently");
}

#[test]
fn negative_command_containing_key_hint_text_stays_intact() {
    let screen = "\
❯ Echo a hint string.
● Running bash.
──────────────────────────────────────────────────────────
 Bash command
 Print a literal key hint

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 echo \"status    ctrl+x r to report unwanted prompt\"
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, screen);
    let prompt = doc.permission_prompt.as_ref().expect("command prompt");
    let code = prompt.code.as_ref().expect("command code");
    assert_eq!(
        code.text, "echo \"status    ctrl+x r to report unwanted prompt\"",
        "literal key-hint text inside a command must never be stripped"
    );
}

#[test]
fn hostile_bash_command_with_plan_phrases_stays_exact_command_card() {
    let desc_and_cmd_screen = "\
❯ Print plan text.
● Running bash.
──────────────────────────────────────────────────────────
 Bash command
 Ready to code?

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 printf '%s\\n' \"Here is Claude's plan:\" \"# **keep** raw\"
    --flag-kept-on-own-line
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, desc_and_cmd_screen);
    let prompt = doc.permission_prompt.as_ref().expect("command prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.target.as_deref(), Some("Bash command"));
    assert_eq!(prompt.description.as_deref(), Some("Ready to code?"));
    let code = prompt.code.as_ref().expect("command code");
    assert_eq!(code.language.as_deref(), Some("bash"));
    assert_eq!(
        code.text,
        "printf '%s\\n' \"Here is Claude's plan:\" \"# **keep** raw\"\n   --flag-kept-on-own-line"
    );

    let no_rules_screen = "\
❯ Show plan file.
● Running bash.
──────────────────────────────────────────────────────────
 Bash command

  cat plan.md
  Show the plan file

 Do you want to proceed?
❯ 1. Yes
  2. No

Esc to cancel";

    let no_rules_doc = build_from_screen(AgentKind::Claude, no_rules_screen);
    let no_rules_prompt = no_rules_doc.permission_prompt.as_ref().expect("command prompt");
    assert_eq!(no_rules_prompt.kind, PermissionPromptKind::Command);
    let no_rules_code = no_rules_prompt.code.as_ref().expect("command code");
    assert_eq!(no_rules_code.language.as_deref(), Some("bash"));
    assert_eq!(no_rules_code.text, "cat plan.md");
}

#[test]
fn hostile_edit_diff_containing_plan_phrases_stays_exact_diff_card() {
    let screen = "\
❯ Update notes.md.
● Editing notes.md.
──────────────────────────────────────────────────────────
 Edit file
 notes.md

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 1  # Notes
 2 +Ready to code?
 3 +Here is Claude's plan:
 4 +Would you like to proceed?
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to make this edit to notes.md?
 ❯ 1. Yes
   2. Yes, allow all edits during this session
   3. No

 Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, screen);
    let prompt = doc.permission_prompt.as_ref().expect("edit prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(prompt.target.as_deref(), Some("notes.md"));
    let code = prompt.code.as_ref().expect("diff code");
    assert_eq!(code.language.as_deref(), Some("diff"));
    assert!(code.text.contains("2 +Ready to code?"));
    assert!(code.text.contains("3 +Here is Claude's plan:"));
    assert!(code.text.contains("4 +Would you like to proceed?"));
}

#[test]
fn hostile_bash_heredoc_with_option_like_lines_and_plan_chrome_stays_exact_command_card() {
    let screen = "\
❯ Write a test fixture.
● Running bash.
──────────────────────────────────────────────────────────
 Bash command
 Write a mock prompt fixture

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 cat <<'EOF' > mock.txt
 Ready to code?
 Here is Claude's plan:
 ❯ 1. Yes, and use auto mode
   2. Yes, manually approve edits
   3. Tell Claude what to change
 Would you like to proceed?
 EOF
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to proceed?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, screen);
    let prompt = doc.permission_prompt.as_ref().expect("command prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.target.as_deref(), Some("Bash command"));
    assert_eq!(prompt.title, "Do you want to proceed?");
    assert_eq!(prompt.options.len(), 2);
    assert_eq!(prompt.options[0].label, "Yes");
    assert_eq!(prompt.options[1].label, "No");
    let code = prompt.code.as_ref().expect("command code");
    assert_eq!(code.language.as_deref(), Some("bash"));
    assert!(code.text.contains("cat <<'EOF' > mock.txt"));
    assert!(code.text.contains("Ready to code?"));
    assert!(code.text.contains("Here is Claude's plan:"));
    assert!(code.text.contains("❯ 1. Yes, and use auto mode"));
    assert!(code.text.contains("2. Yes, manually approve edits"));
    assert!(code.text.contains("EOF"));
}

#[test]
fn negative_non_webfetch_tool_with_key_value_payload_stays_verbatim_code() {
    let other_tool_screen = "\
❯ Call MCP tool.
● Calling MCP tool.
──────────────────────────────────────────────────────────
 MCP tool
 Send request configuration

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 url: https://example.com/
 prompt: keep exact lines
   nested: true
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to allow this tool call?
 ❯ 1. Yes
   2. No

 Enter to confirm · Esc to cancel";

    let doc = build_from_screen(AgentKind::Claude, other_tool_screen);
    let prompt = doc.permission_prompt.as_ref().expect("tool prompt");
    assert_eq!(prompt.kind, PermissionPromptKind::Tool);
    assert!(
        prompt.fields.is_empty(),
        "non-WebFetch tool payload must not be rewritten into structured fields: {:?}",
        prompt.fields
    );
    let code = prompt.code.as_ref().expect("verbatim tool payload");
    assert_eq!(
        code.text,
        "url: https://example.com/\nprompt: keep exact lines\n  nested: true"
    );

    let non_field_fetch_screen = "\
❯ Fetch raw payload.
● Fetching.
──────────────────────────────────────────────────────────
 Fetch
 Claude wants to fetch content from example.com

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 GET /index.html HTTP/1.1
 Host: example.com
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to allow Claude to fetch this content?
 ❯ 1. Yes
   2. No

 Enter to confirm · Esc to cancel";

    let fetch_doc = build_from_screen(AgentKind::Claude, non_field_fetch_screen);
    let fetch_prompt = fetch_doc.permission_prompt.as_ref().expect("fetch prompt");
    assert!(fetch_prompt.fields.is_empty());
    let fetch_code = fetch_prompt.code.as_ref().expect("verbatim fetch payload");
    assert_eq!(fetch_code.text, "GET /index.html HTTP/1.1\nHost: example.com");
}

#[test]
fn negative_header_key_hint_never_strips_prose_or_edit_filename() {
    let edit_screen = "\
❯ Edit tricky filename.
● Updating file.
──────────────────────────────────────────────────────────
 Edit file    ctrl+x r to report unwanted prompt
 notes    ctrl+x r to report unwanted prompt.txt

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 1 +line
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to make this edit to notes?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let edit_doc = build_from_screen(AgentKind::Claude, edit_screen);
    let edit_prompt = edit_doc.permission_prompt.as_ref().expect("edit prompt");
    assert_eq!(edit_prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(
        edit_prompt.target.as_deref(),
        Some("notes    ctrl+x r to report unwanted prompt.txt"),
        "edit target filename must never have key-hint-like text stripped"
    );

    let tool_screen = "\
❯ Run tool.
● Running tool.
──────────────────────────────────────────────────────────
 MyTool    notes to edit

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 payload
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to allow this tool call?
 ❯ 1. Yes
   2. No

 Esc to cancel";

    let tool_doc = build_from_screen(AgentKind::Claude, tool_screen);
    let tool_prompt = tool_doc.permission_prompt.as_ref().expect("tool prompt");
    assert_eq!(
        tool_prompt.target.as_deref(),
        Some("MyTool    notes to edit"),
        "non-key-prefixed header text must never be stripped as a key hint"
    );
}

#[test]
fn negative_multi_question_header_keeps_prose_and_lines_above_border() {
    let prose_above_form = "\
❯ Ask me a question.
● Ask the user to click Submit
────────────────────────────────────────────
  Ask · Tide zone

  Which tide zone should we survey first?
  ❯ 1. High
    2. Low
    3. Type something else

  ↑/↓ to navigate · ←/→ to switch · Enter to select · Esc to cancel";

    let prose_doc = build_from_screen(AgentKind::Claude, prose_above_form);
    let agent_text: String = prose_doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Agent(nodes) => Some(collect_nodes_text(nodes)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        agent_text.contains("Ask the user to click Submit"),
        "ordinary prose matching Ask...Submit must be kept in the agent bubble: {agent_text:?}"
    );
    let q = prose_doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Question(q) => Some(q),
            _ => None,
        })
        .expect("single-question form should still parse");
    assert_eq!(q.options.len(), 2);

    let header_above_border = "\
❯ Remember this tab layout:
  Ask  Tide time   Weather   Submit
────────────────────────────────────────────
  Ask  Zone   Gear   Submit

  Which zone?
  ❯ 1. High
    2. Low
    3. Type something else

  ↑/↓ to navigate · ←/→ to switch · Enter to select · Esc to cancel";

    let border_doc = build_from_screen(AgentKind::Claude, header_above_border);
    let person_text: String = border_doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::Person(nodes) => Some(collect_nodes_text(nodes)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        person_text.contains("Ask  Tide time   Weather   Submit"),
        "person line above the form border must never be swallowed into the question card: {person_text:?}"
    );
    let multi_q = border_doc
        .blocks
        .iter()
        .find_map(|b| match &b.body {
            BlockBody::Question(q) => Some(q),
            _ => None,
        })
        .expect("multi-question form below border must still parse");
    assert_eq!(multi_q.title, "Which zone?");
    assert_eq!(tab_states(multi_q), vec![("Zone", false), ("Gear", false)]);
    assert_eq!(multi_q.options.len(), 2);
}

#[test]
fn real_claude_mq_recordings_prove_cursor_selection_and_active_tab_and_preserve_main_fixtures() {
    // 1. Every new real recording from Claude Code v2.1.340 proves exact cursor row and active tab.
    struct MqCase<'a> {
        fixture: &'a str,
        active_tab: usize,
        selected_idx: usize,
        tabs: &'a [(&'a str, bool)],
    }
    let cases = [
        MqCase {
            fixture: "claude-question-mq-open.txt",
            active_tab: 0,
            selected_idx: 0,
            tabs: &[("Tide time", false), ("Weather", false)],
        },
        MqCase {
            fixture: "claude-question-mq-tab2.txt",
            active_tab: 1,
            selected_idx: 0,
            tabs: &[("Tide time", true), ("Weather", false)],
        },
        MqCase {
            fixture: "claude-question-mq-after-left.txt",
            active_tab: 0,
            selected_idx: 0,
            tabs: &[("Tide time", true), ("Weather", false)],
        },
        MqCase {
            fixture: "claude-question-mq-down-tab1.txt",
            active_tab: 0,
            selected_idx: 1,
            tabs: &[("Tide time", true), ("Weather", false)],
        },
        MqCase {
            fixture: "claude-question-mq-review.txt",
            active_tab: 2,
            selected_idx: 0,
            tabs: &[("Tide time", true), ("Weather", true)],
        },
    ];

    for case in &cases {
        let doc = build_from_terminal_fixture(AgentKind::Claude, case.fixture);
        let q = trailing_question(&doc);
        assert_eq!(tab_states(q), case.tabs, "{}: tab states", case.fixture);
        assert_eq!(q.active_tab, Some(case.active_tab), "{}: active_tab", case.fixture);
        let selected: Vec<usize> = q
            .options
            .iter()
            .enumerate()
            .filter_map(|(i, o)| o.selected.then_some(i))
            .collect();
        assert_eq!(
            selected,
            vec![case.selected_idx],
            "{}: selected option must equal terminal cursor row",
            case.fixture
        );
        let is_review = case.active_tab == case.tabs.len();
        assert_eq!(q.cursor, (!is_review).then_some(case.selected_idx), "{}", case.fixture);
    }

    // 2. Negative: two cursors on review screen -> uncertain -> NO option selected.
    let review_raw = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/terminal/claude-question-mq-review.txt"),
    )
    .expect("read claude-question-mq-review.txt")
    .replace("\\x1b", "\x1b")
    .replace("\\x20", " ");
    let double_cursor = review_raw.replace(
        "  \x1b[38;2;153;153;153m2. \x1b[39mCancel",
        "\x1b[38;2;177;185;249m❯\x1b[39m \x1b[38;2;153;153;153m2. \x1b[39mCancel",
    );
    let double_doc = build_from_screen(AgentKind::Claude, &double_cursor);
    let double_q = trailing_question(&double_doc);
    assert!(
        double_q.options.iter().all(|o| !o.selected),
        "ambiguous double cursor must yield no selected option"
    );

    // 3. Differential check against main's existing question fixtures: every fixture keeps
    //    its exact form kind and option count.
    for (fixture, expect_options, expect_review) in [
        ("q1-single-two-options.txt", 2usize, false),
        ("q2-single-four-options.txt", 4, false),
        ("q3-multi-select.txt", 4, false),
        ("q4-two-questions.txt", 2, false),
        ("q7-review.txt", 2, true),
        ("q8-answered-tab.txt", 2, false),
        ("claude-question-ask-open.txt", 3, false),
        ("claude-question-multi-open.txt", 2, false),
        ("claude-question-multi-next.txt", 2, false),
        ("claude-question-multi-review.txt", 2, true),
    ] {
        let doc = build_from_terminal_fixture(AgentKind::Claude, fixture);
        let q = trailing_question(&doc);
        assert_eq!(q.options.len(), expect_options, "{fixture}: option count changed");
        assert_eq!(!q.review.is_empty(), expect_review, "{fixture}: review flag changed");
    }
}

#[test]
fn real_codex_permission_separates_environment_and_reason_from_command() {
    let doc = build_from_terminal_fixture(AgentKind::Codex, "codex-perm-command-open.txt");
    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("codex permission prompt must be parsed");
    assert_eq!(prompt.kind, PermissionPromptKind::Command);
    assert_eq!(prompt.title, "Would you like to run the following command?");
    assert_eq!(prompt.environment.as_deref(), Some("local"));
    assert_eq!(
        prompt.description.as_deref(),
        Some("Do you want to allow writing scratch.txt with the requested text? The current workspace is read-only.")
    );
    let code = prompt.code.as_ref().expect("command code box");
    assert_eq!(code.text, "echo \"low tide\" > scratch.txt");
    assert!(!code.text.contains("Environment:"));
    assert!(!code.text.contains("Reason:"));
    assert_eq!(prompt.options.len(), 3);

    // The in-progress `• Running echo "low tide" > scratch.txt` above the prompt
    // must be parsed as a ToolRun row rather than leaked agent prose.
    let tool_names: Vec<&str> = doc
        .blocks
        .iter()
        .filter_map(|b| match &b.body {
            BlockBody::ToolRun(calls) => Some(calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(
        tool_names.contains(&"Running"),
        "real Codex `• Running ...` must be parsed as a tool row: {tool_names:?}"
    );

    // Negative test: a command that itself prints `Environment: local` or `Reason: ...`
    // must stay verbatim inside the command box.
    let literal_cmd_screen = "\
› Print labels.
• I will print both labels.
  Would you like to run the following command?

  $ printf 'Environment: local\\nReason: test\\n'

› 1. Yes, proceed (y)
  2. No, and tell Codex what to do differently (esc)

  Press enter to confirm or esc to cancel";
    let literal_doc = build_from_screen(AgentKind::Codex, literal_cmd_screen);
    let literal_prompt = literal_doc.permission_prompt.as_ref().expect("literal command prompt");
    assert_eq!(literal_prompt.environment, None);
    assert_eq!(literal_prompt.description, None);
    assert_eq!(
        literal_prompt.code.as_ref().map(|c| c.text.as_str()),
        Some("printf 'Environment: local\\nReason: test\\n'")
    );

    // Negative test: an Edit permission prompt whose diff starts with unchanged
    // YAML/config context lines `Environment:` and `Reason:` (no `$ ` command line)
    // must keep those lines verbatim inside the diff box.
    let yaml_edit_screen = "\
› Update the sync timeout.
• Updating config.yaml.

  Would you like to make the following edits?

  Environment: production
  Reason: nightly-sync
  -timeout: 10
  +timeout: 30

› 1. Yes, proceed
  2. No, and tell Codex what to do differently

  Press enter to confirm or esc to cancel";
    let yaml_doc = build_from_screen(AgentKind::Codex, yaml_edit_screen);
    let yaml_prompt = yaml_doc.permission_prompt.as_ref().expect("yaml edit prompt");
    assert_eq!(yaml_prompt.kind, PermissionPromptKind::Edit);
    assert_eq!(yaml_prompt.environment, None);
    assert_eq!(yaml_prompt.description, None);
    let yaml_code = yaml_prompt.code.as_ref().expect("yaml diff code");
    assert!(
        yaml_code.text.contains("Environment: production") && yaml_code.text.contains("Reason: nightly-sync"),
        "unchanged diff context lines starting with Environment:/Reason: must stay in the diff: {:?}",
        yaml_code.text
    );
}

#[test]
fn real_claude_rewind_overlay_classifies_as_agent_overlay_without_leaking() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join("claude-rewind-overlay.txt");
    let raw = fs::read_to_string(&path).expect("rewind fixture should exist");
    let lines: Vec<String> = raw.lines().map(|l| l.replace("\\x1b", "\x1b")).collect();
    let input = TerminalLines::from_raw_lines(0, &lines);
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.has_conversation_form);

    let prompt = doc
        .permission_prompt
        .as_ref()
        .expect("Rewind overlay must produce a prompt card");
    assert_eq!(prompt.kind, PermissionPromptKind::AgentOverlay);
    assert_eq!(prompt.title, "Rewind");
    assert!(prompt.options.is_empty());

    for block in &doc.blocks {
        let rendered = format!("{block:?}");
        assert!(
            !rendered.contains("Restore the code and/or conversation")
                && !rendered.contains("Enter to continue · Esc to cancel"),
            "Rewind overlay body must stay out of conversation blocks: {rendered}"
        );
    }
}

#[test]
fn differential_claude_permission_and_overlay_classifications_preserve_main_behavior() {
    let fixture_expectations: &[(&str, Option<PermissionPromptKind>, Option<&str>)] = &[
        (
            "c27-claude-perm-bash-open.txt",
            Some(PermissionPromptKind::Command),
            Some("Do you want to proceed?"),
        ),
        ("c28-claude-perm-edit-open.txt", Some(PermissionPromptKind::Edit), None),
        (
            "claude-perm-webfetch.txt",
            Some(PermissionPromptKind::Tool),
            Some("Do you want to allow Claude to fetch this content?"),
        ),
        (
            "claude-perm-plan-approval.txt",
            Some(PermissionPromptKind::Plan),
            Some("Would you like to proceed?"),
        ),
        (
            "claude-model-confirm-dialog.txt",
            Some(PermissionPromptKind::Tool),
            Some("Switch model?"),
        ),
        (
            "claude-model-picker-open.txt",
            Some(PermissionPromptKind::AgentOverlay),
            Some("Select model"),
        ),
        (
            "claude-model-picker-expanded.txt",
            Some(PermissionPromptKind::AgentOverlay),
            Some("Select model"),
        ),
        (
            "claude-status-overlay.txt",
            Some(PermissionPromptKind::AgentOverlay),
            Some("Settings"),
        ),
        (
            "claude-rewind-overlay.txt",
            Some(PermissionPromptKind::AgentOverlay),
            Some("Rewind"),
        ),
        ("claude-question-ask-open.txt", None, None),
        ("claude-question-multi-open.txt", None, None),
        ("claude-question-multi-review.txt", None, None),
    ];

    for (file, expected_kind, expected_title) in fixture_expectations {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("terminal")
            .join(file);
        let raw = fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {file}: {e}"));
        let lines: Vec<String> = raw.lines().map(|l| l.replace("\\x1b", "\x1b")).collect();
        let input = TerminalLines::from_raw_lines(0, &lines);
        let doc = build(AgentKind::Claude, &input, None);
        assert_eq!(doc.validate(), Ok(()), "{file} must validate");
        assert_eq!(
            doc.permission_prompt.as_ref().map(|p| p.kind),
            *expected_kind,
            "{file}: permission_prompt kind changed"
        );
        if let Some(title) = expected_title {
            assert_eq!(
                doc.permission_prompt.as_ref().map(|p| p.title.as_str()),
                Some(*title),
                "{file}: permission_prompt title changed"
            );
        }
    }

    // Negative differential case: a prompt with `Enter to continue · Esc to cancel`
    // that lacks a horizontal border above its title OR has a question title (`?`)
    // must NOT be classified as AgentOverlay.
    let unbordered = "\
❯ Run something.
● Waiting on confirmation.
  Proceed with deletion
  ❯ (confirm)
  ↑/↓ to navigate · Enter to continue · Esc to cancel";
    let unbordered_doc = build_from_screen(AgentKind::Claude, unbordered);
    assert_eq!(
        unbordered_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::Unknown),
        "unbordered Enter to continue prompt must stay Unknown"
    );

    let question_titled = "\
❯ Run something.
● Waiting on confirmation.
──────────────────────────────────────────────────────────
  Continue with destructive reset?
  ❯ (confirm)
  ↑/↓ to navigate · Enter to continue · Esc to cancel";
    let question_doc = build_from_screen(AgentKind::Claude, question_titled);
    assert_eq!(
        question_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::Unknown),
        "question-titled Enter to continue prompt must stay Unknown"
    );
}
