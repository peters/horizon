use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_FILES_V1, CAPABILITY_CONVERSATION_PICTURES_V1,
    CAPABILITY_CONVERSATION_V1, CAPABILITY_PANEL_FILE_FETCH_V1, ConversationFileCancel, ConversationFileChunk,
    ConversationFileChunkAck, ConversationFileOutcome, ConversationFileRequest, ConversationPictureRequest,
    ConversationSubscribe, ConversationUnsubscribe, DeviceRole, EnvelopePayload, MAX_CONVERSATION_FILE_BYTES,
    MAX_CONVERSATION_FILE_CHUNK_BYTES, PanelFileRequest,
};

use super::*;
use crate::auth::{AuthRateLimiter, AuthenticatedDevice};
use crate::browser::BrowserFrameCache;
use crate::conversation::{
    ConversationRelayState, handle_conversation_picture_request, handle_conversation_subscribe,
    handle_conversation_unsubscribe, on_client_disconnect, on_device_revoked, on_node_disconnect,
    prune_conversation_state,
};
use crate::device::DeviceFrameCache;
use crate::folder_list::FolderListRelayState;
use crate::network_share::NetworkShareState;
use crate::panel_file::{FileOperation, PanelFileRelayState, handle_panel_file_request};
use crate::session::SessionSlot;
use crate::store::PanelHead;
use crate::{DeviceInfo, HubConfig, HubStore};

fn file_caps() -> HashSet<String> {
    [
        CAPABILITY_CONVERSATION_V1.to_owned(),
        CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
        CAPABILITY_CONVERSATION_PICTURES_V1.to_owned(),
        CAPABILITY_CONVERSATION_FILES_V1.to_owned(),
        CAPABILITY_PANEL_FILE_FETCH_V1.to_owned(),
    ]
    .into_iter()
    .collect()
}

fn convo_caps_without_files() -> HashSet<String> {
    [
        CAPABILITY_CONVERSATION_V1.to_owned(),
        CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
        CAPABILITY_CONVERSATION_PICTURES_V1.to_owned(),
    ]
    .into_iter()
    .collect()
}

fn make_slot(
    device_id: &str,
    role: DeviceRole,
    node_id: Option<&str>,
    caps: HashSet<String>,
) -> (SessionSlot, mio::Poll) {
    let poll = mio::Poll::new().expect("poll");
    let waker = Arc::new(mio::Waker::new(poll.registry(), mio::Token(1)).expect("waker"));
    let auth = AuthenticatedDevice {
        info: DeviceInfo {
            device_id: device_id.into(),
            display_name: device_id.into(),
            role,
            node_id: node_id.unwrap_or_default().into(),
            created_at_ms: 1,
            revoked_at_ms: None,
            last_seen_ms: 1,
        },
        token_sha256: [0u8; 32],
    };
    let slot = SessionSlot::new(
        &auth,
        device_id.into(),
        node_id.map(str::to_owned),
        caps,
        crate::session::SessionClientInfo::unknown(),
        Arc::new(AtomicBool::new(false)),
        waker,
    );
    (slot, poll)
}

fn make_hub_state() -> (tempfile::TempDir, HubState, mio::Poll, mio::Poll) {
    let dir = tempfile::tempdir().expect("dir");
    let cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    let store = HubStore::open(&cfg.db_path).expect("store");
    let (node_slot, node_poll) = make_slot("home-dev", DeviceRole::Full, Some("node-1"), file_caps());
    let (away_slot, away_poll) = make_slot("away-dev", DeviceRole::Full, None, file_caps());
    let mut sessions = HashMap::new();
    sessions.insert(1, node_slot);
    sessions.insert(2, away_slot);
    let mut active_node_conn = HashMap::new();
    active_node_conn.insert("node-1".into(), 1);
    let mut panel_heads = HashMap::new();
    panel_heads.insert(("node-1".into(), "panel-1".into()), PanelHead::default());
    let mut st = HubState {
        store,
        limiter: AuthRateLimiter::default(),
        config: cfg,
        next_conn_id: 3,
        sessions,
        active_node_conn,
        panel_heads,
        staged_logs: Vec::new(),
        staged_screens: HashMap::new(),
        browser_frames: BrowserFrameCache::default(),
        browser_demands: HashMap::new(),
        browser_key_frames: HashMap::new(),
        device_frames: DeviceFrameCache::default(),
        device_demands: HashMap::new(),
        device_key_frames: HashMap::new(),
        panel_files: PanelFileRelayState::default(),
        direct_desktops: crate::device::direct::Grants::default(),
        folder_lists: FolderListRelayState::default(),
        repo_clones: crate::repo_clone::RepoCloneRelayState::default(),
        network_share: NetworkShareState::default(),
        conversations: ConversationRelayState::default(),
        node_health: HashMap::new(),
        node_desktops: std::collections::HashMap::new(),
        node_run_ids: std::collections::HashMap::new(),
    };
    assert!(handle_conversation_subscribe(
        &mut st,
        2,
        ConversationSubscribe {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 1,
            tail: None,
        },
        Instant::now(),
    ));
    // Clear initial subscribe frame queued to home.
    st.sessions.get_mut(&1).expect("home").control_queue.clear();
    (dir, st, node_poll, away_poll)
}

fn file_req(req_id: u64, max_bytes: u64) -> ConversationFileRequest {
    ConversationFileRequest {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        request_id: req_id,
        subscriber_id: 0,
        stream_epoch: 1,
        revision: 1,
        block_id: 1,
        embed_index: 0,
        max_bytes,
    }
}

fn drain_away_file_chunks(st: &mut HubState, cid: u64) -> Vec<ConversationFileChunk> {
    let mut out = Vec::new();
    st.sessions
        .get_mut(&cid)
        .expect("away")
        .conversation
        .files
        .drain_outbound(64, &mut out);
    out.into_iter()
        .filter_map(|e| match e.payload {
            Some(EnvelopePayload::ConversationFileChunk(c)) => Some(c),
            _ => None,
        })
        .collect()
}

fn drain_home_control(st: &mut HubState, node_cid: u64) -> Vec<EnvelopePayload> {
    st.sessions
        .get_mut(&node_cid)
        .expect("home")
        .control_queue
        .drain(..)
        .filter_map(|e| e.payload)
        .collect()
}

fn first_relayed_request_id(st: &mut HubState) -> u64 {
    drain_home_control(st, 1)
        .into_iter()
        .find_map(|p| match p {
            EnvelopePayload::ConversationFileRequest(r) => Some(r.request_id),
            _ => None,
        })
        .expect("relayed request")
}

#[test]
fn hub_conversation_file_begin_checks_run_in_exact_order() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let now = Instant::now();

    // Check 1 (node session) beats checks 2..5 (even if home offline / unsubscribed).
    let (node_nocap, _p1) = make_slot("node-2-dev", DeviceRole::Full, Some("node-2"), HashSet::new());
    st.sessions.insert(10, node_nocap);
    assert!(handle_conversation_file_request(&mut st, 10, file_req(1, 1024), now));
    let chunks = drain_away_file_chunks(&mut st, 10);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::NotAllowed as i32);

    // Check 1 (ViewAndApprove role) beats check 2 (no capability) and check 3 (unsubscribed).
    let (view_nocap, _p2) = make_slot("view-dev", DeviceRole::ViewAndApprove, None, HashSet::new());
    st.sessions.insert(11, view_nocap);
    assert!(handle_conversation_file_request(&mut st, 11, file_req(2, 1024), now));
    let chunks = drain_away_file_chunks(&mut st, 11);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::NotAllowed as i32);

    // Check 2 (away lacks conversation-files-v1) beats check 3 (unsubscribed).
    let (full_nocap, _p3) = make_slot("nocap-dev", DeviceRole::Full, None, convo_caps_without_files());
    st.sessions.insert(12, full_nocap);
    assert!(handle_conversation_file_request(&mut st, 12, file_req(3, 1024), now));
    let chunks = drain_away_file_chunks(&mut st, 12);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::Unavailable as i32);

    // Check 3 (unsubscribed) beats check 5 (home offline).
    let (full_unsub, _p4) = make_slot("unsub-dev", DeviceRole::Full, None, file_caps());
    st.sessions.insert(13, full_unsub);
    let mut offline_req = file_req(4, 1024);
    offline_req.node_id = "offline-node".into();
    assert!(handle_conversation_file_request(&mut st, 13, offline_req, now));
    let chunks = drain_away_file_chunks(&mut st, 13);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::NotAllowed as i32);

    // Check 4 (active slot / rate limit) beats check 5 (home lacking capability).
    assert!(handle_conversation_file_request(&mut st, 2, file_req(5, 1024), now));
    let _ = first_relayed_request_id(&mut st);
    // Remove capability from home so check 5 would fail with Unavailable, then send a 2nd request.
    st.sessions
        .get_mut(&1)
        .expect("home")
        .capabilities
        .remove(CAPABILITY_CONVERSATION_FILES_V1);
    assert!(handle_conversation_file_request(&mut st, 2, file_req(6, 1024), now));
    let chunks = drain_away_file_chunks(&mut st, 2);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::RateLimited as i32);

    // Cancel the active transfer, now check 5 (home lacks capability) triggers Unavailable.
    assert!(handle_conversation_file_cancel(
        &mut st,
        2,
        &ConversationFileCancel {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 5,
            subscriber_id: 0,
        },
    ));
    assert!(handle_conversation_file_request(&mut st, 2, file_req(7, 1024), now));
    let chunks = drain_away_file_chunks(&mut st, 2);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::Unavailable as i32);
    assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
}

#[test]
fn hub_conversation_file_slot_and_rate_window_are_isolated_from_pictures_and_panel_files() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();

    // Start a picture request and a panel file fetch on the same away device.
    assert!(handle_conversation_picture_request(
        &mut st,
        2,
        ConversationPictureRequest {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 100,
            subscriber_id: 0,
            stream_epoch: 1,
            revision: 1,
            block_id: 1,
            embed_index: 0,
            max_side: 0,
        },
        t0,
    ));
    assert!(handle_panel_file_request(
        &mut st,
        2,
        PanelFileRequest {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 200,
            path: "notes.pdf".into(),
        },
        FileOperation::Fetch,
        t0,
    ));
    let _ = drain_home_control(&mut st, 1);

    // All 20 sent-file requests within 60 s succeed even with picture + panel-file active.
    for i in 1..=20u64 {
        assert!(handle_conversation_file_request(&mut st, 2, file_req(i, 1024), t0));
        let relay_id = first_relayed_request_id(&mut st);
        // Complete with an empty file chunk to free the single slot.
        assert!(handle_conversation_file_chunk(
            &mut st,
            Some("node-1"),
            ConversationFileChunk {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: relay_id,
                subscriber_id: 2,
                seq: 0,
                data: Vec::new(),
                last: true,
                total_size: 0,
                outcome: ConversationFileOutcome::Ok as i32,
            },
            t0,
        ));
        let chunks = drain_away_file_chunks(&mut st, 2);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].outcome, ConversationFileOutcome::Ok as i32);
    }

    // 21st request within 60 s is rate limited.
    assert!(handle_conversation_file_request(&mut st, 2, file_req(21, 1024), t0));
    let chunks = drain_away_file_chunks(&mut st, 2);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::RateLimited as i32);

    // After 60 s window elapses, next request succeeds.
    let t1 = t0 + CONVERSATION_FILE_RATE_WINDOW;
    assert!(handle_conversation_file_request(&mut st, 2, file_req(22, 1024), t1));
    let _ = first_relayed_request_id(&mut st);
    assert_eq!(st.conversations.files.active_counts(), (1, 1, 1));
}

fn hub_ok_chunk(request_id: u64, seq: u32, data: Vec<u8>, last: bool, total_size: u64) -> ConversationFileChunk {
    ConversationFileChunk {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        request_id,
        subscriber_id: 2,
        seq,
        data,
        last,
        total_size,
        outcome: ConversationFileOutcome::Ok as i32,
    }
}

#[test]
fn hub_conversation_file_chunk_validation_and_empty_file_rules() {
    fn noop(_st: &mut HubState, _id: u64, _t: Instant) {}
    fn send_first_and_ack(st: &mut HubState, relay_id: u64, t: Instant) {
        assert!(handle_conversation_file_chunk(
            st,
            Some("node-1"),
            hub_ok_chunk(relay_id, 0, vec![1, 2, 3, 4], false, 8),
            t,
        ));
        let _ = drain_away_file_chunks(st, 2);
        assert!(handle_conversation_file_chunk_ack(
            st,
            2,
            ConversationFileChunkAck {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: 1,
                subscriber_id: 0,
                seq: 0,
            },
            t,
        ));
    }

    let t0 = Instant::now();
    let assert_proto_fail =
        |max_bytes: u64, setup: fn(&mut HubState, u64, Instant), bad_chunk: fn(u64) -> ConversationFileChunk| {
            let (_dir, mut st, _np, _ap) = make_hub_state();
            assert!(handle_conversation_file_request(&mut st, 2, file_req(1, max_bytes), t0));
            let relay_id = first_relayed_request_id(&mut st);
            setup(&mut st, relay_id, t0);
            assert!(!handle_conversation_file_chunk(
                &mut st,
                Some("node-1"),
                bad_chunk(relay_id),
                t0
            ));
            let chunks = drain_away_file_chunks(&mut st, 2);
            assert!(
                chunks
                    .iter()
                    .any(|c| c.request_id == 1 && c.outcome == ConversationFileOutcome::Refused as i32)
            );
            assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
        };

    assert_proto_fail(100, noop, |id| hub_ok_chunk(id, 1, vec![1], true, 1));
    assert_proto_fail(MAX_CONVERSATION_FILE_BYTES, noop, |id| {
        hub_ok_chunk(
            id,
            0,
            vec![0; MAX_CONVERSATION_FILE_CHUNK_BYTES + 1],
            true,
            (MAX_CONVERSATION_FILE_CHUNK_BYTES + 1) as u64,
        )
    });
    assert_proto_fail(10, noop, |id| hub_ok_chunk(id, 0, vec![1; 5], false, 11));
    assert_proto_fail(100, send_first_and_ack, |id| {
        hub_ok_chunk(id, 1, vec![5, 6, 7, 8], true, 12)
    });
    assert_proto_fail(100, noop, |id| hub_ok_chunk(id, 0, vec![1, 2], true, 8));
    assert_proto_fail(100, noop, |id| hub_ok_chunk(id, 0, vec![1, 2, 3, 4], false, 4));
    assert_proto_fail(100, noop, |id| hub_ok_chunk(id, 0, Vec::new(), false, 0));
    assert_proto_fail(100, noop, |id| hub_ok_chunk(id, 0, vec![1], true, 0));
    assert_proto_fail(100, send_first_and_ack, |id| hub_ok_chunk(id, 1, Vec::new(), true, 0));
}

#[test]
fn hub_conversation_file_pacing_foreign_ack_and_cancel_ownership() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let (other_away, _p) = make_slot("other-dev", DeviceRole::Full, None, file_caps());
    st.sessions.insert(3, other_away);
    let t0 = Instant::now();

    assert!(handle_conversation_file_request(&mut st, 2, file_req(10, 100), t0));
    let relay_id = first_relayed_request_id(&mut st);

    // Chunk 0 arrives (not last).
    assert!(handle_conversation_file_chunk(
        &mut st,
        Some("node-1"),
        ConversationFileChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: relay_id,
            subscriber_id: 2,
            seq: 0,
            data: vec![1, 2, 3, 4],
            last: false,
            total_size: 8,
            outcome: ConversationFileOutcome::Ok as i32,
        },
        t0,
    ));
    let _ = drain_away_file_chunks(&mut st, 2);

    // Ack from another device (cid=3) is ignored.
    assert!(handle_conversation_file_chunk_ack(
        &mut st,
        3,
        ConversationFileChunkAck {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 10,
            subscriber_id: 0,
            seq: 0,
        },
        t0,
    ));
    assert!(drain_home_control(&mut st, 1).is_empty());

    // Cancel from another device (cid=3) is dropped without an answer.
    assert!(handle_conversation_file_cancel(
        &mut st,
        3,
        &ConversationFileCancel {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 10,
            subscriber_id: 0,
        },
    ));
    assert!(drain_home_control(&mut st, 1).is_empty());
    assert!(drain_away_file_chunks(&mut st, 3).is_empty());
    assert_eq!(st.conversations.files.active_counts(), (1, 1, 1));

    // Second chunk before owner ack breaks protocol.
    assert!(!handle_conversation_file_chunk(
        &mut st,
        Some("node-1"),
        ConversationFileChunk {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: relay_id,
            subscriber_id: 2,
            seq: 1,
            data: vec![5, 6, 7, 8],
            last: true,
            total_size: 8,
            outcome: ConversationFileOutcome::Ok as i32,
        },
        t0,
    ));
    let chunks = drain_away_file_chunks(&mut st, 2);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::Refused as i32);
    assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));

    // Owner cancel relays to home and frees slot.
    assert!(handle_conversation_file_request(&mut st, 2, file_req(11, 100), t0));
    let relay_id2 = first_relayed_request_id(&mut st);
    assert!(handle_conversation_file_cancel(
        &mut st,
        2,
        &ConversationFileCancel {
            node_id: "node-1".into(),
            panel_id: "panel-1".into(),
            request_id: 11,
            subscriber_id: 0,
        },
    ));
    let home_msgs = drain_home_control(&mut st, 1);
    assert!(matches!(
        home_msgs.as_slice(),
        [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == relay_id2 && c.subscriber_id == 2
    ));
    assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
}

#[test]
fn hub_conversation_file_idle_and_total_sweeps() {
    // Idle timeout at 30 s.
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();
    assert!(handle_conversation_file_request(&mut st, 2, file_req(1, 100), t0));
    let relay_id = first_relayed_request_id(&mut st);

    sweep_expired_file_relays(&mut st, t0 + Duration::from_secs(29));
    assert_eq!(st.conversations.files.active_counts(), (1, 1, 1));

    sweep_expired_file_relays(&mut st, t0 + CONVERSATION_FILE_IDLE_TIMEOUT);
    assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
    let chunks = drain_away_file_chunks(&mut st, 2);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::TimedOut as i32);
    let home_msgs = drain_home_control(&mut st, 1);
    assert!(matches!(
        home_msgs.as_slice(),
        [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == relay_id
    ));

    // Total timeout at 30 min even with periodic activity every 20 s.
    let mut now = t0 + Duration::from_secs(60);
    assert!(handle_conversation_file_request(&mut st, 2, file_req(2, 10_000), now));
    let relay_id2 = first_relayed_request_id(&mut st);
    let started = now;
    for seq in 0..90u32 {
        now += Duration::from_secs(10);
        assert!(handle_conversation_file_chunk(
            &mut st,
            Some("node-1"),
            ConversationFileChunk {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: relay_id2,
                subscriber_id: 2,
                seq,
                data: vec![1],
                last: false,
                total_size: 10_000,
                outcome: ConversationFileOutcome::Ok as i32,
            },
            now,
        ));
        let _ = drain_away_file_chunks(&mut st, 2);
        now += Duration::from_secs(10);
        assert!(handle_conversation_file_chunk_ack(
            &mut st,
            2,
            ConversationFileChunkAck {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                request_id: 2,
                subscriber_id: 0,
                seq,
            },
            now,
        ));
        let _ = drain_home_control(&mut st, 1);
    }
    assert!(now.saturating_duration_since(started) >= CONVERSATION_FILE_TOTAL_TIMEOUT);
    sweep_expired_file_relays(&mut st, now);
    assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
    let chunks = drain_away_file_chunks(&mut st, 2);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::TimedOut as i32);
    let home_msgs = drain_home_control(&mut st, 1);
    assert!(matches!(
        home_msgs.as_slice(),
        [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == relay_id2
    ));
}

#[test]
fn hub_conversation_file_ends_on_disconnect_revoke_unsubscribe_and_removed_panel() {
    let t0 = Instant::now();

    // 1. Home disconnect -> Unavailable to away, maps empty.
    {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        assert!(handle_conversation_file_request(&mut st, 2, file_req(1, 100), t0));
        let _ = first_relayed_request_id(&mut st);
        on_node_disconnect(&mut st, "node-1");
        assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
        let chunks = drain_away_file_chunks(&mut st, 2);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].outcome, ConversationFileOutcome::Unavailable as i32);
    }

    // 2. Away disconnect -> cancel to home, maps empty.
    {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        assert!(handle_conversation_file_request(&mut st, 2, file_req(1, 100), t0));
        let relay_id = first_relayed_request_id(&mut st);
        on_client_disconnect(&mut st, 2, "away-dev", Vec::new());
        assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
        let home_msgs = drain_home_control(&mut st, 1);
        assert!(matches!(
            home_msgs.as_slice(),
            [EnvelopePayload::ConversationFileCancel(c)] if c.request_id == relay_id
        ));
    }

    // 3. Device revoke -> cancel to home, maps empty.
    {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        assert!(handle_conversation_file_request(&mut st, 2, file_req(1, 100), t0));
        let relay_id = first_relayed_request_id(&mut st);
        on_device_revoked(&mut st, "away-dev");
        assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
        let home_msgs = drain_home_control(&mut st, 1);
        assert!(home_msgs.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationFileCancel(c) if c.request_id == relay_id
        )));
    }

    // 4. Unsubscribe -> cancel to home, maps empty.
    {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        assert!(handle_conversation_file_request(&mut st, 2, file_req(1, 100), t0));
        let relay_id = first_relayed_request_id(&mut st);
        assert!(handle_conversation_unsubscribe(
            &mut st,
            2,
            ConversationUnsubscribe {
                node_id: "node-1".into(),
                panel_id: "panel-1".into(),
                subscriber_id: 0,
            },
            t0,
        ));
        assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
        let home_msgs = drain_home_control(&mut st, 1);
        assert!(home_msgs.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationFileCancel(c) if c.request_id == relay_id
        )));
    }

    // 5. Removed panel -> Unavailable to away + cancel to home, maps empty.
    {
        let (_dir, mut st, _np, _ap) = make_hub_state();
        assert!(handle_conversation_file_request(&mut st, 2, file_req(1, 100), t0));
        let relay_id = first_relayed_request_id(&mut st);
        st.panel_heads.remove(&("node-1".into(), "panel-1".into()));
        prune_conversation_state(&mut st);
        assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
        let chunks = drain_away_file_chunks(&mut st, 2);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].outcome, ConversationFileOutcome::Unavailable as i32);
        let home_msgs = drain_home_control(&mut st, 1);
        assert!(home_msgs.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationFileCancel(c) if c.request_id == relay_id
        )));
    }
}

#[test]
fn hub_conversation_file_reject_lane_overflow_closes_away_session() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let now = Instant::now();
    // 64 rejected requests that the away session never drains fill the bounded reject lane.
    for req_id in 1..=64u64 {
        let mut bad = file_req(req_id, 1024);
        bad.panel_id = "panel-unsubscribed".into();
        assert!(handle_conversation_file_request(&mut st, 2, bad, now));
    }
    // The 65th cannot be answered: the hub closes the session instead of dropping the answer.
    let mut bad = file_req(65, 1024);
    bad.panel_id = "panel-unsubscribed".into();
    assert!(!handle_conversation_file_request(&mut st, 2, bad, now));
    assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));
}

fn away_cancel(request_id: u64) -> ConversationFileCancel {
    ConversationFileCancel {
        node_id: "node-1".into(),
        panel_id: "panel-1".into(),
        request_id,
        subscriber_id: 0,
    }
}

#[test]
fn hub_conversation_file_last_chunk_waiting_for_writer_holds_the_slot() {
    let (_dir, mut st, _np, _ap) = make_hub_state();
    let t0 = Instant::now();

    assert!(handle_conversation_file_request(&mut st, 2, file_req(10, 100), t0));
    let relay_id = first_relayed_request_id(&mut st);
    assert!(handle_conversation_file_chunk(
        &mut st,
        Some("node-1"),
        hub_ok_chunk(relay_id, 0, vec![1, 2, 3, 4], true, 4),
        t0,
    ));
    // The transfer ended on the hub, but the writer did not take its last chunk yet.
    assert_eq!(st.conversations.files.active_counts(), (0, 0, 0));

    // A new request starts no transfer and does not replace that chunk.
    assert!(handle_conversation_file_request(&mut st, 2, file_req(11, 100), t0));
    assert!(drain_home_control(&mut st, 1).is_empty());
    let chunks = drain_away_file_chunks(&mut st, 2);
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0].request_id, 11);
    assert_eq!(chunks[0].outcome, ConversationFileOutcome::RateLimited as i32);
    assert_eq!(chunks[1].request_id, 10);
    assert_eq!(chunks[1].outcome, ConversationFileOutcome::Ok as i32);
    assert!(chunks[1].last);
    assert_eq!(chunks[1].data, vec![1, 2, 3, 4]);

    // After the writer took the chunk, the next request starts.
    assert!(handle_conversation_file_request(&mut st, 2, file_req(12, 100), t0));
    let relay_id = first_relayed_request_id(&mut st);
    assert!(handle_conversation_file_chunk(
        &mut st,
        Some("node-1"),
        hub_ok_chunk(relay_id, 0, vec![9], true, 1),
        t0,
    ));

    // A cancel for the ended transfer drops its waiting chunk and frees the slot.
    assert!(handle_conversation_file_cancel(&mut st, 2, &away_cancel(12)));
    assert!(drain_home_control(&mut st, 1).is_empty());
    assert!(drain_away_file_chunks(&mut st, 2).is_empty());
    assert!(handle_conversation_file_request(&mut st, 2, file_req(13, 100), t0));
    let _ = first_relayed_request_id(&mut st);
    assert!(drain_away_file_chunks(&mut st, 2).is_empty());
}
