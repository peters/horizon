//! Agy 1.6.2 while it works: the live thought, the task list, a message on its
//! way to the agent, the command list, and the tool rows.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const RULE: &str = "────────────────────────────────────────────────────────────";

fn read(rows: &str, footer: &str) -> ConversationDocument {
    let screen = format!("> Bygg et drivhus.\n\n{rows}\n{RULE}\n>\n{RULE}\n{footer}");
    let doc = build(AgentKind::Agy, &TerminalLines::from_raw_lines(0, screen.lines()), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

/// Each block with its tools as `name argument [preview]`.
fn blocks(doc: &ConversationDocument) -> Vec<String> {
    doc.blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(_) => "person".to_owned(),
            BlockBody::Agent(nodes) => format!("agent {nodes:?}"),
            BlockBody::ToolRun(calls) => calls
                .iter()
                .map(|call| format!("{} {} [{}]", call.name, call.argument, call.preview.join("/")))
                .collect::<Vec<_>>()
                .join(", "),
            BlockBody::Divider(label) => format!("divider {label}"),
            other => format!("other {other:?}"),
        })
        .collect()
}

fn status(doc: &ConversationDocument) -> Option<&str> {
    doc.status.as_ref().map(|status| status.text.as_str())
}

#[test]
fn a_live_thought_is_the_status() {
    let doc = read(
        "⣽ Command time is longer than the limit. Choose a plan with an extended timeo... 2s",
        "esc to cancel",
    );
    assert_eq!(blocks(&doc), ["person"]);
    assert!(
        status(&doc).is_some_and(|text| text.starts_with("Command time")),
        "{:?}",
        doc.status
    );
}

#[test]
fn the_task_list_below_the_live_row_is_not_text() {
    for hook in ["  ⎿  ● Bygg veggene", "  └ ✓ Bygg veggene", "  └ ✗ Bygg veggene"] {
        let doc = read(
            &format!(
                "● Running (ls drivhus)\n⣽ 0/3 steps · Running command...\n{hook}\n    ○ Legg taket\n    ○ \
                 Plant tomater"
            ),
            "esc to cancel",
        );
        let mut expected = vec!["person", "Running ls drivhus []"];
        if hook.contains('●') {
            expected.push("divider Now · Bygg veggene");
        }
        assert_eq!(blocks(&doc), expected, "{hook}");
        assert!(
            status(&doc).is_some_and(|text| text.contains("Running command")),
            "{hook}: {:?}",
            doc.status
        );
    }
}

#[test]
fn a_message_on_its_way_is_queued() {
    for sending in ["  ⎿  Sending to agent...", "  └ Sending to agent..."] {
        let doc = read(
            &format!("⡿ Working...\n▸ Stopp litt: hvor mange bed ble det?\n{sending}"),
            "  Press up to edit queued messages",
        );
        assert_eq!(
            doc.queued_previews,
            ["Stopp litt: hvor mange bed ble det?"],
            "{sending}"
        );
        assert_eq!(blocks(&doc), ["person"], "{sending}");
    }
}

/// Agy 1.6.7 has an arrow in the footer, and a bright part of the live row that moves.
#[test]
fn messages_in_the_queue_below_a_task_list_are_queued() {
    let doc = read(
        "● Ran (ls drivhus)\n⣻ \u{1b}[0;90m1/3 steps · Running co\u{1b}[0;94mmma\u{1b}[0;90mnd... 37s\u{1b}[0m\n  ⎿  ✓ \
         Bygg veggene\n     ● Legg taket\n     ○ Plant tomater\n▸ Mal døra\n▸ Vask vinduene (alt+m to send immediately)",
        "  press ↑ to edit queued messages",
    );
    assert_eq!(
        blocks(&doc),
        ["person", "Ran ls drivhus []", "divider Now · Legg taket"]
    );
    assert_eq!(status(&doc), Some("1/3 steps · Running command... 37s"));
    assert_eq!(doc.queued_previews, ["Mal døra", "Vask vinduene"]);
}

#[test]
fn the_selected_command_of_the_list_is_not_a_prompt() {
    let screen = format!(
        "> Hei\n\n  Hei du.\n\n{RULE}\n> /mo\n{RULE}\n> /model      Set the model\n  /mode       Set the mode\n  \
         /memory     Show the memory\n  /mock       Show a sample\n  /more       Show more\n\n  ↑/↓ Navigate · enter \
         Select · tab Complete\n"
    );
    let doc = build(AgentKind::Agy, &TerminalLines::from_raw_lines(0, screen.lines()), None);
    let found = blocks(&doc);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0] == "person" && found[1].contains("Hei du."), "{found:?}");
}

#[test]
fn each_step_of_a_typed_command_keeps_its_list_out_of_the_conversation() {
    const REPLY: &str = "> Write it.\n\n  JavaScript\n\n    function pier(length) {\n      return length * 2;\n    }\n";
    const KEYS: &str = "  ↑/↓ Navigate · enter Select · tab Complete\nesc to cancel";
    let steps = [
        (
            "/",
            "> /add-dir             Add a directory\n  /agents              Inspect subagents\n   ↓ 48 more",
        ),
        (
            "/co",
            "> /config                 Open settings\n  /context                Show the context\n  /copy                   \
             Copy the reply with '/copy n', or '/copy btw'\n  /resume (conversation)  Resume a conversation\n  /compact          \
                   Compact the conversation now (summarize history).\n   ↓ 4 more",
        ),
        (
            "/com",
            "> /compact             Compact the conversation\n  /agy-customizations  Guide for the customization",
        ),
        ("/comp", "> /compact  Compact the conversation"),
    ];
    for (draft, list) in steps {
        let screen = format!("{REPLY}\n{RULE}\n> {draft}\n{RULE}\n{list}\n\n{KEYS}");
        let doc = build(AgentKind::Agy, &TerminalLines::from_raw_lines(0, screen.lines()), None);
        let found = blocks(&doc);
        assert_eq!(found.len(), 2, "{draft}: {found:?}");
        assert!(
            !found[1].contains("Navigate") && !found[1].contains("/co"),
            "{draft}: {found:?}"
        );
    }
}

#[test]
fn the_shell_of_the_person_and_its_output_are_one_tool() {
    let doc = read(
        "● ! echo skall && ls\n  ⎿  skall\n     README.md\n     drivhus",
        "? for shortcuts",
    );
    let found = blocks(&doc);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(
        found[1].starts_with("Shell (you) echo skall && ls [skall/README.md/drivhus"),
        "{found:?}"
    );
}

#[test]
fn the_edit_and_search_rows_are_tools() {
    let doc = read(
        "○ Exploring 2 files (plan.py, sensor.py) (ctrl+o to expand)\n○ Editing 1 file (plan.py) (ctrl+o to \
         expand)\n● Used list_permissions",
        "? for shortcuts",
    );
    let found = blocks(&doc);
    assert_eq!(found.len(), 2, "{found:?}");
    for name in ["Exploring 2 files", "Editing 1 file", "list_permissions"] {
        assert!(found[1].contains(name), "{name}: {found:?}");
    }
}

#[test]
fn the_subagent_rows_are_tools() {
    let doc = read(
        "● Spawned 2 subagents (ctrl+o to expand)\n● Messaged 1 subagent (ctrl+o to expand)",
        "? for shortcuts",
    );
    let found = blocks(&doc);
    assert_eq!(found.len(), 2, "{found:?}");
    for name in ["Spawned 2 subagents", "Messaged 1 subagent"] {
        assert!(found[1].contains(name), "{name}: {found:?}");
    }
    assert!(!found[1].contains("ctrl+o"), "{found:?}");
}

#[test]
fn a_reply_that_starts_with_a_tool_word_is_text() {
    for text in [
        "Editing the plan took an hour.",
        "Spawned processes stop with the panel.",
    ] {
        let doc = read(&format!("● {text}"), "? for shortcuts");
        let found = blocks(&doc);
        assert!(found[1].starts_with("agent "), "{found:?}");
    }
}

#[test]
fn the_parentheses_of_one_command_are_not_in_the_command() {
    let doc = read(
        "● Ran (vann.py --bed (2))\n● Ran (vann.py --bed 3) failed (ctrl+o to expand)\n● Ran 2 commands (vann.py ×2) (ctrl+o to expand)\n● Ran (cut \
         command",
        "? for shortcuts",
    );
    assert_eq!(
        blocks(&doc),
        [
            "person",
            "Ran vann.py --bed (2) [], Ran vann.py --bed 3 [failed], Ran 2 commands (vann.py ×2) [], Ran (cut \
             command []"
        ]
    );
}

#[test]
fn the_rows_about_tasks_are_tools() {
    let doc = read(
        "● Checking 1 task (task-202)\n● Killed 2 tasks\n○ Killing 1 task (task-202)\n○ Listing tasks",
        "? for shortcuts",
    );
    assert_eq!(
        blocks(&doc),
        [
            "person",
            "Checking 1 task (task-202) [], Killed 2 tasks [], Killing 1 task (task-202) [], Listing tasks []"
        ]
    );
    for reply in ["Killed 2 tasks that had no owner.", "Listing tasks is quick."] {
        let doc = read(&format!("● {reply}"), "? for shortcuts");
        let found = blocks(&doc);
        assert!(found[1].starts_with("agent ") && found[1].contains(reply), "{found:?}");
    }
}

#[test]
fn the_rows_about_subagents_and_timers_are_tools() {
    let doc = read(
        "● Spawned 2 subagents (ctrl+o to expand)\n● Messaged 1 subagent\n● Scheduled 1 timer (check the build in \
         5m) (ctrl+o to expand)\n● Scheduled 1 cron (every morning)",
        "? for shortcuts",
    );
    let found = blocks(&doc);
    assert_eq!(found.len(), 2, "{found:?}");
    for name in [
        "Spawned 2 subagents",
        "Messaged 1 subagent",
        "Scheduled 1 timer",
        "Scheduled 1 cron",
    ] {
        assert!(found[1].contains(name), "{name}: {found:?}");
    }

    let doc = read("● Scheduled 2 timers for the demo.", "? for shortcuts");
    let found = blocks(&doc);
    assert!(found[1].starts_with("agent "), "{found:?}");
}
