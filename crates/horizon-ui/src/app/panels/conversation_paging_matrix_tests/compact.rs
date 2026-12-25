//! A short older page can fit alongside the live tail even when the PTY spans many rows.

mod short_jump;
mod tall;

use std::time::{Duration, Instant};

use egui::{Event, Key, Modifiers};
use horizon_conversation::reader::ReaderLimits;
use horizon_core::sync::{RemoteConversationSnapshot, RemoteConversationStatus};
use horizon_netsim::{LinkProxy, ProfileName};

use super::restart::{away_with_replay_on_a_link, snapshot, step_until, view, view_mut, wheel};
use super::{
    AwayMirrorFixture, ScrollInputKind, assert_steady_zero_repaints, collect_output_texts, drive_input_to_top,
    make_stream_chunk, setup_away_mirrored_app, setup_away_with_replay, step_panels_only,
};

fn short_replay(blank_rows: usize) -> Vec<u8> {
    // At 120 columns the row budget leaves just the last answer in the live tail.
    let mut replay = String::from("\r\n❯ Check the warehouse inventory.\r\n\r\n● Bash(show-stock)\r\n  ⎿  first\r\n");
    replay.push_str(&"\r\n".repeat(blank_rows));
    replay.push_str("\r\n● Sorted.\r\n");
    replay.into_bytes()
}

fn load_short_page() -> AwayMirrorFixture {
    load_prefix(setup_away_with_replay(short_replay(908)))
}

fn load_prefix(mut fx: AwayMirrorFixture) -> AwayMirrorFixture {
    let tail = snapshot(&fx);
    assert!(tail.has_more_above && tail.history_document.is_none());
    drive_input_to_top(
        &fx.ctx,
        &mut fx.app,
        fx.mirror_id,
        &mut fx.clock,
        ScrollInputKind::MouseWheel,
        |_, _| {},
    );

    assert_loaded_prefix(&mut fx, &tail);
    fx
}

fn assert_loaded_prefix(fx: &mut AwayMirrorFixture, tail: &RemoteConversationSnapshot) {
    assert!(
        step_until(fx, Duration::from_secs(10), |fx| {
            snapshot(fx).history_generation != tail.history_generation
        }),
        "the older page must arrive"
    );
    let loaded = snapshot(fx);
    assert!(!loaded.loading_older && !loaded.has_more_above && loaded.history_hole_line().is_none());
    assert_eq!(loaded.status, tail.status, "a loaded page leaves the live tail intact");
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "short mirror");
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let text = collect_output_texts(&output);
    for expected in ["warehouse inventory", "tool call", "Sorted."] {
        assert!(text.iter().any(|row| row.contains(expected)), "missing {expected}");
    }
    assert!(text.iter().all(|row| !row.contains("Loading earlier")));
    let stable = snapshot(fx);
    assert!(stable.history_document.is_some());
    assert_eq!(stable.history_generation, loaded.history_generation);
    assert!(view(fx).is_following_tail() && view(fx).last_jump_to_live_rect().is_none());
}

fn group_scroll_rect(fx: &AwayMirrorFixture) -> egui::Rect {
    let canvas = fx.app.canvas_rect(&fx.ctx);
    let local = view(fx).last_scroll_rect();
    egui::Rect::from_min_max(
        fx.app.canvas_to_screen(canvas, local.min),
        fx.app.canvas_to_screen(canvas, local.max),
    )
}

fn group_position(fx: &mut AwayMirrorFixture, label: &str) -> egui::Pos2 {
    let output = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let text = super::text_shapes(&output)
        .into_iter()
        .find(|row| row.galley.text().contains(label))
        .unwrap_or_else(|| panic!("missing {label}"));
    let rect = text.visual_bounding_rect();
    assert!(
        group_scroll_rect(fx).expand(0.5).contains_rect(rect),
        "{label} is fully visible"
    );
    rect.center()
}

fn click_group(fx: &mut AwayMirrorFixture, pos: egui::Pos2) {
    for pressed in [true, false] {
        let button = Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = step_panels_only(
            &fx.ctx,
            &mut fx.app,
            &mut fx.clock,
            vec![Event::PointerMoved(pos), button],
        );
    }
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, vec![Event::PointerGone]);
}

fn blur_focused_widget(fx: &mut AwayMirrorFixture) {
    fx.ctx.memory_mut(|mem| {
        if let Some(id) = mem.focused() {
            mem.surrender_focus(id);
        }
    });
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
}

fn load_aisles(replies: usize) -> AwayMirrorFixture {
    use std::fmt::Write as _;

    // Keep the entire group on one older page. Only the final answer is in the live tail.
    let mut replay = String::from("\r\n❯ Check the warehouse inventory.\r\n\r\n");
    for n in 0..replies {
        write!(replay, "● Ordinary reply {n}.\r\n\r\n").expect("write fixture");
    }
    for i in 1..=24 {
        write!(replay, "● Bash(check-aisle-{i:02})\r\n  ⎿  Aisle {i:02} is clear.\r\n").expect("write fixture");
    }
    replay.push_str(&"\r\n".repeat(908));
    replay.push_str("\r\n● Sorted.\r\n");
    let mut fx = setup_away_with_replay(replay.into_bytes());
    if replies > 0 {
        // Keep the composer at its 1-line resting height so clicking the group does not
        // also change composer height and expand the scroll viewport mid-click.
        blur_focused_widget(&mut fx);
    }
    load_prefix(fx)
}

#[test]
fn sync_away_opening_a_group_near_the_lower_edge_keeps_the_first_command_in_view() {
    for (height, needs_room) in [(656.5, false), (612.5, true)] {
        let mut fx = load_aisles(4);
        fx.app.board.panel_mut(fx.mirror_id).expect("panel").layout.size[1] = height;
        assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "before opening");
        let summary = group_position(&mut fx, "24 tool calls");
        assert!(summary.y > group_scroll_rect(&fx).center().y);
        assert!(view(&fx).is_following_tail() && view(&fx).last_jump_to_live_rect().is_none());
        click_group(&mut fx, summary);
        let open = group_position(&mut fx, "24 tool calls");
        if needs_room {
            assert!(open.y < summary.y);
        } else {
            assert!((open.y - summary.y).abs() <= 0.5);
        }
        assert!(view(&fx).last_jump_to_live_rect().is_some());
        group_position(&mut fx, "check-aisle-01");
        group_position(&mut fx, "Aisle 01 is clear.");
        ctrl_end(&mut fx);
        assert_keeps_the_page_until_the_tail_fills_the_view(&mut fx);
    }
}

#[test]
fn sync_away_a_group_that_still_fits_keeps_following() {
    let mut fx = load_short_page();
    let summary = group_position(&mut fx, "1 tool call");
    click_group(&mut fx, summary);
    group_position(&mut fx, "show-stock");
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "short open group");
    assert!(view(&fx).is_following_tail() && view(&fx).last_jump_to_live_rect().is_none());
}

#[test]
fn sync_away_opening_a_group_on_a_fitting_page_keeps_its_first_command() {
    let mut fx = load_aisles(0);
    let before = snapshot(&fx);
    let summary = group_position(&mut fx, "24 tool calls");
    click_group(&mut fx, summary);

    let opened = snapshot(&fx);
    assert_eq!(opened.history_generation, before.history_generation);
    assert!(opened.history_document.is_some() && !opened.loading_older);
    assert!(!view(&fx).is_following_tail());
    group_position(&mut fx, "check-aisle-01");
    group_position(&mut fx, "Aisle 01 is clear.");
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "open group");
    let open = group_position(&mut fx, "24 tool calls");
    assert!((open.y - summary.y).abs() <= 0.5);
    assert!(view(&fx).last_jump_to_live_rect().is_some());

    click_group(&mut fx, open);
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "closed group");
    assert_eq!(snapshot(&fx).history_generation, before.history_generation);
    assert!(view(&fx).is_following_tail());
    ctrl_end(&mut fx);
    assert_keeps_the_page_until_the_tail_fills_the_view(&mut fx);
}

fn assert_returns_to_tail(fx: &mut AwayMirrorFixture) {
    assert!(
        step_until(fx, Duration::from_secs(10), |fx| {
            let snap = snapshot(fx);
            !snap.loading_older && snap.history_document.is_none()
        }),
        "release the older page at the live bottom"
    );
    let released = snapshot(fx);
    assert!(released.has_more_above);
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "live mirror");
    let stable = snapshot(fx);
    assert_eq!(stable.history_generation, released.history_generation);
    assert!(!stable.loading_older && stable.history_document.is_none());
}

/// The live tail alone leaves an empty area, so the loaded page stays above it (`CONV-311`).
/// Live output that fills the view then releases the page.
fn assert_keeps_the_page_until_the_tail_fills_the_view(fx: &mut AwayMirrorFixture) {
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "page above the live tail");
    let kept = snapshot(fx);
    assert!(kept.history_document.is_some() && !kept.loading_older);
    assert!(view(fx).is_following_tail() && view(fx).last_jump_to_live_rect().is_none());
    group_position(fx, "Sorted.");
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "idle at the live tail");
    let idle = snapshot(fx);
    assert!(!idle.loading_older, "the live end asks for no page");
    assert_eq!(idle.history_generation, kept.history_generation);
    let output: Vec<_> = (0..32).flat_map(make_stream_chunk).collect();
    fx.src_term.write_input(&output);
    assert_returns_to_tail(fx);
    assert!(view(fx).is_following_tail());
}

#[test]
fn sync_away_keeps_a_fitting_page_until_live_output_needs_scrolling() {
    let mut fx = load_short_page();
    let output: Vec<_> = (0..32).flat_map(make_stream_chunk).collect();
    fx.src_term.write_input(&output);
    assert_returns_to_tail(&mut fx);
    assert!(view(&fx).is_following_tail() && view(&fx).scroll_offset_y() > 1.0);
}

#[test]
fn sync_away_explicit_end_keeps_a_fitting_page() {
    let mut fx = load_short_page();
    ctrl_end(&mut fx);
    assert_keeps_the_page_until_the_tail_fills_the_view(&mut fx);
}

fn ctrl_end(fx: &mut AwayMirrorFixture) {
    let end = Event::Key {
        key: Key::End,
        physical_key: Some(Key::End),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL,
    };
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, vec![end]);
}

fn finish_previous_frame(fx: &mut AwayMirrorFixture, painted: &horizon_conversation::ConversationDocument) {
    use super::super::conversation_paging::drive_conversation_paging_post_show;
    use crate::conversation_view::ConversationViewOutput;

    fx.clock += 1.0 / 60.0;
    let mut input = super::raw_input(super::VIEWPORT, None);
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
                is_at_bottom: true,
                ..Default::default()
            },
            Some((app.sync.subscriber().expect("subscriber"), "home-paging", "p-mirror-1")),
            false,
        );
    });
}

// Leave enough overlap with the 833-row snapshot to preserve line numbers in each update.
const BATCH_ROWS: usize = 460;

fn append_spaced_reply(fx: &AwayMirrorFixture, index: usize) -> RemoteConversationSnapshot {
    let before = snapshot(fx);
    let RemoteConversationStatus::Document(tail) = &before.status else {
        panic!("expected the live document");
    };
    let last = tail.blocks.last().expect("last reply").id.line();
    let update = format!("{}\r\n● More stock {index}.\r\n", "\r\n".repeat(BATCH_ROWS));
    fx.src_term.write_input(update.as_bytes());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let next = snapshot(fx);
        assert_eq!(next.stream_epoch, before.stream_epoch);
        if let RemoteConversationStatus::Document(doc) = &next.status
            && doc
                .blocks
                .last()
                .is_some_and(|block| block.id.line() >= last + BATCH_ROWS as u64)
        {
            return next;
        }
        assert!(Instant::now() < deadline, "the newer tail must arrive");
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn sync_away_a_racing_update_keeps_the_fitting_page_until_a_gap() {
    let mut fx = load_short_page();
    let painted = snapshot(&fx).history_document.expect("painted document");
    // A live update can arrive between painting the page and the decision to release it.
    let updated = append_spaced_reply(&fx, 1);
    assert!(updated.history_hole_line().is_none());
    finish_previous_frame(&mut fx, &painted);
    assert!(snapshot(&fx).history_document.is_some());
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    assert!(snapshot(&fx).history_document.is_some());

    // Move the live tail past the loaded page without filling the panel with visible replies.
    for index in 2..=ReaderLimits::MAX_PARSED_LINES.div_ceil(BATCH_ROWS) + 1 {
        if append_spaced_reply(&fx, index).history_hole_line().is_some() {
            assert_returns_to_tail(&mut fx);
            return;
        }
    }
    panic!("the newer tail must leave a gap");
}

#[test]
fn sync_away_an_instant_live_jump_keeps_a_fitting_page() {
    let mut fx = load_short_page();
    view_mut(&mut fx).jump_to_latest();
    assert_keeps_the_page_until_the_tail_fills_the_view(&mut fx);
}

#[test]
fn sync_away_a_scroll_back_to_live_releases_the_older_page() {
    let mut fx = setup_away_mirrored_app();
    drive_input_to_top(
        &fx.ctx,
        &mut fx.app,
        fx.mirror_id,
        &mut fx.clock,
        ScrollInputKind::MouseWheel,
        |_, _| {},
    );
    assert!(step_until(&mut fx, Duration::from_secs(10), |fx| {
        let snap = snapshot(fx);
        !snap.loading_older && snap.history_document.is_some()
    }));
    assert!(!view(&fx).is_following_tail());
    wheel(&mut fx, -1_000_000.0, 3);
    assert_returns_to_tail(&mut fx);
    assert!(view(&fx).is_following_tail());
}

fn panel_with_fitting_reserve() -> (AwayMirrorFixture, LinkProxy) {
    // At 120 columns, 850 rows overflow the live tail but leave a short loading reserve.
    let (mut fx, link) = away_with_replay_on_a_link(short_replay(850));
    let tail = snapshot(&fx);
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "tall mirror");
    let layout = view(&fx).last_layout();
    assert!(layout.loading_row_rect.is_some());
    assert!(
        layout.actual_content_height <= layout.scroll_rect.height() + 1.0,
        "{layout:?}"
    );
    assert!(view(&fx).is_following_tail() && view(&fx).scroll_offset_y() <= 1.0);
    wheel(&mut fx, -4.0, 1);
    assert_steady_zero_repaints(&fx.ctx, &mut fx.app, &mut fx.clock, "downward wheel");
    let idle = snapshot(&fx);
    assert!(idle.has_more_above && !idle.loading_older && idle.history_document.is_none());
    assert_eq!(idle.history_generation, tail.history_generation);
    (fx, link)
}

#[test]
fn sync_away_one_upward_gesture_loads_a_page_when_the_reserve_also_fits() {
    let (mut fx, _link) = panel_with_fitting_reserve();
    let tail = snapshot(&fx);
    wheel(&mut fx, 4.0, 1);
    let next = snapshot(&fx);
    assert!(next.loading_older || next.history_document.is_some());
    assert_loaded_prefix(&mut fx, &tail);
}

#[test]
fn sync_away_a_live_jump_after_the_request_keeps_a_fitting_panel_at_live() {
    for instant in [false, true] {
        let (mut fx, link) = panel_with_fitting_reserve();
        let tail = snapshot(&fx);
        // With no page loaded, the jump ends the request. A slow link keeps it open until then.
        link.set_profile(ProfileName::GeoSatellite.profile());
        wheel(&mut fx, 4.0, 1);
        let next = snapshot(&fx);
        assert!(next.loading_older && next.history_document.is_none());
        if instant {
            view_mut(&mut fx).jump_to_latest();
        } else {
            ctrl_end(&mut fx);
        }
        assert_returns_to_tail(&mut fx);
        assert!(snapshot(&fx).history_generation > tail.history_generation);
    }
}
