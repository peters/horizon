use crate::lane::{LANE_SUMMARY_MAX_TEXT_BYTES, LaneState, derive_lane_summary};
use crate::model::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, ListItem, Node};
use crate::why::{WHY_QUESTION_MAX_CHARS, WhyMemory, WhyTail};

fn plain(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn para(text: &str) -> Node {
    Node::Paragraph(vec![plain(text)])
}

fn agent(line: u64, nodes: Vec<Node>) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(nodes),
    }
}

fn person(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Person(vec![para(text)]),
    }
}

fn doc(blocks: Vec<Block>) -> ConversationDocument {
    ConversationDocument {
        blocks,
        ..ConversationDocument::default()
    }
}

fn question_of(blocks: Vec<Block>) -> Option<String> {
    derive_lane_summary(&doc(blocks)).and_then(|lane| lane.question)
}

#[test]
fn question_above_lane_row_waits_fallback_and_neither() {
    let with_q = derive_lane_summary(&doc(vec![
        person(1, "Check the pull request"),
        agent(
            2,
            vec![
                para("All checks passed. Should I merge #218?"),
                para("[lane harbor] needs_you | waits: your yes to merge"),
            ],
        ),
    ]))
    .expect("lane");
    assert_eq!((with_q.state, with_q.fresh), (LaneState::NeedsYou, true));
    assert_eq!(with_q.question.as_deref(), Some("Should I merge #218?"));
    assert!(with_q.text_bytes() <= LANE_SUMMARY_MAX_TEXT_BYTES);

    let waits_only = question_of(vec![agent(
        2,
        vec![
            para("The patch is ready."),
            para("[lane harbor] needs_you | waits: confirm the target branch"),
        ],
    )]);
    assert_eq!(waits_only.as_deref(), Some("confirm the target branch"));
    assert_eq!(
        question_of(vec![agent(2, vec![para("Ready."), para("[lane harbor] needs_you")])]),
        None
    );
}

#[test]
fn stale_lane_other_states_and_two_lanes_in_one_session() {
    let stale = derive_lane_summary(&doc(vec![
        agent(
            2,
            vec![
                para("Should I merge #218?"),
                para("[lane harbor] needs_you | waits: your yes"),
            ],
        ),
        person(5, "Wait until tomorrow"),
    ]))
    .expect("lane");
    assert!(!stale.fresh && stale.question.is_none());

    for state in ["working", "waits", "parked", "done"] {
        let q = question_of(vec![agent(
            2,
            vec![
                para("Should I keep going?"),
                para(&format!("[lane harbor] {state} | waits: CI run")),
            ],
        )]);
        assert_eq!(q, None, "state {state}");
    }

    let newer = derive_lane_summary(&doc(vec![
        agent(
            2,
            vec![para("Merge first?"), para("[lane older] needs_you | waits: first")],
        ),
        agent(
            6,
            vec![para("Should I tag v2?"), para("[lane newer] needs_you | waits: second")],
        ),
    ]))
    .expect("lane");
    assert_eq!(
        (newer.slug.as_str(), newer.question.as_deref()),
        ("newer", Some("Should I tag v2?"))
    );

    let working_newer = derive_lane_summary(&doc(vec![
        agent(
            2,
            vec![para("Merge first?"), para("[lane older] needs_you | waits: first")],
        ),
        agent(6, vec![para("Starting."), para("[lane newer] working")]),
    ]))
    .expect("lane");
    assert_eq!((working_newer.slug.as_str(), working_newer.question), ("newer", None));
}

#[test]
fn list_table_long_cut_quoted_code_and_kept_lane() {
    let list_q = question_of(vec![agent(
        2,
        vec![
            Node::List {
                ordered: false,
                start: 1,
                items: vec![
                    ListItem {
                        task: None,
                        nodes: vec![para("First item.")],
                    },
                    ListItem {
                        task: None,
                        nodes: vec![para("Should I remove the unused fixture?")],
                    },
                ],
            },
            para("[lane harbor] needs_you | waits: your choice"),
        ],
    )]);
    assert_eq!(list_q.as_deref(), Some("Should I remove the unused fixture?"));

    let table_q = question_of(vec![agent(
        2,
        vec![
            Node::Table {
                head: vec![vec![plain("Option")], vec![plain("Choice")]],
                rows: vec![vec![vec![plain("Release")], vec![plain("Deploy tonight?")]]],
            },
            para("[lane harbor] needs_you | waits: your choice"),
        ],
    )]);
    assert_eq!(table_q.as_deref(), Some("Release Deploy tonight?"));

    let long_q = question_of(vec![agent(
        2,
        vec![
            para(&format!("Should we {}?", "a".repeat(300))),
            para("[lane harbor] needs_you"),
        ],
    )])
    .expect("cut question");
    assert_eq!(long_q.chars().count(), WHY_QUESTION_MAX_CHARS);
    assert!(long_q.ends_with('…'));

    let quoted_q = question_of(vec![agent(
        2,
        vec![
            Node::Quote(vec![Node::Code {
                language: Some("rust".into()),
                text: "// Should this fail?".into(),
                tokens: Vec::new(),
            }]),
            para("The code above is only an excerpt from the issue."),
            para("[lane harbor] needs_you | waits: confirm the fix"),
        ],
    )]);
    assert_eq!(quoted_q.as_deref(), Some("confirm the fix"));

    let first = doc(vec![
        person(1, "Check the board"),
        agent(
            5,
            vec![
                para("Should I push the tag?"),
                para("[lane harbor] needs_you | waits: your yes to push"),
            ],
        ),
    ]);
    let second = doc(vec![agent(40, vec![para("Waiting for reply.")])]);
    let mut memory = WhyMemory::default();
    let tail1 = WhyTail {
        start: 0,
        settled_end: 20,
        session_start: Some(0),
    };
    let tail2 = WhyTail {
        start: 20,
        settled_end: 50,
        session_start: None,
    };
    let _ = memory.summarize(None, &first, tail1, false);
    let summary = memory.summarize(Some(&first), &second, tail2, false);
    let kept = summary.lane.expect("kept lane");
    assert_eq!((kept.state, kept.fresh), (LaneState::NeedsYou, true));
    assert_eq!(kept.waits.as_deref(), Some("your yes to push"));
    assert_eq!(kept.question, None, "the rows of the question are above the document");
}
