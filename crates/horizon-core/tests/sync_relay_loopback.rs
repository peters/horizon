use std::time::{Duration, Instant};

use browserctl_core::BrowserCommand;
use horizon_core::browser::{BrowserPanelState, BrowserStatus};
use horizon_core::sync::{SyncConfig, SyncRole, SyncRuntime};
use horizon_core::{Attention, Board, Panel, PanelContent, PanelId, PanelKind, PanelOptions};
use horizon_relay::{RelayConfig, build_authenticated_ws_request, start_relay};
use horizon_sync_protocol::{MAX_WS_MESSAGE_BYTES, PeerMessage, RelayMessage};
use tungstenite::Message;
use tungstenite::http::StatusCode;

const RELAY_TOKEN: &str = "integration-relay-token-9876543210";

fn pump_until(timeout: Duration, mut step: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if step() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn loopback_rejects_missing_or_invalid_tokens_and_oversized_ws_payloads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    // 1. Missing Authorization header -> HTTP 401 before WebSocket upgrade.
    let err_missing = tungstenite::connect(&url).expect_err("unauthenticated connect must fail");
    assert!(
        matches!(err_missing, tungstenite::Error::Http(ref r) if r.status() == StatusCode::UNAUTHORIZED),
        "expected 401 for missing header, got {err_missing:?}"
    );

    // 2. Invalid Bearer token -> HTTP 401 before WebSocket upgrade.
    let bad_req = build_authenticated_ws_request(&url, "wrong-secret-token-value-0000").expect("req");
    let err_wrong = tungstenite::connect(bad_req).expect_err("wrong bearer token must fail");
    assert!(
        matches!(err_wrong, tungstenite::Error::Http(ref r) if r.status() == StatusCode::UNAUTHORIZED),
        "expected 401 for wrong header, got {err_wrong:?}"
    );

    // 3. Valid Bearer header + mismatched ClientHello token -> unauthorized error & close.
    let mismatch_req = build_authenticated_ws_request(&url, RELAY_TOKEN).expect("req");
    let (mut mismatch_ws, _) = tungstenite::connect(mismatch_req).expect("upgrade ok");
    mismatch_ws
        .send(Message::Text(
            serde_json::to_string(&PeerMessage::ClientHello {
                client_id: "c-bad".to_string(),
                client_name: "Spoof".to_string(),
                token: "mismatched-hello-token-value-1111".to_string(),
                since_seq: 0,
            })
            .expect("json")
            .into(),
        ))
        .expect("send hello");
    let reply_text = mismatch_ws.read().expect("error frame").into_text().expect("utf8");
    let reply: RelayMessage = serde_json::from_str(&reply_text).expect("parse relay error");
    assert!(matches!(reply, RelayMessage::Error { ref code, .. } if code == "unauthorized"));

    // 4. Oversized WebSocket payload (> MAX_WS_MESSAGE_BYTES) -> relay drops offending socket cleanly.
    let oversize_req = build_authenticated_ws_request(&url, RELAY_TOKEN).expect("req");
    let (mut oversize_ws, _) = tungstenite::connect(oversize_req).expect("upgrade ok");
    oversize_ws
        .send(Message::Text(
            serde_json::to_string(&PeerMessage::HostHello {
                host_id: "h-oversize".to_string(),
                host_name: "Host".to_string(),
                token: RELAY_TOKEN.to_string(),
            })
            .expect("json")
            .into(),
        ))
        .expect("send hello");
    let _welcome = oversize_ws.read().expect("welcome");

    let oversized_frame = "A".repeat(MAX_WS_MESSAGE_BYTES + 8192);
    let _ = oversize_ws.send(Message::Text(oversized_frame.into()));
    let mut disconnected = false;
    for _ in 0..12 {
        if matches!(oversize_ws.read(), Ok(Message::Close(_)) | Err(_)) {
            disconnected = true;
            break;
        }
    }
    assert!(disconnected, "oversized frame must disconnect offending socket");
}

fn spawn_test_claude_panel(host_board: &mut Board) -> PanelId {
    let ws = host_board.create_workspace("horizon-sync");
    let host_panel_id = host_board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Command,
                name: Some("Claude Agent".to_string()),
                command: Some("/bin/sh".to_string()),
                args: vec![
                    "-c".to_string(),
                    "printf '\\033[1;32mSTEP-ONE\\033[0m\\nAllow action? [y/n]\\n'; cat".to_string(),
                ],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn host panel");
    if let Some(p) = host_board.panel_mut(host_panel_id) {
        p.kind = PanelKind::Claude;
    }
    host_panel_id
}

fn verify_reconnect_catch_up(
    url: String,
    client_cache: std::path::PathBuf,
    host_board: &mut Board,
    host_sync: &mut SyncRuntime,
    host_panel_id: PanelId,
    mirrored_local_id: &str,
) {
    if let Some(host_panel) = host_board.panel_mut(host_panel_id) {
        host_panel.write_input(b"written-while-disconnected\n");
    }
    assert!(
        pump_until(Duration::from_secs(4), || {
            let _ = host_board.process_output();
            let _ = host_sync.tick_with_attention(host_board, |_| Attention::Done);
            host_board
                .panel(host_panel_id)
                .and_then(Panel::terminal)
                .is_some_and(|t| {
                    t.full_text_lines(30)
                        .0
                        .iter()
                        .any(|l| l.contains("written-while-disconnected"))
                })
        }),
        "host did not process post-disconnect output"
    );
    std::thread::sleep(Duration::from_millis(120));
    let _ = host_sync.tick_with_attention(host_board, |_| Attention::Done);

    let mut reconnected_board = Board::new();
    let mut reconnected_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Client,
        url,
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "client-node-1".to_string(),
        device_name: "mirror-1".to_string(),
        cache_path: client_cache,
    })
    .expect("start reconnected client");

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = host_board.process_output();
            let _ = host_sync.tick_with_attention(host_board, |_| Attention::Done);
            let _ = reconnected_board.process_output();
            let _ = reconnected_sync.tick(&mut reconnected_board);
            reconnected_board
                .panels
                .first()
                .and_then(Panel::terminal)
                .is_some_and(|t| {
                    t.full_text_lines(30)
                        .0
                        .iter()
                        .any(|l| l.contains("written-while-disconnected"))
                })
                && reconnected_sync.synced_panel_attention(mirrored_local_id) == Some(Attention::Done)
        }),
        "reconnected client did not recover missed delta and Done attention"
    );
}

#[test]
fn loopback_syncs_ansi_scrollback_attention_keystrokes_and_recovers_across_reconnect() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let mut host_board = Board::new();
    let host_panel_id = spawn_test_claude_panel(&mut host_board);
    let mut host_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Host,
        url: url.clone(),
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "host-node".to_string(),
        device_name: "workstation-1".to_string(),
        cache_path: dir.path().join("host-cache.json"),
    })
    .expect("start host");

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = host_board.process_output();
            let _ = host_sync.tick_with_attention(&mut host_board, |_| Attention::NeedsYou);
            host_sync.is_online()
                && host_board
                    .panel(host_panel_id)
                    .and_then(Panel::terminal)
                    .is_some_and(|t| t.full_text_lines(20).0.iter().any(|l| l.contains("Allow action?")))
        }),
        "host panel did not initialize"
    );
    std::thread::sleep(Duration::from_millis(120));
    let _ = host_board.process_output();
    let _ = host_sync.tick_with_attention(&mut host_board, |_| Attention::NeedsYou);
    std::thread::sleep(Duration::from_millis(80));

    let client_cache = dir.path().join("client-cache.json");
    let mut client_board = Board::new();
    let mut client_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Client,
        url: url.clone(),
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "client-node-1".to_string(),
        device_name: "mirror-1".to_string(),
        cache_path: client_cache.clone(),
    })
    .expect("start client");

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = host_board.process_output();
            let _ = host_sync.tick_with_attention(&mut host_board, |_| Attention::NeedsYou);
            let _ = client_board.process_output();
            let _ = client_sync.tick(&mut client_board);
            client_board.panels.first().and_then(Panel::terminal).is_some_and(|t| {
                let (styled, _) = t.ansi_styled_lines(20);
                styled.iter().any(|l| l.contains("STEP-ONE") && l.contains("\x1b["))
                    && styled.iter().any(|l| l.contains("Allow action?"))
            })
        }),
        "client did not catch up ANSI scrollback from RelayStore"
    );

    let mirrored_local_id = client_board.panels[0].local_id.clone();
    assert_eq!(
        client_sync.synced_panel_attention(&mirrored_local_id),
        Some(Attention::NeedsYou)
    );

    client_board.panels[0].write_input(b"yes-proceed-now\n");
    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = host_board.process_output();
            let _ = host_sync.tick_with_attention(&mut host_board, |_| Attention::Working);
            let _ = client_board.process_output();
            let _ = client_sync.tick(&mut client_board);
            client_board
                .panels
                .first()
                .and_then(Panel::terminal)
                .is_some_and(|t| t.full_text_lines(30).0.iter().any(|l| l.contains("yes-proceed-now")))
                && client_sync.synced_panel_attention(&mirrored_local_id) == Some(Attention::Working)
        }),
        "client keystrokes or Working attention transition did not round-trip"
    );

    drop(client_sync);
    drop(client_board);

    verify_reconnect_catch_up(
        url,
        client_cache,
        &mut host_board,
        &mut host_sync,
        host_panel_id,
        &mirrored_local_id,
    );

    if let Some(mut panel) = host_board.panels.pop() {
        let _ = panel.shutdown_with_timeout(Duration::from_secs(2));
    }
}

fn seed_host_browser_board(width: u32, height: u32, expected_rgb: &[u8]) -> (Board, PanelId) {
    let mut host_board = Board::new();
    let ws = host_board.create_workspace("web");
    let mut host_browser = BrowserPanelState::inert();
    host_browser.panel_local_id = "browser-panel-1".to_string();
    host_browser.status = BrowserStatus::Ready;
    host_browser.url = Some("https://example.com/start".to_string());
    host_browser.title = "Start Page".to_string();
    let _ = host_browser.frame_slot.store_rgb(width, height, expected_rgb.to_vec());

    let host_panel = Panel::from_content(
        PanelId(1),
        ws,
        PanelKind::Browser,
        PanelContent::Browser(Box::new(host_browser)),
    );
    let host_pid = host_panel.id;
    host_board.panels.push(host_panel);
    if let Some(p) = host_board.panel_mut(host_pid) {
        p.local_id = "browser-panel-1".to_string();
        p.title = "Docs Browser".to_string();
    }
    if let Some(w) = host_board.workspace_mut(ws) {
        w.panels.push(host_pid);
    }
    (host_board, host_pid)
}

#[test]
fn loopback_syncs_browser_frames_and_forwards_bounded_browser_actions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let width = 8u32;
    let height = 6u32;
    let expected_rgb: Vec<u8> = (0..(width * height * 3))
        .map(|v| u8::try_from(v % 251).unwrap_or(0))
        .collect();
    let (mut host_board, host_pid) = seed_host_browser_board(width, height, &expected_rgb);

    let mut host_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Host,
        url: url.clone(),
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "host-b1".to_string(),
        device_name: "host-web".to_string(),
        cache_path: dir.path().join("host-b-cache.json"),
    })
    .expect("start browser host");

    let mut client_board = Board::new();
    let mut client_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Client,
        url,
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "client-b1".to_string(),
        device_name: "client-web".to_string(),
        cache_path: dir.path().join("client-b-cache.json"),
    })
    .expect("start browser client");

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = host_sync.tick(&mut host_board);
            let _ = client_sync.tick(&mut client_board);
            client_sync.is_online()
                && client_board
                    .panels
                    .first()
                    .and_then(Panel::browser)
                    .and_then(|b| b.frame_slot.latest())
                    .is_some_and(|f| f.width == width && f.height == height && f.rgb == expected_rgb)
        }),
        "client did not receive decoded browser frame"
    );

    let client_browser = client_board.panels[0].browser().expect("client browser");
    assert!(client_browser.can_accept_commands());
    assert_eq!(client_browser.display_url(), "https://example.com/start");
    assert!(client_browser.try_send(BrowserCommand::Navigate("https://example.com/updated".to_string())));

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = client_sync.tick(&mut client_board);
            let _ = host_sync.tick(&mut host_board);
            host_board
                .panel(host_pid)
                .and_then(Panel::browser)
                .is_some_and(|b| b.display_url() == "https://example.com/updated")
        }),
        "safe browser navigation did not forward to host browser"
    );

    let client_browser = client_board.panels[0].browser().expect("client browser");
    let _ = client_browser.try_send(BrowserCommand::Navigate("javascript:alert(1)".to_string()));
    std::thread::sleep(Duration::from_millis(100));
    let _ = client_sync.tick(&mut client_board);
    let _ = host_sync.tick(&mut host_board);
    assert_eq!(
        host_board
            .panel(host_pid)
            .and_then(Panel::browser)
            .map(BrowserPanelState::display_url),
        Some("https://example.com/updated")
    );
}
