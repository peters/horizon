//! Proves that `Hello.client_software` and `Hello.client_version` are diagnostic-only:
//! sessions differing only in these fields receive identical decisions on every request,
//! and hub connect/refusal logs carry sanitized client metadata without leaking private paths.

use std::collections::BTreeMap;
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub};
use horizon_sync_protocol::{
    CAPABILITY_FOLDER_LIST_V1, CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1,
    CAPABILITY_REPO_CLONE_V1, CLIENT_INFO_INVALID, CLIENT_INFO_UNKNOWN, CLIENT_SOFTWARE_DESKTOP, ClientInput,
    ClientInputPayload, DeviceRole, EnvelopePayload, FolderListRequest, Hello, PROTOCOL_VERSION, PanelFileChunk,
    PanelFileOutcome, PanelFileRequest, RepoCloneStart, RepoSearchRequest, SyncEnvelope, Welcome,
    decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::TempDir;
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tungstenite::client::client_with_config;
use tungstenite::{Message, WebSocket};

type Ws = WebSocket<TcpStream>;

#[derive(Default)]
struct CapturedEvent {
    message: String,
    fields: BTreeMap<String, String>,
}

struct FieldRecorder(BTreeMap<String, String>);

impl Visit for FieldRecorder {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_string(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_string(), value.to_string());
    }
}

struct CaptureLayer(Arc<Mutex<Vec<CapturedEvent>>>);

impl<S: tracing::Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        let mut rec = FieldRecorder(BTreeMap::new());
        event.record(&mut rec);
        let message = rec.0.remove("message").unwrap_or_default();
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(CapturedEvent { message, fields: rec.0 });
    }
}

fn start_test_hub() -> (TempDir, HubHandle, String) {
    let dir = TempDir::new().expect("tempdir");
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("bind"), dir.path().join("hub.sqlite"));
    cfg.hello_timeout = Duration::from_secs(3);
    cfg.ping_interval = Duration::from_secs(10);
    cfg.silence_timeout = Duration::from_secs(25);
    let hub = start_hub(&cfg).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());
    (dir, hub, url)
}

fn connect_ws(url: &str, token: &str) -> Ws {
    let req = build_bearer_ws_request(url, token).expect("ws request");
    let addr = url.trim_start_matches("ws://").split('/').next().expect("addr");
    let stream = TcpStream::connect(addr).expect("tcp connect");
    stream.set_read_timeout(Some(Duration::from_secs(3))).expect("timeout");
    stream.set_write_timeout(Some(Duration::from_secs(3))).expect("timeout");
    let (ws, _) = client_with_config(req, stream, None).expect("ws handshake");
    ws
}

fn send(ws: &mut Ws, payload: EnvelopePayload) {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    ws.send(Message::Binary(bytes.into())).expect("send");
}

fn recv_matching<T>(ws: &mut Ws, mut f: impl FnMut(EnvelopePayload) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let msg = ws.read().expect("read");
        if let Message::Binary(bytes) = msg
            && let Some(payload) = decode_and_sanitize_envelope(&bytes).expect("decode").payload
            && let Some(found) = f(payload)
        {
            return found;
        }
    }
    panic!("timed out waiting for matching frame");
}

fn handshake(
    url: &str,
    token: &str,
    device_id: &str,
    role: DeviceRole,
    client_software: &str,
    client_version: &str,
) -> (Ws, Welcome) {
    let mut ws = connect_ws(url, token);
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: device_id.into(),
        node_id: String::new(),
        display_name: "Test Away".into(),
        color_idx: 0,
        role: role as i32,
        capabilities: vec![
            CAPABILITY_PANEL_FILE_FETCH_V1.into(),
            CAPABILITY_PANEL_FILE_TRANSFER_V1.into(),
            CAPABILITY_FOLDER_LIST_V1.into(),
            CAPABILITY_REPO_CLONE_V1.into(),
        ],
        known_store_id: String::new(),
        client_software: client_software.into(),
        client_version: client_version.into(),
        ..Default::default()
    };
    send(&mut ws, EnvelopePayload::Hello(hello));
    let welcome = recv_matching(&mut ws, |p| match p {
        EnvelopePayload::Welcome(w) => Some(w),
        _ => None,
    });
    (ws, welcome)
}

#[derive(Debug, PartialEq, Eq)]
struct DecisionRow {
    welcome_role: i32,
    welcome_caps: Vec<String>,
    raw_input_outcome: i32,
    fetch_outcome: i32,
    preview_outcome: i32,
    upload_outcome: i32,
    folder_list_outcome: i32,
    repo_search_status: i32,
    repo_clone_state: i32,
    repo_clone_refusal: i32,
}

fn run_panel_file_requests(ws: &mut Ws) -> (i32, i32, i32) {
    send(
        ws,
        EnvelopePayload::PanelFileRequest(PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 10,
            path: "/home/demo/secret-fetch.png".into(),
        }),
    );
    let fetch_outcome = recv_matching(ws, |p| match p {
        EnvelopePayload::PanelFileChunk(c) if c.request_id == 10 => Some(c.outcome),
        _ => None,
    });

    send(
        ws,
        EnvelopePayload::PanelFilePreview(PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 11,
            path: "/home/demo/secret-preview.png".into(),
        }),
    );
    let preview_outcome = recv_matching(ws, |p| match p {
        EnvelopePayload::PanelFileChunk(c) if c.request_id == 11 => Some(c.outcome),
        _ => None,
    });

    send(
        ws,
        EnvelopePayload::PanelFileUpload(PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 12,
            seq: 0,
            data: b"\x89PNG\r\n\x1a\n".to_vec(),
            last: true,
            total_size: 8,
            media_type: "image/png".into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        }),
    );
    let upload_outcome = recv_matching(ws, |p| match p {
        EnvelopePayload::PanelFileUploadReply(r) if r.request_id == 12 => Some(r.outcome),
        _ => None,
    });
    (fetch_outcome, preview_outcome, upload_outcome)
}

fn run_folder_and_repo_requests(ws: &mut Ws) -> (i32, i32, i32, i32) {
    send(
        ws,
        EnvelopePayload::FolderListRequest(FolderListRequest {
            node_id: "home-1".into(),
            request_id: 13,
            path: "/home/demo/private-dir".into(),
            show_hidden: false,
        }),
    );
    let folder_list_outcome = recv_matching(ws, |p| match p {
        EnvelopePayload::FolderListReply(r) if r.request_id == 13 => Some(r.outcome),
        _ => None,
    });

    send(
        ws,
        EnvelopePayload::RepoSearchRequest(RepoSearchRequest {
            node_id: "home-1".into(),
            request_id: 14,
            query: "private-repo-query".into(),
        }),
    );
    let repo_search_status = recv_matching(ws, |p| match p {
        EnvelopePayload::RepoSearchReply(r) if r.request_id == 14 => Some(r.status),
        _ => None,
    });

    send(
        ws,
        EnvelopePayload::RepoCloneStart(RepoCloneStart {
            node_id: "home-1".into(),
            request_id: 15,
            source: "acme/private-repo".into(),
            destination: "/home/demo/private-clone-dest".into(),
            workspace_name: "private".into(),
            color_idx: 0,
        }),
    );
    let (repo_clone_state, repo_clone_refusal) = recv_matching(ws, |p| match p {
        EnvelopePayload::RepoCloneEvent(ev) if ev.request_id == 15 => Some((ev.state, ev.refusal)),
        _ => None,
    });
    (
        folder_list_outcome,
        repo_search_status,
        repo_clone_state,
        repo_clone_refusal,
    )
}

fn run_request_table(
    hub: &HubHandle,
    url: &str,
    device_id: &str,
    role: DeviceRole,
    client_software: &str,
    client_version: &str,
) -> DecisionRow {
    let issued = hub
        .with_store(|s| s.issue_device(device_id, "Away", role, "", 1_000))
        .expect("issue device");
    let (mut ws, welcome) = handshake(
        url,
        issued.bearer_token.as_str(),
        device_id,
        role,
        client_software,
        client_version,
    );

    send(
        &mut ws,
        EnvelopePayload::ClientInput(ClientInput {
            direct_terminal_input: false,
            device_id: device_id.into(),
            input_seq: 1,
            target_node_id: "home-1".into(),
            target_panel_id: "panel-1".into(),
            created_at_ms: 10_000,
            ttl_ms: 30_000,
            payload: Some(ClientInputPayload::RawBytes(b"ls\n".to_vec())),
        }),
    );
    let raw_input_outcome = recv_matching(&mut ws, |p| match p {
        EnvelopePayload::InputStatus(st) if st.input_seq == 1 => Some(st.outcome),
        EnvelopePayload::InputAck(ack) if ack.acked_input_seq == 1 => Some(0),
        _ => None,
    });

    let (fetch_outcome, preview_outcome, upload_outcome) = run_panel_file_requests(&mut ws);
    let (folder_list_outcome, repo_search_status, repo_clone_state, repo_clone_refusal) =
        run_folder_and_repo_requests(&mut ws);

    let _ = ws.close(None);
    DecisionRow {
        welcome_role: welcome.role,
        welcome_caps: welcome.capabilities,
        raw_input_outcome,
        fetch_outcome,
        preview_outcome,
        upload_outcome,
        folder_list_outcome,
        repo_search_status,
        repo_clone_state,
        repo_clone_refusal,
    }
}

#[test]
fn sessions_differing_only_in_client_software_and_version_get_identical_decisions() {
    let (_dir, hub, url) = start_test_hub();
    let variants = [
        ("desktop", CLIENT_SOFTWARE_DESKTOP, "0.2.7+a1b2c3d"),
        ("other", "custom-away-client", "9.4.1-rc.2+build99"),
        ("legacy", "", ""),
        ("hostile", "bad\nsoftware", "1.0\r\ninjected"),
    ];

    for role in [DeviceRole::Full, DeviceRole::ViewAndApprove] {
        let mut baseline: Option<DecisionRow> = None;
        for (tag, software, version) in variants {
            let dev_id = format!("dev-{role:?}-{tag}").to_ascii_lowercase();
            let row = run_request_table(&hub, &url, &dev_id, role, software, version);
            if let Some(ref expected) = baseline {
                assert_eq!(
                    &row, expected,
                    "role {role:?} variant {tag} must get identical decisions regardless of client_software/client_version"
                );
            } else {
                baseline = Some(row);
            }
        }
    }

    hub.stop();
}

#[test]
fn hub_logs_sanitized_client_metadata_on_connect_and_refusals_without_private_paths() {
    let events = Arc::new(Mutex::new(Vec::<CapturedEvent>::new()));
    let subscriber = tracing_subscriber::registry().with(CaptureLayer(Arc::clone(&events)));
    let _ = tracing::subscriber::set_global_default(subscriber);

    let (_dir, hub, url) = start_test_hub();

    let cases = [
        (
            "dev-desktop",
            CLIENT_SOFTWARE_DESKTOP,
            "0.2.7+a1b2c3d",
            CLIENT_SOFTWARE_DESKTOP,
            "0.2.7+a1b2c3d",
        ),
        ("dev-legacy", "", "", CLIENT_INFO_UNKNOWN, CLIENT_INFO_UNKNOWN),
        (
            "dev-hostile",
            "evil\nclient",
            "9.9\r\ninjected",
            CLIENT_INFO_INVALID,
            CLIENT_INFO_INVALID,
        ),
    ];

    for (dev_id, sw, ver, _, _) in cases {
        let _ = run_request_table(&hub, &url, dev_id, DeviceRole::ViewAndApprove, sw, ver);
    }

    hub.stop();

    let recorded = events.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for (dev_id, _, _, expected_sw, expected_ver) in cases {
        let has_event = |msg: &str, op: Option<&str>| {
            recorded.iter().any(|ev| {
                ev.message == msg
                    && ev.fields.get("device_id").map(String::as_str) == Some(dev_id)
                    && ev.fields.get("client_software").map(String::as_str) == Some(expected_sw)
                    && ev.fields.get("client_version").map(String::as_str) == Some(expected_ver)
                    && op.is_none_or(|want| ev.fields.get("operation").map(String::as_str) == Some(want))
            })
        };
        assert!(
            has_event("sync session connected", None),
            "missing connect log for {dev_id}"
        );
        assert!(
            has_event("panel file request failed", Some("fetch")),
            "missing fetch log for {dev_id}"
        );
        assert!(
            has_event("panel file request failed", Some("preview")),
            "missing preview log for {dev_id}"
        );
        assert!(
            has_event("panel file request failed", Some("upload")),
            "missing upload log for {dev_id}"
        );
        assert!(
            has_event("folder list request failed", None),
            "missing folder list log for {dev_id}"
        );
        assert!(
            has_event("repository clone request failed", Some("repo_search")),
            "missing repo search log for {dev_id}"
        );
        assert!(
            has_event("repository clone request failed", Some("repo_clone")),
            "missing repo clone log for {dev_id}"
        );
    }

    // Verify no private paths, queries, or raw hostile strings leaked into any log line.
    for ev in recorded.iter() {
        for val in ev.fields.values() {
            assert!(!val.contains("secret-fetch.png"), "file path leaked: {val}");
            assert!(!val.contains("secret-preview.png"), "preview path leaked: {val}");
            assert!(!val.contains("private-dir"), "folder path leaked: {val}");
            assert!(!val.contains("private-repo"), "repo source/query leaked: {val}");
            assert!(!val.contains("private-clone-dest"), "clone destination leaked: {val}");
            assert!(!val.contains("injected"), "raw hostile client_version leaked: {val}");
            assert!(
                !val.contains("evil\nclient"),
                "raw hostile client_software leaked: {val}"
            );
        }
    }
}
