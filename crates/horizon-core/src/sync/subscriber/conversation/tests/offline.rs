//! Retained text belongs to the last live subscription, never to the next handshake.

use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    Attention, BoardSummary, ConversationDelta, DeviceRole, NodeSummary, PanelSummary, RetentionPolicy,
};

use super::super::super::{
    SharedSub, SubConnectOpts, SubscriberMem, SyncError, SyncSubscriber, connection, record_connect_error,
};
use super::{history_ready_state, history_requests, make_older_page};
use crate::sync::conversation::DeltaApplyOutcome;
use crate::sync::{SyncConnectionFailure, SyncSubscriberAuth, SyncSubscriberConfig, connect_sub_ws};

const NODE: &str = "node-home";
const PANEL: &str = "pa-1";

fn with_page() -> (SyncSubscriber, u64) {
    let now = Instant::now();
    let mut conversation = history_ready_state(now);
    assert!(conversation.request_older_page(NODE, PANEL, now));
    let req = history_requests(&conversation.take_outbound(now))
        .pop()
        .expect("page request");
    conversation.apply_history_page(make_older_page(req.request_id, 10, 50_000, 49_000, true), now);
    let mut state = SubscriberMem {
        conversation,
        granted_role: Some(DeviceRole::Full),
        ..Default::default()
    };
    state.core.0 = true;
    state.core.3 = Some(BoardSummary {
        nodes: vec![NodeSummary {
            node_id: NODE.into(),
            online: true,
            ..Default::default()
        }],
        panels: vec![PanelSummary {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    state.note_live_board();
    let sub = SyncSubscriber(
        Arc::new(SharedSub::new(
            ("desk".into(), DeviceRole::Full, RetentionPolicy::default()),
            state,
        )),
        None,
    );
    let (session, role) = sub.live_history_session().expect("live history session");
    assert_eq!(role, DeviceRole::Full);
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );
    connection::on_session_disconnected(&sub.0);
    assert!(sub.live_history_session().is_none());
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_some()
    );
    (sub, session)
}

#[test]
fn sync_offline_reader_holds_no_live_requests_or_other_panels() {
    let (mut sub, session) = with_page();
    sub.0.lock().last_failure = Some(SyncConnectionFailure::Unreachable);
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_some()
    );
    assert!(
        sub.offline_conversation_history("elsewhere", PANEL, session, DeviceRole::Full)
            .is_none()
    );
    assert!(
        sub.offline_conversation_history(NODE, "other", session, DeviceRole::Full)
            .is_none()
    );
    assert!(
        sub.offline_conversation_history(NODE, PANEL, 0, DeviceRole::Full)
            .is_none()
    );
    assert!(!sub.hub_supports_conversation());
    assert!(!sub.hub_supports_conversation_history());
    assert!(!sub.request_older_conversation_page(NODE, PANEL));
    let sent = sub.0.lock().conversation.take_outbound(Instant::now());
    assert_eq!(sent, Vec::<horizon_sync_protocol::EnvelopePayload>::new());
    assert!(sub.shutdown(Duration::from_secs(1)));
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );
}

#[test]
fn sync_offline_reader_stays_closed_after_refusal_and_retry() {
    for pairing in [false, true] {
        let (sub, session) = with_page();
        let err = SyncError::HttpRejected {
            status: 403,
            message: "no longer paired".to_owned(),
        };
        assert!(record_connect_error(&sub.0, &err, pairing));
        assert!(
            sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
                .is_none()
        );
        sub.retry_now();
        assert!(
            sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
                .is_none()
        );
    }

    let (sub, session) = with_page();
    sub.0.lock().last_failure = Some(SyncConnectionFailure::RemovedDevice);
    connection::on_session_disconnected(&sub.0);
    sub.retry_now();
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );
}

/// A dead link can still accept the TCP connection of a retry. Nothing answers the handshake.
#[test]
fn sync_offline_reader_survives_a_retry_that_gets_no_answer() {
    let (sub, session) = with_page();
    let silent = TcpListener::bind("127.0.0.1:0").expect("silent home");
    let folder = tempfile::tempdir().expect("cache folder");
    let mut cfg = SyncSubscriberConfig::new(
        &format!("ws://{}/sync", silent.local_addr().expect("address")),
        SyncSubscriberAuth::bearer("synthetic"),
        folder.path().join("away.db"),
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    cfg.hello_timeout = Duration::from_millis(100);
    let opts = SubConnectOpts {
        known: "",
        browser_video: false,
        simulated_link: None,
        client_instance: Default::default(),
        connect_number: 1,
    };
    let Err(err) = connect_sub_ws(&mut cfg, opts, &mut None) else {
        panic!("a silent home cannot complete the handshake");
    };
    assert!(!record_connect_error(&sub.0, &err, false));
    assert_eq!(sub.last_failure(), Some(SyncConnectionFailure::Unreachable), "{err}");
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_some()
    );
}

#[test]
fn sync_offline_reader_rejects_a_node_reported_offline_before_the_break() {
    let (sub, session) = with_page();
    sub.0.lock().core.3.as_mut().expect("board").nodes[0].online = false;
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );
}

#[test]
fn sync_offline_reader_rejects_an_ended_panel_and_an_older_home() {
    let (sub, session) = with_page();
    {
        let mut state = sub.0.lock();
        state.core.3.as_mut().expect("board").panels[0].attention = Attention::Exited as i32;
    }
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );

    let (sub, session) = with_page();
    {
        let mut state = sub.0.lock();
        state.core.0 = true;
        state.live_board_session = None;
        state.conversation.connected(true, &[], false);
        state.note_live_board();
    }
    assert!(sub.live_history_session().is_none());
    connection::on_session_disconnected(&sub.0);
    assert!(
        sub.remote_conversation(NODE, PANEL)
            .expect("still cached")
            .history_document
            .is_some()
    );
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );
}

#[test]
fn sync_offline_reader_requires_the_same_board_session_and_a_confirmed_document() {
    let (sub, session) = with_page();
    {
        let mut state = sub.0.lock();
        state.live_board_session = None;
        state.note_live_board();
    }
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );
    let (sub, session) = with_page();
    // The live tail alone is a document too. The view checks that it painted it.
    assert!(sub.release_older_conversation_pages(NODE, PANEL));
    let snap = sub
        .offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
        .expect("live tail");
    assert!(snap.history_document.is_none());
    // A lost delta leaves a document that only the home can confirm.
    let lost = ConversationDelta {
        node_id: NODE.into(),
        panel_id: PANEL.into(),
        stream_epoch: snap.stream_epoch,
        base_revision: 5,
        revision: 6,
        ..Default::default()
    };
    let key = (NODE.to_owned(), PANEL.to_owned());
    let outcome = sub
        .0
        .lock()
        .conversation
        .states
        .get_mut(&key)
        .expect("panel")
        .apply_delta(lost);
    assert!(matches!(outcome, Ok(DeltaApplyOutcome::NeedsResync { .. })));
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );
}

#[test]
fn sync_offline_reader_rejects_a_changed_or_missing_role() {
    let (sub, session) = with_page();
    for role in [Some(DeviceRole::ViewAndApprove), None] {
        sub.0.lock().granted_role = role;
        assert!(
            sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
                .is_none()
        );
    }
}
