//! Codex 0.178 in a terminal with a color theme (CONV-127). The live
//! status, its detail, the queued count and the empty input field must
//! not stay in the reply.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, Block, BlockBody, ConversationDocument, IncrementalDocumentBuilder, StatusLine};

const WORKING: &str = include_str!("fixtures/codex-themed-working.txt");
const WORKING_RULE: &str = include_str!("fixtures/codex-themed-working-rule.txt");
const WORKING_DETAIL: &str = include_str!("fixtures/codex-themed-working-detail.txt");
const QUEUE: &str = include_str!("fixtures/codex-themed-queue.txt");
const QUEUE_DETAIL: &str = include_str!("fixtures/codex-themed-queue-detail.txt");
const ALL: [&str; 5] = [WORKING, WORKING_RULE, WORKING_DETAIL, QUEUE, QUEUE_DETAIL];
const THEMED_KEY: &str = "\x1b[0;1;38;2;224;230;241m";
const LIVE_TEXT: [&str; 6] = [
    "esc to interrupt",
    "/bin/bash",
    "Queued follow-up inputs",
    "shift+←",
    "Ask Codex to do anything",
    "for shortcuts",
];

fn read(screen: &str) -> ConversationDocument {
    build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    )
}

fn text(doc: &ConversationDocument) -> String {
    format!("{:?}", doc.blocks)
}

fn reply_blocks(doc: &ConversationDocument) -> &[Block] {
    match doc.blocks.last().map(|b| &b.body) {
        Some(BlockBody::QuestionsWaiting(_)) => &doc.blocks[..doc.blocks.len() - 1],
        _ => &doc.blocks,
    }
}

#[test]
fn codex_themed_live_tail_leaves_only_the_reply() {
    let reference = read(WORKING);
    assert_eq!(reference.blocks.len(), 3, "{reference:?}");
    assert!(matches!(reference.blocks[0].body, BlockBody::Person(_)));
    assert!(matches!(reference.blocks[1].body, BlockBody::Agent(_)));
    assert!(text(&reference).contains("level 3"));
    for screen in ALL {
        let doc = read(screen);
        assert_eq!(doc.validate(), Ok(()));
        assert!(doc.permission_prompt.is_none());
        assert_eq!(reply_blocks(&doc), reference.blocks, "{doc:?}");
        for live in LIVE_TEXT {
            assert!(!text(&doc).contains(live), "{live:?} in {doc:?}");
        }
    }
}

#[test]
fn codex_themed_live_status_stays_the_status() {
    for (screen, label) in [
        (WORKING, "Working (6m 13s • esc to interrupt)"),
        (WORKING_RULE, "Working (6m 13s • esc to interrupt)"),
        (
            WORKING_DETAIL,
            "Reviewing the sample tide request for the north pier (9h 02m 51s • esc to interrupt)",
        ),
        (
            QUEUE,
            "Reviewing the sample tide request for the north pier (9h 02m 51s • esc to interrupt)",
        ),
        (
            QUEUE_DETAIL,
            "Reviewing the sample tide request for the north pier (9h 02m 51s • esc to interrupt)",
        ),
    ] {
        let status = read(screen).status.expect("status");
        assert_eq!(status.text, label);
        assert!(status.is_active_work());
    }
}

#[test]
fn codex_themed_count_only_queue_points_to_terminal() {
    for screen in [QUEUE, QUEUE_DETAIL] {
        let doc = read(screen);
        let last = doc.blocks.last().expect("notice");
        assert_eq!(last.body, BlockBody::QuestionsWaiting(3), "{doc:?}");
        assert!(!doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Question(_))));
        // Any count of questions gives the same notice.
        for (label, count) in [("1 question", 1), ("12 questions", 12)] {
            let changed = read(&screen.replace("3 questions", label));
            assert_eq!(
                changed.blocks.last().map(|b| &b.body),
                Some(&BlockBody::QuestionsWaiting(count))
            );
            assert_eq!(
                horizon_conversation::questions_waiting_label(count),
                format!("{label} waiting. Use Shift+Left in Terminal.")
            );
            assert_eq!(changed.blocks.last().map(|b| b.id), Some(last.id));
        }
    }
}

#[test]
fn codex_themed_updates_match_a_full_read_while_output_grows() {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for screen in [WORKING, QUEUE, QUEUE_DETAIL, WORKING_DETAIL] {
        for extra in ["", "  └ level 4\n", "  └ level 4\n  └ level 5\n"] {
            let grown = screen.replace("level 3\n", &format!("level 3\n{extra}"));
            let input = TerminalLines::from_raw_lines(0, grown.lines());
            let doc = build(AgentKind::Codex, &input, previous.as_ref());
            assert_eq!(builder.build(&input), &doc);
            assert_eq!(doc.blocks, read(&grown).blocks);
            assert!(!text(&doc).contains("esc to interrupt"));
            previous = Some(doc);
        }
    }
}

#[test]
fn codex_themed_rows_need_program_styles() {
    for (screen, change) in [
        // A chromatic key is not the program's own key.
        (QUEUE, THEMED_KEY.replace("224;230;241", "99;168;248")),
        // A key without bold is plain text.
        (QUEUE, THEMED_KEY.replace("0;1;", "0;")),
    ] {
        let changed = screen.replace(THEMED_KEY, &change);
        let doc = read(&changed);
        assert!(!doc.blocks.iter().any(|b| b.body.is_divider()), "{change:?}");
        assert!(text(&doc).contains("shift+←"), "{doc:?}");
    }
    // A detail row that is not dim stays in the reply.
    let plain = WORKING_DETAIL.replace("\x1b[0;2m  └ /bin", "  └ /bin");
    assert_ne!(plain, WORKING_DETAIL);
    assert!(text(&read(&plain)).contains("/bin/bash"));
}

const THEME_GRAY: &str = "38;2;224;230;241";
const PREVIEWS: [&str; 3] = [
    "? Which tide table should the north pier use?",
    "? Which hour should the reading start?",
    "? Which unit should the level use?",
];

/// The same screen with the field drawn between two rules, as in a
/// terminal without a band color.
fn ruled(screen: &str) -> String {
    let rule_tail: Vec<&str> = WORKING_RULE
        .lines()
        .skip_while(|line| !line.starts_with("\x1b[38;2;128;128;128m─"))
        .collect();
    let head: Vec<&str> = screen
        .lines()
        .take_while(|line| !line.contains("48;2;43;47;55"))
        .collect();
    format!("{}\n{}\n", head.join("\n"), rule_tail.join("\n"))
}

const TOOL_RUN: &str = "\x1b[0;1;38;5;2m•\x1b[0m \x1b[0;1mRan\x1b[0m \x1b[0;38;2;137;180;250mtide\x1b[0;38;2;205;214;244m check --station north-pier\x1b[0m\n\x1b[0;2m  └ \x1b[0mlevel 3\n";

fn previews() -> String {
    let previews: Vec<String> = PREVIEWS
        .iter()
        .map(|question| {
            format!(
                "\x1b[38;2;99;168;248m{question}\x1b[0m\n\n  \x1b[38;2;148;226;213m• \x1b[39mFirst\n  \x1b[38;2;148;226;213m• \x1b[39mSecond\x1b[0m"
            )
        })
        .collect();
    previews.join("\n\n")
}

fn status_row(screen: &str) -> &str {
    screen
        .lines()
        .find(|line| line.contains("to interrupt)"))
        .expect("status row")
}

/// The order of a real screen: the reply, the previews, the dim summary of
/// the later tool calls, then the live status.
fn with_previews(screen: &str) -> String {
    assert!(screen.contains(TOOL_RUN), "tool run");
    let summary = "\x1b[2m    ▸ 1 tool call · Ran tide check --station north-pier\x1b[0m";
    screen.replace(TOOL_RUN, &format!("{}\n{summary}\n", previews()))
}

/// Previews right after a tool result. Tool output is indented, so rows in
/// the program's question color at the row start are previews.
fn after_tool_result(screen: &str) -> String {
    let status = status_row(screen);
    screen.replacen(status, &format!("{}\n\n{status}", previews()), 1)
}

// The theme decides the gray of the program's keys and field, so each
// check runs with the fixture gray, another gray and the default color.
fn foregrounds(screen: &str) -> [String; 3] {
    [
        screen.to_owned(),
        screen.replace(THEME_GRAY, "38;2;200;204;210"),
        screen.replace(THEME_GRAY, "39"),
    ]
}

#[test]
fn codex_themed_queue_reads_any_neutral_key_color_and_field() {
    let reference = read(WORKING);
    for screen in [QUEUE, QUEUE_DETAIL] {
        for field in [screen.to_owned(), ruled(screen)] {
            assert_ne!(field.lines().count(), 0);
            for variant in foregrounds(&field) {
                let doc = read(&variant);
                assert_eq!(doc.validate(), Ok(()));
                assert_eq!(reply_blocks(&doc), reference.blocks, "{variant}");
                assert_eq!(
                    doc.blocks.last().map(|b| &b.body),
                    Some(&BlockBody::QuestionsWaiting(3)),
                    "{variant}"
                );
                assert!(doc.status.as_ref().is_some_and(StatusLine::is_active_work));
                for live in LIVE_TEXT {
                    assert!(!text(&doc).contains(live), "{live:?} in {variant}");
                }
            }
        }
    }
}

type Shape = fn(&str) -> String;

#[test]
fn codex_themed_queue_with_previews_gives_the_waiting_card() {
    let bodies = |blocks: &[Block]| blocks.iter().map(|b| b.body.clone()).collect::<Vec<_>>();
    let without_tool = read(&WORKING.replace(TOOL_RUN, ""));
    let shapes: [(Shape, Vec<BlockBody>); 2] = [
        (with_previews, bodies(reply_blocks(&without_tool))),
        (after_tool_result, bodies(reply_blocks(&read(WORKING)))),
    ];
    for (shape, reference) in &shapes {
        for screen in [QUEUE, QUEUE_DETAIL] {
            for field in [screen.to_owned(), ruled(screen)] {
                for variant in foregrounds(&shape(&field)) {
                    let doc = read(&variant);
                    assert_eq!(doc.validate(), Ok(()));
                    let (card, reply) = doc.blocks.split_last().expect("card");
                    assert_eq!(bodies(reply), *reference, "{variant}");
                    let BlockBody::Question(card) = &card.body else {
                        panic!("expected the waiting card in {doc:?}");
                    };
                    assert_eq!(card.title, "The agent asks 3 questions");
                    let titles: Vec<&str> = card.tabs.iter().map(|tab| tab.title.as_str()).collect();
                    assert_eq!(titles, PREVIEWS.map(|p| &p[2..]));
                    assert!(
                        doc.status
                            .as_ref()
                            .is_some_and(horizon_conversation::StatusLine::is_active_work),
                        "{variant}"
                    );
                    for live in LIVE_TEXT {
                        assert!(!text(&doc).contains(live), "{live:?} in {variant}");
                    }
                }
            }
        }
    }
}

#[test]
fn codex_themed_bold_words_in_the_reply_stay_prose() {
    // The same words in bold, away from the live controls, are a reply.
    let quoted = WORKING.replace(
        "I read the tide tables.",
        &format!(
            "Press \x1b[0;1;{THEME_GRAY}mesc\x1b[0m to interrupt) or \x1b[0;1;{THEME_GRAY}mshift+←\x1b[0m to answer."
        ),
    );
    assert_ne!(quoted, WORKING);
    for variant in foregrounds(&quoted) {
        let doc = read(&variant);
        assert!(text(&doc).contains("to interrupt) or"), "{doc:?}");
        assert!(text(&doc).contains("to answer."), "{doc:?}");
    }
}
