use std::fs;
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_core::sync::{
    CAPABILITY_REPO_CLONE_V1, RepoCloneJobEvent, RepoCloneNodeConfig, RepoCloneProbeError, RepoCloneRefusalReason,
    RepoCloneRequest, RepoSearchError, SyncDeviceRole, SyncNodeCatalog, SyncPublisher, SyncPublisherConfig,
    SyncRepoCloneDestinationState, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig,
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

#[cfg(unix)]
fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join(name);
    fs::write(&path, body).expect("write script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod script");
    path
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
    cfg.reconnect_min = Duration::from_millis(50);
    cfg.reconnect_max = Duration::from_millis(100);
    SyncSubscriber::start(cfg).expect("start subscriber")
}

fn wait_sub_ready(sub: &SyncSubscriber, node_id: &str) {
    assert!(wait_until(Duration::from_secs(3), || {
        sub.is_online()
            && sub.supports_repo_clone()
            && sub
                .board_summary()
                .is_some_and(|b| b.nodes.iter().any(|n| n.node_id == node_id && n.online))
    }));
}

struct DropProxy {
    local_addr: SocketAddr,
    allow_accept: Arc<AtomicBool>,
    drop_active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl DropProxy {
    fn start(target: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy");
        let local_addr = listener.local_addr().expect("proxy addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let allow_accept = Arc::new(AtomicBool::new(true));
        let drop_active = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (aa, da, st) = (Arc::clone(&allow_accept), Arc::clone(&drop_active), Arc::clone(&stop));

        let handle = std::thread::spawn(move || {
            while !st.load(Ordering::Acquire) {
                if !aa.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                let Ok((client, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                if !aa.load(Ordering::Acquire) {
                    let _ = client.shutdown(Shutdown::Both);
                    continue;
                }
                let Ok(server) = TcpStream::connect(target) else {
                    continue;
                };
                let (c1, s1) = (client.try_clone().expect("c1"), server.try_clone().expect("s1"));
                let (da1, st1) = (Arc::clone(&da), Arc::clone(&st));
                let t1 = std::thread::spawn(move || pump(c1, s1, &da1, &st1));
                pump(server, client, &da, &st);
                let _ = t1.join();
            }
        });

        Self {
            local_addr,
            allow_accept,
            drop_active,
            stop,
            handle: Some(handle),
        }
    }

    fn disconnect_and_block(&self) {
        self.allow_accept.store(false, Ordering::Release);
        self.drop_active.store(true, Ordering::Release);
    }

    fn allow_reconnect(&self) {
        self.drop_active.store(false, Ordering::Release);
        self.allow_accept.store(true, Ordering::Release);
    }
}

impl Drop for DropProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.drop_active.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn pump(mut src: TcpStream, mut dst: TcpStream, drop_active: &AtomicBool, stop: &AtomicBool) {
    let _ = src.set_read_timeout(Some(Duration::from_millis(20)));
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Acquire) && !drop_active.load(Ordering::Acquire) {
        match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if dst.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    let _ = src.shutdown(Shutdown::Both);
    let _ = dst.shutdown(Shutdown::Both);
}

#[cfg(unix)]
struct LiveCloneFixture {
    tmp: TempDir,
    home_dir: PathBuf,
    url: String,
    tok_full: String,
    tok_view: String,
    publisher: SyncPublisher,
    hub: horizon_hub::HubHandle,
}

#[cfg(unix)]
fn setup_live_fixture(gh_program: Option<PathBuf>, git_program: PathBuf) -> LiveCloneFixture {
    let tmp = TempDir::new().expect("tempdir");
    let home_dir = tmp.path().join("home");
    fs::create_dir_all(home_dir.join("github")).expect("github root");

    let mut hub_cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), tmp.path().join("hub.sqlite"));
    hub_cfg.flush_interval = Duration::from_millis(20);
    let hub = start_hub(&hub_cfg).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let tok_node = issue_tok(&hub, "dev-home", "Home", DeviceRole::Full, "node-home");
    let tok_full = issue_tok(&hub, "dev-away", "Away", DeviceRole::Full, "");
    let tok_view = issue_tok(&hub, "dev-view", "Viewer", DeviceRole::ViewAndApprove, "");

    let mut pub_cfg = SyncPublisherConfig::new(&url, &tok_node, "dev-home", "node-home", "Home");
    pub_cfg.poll_interval = Duration::from_millis(15);
    pub_cfg.repo_clone_node = Some(RepoCloneNodeConfig {
        home_dir: Some(home_dir.clone()),
        gh_program,
        git_program: Some(git_program),
        disable_checkout_scan: true,
        ..RepoCloneNodeConfig::default()
    });
    let publisher = SyncPublisher::start(pub_cfg).expect("start publisher");
    publisher.set_catalog(SyncNodeCatalog::default());
    assert!(wait_until(Duration::from_secs(3), || publisher.is_online()));

    LiveCloneFixture {
        tmp,
        home_dir,
        url,
        tok_full,
        tok_view,
        publisher,
        hub,
    }
}

#[cfg(unix)]
fn assert_search_and_probe(sub: &SyncSubscriber) -> String {
    let first_search = sub
        .request_repo_search("node-home", "parking")
        .recv_timeout(Duration::from_secs(3));
    assert_eq!(first_search, Err(RepoSearchError::Loading));

    let mut listing = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match sub
            .request_repo_search("node-home", "parking")
            .recv_timeout(Duration::from_secs(2))
        {
            Ok(res) => {
                listing = Some(res);
                break;
            }
            Err(RepoSearchError::Loading) => std::thread::sleep(Duration::from_millis(20)),
            Err(other) => panic!("unexpected search error: {other:?}"),
        }
    }
    let listing = listing.expect("search listing");
    assert!(!listing.truncated);
    assert_eq!(listing.rows.len(), 1);
    assert_eq!(listing.rows[0].name_with_owner, "acme/parking-web");
    assert!(listing.rows[0].is_private);

    let probe = sub
        .request_repo_clone_probe("node-home", "https://github.com/acme/parking-web.git", None)
        .recv_timeout(Duration::from_secs(3))
        .expect("probe ok");
    assert_eq!(probe.host, "github.com");
    assert_eq!(probe.name_with_owner, "acme/parking-web");
    assert_eq!(probe.destination_state, SyncRepoCloneDestinationState::Free);
    assert!(probe.destination.ends_with("parking-web"));
    probe.destination
}

#[cfg(unix)]
fn assert_clone_done_and_reprobe(sub: &SyncSubscriber, publisher: &SyncPublisher, dest: &str) {
    let job = sub.start_repo_clone(
        "node-home",
        RepoCloneRequest {
            source: "https://github.com/acme/parking-web.git".into(),
            destination: dest.into(),
            workspace_name: "Parking Web".into(),
            color_idx: 1,
        },
    );
    let mut saw_started = false;
    let mut done_event = None;
    let clone_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < clone_deadline && done_event.is_none() {
        for ws_req in publisher.take_repo_clone_workspace_requests() {
            assert_eq!(ws_req.workspace_name, "Parking Web");
            assert_eq!(ws_req.cwd, dest);
            publisher.complete_repo_clone_workspace(ws_req.request_id, Some("ws-cloned-1"));
        }
        while let Some(ev) = job.try_next() {
            match ev {
                RepoCloneJobEvent::Started { .. } => saw_started = true,
                ev @ RepoCloneJobEvent::Done { .. } => done_event = Some(ev),
                RepoCloneJobEvent::Progress { .. } => {}
                other => panic!("unexpected clone event: {other:?}"),
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(saw_started, "expected Started event");
    assert_eq!(
        done_event,
        Some(RepoCloneJobEvent::Done {
            destination: dest.into(),
            workspace_id: Some("ws-cloned-1".into()),
        })
    );
    drop(job);

    let probe_after = sub
        .request_repo_clone_probe("node-home", "https://github.com/acme/parking-web.git", Some(dest))
        .recv_timeout(Duration::from_secs(3))
        .expect("probe after clone");
    assert_eq!(
        probe_after.destination_state,
        SyncRepoCloneDestinationState::ExistingSameRepo
    );
}

#[cfg(unix)]
fn assert_busy_and_cancel(sub: &SyncSubscriber, home_dir: &Path) {
    let slow_dest = home_dir.join("github/slow-repo");
    let slow_dest_str = slow_dest.to_string_lossy().into_owned();
    let slow_job = sub.start_repo_clone(
        "node-home",
        RepoCloneRequest {
            source: "https://github.com/acme/slow-repo.git".into(),
            destination: slow_dest_str.clone(),
            workspace_name: "Slow Repo".into(),
            color_idx: 0,
        },
    );
    let busy_job = sub.start_repo_clone(
        "node-home",
        RepoCloneRequest {
            source: "https://github.com/acme/other-repo.git".into(),
            destination: home_dir.join("github/other-repo").to_string_lossy().into_owned(),
            workspace_name: "Other".into(),
            color_idx: 0,
        },
    );
    assert_eq!(
        busy_job.try_next(),
        Some(RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::Busy,
            destination_state: None,
        })
    );
    assert_eq!(
        slow_job.recv_timeout(Duration::from_secs(3)),
        Some(RepoCloneJobEvent::Started {
            destination: slow_dest_str,
        })
    );
    slow_job.cancel();
    let mut saw_cancelled = false;
    let cancel_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < cancel_deadline {
        if let Some(ev) = slow_job.recv_timeout(Duration::from_millis(200))
            && ev == RepoCloneJobEvent::Cancelled
        {
            saw_cancelled = true;
            break;
        }
    }
    assert!(saw_cancelled, "expected Cancelled event");
    assert!(!slow_dest.exists(), "cancelled clone folder must be removed");
}

#[cfg(unix)]
fn assert_view_role_denied(sub_view: &SyncSubscriber, home_dir: &Path) {
    assert_eq!(
        sub_view.request_repo_search("node-home", "").try_recv(),
        Some(Err(RepoSearchError::RoleDenied))
    );
    assert_eq!(
        sub_view
            .request_repo_clone_probe("node-home", "acme/parking-web", None)
            .try_recv(),
        Some(Err(RepoCloneProbeError::RoleDenied))
    );
    assert_eq!(
        sub_view
            .start_repo_clone(
                "node-home",
                RepoCloneRequest {
                    source: "acme/parking-web".into(),
                    destination: home_dir.join("github/denied").to_string_lossy().into_owned(),
                    workspace_name: "Denied".into(),
                    color_idx: 0,
                },
            )
            .try_next(),
        Some(RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::RoleDenied,
            destination_state: None,
        })
    );
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_client_e2e_search_probe_clone_done_cancel_and_role_denied() {
    let scripts_dir = TempDir::new().expect("scripts");
    let json_path = scripts_dir.path().join("repos.json");
    fs::write(
        &json_path,
        r#"[{"full_name":"acme/parking-web","description":"Parking web","private":true,"pushed_at":"2026-06-10T00:00:00Z","fork":false}]"#,
    )
    .expect("repos json");
    let fake_gh = write_executable_script(
        scripts_dir.path(),
        "fake-gh",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"config\" ]; then echo https; exit 0; fi\ncat \"{}\"\n",
            json_path.display()
        ),
    );
    let fake_git = write_executable_script(
        scripts_dir.path(),
        "fake-git",
        concat!(
            "#!/bin/sh\n",
            "[ \"$1\" = clone ] || exit 1\n",
            "for arg in \"$@\"; do dest=\"$arg\"; done\n",
            "case \"$*\" in\n",
            "  *slow-repo*) mkdir -p \"$dest/.git\"; sleep 10; exit 0 ;;\n",
            "  *) mkdir -p \"$dest/.git\"; printf '[remote \"origin\"]\\n\\turl = https://github.com/acme/parking-web.git\\n' > \"$dest/.git/config\"; exit 0 ;;\n",
            "esac\n",
        ),
    );

    let mut fx = setup_live_fixture(Some(fake_gh), fake_git);
    let mut sub_full = start_sub(
        &fx.url,
        &fx.tok_full,
        fx.tmp.path().join("sub-full.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    wait_sub_ready(&sub_full, "node-home");

    let dest = assert_search_and_probe(&sub_full);
    assert_clone_done_and_reprobe(&sub_full, &fx.publisher, &dest);
    assert_busy_and_cancel(&sub_full, &fx.home_dir);

    let mut sub_view = start_sub(
        &fx.url,
        &fx.tok_view,
        fx.tmp.path().join("sub-view.sqlite"),
        "dev-view",
        SyncDeviceRole::ViewAndApprove,
    );
    assert!(wait_until(Duration::from_secs(3), || {
        sub_view.is_online() && sub_view.supports_repo_clone()
    }));
    assert_view_role_denied(&sub_view, &fx.home_dir);

    assert!(sub_view.shutdown(Duration::from_secs(3)));
    assert!(sub_full.shutdown(Duration::from_secs(3)));
    assert!(fx.publisher.shutdown(Duration::from_secs(3)));
    drop(fx.hub);
}

#[cfg(unix)]
#[test]
fn sync_repo_clone_client_e2e_disconnect_mid_clone_reconnect_and_probe_learns_result() {
    let scripts_dir = TempDir::new().expect("scripts");
    let gate_file = scripts_dir.path().join("release-clone");
    let fake_git = write_executable_script(
        scripts_dir.path(),
        "fake-git-gated",
        &format!(
            concat!(
                "#!/bin/sh\n",
                "[ \"$1\" = clone ] || exit 1\n",
                "for arg in \"$@\"; do dest=\"$arg\"; done\n",
                "mkdir -p \"$dest/.git\"\n",
                "while [ ! -f \"{}\" ]; do sleep 0.05; done\n",
                "printf '[remote \"origin\"]\\n\\turl = https://github.com/acme/parking-web.git\\n' > \"$dest/.git/config\"\n",
                "exit 0\n",
            ),
            gate_file.display()
        ),
    );

    let mut fx = setup_live_fixture(None, fake_git);
    let proxy = DropProxy::start(fx.hub.local_addr());
    let proxy_url = format!("ws://{}/sync", proxy.local_addr);
    let mut sub = start_sub(
        &proxy_url,
        &fx.tok_full,
        fx.tmp.path().join("sub-reconnect.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    wait_sub_ready(&sub, "node-home");

    let dest_str = fx.home_dir.join("github/parking-web").to_string_lossy().into_owned();
    let job = sub.start_repo_clone(
        "node-home",
        RepoCloneRequest {
            source: "https://github.com/acme/parking-web.git".into(),
            destination: dest_str.clone(),
            workspace_name: "Parking Web".into(),
            color_idx: 0,
        },
    );
    assert_eq!(
        job.recv_timeout(Duration::from_secs(3)),
        Some(RepoCloneJobEvent::Started { destination: dest_str })
    );

    proxy.disconnect_and_block();
    assert_eq!(
        job.recv_timeout(Duration::from_secs(3)),
        Some(RepoCloneJobEvent::ConnectionLost)
    );
    assert!(!job.is_terminal());

    fs::write(&gate_file, b"go").expect("release clone");
    assert!(wait_until(Duration::from_secs(5), || {
        let reqs = fx.publisher.take_repo_clone_workspace_requests();
        if let Some(req) = reqs.first() {
            fx.publisher
                .complete_repo_clone_workspace(req.request_id, Some("ws-after-drop"));
            true
        } else {
            false
        }
    }));

    proxy.allow_reconnect();
    sub.retry_now();
    assert!(wait_until(Duration::from_secs(5), || {
        sub.is_online() && job.needs_probe()
    }));

    let probe = sub
        .request_repo_clone_probe(
            "node-home",
            "https://github.com/acme/parking-web.git",
            Some(job.destination()),
        )
        .recv_timeout(Duration::from_secs(3))
        .expect("probe after reconnect");
    assert_eq!(probe.destination_state, SyncRepoCloneDestinationState::ExistingSameRepo);

    drop(job);
    assert!(sub.shutdown(Duration::from_secs(3)));
    assert!(fx.publisher.shutdown(Duration::from_secs(3)));
    drop(proxy);
    drop(fx.hub);
}

fn run_old_hub_mock(listener: &TcpListener, saw_cap: &AtomicBool, saw_frame: &AtomicBool, stop: &AtomicBool) {
    let Ok((stream, _)) = listener.accept() else { return };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let Ok(mut ws) = tungstenite::accept(stream) else {
        return;
    };
    let hello_msg = loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        if let Ok(Message::Binary(bytes)) = ws.read() {
            break bytes;
        }
    };
    let hello = decode_hello_frame(&hello_msg).expect("hello");
    if hello.capabilities.iter().any(|c| c == CAPABILITY_REPO_CLONE_V1) {
        saw_cap.store(true, Ordering::Release);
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

    while !stop.load(Ordering::Acquire) {
        match ws.read() {
            Ok(Message::Binary(frame)) => {
                if let Ok(env) = decode_and_sanitize_envelope(&frame)
                    && matches!(
                        env.payload,
                        Some(
                            EnvelopePayload::RepoSearchRequest(_)
                                | EnvelopePayload::RepoCloneProbeRequest(_)
                                | EnvelopePayload::RepoCloneStart(_)
                                | EnvelopePayload::RepoCloneCancel(_)
                        )
                    )
                {
                    saw_frame.store(true, Ordering::Release);
                }
            }
            Ok(Message::Close(_)) => break,
            _ => {}
        }
    }
}

#[test]
fn sync_repo_clone_client_e2e_returns_home_too_old_when_hub_omits_capability() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let saw_cap = Arc::new(AtomicBool::new(false));
    let saw_frame = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));

    let server = {
        let (sc, sf, st) = (Arc::clone(&saw_cap), Arc::clone(&saw_frame), Arc::clone(&stop));
        std::thread::spawn(move || run_old_hub_mock(&listener, &sc, &sf, &st))
    };

    let tmp = TempDir::new().expect("tempdir");
    let mut sub = start_sub(
        &format!("ws://{addr}/sync"),
        "tok_0123456789abcdef0123456789abcdef",
        tmp.path().join("sub-old.sqlite"),
        "dev-away",
        SyncDeviceRole::Full,
    );
    assert!(wait_until(Duration::from_secs(3), || sub.is_online()));
    assert!(!sub.supports_repo_clone());
    assert!(saw_cap.load(Ordering::Acquire));

    assert_eq!(
        sub.request_repo_search("node-home", "").try_recv(),
        Some(Err(RepoSearchError::HomeTooOld))
    );
    assert_eq!(
        sub.request_repo_clone_probe("node-home", "acme/parking-web", None)
            .try_recv(),
        Some(Err(RepoCloneProbeError::HomeTooOld))
    );
    assert_eq!(
        sub.start_repo_clone(
            "node-home",
            RepoCloneRequest {
                source: "acme/parking-web".into(),
                destination: "/home/user/github/parking-web".into(),
                workspace_name: "Parking Web".into(),
                color_idx: 0,
            },
        )
        .try_next(),
        Some(RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::HomeTooOld,
            destination_state: None,
        })
    );
    assert!(!saw_frame.load(Ordering::Acquire));

    stop.store(true, Ordering::Release);
    assert!(sub.shutdown(Duration::from_secs(3)));
    let _ = server.join();
}
