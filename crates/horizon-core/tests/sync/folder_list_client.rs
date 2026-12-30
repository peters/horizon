use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use horizon_core::sync::{
    CAPABILITY_FOLDER_LIST_V1, FolderListError, FolderListWake, FolderListingEntry, SyncDeviceRole, SyncNodeCatalog,
    SyncPublisher, SyncPublisherConfig, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig, SyncWorkspaceSummary,
};
use horizon_hub::{HubConfig, start_hub, unix_now_ms};
use horizon_sync_protocol::{
    DeviceRole, EnvelopePayload, PROTOCOL_VERSION, SyncEnvelope, Welcome, decode_and_sanitize_envelope,
    decode_hello_frame, encode_envelope,
};
use tempfile::TempDir;
use tungstenite::Message;

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    pred()
}

fn issue_tok(hub: &horizon_hub::HubHandle, id: &str, name: &str, role: DeviceRole, node: &str) -> String {
    hub.with_store(|s| {
        s.issue_device(id, name, role, node, unix_now_ms())
            .expect("issue device token")
            .bearer_token
            .to_string()
    })
}

fn start_sub(url: &str, tok: &str, db: PathBuf, dev: &str, role: SyncDeviceRole) -> SyncSubscriber {
    let mut cfg = SyncSubscriberConfig::new(url, SyncSubscriberAuth::bearer(tok), db, dev, dev, role);
    cfg.poll_interval = Duration::from_millis(15);
    SyncSubscriber::start(cfg).expect("start subscriber")
}

struct LiveFolderListFixture {
    tmp: TempDir,
    home_dir: PathBuf,
    outside_dir: PathBuf,
    canon_home: PathBuf,
    canon_beta: PathBuf,
    url: String,
    tok_full: String,
    tok_view: String,
    publisher: SyncPublisher,
    hub: horizon_hub::HubHandle,
}

fn setup_live_fixture() -> LiveFolderListFixture {
    let tmp = TempDir::new().expect("tempdir");
    let home_dir = tmp.path().join("home");
    let outside_dir = tmp.path().join("outside");
    fs::create_dir_all(home_dir.join("Alpha/.git")).expect("Alpha");
    fs::create_dir_all(home_dir.join("beta/nested")).expect("beta/nested");
    fs::create_dir_all(home_dir.join(".hidden-dir")).expect("hidden");
    fs::write(home_dir.join("notes.txt"), b"hello").expect("notes");
    fs::create_dir_all(&outside_dir).expect("outside");

    let canon_home = fs::canonicalize(&home_dir).expect("canon home");
    let canon_beta = fs::canonicalize(home_dir.join("beta")).expect("canon beta");

    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(30);
    let hub = start_hub(&hub_cfg).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let tok_node = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_full = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let tok_view = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");

    let mut pub_cfg = SyncPublisherConfig::new(&url, &tok_node, "dev-home", "node-home", "Home");
    (pub_cfg.poll_interval, pub_cfg.reconnect_min, pub_cfg.reconnect_max) = (
        Duration::from_millis(15),
        Duration::from_millis(50),
        Duration::from_millis(100),
    );
    pub_cfg.folder_list_home_dir = Some(home_dir.clone());
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    publisher.set_catalog(SyncNodeCatalog {
        workspaces: vec![SyncWorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            cwd: canon_beta.to_string_lossy().into_owned(),
            ..Default::default()
        }],
        panels: Vec::new(),
        machines: Vec::new(),
        pending_restart: None,
        desktops: Vec::new(),
    });
    assert!(wait_until(Duration::from_secs(3), || publisher.is_online()));

    LiveFolderListFixture {
        tmp,
        home_dir,
        outside_dir,
        canon_home,
        canon_beta,
        url,
        tok_full,
        tok_view,
        publisher,
        hub,
    }
}

fn assert_home_and_subfolder_listings(fx: &LiveFolderListFixture, sub_full: &SyncSubscriber) -> String {
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_count_cb = Arc::clone(&wake_count);
    let wake: FolderListWake = Arc::new(move || {
        wake_count_cb.fetch_add(1, Ordering::AcqRel);
    });
    let home_listing = sub_full
        .request_folder_list_with_wake("node-home", "", false, Some(wake))
        .recv_timeout(Duration::from_secs(3))
        .expect("home listing");
    // The subscriber sends the result first and fires the wake after it releases its lock, so
    // the wake can land shortly after `recv_timeout` returns.
    assert!(wait_until(Duration::from_secs(3), || wake_count
        .load(Ordering::Acquire)
        == 1));
    assert_eq!(wake_count.load(Ordering::Acquire), 1);
    assert_eq!(home_listing.path, fx.canon_home.to_string_lossy());
    assert_eq!(home_listing.home, fx.canon_home.to_string_lossy());
    assert!(home_listing.parent.is_empty());
    assert!(!home_listing.truncated);
    assert_eq!(
        home_listing.entries,
        vec![
            FolderListingEntry {
                name: "Alpha".into(),
                is_git_repo: true,
            },
            FolderListingEntry {
                name: "beta".into(),
                is_git_repo: false,
            },
        ]
    );
    assert_eq!(home_listing.recent, vec![fx.canon_beta.to_string_lossy().into_owned()]);

    let hidden_listing = sub_full
        .request_folder_list("node-home", "", true)
        .recv_timeout(Duration::from_secs(3))
        .expect("hidden listing");
    let hidden_names: Vec<&str> = hidden_listing.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(hidden_names, vec![".hidden-dir", "Alpha", "beta"]);

    let beta_str = fx.canon_beta.to_string_lossy().into_owned();
    let sub_listing = sub_full
        .request_folder_list("node-home", &beta_str, false)
        .recv_timeout(Duration::from_secs(3))
        .expect("subfolder listing");
    assert_eq!(sub_listing.path, beta_str);
    assert_eq!(sub_listing.parent, fx.canon_home.to_string_lossy());
    assert_eq!(
        sub_listing.entries,
        vec![FolderListingEntry {
            name: "nested".into(),
            is_git_repo: false,
        }]
    );
    beta_str
}

#[test]
fn sync_folder_list_client_lists_home_subfolder_not_found_and_enforces_role() {
    let mut fx = setup_live_fixture();
    let mut sub_full = start_sub(
        &fx.url,
        &fx.tok_full,
        fx.tmp.path().join("sub-full.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    assert!(wait_until(Duration::from_secs(3), || {
        sub_full.is_online()
            && sub_full.supports_folder_list()
            && sub_full
                .board_summary()
                .is_some_and(|b| b.nodes.iter().any(|n| n.node_id == "node-home" && n.online))
    }));

    let beta_str = assert_home_and_subfolder_listings(&fx, &sub_full);

    // NotFound, NotADirectory, and Denied outcomes.
    assert_eq!(
        sub_full
            .request_folder_list("node-home", &fx.home_dir.join("no-such-dir").to_string_lossy(), false)
            .recv_timeout(Duration::from_secs(3)),
        Err(FolderListError::NotFound)
    );
    assert_eq!(
        sub_full
            .request_folder_list("node-home", &fx.home_dir.join("notes.txt").to_string_lossy(), false)
            .recv_timeout(Duration::from_secs(3)),
        Err(FolderListError::NotADirectory)
    );
    assert_eq!(
        sub_full
            .request_folder_list("node-home", &fx.outside_dir.to_string_lossy(), false)
            .recv_timeout(Duration::from_secs(3)),
        Err(FolderListError::Denied)
    );

    // Rapid supersede serializes cleanly against the hub's 1-in-flight rule.
    let first = sub_full.request_folder_list("node-home", "", false);
    let second = sub_full.request_folder_list("node-home", &beta_str, false);
    assert_eq!(
        first.recv_timeout(Duration::from_secs(2)),
        Err(FolderListError::Superseded)
    );
    assert_eq!(
        second.recv_timeout(Duration::from_secs(3)).expect("second").path,
        beta_str
    );

    // ViewAndApprove device gets RoleDenied without sending.
    let mut sub_view = start_sub(
        &fx.url,
        &fx.tok_view,
        fx.tmp.path().join("sub-view.sqlite"),
        "dev-view",
        SyncDeviceRole::ViewAndApprove,
    );
    assert!(wait_until(Duration::from_secs(3), || {
        sub_view.is_online() && sub_view.supports_folder_list()
    }));
    assert_eq!(
        sub_view
            .request_folder_list("node-home", "", false)
            .recv_timeout(Duration::from_secs(1)),
        Err(FolderListError::RoleDenied)
    );

    assert!(sub_view.shutdown(Duration::from_secs(3)));
    assert!(sub_full.shutdown(Duration::from_secs(3)));
    assert!(fx.publisher.shutdown(Duration::from_secs(3)));
    drop(fx.hub);
}

#[test]
fn sync_folder_list_client_returns_home_too_old_when_hub_omits_capability() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let saw_folder_list_cap = Arc::new(AtomicBool::new(false));
    let saw_folder_list_req = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));

    let saw_cap_srv = Arc::clone(&saw_folder_list_cap);
    let saw_req_srv = Arc::clone(&saw_folder_list_req);
    let stop_srv = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else { return };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
        let Ok(mut ws) = tungstenite::accept(stream) else {
            return;
        };
        let hello_msg = loop {
            if stop_srv.load(Ordering::Acquire) {
                return;
            }
            if let Ok(Message::Binary(bytes)) = ws.read() {
                break bytes;
            }
        };
        let hello = decode_hello_frame(&hello_msg).expect("hello");
        if hello.capabilities.iter().any(|c| c == CAPABILITY_FOLDER_LIST_V1) {
            saw_cap_srv.store(true, Ordering::Release);
        }
        let welcome = Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "store-old".into(),
            role: DeviceRole::Full as i32,
            capabilities: vec!["line_log_v2".into()],
            server_time_ms: 1,
            acked_input_seq: 0,
        };
        let bytes = encode_envelope(&SyncEnvelope {
            payload: Some(EnvelopePayload::Welcome(welcome)),
        })
        .expect("encode welcome");
        let _ = ws.send(Message::Binary(bytes.into()));

        while !stop_srv.load(Ordering::Acquire) {
            match ws.read() {
                Ok(Message::Binary(frame)) => {
                    if let Ok(env) = decode_and_sanitize_envelope(&frame)
                        && matches!(env.payload, Some(EnvelopePayload::FolderListRequest(_)))
                    {
                        saw_req_srv.store(true, Ordering::Release);
                    }
                }
                Ok(Message::Close(_)) => break,
                _ => {}
            }
        }
    });

    let tmp = TempDir::new().expect("tempdir");
    let url = format!("ws://{addr}/sync");
    let mut sub = start_sub(
        &url,
        "tok_0123456789abcdef0123456789abcdef",
        tmp.path().join("sub-old.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    assert!(wait_until(Duration::from_secs(3), || sub.is_online()));
    assert!(!sub.supports_folder_list());
    assert!(saw_folder_list_cap.load(Ordering::Acquire));

    let res = sub
        .request_folder_list("node-home", "", false)
        .try_recv()
        .expect("immediate result");
    assert_eq!(res, Err(FolderListError::HomeTooOld));
    assert!(!saw_folder_list_req.load(Ordering::Acquire));

    stop.store(true, Ordering::Release);
    assert!(sub.shutdown(Duration::from_secs(3)));
    let _ = server.join();
}
