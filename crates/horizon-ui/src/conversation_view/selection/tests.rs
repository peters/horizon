//! What a copy gives for each kind of transcript text, and what ends a selection.

use std::time::Duration;

use egui::{
    Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2, ViewportId, pos2,
};
use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BACKGROUND_NOTICE_TOOL_NAME, Block, BlockBody, BlockId, ConversationDocument, ListItem, Node, Question,
    QuestionFocus, QuestionReviewAnswer, ToolCall,
};

use super::super::cache::{content_hash_count, reset_content_hash_count};
use super::super::tests::{plain, test_ctx};
use super::super::{ConversationView, ConversationViewOptions};
use super::{has_selected_text, with_window};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

struct Scene {
    ctx: Context,
    view: ConversationView,
    doc: ConversationDocument,
    options: ConversationViewOptions,
    size: Vec2,
}

impl Scene {
    fn new(bodies: Vec<BlockBody>, options: ConversationViewOptions) -> Self {
        let blocks = (1..).zip(bodies).map(|(id, body)| Block {
            id: BlockId::new(id),
            body,
        });
        let mut scene = Self {
            ctx: test_ctx(),
            view: ConversationView::new(521),
            doc: ConversationDocument::from_parts(true, blocks.collect(), None, 1, Vec::new()),
            options,
            size: Vec2::new(936.0, 1800.0),
        };
        for _ in 0..3 {
            scene.frame(Vec::new());
        }
        scene
    }

    /// Show `blocks` as the history `generation` of the panel.
    fn show_history(&mut self, blocks: &[Block], generation: u64) {
        let revision = self.doc.revision + 1;
        self.doc = ConversationDocument::from_parts(true, blocks.to_vec(), None, revision, Vec::new());
        self.options.history.history_generation = generation;
        for _ in 0..3 {
            self.frame(Vec::new());
        }
    }

    fn agent(nodes: Vec<Node>) -> Self {
        Self::new(vec![BlockBody::Agent(nodes)], ConversationViewOptions::default())
    }

    fn frame(&mut self, mut events: Vec<Event>) -> FullOutput {
        let modifiers = events
            .iter()
            .find_map(|event| match event {
                Event::PointerButton { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default();
        if !events.is_empty() {
            events.insert(0, Event::ModifiersChanged(modifiers));
        }
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..RawInput::default()
        };
        self.ctx
            .run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let output = self.view.show(ui, &self.doc, self.options);
                    assert!(output.actions.is_empty(), "a selection asks for no action");
                });
            })
            .discard_textures()
    }

    /// Place of `words` on the screen.
    fn rect_of(&mut self, words: &str) -> Rect {
        let output = self.frame(Vec::new());
        output
            .shapes
            .iter()
            .find_map(|clipped| painted_words(&clipped.shape, words))
            .unwrap_or_else(|| panic!("{words:?} is not on the screen"))
    }

    fn press(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.frame(vec![Event::PointerMoved(pos), button(pos, true, modifiers)]);
    }

    fn release(&mut self, pos: Pos2) {
        self.frame(vec![button(pos, false, Modifiers::NONE)]);
    }

    fn click(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.press(pos, modifiers);
        self.release(pos);
    }

    /// Select from the start of `first` to the end of `last`.
    fn select(&mut self, first: &str, last: &str) {
        let (first, last) = (self.rect_of(first), self.rect_of(last));
        let end = pos2(last.right() - 0.5, last.center().y);
        self.press(pos2(first.left() + 0.5, first.center().y), Modifiers::NONE);
        self.frame(vec![Event::PointerMoved(end)]);
        self.release(end);
    }

    fn copy(&mut self) -> Option<String> {
        let commands = self.frame(vec![Event::Copy]).platform_output.commands;
        commands.into_iter().find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
    }

    fn copy_between(&mut self, first: &str, last: &str) -> String {
        self.select(first, last);
        self.copy().expect("the selection copies its text")
    }
}

fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn painted_words(shape: &Shape, words: &str) -> Option<Rect> {
    match shape {
        Shape::Vec(children) => children.iter().find_map(|child| painted_words(child, words)),
        Shape::Text(text) => {
            let painted = text.galley.text();
            let byte = painted.find(words)?;
            let start = painted[..byte].chars().count();
            let cursor = |chars: usize| text.galley.pos_from_cursor(egui::text::CCursor::new(chars));
            let rect = cursor(start).union(cursor(start + words.chars().count()));
            Some(rect.translate(text.pos.to_vec2()))
        }
        _ => None,
    }
}

fn paragraph(text: &str) -> Node {
    Node::Paragraph(vec![plain(text)])
}

fn item(task: Option<bool>, nodes: Vec<Node>) -> ListItem {
    ListItem { task, nodes }
}

fn list(ordered: bool, items: Vec<ListItem>) -> Node {
    Node::List {
        ordered,
        start: 1,
        items,
    }
}

fn table(head: &[&str], rows: &[&[&str]]) -> Node {
    let cells = |row: &[&str]| row.iter().map(|cell| vec![plain(cell)]).collect::<Vec<_>>();
    Node::Table {
        head: cells(head),
        rows: rows.iter().map(|row| cells(row)).collect(),
    }
}

/// One block of each kind. Each text run has words that no other run has.
fn every_kind_of_block() -> Vec<BlockBody> {
    vec![
        BlockBody::Person(vec![paragraph("anchor")]),
        BlockBody::Agent(vec![
            Node::Heading {
                level: 2,
                text: vec![plain("beacon")],
            },
            paragraph("capstan"),
            list(
                true,
                vec![
                    item(
                        None,
                        vec![
                            paragraph("dinghy"),
                            list(false, vec![item(None, vec![paragraph("estuary")])]),
                        ],
                    ),
                    item(Some(true), vec![paragraph("foghorn")]),
                ],
            ),
            Node::Quote(vec![paragraph("gangway")]),
            Node::Code {
                language: Some("text".to_owned()),
                text: "harbour\nislet".to_owned(),
                tokens: Vec::new(),
            },
            table(&["jetty", "keel"], &[&["lagoon"], &["mooring", "nautical"]]),
            paragraph("oar"),
        ]),
        BlockBody::ToolRun(vec![
            ToolCall {
                name: "Bash".to_owned(),
                argument: "pier".to_owned(),
                preview: vec!["quay".to_owned(), "rudder".to_owned()],
            },
            ToolCall {
                name: "Read".to_owned(),
                argument: "sextant".to_owned(),
                preview: Vec::new(),
            },
        ]),
        BlockBody::ToolRun(vec![ToolCall {
            name: BACKGROUND_NOTICE_TOOL_NAME.to_owned(),
            argument: "The watch".to_owned(),
            // The row shows the first line also while the run is closed.
            preview: vec!["ended".to_owned(), "windlass".to_owned()],
        }]),
        BlockBody::Divider("Conversation cleared".to_owned()),
        BlockBody::QuestionsWaiting(2),
        BlockBody::Question(Question {
            title: "tidal".to_owned(),
            prompt: Some("upwind".to_owned()),
            options: Vec::new(),
            multi_select: false,
            tabs: Vec::new(),
            active_tab: None,
            review: vec![QuestionReviewAnswer {
                question: "vessel".to_owned(),
                answer: "wharf".to_owned(),
            }],
            allow_free_text: false,
            focus: QuestionFocus::Choice,
            cursor: None,
        }),
        BlockBody::Agent(vec![
            paragraph("[lane buoy] working | title: yawl"),
            paragraph("zephyr"),
        ]),
    ]
}

/// The view counts the labels that it paints, and the copy walks the document.
/// A label that only one of them knows moves every later word of its block.
#[test]
fn each_painted_word_copies_as_itself() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let always = [
        "anchor", "beacon", "capstan", "dinghy", "estuary", "foghorn", "gangway", "harbour", "islet", "jetty", "keel",
        "lagoon", "mooring", "nautical", "oar", "tidal", "upwind", "vessel", "wharf", "yawl", "zephyr",
    ];
    let in_open_runs = ["pier", "quay", "rudder", "sextant", "windlass"];
    for (open, lane_rows) in [(true, true), (false, false)] {
        let options = ConversationViewOptions {
            expand_tool_runs_by_default: open,
            lane_rows,
            ..ConversationViewOptions::default()
        };
        let mut scene = Scene::new(every_kind_of_block(), options);
        for word in always.iter().chain(in_open_runs.iter().filter(|_| open)) {
            let center = scene.rect_of(word).center();
            scene.click(center, Modifiers::NONE);
            scene.click(center, Modifiers::NONE);
            assert_eq!(
                scene.copy().as_deref(),
                Some(*word),
                "open {open}, lane rows {lane_rows}"
            );
        }
    }
}

#[test]
fn a_paragraph_in_many_pieces_is_one_text() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let lines: Vec<String> = (10..60).map(|n| format!("sounding {n}")).collect();
    let mut scene = Scene::agent(vec![paragraph(&lines.join("\n")), paragraph("Next stop.")]);
    // The second round paints from the cache.
    for _ in 0..2 {
        assert_eq!(
            scene.copy_between("sounding 12", "sounding 55"),
            lines[2..=45].join("\n")
        );
    }
    assert_eq!(
        scene.copy_between("sounding 58", "Next"),
        "sounding 58\nsounding 59\n\nNext"
    );
}

#[test]
fn copied_lists_keep_their_numbers_and_check_marks() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let copied = |ordered, [first, second]: [Option<bool>; 2]| {
        let items = vec![
            item(first, vec![paragraph("Stop the job")]),
            item(second, vec![paragraph("Copy the file")]),
        ];
        Scene::agent(vec![list(ordered, items)]).copy_between("Stop the job", "Copy the file")
    };
    assert_eq!(copied(true, [None; 2]), "1. Stop the job\n2. Copy the file");
    assert_eq!(copied(false, [None; 2]), "- Stop the job\n- Copy the file");
    assert_eq!(
        copied(false, [Some(true), Some(false)]),
        "- [x] Stop the job\n- [ ] Copy the file"
    );
}

/// The program puts its thinking and its calls in one row (`CONV-325`).
#[test]
fn an_open_tool_row_shows_and_copies_its_failed_calls() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let options = ConversationViewOptions {
        expand_tool_runs_by_default: true,
        ..ConversationViewOptions::default()
    };
    for (row, name, calls) in [
        (
            "read 1 file, called demo · 1 failed",
            "Read",
            "1 file, called demo · 1 failed",
        ),
        ("read 1 file, did not run 1 call", "Read", "1 file, did not run 1 call"),
        ("did not run 1 call", "Did not run", "1 call"),
    ] {
        let row = format!("  \x1b[38;2;168;168;168mThought for 1s, {row} (ctrl+o to expand)\x1b[0m");
        let source = TerminalLines::from_raw_lines(0, ["❯ Look at the beds.", "", &row, "", "● Done."]);
        let bodies = build(AgentKind::Claude, &source, None).blocks.into_iter();
        let mut scene = Scene::new(bodies.map(|block| block.body).collect(), options);
        assert_eq!(scene.copy_between(calls, calls), calls);
        scene.rect_of(name);
    }
}

#[test]
fn copied_table_cells_stay_apart() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut scene = Scene::agent(vec![table(
        &["Name", "Place"],
        &[&["Tide gauge", "North pier"], &["Buoy", "Bay"]],
    )]);
    assert_eq!(scene.copy_between("Tide gauge", "North pier"), "Tide gauge\tNorth pier");
    assert_eq!(
        scene.copy_between("Place", "Buoy"),
        "Place\nTide gauge\tNorth pier\nBuoy"
    );
}

#[test]
fn three_clicks_select_a_line_and_shift_moves_the_end() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut scene = Scene::agent(vec![
        paragraph("High tide today\nLow tide at six"),
        paragraph("Next stop."),
    ]);
    let low = scene.rect_of("Low").center();
    for _ in 0..3 {
        scene.click(low, Modifiers::NONE);
    }
    assert_eq!(scene.copy().as_deref(), Some("Low tide at six"));

    scene.select("High", "High");
    let end = scene.rect_of("Next");
    scene.click(pos2(end.right() - 0.5, end.center().y), Modifiers::SHIFT);
    assert_eq!(
        scene.copy().as_deref(),
        Some("High tide today\nLow tide at six\n\nNext")
    );
}

#[test]
fn a_click_and_escape_end_the_selection() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut scene = Scene::agent(vec![paragraph("High tide today"), paragraph("Next stop.")]);
    let on_text = scene.rect_of("Next").center();
    let beside_text = pos2(3.0, on_text.y + 300.0);
    for pos in [on_text, beside_text] {
        scene.select("High", "today");
        assert!(has_selected_text(&scene.ctx));
        scene.click(pos, Modifiers::NONE);
        assert!(!has_selected_text(&scene.ctx), "a click at {pos:?}");
        assert_eq!(scene.copy(), None, "a click at {pos:?}");
    }
    scene.select("High", "today");
    scene.frame(vec![Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(scene.copy(), None, "after Escape");
}

fn message(line: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(vec![paragraph(text)]),
    }
}

/// The last lines of a session, as a mirrored panel shows them before older pages.
fn tide_table() -> Vec<Block> {
    [(40, "Morning tide"), (44, "Evening tide"), (48, "Night tide")]
        .map(|(line, text)| message(line, text))
        .to_vec()
}

fn scene_with_selected_evening_tide() -> Scene {
    let mut scene = Scene::new(Vec::new(), ConversationViewOptions::default());
    scene.show_history(&tide_table(), 1);
    scene.select("Evening tide", "Evening tide");
    assert!(has_selected_text(&scene.ctx));
    scene
}

/// A new stream of a mirrored panel can count its lines from the start again.
#[test]
fn a_selection_ends_with_its_document() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let other_text = [(40, "First buoy"), (44, "Second buoy"), (48, "Third buoy")];
    let fewer_lines = [(1, "First buoy"), (5, "Second buoy"), (9, "Third buoy")];
    let more_lines = [(80, "First buoy"), (84, "Second buoy"), (88, "Third buoy")];
    for session in [other_text, fewer_lines, more_lines] {
        let mut scene = scene_with_selected_evening_tide();
        scene.show_history(&session.map(|(line, text)| message(line, text)), 2);
        assert!(!has_selected_text(&scene.ctx), "{session:?}");
        assert_eq!(scene.copy(), None, "{session:?}");
    }
}

#[test]
fn a_selection_stays_while_its_document_grows_and_shrinks() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let table = tide_table();
    let older = [&[message(36, "Dawn tide")], table.as_slice()].concat();
    let newer = [table.as_slice(), &[message(52, "Late tide")]].concat();
    let released = newer[2..].to_vec();
    let grown = [&table[..1], &[message(44, "Evening tide is high")], &table[2..]].concat();
    let grown_at_the_start = grown[1..].to_vec();
    for history in [older, newer, released, grown, grown_at_the_start] {
        let mut scene = scene_with_selected_evening_tide();
        scene.show_history(&history, 2);
        assert_eq!(scene.copy().as_deref(), Some("Evening tide"), "{history:?}");
    }
}

/// One end moved, the other is gone, and the line of the first now has another message.
#[test]
fn a_selection_ends_when_one_of_its_messages_moved_and_the_other_is_gone() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut scene = Scene::new(Vec::new(), ConversationViewOptions::default());
    scene.show_history(&tide_table(), 1);
    scene.select("Evening tide", "Night tide");
    scene.show_history(&[message(40, "Evening tide"), message(44, "Harbour rules")], 1);
    assert_eq!(scene.copy(), None);
}

/// The painter and the walk of the document agree on the text of each block, open and closed.
#[test]
fn each_painted_label_is_a_run_of_its_block() {
    let _guard = with_theme(ResolvedTheme::Dark);
    for (open, lane_rows) in [(true, true), (true, false), (false, true), (false, false)] {
        let options = ConversationViewOptions {
            expand_tool_runs_by_default: open,
            lane_rows,
            ..ConversationViewOptions::default()
        };
        let mut scene = Scene::new(every_kind_of_block(), options);
        let anchor = scene.rect_of("anchor").center();
        scene.click(anchor, Modifiers::NONE);
        let painted = with_window(&scene.ctx, |window| std::mem::take(&mut window.painted));
        for block in &scene.doc.blocks {
            let runs = horizon_core::block_text_runs(block, lane_rows, open);
            let labels: Vec<_> = painted.iter().filter(|(place, _)| place.block == block.id).collect();
            let state = format!("open {open}, lane rows {lane_rows}: {:?}", block.body);
            for (place, text) in &labels {
                let run = runs
                    .get(place.run)
                    .unwrap_or_else(|| panic!("no run for {text:?}, {state}"));
                let from_place: String = run.text.chars().skip(place.offset).collect();
                assert!(
                    from_place.starts_with(text.as_str()),
                    "{text:?} is not in {from_place:?}, {state}"
                );
            }
            for (index, run) in runs.iter().enumerate() {
                let is_painted = labels.iter().any(|(place, _)| place.run == index);
                assert!(is_painted, "{:?} is not painted, {state}", run.text);
            }
        }
    }
}

/// A full history of 16 pages, a selection and streamed text at the end.
#[test]
fn streamed_text_does_not_search_the_document_for_the_selection() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut blocks: Vec<Block> = (0..3_000)
        .map(|n| message(n, &format!("Watch {n} is quiet. {}", "The tide is low. ".repeat(20))))
        .collect();
    let mut scene = Scene::new(Vec::new(), ConversationViewOptions::default());
    scene.show_history(&blocks, 1);
    scene.select("Watch 2998", "Watch 2998");
    reset_content_hash_count();
    scene.frame(Vec::new());
    assert_eq!(content_hash_count(), 0, "a frame without a new document");

    let hashes_of = |scene: &mut Scene, ends: [u64; 2], blocks: &[Block]| {
        let doc = ConversationDocument::from_parts(true, blocks.to_vec(), None, 99, Vec::new());
        reset_content_hash_count();
        let ends = ends.map(BlockId::new);
        let found = scene.view.virtual_list.selection_successors(ends, &doc, || false);
        assert_eq!(found, Some(ends));
        content_hash_count()
    };
    blocks[2_999] = message(2_999, "Watch 2999 is quiet. The tide is low. Then");
    assert_eq!(hashes_of(&mut scene, [0, 2_998], &blocks), 2, "one for each end");
    assert_eq!(
        hashes_of(&mut scene, [2_998, 2_999], &blocks),
        3,
        "and the message before the one that grows"
    );
    let all = hashes_of(&mut scene, [5, 2_998], &blocks[200..]);
    assert!(
        (2_800..2_810).contains(&all),
        "{all}: one search on the update that releases an end"
    );

    scene.show_history(&blocks[200..], 2);
    blocks[2_999] = message(2_999, "Watch 2999 is quiet. The tide is low. Then it comes");
    assert!(hashes_of(&mut scene, [5, 2_998], &blocks[200..]) <= 4, "a released end");
    assert!(
        hashes_of(&mut scene, [5, 2_998], &blocks[400..]) <= 4,
        "the next released page"
    );
}

/// The view releases old pages at the end of the transcript and loads them again one by one.
#[test]
fn a_selection_over_a_page_border_stays_until_all_of_it_is_loaded_again() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let all = [tide_table(), vec![message(52, "Late tide")]].concat();
    let mut scene = Scene::new(Vec::new(), ConversationViewOptions::default());
    scene.show_history(&all, 1);
    scene.select("Morning tide", "Night tide");
    for first in [3, 2, 0] {
        scene.show_history(&all[first..], 1);
        assert_eq!(
            scene.copy().as_deref(),
            Some("Morning tide\n\nEvening tide\n\nNight tide"),
            "from block {first}"
        );
    }
}

/// An agent that clears its log and prints the same messages gives them other lines.
#[test]
fn a_selection_follows_a_message_that_the_agent_prints_again() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut scene = scene_with_selected_evening_tide();
    let again: Vec<Block> = tide_table()
        .into_iter()
        .map(|block| Block {
            id: BlockId::new(block.id.line() + 60),
            ..block
        })
        .collect();
    scene.show_history(&again, 2);
    // After typed text, only a selection on the screen stays.
    scene.frame(vec![Event::Text("n".to_owned())]);
    assert_eq!(scene.copy().as_deref(), Some("Evening tide"));
}

#[test]
fn a_selection_at_rest_asks_for_no_frame() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let mut scene = Scene::agent(vec![paragraph("High tide today")]);
    scene.select("High", "today");
    let mut delay = Duration::ZERO;
    for _ in 0..60 {
        delay = scene.frame(Vec::new()).viewport_output[&ViewportId::ROOT].repaint_delay;
    }
    assert_eq!(delay, Duration::MAX);
    assert_eq!(scene.copy().as_deref(), Some("High tide today"));
}

#[test]
fn the_scroll_bar_keeps_the_selection() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let nodes = (100..200).map(|n| paragraph(&format!("sounding {n}"))).collect();
    let mut scene = Scene::agent(nodes);
    scene.select("sounding 190", "sounding 191");
    let right = scene.view.last_scroll_rect().right();
    let grip = pos2(right - 3.0, 1700.0);
    scene.press(grip, Modifiers::NONE);
    scene.frame(vec![Event::PointerMoved(pos2(grip.x, 200.0))]);
    scene.release(pos2(grip.x, 200.0));
    scene.rect_of("sounding 120");
    assert_eq!(scene.copy().as_deref(), Some("sounding 190\n\nsounding 191"));
}
