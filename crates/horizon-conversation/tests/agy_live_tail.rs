//! Agy 1.6.1 working tail rows stay out of the reply and keep Conversation
//! active while the paired composer shows `esc to cancel` (CONV-147).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Node, PermissionPromptKind,
    extract_model_info,
};

fn lines(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(0, screen.lines())
}

fn read(screen: &str) -> ConversationDocument {
    build(AgentKind::Agy, &lines(screen), None)
}

fn node_text(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                out.extend(inlines.iter().map(|inline| inline.text.as_str()));
                out.push('\n');
            }
            Node::Code { text, .. } => {
                out.push_str(text);
                out.push('\n');
            }
            Node::Quote(children) => out.push_str(&node_text(children)),
            Node::List { items, .. } => {
                for item in items {
                    out.push_str(&node_text(&item.nodes));
                }
            }
            Node::Table { .. } | Node::Embed(_) => {}
        }
    }
    out
}

fn agent_text(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(node_text(nodes)),
            _ => None,
        })
        .collect()
}

fn tool_names(doc: &ConversationDocument) -> Vec<String> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls.iter().map(|call| call.name.clone())),
            _ => None,
        })
        .flatten()
        .collect()
}

const WORKING_SCREEN: &str = "\
> Check notifications
○ Thought for 13.7s (Inspecting repository state)
● Ran 17 commands (+9 · rg -n notif)
● Running (gh issue list --repo example/app)
⢸ Running command...
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
esc to cancel";

const TIP_AND_QUEUE_SCREEN: &str = "\
> Check notifications
● Ran 1 command (git status)

⣷ Running command...
  └ Tip: Use /settings to configure your environment.
▸ '/tmp/panel-files/node-
d195d36bd79da7df853b78f0b539b75f/
panel-shot.png' (alt+m to send immediately)
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
esc to cancel";

#[test]
fn agy_working_composer_with_esc_to_cancel_stays_in_conversation() {
    let doc = read(WORKING_SCREEN);
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.permission_prompt, None);
    assert_eq!(tool_names(&doc), ["Ran", "Running"]);
    assert_eq!(doc.status.as_ref().map(|s| s.text.as_str()), Some("Running command..."));
    let prose = agent_text(&doc);
    assert!(!prose.contains("Running command"), "{prose:?}");
    assert!(!prose.contains("esc to cancel"), "{prose:?}");
}

#[test]
fn agy_status_tip_and_queued_message_stay_out_of_agent_reply() {
    let doc = read(TIP_AND_QUEUE_SCREEN);
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.permission_prompt, None);
    assert_eq!(tool_names(&doc), ["Ran"]);
    assert_eq!(doc.status.as_ref().map(|s| s.text.as_str()), Some("Running command..."));
    assert_eq!(
        doc.queued_previews,
        ["'/tmp/panel-files/node-d195d36bd79da7df853b78f0b539b75f/panel-shot.png'"]
    );
    let prose = agent_text(&doc);
    assert!(!prose.contains("Running command"), "{prose:?}");
    assert!(!prose.contains("Tip:"), "{prose:?}");
    assert!(!prose.contains("panel-files"), "{prose:?}");
    assert!(!prose.contains("alt+m"), "{prose:?}");
}

#[test]
fn agy_split_shimmer_and_multiple_queued_entries_are_parsed_cleanly() {
    let screen = "\
> Check notifications
● Ran 1 command (git status)

⣷ Running comma nd...
  └ Tip: Use /settings to configure your environment.
    More detail on the tip line.
▸ First follow-up
  question (alt+m to send immediately)
▸ Second item (alt+m to send immediately)
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
esc to cancel";
    let doc = read(screen);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(
        doc.status.as_ref().map(|s| s.text.as_str()),
        Some("Running comma nd...")
    );
    assert_eq!(doc.queued_previews, ["First follow-up question", "Second item"]);
    let prose = agent_text(&doc);
    assert!(!prose.contains("Tip:"), "{prose:?}");
    assert!(!prose.contains("More detail"), "{prose:?}");
    assert!(!prose.contains("alt+m"), "{prose:?}");
}

#[test]
fn agy_live_tail_with_no_tip_and_queued_only_still_separates_rows() {
    let status_and_queue = "\
> Check notifications
● Ran 1 command (git status)
⣷ Running command...
▸ Next message (alt+m to send immediately)
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
esc to cancel";
    let doc = read(status_and_queue);
    assert_eq!(doc.status.as_ref().map(|s| s.text.as_str()), Some("Running command..."));
    assert_eq!(doc.queued_previews, ["Next message"]);
    assert!(agent_text(&doc).is_empty());

    let queue_only = "\
> Check notifications
● Ran 1 command (git status)

  Checking files now.
▸ Next message (alt+m to send immediately)
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
esc to cancel";
    let doc = read(queue_only);
    assert_eq!(doc.queued_previews, ["Next message"]);
    assert!(agent_text(&doc).contains("Checking files now."));
    assert!(!agent_text(&doc).contains("Next message"));
}

#[test]
fn agy_counterexamples_stay_guarded_or_visible_in_prose() {
    let unboxed_prompt = "\
> Deploy change
● Waiting for approval.
Proceed with deployment?
esc to cancel";
    let prompt_doc = read(unboxed_prompt);
    assert_eq!(
        prompt_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::Unknown)
    );

    let options_in_rules = "\
> Deploy change
● Waiting for approval.
──────────────────────────────────────────────────────────────────────
> 1. Approve
  2. Deny
──────────────────────────────────────────────────────────────────────
esc to cancel";
    let option_doc = read(options_in_rules);
    assert_eq!(
        option_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::Unknown)
    );

    let question_then_options_in_rules = "\
> Deploy change
● Waiting for approval.
──────────────────────────────────────────────────────────────────────
> Which target?
  1. Staging
  2. Production
──────────────────────────────────────────────────────────────────────
esc to cancel";
    let nested_doc = read(question_then_options_in_rules);
    assert_eq!(
        nested_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::Unknown)
    );

    let nav_footer = "\
> Deploy change
● Waiting for approval.
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
enter to select · esc to cancel";
    let nav_doc = read(nav_footer);
    assert_eq!(
        nav_doc.permission_prompt.as_ref().map(|p| p.kind),
        Some(PermissionPromptKind::Unknown)
    );

    let prose_examples = "\
> Explain tips
● Ran 1 command (cat notes.md)

  Here is an example:
  └ Tip: keep this example visible.
▸ Literal prose marker (alt+m to send immediately)
  More reply text after it.
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
? for shortcuts";
    let prose_doc = read(prose_examples);
    let prose = agent_text(&prose_doc);
    assert!(prose.contains("Tip: keep this example visible."), "{prose:?}");
    assert!(prose.contains("Literal prose marker"), "{prose:?}");
    assert!(prose_doc.queued_previews.is_empty(), "{prose_doc:?}");
}

/// Agy 1.6.2 with two messages in its queue: the footer names the queue and only
/// the last entry shows the key hint.
const QUEUED_FOOTER_SCREEN: &str = "\
> [k-01] Run the shell command sleep 25.
○ Thought for 5.4s (Running the command)
● Running (sleep 25) (ctrl+o to expand)
⣾ Running command... 4s
  └ Tip: Use @ to mention files and give the model more context.
▸ [k-02] Reply with the word
  green.
▸ [k-03] Reply with the word ok only. (alt+m to send immediately)
RULE
>
RULE
  Press up to edit queued messages                  Gemini Neon · high";

#[test]
fn agy_queue_footer_keeps_the_status_and_every_queued_message() {
    let doc = read(&QUEUED_FOOTER_SCREEN.replace("RULE", &"─".repeat(70)));
    assert_eq!(doc.validate(), Ok(()));
    assert!(doc.has_conversation_form);
    assert_eq!(doc.permission_prompt, None);
    assert_eq!(
        doc.status.as_ref().map(|s| s.text.as_str()),
        Some("Running command... 4s")
    );
    assert_eq!(
        doc.queued_previews,
        [
            "[k-02] Reply with the word green.",
            "[k-03] Reply with the word ok only."
        ]
    );
    assert_eq!(agent_text(&doc), "");
}

#[test]
fn agy_queue_reader_keeps_a_finished_turn_row_and_prose_out_of_the_queue() {
    for row in [
        "▸ Worked for 12s",
        "▸ Thought for 3s",
        "▸ Literal prose marker\n\n  More reply text.",
    ] {
        let screen = format!(
            "> Check notifications\n● Ran 1 command (git status)\n\n{row}\n\
             ▸ Next message (alt+m to send immediately)\n{rule}\n>\n{rule}\n  Press up to edit queued messages",
            rule = "─".repeat(70)
        );
        assert_eq!(read(&screen).queued_previews, ["Next message"], "{row:?}");
    }
}

#[test]
fn agy_live_tail_incremental_matches_full_build() {
    let finished_screen = "\
> Check notifications
● Ran 1 command (git status)

  All done.
──────────────────────────────────────────────────────────────────────
>
──────────────────────────────────────────────────────────────────────
? for shortcuts";
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Agy);
    let mut previous = None;
    let queued = QUEUED_FOOTER_SCREEN.replace("RULE", &"─".repeat(70));
    for screen in [WORKING_SCREEN, TIP_AND_QUEUE_SCREEN, &queued, finished_screen] {
        let input = lines(screen);
        let full = build(AgentKind::Agy, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert_eq!(full.permission_prompt, None);
        previous = Some(full);
    }
}

#[test]
fn agy_model_name_does_not_take_the_text_of_the_composer_footer() {
    let rule = "─".repeat(70);
    for hint in [
        "? for shortcuts",
        "esc to cancel",
        "Press up to edit queued messages",
        "press ↑ to edit queued messages",
    ] {
        let screen = format!(
            "> Hi\n\n  Hello.\n{rule}\n>\n{rule}\n  {hint}        auto · Gemini 4 Neon · high · 4 subagents · /agents · AI Credits"
        );
        let model = extract_model_info(AgentKind::Agy, &lines(&screen)).expect("model in the footer");
        assert_eq!(
            (model.model.as_str(), model.effort.as_deref()),
            ("Gemini 4 Neon", Some("high")),
            "{hint}"
        );
    }

    for narrow_footer in [
        "esc to cancel   4 subagents · /agents · AI Credits",
        "? for shortcuts   1 task(s) · /tasks · AI Credits: 100",
        "esc to cancel   1 subagent · /agents",
    ] {
        let screen = format!("> Hi\n\n  Hello.\n{rule}\n>\n{rule}\n{narrow_footer}");
        assert_eq!(
            extract_model_info(AgentKind::Agy, &lines(&screen)),
            None,
            "{narrow_footer}"
        );
    }
}
