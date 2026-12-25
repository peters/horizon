//! The subscriber can replace a document twice between two frames.

use horizon_core::sync::{RemoteConversationStatus, SyncConversationFallbackReason};

use super::{
    AwayMirrorFixture, Duration, Instant, RemoteConversationSnapshot, assert_restored, read_middle_of_message,
    read_older_message, reading, setup_away_mirrored_app, snapshot, step_panels_only, view, wheel,
};

fn wait_without_frames(
    fx: &AwayMirrorFixture,
    ready: impl Fn(&RemoteConversationSnapshot) -> bool,
) -> RemoteConversationSnapshot {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let snap = snapshot(fx);
        if ready(&snap) {
            return snap;
        }
        assert!(Instant::now() < deadline, "the subscriber must receive the new state");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn temporary_prompt(fx: &mut AwayMirrorFixture, frames: usize) {
    // The test terminal only echoes these rows. Erase them without sending an answer.
    let display = concat!(
        "\r\n─────────────\r\n",
        " Bash command\r\n\r\n",
        "  printf demo\r\n",
        "  Show a sample\r\n\r\n",
        " Do you want to proceed?\r\n",
        "❯ 1. Yes\r\n",
        "  2. Yes, and don't ask again for printf commands in sample projects\r\n",
        "  3. No\r\n\r\n",
        "Esc to cancel · Tab to amend\r\n",
    );
    let initial = snapshot(fx);
    assert_ne!(initial.stream_epoch, 0);
    assert!(initial.history_document.is_some());
    fx.src_term.write_input(display.as_bytes());
    let fallback = wait_without_frames(fx, |snap| {
        matches!(
            snap.status,
            RemoteConversationStatus::Fallback(SyncConversationFallbackReason::Unavailable)
        )
    });
    assert!(fallback.approval_open);
    assert_eq!(fallback.stream_epoch, 0);
    assert!(fallback.history_document.is_none());
    for _ in 0..frames {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    let clear = format!("\x1b[{}A\r\x1b[J", display.matches('\n').count());
    fx.src_term.write_input(clear.as_bytes());
    let after = wait_without_frames(fx, |snap| matches!(snap.status, RemoteConversationStatus::Document(_)));
    assert_eq!(after.stream_epoch, initial.stream_epoch);
    assert_ne!(after.full_generation, initial.full_generation);
    assert!(!after.approval_open);
    assert!(after.history_document.is_none());
    assert!(after.has_more_above);
}

fn restore_after_prompt(frames: usize) {
    let mut fx = setup_away_mirrored_app();
    let block = read_older_message(&mut fx, 2).key.1;
    let before = read_middle_of_message(&mut fx, block);
    temporary_prompt(&mut fx, frames);
    assert_restored(&mut fx, before);
    for _ in 0..3 {
        let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    }
    assert_eq!(
        reading(&fx).map(|p| (p.key.1, p.position)),
        Some((block, before.position))
    );
    assert!(view(&fx).paging_state().remote_restore.is_none());
}

#[test]
fn sync_away_view_restores_a_page_after_a_prompt_between_frames() {
    restore_after_prompt(0);
}

#[test]
fn sync_away_view_restores_a_page_after_one_or_more_frames_with_a_prompt() {
    restore_after_prompt(1);
    restore_after_prompt(10);
}

#[test]
fn sync_away_view_follows_a_scroll_when_a_prompt_closes_between_frames() {
    let mut fx = setup_away_mirrored_app();
    let before = read_older_message(&mut fx, 2);
    temporary_prompt(&mut fx, 0);
    wheel(&mut fx, -600.0, 1);
    assert!(view(&fx).paging_state().remote_restore.is_none());
    assert_ne!(reading(&fx).map(|p| p.position), Some(before.position));
}

#[test]
fn sync_away_view_honors_a_scroll_if_the_prompt_opens_and_closes_during_paint() {
    let mut fx = setup_away_mirrored_app();
    read_older_message(&mut fx, 2);
    let painted = snapshot(&fx).history_document.expect("two loaded pages");
    temporary_prompt(&mut fx, 0);

    // Input belongs to the old document. The next frame must not restore its previous position.
    super::finish_paint(&mut fx, &painted, true);
    assert!(reading(&fx).is_none());
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    assert!(view(&fx).paging_state().remote_restore.is_none());
}

#[test]
fn sync_first_document_notice_tracks_the_home_without_moving_the_reader_or_draft() {
    use super::super::{SyncPanelRef, TURNS, collect_output_texts};

    fn labels(fx: &mut AwayMirrorFixture, seconds: f64) -> Vec<String> {
        fx.clock += seconds;
        collect_output_texts(&step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new()))
    }

    let mut fx = setup_away_mirrored_app();
    let before = read_older_message(&mut fx, 2);
    fx.app
        .panel_render_caches
        .conversation_composers
        .get_mut(&fx.mirror_id)
        .expect("composer")
        .draft
        .set_text("Return ferry")
        .expect("draft");
    let loading = "Loading conversation…".to_owned();
    assert!(!labels(&mut fx, 1.0).contains(&loading));

    // Hold back a new subscription so the board can paint its first frames before delivery.
    let sub = fx.app.sync.subscriber().expect("subscriber");
    let summary = sub.board_summary().expect("board");
    sub.set_conversation_subscriptions(Vec::new());
    fx.app.sync.set_cached_summary_for_test(summary.clone());
    assert!(!labels(&mut fx, 0.0).contains(&loading));
    assert!(labels(&mut fx, 0.4).contains(&loading));

    let mut offline = summary.clone();
    for node in &mut offline.nodes {
        node.online = false;
    }
    fx.app.sync.set_cached_summary_for_test(offline);
    let disconnected = labels(&mut fx, 1.0);
    assert!(!disconnected.contains(&loading));
    assert!(disconnected.iter().any(|label| label.starts_with("Home offline")));

    super::restart_home_on_the_same_address(&mut fx, TURNS);
    fx.app.sync.set_cached_summary_for_test(summary);
    let sub = fx.app.sync.subscriber().expect("subscriber");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sub.hub_supports_conversation() || !sub.is_online() {
        assert!(Instant::now() < deadline, "home must reconnect");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!labels(&mut fx, 15.0).contains(&loading));
    assert!(labels(&mut fx, 0.4).contains(&loading));
    let sub = fx.app.sync.subscriber().expect("subscriber");
    sub.set_conversation_subscriptions(vec![SyncPanelRef {
        node_id: "home-paging".into(),
        panel_id: "p-mirror-1".into(),
    }]);
    while sub.remote_conversation("home-paging", "p-mirror-1").is_none() {
        assert!(Instant::now() < deadline, "subscriber must restart");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_restored(&mut fx, before);
    assert!(!labels(&mut fx, 0.0).contains(&loading));
    assert_eq!(
        fx.app.panel_render_caches.conversation_composers[&fx.mirror_id]
            .draft
            .text,
        "Return ferry"
    );
}
