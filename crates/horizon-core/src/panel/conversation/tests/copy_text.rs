use std::ops::Range;

use horizon_conversation::lane::lane_row_at;
use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, Inline, InlineStyle, ListItem, Node,
    Question, QuestionFocus, QuestionReviewAnswer, ToolCall,
};

use super::super::{TextPoint, copied_text};

fn inline(text: &str) -> Inline {
    Inline {
        text: text.to_owned(),
        style: InlineStyle::NONE,
        link: None,
    }
}

fn paragraph(text: &str) -> Node {
    Node::Paragraph(vec![inline(text)])
}

fn item(task: Option<bool>, nodes: Vec<Node>) -> ListItem {
    ListItem { task, nodes }
}

fn list(items: Vec<ListItem>) -> Node {
    Node::List {
        ordered: false,
        start: 1,
        items,
    }
}

fn code(text: &str) -> Node {
    Node::Code {
        language: Some("rust".to_owned()),
        text: text.to_owned(),
        tokens: Vec::new(),
    }
}

fn row(cells: &[&str]) -> Vec<Vec<Inline>> {
    cells.iter().map(|cell| vec![inline(cell)]).collect()
}

fn document(bodies: Vec<BlockBody>) -> ConversationDocument {
    ConversationDocument {
        blocks: bodies
            .into_iter()
            .zip(1_u64..)
            .map(|(body, id)| Block {
                id: BlockId::new(id * 10),
                body,
            })
            .collect(),
        ..ConversationDocument::default()
    }
}

fn point(block: u64, run: usize, offset: usize) -> TextPoint {
    TextPoint {
        block: BlockId::new(block),
        run,
        offset,
    }
}

const EVERYTHING: Range<TextPoint> = TextPoint {
    block: BlockId(0),
    run: 0,
    offset: 0,
}..TextPoint {
    block: BlockId(u64::MAX),
    run: 0,
    offset: 0,
};

fn all_of(nodes: Vec<Node>) -> String {
    copied_text(&document(vec![BlockBody::Agent(nodes)]), EVERYTHING, true, |_| false)
}

#[test]
fn a_list_keeps_its_numbers_bullets_and_check_marks() {
    let numbered = Node::List {
        ordered: true,
        start: 9,
        items: vec![
            item(
                None,
                vec![
                    paragraph("fill the tank"),
                    list(vec![item(None, vec![paragraph("salt first")])]),
                ],
            ),
            item(None, vec![paragraph("add the crabs")]),
        ],
    };
    let tasks = list(vec![
        item(Some(true), vec![paragraph("pump")]),
        item(Some(false), vec![paragraph("lamp"), paragraph("the blue one")]),
        item(None, vec![paragraph("sand")]),
    ]);

    assert_eq!(
        all_of(vec![paragraph("Steps"), numbered, tasks]),
        "Steps\n\n9. fill the tank\n  - salt first\n10. add the crabs\n\n- [x] pump\n- [ ] lamp\nthe blue one\n- sand"
    );
}

#[test]
fn words_from_one_list_item_have_no_marker() {
    let nodes = vec![list(vec![
        item(None, vec![paragraph("cargo test")]),
        item(None, vec![paragraph("cargo fmt")]),
    ])];
    let doc = document(vec![BlockBody::Agent(nodes)]);
    let copy = |range| copied_text(&doc, range, true, |_| false);

    assert_eq!(copy(point(10, 0, 0)..point(10, 0, 10)), "cargo test");
    assert_eq!(copy(point(10, 0, 0)..point(10, 1, 5)), "- cargo test\n- cargo");
    assert_eq!(copy(point(10, 0, 6)..point(10, 1, 5)), "test\n- cargo");
}

#[test]
fn a_list_item_without_text_gives_its_marker_to_no_other_item() {
    let image = Node::Embed(Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("tide-pool/diagram.png"),
        width: 320,
        height: 200,
        fallback: "tide pool".to_owned(),
    });
    let numbered = Node::List {
        ordered: true,
        start: u64::MAX,
        items: vec![item(None, vec![image]), item(None, vec![paragraph("second")])],
    };

    assert_eq!(all_of(vec![numbered]), format!("{}. second", u64::MAX));
}

#[test]
fn a_list_that_starts_with_a_list_keeps_both_markers() {
    let inner = list(vec![
        item(None, vec![paragraph("one")]),
        item(None, vec![paragraph("two")]),
    ]);

    assert_eq!(all_of(vec![list(vec![item(None, vec![inner])])]), "- - one\n  - two");
}

#[test]
fn a_table_keeps_its_cells_and_rows_apart() {
    let table = Node::Table {
        head: row(&["Tank", "Depth", "Lamp"]),
        rows: vec![row(&["north", "", "on"]), row(&["south"])],
    };

    assert_eq!(
        all_of(vec![table, paragraph("Done")]),
        "Tank\tDepth\tLamp\nnorth\t\ton\nsouth\t\t\n\nDone"
    );
}

#[test]
fn code_and_quotes_copy_as_their_text() {
    let quote = Node::Quote(vec![paragraph("quoted"), code("let a = 1;\n\nlet b = 2;")]);

    assert_eq!(all_of(vec![quote]), "quoted\n\nlet a = 1;\n\nlet b = 2;");
}

#[test]
fn a_range_takes_only_the_text_between_its_ends() {
    let doc = document(vec![
        BlockBody::Person(vec![paragraph("fyll på vann")]),
        BlockBody::Agent(vec![list(vec![
            item(None, vec![paragraph("første")]),
            item(None, vec![paragraph("andre")]),
            item(None, vec![paragraph("tredje")]),
        ])]),
    ]);
    let copy = |range| copied_text(&doc, range, true, |_| false);

    // The marker comes along only when the range starts at the first character.
    assert_eq!(copy(point(10, 0, 5)..point(20, 1, 3)), "på vann\n\n- første\n- and");
    assert_eq!(copy(point(20, 0, 2)..point(20, 0, 4)), "rs");
    assert_eq!(copy(point(20, 0, 2)..point(20, 2, 0)), "rste\n- andre");
    // An end past the text, or in a block that is gone, takes the text that is there.
    assert_eq!(copy(point(20, 2, 3)..point(20, 2, 900)), "dje");
    assert_eq!(copy(point(5, 0, 3)..point(10, 0, 4)), "fyll");
    assert_eq!(copy(point(20, 1, 2)..point(20, 1, 2)), "");
}

#[test]
fn a_tool_run_gives_its_text_only_when_it_is_open() {
    let call = |name: &str, argument: &str, preview: &[&str]| ToolCall {
        name: name.to_owned(),
        argument: argument.to_owned(),
        preview: preview.iter().map(|line| (*line).to_owned()).collect(),
    };
    let doc = document(vec![
        BlockBody::Person(vec![paragraph("check")]),
        BlockBody::ToolRun(vec![
            call("Bash", "ls tanks", &["north", "", "south"]),
            call("Read", "", &["salt"]),
        ]),
        BlockBody::Agent(vec![paragraph("done")]),
    ]);

    assert_eq!(
        copied_text(&doc, EVERYTHING, true, |id| id == BlockId::new(20)),
        "check\n\nls tanks\nnorth\n\nsouth\nsalt\n\ndone"
    );
    assert_eq!(copied_text(&doc, EVERYTHING, true, |_| false), "check\n\ndone");
}

#[test]
fn a_question_gives_its_title_prompt_and_answers() {
    let doc = document(vec![BlockBody::Question(Question {
        title: "Which tank?".to_owned(),
        prompt: Some("Both are empty".to_owned()),
        options: Vec::new(),
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: vec![QuestionReviewAnswer {
            question: "Lamp".to_owned(),
            answer: "blue".to_owned(),
        }],
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    })]);

    assert_eq!(
        copied_text(&doc, EVERYTHING, true, |_| false),
        "Which tank?\nBoth are empty\nLamp: blue"
    );
}

#[test]
fn lane_rows_copy_as_the_view_shows_them() {
    let nodes = vec![
        paragraph("Report"),
        paragraph("[lane tanks] working | title: Fill the tanks"),
        paragraph("[lane lamps] done | title: Fit the lamps"),
    ];
    let shown = |idx| lane_row_at(&nodes, idx).expect("a lane row").row_text();
    let expected = format!("Report\n\n{}\n{}", shown(1), shown(2));
    let raw = "Report\n\n[lane tanks] working | title: Fill the tanks\n\n[lane lamps] done | title: Fit the lamps";
    let doc = document(vec![BlockBody::Agent(nodes.clone())]);

    assert_eq!(copied_text(&doc, EVERYTHING, true, |_| false), expected);
    assert_eq!(copied_text(&doc, EVERYTHING, false, |_| false), raw);
}

#[test]
fn show_rows_copy_as_the_view_shows_them() {
    let nodes = vec![
        paragraph("Done with the login screen."),
        paragraph("[show demo] Login walkthrough | film: demo.mp4 | says: Ready."),
        paragraph("[lane demo] working | 1 done"),
    ];
    let expected = "Done with the login screen.\n\nShows Login walkthrough film\nWorking demo";
    let raw = "Done with the login screen.\n\n[show demo] Login walkthrough | film: demo.mp4 | says: Ready.\n\n[lane demo] working | 1 done";
    let doc = document(vec![BlockBody::Agent(nodes)]);

    assert_eq!(copied_text(&doc, EVERYTHING, true, |_| false), expected);
    assert_eq!(copied_text(&doc, EVERYTHING, false, |_| false), raw);
}
