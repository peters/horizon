use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use browserctl_core::BrowserCommand;
use horizon_core::Terminal;
use horizon_core::browser::{BrowserPanelState, BrowserStatus};
use horizon_core::sync::{SyncConfig, SyncRole, SyncRuntime};
use horizon_core::{Attention, Board, Panel, PanelContent, PanelId, PanelKind, PanelOptions};
use horizon_relay::{RelayConfig, build_authenticated_ws_request, start_relay, ws_transport_config};
use horizon_sync_protocol::{
    MAX_WS_MESSAGE_BYTES, PeerMessage, RelayMessage, SyncClientCommand, SyncEventPayload, SyncTerminalContent,
    SyncTerminalDelta,
};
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

fn seed_multi_panel_full_scrollback_board(panel_count: usize) -> Board {
    let mut board = Board::new();
    let ws = board.create_workspace("heavy-scrollback");
    for idx in 0..panel_count {
        let lines: Vec<String> = (0..5_000)
            .map(|row| format!("\x1b[0;1;36m[panel-{idx}] line-{row:04} payload-0123456789abcdef\x1b[0m"))
            .collect();
        let (tx, _rx) = std::sync::mpsc::sync_channel(8);
        let term = Terminal::spawn_synced_mirror(24, 100, &lines, false, tx, Arc::new(AtomicBool::new(true)));
        let pid = PanelId((idx + 1) as u64);
        let mut panel = Panel::from_content(pid, ws, PanelKind::Shell, PanelContent::Terminal(term));
        panel.local_id = format!("heavy-panel-{idx}");
        panel.title = format!("Heavy {idx}");
        board.panels.push(panel);
        if let Some(w) = board.workspace_mut(ws) {
            w.panels.push(pid);
        }
    }
    board
}

#[test]
fn loopback_syncs_multi_panel_full_scrollback_and_incremental_appends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let mut host_board = seed_multi_panel_full_scrollback_board(5);
    let mut host_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Host,
        url: url.clone(),
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "host-heavy".to_string(),
        device_name: "heavy-workstation".to_string(),
        cache_path: dir.path().join("host-heavy-cache.json"),
    })
    .expect("start heavy host");

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = host_sync.tick(&mut host_board);
            host_sync.is_online()
        }),
        "heavy host did not connect"
    );
    std::thread::sleep(Duration::from_millis(350));
    assert!(
        host_sync.is_online(),
        "heavy host must remain connected after multi-panel push"
    );

    let mut client_board = Board::new();
    let mut client_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Client,
        url,
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "client-heavy".to_string(),
        device_name: "heavy-mirror".to_string(),
        cache_path: dir.path().join("client-heavy-cache.json"),
    })
    .expect("start heavy client");

    assert!(
        pump_until(Duration::from_secs(8), || {
            let _ = host_sync.tick(&mut host_board);
            let _ = client_sync.tick(&mut client_board);
            client_board.panels.len() == 5
                && (0..5).all(|idx| {
                    let expected_tail = format!("[panel-{idx}] line-4999");
                    client_board
                        .panels
                        .iter()
                        .find(|p| p.local_id == format!("heavy-panel-{idx}"))
                        .and_then(Panel::terminal)
                        .is_some_and(|t| t.last_lines_text(5).contains(&expected_tail))
                })
        }),
        "client did not catch up all 5 full-scrollback panels across chunked Snapshot/SnapshotChunk"
    );

    // Append 1 line to panel 0 and verify incremental tail delta applies cleanly.
    if let Some(term) = host_board.panels[0].terminal_mut() {
        let (mut cur, _) = term.ansi_styled_lines(5_000);
        cur.push("\x1b[0;1;32m[panel-0] incremental-tail-marker\x1b[0m".to_string());
        term.replace_synced_lines(&cur);
    }
    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = host_sync.tick(&mut host_board);
            let _ = client_sync.tick(&mut client_board);
            client_board
                .panels
                .iter()
                .find(|p| p.local_id == "heavy-panel-0")
                .and_then(Panel::terminal)
                .is_some_and(|t| t.last_lines_text(5).contains("incremental-tail-marker"))
        }),
        "incremental tail delta did not propagate to heavy client"
    );
}

fn connect_raw_peer(
    url: &str,
    hello: &PeerMessage,
) -> tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>> {
    let req = build_authenticated_ws_request(url, RELAY_TOKEN).expect("req");
    let (mut ws, _) = tungstenite::client::connect_with_config(req, Some(ws_transport_config()), 3).expect("connect");
    if let tungstenite::stream::MaybeTlsStream::Plain(tcp) = ws.get_ref() {
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(80)));
    }
    ws.send(Message::Text(serde_json::to_string(hello).expect("json").into()))
        .expect("send hello");
    let _welcome = ws.read().expect("welcome");
    ws
}

fn run_unanswered_command_cycle(
    url: &str,
    client_ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    cycle: u32,
) {
    let mut host_ws = connect_raw_peer(
        url,
        &PeerMessage::HostHello {
            host_id: format!("silent-host-{cycle}"),
            host_name: "Silent Host".to_string(),
            token: RELAY_TOKEN.to_string(),
        },
    );
    for idx in 0..40u32 {
        client_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::ClientCommand {
                    command: SyncClientCommand::TerminalInput {
                        command_id: format!("cmd-{cycle}-{idx}"),
                        panel_id: "p1".to_string(),
                        data_b64: "eQo=".to_string(),
                        expected_rev: None,
                    },
                })
                .expect("json")
                .into(),
            ))
            .expect("send cmd");
    }
    std::thread::sleep(Duration::from_millis(40));
    let _ = host_ws.close(None);
    drop(host_ws);

    let mut rejections = 0usize;
    let deadline = Instant::now() + Duration::from_secs(4);
    while rejections < 40 && Instant::now() < deadline {
        if let Ok(Message::Text(text)) = client_ws.read()
            && let Ok(RelayMessage::CommandResult { accepted: false, .. }) = serde_json::from_str(&text)
        {
            rejections += 1;
        }
    }
    assert_eq!(
        rejections, 40,
        "all 40 in-flight commands in cycle {cycle} must fail on host disconnect"
    );
}

#[test]
fn loopback_fails_inflight_commands_on_host_disconnect_without_leaking_pending_slots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let mut client_ws = connect_raw_peer(
        &url,
        &PeerMessage::ClientHello {
            client_id: "persistent-client".to_string(),
            client_name: "Persistent Mirror".to_string(),
            token: RELAY_TOKEN.to_string(),
            since_seq: 0,
        },
    );
    let _initial_snap = client_ws.read().expect("initial snapshot");

    // 8 host restart cycles × 40 unanswered commands = 320 (> MAX_PENDING_COMMANDS = 256).
    for cycle in 0..8u32 {
        run_unanswered_command_cycle(&url, &mut client_ws, cycle);
    }

    let mut live_host = connect_raw_peer(
        &url,
        &PeerMessage::HostHello {
            host_id: "live-host".to_string(),
            host_name: "Live Host".to_string(),
            token: RELAY_TOKEN.to_string(),
        },
    );
    client_ws
        .send(Message::Text(
            serde_json::to_string(&PeerMessage::ClientCommand {
                command: SyncClientCommand::CreateWorkspace {
                    command_id: "cmd-final-ok".to_string(),
                    name: "Recovered".to_string(),
                },
            })
            .expect("json")
            .into(),
        ))
        .expect("send final cmd");

    let forwarded = pump_until(Duration::from_secs(3), || {
        if let Ok(Message::Text(t)) = live_host.read()
            && let Ok(RelayMessage::ForwardCommand { command, .. }) = serde_json::from_str(&t)
        {
            live_host
                .send(Message::Text(
                    serde_json::to_string(&PeerMessage::HostCommandResult {
                        command_id: command.command_id().to_string(),
                        accepted: true,
                        reason: None,
                    })
                    .expect("json")
                    .into(),
                ))
                .expect("ack");
            return true;
        }
        false
    });
    assert!(
        forwarded,
        "live host did not receive forwarded command after 320 prior drops"
    );

    let accepted = pump_until(Duration::from_secs(3), || {
        matches!(
            client_ws
                .read()
                .ok()
                .and_then(|m| m.into_text().ok())
                .and_then(|t| serde_json::from_str::<RelayMessage>(&t).ok()),
            Some(RelayMessage::CommandResult { ref command_id, accepted: true, .. }) if command_id == "cmd-final-ok"
        )
    });
    assert!(
        accepted,
        "client did not receive accepted CommandResult after 320 prior drops"
    );
}

#[test]
fn relay_evicts_stalled_slow_client_when_outbound_queue_overflows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let mut stalled_client = connect_raw_peer(
        &url,
        &PeerMessage::ClientHello {
            client_id: "stalled-client".to_string(),
            client_name: "Stalled".to_string(),
            token: RELAY_TOKEN.to_string(),
            since_seq: 0,
        },
    );
    let _ = stalled_client.read().expect("initial snapshot");

    let mut host_ws = connect_raw_peer(
        &url,
        &PeerMessage::HostHello {
            host_id: "burst-host".to_string(),
            host_name: "Burst Host".to_string(),
            token: RELAY_TOKEN.to_string(),
        },
    );
    for rev in 1..=540u64 {
        host_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::HostPush {
                    updates: vec![SyncEventPayload::TerminalFull {
                        content: SyncTerminalContent {
                            panel_id: "p1".to_string(),
                            rev,
                            lines: vec![format!("rev-{rev}")],
                        },
                    }],
                })
                .expect("json")
                .into(),
            ))
            .expect("push");
    }
    std::thread::sleep(Duration::from_millis(120));

    let mut saw_close_or_err = false;
    for _ in 0..600 {
        match stalled_client.read() {
            Ok(Message::Close(_)) | Err(_) => {
                saw_close_or_err = true;
                break;
            }
            Ok(_) => {}
        }
    }
    assert!(
        saw_close_or_err,
        "relay must close stalled client when outbound queue overflows"
    );
}

fn single_panel_board_update(rev: u64, line_count: usize) -> SyncEventPayload {
    SyncEventPayload::BoardUpdated {
        workspaces: vec![horizon_sync_protocol::SyncWorkspace {
            id: "ws-gap".to_string(),
            name: "GapTest".to_string(),
            color_idx: 0,
            position: [0.0, 0.0],
            layout: None,
            active: true,
            panels: vec![horizon_sync_protocol::SyncPanelSummary {
                id: "p1".to_string(),
                workspace_id: "ws-gap".to_string(),
                name: "Shell".to_string(),
                title: "Shell".to_string(),
                kind: horizon_sync_protocol::SyncPanelKind::Shell,
                attention: horizon_sync_protocol::SyncAttention::Idle,
                rev,
                rows: 24,
                cols: 80,
                position: [0.0, 0.0],
                size: [640.0, 420.0],
                line_count,
                browser_url: None,
                browser_loading: false,
                handoff_reason: None,
            }],
        }],
    }
}

#[test]
fn client_resyncs_cleanly_after_base_rev_gap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let mut host_ws = connect_raw_peer(
        &url,
        &PeerMessage::HostHello {
            host_id: "gap-host".to_string(),
            host_name: "Gap Host".to_string(),
            token: RELAY_TOKEN.to_string(),
        },
    );
    host_ws
        .send(Message::Text(
            serde_json::to_string(&PeerMessage::HostPush {
                updates: vec![
                    single_panel_board_update(1, 1),
                    SyncEventPayload::TerminalFull {
                        content: SyncTerminalContent {
                            panel_id: "p1".to_string(),
                            rev: 1,
                            lines: vec!["base-line".to_string()],
                        },
                    },
                ],
            })
            .expect("json")
            .into(),
        ))
        .expect("push base");

    let mut client_board = Board::new();
    let mut client_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Client,
        url,
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "gap-client".to_string(),
        device_name: "Gap Client".to_string(),
        cache_path: dir.path().join("gap-cache.json"),
    })
    .expect("start client");

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = client_sync.tick(&mut client_board);
            client_board
                .panels
                .first()
                .and_then(Panel::terminal)
                .is_some_and(|t| t.last_lines_text(5).contains("base-line"))
        }),
        "client did not catch up initial base-line"
    );

    // Inject a delta with an intentionally mismatched base_rev -> client detects gap, reconnects, and resyncs snapshot.
    host_ws
        .send(Message::Text(
            serde_json::to_string(&PeerMessage::HostPush {
                updates: vec![SyncEventPayload::TerminalDelta {
                    delta: SyncTerminalDelta {
                        panel_id: "p1".to_string(),
                        base_rev: 9999,
                        rev: 2,
                        dropped_top: 0,
                        replace_from: 1,
                        lines: vec!["recovered-after-gap".to_string()],
                    },
                }],
            })
            .expect("json")
            .into(),
        ))
        .expect("push gap delta");

    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = client_sync.tick(&mut client_board);
            client_board
                .panels
                .first()
                .and_then(Panel::terminal)
                .is_some_and(|t| t.last_lines_text(5).contains("recovered-after-gap"))
        }),
        "client did not resync cleanly after base_rev gap"
    );
}

type RawWs = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn push_large_browser_frame_burst(host_ws: &mut RawWs) {
    let large_png_b64 = "A".repeat(280_000);
    for batch_idx in 0..27u64 {
        let updates: Vec<SyncEventPayload> = (0..20u64)
            .map(|offset| SyncEventPayload::BrowserFrame {
                frame: horizon_sync_protocol::SyncBrowserFrame {
                    panel_id: "b1".to_string(),
                    rev: batch_idx * 20 + offset + 1,
                    width: 640,
                    height: 480,
                    png_b64: large_png_b64.clone(),
                    url: "https://example.com/video".to_string(),
                    title: "Stream".to_string(),
                },
            })
            .collect();
        host_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::HostPush { updates })
                    .expect("json")
                    .into(),
            ))
            .expect("push large frame batch");
    }
}

fn push_single_terminal_state(host_ws: &mut RawWs, rev: u64, text: &str) {
    host_ws
        .send(Message::Text(
            serde_json::to_string(&PeerMessage::HostPush {
                updates: vec![
                    single_panel_board_update(rev, 1),
                    SyncEventPayload::TerminalFull {
                        content: SyncTerminalContent {
                            panel_id: "p1".to_string(),
                            rev,
                            lines: vec![text.to_string()],
                        },
                    },
                ],
            })
            .expect("json")
            .into(),
        ))
        .expect("push terminal state");
}

#[test]
fn client_reconnect_after_more_than_512_large_events_falls_back_to_snapshot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        RELAY_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let mut host_ws = connect_raw_peer(
        &url,
        &PeerMessage::HostHello {
            host_id: "burst-host".to_string(),
            host_name: "Burst Host".to_string(),
            token: RELAY_TOKEN.to_string(),
        },
    );
    push_single_terminal_state(&mut host_ws, 1, "before-sleep");

    let cache_path = dir.path().join("burst-client-cache.json");
    let mut client_board = Board::new();
    let mut client_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Client,
        url: url.clone(),
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "burst-client".to_string(),
        device_name: "Burst Client".to_string(),
        cache_path: cache_path.clone(),
    })
    .expect("start client");
    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = client_sync.tick(&mut client_board);
            client_board
                .panels
                .first()
                .and_then(Panel::terminal)
                .is_some_and(|t| t.last_lines_text(5).contains("before-sleep"))
        }),
        "client did not receive initial state before offline burst"
    );
    drop(client_sync);
    drop(client_board);

    push_large_browser_frame_burst(&mut host_ws);
    push_single_terminal_state(&mut host_ws, 2, "after-540-large-events");
    std::thread::sleep(Duration::from_millis(80));

    let mut woke_board = Board::new();
    let mut woke_sync = SyncRuntime::try_start_headless(SyncConfig {
        role: SyncRole::Client,
        url,
        token: RELAY_TOKEN.to_string(),
        token_is_explicit: true,
        device_id: "burst-client".to_string(),
        device_name: "Burst Client".to_string(),
        cache_path,
    })
    .expect("restart client with cached since_seq");
    assert!(
        pump_until(Duration::from_secs(6), || {
            let _ = woke_sync.tick(&mut woke_board);
            woke_sync.is_online()
                && woke_board
                    .panels
                    .first()
                    .and_then(Panel::terminal)
                    .is_some_and(|t| t.last_lines_text(5).contains("after-540-large-events"))
        }),
        "reconnected client did not fall back to full snapshot after > 512 large events"
    );
}
