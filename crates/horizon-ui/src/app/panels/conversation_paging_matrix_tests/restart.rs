//! A home restart starts a new stream epoch while the away view reads older history.

pub(super) mod address;
mod fallback;
mod late;
mod live_end;
mod off_screen;
mod offline;
mod offline_tail;
mod return_place;
mod send_during_return;
mod silent_link;
mod stopped_home;
mod tail_edge;

pub(super) use live_end::click_jump_to_live;
pub(super) use offline_tail::away_with_replay_on_a_link;

use std::time::{Duration, Instant};

use egui::{Event, Modifiers, MouseWheelUnit, TouchPhase, Vec2};

use horizon_conversation::{BlockId, CONVERSATION_HISTORY_PAGE_LINES, MAX_LOADED_HISTORY_PAGES};
use horizon_core::sync::RemoteConversationSnapshot;
use horizon_core::{ReadingPosition, Terminal, TerminalSpawnOptions};

use crate::conversation_view::{ConversationView, RemoteReading};

use super::{
    AwayMirrorFixture, ScrollInputKind, TURNS, VIEWPORT, build_synthetic_claude_history, drive_input_to_top, raw_input,
    setup_away_mirrored_app, start_home_service_with_claude_panel, step_panels_only,
};

/// Turns that the restarted panel shows before the away device connects again.
const FIRST_TURNS: usize = 5;
const TURNS_PER_FRAME: usize = 20;

pub(super) fn snapshot(fx: &AwayMirrorFixture) -> RemoteConversationSnapshot {
    fx.app
        .sync
        .subscriber()
        .expect("sub")
        .remote_conversation("home-paging", "p-mirror-1")
        .expect("snap")
}

fn older_history_is_loaded(snap: &RemoteConversationSnapshot) -> bool {
    let oldest_loaded = snap
        .history_document
        .as_ref()
        .and_then(|doc| doc.blocks.first().map(|block| block.id.line()));
    !snap.loading_older
        && oldest_loaded
            .zip(snap.tail_first_line())
            .is_some_and(|(oldest, tail)| oldest < tail)
}

/// Step frames without input until `done` holds. Returns `false` at the time limit.
pub(super) fn step_until(
    fx: &mut AwayMirrorFixture,
    limit: Duration,
    done: impl Fn(&AwayMirrorFixture) -> bool,
) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        if done(fx) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

pub(super) fn wheel(fx: &mut AwayMirrorFixture, delta_y: f32, frames: usize) {
    let center = view(fx).last_scroll_rect().center();
    for _ in 0..frames {
        let wheel = Event::MouseWheel {
            source: egui::MouseWheelSource::Trackpad,
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, delta_y),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        let _ = step_panels_only(
            &fx.ctx,
            &mut fx.app,
            &mut fx.clock,
            vec![Event::PointerMoved(center), wheel],
        );
    }
}

/// A fresh paging terminal must finish configuring its input before the first replay batch.
pub(super) fn spawn_paging_terminal(temp: &tempfile::TempDir, replay_bytes: Vec<u8>) -> Terminal {
    // Before stty runs the PTY can echo the first batch and change the replay's line numbers.
    // Each restart uses the same working directory, so give each child its own ready file.
    let startup = tempfile::tempdir_in(temp.path()).expect("paging terminal startup directory");
    let ready = startup.path().join("ready");
    let src_term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "stty -echo raw && : > \"$1\" && exec cat".into(),
            "paging".into(),
            ready.to_str().expect("paging terminal path").into(),
        ],
        cwd: Some(temp.path().to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 20_000,
        window_id: 1,
        replay_bytes,
        env: std::collections::HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn home term");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready.is_file() {
        assert!(
            Instant::now() < deadline,
            "paging terminal did not disable echo and enter raw mode before the first write"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    src_term
}

/// Restart with the specified transcript already in the terminal before the next subscription.
fn restart_home_on_the_same_address(fx: &mut AwayMirrorFixture, turns: usize) {
    restart_with_transcript(fx, build_synthetic_claude_history("harbour", 1, turns));
}

fn restart_with_transcript(fx: &mut AwayMirrorFixture, replay_bytes: Vec<u8>) {
    let port = stop_home(fx);
    // Force a displaced view even when a network break can keep the older page visible.
    // The restart must still restore the saved reading position from the new stream.
    let _ = view_mut(fx).scroll_to_loaded_top();
    for _ in 0..5 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    start_home(fx, port, replay_bytes);
}

fn home_port(fx: &AwayMirrorFixture) -> u16 {
    let url = fx.home.loopback_ws_url();
    url.trim_end_matches("/sync")
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("home port")
}

/// Stop the home and wait until the away device sees the lost connection.
fn stop_home(fx: &mut AwayMirrorFixture) -> u16 {
    let port = home_port(fx);
    fx.home.stop(Duration::from_millis(500));
    let deadline = Instant::now() + Duration::from_secs(10);
    while fx.app.sync.subscriber().expect("sub").hub_supports_conversation() {
        assert!(
            Instant::now() < deadline,
            "the away device must see the lost connection"
        );
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        std::thread::sleep(Duration::from_millis(15));
    }
    port
}

fn start_home(fx: &mut AwayMirrorFixture, port: u16, replay_bytes: Vec<u8>) {
    let (home, src_term) = start_home_service_with_claude_panel(&fx.temp, port, replay_bytes);
    fx.home = home;
    fx.src_term = src_term;
}

/// Restart the home without a movement of the view: the person did not scroll.
pub(super) fn restart_in_place(fx: &mut AwayMirrorFixture, replay_bytes: Vec<u8>) {
    let epoch = snapshot(fx).stream_epoch;
    let port = stop_home(fx);
    start_home(fx, port, replay_bytes);
    assert!(
        step_until(fx, Duration::from_secs(20), |fx| {
            ![0, epoch].contains(&snapshot(fx).stream_epoch)
        }),
        "the restarted home must publish a new stream epoch"
    );
}

/// Print the turns after `FIRST_TURNS` in the restarted panel, some turns for each frame.
fn print_the_other_turns(fx: &mut AwayMirrorFixture) {
    let mut turn = FIRST_TURNS + 1;
    let mut published = FIRST_TURNS;
    let deadline = Instant::now() + Duration::from_secs(10);
    while turn <= TURNS {
        let count = TURNS_PER_FRAME.min(TURNS + 1 - turn);
        fx.src_term
            .write_input(&build_synthetic_claude_history("harbour", turn, count));
        turn += count;
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        std::thread::sleep(Duration::from_millis(15));
        // Four batches (560 rows) can arrive together. Six exceed the 833-row snapshot
        // budget at 120 columns and can start a new line space during the replay.
        if turn - 1 - published >= 4 * TURNS_PER_FRAME || turn > TURNS {
            published = turn - 1;
            wait_for_reply(fx, published, deadline);
        }
    }
}

pub(super) fn view(fx: &AwayMirrorFixture) -> &ConversationView {
    fx.app
        .panel_render_caches
        .conversation_views
        .get(&fx.mirror_id)
        .expect("view")
}

pub(super) fn view_mut(fx: &mut AwayMirrorFixture) -> &mut ConversationView {
    fx.app
        .panel_render_caches
        .conversation_views
        .get_mut(&fx.mirror_id)
        .expect("view")
}

fn reading(fx: &AwayMirrorFixture) -> Option<RemoteReading> {
    view(fx).paging_state().remote_reading
}

fn read_older_message(fx: &mut AwayMirrorFixture, pages: usize) -> RemoteReading {
    for page in 1..=pages {
        let generation = snapshot(fx).history_generation;
        drive_input_to_top(
            &fx.ctx,
            &mut fx.app,
            fx.mirror_id,
            &mut fx.clock,
            ScrollInputKind::MouseWheel,
            |_, _| {},
        );
        assert!(
            step_until(fx, Duration::from_secs(10), |fx| {
                let snap = snapshot(fx);
                older_history_is_loaded(&snap) && snap.history_generation > generation
            }),
            "older page {page} must load before the restart"
        );
    }
    wheel(fx, -600.0, 2);
    assert!(
        step_until(fx, Duration::from_secs(5), |fx| {
            !fx.ctx.input(egui::InputState::is_scrolling) && reading(fx).is_some()
        }),
        "wheel input must settle before the restart"
    );
    let before = reading(fx).expect("the view reads older history");
    assert!(
        snapshot(fx)
            .tail_first_line()
            .is_some_and(|tail| before.key.1.line() < tail),
        "the message must be in older history"
    );
    before
}

#[test]
fn sync_away_view_loads_older_history_again_after_a_home_restart() {
    let mut fx = setup_away_mirrored_app();
    // The replay keeps a longer live tail than the first subscription. The message on
    // the fourth page stays above both tails even if the wheel settles farther down.
    let before = read_older_message(&mut fx, 4);
    restart_with_short_tail(&mut fx);
    print_the_other_turns(&mut fx);
    assert_restored(&mut fx, before);
    assert_eq!(reading(&fx).map(|r| r.key.1.line()), Some(before.key.1.line()));
}

/// A replay can find the recorded message while it is still in the live tail.
#[test]
fn sync_away_view_reloads_a_match_that_leaves_the_live_tail() {
    use horizon_core::sync::RemoteConversationStatus;

    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 1);
    let initial = snapshot(&fx);
    let RemoteConversationStatus::Document(tail) = initial.status else {
        panic!("expected live document");
    };
    let block = tail.blocks.get(10).expect("message near the start of the live tail").id;
    let before = read_middle_of_message(&mut fx, block);

    // Reproduce the first frame after a restart with one older page already loaded.
    // Only the previous epoch is synthetic. The subscriber supplies both live tails and the gap.
    view_mut(&mut fx).paging_state_mut().remote_stream_epoch = if initial.stream_epoch == 1 { 2 } else { 1 };
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    assert!(
        view(&fx)
            .paging_state()
            .remote_restore
            .is_some_and(|restore| restore.new_epoch && restore.found == Some(block)),
        "the live tail must contain the recorded message during replay"
    );

    // Move the message into a gap, without skipping an entire window of messages.
    let mut turn = TURNS + 1;
    print_until_the_tail_moves(&mut fx, &mut turn);
    let snap = snapshot(&fx);
    assert_eq!(snap.stream_epoch, initial.stream_epoch);
    let first = snap.tail_first_line().expect("new tail");
    let last = tail.blocks.last().expect("previous tail").id.line();
    assert!(first <= last, "the two live tails must overlap");
    let gap = snap.history_hole_line().expect("gap above the new tail");
    assert!((gap..first).contains(&block.line()), "the gap must contain the message");
    assert_restored(&mut fx, before);
}

fn restart_with_short_tail(fx: &mut AwayMirrorFixture) {
    let epoch_before = snapshot(fx).stream_epoch;
    restart_home_on_the_same_address(fx, FIRST_TURNS);
    assert!(
        step_until(fx, Duration::from_secs(20), |fx| {
            let epoch = snapshot(fx).stream_epoch;
            epoch != 0 && epoch != epoch_before && view(fx).paging_state().remote_restore.is_some()
        }),
        "the restarted home must publish a new stream epoch and start a restore"
    );
}

fn assert_restored(fx: &mut AwayMirrorFixture, before: RemoteReading) {
    assert!(
        step_until(fx, Duration::from_secs(10), |fx| {
            older_history_is_loaded(&snapshot(fx)) && reading(fx).is_some()
        }),
        "paging stopped before the recorded message"
    );
    // The live tail can move on after the restore. The gap then starts directly below the
    // message, so another block follows it.
    let after = before.position.after;
    assert_eq!(
        reading(fx).map(|r| ReadingPosition { after, ..r.position }),
        Some(before.position),
        "the same part of the same message must be at the top without input"
    );
}

/// The same wheel distance can stop exactly on a block boundary on another desktop.
fn read_middle_of_message(fx: &mut AwayMirrorFixture, block: BlockId) -> RemoteReading {
    view_mut(fx).restore_reading_position(block, 0.5);
    assert!(
        step_until(fx, Duration::from_secs(5), |fx| {
            reading(fx).is_some_and(|r| r.key.1 == block && r.position.offset == 500)
        }),
        "half the recorded message must be above the top before the restart"
    );
    reading(fx).expect("message at the top")
}

fn restore_after_new_output(extra_turns: usize, pages: usize) {
    let mut fx = setup_away_mirrored_app();
    let block = read_older_message(&mut fx, 3).key.1;
    let before = read_middle_of_message(&mut fx, block);
    assert!(before.position.offset > 0, "part of the message must be above the top");
    restart_after_new_output(&mut fx, extra_turns, pages);
    assert_restored(&mut fx, before);
}

/// Restart the home with `extra_turns` more turns, so that the new live tail starts more than
/// `pages` pages after the old live tail.
fn restart_after_new_output(fx: &mut AwayMirrorFixture, extra_turns: usize, pages: usize) {
    let old = snapshot(fx);
    // The home adds seven lines per turn before the first full document.
    restart_home_on_the_same_address(fx, TURNS + extra_turns);
    assert!(
        step_until(fx, Duration::from_secs(10), |fx| {
            let snap = snapshot(fx);
            snap.stream_epoch != old.stream_epoch
                && snap
                    .tail_first_line()
                    .zip(old.tail_first_line())
                    .is_some_and(|(new, old)| {
                        new.saturating_sub(old) > (pages * CONVERSATION_HISTORY_PAGE_LINES) as u64
                    })
        }),
        "the new live tail must start more than {pages} pages later"
    );
}

#[test]
fn sync_away_view_restores_older_message_after_more_than_one_page_of_new_output() {
    restore_after_new_output(150, 1);
}

#[test]
fn sync_away_view_pages_past_the_history_limit_after_a_home_restart() {
    restore_after_new_output(1350, MAX_LOADED_HISTORY_PAGES);
}

/// The agent keeps printing while the view pages toward a message that is more than three
/// pages above the new live tail. After each older page, the home prints turns until the live
/// tail moves, and no frame runs before that, so the live tail moves between any two pages.
#[test]
fn sync_away_view_restores_a_deep_message_while_the_home_streams() {
    const EXTRA_TURNS: usize = 300;
    let mut fx = setup_away_mirrored_app();
    let before = read_older_message(&mut fx, 3);
    restart_after_new_output(&mut fx, EXTRA_TURNS, 1);
    let depth = snapshot(&fx)
        .tail_first_line()
        .expect("live tail")
        .saturating_sub(before.key.1.line());
    assert!(
        depth > (3 * CONVERSATION_HISTORY_PAGE_LINES) as u64,
        "the message must be more than three pages above the live tail, not {depth} lines"
    );

    let mut turn = TURNS + EXTRA_TURNS + 1;
    let mut generation = snapshot(&fx).history_generation;
    let (mut page_changes, mut tail_moves) = (0_usize, 0_usize);
    let deadline = Instant::now() + Duration::from_secs(45);
    while !(older_history_is_loaded(&snapshot(&fx)) && reading(&fx).is_some()) {
        assert!(
            Instant::now() < deadline,
            "paging stopped before the recorded message: {page_changes} page changes, {tail_moves} tail moves"
        );
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let snap = snapshot(&fx);
        if snap.history_generation != generation {
            generation = snap.history_generation;
            page_changes += 1;
            print_until_the_tail_moves(&mut fx, &mut turn);
            tail_moves += 1;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        tail_moves >= 3,
        "the live tail must move during the restore: {page_changes} page changes, {tail_moves} tail moves"
    );
    assert_eq!(
        reading(&fx).map(|r| r.position),
        Some(before.position),
        "the same part of the same message must be at the top without input"
    );
}

/// Print turns in the home panel until the first line of the live tail moves. No frame runs
/// meanwhile.
fn print_until_the_tail_moves(fx: &mut AwayMirrorFixture, turn: &mut usize) {
    let tail = snapshot(fx).tail_first_line();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        fx.src_term
            .write_input(&build_synthetic_claude_history("harbour", *turn, TURNS_PER_FRAME));
        *turn += TURNS_PER_FRAME;
        if wait_for_reply(fx, *turn - 1, deadline).tail_first_line() != tail {
            return;
        }
    }
}

/// Each turn has seven lines. Its reply starts two lines after the prompt.
fn wait_for_reply(fx: &AwayMirrorFixture, turn: usize, deadline: Instant) -> RemoteConversationSnapshot {
    let reply = ((turn - 1) * 7 + 2) as u64;
    loop {
        let snap = snapshot(fx);
        assert!(
            Instant::now() < deadline,
            "the home must publish the reply to turn {turn}"
        );
        if let horizon_core::sync::RemoteConversationStatus::Document(ref doc) = snap.status
            && doc.blocks.last().is_some_and(|block| block.id.line() >= reply)
        {
            return snap;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn sync_away_view_stops_at_the_history_start_and_keeps_the_deadline() {
    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 1);
    restart_with_short_tail(&mut fx);
    let generation = snapshot(&fx).history_generation;
    for _ in 0..5 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let snap = snapshot(&fx);
        assert!(!snap.has_more_above && !snap.loading_older);
        assert_eq!(snap.history_generation, generation);
        assert!(view(&fx).paging_state().last_prefetch_attempt.is_none());
    }

    // Simulate the time limit without a 90-second wait.
    let restore = view_mut(&mut fx)
        .paging_state_mut()
        .remote_restore
        .as_mut()
        .expect("waiting for the replay");
    restore.started -= Duration::from_secs(90);
    interrupt_frames(&mut fx);
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    assert!(view(&fx).paging_state().remote_restore.is_none());
}

fn interrupt_frames(fx: &mut AwayMirrorFixture) {
    for _ in 0..3 {
        fx.clock += 1.0 / 60.0;
        let mut input = raw_input(VIEWPORT, None);
        input.time = Some(fx.clock);
        let _ = fx.ctx.run_ui(input, |_| {});
    }
}

#[test]
fn sync_away_view_uses_a_prefetched_predecessor_after_two_restarts() {
    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 1);
    let first_page = snapshot(&fx).history_document.expect("first page");
    let block = first_page.blocks[0].id;
    read_older_message(&mut fx, 1);
    let before = read_middle_of_message(&mut fx, block);
    assert_ne!(before.position.before, 0);
    assert_eq!(before.position.offset, 500);

    // In the first replay the target starts a page. Its predecessor arrives one page later
    // without changing the live tail revision. A match with missing context must now wait
    // for that extra page, even when the first visible message already has the right text.
    assert!(before.position.resolve_loaded(&first_page, true).is_none());
    let epoch = snapshot(&fx).stream_epoch;
    restart_home_on_the_same_address(&mut fx, TURNS);
    assert!(step_until(&mut fx, Duration::from_secs(10), |fx| {
        let snap = snapshot(fx);
        snap.stream_epoch != 0
            && snap.stream_epoch != epoch
            && older_history_is_loaded(&snap)
            && reading(fx).is_some_and(|r| r.key.1 == block)
    }));
    let page = snapshot(&fx);
    let loaded = page.history_document.as_ref().expect("target and its predecessor");
    assert!(loaded.blocks[0].id < block);
    let saved = reading(&fx).expect("reading after prefetch");
    assert_eq!(saved.position, before.position);

    // The second replay puts the original and a later copy on the same page. Only the
    // original has the predecessor that the previous page supplied.
    let turn = usize::try_from(block.line() / 7).expect("turn") + 1;
    let other = turn + 10;
    let mut replay = build_synthetic_claude_history("harbour", 1, other - 1);
    let mut duplicate = String::from_utf8(build_synthetic_claude_history("harbour", turn, 1)).expect("turn");
    // Each turn has seven lines. Its reply begins two lines after its prompt.
    if block.line() % 7 == 2 {
        duplicate = duplicate.replacen("inspect tide-pool", "inspect a second", 1);
    }
    replay.extend(duplicate.into_bytes());
    replay.extend(build_synthetic_claude_history("harbour", other + 1, TURNS - 20 - other));
    restart_with_transcript(&mut fx, replay);
    assert!(step_until(&mut fx, Duration::from_secs(10), |fx| {
        let snap = snapshot(fx);
        snap.stream_epoch != page.stream_epoch && older_history_is_loaded(&snap) && reading(fx).is_some()
    }));
    let restored = reading(&fx).expect("restored");
    assert_eq!(restored.key.1, block);
    assert_eq!(restored.position, saved.position);
}

/// The document shown during an interruption can leave the right message at the top
/// with the wrong part visible. No user scroll changed the saved reading position.
#[test]
fn sync_away_view_restores_the_fraction_when_the_message_is_already_at_the_top() {
    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 1);
    let block = snapshot(&fx).history_document.as_ref().expect("older page").blocks[0].id;
    read_older_message(&mut fx, 1);
    let before = read_middle_of_message(&mut fx, block);
    assert_ne!(before.position.before, 0);

    interrupt_frames(&mut fx);
    view_mut(&mut fx).restore_reading_position(block, 0.0);
    for _ in 0..2 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }

    let saved = reading(&fx).expect("a completed restore");
    assert_eq!(saved.key.1, block);
    assert_eq!(saved.position, before.position);
    assert!(view(&fx).paging_state().remote_restore.is_none());
}

/// A taller panel can fit the whole transcript. In that case the saved fraction is
/// unreachable and must not keep the restore active or cause an idle repaint loop.
#[test]
fn sync_away_view_finishes_the_restore_when_the_whole_transcript_fits() {
    let mut fx = super::setup_away_with_replay(build_synthetic_claude_history("harbour", 1, 2));
    let horizon_core::sync::RemoteConversationStatus::Document(doc) = snapshot(&fx).status else {
        panic!("live document");
    };
    fx.app.board.panel_mut(fx.mirror_id).expect("mirror").layout.size[1] = 270.0;
    read_middle_of_message(&mut fx, doc.blocks[0].id);

    interrupt_frames(&mut fx);
    fx.app.board.panel_mut(fx.mirror_id).expect("mirror").layout.size[1] = 760.0;
    for _ in 0..2 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }

    let layout = view(&fx).last_layout();
    assert!(layout.actual_content_height <= layout.scroll_rect.height());
    assert!(view(&fx).paging_state().remote_restore.is_none());
    assert!(view(&fx).is_following_tail() && reading(&fx).is_none());
    super::assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "fitting transcript");
}

/// Reconnect can show the cached document just long enough to finish the
/// interruption restore. The next frame can already have a different epoch.
#[test]
fn sync_away_view_records_a_completed_restore_before_the_next_epoch() {
    let mut fx = setup_away_mirrored_app();
    let block = read_older_message(&mut fx, 1).key.1;
    let before = read_middle_of_message(&mut fx, block);
    interrupt_frames(&mut fx);
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    assert!(view(&fx).paging_state().remote_restore.is_none());
    assert_eq!(
        reading(&fx).map(|r| r.position),
        Some(before.position),
        "the completion frame must leave a position for the next epoch"
    );
}

/// Frames that do not show the mirrored document, for example while the connection is lost
/// and the panel shows its terminal mirror, move the view. The person did not scroll, so the
/// view must show the same message when the mirrored document is back.
#[test]
fn sync_away_view_shows_the_same_message_after_frames_without_the_mirrored_document() {
    let mut fx = setup_away_mirrored_app();
    let line_before = read_older_message(&mut fx, 1).key.1.line();

    interrupt_frames(&mut fx);
    let _ = view_mut(&mut fx).scroll_to_loaded_top();
    assert!(step_until(&mut fx, Duration::from_secs(5), |fx| reading(fx).is_some()));

    assert_eq!(
        reading(&fx).map(|r| r.key.1.line()),
        Some(line_before),
        "the view must show the same line again after the interruption"
    );
}

fn finish_paint(
    fx: &mut AwayMirrorFixture,
    painted: &horizon_conversation::ConversationDocument,
    user_scrolled_this_frame: bool,
) {
    use super::super::conversation_paging::drive_conversation_paging_post_show;
    use crate::conversation_view::ConversationViewOutput;

    let top = reading(fx).expect("a position on the painted document");
    fx.clock += 1.0 / 60.0;
    let mut input = raw_input(VIEWPORT, None);
    input.time = Some(fx.clock);
    let _ = fx.ctx.run_ui(input, |ui| {
        let app = &mut fx.app;
        drive_conversation_paging_post_show(
            ui,
            app.board.panel_mut(fx.mirror_id).expect("mirror"),
            &app.conversation_worker,
            app.panel_render_caches
                .conversation_views
                .get_mut(&fx.mirror_id)
                .expect("view"),
            painted,
            &ConversationViewOutput {
                user_scrolled_this_frame,
                first_visible_block: Some(top.key.1),
                first_visible_fraction: top.position.fraction(),
                ..Default::default()
            },
            Some((app.sync.subscriber().expect("sub"), "home-paging", "p-mirror-1")),
            false,
        );
    });
}

/// The subscriber can replace a live document between selection and post-show paging.
/// Force this order without relying on the speed of a frame or of the home.
#[test]
fn sync_away_page_up_after_an_update_during_paint_loads_older_history() {
    use horizon_core::sync::RemoteConversationStatus;

    let mut fx = setup_away_mirrored_app();
    let page_up = Event::Key {
        key: egui::Key::PageUp,
        physical_key: Some(egui::Key::PageUp),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, vec![page_up.clone()]);
    let top = reading(&fx).expect("PageUp left the live bottom");
    let old = snapshot(&fx);
    let RemoteConversationStatus::Document(painted) = old.status else {
        panic!("expected live document");
    };

    fx.src_term.write_input(&super::make_stream_chunk(1));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let next = snapshot(&fx);
        assert_eq!(next.stream_epoch, old.stream_epoch);
        if matches!(next.status, RemoteConversationStatus::Document(doc) if doc.revision > painted.revision) {
            break;
        }
        assert!(Instant::now() < deadline, "the home must publish the update");
        std::thread::sleep(Duration::from_millis(10));
    }

    finish_paint(&mut fx, &painted, false);

    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, vec![page_up]);
    let after = reading(&fx).expect("a newer revision must not arm a restore");
    assert!(after.key.1 < top.key.1, "PageUp must keep moving up");
    drive_input_to_top(
        &fx.ctx,
        &mut fx.app,
        fx.mirror_id,
        &mut fx.clock,
        ScrollInputKind::PageUp,
        |_, _| {},
    );
    assert!(
        step_until(&mut fx, Duration::from_secs(10), |fx| older_history_is_loaded(
            &snapshot(fx)
        )),
        "PageUp must load older history after a live update"
    );
}

#[test]
fn sync_away_view_keeps_the_older_of_two_equal_exchanges_through_two_restarts() {
    const ORIGINAL: usize = 234;
    const COPY: usize = 407;
    const COUNT: usize = 570;
    let transcript = |turns| {
        let mut bytes = build_synthetic_claude_history("harbour", 1, COPY - 1);
        bytes.extend(build_synthetic_claude_history("harbour", ORIGINAL, 1));
        bytes.extend(build_synthetic_claude_history("harbour", COPY + 1, turns - COPY));
        bytes
    };

    let mut fx = super::setup_away_with_replay(transcript(COUNT));
    read_older_message(&mut fx, 4);
    let block = BlockId::new(((ORIGINAL - 1) * 7 + 2) as u64);
    let before = read_middle_of_message(&mut fx, block);
    fx.src_term
        .write_input(&build_synthetic_claude_history("harbour", COUNT + 1, 1));
    wait_for_reply(&fx, COUNT + 1, Instant::now() + Duration::from_secs(8));
    for _ in 0..5 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    assert_eq!(reading(&fx).map(|p| (p.key.1, p.position.offset)), Some((block, 500)));
    for extra in [1, 2] {
        let previous = snapshot(&fx).stream_epoch;
        restart_with_transcript(&mut fx, transcript(COUNT + extra));
        assert!(step_until(&mut fx, Duration::from_secs(10), |fx| {
            let snap = snapshot(fx);
            snap.stream_epoch != 0
                && snap.stream_epoch != previous
                && older_history_is_loaded(&snap)
                && reading(fx).is_some()
        }));
        let restored = reading(&fx).expect("position after reconnect");
        assert_eq!(restored.key.1, block, "restart {extra} must restore the original reply");
        assert_eq!(restored.position, before.position);
    }
}
