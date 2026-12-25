//! A card that stays on an away device while its home is not reachable takes no answer.

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use horizon_conversation::ComposerAction;
use horizon_core::sync::{RemoteConversationStatus, SyncBoardSummary, SyncPanelRef};
use horizon_core::{MODEL_READ_ONLY_REASON, PanelAgentState};
use horizon_netsim::{LinkProxy, ProfileName, ProxyConfig};
use horizon_sync_protocol::ClientInputPayload;

use super::background_shell::{SyncedAway, synced_away_claude_panel_via};
use super::delivery::{HOME_SIGN, draw_with_the_cached_board};
use super::refused_delivery::{run_until, sent_inputs, whole_screen};
use super::stop_recovery::empty_claude_screen;
use super::{collect_texts, frame, key_press, key_release};
use crate::terminal_widget::set_test_stop_guard_now;

mod question_bar;

const QUESTION: &str = include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/q4-two-questions.txt");
const CHOICE: &str = "SQLite (Recommended)";
const SEVERAL: &str = include_str!("../../../../../horizon-conversation/tests/fixtures/claude-2-1-355-multi-open.txt");
const HOME: &str = "node-home-bg";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Break {
    /// The away device has no connection.
    Link,
    /// The hub answers, and only the home of the panel is offline.
    HomeOnly,
    /// The home stops: it reports itself offline, and then the link goes. The hub returns without the home.
    StoppedHome,
}

/// An away device that shows a card, on a link that a test can cut.
struct Away {
    pair: SyncedAway,
    link: LinkProxy,
    /// The board from before the home went offline. While it is here, the subscriber supplies no new board.
    online_board: Option<SyncBoardSummary>,
    home_stopped: bool,
}

impl Away {
    fn with_card(screen: &[u8], choice: &str) -> Self {
        let mut link = None;
        let pair = synced_away_claude_panel_via(|url| {
            let target = url
                .strip_prefix("ws://")
                .and_then(|address| address.strip_suffix("/sync"))
                .and_then(|address| address.parse().ok())
                .expect("home loopback address");
            let config = ProxyConfig::for_target(target, ProfileName::Clean.profile());
            let proxy = LinkProxy::start(config).expect("test link");
            let endpoint = format!("ws://{}/sync", proxy.local_addr());
            link = Some(proxy);
            endpoint
        });
        let mut away = Self {
            pair,
            link: link.expect("test link"),
            online_board: None,
            home_stopped: false,
        };
        away.pair.show_at_home(screen, choice);
        run_until(&mut away.pair, "the card", has_card);
        away
    }

    fn cut(&mut self, by: Break) {
        match by {
            Break::Link => {
                self.link.set_blackout(true);
                run_until(&mut self.pair, "the break", |pair| !is_online(pair));
            }
            Break::StoppedHome => {
                let mut home = self.pair.home_svc.lock().expect("home");
                home.stop_publisher_for_test(Duration::from_millis(500));
                drop(home);
                self.home_stopped = true;
                run_until(&mut self.pair, "the report of the stop", |pair| !is_online(pair));
                assert!(hub_answers(&self.pair), "the report must come before the break");
                self.link.set_blackout(true);
                run_until(&mut self.pair, "the break", |pair| !hub_answers(pair));
            }
            Break::HomeOnly => {
                let sync = &mut self.pair.away_app.sync;
                let subscriber = sync.subscriber().expect("subscriber");
                let board = subscriber.board_summary().expect("board");
                let mut offline = board.clone();
                let home = offline.nodes.iter_mut().find(|node| node.node_id == HOME);
                home.expect("home").online = false;
                sync.set_cached_summary_for_test(offline);
                self.online_board = Some(board);
                assert!(hub_answers(&self.pair), "the hub must answer");
            }
        }
        assert!(!is_online(&self.pair));
    }

    /// End the break and run both computers for longer than a stored input needs to go out.
    fn restore(&mut self) {
        self.link.set_blackout(false);
        if let Some(board) = self.online_board.take() {
            self.pair.away_app.sync.set_cached_summary_for_test(board);
        }
        let returned = if self.home_stopped { hub_answers } else { is_online };
        run_until(&mut self.pair, "the return", returned);
        for _ in 0..30 {
            let _ = frame(&self.pair.home_ctx, &mut self.pair.home_app, Vec::new());
            self.send(Vec::new());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn send(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let (ctx, app) = (&self.pair.away_ctx, &mut self.pair.away_app);
        if self.online_board.is_some() {
            draw_with_the_cached_board(ctx, app, events)
        } else {
            frame(ctx, app, events)
        }
    }

    /// The place of `text` in the away window, after the keyboard is back in the composer.
    fn find(&mut self, text: &str) -> Option<Pos2> {
        self.pair.away_app.board.focus(self.pair.away_panel_id);
        for _ in 0..3 {
            self.send(Vec::new());
            self.composer().request_focus();
        }
        let output = self.send(Vec::new());
        collect_texts(&output)
            .into_iter()
            .find_map(|(shown, rect)| (shown == text).then(|| rect.center()))
    }

    /// Take the keyboard out of the field. The field first takes it back from the terminal of the
    /// frames before the document, and that ends in a frame that starts with the keyboard in the field.
    fn release_keyboard(&mut self) {
        let panel = self.pair.away_panel_id;
        self.pair.away_app.board.focus(panel);
        run_until(&mut self.pair, "the keyboard in the field", |pair| {
            let composer = pair.away_app.panel_render_caches.conversation_composers.get(&panel);
            composer.is_some_and(|composer| composer.has_focus(&pair.away_ctx))
        });
        self.send(Vec::new());
        let ctx = self.pair.away_ctx.clone();
        self.composer().release_focus(&ctx);
    }

    fn press(&mut self, key: Key, text: Option<&str>) {
        let mut events = vec![key_press(key, Modifiers::NONE)];
        events.extend(text.map(|text| Event::Text(text.into())));
        self.send(events);
        self.send(vec![key_release(key, Modifiers::NONE)]);
    }

    fn click(&mut self, pos: Pos2) {
        self.send(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.send(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    fn composer(&mut self) -> &mut crate::conversation_composer::ComposerWidgetState {
        let composers = &mut self.pair.away_app.panel_render_caches.conversation_composers;
        composers.get_mut(&self.pair.away_panel_id).expect("composer")
    }

    fn state(&self) -> PanelAgentState {
        let (app, panel) = (&self.pair.away_app, self.pair.away_panel_id);
        app.live_panel_agent_state(panel, self.pair.t0).expect("state")
    }

    /// The link can also drop between the paint of a control and its action.
    fn act_late(&mut self, action: ComposerAction, painted: PanelAgentState) {
        let (app, panel) = (&mut self.pair.away_app, self.pair.away_panel_id);
        app.execute_composer_actions(&self.pair.away_ctx, panel, vec![action], painted);
    }

    /// Answer the painted card with an input that lives for `lifetime`. The key of a person lives for 30 seconds,
    /// which is too long for a test.
    fn answer_with_lifetime(&mut self, lifetime: Duration) {
        let panel = remote_panel(&self.pair);
        let subscriber = self.pair.away_app.sync.subscriber().expect("subscriber");
        let ttl_ms = lifetime.as_millis().try_into().expect("short lifetime");
        let key = ClientInputPayload::RawBytes(b"1".to_vec());
        subscriber.enqueue_input(HOME, &panel, key, ttl_ms).expect("answer");
        let now = self.pair.t0;
        self.composer().note_card_answer(now);
    }

    /// Go past the time that an answered card waits for the agent after the result.
    fn pass_the_answer_limit(&mut self) {
        self.send(Vec::new());
        set_test_stop_guard_now(&self.pair.away_ctx, Some(self.pair.t0 + Duration::from_secs(2)));
        self.send(Vec::new());
    }

    fn sent(&self) -> usize {
        sent_inputs(&self.pair)
    }

    /// The home took each input of this device.
    fn assert_delivered(&mut self) {
        run_until(&mut self.pair, "the result of the answer", |pair| {
            let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
            subscriber.input_records().iter().all(|record| record.outcome.is_some())
        });
        let subscriber = self.pair.away_app.sync.subscriber().expect("subscriber");
        for record in subscriber.input_records() {
            assert_eq!(format!("{:?}", record.outcome), "Some(Delivered)", "{}", record.detail);
        }
    }
}

fn remote_panel(pair: &SyncedAway) -> String {
    let key = pair.away_app.sync.remote_panel_key(pair.away_panel_id);
    key.expect("remote panel").1
}

fn is_online(pair: &SyncedAway) -> bool {
    pair.away_app.sync.home_node_reachable(HOME)
}

fn hub_answers(pair: &SyncedAway) -> bool {
    let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.hub_supports_conversation()
}

fn has_card(pair: &SyncedAway) -> bool {
    pair.away_app
        .live_panel_agent_state(pair.away_panel_id, pair.t0)
        .is_some_and(PanelAgentState::has_option_keys)
}

#[test]
fn sync_offline_card_stays_and_takes_an_answer_only_after_the_return() {
    for by in [Break::Link, Break::HomeOnly, Break::StoppedHome] {
        let mut away = Away::with_card(&whole_screen(QUESTION), CHOICE);
        let live = away.find(CHOICE).expect("the live card");
        assert!(away.find(HOME_SIGN).is_none(), "{by:?}");
        let painted = away.state();

        away.cut(by);
        assert!(away.find(HOME_SIGN).is_some(), "{by:?}: the person must see the break");
        assert_eq!(away.find(CHOICE), Some(live), "{by:?}: the card moved");
        away.press(Key::Num1, Some("1"));
        away.press(Key::Enter, None);
        away.press(Key::Escape, None);
        away.click(live);
        assert_eq!(away.sent(), 0, "{by:?}: a key or a click left the device");
        for action in [
            ComposerAction::AnswerQuestion { option: 0 },
            ComposerAction::AnswerPermission { option: 0 },
            ComposerAction::Interrupt,
        ] {
            away.act_late(action, painted);
        }
        assert_eq!(away.sent(), 0, "{by:?}: a late answer left the device");
        assert!(away.find("Sent").is_none() && away.find("Sending").is_none(), "{by:?}");
        assert!(away.find(CHOICE).is_some(), "{by:?}: the card must stay");

        away.composer().draft.text.clear();
        away.restore();
        assert_eq!(away.sent(), 0, "{by:?}: the return sent an old answer");
        if by == Break::StoppedHome {
            assert!(away.find(HOME_SIGN).is_some(), "the home is still offline");
            continue;
        }
        assert!(away.find(HOME_SIGN).is_none(), "{by:?}");
        assert!(away.find(CHOICE).is_some(), "{by:?}: the same card must show");
        away.press(Key::Num1, Some("1"));
        assert_eq!(away.sent(), 1, "{by:?}: the card must work again");
        away.assert_delivered();
    }
}

/// The link can drop after the press and before the result. The press came before the break, so it still counts.
#[test]
fn sync_offline_card_shows_sending_until_its_answer_arrives_after_the_return() {
    for by in [Break::Link, Break::HomeOnly] {
        let mut away = Away::with_card(&whole_screen(QUESTION), CHOICE);
        let place = away.find(CHOICE).expect("the live card");
        away.link.freeze();
        away.press(Key::Num1, Some("1"));
        assert!(away.find("Sending").is_some());
        assert_eq!(away.sent(), 1);

        away.cut(by);
        assert!(away.find(HOME_SIGN).is_some(), "the person must see the break");
        assert_eq!(away.find(CHOICE), Some(place), "the card moved");
        assert!(away.find("Waiting for network").is_some(), "the answer has no result");
        away.press(Key::Num1, Some("1"));
        assert_eq!(away.sent(), 1, "one card got two answers");

        away.composer().draft.text.clear();
        away.link.unfreeze();
        away.restore();
        away.assert_delivered();
        assert_eq!(away.sent(), 1);
        assert!(away.find("Sending").is_none(), "the answer has its result");
        away.pass_the_answer_limit();
        assert!(away.find("Sent").is_none());
        away.press(Key::Num1, Some("1"));
        assert_eq!(away.sent(), 2, "the open card must take an answer again");
        away.assert_delivered();
    }
}

/// An answer that did not reach the home before its lifetime ended must not hold the card.
#[test]
fn sync_offline_card_takes_a_new_answer_when_the_home_did_not_get_the_first() {
    let mut away = Away::with_card(&whole_screen(QUESTION), CHOICE);
    assert!(away.find(CHOICE).is_some());
    away.link.freeze();
    away.answer_with_lifetime(Duration::from_secs(2));
    assert!(away.find("Sending").is_some());

    away.cut(Break::Link);
    run_until(&mut away.pair, "the end of the lifetime", |pair| {
        let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
        !subscriber.input_on_its_way(HOME, &remote_panel(pair))
    });
    assert!(away.find("Sending").is_none(), "the answer cannot arrive");
    away.pass_the_answer_limit();
    assert!(away.find("Sent").is_none());
    assert!(away.find(CHOICE).is_some(), "the card must stay");

    away.link.unfreeze();
    away.restore();
    assert!(away.find(CHOICE).is_some(), "the same card must show");
    away.press(Key::Num1, Some("1"));
    assert_eq!(away.sent(), 2, "the card must take a new answer");
    run_until(&mut away.pair, "both results", |pair| {
        let subscriber = pair.away_app.sync.subscriber().expect("subscriber");
        subscriber.input_records().iter().all(|record| record.outcome.is_some())
    });
    let subscriber = away.pair.away_app.sync.subscriber().expect("subscriber");
    let results: Vec<_> = subscriber
        .input_records()
        .iter()
        .map(|record| format!("{:?}", record.outcome))
        .collect();
    assert_eq!(results, ["Some(Expired)", "Some(Delivered)"]);
}

/// The field below a question is the answer in the own words of the person.
#[test]
fn sync_offline_card_keeps_the_own_answer_until_the_return() {
    for by in [Break::Link, Break::HomeOnly] {
        let mut away = Away::with_card(&whole_screen(SEVERAL), "Which fruits?");
        assert!(away.find("Pear").is_some());
        away.send(vec![Event::Text("Fig".into())]);

        away.cut(by);
        assert!(away.find("Pear").is_some(), "{by:?}: the card must stay");
        away.press(Key::Enter, None);
        assert_eq!(away.sent(), 0, "{by:?}: the text left the device");
        assert_eq!(away.composer().draft.text, "Fig", "{by:?}");
        away.send(vec![Event::Text("s".into())]);
        assert_eq!(away.composer().draft.text, "Figs", "{by:?}: the text stays editable");

        away.restore();
        assert_eq!(away.sent(), 0, "{by:?}: the return sent the text");
        assert!(away.find("Pear").is_some(), "{by:?}");
        assert_eq!(away.composer().draft.text, "Figs", "{by:?}");
        away.press(Key::Enter, None);
        assert_eq!(away.sent(), 1, "{by:?}: the card must take the text again");
        away.assert_delivered();
    }
}

#[test]
fn sync_offline_card_goes_when_its_question_closed_during_the_break() {
    let mut away = Away::with_card(&whole_screen(QUESTION), CHOICE);
    assert!(away.find(CHOICE).is_some());
    away.cut(Break::Link);
    assert!(away.find(CHOICE).is_some());
    away.press(Key::Num1, Some("1"));
    away.pair.show_at_home(empty_claude_screen(), "plan mode on");
    assert!(away.find(CHOICE).is_some(), "this device cannot know the change yet");

    away.composer().draft.text.clear();
    away.restore();
    run_until(&mut away.pair, "the end of the card", |pair| !has_card(pair));
    assert!(away.find(CHOICE).is_none());
    assert_eq!(away.sent(), 0);
}

#[test]
fn sync_offline_model_choice_from_an_older_paint_is_refused_with_a_reason() {
    for by in [Break::Link, Break::HomeOnly, Break::StoppedHome] {
        let mut away = Away::with_card(&whole_screen(QUESTION), CHOICE);
        away.pair.show_at_home(empty_claude_screen(), "plan mode on");
        run_until(&mut away.pair, "the end of the card", |pair| !has_card(pair));
        let painted = away.state();
        away.cut(by);
        let choice = ComposerAction::SelectModel {
            model_id: "model-a".into(),
            effort: String::new(),
        };
        away.act_late(choice, painted);
        assert_eq!(away.composer().submit_error(), Some(MODEL_READ_ONLY_REASON), "{by:?}");
        away.restore();
        assert_eq!(away.sent(), 0, "{by:?}: the model choice left the device");
    }
}

/// Paint one frame without a change of the focus. The choice must stay in place, and the
/// field must not take the keyboard: it grows with the keyboard and moves the card.
fn assert_steady(away: &mut Away, place: Pos2, by: Break, when: &str) {
    let output = away.send(Vec::new());
    let choice = collect_texts(&output).into_iter().find(|(shown, _)| shown == CHOICE);
    assert_eq!(
        choice.map(|(_, rect)| rect.center()),
        Some(place),
        "{by:?}, {when}: the card moved"
    );
    let ctx = away.pair.away_ctx.clone();
    assert!(
        !away.composer().has_focus(&ctx),
        "{by:?}, {when}: the field took the keyboard"
    );
}

#[test]
fn sync_offline_card_keeps_its_place_and_the_focus_in_each_frame() {
    for by in [Break::Link, Break::HomeOnly] {
        let mut away = Away::with_card(&whole_screen(QUESTION), CHOICE);
        away.release_keyboard();
        for _ in 0..20 {
            away.send(Vec::new());
        }
        let output = away.send(Vec::new());
        let choice = collect_texts(&output).into_iter().find(|(shown, _)| shown == CHOICE);
        let place = choice.unwrap_or_else(|| panic!("{by:?}: no live card")).1.center();
        assert_steady(&mut away, place, by, "before the break");

        if by == Break::Link {
            away.link.set_blackout(true);
            let until = Instant::now() + Duration::from_secs(8);
            while is_online(&away.pair) {
                assert!(Instant::now() < until, "{by:?}: waiting for the break");
                assert_steady(&mut away, place, by, "at the cut of the link");
                std::thread::sleep(Duration::from_millis(5));
            }
        } else {
            away.cut(by);
        }
        for _ in 0..20 {
            assert_steady(&mut away, place, by, "while the home is offline");
            std::thread::sleep(Duration::from_millis(5));
        }

        away.link.set_blackout(false);
        if let Some(board) = away.online_board.take() {
            away.pair.away_app.sync.set_cached_summary_for_test(board);
        }
        let until = Instant::now() + Duration::from_secs(8);
        while !is_online(&away.pair) {
            assert!(Instant::now() < until, "{by:?}: waiting for the return");
            let _ = frame(&away.pair.home_ctx, &mut away.pair.home_app, Vec::new());
            assert_steady(&mut away, place, by, "before the return");
            std::thread::sleep(Duration::from_millis(5));
        }
        for _ in 0..50 {
            let _ = frame(&away.pair.home_ctx, &mut away.pair.home_app, Vec::new());
            assert_steady(&mut away, place, by, "after the return");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A panel that comes back on screen shows its kept text before the home confirms it. That alone is not a break.
#[test]
fn sync_returned_card_takes_an_answer_before_the_home_confirms_the_text() {
    let mut away = Away::with_card(&whole_screen(QUESTION), CHOICE);
    assert!(away.find(CHOICE).is_some());
    let key = away.pair.away_app.sync.remote_panel_key(away.pair.away_panel_id);
    let (node_id, panel_id) = key.expect("remote panel");
    let unconfirmed = |away: &Away| {
        let subscriber = away.pair.away_app.sync.subscriber().expect("subscriber");
        let snapshot = subscriber.remote_conversation(&node_id, &panel_id).expect("snapshot");
        snapshot.needs_resync && matches!(snapshot.status, RemoteConversationStatus::Document(_))
    };

    // The home cannot answer, and this device does not know that yet.
    away.link.freeze();
    let subscriber = away.pair.away_app.sync.subscriber().expect("subscriber");
    subscriber.set_conversation_subscriptions(Vec::new());
    subscriber.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: node_id.clone(),
        panel_id: panel_id.clone(),
    }]);
    assert!(away.find(CHOICE).is_some(), "the kept card must show");
    assert!(away.find(HOME_SIGN).is_none(), "the home is not offline");
    away.press(Key::Num1, Some("1"));
    assert_eq!(away.sent(), 1, "the card must take the answer");
    assert!(unconfirmed(&away) && is_online(&away.pair), "the checks came too late");

    away.link.unfreeze();
    away.restore();
    away.assert_delivered();
    assert!(!unconfirmed(&away));
}
