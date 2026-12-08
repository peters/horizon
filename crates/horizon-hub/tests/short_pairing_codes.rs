use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use horizon_hub::{
    DEFAULT_PAIRING_TTL_MS, DEVICE_ID_HEADER, DEVICE_NAME_HEADER, DEVICE_ROLE_HEADER, DEVICE_TOKEN_HEADER, HubConfig,
    HubError, HubStore, PAIRING_CODE_HEADER, build_bearer_ws_request, build_pairing_ws_request, start_hub, unix_now_ms,
    ws_transport_config,
};
use horizon_sync_protocol::{
    DeviceRole, EnvelopePayload, Hello, MAX_PAIRING_CODE_FAILED_ATTEMPTS, PAIRING_CODE_ALPHABET, PROTOCOL_VERSION,
    SyncEnvelope, decode_and_sanitize_envelope, encode_envelope, normalize_pairing_code,
};
use rusqlite::{Connection, params};
use tungstenite::HandshakeError;
use tungstenite::Message;
use tungstenite::client::{IntoClientRequest as _, client_with_config};
use tungstenite::http::HeaderValue;

fn fast_hub_config(db_path: std::path::PathBuf) -> HubConfig {
    let mut cfg = HubConfig::new("127.0.0.1:0".parse().expect("addr"), db_path);
    cfg.ping_interval = Duration::from_millis(250);
    cfg.silence_timeout = Duration::from_secs(5);
    cfg.hello_timeout = Duration::from_millis(1_000);
    cfg.flush_interval = Duration::from_millis(30);
    cfg
}

fn http_rejection_code(addr: SocketAddr, req: tungstenite::http::Request<()>) -> Option<u16> {
    match client_with_config(req, TcpStream::connect(addr).expect("tcp"), None) {
        Err(HandshakeError::Failure(tungstenite::Error::Http(resp))) => Some(resp.status().as_u16()),
        _ => None,
    }
}

fn raw_pairing_upgrade_request(url: &str, code: &str, device_id: Option<&str>) -> tungstenite::http::Request<()> {
    let mut req = url.into_client_request().expect("client req");
    let mut code_hdr = HeaderValue::from_str(code).expect("code hdr");
    code_hdr.set_sensitive(true);
    req.headers_mut().insert(PAIRING_CODE_HEADER, code_hdr);
    if let Some(id) = device_id {
        req.headers_mut()
            .insert(DEVICE_ID_HEADER, HeaderValue::from_str(id).expect("dev hdr"));
    }
    req.headers_mut()
        .insert(DEVICE_NAME_HEADER, HeaderValue::from_static("Probe"));
    req
}

#[test]
fn short_pairing_code_redeems_case_and_hyphen_variants_enforces_single_use_and_ten_minute_ttl() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hub.sqlite");
    let hub = start_hub(&fast_hub_config(db_path.clone())).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let issued = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::Full, "", 0, unix_now_ms()))
        .expect("issue short code");
    let raw_display = issued.pairing_code.as_str();
    assert_eq!(raw_display.len(), 9);
    assert_eq!(&raw_display[4..5], "-");
    for byte in raw_display.bytes().filter(|&b| b != b'-') {
        assert!(PAIRING_CODE_ALPHABET.contains(&byte));
    }

    let canonical = normalize_pairing_code(raw_display).expect("canonical");
    let raw_sqlite = std::fs::read(&db_path).expect("read sqlite");
    assert!(
        !raw_sqlite
            .windows(raw_display.len())
            .any(|w| w == raw_display.as_bytes())
    );
    assert!(!raw_sqlite.windows(canonical.len()).any(|w| w == canonical.as_bytes()));

    // Redeem in lowercase without hyphen over the WebSocket upgrade handshake.
    let lower_no_hyphen = canonical.to_ascii_lowercase();
    let req = build_pairing_ws_request(&url, &lower_no_hyphen, "dev-away-1", "Away Laptop").expect("pair req");
    let stream = TcpStream::connect(hub.local_addr()).expect("tcp");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("handshake timeout");
    let (mut ws, resp) = client_with_config(req, stream, Some(ws_transport_config())).expect("redeem lower");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)))
        .expect("timeout");
    assert!(resp.headers().contains_key(DEVICE_TOKEN_HEADER));
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION,
        device_id: "dev-away-1".into(),
        display_name: "Away Laptop".into(),
        role: DeviceRole::Full as i32,
        ..Default::default()
    };
    let hello_bytes = encode_envelope(&SyncEnvelope {
        payload: Some(EnvelopePayload::Hello(hello)),
    })
    .expect("encode hello");
    ws.send(Message::Binary(hello_bytes.into())).expect("send hello");
    let frame = ws.read().expect("welcome");
    let Message::Binary(bin) = frame else {
        panic!("expected binary Welcome");
    };
    assert!(matches!(
        decode_and_sanitize_envelope(&bin).expect("decode").payload,
        Some(EnvelopePayload::Welcome(_))
    ));

    // Single-use enforcement rejects any second attempt with 401 across all format variants.
    for replay in [raw_display.to_string(), lower_no_hyphen, canonical] {
        let dup = build_pairing_ws_request(&url, &replay, "dev-away-dup", "Dup").expect("dup req");
        assert_eq!(http_rejection_code(hub.local_addr(), dup), Some(401));
    }

    // Default TTL is 10 minutes (600_000 ms): valid at t0 + 599_999, expired at t0 + 600_000.
    let store_path = tmp.path().join("ttl.sqlite");
    let mut store = HubStore::open(&store_path).expect("open store");
    let t0 = 1_700_000_000_000_u64;
    assert_eq!(DEFAULT_PAIRING_TTL_MS, 600_000);
    let exp_code = store
        .create_pairing_code(DeviceRole::ViewAndApprove, "", 0, t0)
        .expect("ttl code");
    assert_eq!(exp_code.expires_at_ms, t0 + 600_000);
    assert!(
        store
            .redeem_pairing_code(&exp_code.pairing_code, "dev-exp", "Late", t0 + 600_000)
            .is_err()
    );
    let on_time = store
        .create_pairing_code(DeviceRole::ViewAndApprove, "", 0, t0)
        .expect("on time code");
    let lower_dash = on_time.pairing_code.to_ascii_lowercase();
    let redeemed = store
        .redeem_pairing_code(&lower_dash, "dev-ok", "On Time", t0 + 599_999)
        .expect("redeem before 10m expiry");
    assert_eq!(redeemed.info.device_id, "dev-ok");
}

#[test]
fn twenty_failed_pairing_attempts_cancel_all_active_codes_and_reject_real_code_with_401() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hub-cancel.sqlite");
    let hub = start_hub(&fast_hub_config(db_path.clone())).expect("start hub");
    let url = format!("ws://{}/sync", hub.local_addr());

    let (real_a, real_b) = hub
        .with_store(|s| {
            let now = unix_now_ms();
            Ok::<_, HubError>((
                s.create_pairing_code(DeviceRole::Full, "", 600_000, now)?
                    .pairing_code
                    .to_string(),
                s.create_pairing_code(DeviceRole::ViewAndApprove, "", 600_000, now)?
                    .pairing_code
                    .to_string(),
            ))
        })
        .expect("create two active codes");

    // 16 failed HTTP upgrade guesses (malformed codes, missing device-id, wrong short codes)
    // plus 4 failed store redemptions = 20 failed attempts (< 20 per-IP rate-limiter threshold
    // so attempt 21 over HTTP tests pairing cancellation directly and returns 401, not 429).
    let wrong_guess = if real_a == "2345-6789" && real_b == "2345-6789" {
        "3456-789A"
    } else if real_a == "2345-6789" || real_b == "2345-6789" {
        "4567-89AB"
    } else {
        "2345-6789"
    };

    for idx in 0..8 {
        let malformed = raw_pairing_upgrade_request(&url, "0000-0000", Some(&format!("dev-bad-{idx}")));
        assert_eq!(http_rejection_code(hub.local_addr(), malformed), Some(401));
    }
    let missing_dev = raw_pairing_upgrade_request(&url, wrong_guess, None);
    assert_eq!(http_rejection_code(hub.local_addr(), missing_dev), Some(401));
    for idx in 0..7 {
        let wrong_req =
            build_pairing_ws_request(&url, wrong_guess, &format!("dev-guess-{idx}"), "Guess").expect("wrong req");
        assert_eq!(http_rejection_code(hub.local_addr(), wrong_req), Some(401));
    }
    for idx in 0..4 {
        let res =
            hub.with_store(|s| s.redeem_pairing_code(wrong_guess, &format!("dev-store-{idx}"), "Guess", unix_now_ms()));
        assert!(matches!(res, Err(HubError::Auth(_))));
    }

    let conn = Connection::open(&db_path).expect("open sqlite");
    let counts: Vec<(i64, i64)> = conn
        .prepare("SELECT failed_attempts, expires_at_ms FROM pairing_codes")
        .expect("prep")
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("rows");
    assert_eq!(counts.len(), 2);
    let now_i = i64::try_from(unix_now_ms()).expect("i64");
    for (failures, exp_ms) in counts {
        assert_eq!(failures, i64::from(MAX_PAIRING_CODE_FAILED_ATTEMPTS));
        assert!(exp_ms <= now_i);
    }

    // Attempt 21 with real_a and attempt 22 with real_b are both rejected with HTTP 401!
    let req_a = build_pairing_ws_request(&url, &real_a, "dev-real-a", "Real A").expect("req a");
    assert_eq!(http_rejection_code(hub.local_addr(), req_a), Some(401));
    let req_b = build_pairing_ws_request(&url, &real_b, "dev-real-b", "Real B").expect("req b");
    assert_eq!(http_rejection_code(hub.local_addr(), req_b), Some(401));

    // Freshly issued code after cancellation works normally.
    let fresh = hub
        .with_store(|s| s.create_pairing_code(DeviceRole::ViewAndApprove, "", 600_000, unix_now_ms()))
        .expect("fresh code");
    let fresh_req = build_pairing_ws_request(&url, &fresh.pairing_code, "dev-fresh", "Fresh").expect("fresh req");
    let (_ws_fresh, fresh_resp) =
        client_with_config(fresh_req, TcpStream::connect(hub.local_addr()).expect("tcp"), None).expect("fresh ok");
    assert!(fresh_resp.headers().contains_key(DEVICE_TOKEN_HEADER));
}

#[test]
fn legacy_pairing_codes_table_without_failed_attempts_migrates_idempotently() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("legacy.sqlite");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let _ = opts.open(&db_path).expect("create 0600 db");
        let conn = Connection::open(&db_path).expect("open legacy");
        conn.execute_batch(
            "CREATE TABLE pairing_codes (code_id TEXT PRIMARY KEY, code_sha256 BLOB NOT NULL, role INTEGER NOT NULL, node_id TEXT NOT NULL, created_at_ms INTEGER NOT NULL, expires_at_ms INTEGER NOT NULL, redeemed_at_ms INTEGER, redeemed_device_id TEXT);",
        )
        .expect("legacy schema");
        conn.execute(
            "INSERT INTO pairing_codes (code_id, code_sha256, role, node_id, created_at_ms, expires_at_ms) VALUES ('pair-old', ?1, 1, '', 1000, 900000)",
            params![vec![0u8; 32]],
        )
        .expect("insert legacy row");
    }

    let mut store = HubStore::open(&db_path).expect("migrate legacy db");
    let _ = HubStore::open(&db_path).expect("idempotent second open");
    let code = store
        .create_pairing_code(DeviceRole::Full, "", 600_000, 2_000)
        .expect("issue after migration");
    let dev = store
        .redeem_pairing_code(
            &code.pairing_code.to_ascii_lowercase(),
            "dev-migrated",
            "Migrated",
            2_500,
        )
        .expect("redeem after migration");
    assert_eq!(dev.info.device_id, "dev-migrated");
}

#[test]
fn http_101_upgrade_sets_device_role_header_for_pairing_and_bearer_auth() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub = start_hub(&fast_hub_config(tmp.path().join("hub-roles.sqlite"))).expect("start hub");
    let addr = hub.local_addr();
    let url = format!("ws://{addr}/sync");

    for (role, dev_id, expected_hdr) in [
        (DeviceRole::ViewAndApprove, "dev-role-va", "view_and_approve"),
        (DeviceRole::Full, "dev-role-full", "full"),
    ] {
        let pair = hub
            .with_store(|s| s.create_pairing_code(role, "", 60_000, unix_now_ms()))
            .expect("create pairing code");
        let pair_req = build_pairing_ws_request(&url, &pair.pairing_code, dev_id, "Role Probe").expect("pair req");
        let (mut ws_pair, pair_resp) = client_with_config(
            pair_req,
            TcpStream::connect(addr).expect("tcp pair"),
            Some(ws_transport_config()),
        )
        .expect("pair upgrade");
        assert_eq!(pair_resp.status().as_u16(), 101);
        assert_eq!(
            pair_resp
                .headers()
                .get(DEVICE_ROLE_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some(expected_hdr)
        );
        let token = pair_resp
            .headers()
            .get(DEVICE_TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
            .expect("redeemed bearer token")
            .to_string();
        let _ = ws_pair.close(None);

        let bearer_req = build_bearer_ws_request(&url, &token).expect("bearer req");
        let (mut ws_bearer, bearer_resp) = client_with_config(
            bearer_req,
            TcpStream::connect(addr).expect("tcp bearer"),
            Some(ws_transport_config()),
        )
        .expect("bearer upgrade");
        assert_eq!(bearer_resp.status().as_u16(), 101);
        assert_eq!(
            bearer_resp
                .headers()
                .get(DEVICE_ROLE_HEADER)
                .and_then(|v| v.to_str().ok()),
            Some(expected_hdr)
        );
        assert!(!bearer_resp.headers().contains_key(DEVICE_TOKEN_HEADER));
        let _ = ws_bearer.close(None);
    }
}
