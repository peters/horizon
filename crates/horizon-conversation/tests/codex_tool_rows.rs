//! The rows of one Codex tool call stay in that tool call (CONV-107).

mod outline;

use horizon_conversation::document::build;
use horizon_conversation::model::Node;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, ToolCall};
use outline::outline;

const PERSON: &str = "\x1b[1;2m› \x1b[0mShow the tide table";
const REPLY: &str = "\x1b[2m• \x1b[0mDone";
const RAN: &str = "\x1b[38;5;2m•\x1b[0m \x1b[1mRan\x1b[0m \x1b[38;2;137;180;250mprintf\x1b[38;2;205;214;244m a\x1b[39m";
const RAN_NEXT: &str = "\x1b[2m  │ \x1b[0m\x1b[38;2;137;180;250mprintf\x1b[38;2;205;214;244m b\x1b[39m";
const ADDED: &str = "\x1b[2m• \x1b[0;1mAdded\x1b[0m demo.txt (\x1b[38;5;2m+1\x1b[39m \x1b[38;5;1m-0\x1b[39m)";
const ADDED_ROW: &str =
    "\x1b[48;2;33;58;43m    \x1b[2m1 \x1b[0m\x1b[38;5;2m\x1b[48;2;33;58;43m+\x1b[38;2;205;214;244mPear\x1b[39m\x1b[49m";
const REMOVED_ROW: &str =
    "\x1b[48;2;74;34;29m    \x1b[2m1 \x1b[0m\x1b[38;5;1m\x1b[48;2;74;34;29m-\x1b[38;2;205;214;244mPear\x1b[39m\x1b[49m";

fn composer() -> Vec<String> {
    rows(&[
        "",
        "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
        "",
        "  GPT-6-Luna medium · /home/demo/tide-pool",
    ])
}

fn rows(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

fn document(body: &[&str]) -> ConversationDocument {
    let raw: Vec<String> = [rows(&["", PERSON, ""]), rows(body), rows(&["", REPLY]), composer()].concat();
    build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, &raw), None)
}

fn kinds(doc: &ConversationDocument) -> Vec<&'static str> {
    doc.blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(_) => "person",
            BlockBody::Agent(_) => "agent",
            BlockBody::ToolRun(_) => "tools",
            BlockBody::Question(_) => "question",
            BlockBody::Divider(_) | BlockBody::QuestionsWaiting(_) => "divider",
        })
        .collect()
}

fn calls(doc: &ConversationDocument) -> Vec<&ToolCall> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::ToolRun(calls) => Some(calls.iter()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn call(name: &str, argument: &str, preview: &[&str]) -> ToolCall {
    ToolCall {
        name: name.to_owned(),
        argument: argument.to_owned(),
        preview: preview.iter().map(|line| (*line).to_owned()).collect(),
    }
}

fn agent_text(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(body) => Some(format!("{body:?}")),
            _ => None,
        })
        .collect()
}

#[test]
fn command_of_two_lines_is_one_tool_call() {
    let doc = document(&[RAN, RAN_NEXT, "\x1b[2m  └ first\x1b[0m", "    \x1b[2msecond\x1b[0m"]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(calls(&doc), [&call("Ran", "printf a\nprintf b", &["first", "second"])]);
}

#[test]
fn unstyled_command_of_three_lines_is_one_tool_call() {
    let doc = document(&[
        "• Ran printf a",
        "  │ printf b",
        "  │ printf c",
        "  └ first",
        "    second",
    ]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(
        calls(&doc),
        [&call("Ran", "printf a\nprintf b\nprintf c", &["first", "second"])]
    );
}

/// The header search of a command without the style of the program reads at
/// most 64 command rows before the result hook.
#[test]
fn unstyled_command_is_a_tool_call_up_to_64_later_lines() {
    let body = |later: usize| {
        let mut body = vec!["• Ran printf 0".to_owned()];
        body.extend((1..=later).map(|n| format!("  │ printf {n}")));
        body.push("  └ done".to_owned());
        body
    };
    let at_limit = body(64);
    let doc = document(&at_limit.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    let argument = &calls(&doc)[0].argument;
    assert_eq!(argument.lines().count(), 65);
    assert!(argument.ends_with("printf 64"));

    let above_limit = body(65);
    let doc = document(&above_limit.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(calls(&doc).is_empty(), "{doc:#?}");
    assert!(agent_text(&doc).contains("Ran printf 0"));
}

#[test]
fn running_command_of_two_lines_keeps_both_lines() {
    let running = "\x1b[1m\x1b[38;2;231;231;231m•\x1b[0m \x1b[1mRunning\x1b[0m \x1b[38;2;137;180;250mprintf\x1b[38;2;205;214;244m a\x1b[39m";
    let doc = document(&[running, RAN_NEXT]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(calls(&doc), [&call("Running", "printf a\nprintf b", &[])]);
}

#[test]
fn rail_row_in_a_reply_stays_reply_text() {
    let doc = document(&["\x1b[2m• \x1b[0mRan the numbers again:", "  │ printf b"]);
    assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{doc:#?}");
    assert!(calls(&doc).is_empty());
}

#[test]
fn added_file_is_a_tool_call_with_its_diff() {
    let doc = document(&[ADDED, ADDED_ROW]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(calls(&doc), [&call("Added", "demo.txt (+1 -0)", &["1 +Pear"])]);
}

#[test]
fn edited_file_keeps_each_diff_row() {
    let edited = "\x1b[2m• \x1b[0;1mEdited\x1b[0m demo.txt (\x1b[38;5;2m+1\x1b[39m \x1b[38;5;1m-1\x1b[39m)";
    let added_plum = ADDED_ROW.replace("Pear", "Plum");
    let doc = document(&[edited, REMOVED_ROW, "\x1b[2m      ⋮\x1b[0m", &added_plum]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(
        calls(&doc),
        [&call("Edited", "demo.txt (+1 -1)", &["1 -Pear", "  ⋮", "1 +Plum"])]
    );
}

#[test]
fn added_file_without_lines_is_a_tool_call() {
    let doc = document(&[&ADDED.replace("+1", "+0")]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(calls(&doc), [&call("Added", "demo.txt (+0 -0)", &[])]);
}

#[test]
fn unstyled_added_file_is_a_tool_call() {
    let doc = document(&["• Added demo.txt (+1 -0)", "    1 +Pear"]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(calls(&doc), [&call("Added", "demo.txt (+1 -0)", &["1 +Pear"])]);
}

#[test]
fn edit_of_two_files_is_one_tool_call() {
    let doc = document(&[
        "\x1b[2m• \x1b[0;1mEdited\x1b[0m 2 files (\x1b[38;5;2m+2\x1b[39m \x1b[38;5;1m-0\x1b[39m)",
        "\x1b[2m  └ \x1b[0mdemo.txt (\x1b[38;5;2m+1\x1b[39m \x1b[38;5;1m-0\x1b[39m)",
        ADDED_ROW,
        "",
        "\x1b[2m  └ \x1b[0mnotes.txt (\x1b[38;5;2m+1\x1b[39m \x1b[38;5;1m-0\x1b[39m)",
        ADDED_ROW,
    ]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(
        calls(&doc),
        [&call(
            "Edited",
            "2 files (+2 -0)",
            &["demo.txt (+1 -0)", "1 +Pear", "", "notes.txt (+1 -0)", "1 +Pear"]
        )]
    );
}

#[test]
fn reply_with_a_change_count_and_no_diff_stays_a_reply() {
    let doc = document(&["\x1b[2m• \x1b[0mAdded demo.txt (+1 -0) as you asked."]);
    assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{doc:#?}");
    let doc = document(&["\x1b[2m• \x1b[0;1m\x1b[38;5;5mAdded\x1b[0m demo.txt (+0 -0)"]);
    assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{doc:#?}");
    let doc = document(&["• Added demo.txt (+0 -0)"]);
    assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{doc:#?}");
    let doc = document(&["• Added demo.txt (+1 -0)", "", "    1 +Pear"]);
    assert!(calls(&doc).is_empty(), "{doc:#?}");
}

#[test]
fn a_section_rule_in_code_a_diff_and_a_result_stays() {
    let code = document(&[
        "\x1b[2m• \x1b[0mThe file:",
        "",
        "  \x1b[38;2;147;153;178m# ──────────────\x1b[0m",
        "  \x1b[38;2;203;166;247mdef\x1b[0m \x1b[38;2;137;180;250mrun\x1b[0m():",
        "      \x1b[38;2;203;166;247mpass\x1b[0m",
        "  \x1b[38;2;147;153;178m# Helpers ──────────\x1b[0m",
    ]);
    let diff = document(&[ADDED, &ADDED_ROW.replace("Pear", "// ──────────"), ADDED_ROW]);
    let result = document(&[RAN, "\x1b[2m  └ first\x1b[0m", "    \x1b[2m──── Summary ────\x1b[0m"]);
    let missing: Vec<&str> = [
        ("code: # ──────────────", &code),
        ("code: # Helpers ──────────", &code),
        ("diff: // ──────────", &diff),
        ("result: ──── Summary ────", &result),
    ]
    .into_iter()
    .filter(|(row, doc)| !format!("{:?}", doc.blocks).contains(row.split_once(": ").expect("place").1))
    .map(|(row, _)| row)
    .collect();
    assert!(missing.is_empty(), "rows not in the document: {missing:#?}");
}

#[test]
fn a_rule_in_a_prompt_does_not_end_the_prompt() {
    let raw = rows(&[
        "\x1b[1;2m› \x1b[0mFix this:",
        "  # ──────────────",
        "  x = 1",
        "",
        REPLY,
    ]);
    let raw = [raw, composer()].concat();
    let doc = build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, &raw), None);
    let person = format!("{:?}", doc.blocks[0].body);
    assert!(person.contains("x = 1"), "{:?}", doc.blocks);
    assert!(!agent_text(&doc).contains("x = 1"), "{:?}", doc.blocks);
}

#[test]
fn web_actions_are_tool_calls() {
    let doc = document(&[
        "\x1b[1m\x1b[38;2;128;128;128m•\x1b[0m \x1b[1mBrowsing the web\x1b[0m",
        "",
        "\x1b[2m•\x1b[0m \x1b[1mSearched the web\x1b[0m for pear varieties",
        "",
        "\x1b[2m•\x1b[0m \x1b[1mOpened\x1b[0m https://example.org/pears",
        "",
        "\x1b[2m•\x1b[0m \x1b[1mSearched for\x1b[0m 'Conference' in https://example.org/pears",
        "",
        "\x1b[2m•\x1b[0m \x1b[1mSearched the web\x1b[0m",
    ]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(
        calls(&doc),
        [
            &call("Browsing the web", "", &[]),
            &call("Searched the web", "pear varieties", &[]),
            &call("Opened", "https://example.org/pears", &[]),
            &call("Searched for", "'Conference' in https://example.org/pears", &[]),
            &call("Searched the web", "", &[]),
        ]
    );
}

#[test]
fn reply_that_starts_with_the_same_words_stays_a_reply() {
    for reply in [
        "\x1b[2m• \x1b[0mSearched the web for pear varieties and found three.",
        "• Searched the web for pear varieties",
        "\x1b[2m• \x1b[0m\x1b[1mSearched the web for pears\x1b[0m and found three.",
        "\x1b[2m• \x1b[0mOpened https://example.org/pears for you.",
        "\x1b[2m• \x1b[0;1mOpened\x1b[0m the pear file.",
    ] {
        let doc = document(&[reply]);
        assert!(calls(&doc).is_empty(), "{reply}: {doc:#?}");
        assert!(agent_text(&doc).contains("pear"), "{reply}");
    }
}

/// The styles of a background command row as Codex 0.178 writes it: a bold
/// bullet in a bright color that changes while the row shimmers, the bold
/// verb and the highlighted command. A command wider than the panel goes on
/// in a `  │ ` row.
const STARTED: &str = "\x1b[0;1;38;2;224;230;241m•\x1b[0m \x1b[0;1mStarted\x1b[0m \x1b[0;38;2;137;180;250mtide\x1b[0;38;2;205;214;244m fetch\x1b[0;38;2;147;153;178m --\x1b[0;38;2;235;160;172mstation\x1b[0;38;2;205;214;244m north-pier\x1b[0;38;2;147;153;178m --\x1b[0;38;2;235;160;172mjson\x1b[0m";
const STARTED_NEXT: &str = "\x1b[0;2m  │ \x1b[0;38;2;205;214;244mlevel,time,station\x1b[0m";
const INTERACTED: &str = "\x1b[0;2m• \x1b[0;1mInteracted with \x1b[0;38;2;99;168;248m`/srv/tide/watch_plan`\x1b[0m";

#[test]
fn background_command_with_a_wrapped_row_is_one_tool_call() {
    let doc = document(&[STARTED, STARTED_NEXT]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(
        calls(&doc),
        [&call(
            "Started",
            "tide fetch --station north-pier --json\nlevel,time,station",
            &[]
        )]
    );
}

#[test]
fn a_numbered_list_above_a_key_hint_stays_in_the_reply() {
    let doc = document(&[
        "\x1b[2m• \x1b[0mSteps:",
        "",
        "  \x1b[38;2;137;180;250m1. \x1b[0mOpen the menu.",
        "  \x1b[38;2;137;180;250m2. \x1b[0mPick a model.",
        "",
        "  Then press Enter to confirm.",
        "",
        "  More text.",
    ]);
    let text = agent_text(&doc);
    assert!(
        text.contains("Pick a model.") && text.contains("Then press Enter"),
        "{text}"
    );
}

/// The cursor row of a Codex menu is bold and colored.
#[test]
fn an_answered_menu_above_later_text_is_not_a_reply() {
    let doc = document(&[
        "\x1b[1m  Would you like to run the following command?\x1b[0m",
        "",
        "\x1b[1;36m› 1. Yes, proceed (y)\x1b[0m",
        "  2. No, and tell Codex what to do differently (esc)",
        "",
        "\x1b[2m  Press enter to confirm or esc to cancel\x1b[0m",
        "",
        "\x1b[2m• \x1b[0mFinished.",
    ]);
    let text = agent_text(&doc);
    assert!(text.contains("Finished."), "{text}");
    for part in ["Yes, proceed", "tell Codex", "enter to confirm"] {
        assert!(!format!("{:?}", doc.blocks).contains(part), "{:?}", doc.blocks);
    }
}

#[test]
fn background_commands_join_the_other_tool_calls() {
    let dark = STARTED.replace("224;230;241", "35;40;49");
    let doc = document(&[
        STARTED,
        STARTED_NEXT,
        "",
        &dark,
        STARTED_NEXT,
        "",
        INTERACTED,
        "",
        RAN,
        RAN_NEXT,
        "\x1b[2m  └ first\x1b[0m",
    ]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    let names: Vec<&str> = calls(&doc).iter().map(|call| call.name.as_str()).collect();
    assert_eq!(names, ["Started", "Started", "Interacted with", "Ran"], "{doc:#?}");
}

#[test]
fn interaction_with_a_background_terminal_is_a_tool_call() {
    let doc = document(&[INTERACTED]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(calls(&doc), [&call("Interacted with", "`/srv/tide/watch_plan`", &[])]);
}

/// A reply that begins with the same words keeps the reply form: the bullet
/// of a reply is dim, and a reply shows code without its backticks.
#[test]
fn reply_that_begins_with_started_or_interacted_stays_a_reply() {
    let replies = [
        "\x1b[2m• \x1b[0mStarted the tide import at noon.",
        "\x1b[2m• \x1b[0;1mStarted\x1b[0m \x1b[38;2;137;180;250mtide\x1b[0m fetch in the morning.",
        "\x1b[2m• \x1b[0mInteracted with the pier gauge twice.",
        "\x1b[2m• \x1b[0;1mInteracted with\x1b[0m \x1b[38;5;6m/srv/tide/watch_plan\x1b[0m",
        "\x1b[2m• \x1b[0;1mInteracted with \x1b[0m`/srv/tide/watch_plan`",
    ];
    for reply in replies {
        let doc = document(&[reply]);
        assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{reply:?}: {doc:#?}");
        assert!(calls(&doc).is_empty(), "{reply:?}: {doc:#?}");
    }
}

/// Without the style of the program, a background command row with a result
/// hook below it stays a reply, also with another case of the verb.
#[test]
fn unstyled_background_command_stays_a_reply() {
    for header in ["• Started tide fetch", "• started tide fetch"] {
        let doc = document(&[header, "  └ level 3"]);
        assert!(calls(&doc).is_empty(), "{header:?}: {doc:#?}");
    }
}

/// Codex 0.180 draws a command with a word of more than 256 bytes without
/// syntax colors. A running command has no result hook yet.
#[test]
fn a_command_without_syntax_colors_is_a_tool_call() {
    for (label, name) in [
        ("Running", "Running"),
        ("Ran", "Ran"),
        ("Started", "Started"),
        ("You ran", "Shell (you)"),
    ] {
        for bullet in ["38;2;224;230;241", "38;2;35;40;49"] {
            let header = format!("\x1b[1;{bullet}m•\x1b[0m \x1b[1m{label}\x1b[0m tide load 'set -eu");
            let doc = document(&[
                &header,
                "\x1b[2m  │ \x1b[0mpier=north",
                "\x1b[2m  │ … +269 lines\x1b[0m",
            ]);
            assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{header:?}: {doc:#?}");
            assert_eq!(
                calls(&doc),
                [&call(name, "tide load 'set -eu\npier=north\n… +269 lines", &[])]
            );
        }
    }
}

#[test]
fn a_reply_that_begins_with_a_bold_command_verb_stays_a_reply() {
    for reply in [
        "\x1b[2m• \x1b[0;1mRunning\x1b[0m the tide import now.",
        "\x1b[2m• \x1b[0;1mRan\x1b[0m the tide import at noon.",
        "\x1b[2m•\x1b[0m \x1b[1mRunning\x1b[0m the tide import now.",
        "\x1b[1;38;2;224;230;241m•\x1b[0m Running the tide import now.",
        "\x1b[1;38;2;224;230;241m•\x1b[0m \x1b[1mUpdated\x1b[0m the tide import now.",
    ] {
        let doc = document(&[reply]);
        assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{reply:?}: {doc:#?}");
        assert!(calls(&doc).is_empty(), "{reply:?}: {doc:#?}");
    }
}

/// The rows that Codex 0.180 writes when a subagent starts, stops or ends.
#[test]
fn a_subagent_row_is_a_tool_call() {
    for label in ["Started", "Interrupted", "Completed"] {
        let row = format!("\x1b[2m• \x1b[0;1m{label} \x1b[0;4m\x1b[38;2;99;168;248m`/root/tide_check`\x1b[0m");
        let doc = document(&[&row, "", RAN]);
        assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{label}: {doc:#?}");
        assert_eq!(
            calls(&doc),
            [&call(label, "`/root/tide_check`", &[]), &call("Ran", "printf a", &[])]
        );
    }
}

#[test]
fn a_reply_that_begins_like_a_subagent_row_stays_a_reply() {
    for reply in [
        "\x1b[2m• \x1b[0mCompleted the tide import.",
        "\x1b[2m• \x1b[0;1mCompleted\x1b[0m \x1b[38;5;6m/srv/tide/watch_plan\x1b[0m",
        "\x1b[2m• \x1b[0;1mCompleted \x1b[0m`/srv/tide/watch_plan`",
        "\x1b[2m• \x1b[0;1mCompleted \x1b[0;38;2;99;168;248m`/srv/tide/watch_plan`\x1b[0m and more",
        "\x1b[2m• \x1b[0;1mCompleted \x1b[0;38;2;99;168;248m`/srv/tide`\x1b[0m and \x1b[38;2;99;168;248m`/srv/pier`\x1b[0m",
    ] {
        let doc = document(&[reply]);
        assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{reply:?}: {doc:#?}");
        assert!(calls(&doc).is_empty(), "{reply:?}: {doc:#?}");
    }
}

/// Codex 0.178 writes this usage notice into the history, bold and yellow.
#[test]
fn a_warning_row_below_a_tool_call_is_not_its_result() {
    let doc = document(&[
        RAN,
        "\x1b[2m  └ first\x1b[0m",
        "",
        "\x1b[1;33m⚠ Heads up, you have less than 25% of your 5h limit left. Run /status for a\x1b[0m",
        "\x1b[1;33m  breakdown.\x1b[0m",
    ]);
    assert_eq!(calls(&doc), [&call("Ran", "printf a", &["first"])]);
    let text = agent_text(&doc);
    assert!(text.contains("Heads up") && text.contains("breakdown."), "{text}");
}

/// A row without the style of the program does not leave the tool call.
#[test]
fn a_plain_warning_row_stays_in_the_result() {
    let doc = document(&[RAN, "\x1b[2m  └ first\x1b[0m", "⚠ second"]);
    assert_eq!(calls(&doc), [&call("Ran", "printf a", &["first", "⚠ second"])]);
    let doc = document(&[RAN, "\x1b[2m  └ first\x1b[0m", "    \x1b[1;33m⚠ second\x1b[0m"]);
    assert_eq!(calls(&doc), [&call("Ran", "printf a", &["first", "⚠ second"])]);
}

/// A command that the person ran with `!`. Codex 0.179 writes a red bullet
/// when the command fails.
#[test]
fn a_command_of_the_person_is_not_a_reply() {
    for color in [1, 2] {
        let ran = format!(
            "\x1b[1;38;5;{color}m•\x1b[0m \x1b[1mYou ran\x1b[0m \x1b[38;2;137;180;250mprintf\x1b[38;2;205;214;244m a.png\x1b[39m"
        );
        let doc = document(&[&ran, RAN_NEXT, "\x1b[2m  └ first.png\x1b[0m", "", RAN]);
        assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
        assert_eq!(
            calls(&doc),
            [
                &call("Shell (you)", "printf a.png\nprintf b", &["first.png"]),
                &call("Ran", "printf a", &[]),
            ]
        );
    }
}

#[test]
fn a_reply_that_begins_with_you_ran_stays_a_reply() {
    for row in [
        "\x1b[2m• \x1b[0mYou ran the pump twice.",
        "\x1b[2m• \x1b[0;1mYou ran\x1b[0m the pump twice.",
        "\x1b[2m• \x1b[0;1mYou ran\x1b[0m \x1b[38;2;166;227;161mpump\x1b[0m twice.",
        "• You ran pump",
    ] {
        let doc = document(&[row, "", "  \x1b[2m└ first\x1b[0m"]);
        assert!(agent_text(&doc).contains("You ran"), "{row:?} {doc:#?}");
        assert!(calls(&doc).is_empty(), "{doc:#?}");
    }
}

/// Codex draws `•` before a reply and a tool. Alone on its row it stays text
/// and does not become the parent of the next item, as it does for Agy (CONV-173).
#[test]
fn a_bullet_alone_on_its_row_does_not_start_an_item() {
    let before_text = document(&["• Tide notes", "", "  • Pier", "•", "  low water", "", RAN, "  └ a"]);
    assert_eq!(kinds(&before_text), ["person", "agent", "tools", "agent"]);
    assert_eq!(
        outline(&before_text),
        ["text:Tide notes", "text:Pier • low water", "text:Done"]
    );

    let before_item = document(&["• Tide notes", "", "  • Pier", "•", "    - low water", "", RAN, "  └ a"]);
    assert_eq!(kinds(&before_item), ["person", "agent", "tools", "agent"]);
    let BlockBody::Agent(nodes) = &before_item.blocks[1].body else {
        panic!("{before_item:#?}");
    };
    assert!(
        matches!(&nodes[..], [Node::Paragraph(_), Node::List { items, .. }] if items.len() == 2),
        "{before_item:#?}"
    );

    let before_tool = document(&["• Tide notes", "", "•", RAN, "  └ a"]);
    assert_eq!(kinds(&before_tool), ["person", "agent", "tools", "agent"]);
    assert_eq!(calls(&before_tool), [&call("Ran", "printf a", &["a"])]);
}

#[test]
fn a_reply_that_begins_with_calling_or_called_stays_a_reply() {
    for text in [
        "Calling this done: the tests pass and",
        "Called the harbour: it opens at nine and",
    ] {
        let doc = document(&[&format!("\x1b[2m• \x1b[0m{text}"), "  the docs are updated."]);
        assert!(calls(&doc).is_empty(), "{:?}", doc.blocks);
        assert!(agent_text(&doc).contains(text), "{:?}", doc.blocks);
    }
    let tool = "\x1b[1;38;5;2m•\x1b[0m \x1b[1mCalled\x1b[0m tides.list({})";
    let doc = document(&[tool, "\x1b[2m  └ first\x1b[0m"]);
    assert_eq!(calls(&doc).len(), 1, "{:?}", doc.blocks);
}

/// Codex 0.180 writes a call to an MCP tool below its header when the call
/// does not fit on that row (CONV-350).
const CALLED: &str = "\x1b[1;38;5;2m•\x1b[0m \x1b[1mCalled\x1b[0m";
const CALL_START: &str = "\x1b[2m  └ \x1b[0;38;2;99;168;248mtide-tools\x1b[0m.\x1b[38;2;99;168;248mlevel\x1b[0m(\x1b[2m{\"pier\":\"north-\x1b[0m";

#[test]
fn a_call_below_its_header_has_its_name_and_argument() {
    let doc = document(&[
        CALLED,
        CALL_START,
        "        \x1b[2mwest\",\"note\":\"high (spring)\x1b[0m",
        "        \x1b[2mtide\"}\x1b[0m)",
        "    \x1b[2m{\"level\":\x1b[0m",
        "    \x1b[2m  3}\x1b[0m",
        "",
        RAN,
    ]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(
        calls(&doc),
        [
            &call(
                "tide-tools.level",
                r#"{"pier":"north-west","note":"high (spring) tide"}"#,
                &["{\"level\":", "  3}"]
            ),
            &call("Ran", "printf a", &[]),
        ]
    );
}

#[test]
fn a_result_with_an_empty_first_row_stays_in_its_call() {
    let doc = document(&[
        CALLED,
        "\x1b[2m  └ \x1b[0;38;2;99;168;248mtide\x1b[0m.\x1b[38;2;99;168;248mlist\x1b[0m(\x1b[2m{}\x1b[0m)",
        "",
        "    \x1b[2mnorth\x1b[0m",
        "    \x1b[2msouth\x1b[0m",
    ]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{doc:#?}");
    assert_eq!(calls(&doc), [&call("tide.list", "{}", &["", "north", "south"])]);
}

#[test]
fn a_tool_name_on_two_rows_is_one_name() {
    let doc = document(&[
        CALLED,
        "\x1b[2m  └ \x1b[0;38;2;99;168;248mtide-\x1b[0m",
        "        \x1b[38;2;99;168;248mtools\x1b[0m.\x1b[38;2;99;168;248mlist\x1b[0m(\x1b[2m{}\x1b[0m)",
        "    \x1b[2m[]\x1b[0m",
    ]);
    assert_eq!(calls(&doc), [&call("tide-tools.list", "{}", &["[]"])]);
}

/// The rows can stop before the end of the call, while Codex still writes it.
#[test]
fn a_call_without_its_last_row_keeps_its_name() {
    let doc = document(&[&CALLED.replace("Called", "Calling"), CALL_START]);
    assert_eq!(calls(&doc), [&call("tide-tools.level", r#"{"pier":"north-"#, &[])]);
}

#[test]
fn a_called_header_above_other_text_keeps_its_rows() {
    let doc = document(&[CALLED, "\x1b[2m  └ first\x1b[0m", "    \x1b[2msecond\x1b[0m"]);
    assert_eq!(calls(&doc), [&call("Called", "", &["first", "second"])]);
    let doc = document(&["\x1b[2m• \x1b[0mCalled", "", "  \x1b[2mtides.list({})\x1b[0m"]);
    assert!(calls(&doc).is_empty(), "{doc:#?}");
}

fn viewed_image(url: &str, name: &str) -> String {
    format!("\x1b[2m• \x1b[0;1mViewed image \x1b[0;2m\x1b]8;;{url}\x1b\\{name}\x1b]8;;\x1b\\\x1b[0m")
}

fn pictures(doc: &ConversationDocument) -> Vec<&str> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes),
            _ => None,
        })
        .flatten()
        .filter_map(|node| match node {
            Node::Embed(embed) => Some(embed.asset.as_str()),
            _ => None,
        })
        .collect()
}

/// The name in the row is a link, and only the link has the folder (CONV-351).
#[test]
fn a_viewed_image_is_a_tool_call_with_its_picture() {
    let viewed = viewed_image("file:///srv/tide-shots/pier.png", "pier.png");
    let doc = document(&[
        RAN,
        "\x1b[2m  └ {\"path\": \"/srv/tide-\x1b[0m",
        "    \x1b[2mshots/pier.png\", \"width\": 7}\x1b[0m",
        "",
        &viewed,
        "",
        RAN,
    ]);
    let names: Vec<&str> = calls(&doc).iter().map(|call| call.name.as_str()).collect();
    assert_eq!(names, ["Ran", "Viewed image", "Ran"], "{doc:#?}");
    assert_eq!(calls(&doc)[1].argument, "/srv/tide-shots/pier.png");
    assert_eq!(pictures(&doc), ["/srv/tide-shots/pier.png"], "one card for one file");
    assert!(!agent_text(&doc).contains("Viewed"), "{doc:#?}");
}

#[test]
fn a_viewed_image_with_a_long_name_or_spaces_keeps_its_path() {
    let url = "file:///srv/high%20tide.png";
    let first = viewed_image(url, "high");
    let next = format!("  \x1b[2m\x1b]8;;{url}\x1b\\tide.png\x1b]8;;\x1b\\\x1b[0m");
    let below = "\x1b[2m• \x1b[0;1mViewed image\x1b[0m";
    for rows in [&[&first, next.as_str()][..], &[below, next.as_str()]] {
        let doc = document(rows);
        assert_eq!(calls(&doc), [&call("Viewed image", "/srv/high tide.png", &[])]);
        assert_eq!(pictures(&doc), ["/srv/high tide.png"]);
    }
}

/// The argument is one path and not a command, so no sign in it has a meaning.
#[test]
fn a_viewed_image_has_its_picture_with_any_sign_in_the_path() {
    for (url, path) in [
        ("file:///srv/Pat's%20tide.png", "/srv/Pat's tide.png"),
        ("file:///srv/tide%5B1%5D.png", "/srv/tide[1].png"),
        ("file:///srv/$tide.png", "/srv/$tide.png"),
        ("file:///srv/%E6%BD%AE%F0%9F%8C%8A.png", "/srv/潮🌊.png"),
    ] {
        let doc = document(&[&viewed_image(url, "tide.png")]);
        assert_eq!(calls(&doc), [&call("Viewed image", path, &[])]);
        assert_eq!(pictures(&doc), [path]);
    }
}

/// A file with the same name in the folder of the panel is a different file.
#[test]
fn a_viewed_image_without_a_path_on_this_computer_has_no_picture() {
    let no_link = "\x1b[2m• \x1b[0;1mViewed image \x1b[0;2mpier.png\x1b[0m";
    for row in [&viewed_image("file://other-host/srv/pier.png", "pier.png"), no_link] {
        let doc = document(&[row]);
        assert_eq!(calls(&doc), [&call("Viewed image", "pier.png", &[])]);
        assert!(pictures(&doc).is_empty(), "{doc:#?}");
    }
}

#[test]
fn a_reply_that_begins_with_viewed_image_stays_a_reply() {
    for reply in [
        "\x1b[2m• \x1b[0mViewed image pier.png",
        "\x1b[2m• \x1b[0;1mViewed image\x1b[0m pier.png",
        "\x1b[2m• \x1b[0;1mViewed image\x1b[0m \x1b]8;;file:///srv/pier.png\x1b\\pier.png\x1b]8;;\x1b\\",
        "\x1b[2m• \x1b[0;1;38;5;5mViewed image \x1b[0;2mpier.png\x1b[0m",
        "\x1b[2m• \x1b[0;1mViewed image\x1b[0m",
    ] {
        let doc = document(&[reply]);
        assert!(calls(&doc).is_empty(), "{reply:?}: {doc:#?}");
        assert!(agent_text(&doc).contains("Viewed image"), "{reply:?}");
    }
}

/// The answer to a permission request is not output of the command above it.
#[test]
fn an_answer_row_below_a_tool_call_is_not_its_result() {
    for answer in [
        "\x1b[38;5;1m✗ \x1b[0mRequest \x1b[1mdenied\x1b[0m for codex to run \x1b[2mprintf b\x1b[0m",
        "\x1b[38;5;2m✔ \x1b[0mYou \x1b[1mapproved\x1b[0m codex to run \x1b[2mprintf b\x1b[0m this time",
    ] {
        let doc = document(&[RAN, "\x1b[2m  └ first\x1b[0m", "", answer]);
        assert_eq!(calls(&doc), [&call("Ran", "printf a", &["first"])]);
        assert!(agent_text(&doc).contains("codex to run"), "{doc:#?}");
    }
    for output in ["    \x1b[38;5;2m✔ \x1b[0mpassed", "✔ passed"] {
        let doc = document(&[RAN, "\x1b[2m  └ first\x1b[0m", output]);
        assert_eq!(calls(&doc), [&call("Ran", "printf a", &["first", "✔ passed"])]);
    }
}

/// Codex writes one space after `└`. The next spaces are output (CONV-353).
#[test]
fn the_first_result_row_keeps_its_indent() {
    let doc = document(&[RAN, "\x1b[2m  └  465 north\x1b[0m", "    \x1b[2m 1091 south\x1b[0m"]);
    assert_eq!(calls(&doc), [&call("Ran", "printf a", &[" 465 north", " 1091 south"])]);
}
