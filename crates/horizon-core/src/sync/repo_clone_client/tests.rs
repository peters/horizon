use std::sync::atomic::AtomicUsize;

use horizon_sync_protocol::{
    EnvelopePayload, MAX_REPO_CLONE_ERROR_DETAIL_CHARS, MAX_REPO_SEARCH_RESULTS, RepoCloneEvent, RepoCloneProbeReply,
    RepoCloneRefusal, RepoCloneState, RepoSearchReply, RepoSearchRow as WireSearchRow, RepoSearchStatus,
    repo_clone_probe_error_reply, repo_clone_refused_event, repo_search_error_reply,
};

use super::validate::{validate_clone_event, validate_probe_reply, validate_search_reply};
use super::*;

fn wake_counter() -> (Arc<AtomicUsize>, RepoCloneWake) {
    let count = Arc::new(AtomicUsize::new(0));
    let cb_count = Arc::clone(&count);
    let wake: RepoCloneWake = Arc::new(move || {
        cb_count.fetch_add(1, Ordering::AcqRel);
    });
    (count, wake)
}

fn ok_search_reply(node_id: &str, request_id: u64) -> RepoSearchReply {
    RepoSearchReply {
        node_id: node_id.into(),
        request_id,
        status: RepoSearchStatus::Ok as i32,
        rows: vec![WireSearchRow {
            name_with_owner: "acme/parking-web".into(),
            description: "Parking web".into(),
            is_private: true,
            is_fork: false,
            local_path: "/home/user/github/parking-web".into(),
        }],
        truncated: false,
    }
}

fn ok_probe_reply(node_id: &str, request_id: u64, dest: &str) -> RepoCloneProbeReply {
    RepoCloneProbeReply {
        node_id: node_id.into(),
        request_id,
        outcome: horizon_sync_protocol::RepoCloneProbeOutcome::Ok as i32,
        host: "github.com".into(),
        name_with_owner: "acme/parking-web".into(),
        destination: dest.into(),
        destination_state: RepoCloneDestinationState::Free as i32,
    }
}

fn sample_clone_request(dest: &str) -> RepoCloneRequest {
    RepoCloneRequest {
        source: "https://github.com/acme/parking-web.git".into(),
        destination: dest.into(),
        workspace_name: "Parking Web".into(),
        color_idx: 2,
    }
}

fn clone_event(node_id: &str, request_id: u64, state: RepoCloneState) -> RepoCloneEvent {
    RepoCloneEvent {
        node_id: node_id.into(),
        request_id,
        state: state as i32,
        ..RepoCloneEvent::default()
    }
}

#[test]
fn sync_repo_clone_client_search_reply_supersede_timeout_and_wake() {
    let mut state = SubscriberRepoCloneState::default();
    let now = Instant::now();
    let (w1, wake1) = wake_counter();
    let (w2, wake2) = wake_counter();

    let (h1, cbs) = state.start_search("node-a", "park", now, DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT, Some(wake1));
    assert!(cbs.is_empty());
    assert_eq!(h1.request_id(), 1);
    let out1 = state.take_outbound(now).0.expect("outbound 1");
    assert!(matches!(out1, EnvelopePayload::RepoSearchRequest(r) if r.request_id == 1));

    // Unmatched node_id and request_id are dropped without resolving h1.
    assert!(state.on_search_reply(&ok_search_reply("node-other", 1), now).is_none());
    assert!(state.on_search_reply(&ok_search_reply("node-a", 99), now).is_none());
    assert!(h1.try_recv().is_none());

    // Newer search for the same node supersedes h1 immediately and can go out right away.
    let (h2, cbs) = state.start_search(
        "node-a",
        "parking",
        now + Duration::from_millis(10),
        DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT,
        Some(wake2),
    );
    fire_wakes(cbs);
    assert_eq!(h1.try_recv(), Some(Err(RepoSearchError::Superseded)));
    assert_eq!(w1.load(Ordering::Acquire), 1);
    assert_eq!(h2.request_id(), 2);

    // Late reply for h1 is dropped.
    assert!(state.on_search_reply(&ok_search_reply("node-a", 1), now).is_none());
    let out2 = state
        .take_outbound(now + Duration::from_millis(10))
        .0
        .expect("outbound 2");
    assert!(matches!(out2, EnvelopePayload::RepoSearchRequest(r) if r.request_id == 2));

    let done_wake = state.on_search_reply(&ok_search_reply("node-a", 2), now + Duration::from_millis(20));
    fire_wakes(done_wake);
    assert_eq!(w2.load(Ordering::Acquire), 1);
    let listing = h2.try_recv().expect("ready").expect("ok");
    assert_eq!(listing.rows.len(), 1);
    assert_eq!(listing.rows[0].name_with_owner, "acme/parking-web");
    assert_eq!(
        listing.rows[0].local_path.as_deref(),
        Some("/home/user/github/parking-web")
    );

    // Timeout resolves TimedOut and drops late reply.
    let (h3, _) = state.start_search("node-a", "slow", now, DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT, None);
    let _ = state.take_outbound(now);
    let expired = now + DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT;
    let _ = state.sweep_timeouts(expired);
    assert_eq!(h3.try_recv(), Some(Err(RepoSearchError::TimedOut)));
    assert!(
        state
            .on_search_reply(&ok_search_reply("node-a", h3.request_id()), expired)
            .is_none()
    );

    // Disconnect resolves open search with HomeOffline.
    let (h4, _) = state.start_search("node-a", "offline", expired, DEFAULT_REPO_SEARCH_CLIENT_TIMEOUT, None);
    let _ = state.on_disconnected();
    assert_eq!(h4.try_recv(), Some(Err(RepoSearchError::HomeOffline)));
}

#[test]
fn sync_repo_clone_client_probe_reply_supersede_timeout_and_disconnect() {
    let mut state = SubscriberRepoCloneState::default();
    let now = Instant::now();
    let (w1, wake1) = wake_counter();

    let (h1, _) = state.start_probe(
        "node-a",
        "acme/parking-web",
        None,
        now,
        DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT,
        Some(wake1),
    );
    let _ = state.take_outbound(now);

    let (h2, cbs) = state.start_probe(
        "node-a",
        "acme/parking-web",
        Some("/home/user/github/parking-web"),
        now + Duration::from_millis(5),
        DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT,
        None,
    );
    fire_wakes(cbs);
    assert_eq!(h1.try_recv(), Some(Err(RepoCloneProbeError::Superseded)));
    assert_eq!(w1.load(Ordering::Acquire), 1);

    let out = state
        .take_outbound(now + Duration::from_millis(5))
        .0
        .expect("probe out");
    assert!(matches!(out, EnvelopePayload::RepoCloneProbeRequest(r) if r.request_id == h2.request_id()));

    let _ = state.on_probe_reply(
        &ok_probe_reply("node-a", h2.request_id(), "/home/user/github/parking-web"),
        now + Duration::from_millis(10),
    );
    let probe = h2.try_recv().expect("ready").expect("ok");
    assert_eq!(probe.host, "github.com");
    assert_eq!(probe.destination_state, RepoCloneDestinationState::Free);

    // Timeout and disconnect.
    let (h3, _) = state.start_probe(
        "node-a",
        "acme/a",
        None,
        now,
        DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT,
        None,
    );
    let _ = state.sweep_timeouts(now + DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT);
    assert_eq!(h3.try_recv(), Some(Err(RepoCloneProbeError::TimedOut)));

    let (h4, _) = state.start_probe(
        "node-a",
        "acme/b",
        None,
        now,
        DEFAULT_REPO_CLONE_PROBE_CLIENT_TIMEOUT,
        None,
    );
    let _ = state.on_disconnected();
    assert_eq!(h4.try_recv(), Some(Err(RepoCloneProbeError::HomeOffline)));
}

#[test]
fn sync_repo_clone_client_clone_coalesces_progress_bounds_one_active_and_cancels() {
    let mut state = SubscriberRepoCloneState::default();
    let now = Instant::now();
    let (wakes, wake) = wake_counter();

    let (h1, _) = state.start_clone(
        "node-a",
        sample_clone_request("/home/user/github/parking-web"),
        Some(wake),
    );
    assert_eq!(h1.request_id(), 1);

    // Second clone while first is active immediately resolves Busy without sending.
    let (h_busy, _) = state.start_clone("node-a", sample_clone_request("/home/user/github/other"), None);
    assert_eq!(h_busy.request_id(), 0);
    assert_eq!(
        h_busy.try_next(),
        Some(RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::Busy,
            destination_state: None,
        })
    );

    let out = state.take_outbound(now).0.expect("clone start");
    assert!(matches!(out, EnvelopePayload::RepoCloneStart(s) if s.request_id == 1));
    assert!(state.take_outbound(now).0.is_none());

    let mut started = clone_event("node-a", 1, RepoCloneState::Started);
    started.destination = "/home/user/github/parking-web".into();
    fire_wakes(state.on_clone_event(&started));

    // Coalesce multiple progress updates so only the newest is queued.
    for pct in [10u32, 42, 85] {
        let mut prog = clone_event("node-a", 1, RepoCloneState::Progress);
        prog.phase = RepoClonePhase::ReceivingObjects as i32;
        prog.percent = Some(pct);
        fire_wakes(state.on_clone_event(&prog));
    }
    assert_eq!(
        h1.try_next(),
        Some(RepoCloneJobEvent::Started {
            destination: "/home/user/github/parking-web".into(),
        })
    );
    assert_eq!(
        h1.try_next(),
        Some(RepoCloneJobEvent::Progress {
            phase: Some(RepoClonePhase::ReceivingObjects),
            percent: Some(85),
            stalled: false,
        })
    );
    assert!(h1.try_next().is_none());
    assert!(wakes.load(Ordering::Acquire) >= 2);

    // Cancel queues RepoCloneCancel for a sent start.
    assert!(state.cancel_clone("node-a", 1).is_none());
    let cancel_out = state.take_outbound(now).0.expect("cancel frame");
    assert!(matches!(cancel_out, EnvelopePayload::RepoCloneCancel(c) if c.request_id == 1));

    let done = clone_event("node-a", 1, RepoCloneState::Cancelled);
    fire_wakes(state.on_clone_event(&done));
    assert_eq!(h1.try_next(), Some(RepoCloneJobEvent::Cancelled));
    assert!(h1.is_terminal());

    // Local cancel of an unsent RepoCloneStart resolves Cancelled without queueing any wire frame.
    let (h2, _) = state.start_clone("node-a", sample_clone_request("/home/user/github/second"), None);
    let _ = state.cancel_clone("node-a", h2.request_id());
    assert_eq!(h2.try_next(), Some(RepoCloneJobEvent::Cancelled));
    assert!(state.take_outbound(now).0.is_none());
}

#[test]
fn sync_repo_clone_client_keeps_an_unsent_cancel_across_a_disconnect() {
    let mut state = SubscriberRepoCloneState::default();
    let now = Instant::now();
    let (job, _) = state.start_clone("node-a", sample_clone_request("/home/user/github/live"), None);
    assert!(matches!(
        state.take_outbound(now).0,
        Some(EnvelopePayload::RepoCloneStart(_))
    ));

    // The cancel is queued, and the connection drops before it goes out.
    job.cancel();
    let _ = state.cancel_clone(job.node_id(), job.request_id());
    let _ = state.on_disconnected();
    let _ = state.on_connected();

    let Some(EnvelopePayload::RepoCloneCancel(cancel)) = state.take_outbound(now).0 else {
        panic!("the cancel must go out after the reconnect");
    };
    assert_eq!(cancel.request_id, job.request_id());
    assert_eq!(cancel.node_id, "node-a");
    assert!(state.take_outbound(now).0.is_none());
}

#[test]
fn sync_repo_clone_client_disconnect_keeps_clone_emits_connection_lost_once_and_sets_needs_probe() {
    let mut state = SubscriberRepoCloneState::default();
    let now = Instant::now();
    let (wakes, wake) = wake_counter();

    // Unsent clone fails immediately with HomeOffline on disconnect.
    let (unsent, _) = state.start_clone("node-a", sample_clone_request("/home/user/github/unsent"), None);
    let _ = state.on_disconnected();
    assert_eq!(
        unsent.try_next(),
        Some(RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::HomeOffline,
            destination_state: None,
        })
    );

    // Sent clone stays alive across disconnect, emits ConnectionLost once, and marks needs_probe on reconnect.
    let (h1, _) = state.start_clone("node-a", sample_clone_request("/home/user/github/live"), Some(wake));
    assert!(state.take_outbound(now).0.is_some());
    assert!(!h1.needs_probe());

    fire_wakes(state.on_disconnected());
    assert_eq!(h1.try_next(), Some(RepoCloneJobEvent::ConnectionLost));
    assert!(!h1.is_terminal());
    assert!(!h1.needs_probe());

    // Reconnect sets needs_probe without duplicating ConnectionLost.
    fire_wakes(state.on_connected());
    assert!(h1.try_next().is_none());
    assert!(h1.needs_probe());
    assert_eq!(wakes.load(Ordering::Acquire), 2);

    // If the hub still relays a terminal event after reconnect, it is delivered and clears needs_probe.
    let mut done = clone_event("node-a", h1.request_id(), RepoCloneState::Done);
    done.destination = "/home/user/github/live".into();
    done.workspace_id = "ws-9".into();
    fire_wakes(state.on_clone_event(&done));
    assert!(!h1.needs_probe());
    assert_eq!(
        h1.try_next(),
        Some(RepoCloneJobEvent::Done {
            destination: "/home/user/github/live".into(),
            workspace_id: Some("ws-9".into()),
        })
    );
}

#[test]
fn sync_repo_clone_client_rejects_malformed_untrusted_replies_and_sanitizes_detail() {
    // Search: too many rows, invalid name_with_owner, relative local_path, non-Ok with rows.
    let mut too_many = ok_search_reply("node-a", 1);
    too_many.rows = (0..=MAX_REPO_SEARCH_RESULTS)
        .map(|idx| WireSearchRow {
            name_with_owner: format!("acme/repo-{idx}"),
            description: String::new(),
            is_private: false,
            is_fork: false,
            local_path: String::new(),
        })
        .collect();
    assert_eq!(validate_search_reply(&too_many), Err(RepoSearchError::Invalid));

    let mut bad_owner = ok_search_reply("node-a", 1);
    bad_owner.rows[0].name_with_owner = "../escape".into();
    assert_eq!(validate_search_reply(&bad_owner), Err(RepoSearchError::Invalid));

    let mut bad_path = ok_search_reply("node-a", 1);
    bad_path.rows[0].local_path = "relative/path".into();
    assert_eq!(validate_search_reply(&bad_path), Err(RepoSearchError::Invalid));

    let mut err_with_rows = repo_search_error_reply("node-a", 1, RepoSearchStatus::Loading);
    err_with_rows.truncated = true;
    assert_eq!(validate_search_reply(&err_with_rows), Err(RepoSearchError::Invalid));

    // Probe: bad host, unspecified destination_state, non-Ok with destination.
    let mut bad_host = ok_probe_reply("node-a", 2, "/home/user/repo");
    bad_host.host = "not a host".into();
    assert_eq!(validate_probe_reply(&bad_host), Err(RepoCloneProbeError::Invalid));

    let mut bad_dest_state = ok_probe_reply("node-a", 2, "/home/user/repo");
    bad_dest_state.destination_state = RepoCloneDestinationState::Unspecified as i32;
    assert_eq!(validate_probe_reply(&bad_dest_state), Err(RepoCloneProbeError::Invalid));

    let mut err_probe =
        repo_clone_probe_error_reply("node-a", 2, horizon_sync_protocol::RepoCloneProbeOutcome::Unavailable);
    err_probe.host = "github.com".into();
    assert_eq!(validate_probe_reply(&err_probe), Err(RepoCloneProbeError::Invalid));

    // Clone events: percent > 100, Failed(Other) sanitizes multiline > 200 chars, Destination without state.
    let mut bad_pct = clone_event("node-a", 3, RepoCloneState::Progress);
    bad_pct.phase = RepoClonePhase::ReceivingObjects as i32;
    bad_pct.percent = Some(101);
    assert_eq!(
        validate_clone_event(&bad_pct),
        RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::Invalid,
            destination_state: None,
        }
    );

    let mut failed = clone_event("node-a", 3, RepoCloneState::Failed);
    failed.error = RepoCloneErrorKind::Other as i32;
    failed.error_detail = format!("line1\nline2\t{}", "x".repeat(300));
    let mapped = validate_clone_event(&failed);
    let RepoCloneJobEvent::Failed { error, detail } = mapped else {
        panic!("expected Failed, got {mapped:?}");
    };
    assert_eq!(error, RepoCloneErrorKind::Other);
    let detail = detail.expect("sanitized detail");
    assert!(!detail.contains('\n'));
    assert!(!detail.contains('\t'));
    assert!(detail.chars().count() <= MAX_REPO_CLONE_ERROR_DETAIL_CHARS);

    let bad_refused = repo_clone_refused_event(
        "node-a",
        3,
        RepoCloneRefusal::Destination,
        RepoCloneDestinationState::Unspecified,
        "",
    );
    assert_eq!(
        validate_clone_event(&bad_refused),
        RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::Invalid,
            destination_state: None,
        }
    );
}
