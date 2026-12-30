mod approval;
mod divider;
mod history;
mod join;
mod parts;
mod property;
mod run_pieces;
mod start_page;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, StatusLine};
use horizon_sync_protocol::{
    ConversationFallbackReason, ConversationResync, ConversationSubscribe, ConversationUnsubscribe, EnvelopePayload,
    MAX_CONVERSATION_MESSAGE_BYTES, MAX_CONVERSATION_UPDATES_PER_SEC, PanelKind as SyncPanelKind,
};

use super::publisher::{
    CONVERSATION_MIN_UPDATE_INTERVAL, ConversationPublisher, MAX_CONVERSATION_REVISION_HISTORY,
    MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL, MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER, SyntheticPanelState,
};
use super::receiver::RemoteConversationState;
use crate::sync::SyncPanelRegistration;
use crate::{Terminal, TerminalSpawnOptions};

const NODE_ID: &str = "node-home";

fn text_block(id: u64, text: &str) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    }
}

fn doc_with(rev: u64, blocks: Vec<Block>, status: Option<&str>) -> Arc<ConversationDocument> {
    Arc::new(ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: status.map(|t| StatusLine { text: t.to_owned() }),
        revision: rev,
        ..ConversationDocument::default()
    })
}

fn payload_panel_and_sub(p: &EnvelopePayload) -> Option<(&str, u64)> {
    match p {
        EnvelopePayload::ConversationFull(m) => Some((&m.panel_id, m.subscriber_id)),
        EnvelopePayload::ConversationDelta(m) => Some((&m.panel_id, m.subscriber_id)),
        EnvelopePayload::ConversationFallback(m) => Some((&m.panel_id, m.subscriber_id)),
        _ => None,
    }
}

#[test]
fn home_answers_hub_resync_signal_with_full_and_coalesced_updates_never_drop() {
    let mut pub_state = ConversationPublisher::default();
    let mut live = HashMap::new();
    let t0 = Instant::now();

    let doc1 = doc_with(1, vec![text_block(1, "turn 1")], Some("Working"));
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc1)));
    assert!(pub_state.subscribe_synthetic(NODE_ID, "p1", 7, 0, 0, true).is_empty());

    let (out1, _) = pub_state.step_synthetic(NODE_ID, &live, t0);
    let epoch = match out1.as_slice() {
        [EnvelopePayload::ConversationFull(f)] if f.revision == 1 && f.subscriber_id == 7 => f.stream_epoch,
        other => panic!("expected initial full, got {other:?}"),
    };
    assert_ne!(epoch, 0);

    // Rapid updates inside the 100 ms rate-limit window coalesce: nothing emitted early, next_wake set.
    let doc2 = doc_with(2, vec![text_block(1, "turn 1"), text_block(2, "turn 2")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc2)));
    let (out_early, wake) = pub_state.step_synthetic(NODE_ID, &live, t0 + Duration::from_millis(20));
    assert!(out_early.is_empty());
    assert!(wake.is_some());

    let doc3 = doc_with(3, vec![text_block(1, "turn 1"), text_block(2, "turn 3")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc3)));

    // After rate-limit window elapses, newest state wins via delta from last_sent_revision (1 -> 3).
    let t1 = t0 + CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_coalesced, _) = pub_state.step_synthetic(NODE_ID, &live, t1);
    assert!(matches!(
        out_coalesced.as_slice(),
        [EnvelopePayload::ConversationDelta(d)]
            if d.stream_epoch == epoch && d.base_revision == 1 && d.revision == 3
    ));

    // Hub overflow resync signal (last_revision = 0) is ALSO rate-limited within the interval,
    // then answers with ConversationFull once the interval elapses.
    pub_state.handle_resync(
        NODE_ID,
        &ConversationResync {
            node_id: NODE_ID.into(),
            panel_id: "p1".into(),
            last_revision: 0,
            subscriber_id: 7,
            stream_epoch: 0,
        },
    );
    let (out_resync_early, wake_resync) = pub_state.step_synthetic(NODE_ID, &live, t1 + Duration::from_millis(5));
    assert!(out_resync_early.is_empty(), "resync reply must obey rate limit");
    assert!(wake_resync.is_some());

    let t2 = t1 + CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_resync, _) = pub_state.step_synthetic(NODE_ID, &live, t2);
    assert!(matches!(
        out_resync.as_slice(),
        [EnvelopePayload::ConversationFull(f)] if f.stream_epoch == epoch && f.revision == 3 && f.subscriber_id == 7
    ));

    // Explicit resync naming the current (epoch, revision) also answers with ConversationFull once due.
    pub_state.handle_resync(
        NODE_ID,
        &ConversationResync {
            node_id: NODE_ID.into(),
            panel_id: "p1".into(),
            last_revision: 3,
            subscriber_id: 7,
            stream_epoch: epoch,
        },
    );
    let t3 = t2 + CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_resync_same, _) = pub_state.step_synthetic(NODE_ID, &live, t3);
    assert!(matches!(
        out_resync_same.as_slice(),
        [EnvelopePayload::ConversationFull(f)] if f.stream_epoch == epoch && f.revision == 3 && f.subscriber_id == 7
    ));

    // Advance past 16-revision history while rate-limited: coalesced update falls back to full document.
    let mut t = t3 + Duration::from_secs(1);
    for rev in 4..=25u64 {
        let d = doc_with(rev, vec![text_block(1, &format!("rev {rev}"))], None);
        live.insert("p1".into(), SyntheticPanelState::Doc(d));
        let _ = pub_state.step_synthetic(NODE_ID, &live, t3 + Duration::from_millis(15));
    }
    t += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_after_evict, _) = pub_state.step_synthetic(NODE_ID, &live, t);
    assert!(matches!(
        out_after_evict.as_slice(),
        [EnvelopePayload::ConversationFull(f)] if f.revision == 25
    ));
    assert_eq!(pub_state.panel_history_len("p1"), MAX_CONVERSATION_REVISION_HISTORY);

    // Unencodable document (> MAX_CONVERSATION_MESSAGE_BYTES single block) emits explicit Unavailable fallback.
    let bad_doc = doc_with(
        26,
        vec![text_block(1, &"z".repeat(MAX_CONVERSATION_MESSAGE_BYTES + 64))],
        None,
    );
    live.insert("p1".into(), SyntheticPanelState::Doc(bad_doc));
    let (out_fb, _) = pub_state.step_synthetic(NODE_ID, &live, t + CONVERSATION_MIN_UPDATE_INTERVAL);
    assert!(matches!(
        out_fb.as_slice(),
        [EnvelopePayload::ConversationFallback(fb)]
            if fb.panel_id == "p1" && fb.reason == ConversationFallbackReason::Unavailable as i32
    ));
}

#[test]
fn home_round_robin_fairness_and_fallbacks_ahead_of_data() {
    let mut pub_state = ConversationPublisher::default();
    let mut live = HashMap::new();
    let t0 = Instant::now();

    live.insert(
        "busy".into(),
        SyntheticPanelState::Doc(doc_with(1, vec![text_block(1, "busy 1")], None)),
    );
    live.insert(
        "quiet".into(),
        SyntheticPanelState::Doc(doc_with(1, vec![text_block(1, "quiet 1")], None)),
    );
    live.insert(
        "closing".into(),
        SyntheticPanelState::Doc(doc_with(1, vec![text_block(1, "bye")], None)),
    );

    for pid in ["busy", "quiet", "closing"] {
        assert!(pub_state.subscribe_synthetic(NODE_ID, pid, 1, 0, 0, true).is_empty());
    }
    let _ = pub_state.step_synthetic(NODE_ID, &live, t0);

    // Close `closing` while `busy` and `quiet` update: PanelClosed must come ahead of data frames.
    live.remove("closing");
    live.insert(
        "busy".into(),
        SyntheticPanelState::Doc(doc_with(2, vec![text_block(1, "busy 2")], None)),
    );
    live.insert(
        "quiet".into(),
        SyntheticPanelState::Doc(doc_with(2, vec![text_block(1, "quiet 2")], None)),
    );
    let (out, _) = pub_state.step_synthetic(NODE_ID, &live, t0 + CONVERSATION_MIN_UPDATE_INTERVAL);
    assert!(matches!(
        out.first(),
        Some(EnvelopePayload::ConversationFallback(fb))
            if fb.panel_id == "closing" && fb.reason == ConversationFallbackReason::PanelClosed as i32
    ));
    assert!(
        out.iter()
            .any(|p| matches!(p, EnvelopePayload::ConversationDelta(d) if d.panel_id == "quiet"))
    );
    assert!(
        out.iter()
            .any(|p| matches!(p, EnvelopePayload::ConversationDelta(d) if d.panel_id == "busy"))
    );

    // Subsequent steps rotate panel order so `busy` never monopolizes first position.
    let mut first_data_panels = HashSet::new();
    for step_idx in 3..=6u64 {
        live.insert(
            "busy".into(),
            SyntheticPanelState::Doc(doc_with(step_idx, vec![text_block(1, &format!("b{step_idx}"))], None)),
        );
        live.insert(
            "quiet".into(),
            SyntheticPanelState::Doc(doc_with(step_idx, vec![text_block(1, &format!("q{step_idx}"))], None)),
        );
        let (step_out, _) = pub_state.step_synthetic(
            NODE_ID,
            &live,
            t0 + CONVERSATION_MIN_UPDATE_INTERVAL * u32::try_from(step_idx).unwrap_or(1),
        );
        if let Some((pid, _)) = step_out.first().and_then(payload_panel_and_sub) {
            first_data_panels.insert(pid.to_owned());
        }
    }
    assert_eq!(
        first_data_panels.len(),
        2,
        "round-robin must give both panels first slot"
    );
}

#[test]
fn home_enforces_per_subscriber_and_per_panel_limits_and_releases_on_end() {
    let mut pub_state = ConversationPublisher::default();

    // 1. Per-subscriber limit (MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER = 64).
    for i in 0..MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER {
        let pid = format!("p-{i}");
        assert!(pub_state.subscribe_synthetic(NODE_ID, &pid, 10, 0, 0, true).is_empty());
    }
    assert_eq!(
        pub_state.subscriber_subscription_count(10),
        MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER
    );
    let rejected = pub_state.subscribe_synthetic(NODE_ID, "p-over", 10, 0, 0, true);
    assert!(matches!(
        rejected.as_slice(),
        [EnvelopePayload::ConversationFallback(fb)]
            if fb.panel_id == "p-over" && fb.reason == ConversationFallbackReason::Unavailable as i32
    ));
    assert_eq!(pub_state.panel_count(), MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER);

    // Unsubscribing one panel releases the slot immediately.
    pub_state.handle_unsubscribe(
        NODE_ID,
        &ConversationUnsubscribe {
            node_id: NODE_ID.into(),
            panel_id: "p-0".into(),
            subscriber_id: 10,
        },
    );
    assert_eq!(
        pub_state.subscriber_subscription_count(10),
        MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER - 1
    );
    assert!(
        pub_state
            .subscribe_synthetic(NODE_ID, "p-over", 10, 0, 0, true)
            .is_empty()
    );

    // Session reset releases everything.
    pub_state.reset();
    assert_eq!(pub_state.panel_count(), 0);
    assert_eq!(pub_state.subscriber_subscription_count(10), 0);

    // 2. Per-panel subscriber limit (MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL = 64).
    for sid in 1..=(MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL as u64) {
        assert!(
            pub_state
                .subscribe_synthetic(NODE_ID, "shared", sid, 0, 0, true)
                .is_empty()
        );
    }
    assert_eq!(
        pub_state.panel_subscriber_count("shared"),
        MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL
    );
    let over_panel = pub_state.subscribe_synthetic(NODE_ID, "shared", 999, 0, 0, true);
    assert!(matches!(
        over_panel.as_slice(),
        [EnvelopePayload::ConversationFallback(fb)]
            if fb.subscriber_id == 999 && fb.reason == ConversationFallbackReason::Unavailable as i32
    ));
    assert_eq!(
        pub_state.panel_subscriber_count("shared"),
        MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL
    );

    // Pruning the panel releases all subscribers' counts.
    let closed = pub_state.prune_missing(NODE_ID, &HashSet::new());
    assert_eq!(closed.len(), MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL);
    assert_eq!(pub_state.panel_count(), 0);
    assert_eq!(pub_state.subscriber_subscription_count(1), 0);
}

#[cfg(unix)]
#[test]
fn home_worker_starts_lazily_on_subscribe_and_stops_on_unsubscribe_close_or_reset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; exec cat".into()],
        cwd: Some(dir.path().to_path_buf()),
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 200,
        window_id: 1,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn terminal");
    term.write_input(b"\r\n\xe2\x9d\xaf Check\r\n\r\n\xe2\x8f\xba Ready\r\n");
    std::thread::sleep(Duration::from_millis(50));
    let _ = term.process_events();

    let reg = SyncPanelRegistration::new("pa-1", "ws-1", "pa-1", SyncPanelKind::Claude, Some(term.sync_handle()));
    let panels = vec![&reg];
    let wake: crate::panel::conversation::RepaintHook = Arc::new(|| {});
    let mut pub_state = ConversationPublisher::default();

    // Before subscribe: no worker running.
    assert!(!pub_state.worker_is_running());
    let (out0, _) = pub_state.step(NODE_ID, &panels, &wake, Instant::now());
    assert!(out0.is_empty());
    assert!(!pub_state.worker_is_running());

    // Subscribe to hidden/Terminal-view panel -> worker starts lazily on step.
    assert!(
        pub_state
            .handle_subscribe(
                NODE_ID,
                &ConversationSubscribe {
                    node_id: NODE_ID.into(),
                    panel_id: "pa-1".into(),
                    last_revision: 0,
                    subscriber_id: 1,
                    stream_epoch: 0,
                    tail: None,
                },
                &panels,
            )
            .is_empty()
    );
    let _ = pub_state.step(NODE_ID, &panels, &wake, Instant::now());
    assert!(pub_state.worker_is_running());

    // Unsubscribe last subscriber -> worker stops at once.
    pub_state.handle_unsubscribe(
        NODE_ID,
        &ConversationUnsubscribe {
            node_id: NODE_ID.into(),
            panel_id: "pa-1".into(),
            subscriber_id: 1,
        },
    );
    assert!(!pub_state.has_active_subscriptions());
    assert!(!pub_state.worker_is_running());

    // Re-subscribe, then close panel in step() -> worker stops at once.
    assert!(
        pub_state
            .handle_subscribe(
                NODE_ID,
                &ConversationSubscribe {
                    node_id: NODE_ID.into(),
                    panel_id: "pa-1".into(),
                    last_revision: 0,
                    subscriber_id: 2,
                    stream_epoch: 0,
                    tail: None,
                },
                &panels,
            )
            .is_empty()
    );
    let _ = pub_state.step(NODE_ID, &panels, &wake, Instant::now());
    assert!(pub_state.worker_is_running());
    let (closed_out, _) = pub_state.step(NODE_ID, &[], &wake, Instant::now());
    assert!(matches!(
        closed_out.as_slice(),
        [EnvelopePayload::ConversationFallback(fb)]
            if fb.panel_id == "pa-1" && fb.reason == ConversationFallbackReason::PanelClosed as i32
    ));
    assert!(!pub_state.worker_is_running());

    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

#[test]
fn home_restart_source_reset_panel_id_reuse_and_old_epoch_resume() {
    let mut pub_state = ConversationPublisher::default();
    let mut rx = RemoteConversationState::new();
    let mut live = HashMap::new();
    let mut now = Instant::now();

    // 1. Away reaches revision 40 on epoch E1.
    let doc40 = doc_with(40, vec![text_block(1, "old history rev 40")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc40)));
    assert!(pub_state.subscribe_synthetic(NODE_ID, "p1", 10, 0, 0, true).is_empty());
    let (out1, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    let epoch1 = match out1.as_slice() {
        [EnvelopePayload::ConversationFull(f)] => {
            assert!(rx.apply_full(f.clone()).expect("apply E1 full"));
            f.stream_epoch
        }
        other => panic!("expected full, got {other:?}"),
    };
    assert_eq!(rx.stream_epoch(), epoch1);
    assert_eq!(rx.last_revision(), 40);

    // 2. Home restarts: revisions start again at 1, hub replays old (epoch1, 40).
    // Away MUST get a single full of new epoch E2 and show the right document (zero loop).
    pub_state.reset();
    let new_doc1 = doc_with(1, vec![text_block(1, "after home restart rev 1")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&new_doc1)));
    assert!(
        pub_state
            .subscribe_synthetic(NODE_ID, "p1", 10, epoch1, 40, true)
            .is_empty()
    );
    let (out2, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    assert_eq!(out2.len(), 1, "home restart must emit exactly one full");
    let epoch2 = match &out2[0] {
        EnvelopePayload::ConversationFull(f) => {
            assert_ne!(f.stream_epoch, epoch1);
            assert_eq!(f.revision, 1);
            assert!(rx.apply_full(f.clone()).expect("apply E2 full"));
            f.stream_epoch
        }
        other => panic!("expected new-epoch full, got {other:?}"),
    };
    assert_eq!(rx.document().as_deref(), Some(new_doc1.as_ref()));
    assert_eq!(rx.stream_epoch(), epoch2);
    assert!(!rx.needs_resync());
    // Further steps emit nothing (no loop).
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_idle, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    assert!(out_idle.is_empty(), "no resend loop after new-epoch full");

    // 3. Away resumes with old epoch E1 when home's new epoch E2 ALSO happens to be at revision 40:
    // home MUST send a ConversationFull (NOT empty delta or wrong delta!).
    let new_doc40 = doc_with(40, vec![text_block(1, "unrelated new history rev 40")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&new_doc40)));
    assert!(
        pub_state
            .subscribe_synthetic(NODE_ID, "p1", 11, epoch1, 40, true)
            .is_empty()
    );
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_same_num, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    assert!(
        out_same_num.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationFull(f)
                if f.subscriber_id == 11 && f.stream_epoch == epoch2 && f.revision == 40
        )),
        "old epoch with same revision number must receive ConversationFull, not silence or wrong delta"
    );
}

#[test]
fn source_reset_and_panel_id_reuse_rotate_epoch() {
    let mut pub_state = ConversationPublisher::default();
    let mut rx = RemoteConversationState::new();
    let mut live = HashMap::new();
    let mut now = Instant::now();

    let doc40 = doc_with(40, vec![text_block(1, "initial rev 40")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc40)));
    assert!(pub_state.subscribe_synthetic(NODE_ID, "p1", 10, 0, 0, true).is_empty());
    let (out1, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    let epoch2 = match out1.as_slice() {
        [EnvelopePayload::ConversationFull(f)] => {
            assert!(rx.apply_full(f.clone()).expect("apply initial full"));
            f.stream_epoch
        }
        other => panic!("expected full, got {other:?}"),
    };

    // 1. Source reset (revision drops back to 1 on the same panel): rotates epoch -> away gets full.
    let reset_doc1 = doc_with(1, vec![text_block(1, "after source reset")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&reset_doc1)));
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_reset, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    let epoch3 = out_reset
        .iter()
        .find_map(|p| match p {
            EnvelopePayload::ConversationFull(f) if f.subscriber_id == 10 => {
                assert_ne!(f.stream_epoch, epoch2);
                assert!(rx.apply_full(f.clone()).expect("apply E3 full"));
                Some(f.stream_epoch)
            }
            _ => None,
        })
        .expect("source reset must emit new-epoch full");
    assert_eq!(rx.document().as_deref(), Some(reset_doc1.as_ref()));
    assert_eq!(rx.stream_epoch(), epoch3);

    // 2. Panel closed and reopened with the SAME panel_id: new epoch -> away gets full.
    live.remove("p1");
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_close, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    assert!(out_close.iter().any(|p| matches!(
        p,
        EnvelopePayload::ConversationFallback(fb)
            if fb.subscriber_id == 10 && fb.reason == ConversationFallbackReason::PanelClosed as i32
    )));
    let reopened_doc1 = doc_with(1, vec![text_block(1, "reopened panel same id")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&reopened_doc1)));
    assert!(
        pub_state
            .subscribe_synthetic(NODE_ID, "p1", 10, epoch3, 1, true)
            .is_empty()
    );
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_reopen, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    let epoch4 = match out_reopen.as_slice() {
        [EnvelopePayload::ConversationFull(f)] => {
            assert_ne!(f.stream_epoch, epoch3);
            assert!(rx.apply_full(f.clone()).expect("apply E4 full"));
            f.stream_epoch
        }
        other => panic!("expected full for reopened panel, got {other:?}"),
    };
    assert_eq!(rx.document().as_deref(), Some(reopened_doc1.as_ref()));
    assert_eq!(rx.stream_epoch(), epoch4);
}

#[test]
fn home_rate_limits_every_send_path_including_resync_and_refused_full() {
    let mut pub_state = ConversationPublisher::default();
    let mut live = HashMap::new();
    let t0 = Instant::now();

    let doc1 = doc_with(1, vec![text_block(1, "steady")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(doc1));
    assert!(pub_state.subscribe_synthetic(NODE_ID, "p1", 7, 0, 0, true).is_empty());

    // Bombard home with 200 resyncs / re-subscribes across 1 second (every 5 ms).
    // Even if a misbehaving peer refused every full and sent resync immediately, the home
    // MUST emit at most MAX_CONVERSATION_UPDATES_PER_SEC messages in any 1-second window.
    let mut sent_in_first_second = 0u32;
    for step in 0..200u64 {
        let now = t0 + Duration::from_millis(step * 5);
        if step > 0 {
            pub_state.handle_resync(
                NODE_ID,
                &ConversationResync {
                    node_id: NODE_ID.into(),
                    panel_id: "p1".into(),
                    last_revision: 0,
                    subscriber_id: 7,
                    stream_epoch: 0,
                },
            );
        }
        let (out, _) = pub_state.step_synthetic(NODE_ID, &live, now);
        sent_in_first_second += u32::try_from(out.len()).unwrap_or(0);
    }
    assert!(
        sent_in_first_second <= MAX_CONVERSATION_UPDATES_PER_SEC,
        "200 resyncs in 1s must cause at most {MAX_CONVERSATION_UPDATES_PER_SEC} sends, got {sent_in_first_second}"
    );
    assert_eq!(sent_in_first_second, MAX_CONVERSATION_UPDATES_PER_SEC);
}

fn sample_permission_prompt() -> horizon_conversation::PermissionPrompt {
    use horizon_conversation::{PermissionPrompt, PermissionPromptKind, PermissionPromptOption};
    PermissionPrompt {
        kind: PermissionPromptKind::Command,
        title: "Do you want to proceed?".into(),
        target: Some("Bash command".into()),
        environment: None,
        description: None,
        fields: Vec::new(),
        code: None,
        options: vec![
            PermissionPromptOption {
                key: "1".into(),
                label: "Yes".into(),
                send_bytes: b"1".to_vec(),
                is_default: true,
            },
            PermissionPromptOption {
                key: "3".into(),
                label: "No".into(),
                send_bytes: b"3".to_vec(),
                is_default: false,
            },
        ],
        default_option: Some(0),
    }
}

#[test]
fn permission_prompt_emits_unavailable_fallback_without_loop_and_resumes_full_with_same_epoch() {
    let mut pub_state = ConversationPublisher::default();
    let mut rx = RemoteConversationState::new();
    let mut live = HashMap::new();
    let mut now = Instant::now();

    let doc1 = doc_with(1, vec![text_block(1, "before prompt")], None);
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc1)));
    assert!(pub_state.subscribe_synthetic(NODE_ID, "p1", 7, 0, 0, true).is_empty());

    let (out1, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    let epoch = match out1.as_slice() {
        [EnvelopePayload::ConversationFull(f)] if f.revision == 1 => {
            assert!(rx.apply_full(f.clone()).expect("apply initial full"));
            f.stream_epoch
        }
        other => panic!("expected initial full, got {other:?}"),
    };
    assert_eq!(rx.document().as_deref(), Some(doc1.as_ref()));

    // Permission prompt opens: publisher emits ONE Unavailable fallback on the same stream_epoch.
    let prompt = sample_permission_prompt();
    let mut doc2 = (*doc1).clone();
    (doc2.revision, doc2.permission_prompt) = (2, Some(prompt.clone()));
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::new(doc2)));
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out2, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    let [EnvelopePayload::ConversationFallback(fb)] = out2.as_slice() else {
        panic!("expected a single approval fallback, got {out2:?}");
    };
    assert_eq!(fb.panel_id, "p1");
    assert_eq!(fb.subscriber_id, 7);
    assert_eq!(fb.stream_epoch, epoch);
    assert_eq!(fb.reason, ConversationFallbackReason::Unavailable as i32);
    assert!(fb.approval_open);
    rx.apply_wire_fallback(fb);
    assert_eq!(rx.fallback_reason(), Some(ConversationFallbackReason::Unavailable));
    assert!(rx.approval_open(), "the away state must know that an approval is open");
    assert!(rx.document().is_none());

    // Repeated ticks and document revisions while prompt remains open emit ZERO frames (no loop).
    let mut doc3 = (*doc1).clone();
    (doc3.revision, doc3.permission_prompt) = (3, Some(prompt));
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::new(doc3)));
    for _ in 0..3 {
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_repeat, _) = pub_state.step_synthetic(NODE_ID, &live, now);
        assert!(out_repeat.is_empty(), "open permission prompt must not loop fallbacks");
    }

    // Permission prompt closes: publisher resumes with ConversationFull keeping the same stream_epoch.
    let doc4 = doc_with(
        4,
        vec![text_block(1, "before prompt"), text_block(2, "after prompt")],
        None,
    );
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc4)));
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out4, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    match out4.as_slice() {
        [EnvelopePayload::ConversationFull(f)] if f.revision == 4 => {
            assert_eq!(f.stream_epoch, epoch, "closing prompt keeps stream_epoch");
            assert!(rx.apply_full(f.clone()).expect("apply resumed full"));
            assert!(!rx.approval_open(), "a document ends the approval notice");
        }
        other => panic!("expected full document after prompt closes, got {other:?}"),
    }
    assert_eq!(rx.document().as_deref(), Some(doc4.as_ref()));
    assert_eq!(rx.stream_epoch(), epoch);

    // Subsequent update resumes normal delta streaming on the same epoch.
    let doc5 = doc_with(
        5,
        vec![
            text_block(1, "before prompt"),
            text_block(2, "after prompt"),
            text_block(3, "done"),
        ],
        None,
    );
    live.insert("p1".into(), SyntheticPanelState::Doc(Arc::clone(&doc5)));
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out5, _) = pub_state.step_synthetic(NODE_ID, &live, now);
    match out5.as_slice() {
        [EnvelopePayload::ConversationDelta(d)] if d.base_revision == 4 && d.revision == 5 => {
            assert_eq!(d.stream_epoch, epoch);
            assert_eq!(
                rx.apply_delta(d.clone()),
                Ok(super::receiver::DeltaApplyOutcome::Applied)
            );
        }
        other => panic!("expected delta after resumed full, got {other:?}"),
    }
    assert_eq!(rx.document().as_deref(), Some(doc5.as_ref()));
}

fn collect_published_full_wire_bytes(term: &Terminal, now: &mut Instant) -> Vec<Vec<u8>> {
    use horizon_sync_protocol::{SyncEnvelope, encode_envelope};

    let reg = SyncPanelRegistration::new("p-i4", "ws-1", "p-i4", SyncPanelKind::Claude, Some(term.sync_handle()));
    let panels = vec![&reg];
    let wake: crate::panel::conversation::RepaintHook = Arc::new(|| {});
    let mut publisher = ConversationPublisher::default();
    assert!(
        publisher
            .handle_subscribe(
                NODE_ID,
                &ConversationSubscribe {
                    node_id: NODE_ID.into(),
                    panel_id: "p-i4".into(),
                    last_revision: 0,
                    subscriber_id: 1,
                    stream_epoch: 0,
                    tail: None,
                },
                &panels,
            )
            .is_empty()
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        *now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = publisher.step(NODE_ID, &panels, &wake, *now);
        let encoded: Vec<Vec<u8>> = out
            .iter()
            .filter_map(|p| match p {
                EnvelopePayload::ConversationFull(msg) => {
                    let mut norm = msg.clone();
                    norm.stream_epoch = 42;
                    Some(
                        encode_envelope(&SyncEnvelope {
                            payload: Some(EnvelopePayload::ConversationFull(norm)),
                        })
                        .expect("encode ConversationFull"),
                    )
                }
                _ => None,
            })
            .collect();
        if !encoded.is_empty() {
            return encoded;
        }
        assert!(Instant::now() < deadline, "publisher must emit full chunks");
        std::thread::yield_now();
    }
}

#[test]
fn i4_publisher_wire_bytes_match_with_and_without_source_pages_loaded() {
    use std::fmt::Write as _;

    use crate::panel::conversation::{
        CONVERSATION_MIN_BUILD_INTERVAL, ConversationSource, ConversationWorker, PageRequestStatus,
    };
    use crate::panel::{PANEL_SCROLLBACK_LIMIT, PanelId, PanelKind};

    let dir = tempfile::tempdir().expect("tempdir");
    let mut term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; exec cat".into()],
        cwd: Some(dir.path().to_path_buf()),
        rows: 40,
        cols: 120,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: PANEL_SCROLLBACK_LIMIT,
        window_id: 2,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn cat terminal");
    let mut bytes = String::with_capacity(700 * 80);
    for t in 0..700usize {
        if t > 0 {
            bytes.push_str("\r\n");
        }
        let _ = write!(bytes, "❯ Turn {t:04} tide-pool\r\n\r\n● Station {t:04} ok.\r\n");
    }
    term.feed_test_bytes(bytes.as_bytes());

    let worker = ConversationWorker::new();
    let mut source = ConversationSource::new(PanelId(881), PanelKind::Claude);
    let mut clock = Instant::now();
    clock += CONVERSATION_MIN_BUILD_INTERVAL;
    source.update_at(&term, &worker, true, true, clock);
    assert!(worker.wait_until_idle(Duration::from_secs(5)));
    source.poll();
    assert_eq!(source.older_page_count(), 0);
    assert!(source.has_more_history_above());

    let wire_without_pages = collect_published_full_wire_bytes(&term, &mut clock);
    let tail_without_pages = source.current().expect("tail doc");

    while source.has_more_history_above() {
        assert_eq!(source.request_older_page(&term, &worker), PageRequestStatus::Scheduled);
        assert!(worker.wait_until_idle(Duration::from_secs(5)));
        source.poll();
    }
    assert!(source.older_page_count() >= 1);
    assert!(source.history_view().expect("history_view").document.blocks.len() > tail_without_pages.blocks.len());

    let wire_with_pages = collect_published_full_wire_bytes(&term, &mut clock);
    assert_eq!(
        wire_without_pages, wire_with_pages,
        "I4: away-device published wire bytes must be identical with and without older pages loaded"
    );
    assert_eq!(source.current().as_deref(), Some(tail_without_pages.as_ref()));
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
    assert!(term.shutdown_with_timeout(Duration::from_secs(2)));
}

fn spawn_live_claude_test_terminal(dir: &std::path::Path, transcript: &str) -> Terminal {
    let term = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), "stty -echo raw; exec cat".into()],
        cwd: Some(dir.to_path_buf()),
        rows: 24,
        cols: 100,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: crate::panel::PANEL_SCROLLBACK_LIMIT,
        window_id: 2,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: false,
    })
    .expect("spawn cat terminal");
    term.feed_test_bytes(transcript.as_bytes());
    term
}

fn wait_for_full_document(
    publisher: &mut ConversationPublisher,
    reg: &SyncPanelRegistration,
    wake: &crate::panel::conversation::RepaintHook,
    now: &mut Instant,
    rx: &mut RemoteConversationState,
) -> u64 {
    let panels = vec![reg];
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        *now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out, _) = publisher.step(NODE_ID, &panels, wake, *now);
        for payload in out {
            if let EnvelopePayload::ConversationFull(full) = payload {
                let epoch = full.stream_epoch;
                assert!(rx.apply_full(full).expect("apply ConversationFull"));
                return epoch;
            }
        }
        assert!(Instant::now() < deadline, "publisher must emit ConversationFull");
        std::thread::yield_now();
    }
}

fn doc_contains_text(doc: &ConversationDocument, needle: &str) -> bool {
    doc.blocks.iter().any(|block| match &block.body {
        BlockBody::Person(nodes) | BlockBody::Agent(nodes) => nodes.iter().any(|node| match node {
            Node::Paragraph(inlines) => inlines.iter().any(|inline| inline.text.contains(needle)),
            _ => false,
        }),
        _ => false,
    })
}

#[test]
fn restart_to_not_started_emits_unavailable_fallback_and_resumes_document_when_alive() {
    let dir = tempfile::tempdir().expect("tempdir");
    let wake: crate::panel::conversation::RepaintHook = Arc::new(|| {});
    let mut publisher = ConversationPublisher::default();
    let mut rx = RemoteConversationState::default();
    let mut now = Instant::now();

    // First start: starting placeholder emits Unavailable (not AgentExited).
    let initial_starting = Terminal::new_starting(24, 100, 1000, false, b"Starting agent...\r\n");
    let reg_initial = SyncPanelRegistration::new(
        "p-restart",
        "ws-1",
        "p-restart",
        SyncPanelKind::Claude,
        Some(initial_starting.sync_handle()),
    );
    assert!(
        publisher
            .handle_subscribe(
                NODE_ID,
                &ConversationSubscribe {
                    node_id: NODE_ID.into(),
                    panel_id: "p-restart".into(),
                    last_revision: 0,
                    subscriber_id: 7,
                    stream_epoch: 0,
                    tail: None,
                },
                &[&reg_initial],
            )
            .is_empty()
    );
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_first_start, _) = publisher.step(NODE_ID, &[&reg_initial], &wake, now);
    match out_first_start.as_slice() {
        [EnvelopePayload::ConversationFallback(fb)] => {
            assert_eq!(fb.panel_id, "p-restart");
            assert_eq!(fb.subscriber_id, 7);
            assert_eq!(fb.reason, ConversationFallbackReason::Unavailable as i32);
            rx.apply_wire_fallback(fb);
            assert!(!rx.approval_open());
        }
        other => panic!("expected Unavailable fallback on first start, got {other:?}"),
    }
    assert!(rx.document().is_none());
    assert_eq!(rx.fallback_reason(), Some(ConversationFallbackReason::Unavailable));

    // Live agent #1: publisher emits ConversationFull and subscriber holds a live Document.
    let mut term1 = spawn_live_claude_test_terminal(dir.path(), "❯ First run\r\n\r\n● First reply.\r\n");
    let reg_live1 = SyncPanelRegistration::new(
        "p-restart",
        "ws-1",
        "p-restart",
        SyncPanelKind::Claude,
        Some(term1.sync_handle()),
    );
    let epoch1 = wait_for_full_document(&mut publisher, &reg_live1, &wake, &mut now, &mut rx);
    assert_eq!(rx.fallback_reason(), None);
    let doc1 = rx.document().expect("live document #1");
    assert!(doc_contains_text(&doc1, "First reply."));

    // Restart at home: handle becomes a new_starting placeholder (NotStarted).
    // Publisher must clear the stale live Document on away subscribers with Unavailable (not AgentExited).
    let restarting = Terminal::new_starting(24, 100, 1000, false, b"Restarting agent...\r\n");
    let reg_restarting = SyncPanelRegistration::new(
        "p-restart",
        "ws-1",
        "p-restart",
        SyncPanelKind::Claude,
        Some(restarting.sync_handle()),
    );
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_restart, _) = publisher.step(NODE_ID, &[&reg_restarting], &wake, now);
    match out_restart.as_slice() {
        [EnvelopePayload::ConversationFallback(fb)] => {
            assert_eq!(fb.panel_id, "p-restart");
            assert_eq!(fb.subscriber_id, 7);
            assert_eq!(fb.reason, ConversationFallbackReason::Unavailable as i32);
            rx.apply_wire_fallback(fb);
            assert!(!rx.approval_open());
        }
        other => panic!("expected Unavailable fallback on restart, got {other:?}"),
    }
    assert!(
        rx.document().is_none(),
        "away receiver must drop stale Document on restart"
    );
    assert_eq!(rx.fallback_reason(), Some(ConversationFallbackReason::Unavailable));

    // Repeated ticks while still NotStarted must not loop fallbacks.
    now += CONVERSATION_MIN_UPDATE_INTERVAL;
    let (out_steady, _) = publisher.step(NODE_ID, &[&reg_restarting], &wake, now);
    assert!(out_steady.is_empty(), "steady NotStarted must not repeat fallback");

    // Live agent #2 after restart: publisher resumes ConversationFull with a new epoch.
    let mut term2 = spawn_live_claude_test_terminal(dir.path(), "❯ Second run\r\n\r\n● Second reply.\r\n");
    let reg_live2 = SyncPanelRegistration::new(
        "p-restart",
        "ws-1",
        "p-restart",
        SyncPanelKind::Claude,
        Some(term2.sync_handle()),
    );
    let epoch2 = wait_for_full_document(&mut publisher, &reg_live2, &wake, &mut now, &mut rx);
    assert_ne!(epoch2, epoch1, "restarted terminal must publish on a new stream_epoch");
    assert_eq!(rx.fallback_reason(), None);
    let doc2 = rx.document().expect("live document #2");
    assert!(doc_contains_text(&doc2, "Second reply."));
    assert!(!doc_contains_text(&doc2, "First reply."));

    assert!(term1.shutdown_with_timeout(Duration::from_secs(2)));
    assert!(term2.shutdown_with_timeout(Duration::from_secs(2)));
}
