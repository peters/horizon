use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use horizon_core::browser::manifest::recovery::{RecoveryQueue, RecoveryResult};
use horizon_core::browser::manifest::{self, AgentIdentity, BrowserCreateOutcome, ManifestWorkspace};
use horizon_core::browser::remote::CredentialReference;
use horizon_core::browser::remote_recovery::HeldRemoteAllocation;
use horizon_core::browser::{
    BackendKind, BrowserConfig, BrowserEvent, BrowserPanelState, RemoteAllocation, RemoteRecoveryStatus,
    RemoteSessionRequest, remote_slots,
};
use horizon_core::{Panel, PanelContent, PanelId, PanelKind, PanelOptions, browser_actor};

use super::poll_recovery;
use crate::app::HorizonApp;
use crate::app::browser_create_dispatch::{PublishCreateContext, publish_requested_create};
use crate::app::browser_create_lifecycle::{CreateStage, CreatedPanel, PendingBrowserCreate};
use crate::app::browser_recovery::{RemotePanelScope, read_remote_panel_scopes};
use crate::app::browser_remote_create::{plan_remote_create, tests as remote_create_tests};
use crate::app::browser_remote_slots::remote_holds;
use crate::app::browser_requests::ActorPanel;
use crate::app::test_support::test_app;

#[derive(Clone, Debug)]
struct StubRequest {
    method: String,
    path: String,
}

#[derive(Clone, Copy)]
enum StubDelete {
    Accept,
    RefuseThenGone,
}

fn read_stub_request(stream: &TcpStream) -> Option<StubRequest> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let trimmed = header.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body).ok()?;
    Some(StubRequest { method, path })
}

fn start_gated_remote_provider(
    session_id: &'static str,
    delete_behavior: StubDelete,
    gate: mpsc::Receiver<()>,
) -> (String, Arc<Mutex<Vec<StubRequest>>>, mpsc::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("stub provider");
    let endpoint = format!("http://{}/wd/hub", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (arrived_tx, arrived_rx) = mpsc::channel();
    let gate = Arc::new(Mutex::new(Some(gate)));
    let arrived = Arc::new(Mutex::new(Some(arrived_tx)));
    let deleted = Arc::new(AtomicBool::new(false));
    let recorded = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let recorded = Arc::clone(&recorded);
            let gate = Arc::clone(&gate);
            let arrived = Arc::clone(&arrived);
            let deleted = Arc::clone(&deleted);
            std::thread::spawn(move || {
                let Some(request) = read_stub_request(&stream) else {
                    return;
                };
                recorded.lock().expect("seen").push(request.clone());
                if request.method == "POST" && request.path == "/wd/hub/session" {
                    if let Some(tx) = arrived.lock().expect("arrived").take() {
                        let _ = tx.send(());
                    }
                    if let Some(waiter) = gate.lock().expect("gate").take()
                        && waiter.recv().is_err()
                    {
                        return;
                    }
                    let body = format!(
                        r#"{{"value":{{"sessionId":"{session_id}","capabilities":{{"browserName":"safari"}}}}}}"#
                    );
                    let _ = write!(
                        &stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    return;
                }
                if request.method == "DELETE" && request.path == format!("/wd/hub/session/{session_id}") {
                    deleted.store(true, Ordering::Release);
                    let (status, body) = match delete_behavior {
                        StubDelete::Accept => (200, r#"{"value":null}"#),
                        StubDelete::RefuseThenGone => (
                            500,
                            r#"{"value":{"error":"unknown error","message":"provider refused delete"}}"#,
                        ),
                    };
                    let _ = write!(
                        &stream,
                        "HTTP/1.1 {status} Stub\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    return;
                }
                if request.method == "GET" && request.path == format!("/wd/hub/session/{session_id}/url") {
                    let (status, body) = if deleted.load(Ordering::Acquire) {
                        (
                            404,
                            r#"{"value":{"error":"invalid session id","message":"session gone"}}"#,
                        )
                    } else {
                        (200, r#"{"value":"about:blank"}"#)
                    };
                    let _ = write!(
                        &stream,
                        "HTTP/1.1 {status} Stub\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
        }
    });
    (endpoint, seen, arrived_rx)
}

struct PendingRemoteFixture {
    actor: String,
    panel_local_id: String,
    request: manifest::BrowserCreateRequest,
    allocation: RemoteAllocation,
}

fn spawn_pending_remote_create(
    app: &mut HorizonApp,
    slots_root: &Path,
    endpoint: &str,
    allocation_timeout: Duration,
) -> PendingRemoteFixture {
    let workspace = app.board.create_workspace("remote-timeout");
    let workspace_local = app.board.workspace(workspace).expect("workspace").local_id.clone();
    let agent = app
        .board
        .create_panel(
            PanelOptions {
                command: Some("/bin/sh".into()),
                args: vec!["-c".into(), "exit 0".into()],
                kind: PanelKind::Codex,
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("agent");
    let actor = browser_actor(&app.board.panel(agent).expect("agent").local_id);

    let allocation = RemoteAllocation::default();
    let remote_request = RemoteSessionRequest {
        adapter: browserctl_core::remote::RemoteAdapterKind::Webdriver,
        recovery: allocation.clone(),
        endpoint: endpoint.to_string(),
        authorization: None,
        capabilities: serde_json::json!({"browserName": "safari"}),
        allocation_timeout,
        max_session: Duration::from_mins(30),
        idle_release: Duration::from_mins(3),
        label: "ios_phone".into(),
        provider: "fixture".into(),
        quota_key: "fixture-quota".into(),
        browser: BackendKind::SafariWebDriver,
        device: browserctl_core::remote::DeviceRequirement::default(),
        evidence: browserctl_core::DeviceEvidenceSource::Capabilities,
    };
    let lease = remote_slots::acquire_slot(slots_root, "fixture-quota", 1).expect("slot lease");
    app.browser_create_host.remote_allocations.insert(HeldRemoteAllocation {
        allocation: allocation.clone(),
        provider: "fixture".into(),
        workspace: workspace_local,
        owner: actor.clone(),
        lease: Some(lease),
    });

    let panel_local_id = format!("remote-panel-{}", allocation.reference());
    let browser =
        BrowserPanelState::start_remote(panel_local_id.clone(), &BrowserConfig::default(), None, remote_request)
            .expect("start remote");
    let panel_id = PanelId(900);
    let mut panel = Panel::from_content(
        panel_id,
        workspace,
        PanelKind::Browser,
        PanelContent::Browser(Box::new(browser)),
    );
    panel.local_id.clone_from(&panel_local_id);
    app.board.panels.push(panel);
    if let Some(ws) = app.board.workspaces.iter_mut().find(|w| w.id == workspace) {
        ws.add_panel(panel_id);
    }

    let mut request = manifest::BrowserCreateRequest::for_tests(&panel_local_id);
    request.actor.clone_from(&actor);
    request.host_instance = Some(manifest::host_instance().to_string());
    request.target = Some("ios_phone".into());
    request.deadline_at_millis = manifest::now_millis() - 1;
    app.browser_create_host.pending.push(PendingBrowserCreate {
        request: request.clone(),
        started_at: Instant::now(),
        stage: CreateStage::Starting,
        board: app.browser_create_host.io.board_fence(),
        panel: Some(CreatedPanel {
            local_id: panel_local_id.clone(),
            backend: BackendKind::SafariWebDriver,
            startup_orientation: None,
            ready_since: None,
            user_navigations_at_start: 0,
            manifest: None,
            manifest_read_at: None,
            manifest_reading: false,
        }),
        remote_credentials: None,
    });
    PendingRemoteFixture {
        actor,
        panel_local_id,
        request,
        allocation,
    }
}

fn query_recovery_queue(
    app: &mut HorizonApp,
    queue: &RecoveryQueue,
    actor: &str,
    reference: Option<String>,
) -> RecoveryResult {
    let identity = AgentIdentity::new(actor, Some(manifest::host_instance()));
    let id = queue.enqueue(identity, reference).expect("enqueue recovery");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        poll_recovery(app, queue);
        if let Some(result) = queue.take(identity, &id).expect("take recovery") {
            return result;
        }
        assert!(Instant::now() < deadline, "recovery request did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn visible_manifests_for_actor(app: &HorizonApp, actor: &str) -> Vec<String> {
    let identity = AgentIdentity::new(actor, Some(manifest::host_instance()));
    let dir = app.host_manifest_root().join("runtime").join("browser-manifests");
    manifest::list_panels_in(&dir)
        .into_iter()
        .filter(|panel_id| {
            manifest::read_at(&manifest::manifest_path_for_root(app.host_manifest_root(), panel_id))
                .is_some_and(|manifest| manifest.permits(identity))
        })
        .collect()
}

fn assert_pending_create_timeout_result(app: &HorizonApp, fixture: &PendingRemoteFixture, secret_session_id: &str) {
    let result = manifest::take_create_result(&fixture.request.request_id, &fixture.actor)
        .expect("take create result")
        .expect("create result published");
    match result.outcome {
        BrowserCreateOutcome::Failed { code, message } => {
            assert_eq!(code, "remote_allocation_pending");
            assert!(
                message.contains(fixture.allocation.reference()),
                "must carry safe reference: {message}"
            );
            assert!(
                message.contains("browser_remote_allocations"),
                "must give a next step without a panel: {message}"
            );
            assert!(!message.contains(secret_session_id));
        }
        other @ BrowserCreateOutcome::Ready { .. } => panic!("unexpected create outcome: {other:?}"),
    }
    assert!(
        app.board.panel_id_by_local_id(&fixture.panel_local_id).is_none(),
        "timed-out remote panel must be closed so no orphan panel remains"
    );
    assert!(
        visible_manifests_for_actor(app, &fixture.actor).is_empty(),
        "browser_list must expose no panel for the timed-out create"
    );
    assert_eq!(
        remote_holds(app, "fixture"),
        1,
        "local provider capacity stays held while the provider outcome is pending"
    );
}

#[test]
fn remote_create_timeout_closes_panel_reports_safe_reference_and_transitions_pending_to_identity_unavailable() {
    let (temp, mut app) = test_app();
    let slots = temp.path().join("slots");
    let queue = RecoveryQueue::new(temp.path().join("queue"));
    let (release_tx, release_rx) = mpsc::channel();
    let (endpoint, seen, arrived_rx) = start_gated_remote_provider("never-arrives", StubDelete::Accept, release_rx);

    let fixture = spawn_pending_remote_create(&mut app, &slots, &endpoint, Duration::from_millis(500));
    arrived_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("driver sent New Session");

    assert!(app.finish_pending_browser_creates());
    app.settle_browser_host_io();
    assert_pending_create_timeout_result(&app, &fixture, "never-arrives");

    let while_pending = query_recovery_queue(&mut app, &queue, &fixture.actor, None);
    assert!(while_pending.error.is_none());
    assert_eq!(while_pending.allocations.len(), 1);
    assert_eq!(while_pending.allocations[0].reference, fixture.allocation.reference());
    assert_eq!(while_pending.allocations[0].status, RemoteRecoveryStatus::Pending);
    assert!(
        !while_pending.allocations[0]
            .message
            .to_ascii_lowercase()
            .contains("close the panel first"),
        "pending allocation without a panel must not instruct closing a panel: {}",
        while_pending.allocations[0].message
    );
    assert!(matches!(
        remote_slots::acquire_slot(&slots, "fixture-quota", 1),
        Err(remote_slots::SlotError::Busy { .. })
    ));

    // Wait past the 500ms provider allocation_timeout; no identity arrives so capacity stays held.
    let deadline = Instant::now() + Duration::from_secs(5);
    let after_timeout = loop {
        let current = query_recovery_queue(
            &mut app,
            &queue,
            &fixture.actor,
            Some(fixture.allocation.reference().to_string()),
        );
        if current.allocations[0].status != RemoteRecoveryStatus::Pending {
            break current;
        }
        assert!(Instant::now() < deadline, "did not reach identity_unavailable");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(
        after_timeout.allocations[0].status,
        RemoteRecoveryStatus::IdentityUnavailable
    );
    let reconciled_again = query_recovery_queue(
        &mut app,
        &queue,
        &fixture.actor,
        Some(fixture.allocation.reference().to_string()),
    );
    assert_eq!(
        reconciled_again.allocations[0].status,
        RemoteRecoveryStatus::IdentityUnavailable
    );
    assert_eq!(remote_holds(&app, "fixture"), 1);
    assert!(
        matches!(
            remote_slots::acquire_slot(&slots, "fixture-quota", 1),
            Err(remote_slots::SlotError::Busy { .. })
        ),
        "capacity must remain held when no exact session identity arrived"
    );
    let posts = seen
        .lock()
        .expect("seen")
        .iter()
        .filter(|req| req.method == "POST" && req.path == "/wd/hub/session")
        .count();
    assert_eq!(posts, 1, "New Session must never be replayed");
    drop(release_tx);
    app.board.shutdown_terminal_panels();
}

#[test]
fn remote_create_timeout_with_late_session_response_releases_exact_session_and_frees_lease() {
    let (temp, mut app) = test_app();
    let slots = temp.path().join("slots");
    let queue = RecoveryQueue::new(temp.path().join("queue"));
    let (release_tx, release_rx) = mpsc::channel();
    let (endpoint, seen, arrived_rx) = start_gated_remote_provider("late-host-1", StubDelete::Accept, release_rx);

    let fixture = spawn_pending_remote_create(&mut app, &slots, &endpoint, Duration::from_secs(5));
    arrived_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("driver sent New Session");

    assert!(app.finish_pending_browser_creates());
    app.settle_browser_host_io();
    let _ = manifest::take_create_result(&fixture.request.request_id, &fixture.actor).expect("create result");
    assert!(app.board.panel_id_by_local_id(&fixture.panel_local_id).is_none());
    assert!(visible_manifests_for_actor(&app, &fixture.actor).is_empty());

    let pending = query_recovery_queue(&mut app, &queue, &fixture.actor, None);
    assert_eq!(pending.allocations[0].status, RemoteRecoveryStatus::Pending);

    // Deliver the late successful session response after create already timed out.
    release_tx.send(()).expect("deliver late response");
    let deadline = Instant::now() + Duration::from_secs(5);
    let after = loop {
        let current = query_recovery_queue(&mut app, &queue, &fixture.actor, None);
        if current.allocations[0].status == RemoteRecoveryStatus::Released {
            break current;
        }
        assert!(Instant::now() < deadline, "late session was not released");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(after.allocations[0].reference, fixture.allocation.reference());
    assert_eq!(
        remote_holds(&app, "fixture"),
        0,
        "confirmed release frees local provider hold count"
    );

    // Exact release frees the provider slot lease.
    let _free = (0..100)
        .find_map(|_| match remote_slots::acquire_slot(&slots, "fixture-quota", 1) {
            Ok(lease) => Some(lease),
            Err(remote_slots::SlotError::Busy { .. }) => {
                std::thread::sleep(Duration::from_millis(5));
                None
            }
            Err(error) => panic!("{error}"),
        })
        .expect("confirmed release must free the slot lease");

    let recorded = seen.lock().expect("seen").clone();
    assert_eq!(
        recorded
            .iter()
            .filter(|req| req.method == "POST" && req.path == "/wd/hub/session")
            .count(),
        1
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|req| req.method == "DELETE" && req.path == "/wd/hub/session/late-host-1")
            .count(),
        1,
        "exact late session must be deleted once: {recorded:?}"
    );
    app.board.shutdown_terminal_panels();
}

#[test]
fn remote_create_timeout_with_late_session_and_refused_delete_keeps_hold_until_exact_reconcile() {
    let (temp, mut app) = test_app();
    let slots = temp.path().join("slots");
    let queue = RecoveryQueue::new(temp.path().join("queue"));
    let (release_tx, release_rx) = mpsc::channel();
    let (endpoint, seen, arrived_rx) =
        start_gated_remote_provider("late-host-2", StubDelete::RefuseThenGone, release_rx);

    let fixture = spawn_pending_remote_create(&mut app, &slots, &endpoint, Duration::from_secs(5));
    arrived_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("driver sent New Session");

    assert!(app.finish_pending_browser_creates());
    app.settle_browser_host_io();
    let _ = manifest::take_create_result(&fixture.request.request_id, &fixture.actor).expect("create result");

    release_tx.send(()).expect("deliver late response");
    let deadline = Instant::now() + Duration::from_secs(5);
    let unresolved = loop {
        let current = query_recovery_queue(&mut app, &queue, &fixture.actor, None);
        if current.allocations[0].status == RemoteRecoveryStatus::Unresolved {
            break current;
        }
        assert!(Instant::now() < deadline, "did not reach unresolved: {current:?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(unresolved.allocations[0].reference, fixture.allocation.reference());
    assert_eq!(remote_holds(&app, "fixture"), 1);
    assert!(
        matches!(
            remote_slots::acquire_slot(&slots, "fixture-quota", 1),
            Err(remote_slots::SlotError::Busy { .. })
        ),
        "refused delete must keep the hold until exact reconciliation"
    );

    let reconciled = query_recovery_queue(
        &mut app,
        &queue,
        &fixture.actor,
        Some(fixture.allocation.reference().to_string()),
    );
    assert_eq!(reconciled.allocations[0].status, RemoteRecoveryStatus::Released);
    assert_eq!(remote_holds(&app, "fixture"), 0);
    let _free = (0..100)
        .find_map(|_| match remote_slots::acquire_slot(&slots, "fixture-quota", 1) {
            Ok(lease) => Some(lease),
            Err(remote_slots::SlotError::Busy { .. }) => {
                std::thread::sleep(Duration::from_millis(5));
                None
            }
            Err(error) => panic!("{error}"),
        })
        .expect("exact reconciliation frees the slot lease");
    let recorded = seen.lock().expect("seen").clone();
    assert!(
        recorded
            .iter()
            .any(|req| req.method == "GET" && req.path == "/wd/hub/session/late-host-2/url"),
        "reconcile must probe the exact session: {recorded:?}"
    );
    app.board.shutdown_terminal_panels();
}

#[test]
fn unpublished_startup_manifest_preserves_admitted_requester_on_timeout_and_publish_expiry() {
    let (_temp, mut app) = test_app();
    let workspace = app.board.create_workspace("startup-manifest");
    let workspace_local = app.board.workspace(workspace).expect("workspace").local_id.clone();
    let allocation = RemoteAllocation::default();
    app.browser_create_host.remote_allocations.insert(HeldRemoteAllocation {
        allocation: allocation.clone(),
        provider: "fixture".into(),
        workspace: workspace_local.clone(),
        owner: "horizon:agent-a".into(),
        lease: None,
    });

    // An unpublished startup manifest (`ownership_established == Some(false)`)
    // must not wipe the admitted requester when `close_panel` triggers a scope read.
    let unpublished = manifest::BrowserManifest {
        ownership_established: Some(false),
        owner: None,
        ..manifest::BrowserManifest::default()
    };
    let read = read_remote_panel_scopes(
        vec![RemotePanelScope {
            local_id: "remote-starting".into(),
            allocation: allocation.clone(),
            workspace: workspace_local.clone(),
        }],
        |_| Some(unpublished.clone()),
    );
    assert!(
        read.is_empty(),
        "unpublished startup manifest must leave admitted requester untouched"
    );
    app.apply_remote_recovery_scopes(read);
    assert_eq!(
        app.browser_create_host
            .remote_allocations
            .summaries(Some(("horizon:agent-a", &workspace_local)))
            .len(),
        1
    );

    // If the deadline expires right as `publish_requested_create` runs on the
    // coordination worker, it reports `remote_allocation_pending` with the safe reference.
    let mut request = manifest::BrowserCreateRequest::for_tests("remote-starting");
    request.actor = "horizon:agent-a".into();
    request.host_instance = Some(manifest::host_instance().to_string());
    request.target = Some("ios_phone".into());
    request.deadline_at_millis = manifest::now_millis() - 1;
    let ready = manifest::BrowserCreateResult::ready(
        &request,
        "remote-starting".into(),
        manifest::CreateNavigation::NotRequested,
        None,
        10,
    );
    let manifest_ws = ManifestWorkspace::new(
        manifest::host_instance(),
        &workspace_local,
        vec!["horizon:agent-a".into()],
    );
    let live = app.browser_create_host.io.live_fence();
    let published = publish_requested_create(&PublishCreateContext {
        live: &live,
        panel_local_id: "remote-starting",
        request: &request,
        workspace: &manifest_ws,
        backend: BackendKind::SafariWebDriver,
        orientation: None,
        remote_allocation_ref: Some(allocation.reference()),
        ready: &ready,
    });
    assert!(!published);
    let outcome = manifest::take_create_result(&request.request_id, &request.actor)
        .expect("read result")
        .expect("published failure")
        .outcome;
    match outcome {
        BrowserCreateOutcome::Failed { code, message } => {
            assert_eq!(code, "remote_allocation_pending");
            assert!(message.contains(allocation.reference()));
        }
        other @ BrowserCreateOutcome::Ready { .. } => panic!("unexpected ready result: {other:?}"),
    }

    // By contrast, a manifest whose ownership was established and later cleared
    // (`ownership_established == Some(true)`) still clears the record.
    allocation.mark_published();
    let cleared = manifest::BrowserManifest {
        ownership_established: Some(true),
        owner: None,
        ..manifest::BrowserManifest::default()
    };
    let read = read_remote_panel_scopes(
        vec![RemotePanelScope {
            local_id: "remote-starting".into(),
            allocation,
            workspace: workspace_local.clone(),
        }],
        |_| Some(cleared.clone()),
    );
    assert!(matches!(read.as_slice(), [(_, None)]));
    app.apply_remote_recovery_scopes(read);
    assert!(
        app.browser_create_host
            .remote_allocations
            .summaries(Some(("horizon:agent-a", &workspace_local)))
            .is_empty()
    );
}

#[test]
fn prelaunch_slot_lease_timeout_drops_lease_and_records_no_hold() {
    let (_temp, mut app) = test_app();
    app.template_config = remote_create_tests::config();
    let profile = app.template_config.browser.remote.providers["grid"].clone();
    app.remote_browser_credentials
        .set_session_value("grid", &profile, &CredentialReference::from("key"), b"tok-en")
        .expect("session value");
    let workspace = app.board.create_workspace("prelaunch-timeout");
    let agent = app
        .board
        .create_panel(
            PanelOptions {
                command: Some("/bin/sh".into()),
                args: vec!["-c".into(), "exit 0".into()],
                kind: PanelKind::Codex,
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("agent");
    let actor_name = browser_actor(&app.board.panel(agent).expect("agent").local_id);
    let actor = ActorPanel {
        panel_id: agent,
        workspace_id: workspace,
    };
    let (release_io, held_io) = mpsc::channel::<()>();
    app.browser_create_host.io.write(move || {
        let _ = held_io.recv();
    });

    let mut request = manifest::BrowserCreateRequest::for_tests("agent");
    request.actor.clone_from(&actor_name);
    request.host_instance = Some(manifest::host_instance().to_string());
    request.target = Some("ios_phone".into());
    request.deadline_at_millis = manifest::now_millis() + 60_000;
    let request_id = request.request_id.clone();
    let panels_before = app.board.panels.len();

    app.begin_remote_create(request, actor, Instant::now());
    assert_eq!(app.browser_create_host.pending[0].stage, CreateStage::Leasing);
    // Expire the create deadline while the slot lease waits on the worker.
    app.browser_create_host.pending[0].request.deadline_at_millis = manifest::now_millis() - 1;

    release_io.send(()).expect("release worker");
    app.settle_browser_host_io();

    assert!(app.browser_create_host.pending.is_empty());
    assert_eq!(app.board.panels.len(), panels_before, "no panel opens after deadline");
    assert!(
        app.browser_create_host.remote_allocations.summaries(None).is_empty(),
        "pre-launch timeout records no remote allocation hold"
    );
    let plan = plan_remote_create(
        &app.template_config.browser.remote,
        &app.remote_browser_credentials,
        None,
        "ios_phone",
    )
    .expect("plan");
    let _free = (0..100)
        .find_map(
            |_| match remote_slots::acquire_slot(app.session_store.home().root(), &plan.quota_key, 1) {
                Ok(lease) => Some(lease),
                Err(remote_slots::SlotError::Busy { .. }) => {
                    std::thread::sleep(Duration::from_millis(5));
                    None
                }
                Err(error) => panic!("{error}"),
            },
        )
        .expect("dropped pre-launch lease frees the provider slot");
    let outcome = manifest::take_create_result(&request_id, &actor_name)
        .expect("read result")
        .expect("create_timeout published")
        .outcome;
    assert!(matches!(
        outcome,
        BrowserCreateOutcome::Failed { ref code, .. } if code == "create_timeout"
    ));
    app.board.shutdown_terminal_panels();
}

#[test]
fn ready_remote_panel_shows_in_use_until_shutdown_clears_panel_availability() {
    let (_temp, mut app) = test_app();
    let workspace = app.board.create_workspace("live");
    let mut browser = BrowserPanelState::inert_remote("ios_phone", "fixture");
    let allocation = browser.remote_allocation().expect("allocation").clone();
    assert_eq!(allocation.status(), RemoteRecoveryStatus::Pending);
    assert!(
        !allocation.status().message().contains("close the panel first"),
        "before publication there is no panel to close"
    );

    // A stopped event clears panel availability even before the board removes the panel.
    allocation.set_panel_available(true);
    assert_eq!(allocation.status(), RemoteRecoveryStatus::InUse);
    browser.apply_remote_session_event_for_tests(horizon_core::browser::RemoteSessionEvent::Expired {
        label: "ios_phone".into(),
        reason: browserctl_core::RemoteExpiry::Idle,
    });
    assert_eq!(allocation.status(), RemoteRecoveryStatus::Pending);

    // Closing a live published panel also clears panel availability immediately.
    let browser = BrowserPanelState::inert_remote("ios_phone", "fixture");
    let allocation = browser.remote_allocation().expect("allocation").clone();
    let panel_id = PanelId(901);
    let panel = Panel::from_content(
        panel_id,
        workspace,
        PanelKind::Browser,
        PanelContent::Browser(Box::new(browser)),
    );
    app.board.panels.push(panel);
    if let Some(ws) = app.board.workspaces.iter_mut().find(|w| w.id == workspace) {
        ws.add_panel(panel_id);
    }

    allocation.set_panel_available(true);
    assert_eq!(allocation.status(), RemoteRecoveryStatus::InUse);
    assert!(allocation.status().message().contains("close the panel first"));

    app.close_panel(panel_id);
    assert_eq!(
        allocation.status(),
        RemoteRecoveryStatus::Pending,
        "closing the panel immediately clears the close instruction while teardown runs"
    );
    let _ = BrowserEvent::Stopped { code: None };
}
