//! Retained text belongs to the last live subscription, never to the next handshake.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    Attention, BoardSummary, ConversationDelta, DeviceRole, NodeSummary, PanelSummary, RetentionPolicy,
};
use zeroize::Zeroizing;

use super::super::super::{
    SharedSub, SubConnectOpts, SubscriberMem, SyncError, SyncSubscriber, connection, record_connect_error,
};
use super::{history_ready_state, history_requests, make_older_page};
use crate::sync::conversation::DeltaApplyOutcome;
use crate::sync::{
    RemoteConversationSnapshot, SyncConnectionFailure, SyncSubscriberAuth, SyncSubscriberConfig, connect_sub_ws,
    friendly_away_error,
};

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

/// Connect to a home that accepts the TCP connection, reads the request and sends `answer`. An
/// empty answer is a dead link. Returns the error, the request and the token that was redeemed.
fn try_home(cfg: &mut SyncSubscriberConfig, answer: &'static str) -> (SyncError, String, Option<Zeroizing<String>>) {
    let home = TcpListener::bind("127.0.0.1:0").expect("home");
    cfg.hub_url = format!("ws://{}/sync", home.local_addr().expect("address"));
    let served = std::thread::spawn(move || {
        let (mut stream, _) = home.accept().expect("connection");
        let (mut request, mut byte) = (Vec::new(), [0]);
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).expect("request");
            request.push(byte[0]);
        }
        stream.write_all(answer.as_bytes()).expect("answer");
        // Hold the connection open until the device leaves it.
        let _ = stream.read_to_end(&mut Vec::new());
        String::from_utf8(request).expect("text request")
    });
    let opts = SubConnectOpts {
        known: "",
        browser_video: false,
        simulated_link: None,
        client_instance: Default::default(),
        connect_number: 1,
    };
    let mut redeemed = None;
    let Err(err) = connect_sub_ws(cfg, opts, &mut redeemed) else {
        panic!("this home cannot complete the handshake");
    };
    (err, served.join().expect("home thread"), redeemed)
}

fn away_config(auth: SyncSubscriberAuth) -> SyncSubscriberConfig {
    let mut cfg = SyncSubscriberConfig::new("", auth, PathBuf::new(), "dev-away", "Away", DeviceRole::Full);
    cfg.hello_timeout = Duration::from_millis(100);
    cfg
}

/// A dead link can still accept the TCP connection of a retry. Nothing answers the handshake.
#[test]
fn sync_offline_reader_survives_a_retry_that_gets_no_answer() {
    let (sub, session) = with_page();
    let painted = sub.remote_conversation(NODE, PANEL).expect("painted text");
    let mut cfg = away_config(SyncSubscriberAuth::bearer("synthetic"));
    for _ in 0..3 {
        let (err, ..) = try_home(&mut cfg, "");
        assert!(!record_connect_error(&sub.0, &err, false));
        assert_eq!(sub.last_failure(), Some(SyncConnectionFailure::Unreachable), "{err}");
        let kept = sub
            .offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .expect("kept text");
        let page = |snap: &RemoteConversationSnapshot| Arc::as_ptr(snap.history_document.as_ref().expect("page"));
        assert_eq!(page(&kept), page(&painted), "a failed try keeps the document as it is");
    }
    // The tries hold nothing for a panel that leaves the screen, so they renew no time limit.
    let mut state = sub.0.lock();
    assert!(state.conversation.set_desired(Vec::new()));
    assert_eq!(state.conversation.held.held(), (0, 0));
    assert_eq!(state.conversation.snapshot(NODE, PANEL), None);
}

#[test]
fn sync_offline_reader_ends_when_the_home_answers_with_an_error() {
    let cases = [
        ("HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n", true),
        ("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n", true),
        ("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n", false),
        ("not a websocket server\r\n\r\n", false),
    ];
    for (answer, removed) in cases {
        let (sub, session) = with_page();
        let mut cfg = away_config(SyncSubscriberAuth::bearer("synthetic"));
        cfg.hello_timeout = Duration::from_secs(10);
        let (err, ..) = try_home(&mut cfg, answer);
        record_connect_error(&sub.0, &err, false);
        match sub.last_failure() {
            Some(SyncConnectionFailure::RemovedDevice) => assert!(removed, "{answer}"),
            Some(SyncConnectionFailure::Other(_)) => assert!(!removed, "{answer}"),
            failure => panic!("{answer}: {failure:?}"),
        }
        assert!(
            sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
                .is_none(),
            "{answer}"
        );
    }
}

#[test]
fn sync_first_pairing_without_an_answer_cannot_reach_the_home_and_keeps_the_code() {
    let (sub, _) = with_page();
    let mut cfg = away_config(SyncSubscriberAuth::pairing_code("ABCD-EFGH"));
    for _ in 0..2 {
        let (err, request, redeemed) = try_home(&mut cfg, "");
        assert!(!record_connect_error(&sub.0, &err, true), "the device tries again");
        assert_eq!(sub.last_failure(), Some(SyncConnectionFailure::Unreachable), "{err}");
        assert_eq!(
            friendly_away_error(&err.to_string(), "studio", true),
            "Cannot reach studio. Make sure that Tailscale is on."
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("x-horizon-pairing-code: abcd-efgh\r\n")
        );
        assert!(redeemed.is_none() && sub.redeemed_bearer_token().is_none());
    }
}

#[test]
fn sync_offline_reader_keeps_the_text_of_a_node_reported_offline_before_the_break() {
    let (sub, session) = with_page();
    let painted = sub.remote_conversation(NODE, PANEL).expect("painted text");
    let kept = || sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full);
    sub.0.lock().core.3.as_mut().expect("board").nodes[0].online = false;
    let page = |snap: &RemoteConversationSnapshot| Arc::as_ptr(snap.history_document.as_ref().expect("page"));
    assert_eq!(page(&kept().expect("kept text")), page(&painted));

    // The home still refuses a removed device, and that ends the text of an offline node too.
    let err = SyncError::HttpRejected {
        status: 403,
        message: "no longer paired".to_owned(),
    };
    assert!(record_connect_error(&sub.0, &err, false));
    assert!(kept().is_none());
}

#[test]
fn sync_offline_reader_rejects_a_node_or_a_panel_that_left_the_board() {
    let (sub, session) = with_page();
    sub.0.lock().core.3.as_mut().expect("board").nodes.clear();
    assert!(
        sub.offline_conversation_history(NODE, PANEL, session, DeviceRole::Full)
            .is_none()
    );

    let (sub, session) = with_page();
    sub.0.lock().core.3.as_mut().expect("board").panels.clear();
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
