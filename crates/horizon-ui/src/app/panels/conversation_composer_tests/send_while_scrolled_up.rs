//! A message that a person sends from a scrolled-up conversation brings the view to the end (CONV-299).

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers, MouseWheelUnit, PointerButton, TouchPhase, Vec2};
use horizon_conversation::{ComposerAction, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::sync::SyncSubmitResult;
use horizon_core::{ModelChangeState, PanelAgentState, PanelId, PanelKind};

use super::background_shell::{SyncedAway, synced_away_claude_panel};
use super::codex_queue::{CARD_WITHOUT_PROOF, QUEUED};
use super::model_switch_gate::claude_catalog;
use super::nav_keys::CLAUDE_PERMISSION_SUFFIX;
use super::one_input::{end, take_message};
use super::refused_delivery::{composer, run_until, sent_inputs, slow_link};
use super::stop_recovery::{TestClock, feed_screen};
use super::{
    CapturedWrites, HorizonApp, QUESTION_SINGLE_FIXTURE, add_capturing_panel, app_with_flag, frame, key_press,
    key_release, take_writes, wait_for_doc,
};
use crate::conversation_view::{ConversationView, ReflowRestoreState};

const MESSAGE: &str = "Please check pier 7";
const REPLY: &str = "Pier 7 is clear";
const INPUT_FIELD: &str = "────────────────────\r\n❯\u{a0}\r\n────────────────────\r\n";
const STATUS_ROW: &str = "✽ Checking the buoys… (esc to interrupt)\r\n\r\n";

fn long_message() -> String {
    let mut message = String::from("Please check these piers");
    for pier in 1..=12 {
        let _ = write!(message, "\nPier {pier}");
    }
    message
}

/// A screen of `turns` answered prompts above `tail`.
fn screen(turns: usize, tail: &str) -> String {
    let mut screen = String::from("\x1b[?2004h");
    for turn in 1..=turns {
        let _ = write!(
            screen,
            "❯ Inspect harbour sensor {turn:02}.\r\n\r\n⏺ Station {turn:02} is nominal.\r\n\r\n"
        );
    }
    screen + tail
}

fn view(app: &HorizonApp, panel_id: PanelId) -> &ConversationView {
    &app.panel_render_caches.conversation_views[&panel_id]
}

fn settle(ctx: &egui::Context, app: &mut HorizonApp) {
    for _ in 0..30 {
        let _ = frame(ctx, app, Vec::new());
    }
}

/// The texts of the transcript, each with its place and its clip rectangle.
fn transcript(ctx: &egui::Context, app: &mut HorizonApp) -> Vec<(String, egui::Rect, egui::Rect)> {
    let output = frame(ctx, app, Vec::new());
    let texts = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
        egui::Shape::Text(text) => Some((
            text.galley.text().to_owned(),
            text.visual_bounding_rect(),
            clipped.clip_rect,
        )),
        _ => None,
    });
    texts.collect()
}

fn message_area(ctx: &egui::Context, app: &mut HorizonApp) -> Option<egui::Rect> {
    let mut texts = transcript(ctx, app).into_iter();
    texts
        .find(|(text, ..)| text.contains("is nominal"))
        .map(|(.., clip)| clip)
}

/// Whether `needle` is inside the message area, not only in the overscan.
fn is_in_view(ctx: &egui::Context, app: &mut HorizonApp, needle: &str) -> bool {
    let Some(area) = message_area(ctx, app) else {
        return false;
    };
    transcript(ctx, app)
        .iter()
        .any(|(text, rect, clip)| *clip == area && area.contains_rect(*rect) && text.contains(needle))
}

fn wheel_up() -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: Vec2::new(0.0, 150.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Trackpad,
    }
}

fn scroll_up(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId) {
    settle(ctx, app);
    assert!(view(app, panel_id).is_following_tail());
    let at = message_area(ctx, app).expect("a reply").center();
    for _ in 0..4 {
        let _ = frame(ctx, app, vec![Event::PointerMoved(at), wheel_up()]);
    }
    settle(ctx, app);
    assert!(!view(app, panel_id).is_following_tail(), "the wheel scrolls up");
}

fn press(ctx: &egui::Context, app: &mut HorizonApp, key: Key, modifiers: Modifiers) {
    let _ = frame(ctx, app, vec![key_press(key, modifiers)]);
    let _ = frame(ctx, app, vec![key_release(key, modifiers)]);
}

struct Stage {
    _tmp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    panel_id: PanelId,
    writes: CapturedWrites,
}

impl Stage {
    /// A conversation that the person scrolled up with the wheel.
    fn new(kind: PanelKind, turns: usize, tail: &str) -> Self {
        let (tmp, ctx, mut app) = app_with_flag(true);
        app.minimap_visible = false;
        let screen = screen(turns, tail);
        let (panel_id, writes) = add_capturing_panel(&mut app, kind, screen.as_bytes(), [40.0, 40.0], [820.0, 560.0]);
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
        scroll_up(&ctx, &mut app, panel_id);
        let _ = take_writes(&writes);
        Self {
            _tmp: tmp,
            ctx,
            app,
            panel_id,
            writes,
        }
    }

    fn claude(tail: &str) -> Self {
        Self::new(PanelKind::Claude, 40, tail)
    }

    fn view(&self) -> &ConversationView {
        view(&self.app, self.panel_id)
    }

    fn view_mut(&mut self) -> &mut ConversationView {
        let views = &mut self.app.panel_render_caches.conversation_views;
        views.get_mut(&self.panel_id).expect("view")
    }

    fn press(&mut self, key: Key) {
        press(&self.ctx, &mut self.app, key, Modifiers::NONE);
    }

    fn settle(&mut self) {
        settle(&self.ctx, &mut self.app);
    }

    /// Put `message` in the field and send it with Enter.
    fn send(&mut self, message: &str) {
        let _ = frame(&self.ctx, &mut self.app, vec![Event::Paste(message.to_owned())]);
        self.press(Key::Enter);
    }

    /// The agent gets the paste and then its Enter.
    fn assert_delivered(&mut self, clock: &mut TestClock<'_>, message: &str) {
        let due = clock.advance(PROMPT_SUBMIT_ENTER_DELAY + Duration::from_millis(5));
        self.app.poll_delayed_composer_writes_at(&self.ctx, due);
        let paste = format!("\x1b[200~{message}\x1b[201~").into_bytes();
        assert_eq!(take_writes(&self.writes), [paste, b"\r".to_vec()]);
    }

    /// The agent program draws the message and its reply above `tail`.
    fn reply(&mut self, message: &str, tail: &str) {
        let up = tail.matches('\n').count();
        let message = message.replace('\n', "\r\n  ");
        let more = format!("\x1b[{up}A\x1b[J❯ {message}\r\n\r\n⏺ {REPLY}.\r\n\r\n{tail}");
        feed_screen(&self.app, self.panel_id, more.as_bytes());
    }

    fn has_reply(&self) -> bool {
        let document = self
            .app
            .board
            .panel(self.panel_id)
            .expect("panel")
            .conversation()
            .current();
        document.is_some_and(|document| format!("{document:?}").contains(REPLY))
    }

    /// Paint until the reply is in the document and the view is at rest. Call `each` after every frame.
    fn paint_reply(&mut self, mut each: impl FnMut(&ConversationView)) {
        let until = Instant::now() + Duration::from_secs(10);
        let mut rest = 30;
        while rest > 0 {
            assert!(Instant::now() < until, "the reply never came into the document");
            let _ = frame(&self.ctx, &mut self.app, Vec::new());
            each(self.view());
            if self.has_reply() {
                rest -= 1;
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn assert_in_view(&mut self, needle: &str) {
        assert!(self.view().is_following_tail(), "the view follows the end");
        assert!(is_in_view(&self.ctx, &mut self.app, needle), "{needle:?} is in view");
    }
}

#[test]
fn a_message_from_a_scrolled_up_conversation_comes_into_view_when_idle_and_during_a_turn() {
    for (status, state) in [
        ("", PanelAgentState::WaitingForInput),
        (STATUS_ROW, PanelAgentState::Working),
    ] {
        let tail = format!("{status}{INPUT_FIELD}");
        let mut stage = Stage::claude(&tail);
        let ctx = stage.ctx.clone();
        let mut clock = TestClock::new(&ctx);
        let before = stage.app.live_panel_agent_state(stage.panel_id, clock.now());
        assert_eq!(before, Some(state));
        stage.send(MESSAGE);
        if state == PanelAgentState::Working {
            assert!(
                stage.view().is_scroll_animating() || stage.view().is_following_tail(),
                "queuing while working returns the scrolled-up view to the live end"
            );
            assert!(take_writes(&stage.writes).is_empty());
            let up = tail.matches('\n').count();
            let idle_tail = format!("\x1b[{up}A\x1b[J{INPUT_FIELD}");
            feed_screen(&stage.app, stage.panel_id, idle_tail.as_bytes());
            let _ = super::wait_for_conversation(&stage.ctx, &mut stage.app, stage.panel_id, "turn end", |conv| {
                conv.current().is_some_and(|doc| {
                    !doc.status
                        .as_ref()
                        .is_some_and(horizon_conversation::StatusLine::is_active_work)
                })
            });
            stage.app.poll_delayed_composer_writes_at(&stage.ctx, clock.now());
        }
        stage.assert_delivered(&mut clock, MESSAGE);
        let active_tail = if state == PanelAgentState::Working {
            INPUT_FIELD
        } else {
            &tail
        };
        stage.reply(MESSAGE, active_tail);
        stage.paint_reply(|_| {});
        stage.assert_in_view(MESSAGE);
    }
}

#[test]
fn the_view_moves_once_and_smoothly_when_the_reply_comes_during_or_after_the_move() {
    for lands_first in [false, true] {
        let mut stage = Stage::claude(INPUT_FIELD);
        let start = stage.view().scroll_offset_y();
        stage.send(MESSAGE);
        assert!(stage.view().is_scroll_animating());
        let mut trace = vec![(stage.view().scroll_offset_y(), false)];
        if lands_first {
            for _ in 0..30 {
                let _ = frame(&stage.ctx, &mut stage.app, Vec::new());
                trace.push((stage.view().scroll_offset_y(), stage.view().is_following_tail()));
            }
            assert!(stage.view().is_following_tail());
        }
        stage.reply(MESSAGE, INPUT_FIELD);
        stage.paint_reply(|view| trace.push((view.scroll_offset_y(), view.is_following_tail())));

        assert!(trace[0].0 >= start - 0.5, "{start} {trace:?}");
        let landed = trace.iter().position(|(_, follows)| *follows).expect("follows the end");
        assert!(landed >= 5, "the move has steps: {trace:?}");
        assert!(trace[landed..].iter().all(|(_, follows)| *follows), "{trace:?}");
        assert!(
            trace.windows(2).all(|pair| pair[1].0 >= pair[0].0 - 0.5),
            "the view never moves back: {trace:?}"
        );
        stage.assert_in_view(MESSAGE);
    }
}

#[test]
fn a_long_draft_brings_the_view_to_the_end_when_the_field_shrinks() {
    let message = long_message();
    let mut stage = Stage::claude(INPUT_FIELD);
    let ctx = stage.ctx.clone();
    let mut clock = TestClock::new(&ctx);
    stage.send(&message);
    stage.assert_delivered(&mut clock, &message);
    stage.reply(&message, INPUT_FIELD);
    stage.paint_reply(|_| {});
    stage.assert_in_view(REPLY);
}

#[test]
fn a_message_beside_a_waiting_codex_question_brings_the_view_to_the_end() {
    let mut stage = Stage::new(PanelKind::Codex, 40, CARD_WITHOUT_PROOF);
    let ctx = stage.ctx.clone();
    let mut clock = TestClock::new(&ctx);
    let card = stage.app.live_panel_agent_state(stage.panel_id, clock.now());
    assert_eq!(card, Some(QUEUED));
    stage.send(MESSAGE);
    stage.assert_delivered(&mut clock, MESSAGE);
    stage.settle();
    assert!(stage.view().is_following_tail());
}

#[test]
fn a_message_during_the_load_of_an_older_page_brings_the_view_to_the_end() {
    let mut stage = Stage::new(PanelKind::Claude, 400, INPUT_FIELD);
    let _ = frame(&stage.ctx, &mut stage.app, vec![Event::Paste(MESSAGE.to_owned())]);
    let top = stage.view().top_reserve_height();
    stage.view_mut().set_scroll_offset_y(top);
    let loads = |stage: &Stage| {
        let panel = stage.app.board.panel(stage.panel_id).expect("panel");
        panel.conversation().is_page_job_in_flight()
    };
    for _ in 0..10 {
        if loads(&stage) {
            break;
        }
        let _ = frame(&stage.ctx, &mut stage.app, Vec::new());
    }
    assert!(loads(&stage), "an older page is on its way");
    stage.press(Key::Enter);
    stage.reply(MESSAGE, INPUT_FIELD);
    stage.paint_reply(|_| {});
    assert!(!loads(&stage));
    stage.assert_in_view(MESSAGE);
}

/// After a new panel width the view returns to its reading position. A jump to the end wins.
#[test]
fn a_send_and_control_end_win_over_the_return_to_a_reading_position() {
    for send in [true, false] {
        let mut stage = Stage::claude(INPUT_FIELD);
        if send {
            let _ = frame(&stage.ctx, &mut stage.app, vec![Event::Paste(MESSAGE.to_owned())]);
        }
        stage.view_mut().paging_state_mut().reflow_restore = Some(ReflowRestoreState {
            target_line: 10,
            steps_taken: 0,
            sync_retries: 0,
        });
        if send {
            stage.press(Key::Enter);
        } else {
            press(&stage.ctx, &mut stage.app, Key::End, Modifiers::CTRL);
        }
        stage.settle();
        assert!(stage.view().is_following_tail(), "send: {send}");
        assert!(stage.view().paging_state().reflow_restore.is_none());
    }
}

#[test]
fn a_refused_send_a_stop_a_model_change_and_an_answer_keep_the_reading_position() {
    let assert_kept = |stage: &mut Stage, before: f32, what: &str| {
        stage.settle();
        let after = stage.view().scroll_offset_y();
        assert!(!stage.view().is_following_tail(), "{what}");
        assert!((after - before).abs() < 0.5, "{what}: {before} to {after}");
    };

    let mut stage = Stage::claude(INPUT_FIELD);
    let before = stage.view().scroll_offset_y();
    let pending = ModelChangeState::Pending {
        model_id: "claude-sonnet-5-5".into(),
        effort: "medium".into(),
    };
    stage.app.sync.local_model_changes.insert(stage.panel_id, pending);
    stage.send(MESSAGE);
    assert!(take_writes(&stage.writes).is_empty());
    let composer = &stage.app.panel_render_caches.conversation_composers[&stage.panel_id];
    assert!(composer.submit_error().is_some());
    assert_kept(&mut stage, before, "a refused send");

    let mut stage = Stage::claude(&format!("{STATUS_ROW}{INPUT_FIELD}"));
    let before = stage.view().scroll_offset_y();
    stage.press(Key::Escape);
    assert_eq!(take_writes(&stage.writes), [b"\x1b".to_vec()]);
    assert_kept(&mut stage, before, "a stop");

    let mut stage = Stage::claude(INPUT_FIELD);
    let before = stage.view().scroll_offset_y();
    let change = ComposerAction::SelectModel {
        model_id: "claude-sonnet-5-5".into(),
        effort: "medium".into(),
    };
    let (ctx, id) = (stage.ctx.clone(), stage.panel_id);
    stage.app.sync.test_agent_catalogs = vec![claude_catalog("local")];
    stage
        .app
        .execute_composer_actions(&ctx, id, vec![change], PanelAgentState::WaitingForInput);
    assert!(stage.app.has_pending_model_switch(id));
    assert_kept(&mut stage, before, "a model change");

    let mut stage = Stage::claude(CLAUDE_PERMISSION_SUFFIX);
    let before = stage.view().scroll_offset_y();
    stage.press(Key::Num1);
    assert!(!take_writes(&stage.writes).is_empty(), "the answer goes to the agent");
    assert_kept(&mut stage, before, "an answer");

    let card = QUESTION_SINGLE_FIXTURE.find("────").expect("card");
    let mut stage = Stage::claude(&QUESTION_SINGLE_FIXTURE[card..].replace('\n', "\r\n"));
    let id = stage.panel_id;
    let composers = &mut stage.app.panel_render_caches.conversation_composers;
    composers.get_mut(&id).expect("composer").request_focus();
    let _ = frame(&stage.ctx, &mut stage.app, Vec::new());
    let before = stage.view().scroll_offset_y();
    let _ = frame(&stage.ctx, &mut stage.app, vec![Event::Text("Harbour log".to_owned())]);
    stage.press(Key::Enter);
    assert_eq!(take_writes(&stage.writes), [b"3\x1b[200~Harbour log\x1b[201~".to_vec()]);
    assert_kept(&mut stage, before, "a typed answer");
}

#[test]
fn the_wheel_and_the_scroll_bar_stop_the_move_after_a_send_at_once() {
    for wheel in [true, false] {
        let mut stage = Stage::claude(INPUT_FIELD);
        let id = stage.view().last_scroll_area_id_for_test().expect("scroll area");
        let bar = stage.ctx.read_response(id.with(1usize)).expect("scroll bar");
        let area = message_area(&stage.ctx, &mut stage.app).expect("a reply");
        let to_screen = stage.ctx.layer_transform_to_global(bar.layer_id).unwrap_or_default();
        let at = if wheel {
            area.center()
        } else {
            to_screen * bar.rect.center()
        };
        for _ in 0..4 {
            let _ = frame(&stage.ctx, &mut stage.app, vec![Event::PointerMoved(at)]);
        }
        stage.send(MESSAGE);
        let _ = frame(&stage.ctx, &mut stage.app, Vec::new());
        assert!(stage.view().is_scroll_animating());
        let input = if wheel {
            wheel_up()
        } else {
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }
        };
        let _ = frame(&stage.ctx, &mut stage.app, vec![input]);
        assert!(!stage.view().is_scroll_animating(), "wheel: {wheel}");
        let taken = stage.view().scroll_offset_y();
        stage.reply(MESSAGE, INPUT_FIELD);
        stage.paint_reply(|view| {
            assert!(!view.is_following_tail(), "wheel: {wheel}");
            assert!(view.scroll_offset_y() <= taken + 0.5, "wheel: {wheel}");
        });
    }
}

/// A press holds the text at the end below the pointer (CONV-260). A send still goes to that end, and
/// the release shows the message and its reply.
#[test]
fn a_send_with_the_pointer_down_goes_to_the_end_and_the_release_shows_the_reply() {
    for scrolled_up in [true, false] {
        let mut stage = Stage::claude(INPUT_FIELD);
        if !scrolled_up {
            press(&stage.ctx, &mut stage.app, Key::End, Modifiers::CTRL);
            stage.settle();
            assert!(stage.view().is_following_tail());
        }
        let at = message_area(&stage.ctx, &mut stage.app).expect("a reply").center();
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(&stage.ctx, &mut stage.app, vec![Event::PointerMoved(at)]);
        let _ = frame(&stage.ctx, &mut stage.app, vec![button(true)]);
        stage.send(MESSAGE);
        assert_eq!(stage.view().is_scroll_animating(), scrolled_up);
        stage.settle();
        assert!(stage.view().is_following_tail(), "scrolled up: {scrolled_up}");
        let held = stage.view().scroll_offset_y();

        stage.reply(MESSAGE, INPUT_FIELD);
        stage.paint_reply(|view| {
            let offset = view.scroll_offset_y();
            assert!(
                (offset - held).abs() < 0.5,
                "a press holds the text: {held} to {offset}"
            );
        });
        assert!(!is_in_view(&stage.ctx, &mut stage.app, REPLY));

        let _ = frame(&stage.ctx, &mut stage.app, vec![button(false)]);
        stage.settle();
        stage.assert_in_view(MESSAGE);
        stage.assert_in_view(REPLY);
    }
}

fn run_until_in_view(pair: &mut SyncedAway, needle: &str) {
    let until = Instant::now() + Duration::from_secs(8);
    while !is_in_view(&pair.away_ctx, &mut pair.away_app, needle) {
        assert!(Instant::now() < until, "{needle:?} never came into view");
        let _ = frame(&pair.home_ctx, &mut pair.home_app, Vec::new());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// An away device that shows a conversation, scrolled up with the wheel.
fn scrolled_up_away_device() -> SyncedAway {
    let mut pair = synced_away_claude_panel();
    let id = pair.away_panel_id;
    pair.away_app.minimap_visible = false;
    pair.show_at_home(screen(40, INPUT_FIELD).as_bytes(), "Station 40 is nominal");
    let ctx = pair.away_ctx.clone();
    run_until_in_view(&mut pair, "Station 40 is nominal");
    pair.away_app.board.focus(id);
    scroll_up(&ctx, &mut pair.away_app, id);
    pair
}

/// Send [`MESSAGE`] as one input with its Enter. The home gives no result until its agent shows the text.
fn send_from_away(pair: &mut SyncedAway) {
    let (ctx, id) = (pair.away_ctx.clone(), pair.away_panel_id);
    let _ = frame(&ctx, &mut pair.away_app, vec![Event::Paste(MESSAGE.to_owned())]);
    let _ = frame(&ctx, &mut pair.away_app, Vec::new());
    let before = view(&pair.away_app, id).scroll_offset_y();
    press(&ctx, &mut pair.away_app, Key::Enter, Modifiers::NONE);
    settle(&ctx, &mut pair.away_app);
    assert_eq!(sent_inputs(pair), 1);
    assert!(composer(pair).deliveries.oldest_one_input().is_some());
    let after = view(&pair.away_app, id).scroll_offset_y();
    assert!(!view(&pair.away_app, id).is_following_tail(), "no result, no move");
    assert!((after - before).abs() < 0.5, "{before} to {after}");
}

/// Whether the result left a record that ends a return to a message (CONV-316).
fn takes_navigation(pair: &mut SyncedAway) -> bool {
    let views = &mut pair.away_app.panel_render_caches.conversation_views;
    views.get_mut(&pair.away_panel_id).expect("view").take_navigation()
}

/// A message with its Enter in one input is sent when the home delivered it, not when it left this device.
#[test]
fn sync_a_message_from_a_scrolled_up_away_device_brings_its_view_to_the_end() {
    let mut pair = scrolled_up_away_device();
    let (ctx, id) = (pair.away_ctx.clone(), pair.away_panel_id);
    let line = pair.home_line();
    send_from_away(&mut pair);

    run_until(&mut pair, "the text at the home", |pair| pair.home_typed_since(&line));
    let field = INPUT_FIELD.replace("❯\u{a0}", &format!("❯\u{a0}{MESSAGE}"));
    pair.show_at_home(format!("\x1b[3A\x1b[J{field}").as_bytes(), MESSAGE);
    run_until(&mut pair, "the result", |pair| {
        composer(pair).deliveries.oldest_one_input().is_none()
    });
    assert_eq!(composer(&pair).submit_error(), None);
    let more = format!("\x1b[3A\x1b[J❯ {MESSAGE}\r\n\r\n⏺ {REPLY}.\r\n\r\n{INPUT_FIELD}");
    pair.show_at_home(more.as_bytes(), REPLY);
    run_until_in_view(&mut pair, REPLY);
    settle(&ctx, &mut pair.away_app);
    assert!(view(&pair.away_app, id).is_following_tail());
    assert!(is_in_view(&ctx, &mut pair.away_app, MESSAGE));
    assert_eq!(sent_inputs(&pair), 1);
}

#[test]
fn sync_only_a_message_that_went_out_moves_the_view_of_a_scrolled_up_away_device() {
    for (result, moves) in [
        (SyncSubmitResult::Delivered, true),
        (SyncSubmitResult::TwoInputs, true),
        (SyncSubmitResult::NotTyped("busy".into()), false),
        (SyncSubmitResult::NotSubmitted("busy".into()), false),
        (SyncSubmitResult::Unknown, false),
    ] {
        let mut pair = scrolled_up_away_device();
        let (ctx, id) = (pair.away_ctx.clone(), pair.away_panel_id);
        send_from_away(&mut pair);
        let before = view(&pair.away_app, id).scroll_offset_y();
        let sent = take_message(&mut pair);
        end(&mut pair, sent, &result);
        assert_eq!(view(&pair.away_app, id).is_scroll_animating(), moves, "{result:?}");
        assert_eq!(takes_navigation(&mut pair), moves, "{result:?}");
        settle(&ctx, &mut pair.away_app);
        assert_eq!(view(&pair.away_app, id).is_following_tail(), moves, "{result:?}");
        if !moves {
            let after = view(&pair.away_app, id).scroll_offset_y();
            assert!((after - before).abs() < 0.5, "{result:?}: {before} to {after}");
        }
    }
}

/// The field of a long draft shrinks at the Send. The person did not move the view, so the result still moves it.
#[test]
fn sync_a_long_draft_of_an_away_device_brings_the_view_to_the_end_with_its_result() {
    let mut pair = scrolled_up_away_device();
    let (ctx, id) = (pair.away_ctx.clone(), pair.away_panel_id);
    slow_link(&mut pair);
    let _ = frame(&ctx, &mut pair.away_app, vec![Event::Paste(long_message())]);
    settle(&ctx, &mut pair.away_app);
    assert!(!view(&pair.away_app, id).is_following_tail());
    press(&ctx, &mut pair.away_app, Key::Enter, Modifiers::NONE);
    settle(&ctx, &mut pair.away_app);
    assert_eq!(sent_inputs(&pair), 1);
    assert!(!view(&pair.away_app, id).is_following_tail(), "no result, no move");
    let sent = take_message(&mut pair);
    end(&mut pair, sent, &SyncSubmitResult::Delivered);
    settle(&ctx, &mut pair.away_app);
    assert!(view(&pair.away_app, id).is_following_tail());
}

/// The result can come seconds after the Send. The place that the person chose in that time wins.
#[test]
fn sync_a_late_result_does_not_move_a_view_that_the_person_moved_after_the_send() {
    for wheel in [true, false] {
        for result in [SyncSubmitResult::Delivered, SyncSubmitResult::TwoInputs] {
            let mut pair = scrolled_up_away_device();
            let (ctx, id) = (pair.away_ctx.clone(), pair.away_panel_id);
            send_from_away(&mut pair);
            if wheel {
                let _ = frame(&ctx, &mut pair.away_app, vec![wheel_up()]);
            } else {
                press(&ctx, &mut pair.away_app, Key::Home, Modifiers::CTRL);
            }
            settle(&ctx, &mut pair.away_app);
            let sent = take_message(&mut pair);
            end(&mut pair, sent, &result);
            assert!(!view(&pair.away_app, id).is_scroll_animating(), "{wheel} {result:?}");
            assert!(!takes_navigation(&mut pair), "{wheel} {result:?}");
            settle(&ctx, &mut pair.away_app);
            assert!(!view(&pair.away_app, id).is_following_tail(), "{wheel} {result:?}");
        }
    }
}
