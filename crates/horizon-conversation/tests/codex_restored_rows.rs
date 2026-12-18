//! Rows that the Codex program adds to a restored conversation are not text
//! of the agent (CONV-120).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const PERSON: &str = "\x1b[1;2m› \x1b[0mName the three tide zones";
const REPLY: &str = "\x1b[2m• \x1b[0mThe zones are high, middle and low.";
const NEXT_PERSON: &str = "\x1b[1;2m› \x1b[0mName one animal of the low zone";
const NEXT_REPLY: &str = "\x1b[2m• \x1b[0mA sea star lives there.";
const PLAN_TITLE: &str = "\x1b[2m• \x1b[0;1mProposed Plan\x1b[0m";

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

fn document(parts: &[Vec<String>]) -> ConversationDocument {
    let raw: Vec<String> = parts.concat();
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

fn dividers(doc: &ConversationDocument) -> Vec<&str> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Divider(label) => Some(label.as_str()),
            _ => None,
        })
        .collect()
}

fn agent_text(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter(|block| matches!(block.body, BlockBody::Agent(_)))
        .map(|block| format!("{:?}", block.body))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn restored_clock_row_is_not_text_of_the_reply() {
    for clock in [
        "3:00 PM",
        "15:02",
        "Dec 11 at 3:01 PM",
        "Jun 4 at 09:41",
        "Jun 14, 2025 at 2:59 PM",
        "Worked for 7s • Jun 14, 2025 at 2:59 PM",
    ] {
        let clock_row = format!("\x1b[2m  {clock}\x1b[0m");
        let doc = document(&[
            rows(&["", PERSON, "", REPLY, "", &clock_row, "", NEXT_PERSON, "", NEXT_REPLY]),
            composer(),
        ]);
        assert_eq!(
            kinds(&doc),
            ["person", "agent", "person", "agent"],
            "{clock}: {:?}",
            doc.blocks
        );
        let text = agent_text(&doc);
        assert!(text.contains("high, middle and low"), "{clock}: {text}");
        assert!(
            !text.contains(clock),
            "{clock}: the clock row is not in the reply: {text}"
        );
    }
}

#[test]
fn restored_clock_row_at_the_end_is_not_text_of_the_reply() {
    let doc = document(&[
        rows(&["", PERSON, "", REPLY, "", "\x1b[2m  Nov 12 at 2:59 PM\x1b[0m"]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "agent"], "{:?}", doc.blocks);
    assert!(!agent_text(&doc).contains("2:59"), "{:?}", doc.blocks);
}

#[test]
fn time_that_the_agent_writes_stays_in_the_reply() {
    // Not dim, not alone between two empty rows, or with more words.
    for authored in [
        rows(&["", "  3:00 PM", ""]),
        rows(&["", "\x1b[2m  Dec 11 at 3:01 PM is the time of the low tide\x1b[0m", ""]),
        rows(&[
            "",
            "\x1b[2m  The low tide comes on\x1b[0m",
            "\x1b[2m  Dec 11 at 3:01 PM\x1b[0m",
            "",
        ]),
        rows(&["", "\x1b[2m    Dec 11 at 3:01 PM\x1b[0m", ""]),
    ] {
        let doc = document(&[rows(&["", PERSON, "", REPLY]), authored.clone(), composer()]);
        assert_eq!(kinds(&doc), ["person", "agent"], "{authored:?}: {:?}", doc.blocks);
        let text = agent_text(&doc);
        assert!(
            text.contains("3:00 PM") || text.contains("3:01 PM"),
            "{authored:?}: {text}"
        );
    }
}

#[test]
fn import_marker_is_a_divider_and_not_a_reply() {
    for marker in [
        "\x1b[2m• \x1b[0m<EXTERNAL SESSION IMPORTED>",
        "\x1b[2m• <EXTERNAL SESSION IMPORTED>\x1b[0m",
    ] {
        let doc = document(&[
            rows(&[
                "",
                PERSON,
                "",
                REPLY,
                "",
                marker,
                "",
                "\x1b[2m  Worked for 1s • 3:02 PM\x1b[0m",
            ]),
            composer(),
        ]);
        assert_eq!(kinds(&doc), ["person", "agent", "divider"], "{:?}", doc.blocks);
        assert_eq!(dividers(&doc), ["External session imported"]);
        assert!(!agent_text(&doc).contains("EXTERNAL"), "{:?}", doc.blocks);
    }
}

#[test]
fn import_marker_words_in_a_reply_stay() {
    let doc = document(&[
        rows(&[
            "",
            PERSON,
            "",
            "\x1b[2m• \x1b[0m<EXTERNAL SESSION IMPORTED> is the marker of the program.",
            "",
            "  The row <EXTERNAL SESSION IMPORTED> has no other words.",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "agent"], "{:?}", doc.blocks);
    assert!(dividers(&doc).is_empty());
    assert_eq!(agent_text(&doc).matches("EXTERNAL SESSION IMPORTED").count(), 2);
}

#[test]
fn plan_title_is_a_divider_above_the_plan() {
    let doc = document(&[
        rows(&[
            "",
            PERSON,
            "",
            REPLY,
            "",
            PLAN_TITLE,
            "",
            "",
            "  \x1b[1;4m# Orchard\x1b[0m",
            "",
            "  \x1b[1m## Tasks\x1b[0m",
            "",
            "  \x1b[36m• \x1b[39mPick pears",
            "  \x1b[36m• \x1b[39mWash pears",
            "",
            "  A closing line of the plan.",
            "",
            "",
            "\x1b[2m  Worked for 1s • 3:02 PM\x1b[0m",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "agent", "divider", "agent"], "{:?}", doc.blocks);
    assert_eq!(dividers(&doc), ["Proposed plan"]);
    let text = agent_text(&doc);
    assert!(
        !text.contains("Proposed Plan"),
        "the title is not text of the plan: {text}"
    );
    for part in [
        "Orchard",
        "Tasks",
        "Pick pears",
        "Wash pears",
        "A closing line of the plan.",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn plan_title_words_that_the_agent_writes_stay() {
    for authored in [
        // No bold.
        rows(&["\x1b[2m• \x1b[0mProposed Plan", "", "  Pick the pears first."]),
        // Not alone in its paragraph.
        rows(&["\x1b[2m• \x1b[0;1mProposed Plan\x1b[0m", "  Pick the pears first."]),
        // More words.
        rows(&[
            "\x1b[2m• \x1b[0;1mProposed Plan\x1b[0m for the orchard",
            "",
            "  Pick the pears first.",
        ]),
    ] {
        let doc = document(&[rows(&["", PERSON, ""]), authored.clone(), composer()]);
        assert_eq!(kinds(&doc), ["person", "agent"], "{authored:?}: {:?}", doc.blocks);
        assert!(agent_text(&doc).contains("Proposed Plan"), "{authored:?}");
    }
}
