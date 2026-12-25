//! An input of the person while the view returns to its message after a home restart
//! (`CONV-316`).

use std::cell::Cell;
use std::time::{Duration, Instant};

use alacritty_terminal::term::TermMode;
use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use horizon_conversation::BlockId;
use horizon_core::sync::{SyncPanelMirrorState, SyncPanelRef, SyncSubmitResult, SyncSubscriber};
use horizon_core::{Panel, ReadingPosition};
use horizon_netsim::{LinkProxy, ProfileName};

use super::super::super::conversation_find::step_match_for_test;
use super::super::{AwayMirrorFixture, TURNS, build_synthetic_claude_history, step_panels_only};
use super::fallback::temporary_prompt;
use super::offline::interrupt;
use super::offline_tail::away_on_a_link;
use super::{
    home_port, read_older_message, reading, restart_in_place, restart_with_transcript, snapshot, start_home,
    step_until, stop_home, view, view_mut, wheel,
};
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_view::SeenPlace;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Place {
    /// The view shows the new live end while it loads the page of the message.
    WaitsForPage,
    /// The message is in the live tail, and the view shows it.
    InTail,
}

const PASTE_ON: &[u8] = b"\x1b[?2004h";

const PLACES: [Place; 2] = [Place::WaitsForPage, Place::InTail];

pub(super) fn frame(fx: &mut AwayMirrorFixture, events: Vec<Event>) {
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, events);
}

fn press(fx: &mut AwayMirrorFixture, key: Key, modifiers: Modifiers) {
    let event = Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(fx, vec![event]);
}

/// Press at `from` on the canvas, move by `down` points and release.
fn drag(fx: &mut AwayMirrorFixture, from: Pos2, down: f32) {
    let canvas = fx.app.canvas_rect(&fx.ctx);
    let from = fx.app.canvas_to_screen(canvas, from);
    drag_on_screen(fx, from, down);
}

fn drag_on_screen(fx: &mut AwayMirrorFixture, mut pos: Pos2, down: f32) {
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(fx, vec![Event::PointerMoved(pos)]);
    frame(fx, vec![button(pos, true)]);
    pos.y += down;
    frame(fx, vec![Event::PointerMoved(pos)]);
    frame(fx, vec![button(pos, false)]);
    frame(fx, vec![Event::PointerGone]);
}

/// Press on the scroll bar at `above_end` points above its lower end, and move by `down` points.
fn drag_the_scroll_bar(fx: &mut AwayMirrorFixture, above_end: f32, down: f32) {
    let id = view(fx).last_scroll_area_id_for_test().expect("scroll area");
    let bar = fx.ctx.read_response(id.with(1usize)).expect("scroll bar").rect;
    drag(fx, Pos2::new(bar.center().x, bar.bottom() - above_end), down);
}

pub(in super::super) fn click_jump_to_live(fx: &mut AwayMirrorFixture) {
    let button = view(fx).last_jump_to_live_rect().expect("button").center();
    drag(fx, button, 0.0);
}

/// A view that returns to its message after a restart, on a link that is too slow for the
/// page of the message.
pub(super) fn returning(place: Place, input: Option<Input>) -> (AwayMirrorFixture, LinkProxy) {
    let (mut fx, link) = away_on_a_link();
    if let Some(input) = input {
        prepare(&mut fx, input);
    }
    if place == Place::WaitsForPage {
        read_older_message(&mut fx, 2);
    } else {
        wheel(&mut fx, 160.0, 2);
        assert!(step_until(&mut fx, Duration::from_secs(5), |fx| {
            !fx.ctx.input(egui::InputState::is_scrolling) && reading(fx).is_some()
        }));
    }
    let epoch = restart_with_a_paste(&mut fx, &link, place, input);
    for _ in 0..3 {
        frame(&mut fx, Vec::new());
    }
    assert!(
        returns_after(&fx, epoch, place),
        "{place:?}: the return must be active at the input"
    );
    if input == Some(Input::Send) {
        assert!(knows_paste(&fx), "the mirror must know that the program takes a paste");
    }
    // An open Find keeps the loaded pages, so the view does not go to the new live end first.
    if input != Some(Input::FindNext) {
        assert_eq!(view(&fx).is_following_tail(), place == Place::WaitsForPage, "{place:?}");
    }
    (fx, link)
}

/// The view returns to its message in the stream that came after `epoch`.
fn returns_after(fx: &AwayMirrorFixture, epoch: u64, place: Place) -> bool {
    ![0, epoch].contains(&snapshot(fx).stream_epoch)
        && view(fx)
            .paging_state()
            .remote_restore
            .is_some_and(|restore| restore.found.is_some() == (place == Place::InTail))
}

/// Restart the home with a program that takes a paste, and wait until the view returns to its
/// message. Gives the stream epoch from before the restart.
///
/// Only a frame of the view asks for the page of the message. Thus no frame runs until the new
/// conversation is here. An input that needs the paste mode also waits for the new terminal and
/// its screen. The link is slow before the first frame, so the page comes later.
fn restart_with_a_paste(fx: &mut AwayMirrorFixture, link: &LinkProxy, place: Place, input: Option<Input>) -> u64 {
    let epoch = snapshot(fx).stream_epoch;
    let old_terminal = terminal_mirror(fx).map(|mirror| mirror.epoch());
    let mut transcript = PASTE_ON.to_vec();
    transcript.extend(build_synthetic_claude_history("harbour", 1, TURNS));
    restart_with_transcript(fx, transcript);
    let deadline = Instant::now() + Duration::from_secs(20);
    // The terminal of the old home can still know the paste mode. Only the screen of the new one counts.
    while [0, epoch].contains(&snapshot(fx).stream_epoch)
        || input == Some(Input::Send) && !(has_new_screen(fx, old_terminal) && knows_paste(fx))
    {
        assert!(
            Instant::now() < deadline,
            "{place:?}, {input:?}: the restarted home does not arrive: stream epoch {epoch} to {}, terminal epoch {old_terminal:?} to {:?}, new screen {}, paste {}, connection error {:?}",
            snapshot(fx).stream_epoch,
            terminal_mirror(fx).map(|mirror| mirror.epoch()),
            has_new_screen(fx, old_terminal),
            knows_paste(fx),
            fx.app.sync.subscriber().and_then(SyncSubscriber::last_error),
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    link.set_profile(ProfileName::GeoSatellite.profile());
    if !step_until(fx, Duration::from_secs(20), |fx| returns_after(fx, epoch, place)) {
        let (snap, state) = (snapshot(fx), view(fx).paging_state());
        panic!(
            "{place:?}, {input:?}: no return starts: epoch {epoch} to {}, connection error {:?}, return {:?}, reading {:?}, view at {:?}",
            snap.stream_epoch,
            fx.app.sync.subscriber().and_then(SyncSubscriber::last_error),
            state.remote_restore,
            state.remote_reading,
            shown(fx)
        );
    }
    epoch
}

fn terminal_mirror(fx: &AwayMirrorFixture) -> Option<SyncPanelMirrorState> {
    let subscriber = fx.app.sync.subscriber().expect("subscriber");
    subscriber.panel_mirror("home-paging", "p-mirror-1")
}

fn has_new_screen(fx: &AwayMirrorFixture, old_terminal: Option<u64>) -> bool {
    terminal_mirror(fx).is_some_and(|mirror| Some(mirror.epoch()) != old_terminal && mirror.screen().is_some())
}

pub(super) fn return_is_active(fx: &AwayMirrorFixture) -> bool {
    view(fx).paging_state().remote_restore.is_some()
}

/// Each navigation of a person in a conversation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Input {
    CtrlEnd,
    CtrlHome,
    PageUp,
    PageDown,
    JumpButton,
    Send,
    OutlineRow,
    FindFirst,
    FindNext,
    WhyMessage,
    Wheel,
    ScrollBar,
    ScrollBarToEnd,
}

const TO_THE_LIVE_END: [Input; 4] = [Input::CtrlEnd, Input::PageDown, Input::JumpButton, Input::Send];
const UP: [Input; 4] = [Input::CtrlHome, Input::PageUp, Input::Wheel, Input::ScrollBar];
const TO_A_PLACE: [Input; 4] = [Input::OutlineRow, Input::FindFirst, Input::FindNext, Input::WhyMessage];

fn find(fx: &mut AwayMirrorFixture, query: &str) {
    let finds = &mut fx.app.panel_render_caches.conversation_finds;
    let find = finds.entry(fx.mirror_id).or_default();
    find.open_and_focus();
    find.set_query_for_test(query);
    wait_for_find(fx);
}

fn wait_for_find(fx: &mut AwayMirrorFixture) {
    for _ in 0..2 {
        frame(fx, Vec::new());
        assert!(fx.app.conversation_find_worker.wait_until_idle(Duration::from_secs(5)));
    }
    frame(fx, Vec::new());
}

/// Show the control that `input` uses, before the person starts to read.
fn prepare(fx: &mut AwayMirrorFixture, input: Input) {
    match input {
        Input::OutlineRow => {
            fx.ctx
                .data_mut(|data| data.insert_temp(egui::Id::NULL, [2000.0_f32, 820.0]));
            fx.app.board.panel_mut(fx.mirror_id).expect("panel").layout.size = [1900.0, 620.0];
        }
        Input::WhyMessage => fx.app.template_config.features.conversation_why_strip = true,
        Input::FindNext => find(fx, "harbour turn"),
        Input::Send => take_a_paste(fx),
        _ => {}
    }
    for _ in 0..10 {
        frame(fx, Vec::new());
    }
}

/// The mirror knows that the program takes a paste. A message then goes as one input, and its
/// result comes later. Without a paste, it goes as two inputs.
fn take_a_paste(fx: &mut AwayMirrorFixture) {
    fx.src_term.write_input(PASTE_ON);
    let subscriber = fx.app.sync.subscriber().expect("subscriber");
    subscriber.set_visible_panels(vec![SyncPanelRef {
        node_id: "home-paging".into(),
        panel_id: "p-mirror-1".into(),
    }]);
    assert!(
        step_until(fx, Duration::from_secs(10), knows_paste),
        "the mirror must know that the program takes a paste"
    );
}

fn knows_paste(fx: &AwayMirrorFixture) -> bool {
    let mirror = fx.app.board.panel(fx.mirror_id).and_then(Panel::terminal);
    mirror.is_some_and(|terminal| terminal.mode().contains(TermMode::BRACKETED_PASTE))
}

pub(super) fn composer(fx: &mut AwayMirrorFixture) -> &mut ComposerWidgetState {
    let composers = &mut fx.app.panel_render_caches.conversation_composers;
    composers.get_mut(&fx.mirror_id).expect("composer")
}

pub(super) fn type_and_send(fx: &mut AwayMirrorFixture) {
    composer(fx).request_focus();
    frame(fx, vec![Event::Paste("Please check pier 7".into())]);
    press(fx, Key::Enter, Modifiers::NONE);
    assert!(composer(fx).draft.text.is_empty(), "the message must go out");
}

/// Send a message as one input. It waits until the test gives its result.
pub(super) fn send_without_result(fx: &mut AwayMirrorFixture) {
    type_and_send(fx);
    let waits = composer(fx).deliveries.oldest_one_input();
    assert!(waits.is_some(), "the message waits for its result");
}

pub(super) fn give_result(fx: &mut AwayMirrorFixture, result: &SyncSubmitResult) {
    let mut sent = composer(fx)
        .deliveries
        .settle_one_input(Instant::now(), |_| SyncSubmitResult::Unknown);
    assert_eq!(sent.len(), 1);
    let (message, _) = sent.remove(0);
    let (ctx, id) = (fx.ctx.clone(), fx.mirror_id);
    fx.app.end_one_input_message(&ctx, id, message, result, Instant::now());
}

/// Send a message. The home reports the delivery at once.
fn send(fx: &mut AwayMirrorFixture) {
    send_without_result(fx);
    give_result(fx, &SyncSubmitResult::Delivered);
}

/// Do `input` and return the message that it goes to, if the input names one.
fn navigate(fx: &mut AwayMirrorFixture, input: Input) -> Option<BlockId> {
    match input {
        Input::CtrlEnd => press(fx, Key::End, Modifiers::CTRL),
        Input::CtrlHome => press(fx, Key::Home, Modifiers::CTRL),
        Input::PageUp => press(fx, Key::PageUp, Modifiers::NONE),
        // The first press can start above the end. The others reach the end and stay there.
        Input::PageDown => (0..40).for_each(|_| press(fx, Key::PageDown, Modifiers::NONE)),
        Input::JumpButton => click_jump_to_live(fx),
        Input::Send => send(fx),
        Input::Wheel => wheel(fx, 160.0, 2),
        Input::ScrollBar => drag_the_scroll_bar(fx, 6.0, -60.0),
        // The press is below the handle, so it moves the handle there at once.
        Input::ScrollBarToEnd => drag_the_scroll_bar(fx, 1.0, 40.0),
        Input::OutlineRow => {
            let (target, row) = view(fx).first_outline_row_for_test().expect("outline row");
            drag(fx, row.center(), 0.0);
            return Some(target);
        }
        Input::FindFirst => find(fx, &format!("harbour turn {:04}", TURNS - 8)),
        Input::FindNext => {
            wait_for_find(fx);
            assert!(return_is_active(fx), "an open Find must not end the return by itself");
            let finds = &mut fx.app.panel_render_caches.conversation_finds;
            step_match_for_test(finds.get_mut(&fx.mirror_id).expect("find"), false);
        }
        Input::WhyMessage => {
            let strip = view(fx).why_strip().last_strip_screen_rect().expect("strip").center();
            drag_on_screen(fx, strip, 0.0);
            assert!(return_is_active(fx), "an open sheet must not end the return");
            let row = view(fx).why_strip().last_earlier_rows().first().copied();
            let (target, row, loaded) = row.expect("earlier message");
            assert!(loaded);
            drag(fx, row.center(), 0.0);
            return Some(target);
        }
    }
    None
}

/// The message at the top of the view and its place, or `None` at the live end. A place in
/// history that is not loaded has no message.
fn shown(fx: &AwayMirrorFixture) -> Option<(Option<BlockId>, SeenPlace)> {
    if view(fx).is_following_tail() {
        return None;
    }
    Some((view(fx).seen_block_for_test(), view(fx).seen_place()))
}

/// Do `input` during a return. Then let the page of the message arrive, and check that the view
/// stays where the input put it.
fn check(place: Place, input: Input, reduced_motion: bool) -> Result<(), String> {
    let (mut fx, link) = returning(place, Some(input));
    if reduced_motion {
        fx.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    }
    let restore = view(&fx).paging_state().remote_restore.expect("return");
    let target = navigate(&mut fx, input);
    for _ in 0..60 {
        frame(&mut fx, Vec::new());
    }
    if return_is_active(&fx) {
        return Err("the return is still active".into());
    }
    if input == Input::CtrlHome {
        link.set_profile(ProfileName::Clean.profile());
        let at_first_message = |fx: &AwayMirrorFixture| {
            !snapshot(fx).has_more_above && !view(fx).is_scroll_animating() && !view(fx).is_following_tail()
        };
        let arrived = step_until(&mut fx, Duration::from_secs(20), at_first_message);
        return arrived.then_some(()).ok_or_else(|| "not at the first message".into());
    }
    let put = shown(&fx);
    if put.is_none() != TO_THE_LIVE_END.contains(&input) {
        return Err(format!("the input put the view at {put:?}"));
    }
    // Rounding can leave a hairline of the message before it at the top.
    let at_target = |(block, place): (Option<BlockId>, SeenPlace)| block == target || place.part > 0.999;
    if target.is_some() && !put.is_some_and(at_target) {
        return Err(format!("the input goes to {target:?}, not to {put:?}"));
    }
    let at_old_message = |fx: &AwayMirrorFixture| {
        let old = restore.found;
        old.is_some_and(|block| view(fx).is_at_seen_place(block, restore.place))
    };
    if at_old_message(&fx) {
        return Err("the view is still at the message of the return".into());
    }
    link.set_profile(ProfileName::Clean.profile());
    let _ = step_until(&mut fx, Duration::from_millis(1500), |_| false);
    let following = view(&fx).is_following_tail();
    let stays = match put {
        None => following,
        Some((Some(block), place)) => !following && view(&fx).is_at_seen_place(block, place),
        // The drag of the scroll bar goes above the live tail. The page of that place comes in.
        Some((None, _)) => input == Input::ScrollBar && !following && !at_old_message(&fx),
    };
    if stays {
        Ok(())
    } else {
        Err(format!("the view went from {put:?} to {:?}", shown(&fx)))
    }
}

fn each_navigation_wins(place: Place, inputs: &[Input]) {
    let mut wrong = Vec::new();
    for &input in inputs {
        // A view at the live end has no jump button.
        if place == Place::WaitsForPage && input == Input::JumpButton {
            continue;
        }
        for reduced_motion in [false, true] {
            if let Err(reason) = check(place, input, reduced_motion) {
                wrong.push(format!("{input:?}, reduced motion {reduced_motion}: {reason}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{place:?}: {wrong:#?}");
}

#[test]
fn sync_away_a_navigation_to_the_live_end_ends_a_return_that_waits_for_its_page() {
    each_navigation_wins(Place::WaitsForPage, &TO_THE_LIVE_END);
}

#[test]
fn sync_away_a_navigation_to_the_live_end_ends_a_return_to_a_message_in_the_tail() {
    each_navigation_wins(Place::InTail, &TO_THE_LIVE_END);
}

#[test]
fn sync_away_a_navigation_up_ends_a_return_that_waits_for_its_page() {
    each_navigation_wins(Place::WaitsForPage, &UP);
}

#[test]
fn sync_away_a_navigation_up_ends_a_return_to_a_message_in_the_tail() {
    each_navigation_wins(Place::InTail, &UP);
}

#[test]
fn sync_away_a_navigation_to_a_place_ends_a_return_that_waits_for_its_page() {
    each_navigation_wins(Place::WaitsForPage, &TO_A_PLACE);
}

#[test]
fn sync_away_a_navigation_to_a_place_ends_a_return_to_a_message_in_the_tail() {
    each_navigation_wins(Place::InTail, &TO_A_PLACE);
}

/// The scrolls of the return itself do not end it.
#[test]
fn sync_away_a_return_without_input_goes_to_its_message() {
    for place in PLACES {
        let (mut fx, link) = returning(place, None);
        let restore = view(&fx).paging_state().remote_restore.expect("return");
        link.set_profile(ProfileName::Clean.profile());
        // The return holds a message in the live tail, because new output can move it out.
        let limit = Duration::from_secs(if place == Place::InTail { 3 } else { 20 });
        let done = step_until(&mut fx, limit, |fx| !return_is_active(fx));
        assert_eq!(done, place == Place::WaitsForPage, "{place:?}");
        assert_comes_to_message(&mut fx, &restore.position, restore.place, &format!("{place:?}"));
    }
}

/// The view shows the message of `position` at `place`. The return keeps a message in the live
/// tail active, and ends when the message is in a loaded page.
pub(super) fn is_at_message(fx: &AwayMirrorFixture, position: &ReadingPosition, place: SeenPlace) -> bool {
    let Some((Some(block), _)) = shown(fx) else {
        return false;
    };
    let state = view(fx).paging_state();
    let returned = match (state.remote_reading, state.remote_restore) {
        (Some(now), _) => now.position.message == position.message,
        (None, Some(now)) => now.position.message == position.message && now.found == Some(block),
        (None, None) => false,
    };
    returned && view(fx).is_at_seen_place(block, place)
}

pub(super) fn assert_at_message(fx: &AwayMirrorFixture, position: &ReadingPosition, place: SeenPlace, what: &str) {
    assert!(is_at_message(fx, position, place), "{what}: at {:?}", shown(fx));
}

/// The place after a navigation is the new reading position. The home can restart again before
/// the page of the first message arrives.
#[test]
fn sync_away_a_second_restart_after_page_up_returns_to_the_new_place() {
    let (mut fx, link) = returning(Place::WaitsForPage, Some(Input::PageUp));
    let old = view(&fx).paging_state().remote_restore.expect("return").position;
    let _ = navigate(&mut fx, Input::PageUp);
    paint_until(&mut fx, "the new place is saved", |fx| {
        !view(fx).is_scroll_animating() && reading(fx).is_some()
    });
    let new = reading(&fx).expect("the new place is saved");
    assert_ne!(new.position.message, old.message);
    assert!(snapshot(&fx).history_document.is_none(), "the old page is not here yet");
    let epoch = snapshot(&fx).stream_epoch;
    link.set_profile(ProfileName::Clean.profile());
    restart_with_transcript(&mut fx, build_synthetic_claude_history("harbour", 1, TURNS));
    assert!(step_until(&mut fx, Duration::from_secs(20), |fx| {
        let shown = view(fx).paging_state().remote_stream_epoch;
        ![0, epoch].contains(&shown)
    }));
    assert_comes_to_message(&mut fx, &new.position, new.place, "second restart");
}

/// Paint frames without a pause until `done`. The clock of the test moves the animations.
fn paint_until(fx: &mut AwayMirrorFixture, what: &str, done: impl Fn(&AwayMirrorFixture) -> bool) {
    for _ in 0..600 {
        frame(fx, Vec::new());
        if done(fx) {
            return;
        }
    }
    panic!("{what}");
}

/// Wait until the view shows the message of `position` at `place` for one second without a
/// break. The replay of a restarted home can move the live tail for some time.
fn assert_comes_to_message(fx: &mut AwayMirrorFixture, position: &ReadingPosition, place: SeenPlace, what: &str) {
    let since = Cell::new(None);
    let holds = |fx: &AwayMirrorFixture| {
        if !is_at_message(fx, position, place) {
            since.set(None);
            return false;
        }
        let start = since.get().unwrap_or_else(Instant::now);
        since.set(Some(start));
        start.elapsed() >= Duration::from_secs(1)
    };
    if !step_until(fx, Duration::from_secs(20), holds) {
        assert_at_message(fx, position, place, what);
        panic!("{what}: the view does not stay at the message");
    }
}

/// Stop the home, and wait for the lost connection without a frame.
fn stop_home_between_two_frames(fx: &mut AwayMirrorFixture) -> u16 {
    let port = home_port(fx);
    fx.home.stop(Duration::from_millis(500));
    let subscriber = fx.app.sync.subscriber().expect("subscriber");
    let deadline = Instant::now() + Duration::from_secs(10);
    while subscriber.hub_supports_conversation() {
        assert!(Instant::now() < deadline, "the lost connection must show");
        std::thread::sleep(Duration::from_millis(5));
    }
    port
}

/// Wait without a frame until the snapshot holds the stream after `old`.
fn wait_for_the_new_stream(fx: &AwayMirrorFixture, old: u64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let now = snapshot(fx);
        if ![0, old].contains(&now.stream_epoch) && now.has_more_above {
            return;
        }
        assert!(Instant::now() < deadline, "the new stream must arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Restart the home and stop before the first frame that shows the new stream.
fn restart_before_the_first_frame(fx: &mut AwayMirrorFixture) {
    let old = snapshot(fx).stream_epoch;
    let port = stop_home(fx);
    start_home(fx, port, build_synthetic_claude_history("harbour", 1, TURNS));
    wait_for_the_new_stream(fx, old);
    assert_eq!(view(fx).paging_state().remote_stream_epoch, old, "no frame showed it");
}

/// What starts a return in the frame of the key.
#[derive(Clone, Copy, Debug)]
enum Start {
    NewStream,
    /// The frame before did not paint the panel.
    Resume,
    /// A prompt opened and closed between two frames, and the older page is gone.
    LostPage,
}

/// Each start of a return can come in the frame of a key. The key wins.
#[test]
fn sync_away_a_key_in_the_frame_that_starts_a_return_wins() {
    let mut wrong = Vec::new();
    for start in [Start::NewStream, Start::Resume, Start::LostPage] {
        for (key, modifiers) in [(Key::PageUp, Modifiers::NONE), (Key::Home, Modifiers::CTRL)] {
            let (mut fx, _link) = away_on_a_link();
            fx.ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let old = read_older_message(&mut fx, 2);
            match start {
                Start::NewStream => restart_before_the_first_frame(&mut fx),
                Start::Resume => {
                    fx.clock += 1.0 / 60.0;
                    let input = egui::RawInput {
                        time: Some(fx.clock),
                        ..Default::default()
                    };
                    let _ = fx.ctx.run_ui(input, |_| {});
                }
                Start::LostPage => temporary_prompt(&mut fx, 0),
            }
            press(&mut fx, key, modifiers);
            let active = return_is_active(&fx);
            let _ = step_until(&mut fx, Duration::from_secs(2), |_| false);
            let _ = step_until(&mut fx, Duration::from_secs(20), |fx| reading(fx).is_some());
            let at = reading(&fx).map(|now| now.position.message);
            if active || at.is_none() || at == Some(old.position.message) {
                wrong.push(format!("{start:?}, {key:?}: return {active}, now at {at:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    let (mut fx, _link) = away_on_a_link();
    let old = read_older_message(&mut fx, 2);
    restart_before_the_first_frame(&mut fx);
    frame(&mut fx, Vec::new());
    assert!(return_is_active(&fx), "without a key, the frame starts a return");
    assert!(step_until(&mut fx, Duration::from_secs(20), |fx| !return_is_active(fx)));
    assert_at_message(&fx, &old.position, old.place, "without a key");
}

/// The record of a jump belongs to the return that is active at the jump.
#[test]
fn sync_away_an_old_jump_does_not_end_a_later_return() {
    let (mut fx, _link) = away_on_a_link();
    let transcript = || build_synthetic_claude_history("harbour", 1, TURNS);
    read_older_message(&mut fx, 2);
    press(&mut fx, Key::End, Modifiers::CTRL);
    restart_in_place(&mut fx, transcript());
    assert!(step_until(&mut fx, Duration::from_secs(10), |fx| {
        view(fx).is_following_tail() && !return_is_active(fx)
    }));

    let before = read_older_message(&mut fx, 2);
    restart_in_place(&mut fx, transcript());
    assert!(step_until(&mut fx, Duration::from_secs(20), |fx| {
        !return_is_active(fx) && !view(fx).is_following_tail() && reading(fx).is_some()
    }));
    assert_eq!(reading(&fx).map(|r| r.key.1.line()), Some(before.key.1.line()));
}

/// The link is down, so no return is active yet. A jump then replaces the place of the return.
#[test]
fn sync_away_a_jump_on_a_lost_link_keeps_the_view_at_the_live_end() {
    for input in [Input::CtrlEnd, Input::JumpButton] {
        let (mut fx, link) = away_on_a_link();
        read_older_message(&mut fx, 2);
        interrupt(&fx, &link);
        for _ in 0..3 {
            frame(&mut fx, Vec::new());
        }
        assert!(!view(&fx).is_following_tail());
        navigate(&mut fx, input);
        // The animation of the jump ends before the link is back.
        for _ in 0..60 {
            frame(&mut fx, Vec::new());
        }
        link.set_blackout(false);
        assert!(step_until(&mut fx, Duration::from_secs(20), |fx| {
            fx.app
                .sync
                .subscriber()
                .expect("subscriber")
                .hub_supports_conversation()
        }));
        let _ = step_until(&mut fx, Duration::from_secs(2), |_| false);
        assert!(view(&fx).is_following_tail() && !return_is_active(&fx), "{input:?}");
        assert!(
            !view_mut(&mut fx).take_navigation(),
            "no record stays for a later return"
        );
    }
}

/// The link goes while the animation of the jump still runs. The jump ends without a link, or
/// after the home is back. No message that it passed is a place to return to. The scroll bar has
/// no animation: the view is at the live end before the link can go.
#[test]
fn sync_away_a_link_lost_during_a_jump_keeps_the_view_at_the_live_end() {
    let mut wrong = Vec::new();
    for input in [Input::CtrlEnd, Input::JumpButton, Input::ScrollBarToEnd] {
        for frames_without_a_link in [true, false] {
            let (mut fx, _link) = away_on_a_link();
            read_older_message(&mut fx, 2);
            navigate(&mut fx, input);
            frame(&mut fx, Vec::new());
            let old = snapshot(&fx).stream_epoch;
            let port = stop_home_between_two_frames(&mut fx);
            let (runs, ended) = (view(&fx).is_scroll_animating(), view(&fx).is_following_tail());
            let animated = input != Input::ScrollBarToEnd;
            assert_eq!(
                (runs, ended),
                (animated, !animated),
                "{input:?}: the jump at the lost link"
            );
            if frames_without_a_link {
                // The home can report itself offline before the link goes. The panel then shows
                // the terminal, and the jump ends when the home is back.
                for _ in 0..60 {
                    frame(&mut fx, Vec::new());
                }
            }
            start_home(&mut fx, port, build_synthetic_claude_history("harbour", 1, TURNS));
            wait_for_the_new_stream(&fx, old);
            frame(&mut fx, Vec::new());
            let returns = return_is_active(&fx);
            let _ = step_until(&mut fx, Duration::from_secs(2), |_| false);
            if returns || !view(&fx).is_following_tail() {
                let at = shown(&fx);
                wrong.push(format!(
                    "{input:?}, frames without a link {frames_without_a_link}: return {returns}, at {at:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
