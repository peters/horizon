//! The bar with the text of a question keeps its height and its text while the home is not reachable.

use std::time::{Duration, Instant};

use egui::{Event, Key, Pos2, Rect};
use horizon_core::PanelId;
use horizon_core::agent_work::{HookEvent, PromptDetail, TurnLedger};

use super::super::super::brief_chrome::{PromptBarControls, prompt_bar_height};
use super::super::super::conversation_body::current_conversation_doc;
use super::super::{collect_texts, frame};
use super::{Away, Break, CHOICE, HOME_SIGN, QUESTION, is_online, run_until, whole_screen};
use crate::conversation_view::ConversationView;

const DETAIL: &str = "Which database must the first version use?";
const REPLY: &str = "I have two short questions";
const LOWER_BY: f32 = 90.0;
const FIELD: &str = "Or write your own answer";

#[derive(Debug, PartialEq)]
struct Shown {
    bar_height: f32,
    bar_text: Option<Pos2>,
    card: Option<Pos2>,
    field: Option<Pos2>,
    /// The rectangle of the conversation and its scroll offset.
    list: (Rect, f32),
}

impl Away {
    /// The agent of the home waits for the answer, and the home publishes the text of the question.
    fn with_a_question_bar() -> Self {
        let mut away = Self::with_card(&whole_screen(QUESTION), CHOICE);
        let panel = away.pair.home_app.board.panel(PanelId(1)).expect("home panel");
        let local_id = panel.local_id.clone();
        let mut ledger = TurnLedger::default();
        for (name, at_ms) in [("UserPromptSubmit", 1_000), ("Elicitation", 1_100)] {
            let event = HookEvent {
                session_id: "session-a".into(),
                prompt_id: Some("prompt-a".into()),
                hook_event_name: name.into(),
                ..HookEvent::default()
            };
            ledger.apply(&event, at_ms);
        }
        let until = Instant::now() + Duration::from_secs(20);
        while away.controls() != Some(PromptBarControls::ReplyDetail) {
            assert!(Instant::now() < until, "the away device never got the question");
            let attention = &mut away.pair.home_app.attention;
            let _ = attention.board_mut_for_test().observe_ledger(&local_id, &ledger, 1_100);
            attention.set_prompt_detail_for_test(
                &local_id,
                PromptDetail {
                    detail: DETAIL.into(),
                    tool: String::new(),
                    harmless: false,
                },
            );
            away.frames_of_both(1);
        }
        away
    }

    fn controls(&self) -> Option<PromptBarControls> {
        let state = self.pair.away_app.panel_prompt_state(self.pair.away_panel_id)?;
        (state.detail == DETAIL).then_some(state.controls)
    }

    fn frames_of_both(&mut self, count: usize) {
        for _ in 0..count {
            let _ = frame(&self.pair.home_ctx, &mut self.pair.home_app, Vec::new());
            self.send(Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// One frame of the away device, with the keyboard where it is.
    fn shown(&mut self) -> Shown {
        let texts = collect_texts(&self.send(Vec::new()));
        let place = |text: &str| {
            texts
                .iter()
                .find(|(shown, _)| shown == text)
                .map(|(_, rect)| rect.center())
        };
        let view = self.view();
        Shown {
            bar_height: self.pair.away_app.panel_prompt_bar_height(self.pair.away_panel_id),
            bar_text: place(DETAIL),
            card: place(CHOICE),
            field: place(FIELD),
            list: (view.last_scroll_rect(), view.scroll_offset_y()),
        }
    }

    fn view(&self) -> &ConversationView {
        &self.pair.away_app.panel_render_caches.conversation_views[&self.pair.away_panel_id]
    }

    fn scroll_up(&mut self, points: f32) {
        let texts = collect_texts(&self.send(Vec::new()));
        let reply = texts.iter().find(|(text, _)| text.starts_with(REPLY));
        let over = reply.expect("the reply").1.center();
        self.send(vec![Event::PointerMoved(over)]);
        self.send(vec![Event::MouseWheel {
            source: egui::MouseWheelSource::Wheel,
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, points),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        }]);
    }

    /// Queued answers and the composer use this document, so a kept page must not come through it.
    fn assert_no_live_document(&self) {
        let (app, id) = (&self.pair.away_app, self.pair.away_panel_id);
        let panel = app.board.panel(id).expect("away panel");
        assert!(
            current_conversation_doc(panel, &app.sync, id).is_none(),
            "a kept page must stay read only"
        );
    }

    fn assert_shown_until(&mut self, live: &Shown, when: &str, done: impl Fn(&Self) -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < until, "waiting for {when}");
            assert_eq!(&self.shown(), live, "{when}");
            std::thread::sleep(Duration::from_millis(5));
        }
        for _ in 0..20 {
            assert_eq!(&self.shown(), live, "after {when}");
        }
    }
}

/// A person reads the card, with or without the keyboard in its text field.
fn live_question(keyboard_in_field: bool) -> (Away, Shown) {
    let mut away = Away::with_a_question_bar();
    assert!(away.find(CHOICE).is_some(), "no live card");
    // Too low for the whole conversation, so that a higher bar would also change the scroll place.
    let panel = away.pair.away_app.board.panel_mut(away.pair.away_panel_id);
    panel.expect("away panel").layout.size[1] -= LOWER_BY;
    if !keyboard_in_field {
        away.release_keyboard();
        away.frames_of_both(20);
        away.scroll_up(24.0);
    }
    away.frames_of_both(20);
    let live = away.shown();
    assert!(live.list.1 > 0.0, "the conversation must scroll");
    assert_eq!(away.view().is_following_tail(), keyboard_in_field, "the reading place");
    assert_eq!(live.bar_height, prompt_bar_height(PromptBarControls::ReplyDetail));
    assert!(
        live.bar_text.is_some() && live.card.is_some() && live.field.is_some(),
        "{live:?}"
    );
    let ctx = away.pair.away_ctx.clone();
    assert_eq!(away.composer().has_focus(&ctx), keyboard_in_field, "the keyboard");
    (away, live)
}

fn assert_offline_without_an_answer(away: &mut Away) {
    assert!(away.find(HOME_SIGN).is_some(), "the person must see the break");
    assert_eq!(
        away.controls(),
        Some(PromptBarControls::ReplyDetail),
        "the bar takes no answer"
    );
    away.press(Key::Num1, Some("1"));
    away.press(Key::Enter, None);
    assert_eq!(away.sent(), 0, "an input left the device");
    away.composer().draft.text.clear();
}

#[test]
fn sync_offline_question_bar_stays_when_the_link_is_refused() {
    let (mut away, live) = live_question(true);
    away.link.set_blackout(true);
    away.assert_shown_until(&live, "the break", |away| !is_online(&away.pair));
    away.assert_no_live_document();
    assert_offline_without_an_answer(&mut away);
    away.link.set_blackout(false);
    away.assert_shown_until(&live, "the return", |away| is_online(&away.pair));
}

/// The text field stays too. What a person writes in it waits for the return and for a new `Enter`.
#[test]
fn sync_offline_question_bar_stays_without_the_keyboard_and_the_field_sends_nothing() {
    let (mut away, live) = live_question(false);
    away.link.set_blackout(true);
    away.assert_shown_until(&live, "the break", |away| !is_online(&away.pair));
    away.assert_no_live_document();
    away.click(live.field.expect("field"));
    let ctx = away.pair.away_ctx.clone();
    assert!(
        away.composer().has_focus(&ctx),
        "the click gives the field the keyboard"
    );
    away.send(vec![Event::Text("late words".into())]);
    away.press(Key::Enter, None);
    assert_eq!(away.composer().draft.text, "late words", "the field keeps the text");
    away.link.set_blackout(false);
    run_until(&mut away.pair, "the return", is_online);
    away.frames_of_both(20);
    assert_eq!(away.sent(), 0, "an input left the device");
    assert_eq!(away.composer().draft.text, "late words", "the field keeps the text");
}

#[test]
fn sync_offline_question_bar_stays_when_the_link_gives_no_answer() {
    let (mut away, live) = live_question(true);
    away.link.set_blackout(true);
    away.assert_shown_until(&live, "the break", |away| !is_online(&away.pair));
    away.assert_no_live_document();
    away.link.freeze();
    away.link.set_blackout(false);
    away.assert_shown_until(&live, "the retry without an answer", |away| {
        let subscriber = away.pair.away_app.sync.subscriber().expect("subscriber");
        subscriber.last_error().is_some_and(|error| error.contains("handshake"))
    });
    assert_offline_without_an_answer(&mut away);
    away.link.unfreeze();
    away.assert_shown_until(&live, "the return", |away| is_online(&away.pair));
}

#[test]
fn sync_offline_question_bar_stays_when_only_the_home_is_offline() {
    let (mut away, live) = live_question(true);
    away.cut(Break::HomeOnly);
    away.assert_shown_until(&live, "the break", |away| !is_online(&away.pair));
    assert_offline_without_an_answer(&mut away);
    away.restore();
    away.assert_shown_until(&live, "the return", |away| is_online(&away.pair));
}
