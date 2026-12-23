//! Rows that the Codex program prints are not text of the agent (CONV-106).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const PERSON: &str = "\x1b[1;2m› \x1b[0mName the three tide zones";
const REPLY: &str = "\x1b[2m• \x1b[0mThe zones are high, middle and low.";

fn banner() -> Vec<String> {
    rows(&[
        "",
        "  >_ \x1b[1mOpenAI Codex\x1b[0;2m (v0.177.0)\x1b[0m",
        "     \x1b[2m/home/demo/tide-pool\x1b[0m",
        "",
    ])
}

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

#[test]
fn wrapped_startup_tip_is_not_a_reply() {
    for tip in [
        rows(&[
            "  \x1b[1mTip:\x1b[0m Use /help to see each command of the program and",
            "  try one of them today.",
        ]),
        rows(&[
            "  \x1b[1mTip:\x1b[0m Use /help to see each command",
            "  of the program and try one of",
            "  them today.",
        ]),
    ] {
        let doc = document(&[banner(), tip, rows(&["", PERSON, "", REPLY]), composer()]);
        assert_eq!(kinds(&doc), ["person", "agent"], "{:?}", doc.blocks);
        let text = format!("{:?}", doc.blocks);
        assert!(!text.contains("today"), "the tip is not in the transcript: {text}");
        assert!(!text.contains("Tip:"), "the tip is not in the transcript: {text}");
    }
}

#[test]
fn review_boundary_rows_are_dividers() {
    let doc = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            REPLY,
            "",
            "\x1b[1;36m>> Code review started: current changes <<\x1b[0m",
            "",
            "\x1b[2m• \x1b[0mThe change has no fault.",
            "",
            "\x1b[1;36m<< Code review finished >>\x1b[0m",
        ]),
        composer(),
    ]);
    assert_eq!(
        kinds(&doc),
        ["person", "agent", "divider", "agent", "divider"],
        "{:?}",
        doc.blocks
    );
    assert_eq!(
        dividers(&doc),
        ["Code review started: current changes", "Code review finished"]
    );
}

#[test]
fn review_boundary_before_the_first_turn_is_a_divider() {
    let doc = document(&[
        banner(),
        rows(&[
            ">> Code review started: draft <<",
            "",
            "\x1b[2m• \x1b[0mThe change has no fault.",
            "",
            "<< Code review finished >>",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["divider", "agent", "divider"], "{:?}", doc.blocks);
}

#[test]
fn wrapped_review_start_is_one_divider() {
    let doc = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            "\x1b[1;36m>> Code review started: changes against the base\x1b[0m",
            "\x1b[1;36mbranch of the tide pool <<\x1b[0m",
            "",
            "\x1b[2m• \x1b[0mThe change has no fault.",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "divider", "agent"], "{:?}", doc.blocks);
    assert_eq!(
        dividers(&doc),
        ["Code review started: changes against the base branch of the tide pool"]
    );
}

#[test]
fn review_boundary_text_in_a_reply_or_a_code_block_stays() {
    let doc = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            "\x1b[2m• \x1b[0mThe program prints this row:",
            "",
            "  ```",
            "  >> Code review started: draft <<",
            "  ```",
            "",
            "  >> Code review started: draft << is the first row.",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "agent"], "{:?}", doc.blocks);
    assert!(dividers(&doc).is_empty());
    assert_eq!(format!("{:?}", doc.blocks).matches("Code review started").count(), 2);
}

#[test]
fn interruption_row_is_a_divider_and_not_a_reply() {
    for notice in [
        rows(&["■ Conversation interrupted - tell the model what to do differently."]),
        rows(&[
            "\x1b[31m■ Conversation interrupted - tell the model what to do\x1b[0m",
            "\x1b[31m  differently. Something went wrong? Hit `/feedback` to\x1b[0m",
            "\x1b[31m  report the issue.\x1b[0m",
        ]),
    ] {
        let doc = document(&[banner(), rows(&[PERSON, "", REPLY, ""]), notice, composer()]);
        assert_eq!(kinds(&doc), ["person", "agent", "divider"], "{:?}", doc.blocks);
        assert_eq!(dividers(&doc), ["Conversation interrupted"]);
        assert!(!format!("{:?}", doc.blocks).contains("differently"));
    }
}

#[test]
fn other_square_rows_stay_agent_notice_lines() {
    let doc = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            REPLY,
            "",
            "\x1b[31m■ The stream stopped before the reply was complete.\x1b[0m",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "agent", "agent"], "{:?}", doc.blocks);
    assert!(format!("{:?}", doc.blocks).contains("The stream stopped"));
}

#[test]
fn interruption_row_after_a_submitted_turn_ends_the_turn() {
    let doc = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            "■ Conversation interrupted - tell the model what to do differently.",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "divider"], "{:?}", doc.blocks);
}

#[test]
fn compaction_row_is_a_divider_and_not_a_reply() {
    let doc = document(&[
        banner(),
        rows(&[PERSON, "", "\x1b[2m\u{2022} \x1b[0mContext compacted", "", REPLY]),
        composer(),
    ]);
    assert_eq!(kinds(&doc), ["person", "divider", "agent"], "{:?}", doc.blocks);
    assert_eq!(dividers(&doc), ["Conversation compacted"]);

    let longer = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            "\x1b[2m\u{2022} \x1b[0mContext compacted in the last step.",
            "",
        ]),
        composer(),
    ]);
    assert_eq!(kinds(&longer), ["person", "agent"], "{:?}", longer.blocks);
}

#[test]
fn interruption_row_wrapped_to_the_first_column_is_one_divider() {
    let doc = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            "\u{25a0} Conversation interrupted - use /feedback if something went",
            "wrong",
            "",
            PERSON,
            "",
            REPLY,
        ]),
        composer(),
    ]);
    assert_eq!(
        kinds(&doc),
        ["person", "divider", "person", "agent"],
        "{:?}",
        doc.blocks
    );
    assert_eq!(dividers(&doc), ["Conversation interrupted"]);
}

#[test]
fn review_start_with_a_long_instruction_is_one_divider() {
    let doc = document(&[
        banner(),
        rows(&[
            PERSON,
            "",
            "\x1b[38;2;99;168;248m>> Code review started: Check the tide function in\x1b[39m",
            "\x1b[38;2;99;168;248mthe tide file for a wrong sign and for an overflow\x1b[39m",
            "\x1b[38;2;99;168;248mof the level value, then check each caller of the\x1b[39m",
            "\x1b[38;2;99;168;248mfunction and name the callers that pass a negative\x1b[39m",
            "\x1b[38;2;99;168;248mlevel or a level above the limit of the pool\x1b[39m",
            "\x1b[38;2;99;168;248m<<\x1b[39m",
            "\x1b[38;2;99;168;248m<< Code review finished >>\x1b[39m",
            "",
            REPLY,
        ]),
        composer(),
    ]);
    assert_eq!(
        kinds(&doc),
        ["person", "divider", "divider", "agent"],
        "{:?}",
        doc.blocks
    );
    assert_eq!(dividers(&doc)[1], "Code review finished");
    assert!(dividers(&doc)[0].ends_with("the limit of the pool"), "{:?}", doc.blocks);
}

#[test]
fn setting_row_below_the_banner_path_is_not_a_reply() {
    let mut banner = banner();
    banner.insert(3, "\x1b[2m  permissions: \x1b[0;1;38;5;5mYOLO mode\x1b[0m".to_owned());
    let tip = rows(&[
        "  \x1b[1;38;2;243;139;168mTip:\x1b[0m Use /help to see each command of the program.",
        "",
    ]);
    for parts in [vec![banner.clone()], vec![banner.clone(), tip]] {
        let mut parts = parts;
        parts.extend([rows(&[PERSON, "", REPLY]), composer()]);
        let doc = document(&parts);
        assert_eq!(kinds(&doc), ["person", "agent"], "{:?}", doc.blocks);
        assert!(!format!("{:?}", doc.blocks).contains("YOLO"), "{:?}", doc.blocks);
    }
}

#[test]
fn background_terminal_note_after_an_interruption_is_not_a_reply() {
    let doc_with = |note: &str| {
        document(&[
            banner(),
            rows(&[
                PERSON,
                "",
                REPLY,
                "",
                "\x1b[38;2;140;145;155m■ Conversation interrupted - use /feedback if something went wrong\x1b[0m",
                "",
                note,
            ]),
            composer(),
        ])
    };
    for note in [
        "\x1b[2m  1 background terminal running · /ps to view · /stop to close\x1b[0m",
        "\x1b[2m  12 background terminals running · /ps to view · /stop to close\x1b[0m",
        "\x1b[2m  2 background terminals running · /ps to…\x1b[0m",
    ] {
        let doc = doc_with(note);
        assert_eq!(kinds(&doc), ["person", "agent", "divider"], "{note}");
    }
    for text in [
        "  1 background terminal running · /ps to view · /stop to close",
        "\x1b[2m  1 background terminal is still open\x1b[0m",
    ] {
        let doc = doc_with(text);
        assert!(format!("{:?}", doc.blocks).contains("1 background terminal"), "{text}");
    }
}

#[test]
fn answered_questions_are_one_tool_call() {
    let answers = rows(&[
        "\x1b[2m•\x1b[0m \x1b[1mQuestions\x1b[0;2m 2/2 answered\x1b[0m",
        "  • Which zone do you want to see before",
        "    the others?",
        "\x1b[2m    answer: \x1b[0;38;2;99;168;248mHigh\x1b[0m",
        "  • When do we start?",
        "\x1b[2m    answer: \x1b[0;38;2;99;168;248mToday\x1b[0m",
        "",
        REPLY,
    ]);
    let doc = document(&[banner(), rows(&[PERSON, ""]), answers, composer()]);
    assert_eq!(kinds(&doc), ["person", "tools", "agent"], "{:?}", doc.blocks);
    let BlockBody::ToolRun(calls) = &doc.blocks[1].body else {
        panic!("{:?}", doc.blocks[1]);
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(
        (calls[0].name.as_str(), calls[0].argument.as_str()),
        ("Questions", "2/2 answered")
    );
    let preview = calls[0].preview.join("|");
    assert_eq!(
        preview,
        "• Which zone do you want to see before|the others?|answer: High|• When do we start?|answer: Today"
    );
}

#[test]
fn a_reply_that_begins_with_questions_answered_stays_a_reply() {
    for header in [
        "\x1b[2m• \x1b[0;1mQuestions\x1b[0m 2/2 answered",
        "• Questions 2/2 answered",
    ] {
        let doc = document(&[
            banner(),
            rows(&[PERSON, "", header, "", "  They are in the list."]),
            composer(),
        ]);
        assert_eq!(kinds(&doc), ["person", "agent"], "{header}: {:?}", doc.blocks);
    }
}
