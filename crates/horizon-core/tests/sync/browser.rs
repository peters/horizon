use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_core::BrowserHostConfig;
use horizon_core::browser::{BrowserCommand, BrowserPanelState, FrameSlot};
use horizon_core::sync::{
    SyncBrowserAction, SyncBrowserActionKind, SyncBrowserFrameFormat, SyncBrowserHandle, SyncBrowserHostRef,
    SyncBrowserPanelMeta, SyncBrowserWatchTarget, SyncDeviceRole, SyncInputOutcome, SyncNodeCatalog,
    SyncPanelRegistration, SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth,
    SyncSubscriberConfig, SyncWorkspaceSummary, match_local_browser_host_ref,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use tempfile::TempDir;

fn solid_rgb(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let pixels = (width as usize) * (height as usize);
    let mut rgb = Vec::with_capacity(pixels * 3);
    for _ in 0..pixels {
        rgb.extend_from_slice(&color);
    }
    rgb
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    pred()
}

fn fast_pub_cfg(url: &str, token: &str) -> SyncPublisherConfig {
    let mut cfg = SyncPublisherConfig::new(url, token, "dev-node-a", "node-a", "Studio");
    cfg.poll_interval = Duration::from_millis(15);
    cfg.reconnect_min = Duration::from_millis(100);
    cfg
}

fn fast_sub_cfg(
    url: &str,
    token: &str,
    db: std::path::PathBuf,
    dev: &str,
    role: SyncDeviceRole,
) -> SyncSubscriberConfig {
    let mut cfg = SyncSubscriberConfig::new(url, SyncSubscriberAuth::bearer(token), db, dev, dev, role);
    cfg.poll_interval = Duration::from_millis(15);
    cfg.reconnect_min = Duration::from_millis(100);
    cfg
}

fn browser_catalog(slot: Arc<FrameSlot>, received: Arc<Mutex<Vec<SyncBrowserAction>>>) -> SyncNodeCatalog {
    let handle = SyncBrowserHandle::new(
        slot,
        Arc::new(|| true),
        Arc::new(move |act| {
            received.lock().expect("lock").push(act);
            true
        }),
    );
    let meta = SyncBrowserPanelMeta {
        url: "https://example.com/dashboard".into(),
        page_title: "Dashboard".into(),
        loading: false,
        viewport_width: 640,
        viewport_height: 360,
        can_go_back: false,
        can_go_forward: false,
        browser_host_ref: None,
        engine: 0,
        available_engines: Vec::new(),
        viewport_control: 0,
        handoff: None,
    };
    let ws = SyncWorkspaceSummary {
        workspace_id: "ws-1".into(),
        name: "Work".into(),
        ..Default::default()
    };
    let reg = SyncPanelRegistration::new_browser("br-1", "ws-1", "Browser", meta, handle);
    SyncNodeCatalog {
        workspaces: vec![ws],
        panels: vec![reg],
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    }
}

struct BrowserSyncFixture {
    _tmp: TempDir,
    hub: horizon_hub::HubHandle,
    tok_pub: zeroize::Zeroizing<String>,
    pub_slot: Arc<FrameSlot>,
    received_actions: Arc<Mutex<Vec<SyncBrowserAction>>>,
    publisher: SyncPublisher,
    sub_full: SyncSubscriber,
    sub_view: SyncSubscriber,
}

fn setup_browser_sync_fixture() -> BrowserSyncFixture {
    let tmp = TempDir::new().expect("tmp");
    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&hub_cfg).expect("hub");
    let now = unix_now_ms();
    let (tok_pub, tok_full, tok_view) = hub.with_store(|s| {
        (
            s.issue_device("dev-node-a", "Studio", SyncDeviceRole::Full, "node-a", now)
                .expect("pub")
                .bearer_token,
            s.issue_device("dev-full", "Laptop", SyncDeviceRole::Full, "", now)
                .expect("full")
                .bearer_token,
            s.issue_device("dev-view", "Tablet", SyncDeviceRole::ViewAndApprove, "", now)
                .expect("view")
                .bearer_token,
        )
    });

    let url = format!("ws://{}/sync", hub.local_addr());
    let pub_slot = Arc::new(FrameSlot::new());
    let received_actions = Arc::new(Mutex::new(Vec::new()));
    let _ = pub_slot.store_rgb(640, 360, solid_rgb(640, 360, [220, 40, 40]));

    let publisher = SyncPublisher::start(fast_pub_cfg(&url, &tok_pub)).expect("pub");
    publisher.set_catalog(browser_catalog(Arc::clone(&pub_slot), Arc::clone(&received_actions)));

    let sub_full = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_full,
        tmp.path().join("sub-full.sqlite"),
        "dev-full",
        SyncDeviceRole::Full,
    ))
    .expect("sub_full");
    let sub_view = SyncSubscriber::start(fast_sub_cfg(
        &url,
        &tok_view,
        tmp.path().join("sub-view.sqlite"),
        "dev-view",
        SyncDeviceRole::ViewAndApprove,
    ))
    .expect("sub_view");

    assert!(wait_until(Duration::from_secs(3), || {
        sub_full.board_summary().is_some_and(|b| {
            b.panels
                .iter()
                .any(|p| p.panel_id == "br-1" && p.browser_meta.is_some())
        })
    }));

    BrowserSyncFixture {
        _tmp: tmp,
        hub,
        tok_pub,
        pub_slot,
        received_actions,
        publisher,
        sub_full,
        sub_view,
    }
}

#[test]
fn browser_frames_stream_strictly_on_demand_and_actions_respect_role() {
    let BrowserSyncFixture {
        _tmp,
        hub,
        tok_pub: _,
        pub_slot,
        received_actions,
        mut publisher,
        mut sub_full,
        mut sub_view,
    } = setup_browser_sync_fixture();

    // Zero active watchers -> hub holds 0 browser frame bytes!
    std::thread::sleep(Duration::from_millis(160));
    assert_eq!(hub.browser_frame_cache_bytes(), 0);

    // Attach synced mirror BrowserPanelState on sub_full and activate BrowserWatch
    let (mut mirror_panel, mirror_handle) = BrowserPanelState::synced_mirror("m-br-1", None, SyncDeviceRole::Full);
    sub_full.attach_browser_mirror("node-a", "br-1", &mirror_handle);
    assert!(mirror_panel.drain_events().had_output);
    assert_eq!(mirror_panel.display_url(), "https://example.com/dashboard");

    sub_full.set_browser_watches(vec![SyncBrowserWatchTarget {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        max_width: 320,
        max_height: 240,
        max_fps: 10,
        quality: 75,
        preferred_format: SyncBrowserFrameFormat::Jpeg as i32,
        key_frame_epoch: 0,
    }]);

    // Publisher encodes & downscales off UI thread -> hub -> subscriber decodes into mirror FrameSlot
    assert!(wait_until(Duration::from_secs(4), || {
        mirror_panel.frame_slot.latest().is_some()
    }));
    let first = mirror_panel.frame_slot.latest().expect("first frame");
    assert_eq!((first.width, first.height), (320, 180));
    let first_seq = first.seq;

    // Storing identical pixels should be skipped by content hash
    let _ = pub_slot.store_rgb(640, 360, solid_rgb(640, 360, [220, 40, 40]));
    std::thread::sleep(Duration::from_millis(180));
    assert_eq!(mirror_panel.frame_slot.latest().expect("still first").seq, first_seq);

    // Storing changed pixels delivers a newer frame
    let _ = pub_slot.store_rgb(640, 360, solid_rgb(640, 360, [40, 200, 80]));
    assert!(wait_until(Duration::from_secs(3), || {
        mirror_panel.frame_slot.latest().is_some_and(|f| f.seq > first_seq)
    }));

    // Full peer dispatches BrowserCommand::Navigate -> arrives as BrowserAction on publisher
    assert!(mirror_panel.try_send(BrowserCommand::Navigate("https://example.com/next".into())));
    assert!(wait_until(Duration::from_secs(3), || {
        received_actions.lock().expect("lock").iter().any(|a| {
            matches!(
                a.action.as_ref(),
                Some(SyncBrowserActionKind::NavigateUrl(u)) if u == "https://example.com/next"
            )
        })
    }));

    // ViewAndApprove peer cannot send BrowserAction: mirror rejects locally without staging,
    // and direct enqueue_input also fails with RoleDenied.
    let (view_panel, view_handle) = BrowserPanelState::synced_mirror("m-br-view", None, SyncDeviceRole::ViewAndApprove);
    sub_view.attach_browser_mirror("node-a", "br-1", &view_handle);
    assert!(!view_panel.try_send(BrowserCommand::Reload));
    assert!(sub_view.input_records().is_empty());
    assert!(
        sub_view
            .enqueue_input(
                "node-a",
                "br-1",
                horizon_sync_protocol::ClientInputPayload::BrowserAction(SyncBrowserAction {
                    action: Some(SyncBrowserActionKind::Reload(true)),
                }),
                2_000,
            )
            .is_err()
    );
    assert!(sub_view.last_input_error().is_some());
    assert!(
        sub_full
            .input_records()
            .iter()
            .all(|r| r.outcome != Some(SyncInputOutcome::RoleDenied))
    );

    assert!(sub_full.shutdown(Duration::from_secs(2)));
    assert!(sub_view.shutdown(Duration::from_secs(2)));
    assert!(publisher.shutdown(Duration::from_secs(2)));
}

#[test]
fn sync_browser_handoff_round_trips_without_a_frame_or_page_change() {
    let mut fixture = setup_browser_sync_fixture();
    let (mut full, link) = BrowserPanelState::synced_mirror("full", None, SyncDeviceRole::Full);
    let (mut view, read_only) = BrowserPanelState::synced_mirror("view", None, SyncDeviceRole::ViewAndApprove);
    fixture.sub_full.attach_browser_mirror("node-a", "br-1", &link);
    fixture.sub_view.attach_browser_mirror("node-a", "br-1", &read_only);
    let publish = |token: Option<u64>| {
        let mut catalog = browser_catalog(Arc::clone(&fixture.pub_slot), Arc::clone(&fixture.received_actions));
        let meta = catalog.panels[0].summary.browser_meta.as_mut().expect("browser");
        meta.handoff = token.map(|token| horizon_sync_protocol::BrowserHandoff { token, failed: false });
        fixture.publisher.set_catalog(catalog);
    };
    publish(Some(91));
    assert!(wait_until(Duration::from_secs(4), || {
        full.drain_events();
        view.drain_events();
        full.handoff_token() == 91 && view.handoff_token() == 91
    }));
    view.hand_back();
    assert_eq!(fixture.sub_view.input_records(), []);
    assert!(
        !full.try_send(BrowserCommand::HandoffDone),
        "bare hand-back has no request identity"
    );
    full.hand_back();
    assert!(wait_until(Duration::from_secs(4), || {
        fixture
            .received_actions
            .lock()
            .expect("actions")
            .iter()
            .any(|a| matches!(a.action, Some(SyncBrowserActionKind::HandBack(91))))
    }));
    assert_eq!(full.handoff_token(), 91);
    publish(None);
    assert!(wait_until(Duration::from_secs(4), || {
        full.drain_events();
        view.drain_events();
        full.handoff_reason.is_none() && view.handoff_reason.is_none()
    }));
    assert!(full.frame_slot.latest().is_none());
    assert!(fixture.sub_full.shutdown(Duration::from_secs(2)));
    assert!(fixture.sub_view.shutdown(Duration::from_secs(2)));
    assert!(fixture.publisher.shutdown(Duration::from_secs(2)));
}

#[test]
fn browser_host_ref_matches_only_exact_local_config() {
    let local = BrowserHostConfig {
        ssh_target: Some("peters@browser-vm".into()),
        profile: Some("work".into()),
    };
    let matching = SyncBrowserHostRef {
        ssh_target: "peters@browser-vm".into(),
        profile: "work".into(),
        page_id: "page-1".into(),
    };
    let backend = match_local_browser_host_ref(Some(&local), &matching).expect("exact match");
    assert_eq!(backend.ssh_target(), "peters@browser-vm");
    assert_eq!(backend.profile(), Some("work"));

    // Different host, different profile, or unset local config must NEVER match
    let evil_host = SyncBrowserHostRef {
        ssh_target: "attacker@evil.example".into(),
        profile: "work".into(),
        page_id: "page-1".into(),
    };
    let other_profile = SyncBrowserHostRef {
        ssh_target: "peters@browser-vm".into(),
        profile: "personal".into(),
        page_id: "page-1".into(),
    };
    assert!(match_local_browser_host_ref(Some(&local), &evil_host).is_none());
    assert!(match_local_browser_host_ref(Some(&local), &other_profile).is_none());
    assert!(match_local_browser_host_ref(None, &matching).is_none());
}

#[test]
fn mouse_move_preserves_held_buttons_across_wire_roundtrip() {
    use horizon_core::browser::{BrowserInput, BrowserModifiers};
    use horizon_core::sync::{browser_action_to_commands, browser_command_to_action};
    use horizon_sync_protocol::{
        ClientInput, ClientInputPayload, EnvelopePayload, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
    };

    for held in [0u32, 1, 2, 4] {
        let cmd = BrowserCommand::Input(BrowserInput::MouseMove {
            x: 320.0,
            y: 180.0,
            buttons: held,
            modifiers: BrowserModifiers::none(),
        });
        let action = browser_command_to_action(&cmd, (640, 360)).expect("action");
        let wire = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::ClientInput(ClientInput {
                device_id: "dev-1".into(),
                input_seq: 1,
                target_node_id: "node-a".into(),
                target_panel_id: "br-1".into(),
                created_at_ms: 1_000,
                ttl_ms: 2_000,
                payload: Some(ClientInputPayload::BrowserAction(action)),
                ..ClientInput::default()
            })),
        })
        .expect("encode");
        let decoded = decode_and_sanitize_envelope(&wire).expect("decode");
        let Some(EnvelopePayload::ClientInput(ci)) = decoded.payload else {
            panic!("expected ClientInput");
        };
        let Some(ClientInputPayload::BrowserAction(act)) = ci.payload else {
            panic!("expected BrowserAction");
        };
        let cmds = browser_action_to_commands(&act, (640, 360));
        assert!(
            matches!(
                cmds.as_slice(),
                [BrowserCommand::Input(BrowserInput::MouseMove { buttons, .. })] if *buttons == held
            ),
            "expected buttons={held}, got {cmds:?}"
        );
    }
}

#[test]
fn key_down_preserves_shifted_text_across_wire_roundtrip() {
    use horizon_core::browser::{BrowserInput, BrowserKey, BrowserModifiers};
    use horizon_core::sync::{browser_action_to_commands, browser_command_to_action};
    use horizon_sync_protocol::{
        ClientInput, ClientInputPayload, EnvelopePayload, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope,
    };

    let shift = BrowserModifiers {
        shift: true,
        ctrl: false,
        alt: false,
        meta: false,
    };
    for (ch, expected) in [('a', "A"), ('1', "!")] {
        let cmd = BrowserCommand::Input(BrowserInput::KeyDown {
            physical_key: Some(BrowserKey::Char(ch)),
            key: BrowserKey::Char(ch),
            text: Some(expected.into()),
            modifiers: shift,
            repeat: false,
            edit_command: None,
        });
        let action = browser_command_to_action(&cmd, (640, 360)).expect("action");
        let wire = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::ClientInput(ClientInput {
                device_id: "dev-1".into(),
                input_seq: 1,
                target_node_id: "node-a".into(),
                target_panel_id: "br-1".into(),
                created_at_ms: 1_000,
                ttl_ms: 2_000,
                payload: Some(ClientInputPayload::BrowserAction(action)),
                ..ClientInput::default()
            })),
        })
        .expect("encode");
        let decoded = decode_and_sanitize_envelope(&wire).expect("decode");
        let Some(EnvelopePayload::ClientInput(ci)) = decoded.payload else {
            panic!("expected ClientInput");
        };
        let Some(ClientInputPayload::BrowserAction(act)) = ci.payload else {
            panic!("expected BrowserAction");
        };
        let cmds = browser_action_to_commands(&act, (640, 360));
        assert!(
            matches!(
                cmds.as_slice(),
                [BrowserCommand::Input(BrowserInput::KeyDown { text: Some(t), modifiers, .. })]
                    if t == expected && modifiers.shift
            ),
            "expected shifted text {expected:?}, got {cmds:?}"
        );
    }
}

fn catalog_with_handoff(
    slot: Arc<FrameSlot>,
    received: Arc<Mutex<Vec<SyncBrowserAction>>>,
    token: u64,
) -> SyncNodeCatalog {
    let mut catalog = browser_catalog(slot, received);
    catalog.panels[0]
        .summary
        .browser_meta
        .as_mut()
        .expect("browser meta")
        .handoff = Some(horizon_sync_protocol::BrowserHandoff { token, failed: false });
    catalog
}

fn assert_mirror_recovers_actions(
    mirror_panel: &mut BrowserPanelState,
    restored_actions: &Arc<Mutex<Vec<SyncBrowserAction>>>,
    token: u64,
) {
    use horizon_core::browser::{BrowserInput, BrowserModifiers};

    assert!(mirror_panel.try_send(BrowserCommand::Input(BrowserInput::Wheel {
        x: 160.0,
        y: 120.0,
        delta_x: 0.0,
        delta_y: 240.0,
        modifiers: BrowserModifiers::none(),
    })));
    assert!(mirror_panel.try_send(BrowserCommand::Reload));
    mirror_panel.hand_back();

    assert!(wait_until(Duration::from_secs(4), || {
        let log = restored_actions.lock().expect("restored actions");
        let saw_wheel = log
            .iter()
            .any(|a| matches!(a.action, Some(SyncBrowserActionKind::Wheel(_))));
        let saw_reload = log
            .iter()
            .any(|a| matches!(a.action, Some(SyncBrowserActionKind::Reload(true))));
        let saw_hand_back = log
            .iter()
            .any(|a| matches!(a.action, Some(SyncBrowserActionKind::HandBack(t)) if t == token));
        saw_wheel && saw_reload && saw_hand_back
    }));
}

fn assert_mirror_offline_blocks_actions(mirror_panel: &mut BrowserPanelState, pre_restart_seq: u64) {
    assert_eq!(
        mirror_panel.sync_mirror_home_page_size().and_then(|h| h.run_id),
        None,
        "offline mirror clears RAM-only home run_id"
    );
    assert!(
        mirror_panel.sync_mirror_picture().is_none(),
        "offline mirror clears active picture format metadata"
    );
    assert_eq!(
        mirror_panel.frame_slot.latest().expect("kept frame").seq,
        pre_restart_seq,
        "last frame remains available while offline notice is displayed"
    );
    assert!(
        !mirror_panel.try_send(BrowserCommand::Reload),
        "offline mirror must not stage stale browser commands"
    );
    mirror_panel.hand_back();
    assert!(
        mirror_panel.handoff_error.is_some(),
        "offline hand-back reports connection failure instead of staging silently"
    );
}

#[test]
fn mirrored_browser_panel_recovers_picture_and_input_after_home_restart_and_reports_offline_during_outage() {
    let BrowserSyncFixture {
        _tmp: tmp,
        hub,
        tok_pub,
        pub_slot,
        received_actions,
        mut publisher,
        mut sub_full,
        mut sub_view,
    } = setup_browser_sync_fixture();

    publisher.set_catalog(catalog_with_handoff(
        Arc::clone(&pub_slot),
        Arc::clone(&received_actions),
        77,
    ));

    let (mut mirror_panel, mirror_handle) = BrowserPanelState::synced_mirror("m-br-1", None, SyncDeviceRole::Full);
    sub_full.attach_browser_mirror("node-a", "br-1", &mirror_handle);
    sub_full.set_browser_watches(vec![SyncBrowserWatchTarget {
        node_id: "node-a".into(),
        panel_id: "br-1".into(),
        max_width: 320,
        max_height: 240,
        max_fps: 10,
        quality: 75,
        preferred_format: SyncBrowserFrameFormat::Jpeg as i32,
        key_frame_epoch: 1,
    }]);

    assert!(wait_until(Duration::from_secs(4), || {
        mirror_panel.drain_events();
        mirror_panel.is_sync_mirror_online()
            && mirror_panel
                .sync_mirror_home_page_size()
                .and_then(|h| h.run_id)
                .is_some()
            && mirror_panel.handoff_token() == 77
            && mirror_panel.frame_slot.latest().is_some()
    }));
    let initial_run_id = mirror_panel
        .sync_mirror_home_page_size()
        .and_then(|h| h.run_id)
        .expect("initial home run_id");
    let pre_restart_seq = mirror_panel.frame_slot.latest().expect("initial frame").seq;

    // Simulate horizon-home shutting down on SIGTERM during an update/restart.
    assert!(publisher.shutdown(Duration::from_secs(2)));
    assert!(wait_until(Duration::from_secs(4), || {
        mirror_panel.drain_events();
        !mirror_panel.is_sync_mirror_online()
    }));
    assert_mirror_offline_blocks_actions(&mut mirror_panel, pre_restart_seq);

    // Restart the home publisher for node-a with its persisted bearer token and the same panel_id.
    let url = format!("ws://{}/sync", hub.local_addr());
    let restored_slot = Arc::new(FrameSlot::new());
    let _ = restored_slot.store_rgb(640, 360, solid_rgb(640, 360, [30, 90, 230]));
    let restored_actions = Arc::new(Mutex::new(Vec::new()));
    let mut publisher_restarted = SyncPublisher::start(fast_pub_cfg(&url, &tok_pub)).expect("restart publisher");
    publisher_restarted.set_catalog(catalog_with_handoff(
        Arc::clone(&restored_slot),
        Arc::clone(&restored_actions),
        78,
    ));

    // Picture, online status, new home run_id, updated handoff token, wheel scrolling, reload, and hand-back recover.
    assert!(wait_until(Duration::from_secs(5), || {
        mirror_panel.drain_events();
        mirror_panel.is_sync_mirror_online()
            && mirror_panel
                .sync_mirror_home_page_size()
                .and_then(|h| h.run_id)
                .is_some_and(|run_id| run_id != initial_run_id)
            && mirror_panel.handoff_token() == 78
            && mirror_panel
                .frame_slot
                .latest()
                .is_some_and(|frame| frame.seq > pre_restart_seq && frame.rgb[..3] != [220, 40, 40])
    }));
    assert_mirror_recovers_actions(&mut mirror_panel, &restored_actions, 78);

    drop(tmp);
    assert!(sub_full.shutdown(Duration::from_secs(2)));
    assert!(sub_view.shutdown(Duration::from_secs(2)));
    assert!(publisher_restarted.shutdown(Duration::from_secs(2)));
}

#[test]
fn unwatched_handoff_cancellation_clears_published_handoff_and_keeps_panel_session_alive() {
    use horizon_core::browser::manifest::{
        AgentIdentity, BrowserManifest, ManifestHandoff, ManifestMirror, ManifestOwner, ManifestWorkspace,
        OWNER_TTL_MILLIS, cancel_handoff, default_manifest_path, now_millis, read_at, sync_host_mirror_in, write_at,
    };

    let mut fixture = setup_browser_sync_fixture();
    let (mut away_mirror, link) = BrowserPanelState::synced_mirror("away", None, SyncDeviceRole::Full);
    fixture.sub_full.attach_browser_mirror("node-a", "br-1", &link);

    let panel_id = format!("br-cancel-{}", unix_now_ms());
    let path = default_manifest_path(&panel_id);
    let root = path
        .parent()
        .and_then(std::path::Path::parent)
        .and_then(std::path::Path::parent)
        .expect("horizon manifest root")
        .to_path_buf();
    let host = "host-cancel-3109";
    let identity = AgentIdentity::new("horizon:agent-3109", Some(host));
    let now = now_millis();
    write_at(
        &path,
        &BrowserManifest {
            panel_local_id: panel_id.clone(),
            url: "https://example.com/dashboard".into(),
            title: "Dashboard".into(),
            host: Some(host.into()),
            workspace: Some(ManifestWorkspace::new(host, "ws-1", vec![identity.actor.into()])),
            owner: Some(ManifestOwner {
                name: identity.actor.into(),
                tty: None,
                updated_at: now - OWNER_TTL_MILLIS - 1_000,
            }),
            handoff: Some(ManifestHandoff {
                request_id: "req-3109".into(),
                reason: "complete login".into(),
                requested_at: now - 30_000,
                done: false,
            }),
            ..BrowserManifest::default()
        },
    )
    .expect("seed pending handoff manifest");

    let publish_from_manifest = |publisher: &SyncPublisher| {
        let current = read_at(&path).expect("read manifest");
        let mut catalog = browser_catalog(Arc::clone(&fixture.pub_slot), Arc::clone(&fixture.received_actions));
        let meta = catalog.panels[0].summary.browser_meta.as_mut().expect("browser");
        meta.url.clone_from(&current.url);
        meta.handoff = current
            .handoff_pending()
            .map(|_| horizon_sync_protocol::BrowserHandoff {
                token: 3109,
                failed: false,
            });
        publisher.set_catalog(catalog);
    };

    // Stamp 1 active mirror watcher and publish pending handoff to subscriber.
    sync_host_mirror_in(
        &root,
        &panel_id,
        host,
        Some(&ManifestMirror::new(1, "H.264", None).expect("mirror")),
    )
    .expect("stamp mirror watcher");
    publish_from_manifest(&fixture.publisher);
    assert!(wait_until(Duration::from_secs(4), || {
        away_mirror.drain_events();
        away_mirror.handoff_token() == 3109
    }));

    // Cancellation is refused while a watcher is active.
    let watched_err =
        cancel_handoff(&panel_id, identity, Some("req-3109")).expect_err("watched panel must refuse cancel");
    assert_eq!(watched_err.kind(), std::io::ErrorKind::WouldBlock);
    assert!(read_at(&path).expect("manifest").handoff_pending().is_some());

    // Watcher closes the view (`mirror` cleared) after the agent stopped waiting: cancel succeeds,
    // preserving the panel manifest/session and clearing published handoff state.
    sync_host_mirror_in(&root, &panel_id, host, None).expect("clear mirror watcher");
    let cancelled_id = cancel_handoff(&panel_id, identity, Some("req-3109")).expect("cancel unwatched handoff");
    assert_eq!(cancelled_id, "req-3109");
    let after = read_at(&path).expect("manifest after cancel");
    assert!(after.handoff.is_none());
    assert_eq!(after.title, "Dashboard");
    assert_eq!(after.url, "https://example.com/dashboard");
    assert_eq!(after.owner.as_ref().map(|o| o.name.as_str()), Some(identity.actor));

    publish_from_manifest(&fixture.publisher);
    assert!(wait_until(Duration::from_secs(4), || {
        away_mirror.drain_events();
        away_mirror.handoff_token() == 0 && away_mirror.handoff_reason.is_none()
    }));

    let _ = std::fs::remove_file(&path);
    assert!(fixture.sub_full.shutdown(Duration::from_secs(2)));
    assert!(fixture.sub_view.shutdown(Duration::from_secs(2)));
    assert!(fixture.publisher.shutdown(Duration::from_secs(2)));
}
