//! The Why strip of an away device in a turn that is longer than the conversation tail of the home (CONV-314).

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::emath::RectTransform;
use egui::{CursorIcon, Event, FullOutput, Modifiers, MouseWheelSource, MouseWheelUnit, Rect, TouchPhase, vec2};
use horizon_conversation::{Block, BlockBody, ConversationDocument};
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus, SyncBoardSummary};

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::delivery::draw_with_the_cached_board;
use super::refused_delivery::{HANG_LIMIT, cut_for_slow_link, is_online, run_until, whole_screen};
use super::{click_at, collect_texts, find_text_rect, frame};
use crate::conversation_view::ConversationView;

const HOME: &str = "node-home-bg";
const FIRST: &str = "Compare the tide tables of both stations";
const REQUEST: &str = "Fix the tide-pool build and keep the station report";
const NEXT: &str = "Now show the plan of the week";
const QUESTION: &str = include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/q4-two-questions.txt");
const CHOICE: &str = "SQLite (Recommended)";
const BANNER: &str = concat!(
    "\x1b[38;5;209m ▐▛███▛█   Claude Code v2.1.99\r\n",
    "▝▜██████▀  Opus 5.5 · Claude Max\r\n",
    " ▝▝   ▝▝   Orchard\x1b[0m\r\n\r\n",
);
const COMPACTED: &str = "\x1b[2m∷ \x1b[3mConversation compacted\x1b[0m\r\n\r\n";

fn remote_panel(pair: &SyncedAway) -> String {
    let key = pair.away_app.sync.remote_panel_key(pair.away_panel_id);
    key.expect("remote panel").1
}

fn snapshot(pair: &SyncedAway) -> Option<RemoteConversationSnapshot> {
    let subscriber = pair.away_app.sync.subscriber()?;
    subscriber.remote_conversation(HOME, &remote_panel(pair))
}

fn tail(pair: &SyncedAway) -> Option<Arc<ConversationDocument>> {
    match snapshot(pair)?.status {
        RemoteConversationStatus::Document(document) => Some(document),
        _ => None,
    }
}

fn has_message(document: &ConversationDocument) -> bool {
    document
        .blocks
        .iter()
        .any(|block| matches!(block.body, BlockBody::Person(_)))
}

/// The newest message that the home names in its board, apart from the document.
fn named_by_home(pair: &SyncedAway) -> Option<String> {
    let board = pair.away_app.sync.subscriber()?.board_summary()?;
    let remote = remote_panel(pair);
    let panel = board.panels.into_iter().find(|panel| panel.panel_id == remote)?;
    Some(panel.agent_why?.newest_ask)
}

fn view(pair: &SyncedAway) -> &ConversationView {
    &pair.away_app.panel_render_caches.conversation_views[&pair.away_panel_id]
}

fn strip(pair: &SyncedAway) -> Option<Rect> {
    view(pair).why_strip().last_strip_screen_rect()
}

/// The strip of this frame names `text`. The same text in the conversation below it does not count.
fn strip_names(pair: &SyncedAway, output: &FullOutput, text: &str) -> bool {
    let Some(strip) = strip(pair) else { return false };
    let shown = collect_texts(output);
    shown
        .iter()
        .any(|(shown, rect)| shown.contains(text) && strip.contains(rect.center()))
}

/// One frame of both computers. Returns the frame of the away device.
fn step(pair: &mut SyncedAway, events: Vec<Event>) -> FullOutput {
    let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
    std::thread::sleep(Duration::from_millis(10));
    frame(&pair.away_ctx, &mut pair.away_app, events)
}

/// An away device that shows two messages and a plan.
fn away_with_messages() -> SyncedAway {
    let mut pair = synced_away_claude_panel();
    let start = format!(
        "❯ {FIRST}\n\n● Both tables agree.\n\n❯ {REQUEST}\n\n\
         ● [lane tide] working | title: Fix the build | plan: read; fix; test | 1 done\n\n"
    );
    pair.show_at_home(&whole_screen(&start), "[lane tide]");
    run_until(&mut pair, "the why of the home", |pair| {
        named_by_home(pair).as_deref() == Some(REQUEST)
            && tail(pair).is_some_and(|tail| format!("{tail:?}").contains(REQUEST))
    });
    let output = step(&mut pair, Vec::new());
    assert!(strip_names(&pair, &output, REQUEST), "the strip of the document");
    pair
}

/// Calls with more rows than the tail of the home. Each part joins the part before it in the tail.
fn work(pair: &mut SyncedAway, name: &str) {
    for part in 0..14 {
        let mut rows = String::new();
        for call in 0..50 {
            let _ = write!(rows, "● Bash(echo {name}-{part}-{call})\r\n  ⎿  nominal\r\n\r\n\r\n");
        }
        let last = format!("{name}-{part}-49");
        pair.show_at_home(rows.as_bytes(), &last);
        run_until(pair, "the new rows", |pair| {
            tail(pair).is_some_and(|document| format!("{document:?}").contains(&last))
        });
        // The home reads a busy panel at most one time in a second, and a read that comes too late forgets the
        // messages. That limit is not the subject here, so wait until the home has read the rows.
        run_until(pair, "the read of the home", |pair| {
            pair.home_app
                .board
                .panels
                .iter()
                .all(|panel| !panel.conversation_read_falls_behind())
        });
    }
}

/// Let the agent work until the messages are above the first row that the home sends. This is the state of the fault:
/// a live link, a home that names the message, and a document without it.
fn away_in_a_long_turn() -> SyncedAway {
    let mut pair = away_with_messages();
    work(&mut pair, "station");
    let _ = step(&mut pair, Vec::new());
    assert!(is_online(&pair), "precondition: the link is live");
    assert_eq!(
        named_by_home(&pair).as_deref(),
        Some(REQUEST),
        "precondition: the home names the message"
    );
    assert!(
        !has_message(&tail(&pair).expect("tail")),
        "precondition: the message is above the tail"
    );
    pair
}

#[test]
fn sync_away_why_strip_stays_when_the_message_leaves_the_tail_of_a_long_turn() {
    let mut pair = away_in_a_long_turn();
    let output = step(&mut pair, Vec::new());
    assert!(strip(&pair).is_some(), "the strip went away in the middle of the turn");
    assert!(
        strip_names(&pair, &output, REQUEST),
        "the strip does not name the message"
    );

    // The document wins when it has a message, and no frame shows no strip or goes back to the old text.
    pair.show_at_home(format!("❯ {NEXT}\r\n\r\n● Yes.\r\n").as_bytes(), "● Yes.");
    let until = Instant::now() + HANG_LIMIT;
    let (mut changed, mut named) = (false, false);
    while !(changed && named) {
        assert!(Instant::now() < until, "waiting for the new message");
        named = named_by_home(&pair).as_deref() == Some(NEXT);
        let output = step(&mut pair, Vec::new());
        let new = strip_names(&pair, &output, NEXT);
        assert!(
            new || (!changed && strip_names(&pair, &output, REQUEST)),
            "a wrong frame"
        );
        changed = new;
    }
    assert!(has_message(&tail(&pair).expect("tail")));
}

/// A long answer below `start`. The calls fold to one row, so only an answer gives the view something to scroll.
fn answer_after(pair: &mut SyncedAway, start: &str) {
    let mut answer = start.to_owned();
    for row in 0..60 {
        let _ = write!(answer, "● Reading {row} is nominal.\r\n\r\n");
    }
    pair.show_at_home(answer.as_bytes(), "Reading 59");
    run_until(pair, "the answer", |pair| {
        tail(pair).is_some_and(|document| format!("{document:?}").contains("Reading 59"))
    });
}

/// Scroll up from the end of the answer until an older page brings what `is_loaded` wants.
fn scroll_up_until(
    pair: &mut SyncedAway,
    is_loaded: impl Fn(&SyncedAway) -> bool,
    check: impl Fn(&SyncedAway, &FullOutput),
) {
    let output = step(pair, Vec::new());
    let answer = find_text_rect(&output, "Reading 57").expect("the answer").center();
    let until = Instant::now() + HANG_LIMIT;
    while !is_loaded(pair) {
        assert!(Instant::now() < until, "waiting for the older page");
        let wheel = Event::MouseWheel {
            source: MouseWheelSource::Trackpad,
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, 150.0),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        let output = step(pair, vec![Event::PointerMoved(answer), wheel]);
        check(pair, &output);
    }
}

/// Scroll up in a long turn until an older page brings the message. The strip names it in each frame.
fn away_with_the_page_of_the_message() -> SyncedAway {
    let mut pair = away_in_a_long_turn();
    answer_after(&mut pair, "");
    scroll_up_until(&mut pair, page_has_message, |pair, output| {
        assert!(strip_names(pair, output, REQUEST), "a wrong frame before the page");
    });
    pair
}

fn page_has_message(pair: &SyncedAway) -> bool {
    let history = snapshot(pair).and_then(|snapshot| snapshot.history_document);
    history.is_some_and(|history| has_message(&history))
}

#[test]
fn sync_away_why_strip_keeps_its_text_and_place_when_a_page_joins_and_leaves() {
    let mut pair = away_with_the_page_of_the_message();
    let row = strip(&pair);
    for _ in 0..10 {
        let output = step(&mut pair, Vec::new());
        assert!(strip_names(&pair, &output, REQUEST), "a wrong frame after the page");
        assert_eq!(strip(&pair), row, "the page moved the strip");
    }
    // Only the document knows the place of the message, so the link proves the source.
    let place = strip(&pair).expect("strip").center();
    let _ = click_at(&pair.away_ctx, &mut pair.away_app, place);
    let output = step(&mut pair, Vec::new());
    let link = find_text_rect(&output, "Go to the message").expect("the link").center();
    let _ = click_at(&pair.away_ctx, &mut pair.away_app, link);
    assert!(!view(&pair).why_strip().is_open(), "the link goes to the message");

    // The live bottom releases the page.
    let id = pair.away_panel_id;
    let views = &mut pair.away_app.panel_render_caches.conversation_views;
    views.get_mut(&id).expect("view").jump_to_latest();
    let until = Instant::now() + HANG_LIMIT;
    let mut without_page = 0;
    while without_page < 10 {
        assert!(Instant::now() < until, "waiting for the release of the page");
        let output = step(&mut pair, Vec::new());
        assert!(strip_names(&pair, &output, REQUEST), "a wrong frame at the release");
        assert_eq!(strip(&pair), row, "the release moved the strip");
        without_page += usize::from(!page_has_message(&pair));
    }
}

/// Rows that are in no loaded part can hold a newer message than the pages above them.
#[test]
fn sync_away_why_strip_does_not_go_back_to_a_message_above_a_gap() {
    let mut pair = away_with_the_page_of_the_message();
    pair.show_at_home(format!("❯ {NEXT}\r\n\r\n● Yes.\r\n").as_bytes(), "● Yes.");
    run_until(&mut pair, "the new message", |pair| {
        named_by_home(pair).as_deref() == Some(NEXT) && tail(pair).is_some_and(|tail| has_message(&tail))
    });
    work(&mut pair, "gauge");
    let output = step(&mut pair, Vec::new());
    let now = snapshot(&pair).expect("snapshot");
    assert!(now.history_gap_start.is_some(), "precondition: a gap below the page");
    assert!(page_has_message(&pair), "precondition: the page has the old message");
    assert!(
        !has_message(&tail(&pair).expect("tail")),
        "precondition: the new one is above the tail"
    );
    assert!(
        strip_names(&pair, &output, NEXT),
        "the strip went back to a message above the gap"
    );
}

#[test]
fn sync_away_why_sheet_of_a_long_turn_has_no_link_and_a_click_does_nothing() {
    let mut pair = away_in_a_long_turn();
    let _ = step(&mut pair, Vec::new());
    let place = strip(&pair).expect("strip").center();
    let _ = click_at(&pair.away_ctx, &mut pair.away_app, place);
    let output = step(&mut pair, Vec::new());
    assert!(
        view(&pair).why_strip().is_open(),
        "a click on the strip opens the sheet"
    );
    assert!(view(&pair).is_following_tail());
    let why = view(&pair).why_strip();
    let to_screen = RectTransform::from_to(why.last_strip_rect().expect("strip"), strip(&pair).expect("strip"));
    let sheet = to_screen.transform_rect(why.last_sheet_rect().expect("sheet"));
    let offset = view(&pair).scroll_offset_y();

    let mut rows = collect_texts(&output);
    rows.retain(|(_, rect)| sheet.contains(rect.center()));
    for part in [REQUEST, FIRST, "read", "fix", "test"] {
        assert!(rows.iter().any(|(text, _)| text.contains(part)), "{part}: {rows:?}");
    }
    assert!(
        rows.iter().all(|(text, _)| text != "Go" && text != "Go to the message"),
        "{rows:?}"
    );
    for (text, rect) in rows {
        let output = step(&mut pair, vec![Event::PointerMoved(rect.center())]);
        assert_ne!(output.platform_output.cursor_icon, CursorIcon::PointingHand, "{text}");
        let _ = click_at(&pair.away_ctx, &mut pair.away_app, rect.center());
        let _ = step(&mut pair, Vec::new());
        assert!(view(&pair).why_strip().is_open(), "{text}");
        assert!(view(&pair).is_following_tail(), "{text}: the view lost the newest row");
        assert!(
            (view(&pair).scroll_offset_y() - offset).abs() < 0.5,
            "{text}: the view moved"
        );
    }
}

/// After a restart of the home, or in another conversation of the panel, the last board can name an old message.
#[test]
fn sync_away_why_strip_does_not_show_an_old_message_in_a_new_session() {
    let mut pair = away_with_messages();
    let old_board = board(&pair);
    pair.show_at_home(
        &whole_screen("● Bash(echo new-session)\n  ⎿  nominal\n\n"),
        "new-session",
    );
    run_until(&mut pair, "the new session", |pair| {
        tail(pair).is_some_and(|tail| !has_message(&tail) && format!("{tail:?}").contains("new-session"))
    });
    draw_with_board(&mut pair, &old_board);
    assert_eq!(strip(&pair), None, "the strip shows a message of the old session");
}

/// The row that Horizon writes at a clear, and the screen of the new session.
fn clear_at_home(pair: &SyncedAway) -> String {
    format!("{}\r\n{BANNER}", pair.home_terminal().clear_row_for_test())
}

/// The rows above a clear stay in the terminal, but the home does not offer them.
#[test]
fn sync_away_why_strip_does_not_show_an_old_message_after_a_clear_in_a_long_terminal() {
    let mut pair = away_with_the_page_of_the_message();
    let old_board = board(&pair);
    let clear = clear_at_home(&pair);
    answer_after(&mut pair, &clear);
    run_until(&mut pair, "the clear", |pair| {
        tail(pair).is_some_and(|document| document.has_clear_divider())
    });
    assert!(!has_message(&tail(&pair).expect("tail")));
    assert!(!snapshot(&pair).expect("snapshot").has_more_above);
    assert_no_strip_live_and_in_a_break(&mut pair, &old_board);
}

#[test]
fn sync_away_why_strip_does_not_show_an_old_message_when_only_a_page_has_the_clear() {
    let mut pair = away_in_a_long_turn();
    let old_board = board(&pair);
    pair.show_at_home(clear_at_home(&pair).as_bytes(), "Conversation cleared");
    work(&mut pair, "gauge");
    answer_after(&mut pair, "");
    let page_has_clear = |pair: &SyncedAway| {
        let history = snapshot(pair).and_then(|snapshot| snapshot.history_document);
        history.is_some_and(|history| history.has_clear_divider())
    };
    scroll_up_until(&mut pair, page_has_clear, |_, _| {});
    let now = snapshot(&pair).expect("snapshot");
    assert_eq!(now.history_gap_start, None, "precondition: the page joins the tail");
    assert!(!tail(&pair).expect("tail").has_clear_divider());
    assert_no_strip_live_and_in_a_break(&mut pair, &old_board);
}

/// The board is from before the clear, as it can be for some seconds, and for all of a break.
fn assert_no_strip_live_and_in_a_break(pair: &mut SyncedAway, old_board: &SyncBoardSummary) {
    draw_with_board(pair, old_board);
    assert_eq!(strip(pair), None, "the strip shows a message from before the clear");
    cut_for_slow_link(pair, 300);
    draw_with_board(pair, old_board);
    assert!(!is_online(pair), "precondition: the link is broken");
    assert_eq!(strip(pair), None, "the break brings the old message back");
}

#[test]
fn sync_away_why_strip_stays_when_the_agent_compacts_its_session_in_a_long_turn() {
    let mut pair = away_in_a_long_turn();
    answer_after(&mut pair, &format!("{BANNER}{COMPACTED}"));
    let document = tail(&pair).expect("tail");
    let is_compacted = |block: &Block| matches!(&block.body, BlockBody::Divider(label) if label.contains("compacted"));
    assert!(document.blocks.iter().any(is_compacted), "precondition: the divider");
    for _ in 0..10 {
        let output = step(&mut pair, Vec::new());
        assert!(strip_names(&pair, &output, REQUEST), "the compaction removed the strip");
    }
}

fn board(pair: &SyncedAway) -> SyncBoardSummary {
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.board_summary().expect("board")
}

/// Draw with a board from before the last change at the home. It names the old message.
fn draw_with_board(pair: &mut SyncedAway, board: &SyncBoardSummary) {
    let (ctx, app) = (&pair.away_ctx, &mut pair.away_app);
    app.reconcile_summary_for_test(ctx, "dev-away-bg", board);
    for _ in 0..3 {
        let _ = draw_with_the_cached_board(ctx, app, Vec::new());
    }
    let remote = app.sync.remote_state(pair.away_panel_id).expect("remote state");
    let named = remote.why.as_ref().expect("the old board names the message");
    assert_eq!(named.asks[0].text, REQUEST);
}

#[test]
fn sync_away_question_card_keeps_its_place_through_a_break_in_a_long_turn() {
    let mut pair = away_in_a_long_turn();
    let question = QUESTION.split_once("\n\n").expect("a message and a question").1;
    pair.show_at_home(question.replace('\n', "\r\n").as_bytes(), CHOICE);
    let until = Instant::now() + HANG_LIMIT;
    let mut place = None;
    let mut still = 0;
    while still < 10 {
        assert!(Instant::now() < until, "waiting for the card");
        let output = step(&mut pair, Vec::new());
        let card = find_text_rect(&output, CHOICE);
        still = if card.is_some() && card == place { still + 1 } else { 0 };
        place = card;
    }
    let row = strip(&pair);
    assert!(row.is_some(), "the strip above the card");

    cut_for_slow_link(&mut pair, 300);
    let (mut offline, mut frames) = (0, 0);
    while !is_online(&pair) || frames < 30 {
        assert!(Instant::now() < until, "waiting for the return");
        offline += usize::from(!is_online(&pair));
        let output = step(&mut pair, Vec::new());
        assert_eq!(
            find_text_rect(&output, CHOICE),
            place,
            "the card moved in frame {frames}"
        );
        assert_eq!(strip(&pair), row, "the strip changed in frame {frames}");
        frames += 1;
    }
    assert!(offline > 0, "no frame showed the break");
}
