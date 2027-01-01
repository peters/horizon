//! The message field and the waiting messages below the terminal of a full-screen agent (`CONV-357`).

use std::time::{Duration, Instant};

use egui::{Event, FullOutput, Key, Modifiers, Rect};
use horizon_core::{PanelAgentState, PanelId, PanelKind, PanelView, ReportedTurn, TurnReport, current_unix_millis};

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::refused_delivery::run_until;
use super::reported_turn::FullScreen;
use super::{HorizonApp, click_at, collect_texts, find_text_rect, frame, key_press, key_release, take_writes};

const SCREEN: &str = "A screen that Horizon does not read";
const NOTHING: [Vec<u8>; 0] = [];

fn settled(ctx: &egui::Context, app: &mut HorizonApp) -> FullOutput {
    for _ in 0..3 {
        let _ = frame(ctx, app, Vec::new());
    }
    frame(ctx, app, Vec::new())
}

fn shows(output: &FullOutput, exact: &str) -> bool {
    collect_texts(output).iter().any(|(text, _)| text == exact)
}

fn letter(key: Key, text: &str) -> Vec<Event> {
    vec![
        key_press(key, Modifiers::NONE),
        Event::Text(text.into()),
        key_release(key, Modifiers::NONE),
    ]
}

fn draft(app: &HorizonApp, id: PanelId) -> &str {
    &app.panel_render_caches.conversation_composers[&id].draft.text
}

impl FullScreen {
    fn show(&mut self) -> FullOutput {
        settled(&self.ctx, &mut self.app)
    }

    fn press(&mut self, key: Key, text: &str) {
        let _ = frame(&self.ctx, &mut self.app, letter(key, text));
        let _ = frame(&self.ctx, &mut self.app, Vec::new());
    }

    fn screen_rect(&mut self) -> Rect {
        find_text_rect(&self.show(), SCREEN).expect("the terminal")
    }

    fn click_terminal(&mut self) {
        let at = self.screen_rect().center();
        let _ = click_at(&self.ctx, &mut self.app, at);
    }

    fn field_rect(&mut self) -> Rect {
        find_text_rect(&self.show(), "Message the agent").expect("the empty message field")
    }
}

#[test]
fn a_full_screen_agent_that_reports_its_turn_has_the_field_below_its_terminal() {
    for (kind, name) in [(PanelKind::Grok, "Grok"), (PanelKind::Pi, "Pi")] {
        let mut home = FullScreen::new(kind);
        let output = home.show();
        assert!(shows(&output, "· Full-screen app"), "{kind:?}: no report, so no field");

        home.reports(ReportedTurn::Works);
        let output = home.show();
        let terminal = find_text_rect(&output, SCREEN).expect("the terminal stays");
        assert!(terminal.bottom() < home.field_rect().top(), "{kind:?}");
        assert!(
            !shows(&output, "· Full-screen app"),
            "{kind:?}: this is its Conversation view"
        );
        assert!(!shows(
            &output,
            "Conversation view is not available for this output. Your draft is kept."
        ));

        home.press(Key::A, "a");
        assert_eq!(draft(&home.app, home.id), "a", "{kind:?}: the field has the keys");
        home.press(Key::Enter, "");
        home.submit("Only the locks");
        assert_eq!(home.waiting(), [false, false], "{kind:?}");
        assert_eq!(take_writes(&home.writes), NOTHING, "{kind:?}");
        let output = home.show();
        for text in ["a", "Only the locks", "2 not sent yet", "Send all now"] {
            assert!(shows(&output, text), "{kind:?}: {text}");
        }
        assert!(shows(&output, &format!("When {name} is done")), "{kind:?}");
        let bubble = find_text_rect(&output, "Only the locks").expect("bubble");
        let terminal = find_text_rect(&output, SCREEN).expect("the terminal stays");
        assert!(terminal.bottom() < bubble.top() && bubble.bottom() < home.field_rect().top());

        // The Terminal tab is as before: no field, and the number of the messages beside the tabs.
        home.app
            .set_panel_conversation_view(&home.ctx, home.id, PanelView::Terminal);
        let output = home.show();
        assert!(
            !shows(&output, "Only the locks") && shows(&output, "2 not sent yet"),
            "{kind:?}"
        );
    }
}

#[test]
fn a_question_of_a_full_screen_agent_gets_its_answer_in_the_terminal_only() {
    let mut home = FullScreen::new(PanelKind::Grok);
    home.two_wait_while_it_works();
    let _ = home.show();
    home.reports(ReportedTurn::Asks);
    let output = home.show();
    assert!(shows(&output, "Grok waits for your answer in the terminal."));
    assert!(shows(&output, "When you have answered"));
    assert!(!shows(&output, "Send all now"));

    // The letters of a message and the Enter after them choose nothing.
    home.press(Key::N, "n");
    assert_eq!(draft(&home.app, home.id), "n");
    home.press(Key::Enter, "");
    assert_eq!(draft(&home.app, home.id), "n");
    assert_eq!(take_writes(&home.writes), NOTHING);
    assert!(shows(&home.show(), "Not sent. Answer in the terminal first."));

    home.click_terminal();
    home.press(Key::Num4, "4");
    assert_eq!(take_writes(&home.writes), [b"4".to_vec()], "the answer");
    assert_eq!(draft(&home.app, home.id), "n");

    home.reports(ReportedTurn::Works);
    let output = home.show();
    assert!(shows(&output, "When Grok is done") && shows(&output, "Send all now"));
    home.press(Key::O, "o");
    assert_eq!(
        take_writes(&home.writes),
        NOTHING,
        "the field has the keys after the answer"
    );
    assert_eq!(draft(&home.app, home.id), "no");
}

#[test]
fn a_click_moves_the_keys_between_the_terminal_and_the_field_below_it() {
    let mut home = FullScreen::new(PanelKind::Pi);
    home.reports(ReportedTurn::Rests);
    let _ = home.show();
    home.click_terminal();
    home.press(Key::A, "a");
    assert_eq!(take_writes(&home.writes), [b"a".to_vec()]);
    let _ = home.field_rect();

    let other = home.app.board.create_workspace("Other");
    home.app.board.focus_workspace(other);
    home.app.board.focused = None;
    let _ = home.show();
    home.app.focus_panel_and_sync_composer(home.id);
    let _ = home.show();
    home.press(Key::B, "b");
    assert_eq!(
        take_writes(&home.writes),
        [b"b".to_vec()],
        "the keys stay where they were"
    );

    let field = home.field_rect().center();
    let _ = click_at(&home.ctx, &mut home.app, field);
    home.press(Key::C, "c");
    assert_eq!(take_writes(&home.writes), NOTHING);
    assert_eq!(draft(&home.app, home.id), "c");

    let hand_over = vec![key_press(Key::Escape, Modifiers::CTRL)];
    let _ = frame(&home.ctx, &mut home.app, hand_over);
    let _ = home.show();
    home.press(Key::D, "d");
    assert_eq!(take_writes(&home.writes), [b"d".to_vec()], "Ctrl+Escape moves the keys");
    assert_eq!(draft(&home.app, home.id), "c", "the draft stays");
}

/// Claude stands here for an agent on its own full screen: the home publishes the turn of each such agent.
fn away_with_a_full_screen_agent() -> SyncedAway {
    let mut pair = synced_away_claude_panel();
    pair.show_at_home(format!("\x1b[?1049h\x1b[2J\x1b[H{SCREEN}").as_bytes(), SCREEN);
    home_reports(&pair, ReportedTurn::Works);
    pair.away_app.board.focus(pair.away_panel_id);
    run_until(&mut pair, "the turn on the away device", |pair| {
        pair.away_app.live_panel_agent_state(pair.away_panel_id, pair.t0) == Some(PanelAgentState::Working)
    });
    pair
}

fn home_reports(pair: &SyncedAway, turn: ReportedTurn) {
    pair.home_terminal().note_turn_report(Some(TurnReport {
        turn,
        updated_at_millis: current_unix_millis(),
    }));
}

/// Paint both computers until the away device shows what `done` looks for.
fn paint_until(pair: &mut SyncedAway, what: &str, done: impl Fn(&FullOutput) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        let output = frame(&pair.away_ctx, &mut pair.away_app, Vec::new());
        if done(&output) {
            return;
        }
        assert!(Instant::now() < until, "{what}: {:?}", collect_texts(&output));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sync_away_device_has_the_field_below_the_terminal_of_a_full_screen_agent() {
    let mut pair = away_with_a_full_screen_agent();
    paint_until(&mut pair, "the field", |output| {
        find_text_rect(output, SCREEN).is_some() && !shows(output, "· Full-screen app")
    });
    for event in [letter(Key::G, "go"), letter(Key::Enter, "")] {
        let _ = frame(&pair.away_ctx, &mut pair.away_app, event);
    }
    run_until(&mut pair, "the message in the queue of the home", |pair| {
        pair.home_terminal().message_queue().entries().len() == 1
    });
    assert_eq!(pair.typed_at_home(), "");
    paint_until(&mut pair, "the bubble", |output| {
        ["go", "When Claude is done", "Send now"]
            .iter()
            .all(|text| shows(output, text))
    });

    home_reports(&pair, ReportedTurn::Asks);
    paint_until(&mut pair, "the question", |output| {
        shows(output, "Claude waits for your answer in the terminal.") && !shows(output, "Send now")
    });
    assert_eq!(pair.typed_at_home(), "");
}
