use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use browserctl_core::{BrowserButton, BrowserCommand, BrowserInput, BrowserModifiers};
use horizon_relay::{RelayConfig, start_relay};
use horizon_sync_protocol::MAX_BROWSER_FRAME_DIM;

use super::browser_bridge::{
    command_to_sync_action, decode_png_base64_rgb, encode_rgb_png_base64, sync_action_to_commands,
};
use super::{SyncConfig, SyncConfigError, SyncRole, SyncRuntime, derive_panel_attention};
use crate::Attention;
use crate::board::Board;
use crate::panel::{Panel, PanelContent, PanelId, PanelKind, PanelOptions};
use crate::terminal::Terminal;
use crate::workspace::WorkspaceId;

const VALID_TOKEN: &str = "unit-test-sync-token-0123456789";

#[test]
fn sync_config_validates_scheme_token_and_non_loopback_policy_and_redacts_debug() {
    let base = SyncConfig {
        role: SyncRole::Client,
        url: "ws://127.0.0.1:7878/ws".to_string(),
        token: VALID_TOKEN.to_string(),
        token_is_explicit: false,
        device_id: "dev-1".to_string(),
        device_name: "Test Laptop".to_string(),
        cache_path: PathBuf::from("/tmp/unused-cache.json"),
    };
    assert!(base.validate().is_ok());

    let debug_str = format!("{base:?}");
    assert!(!debug_str.contains(VALID_TOKEN));
    assert!(debug_str.contains("[REDACTED]"));

    let mut short_token = base.clone();
    short_token.token = "too-short".to_string();
    assert!(matches!(short_token.validate(), Err(SyncConfigError::InvalidToken(_))));

    let mut bad_scheme = base.clone();
    bad_scheme.url = "https://relay.example.com/ws".to_string();
    assert_eq!(bad_scheme.validate(), Err(SyncConfigError::UnsupportedScheme));

    let mut implicit_remote_ws = base.clone();
    implicit_remote_ws.url = "ws://10.20.30.40:7878/ws".to_string();
    implicit_remote_ws.token_is_explicit = false;
    assert_eq!(
        implicit_remote_ws.validate(),
        Err(SyncConfigError::NonLoopbackRequiresExplicitToken)
    );

    let mut explicit_remote_ws = implicit_remote_ws;
    explicit_remote_ws.token_is_explicit = true;
    assert!(explicit_remote_ws.validate().is_ok());

    let mut remote_wss = base;
    remote_wss.url = "wss://relay.example.com/ws".to_string();
    remote_wss.token_is_explicit = false;
    assert!(remote_wss.validate().is_ok());
}

#[test]
fn browser_bridge_png_roundtrip_and_rejects_dimension_mismatch_and_unsafe_actions() {
    let rgb: Vec<u8> = (0..(4 * 3 * 3)).map(|i| u8::try_from(i * 5).unwrap_or(0)).collect();
    let encoded = encode_rgb_png_base64(4, 3, &rgb).expect("encode 4x3 rgb");
    let decoded = decode_png_base64_rgb(4, 3, &encoded).expect("decode matching 4x3");
    assert_eq!(decoded, rgb);

    // Claiming different dimensions than the embedded PNG header is rejected before frame decode.
    assert!(decode_png_base64_rgb(2, 2, &encoded).is_none());
    assert!(decode_png_base64_rgb(0, 3, &encoded).is_none());
    assert!(decode_png_base64_rgb(MAX_BROWSER_FRAME_DIM + 1, 3, &encoded).is_none());

    // Unsafe URLs and non-finite coordinates are rejected.
    assert!(command_to_sync_action(&BrowserCommand::Navigate("javascript:alert(1)".to_string())).is_none());
    assert!(
        command_to_sync_action(&BrowserCommand::Input(BrowserInput::MousePress {
            x: f64::NAN,
            y: 10.0,
            button: BrowserButton::Left,
            click_count: 1,
            buttons: 1,
            modifiers: BrowserModifiers::none(),
        }))
        .is_none()
    );

    let nav = command_to_sync_action(&BrowserCommand::Navigate("https://example.com".to_string())).expect("safe nav");
    assert_eq!(sync_action_to_commands(&nav).len(), 1);
}

#[test]
fn event_driven_wake_fires_on_sync_and_leaves_zero_idle_repaint_timer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let relay = start_relay(&RelayConfig::new(
        "127.0.0.1:0".parse().expect("addr"),
        dir.path().join("relay.sqlite"),
        VALID_TOKEN.to_string(),
    ))
    .expect("start relay");
    let url = format!("ws://{}/ws", relay.local_addr());

    let host_wakes = Arc::new(AtomicUsize::new(0));
    let client_wakes = Arc::new(AtomicUsize::new(0));

    let mut host_board = Board::new();
    let ws = host_board.create_workspace("alpha");
    let _panel = host_board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Command,
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "printf 'wake-check\\n'; sleep 2".to_string()],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn command");

    let hw = Arc::clone(&host_wakes);
    let mut host_sync = SyncRuntime::try_start(
        SyncConfig {
            role: SyncRole::Host,
            url: url.clone(),
            token: VALID_TOKEN.to_string(),
            token_is_explicit: true,
            device_id: "host-u1".to_string(),
            device_name: "host-box".to_string(),
            cache_path: dir.path().join("host-cache.json"),
        },
        Arc::new(move || {
            hw.fetch_add(1, Ordering::AcqRel);
        }),
    )
    .expect("start host");

    let cw = Arc::clone(&client_wakes);
    let mut client_board = Board::new();
    let mut client_sync = SyncRuntime::try_start(
        SyncConfig {
            role: SyncRole::Client,
            url,
            token: VALID_TOKEN.to_string(),
            token_is_explicit: true,
            device_id: "client-u1".to_string(),
            device_name: "client-box".to_string(),
            cache_path: dir.path().join("client-cache.json"),
        },
        Arc::new(move || {
            cw.fetch_add(1, Ordering::AcqRel);
        }),
    )
    .expect("start client");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut synced = false;
    while Instant::now() < deadline {
        let _ = host_board.process_output();
        let _ = host_sync.tick(&mut host_board);
        let _ = client_board.process_output();
        let _ = client_sync.tick(&mut client_board);
        if client_board
            .panels
            .first()
            .and_then(|p| p.terminal())
            .is_some_and(|t| t.full_text_lines(20).0.iter().any(|line| line.contains("wake-check")))
        {
            synced = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(synced, "client did not receive terminal line");
    assert!(host_wakes.load(Ordering::Acquire) > 0, "host wake callback must fire");
    assert!(
        client_wakes.load(Ordering::Acquire) > 0,
        "client wake callback must fire"
    );

    // Once quiet, neither host nor client schedules any periodic repaint timer.
    let quiet_host = host_sync.tick(&mut host_board);
    let quiet_client = client_sync.tick(&mut client_board);
    assert_eq!(quiet_host.next_repaint_after, None);
    assert_eq!(quiet_client.next_repaint_after, None);

    if let Some(mut panel) = host_board.panels.pop() {
        let _ = panel.shutdown_with_timeout(Duration::from_secs(2));
    }
}

#[test]
fn derive_panel_attention_clears_needs_you_once_prompt_is_answered() {
    let (tx, _rx) = std::sync::mpsc::sync_channel(4);
    let writable = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let term = Terminal::spawn_synced_mirror(24, 80, &["Run suite? [y/n]: ".to_string()], false, tx, writable);
    let mut panel = Panel::from_content(
        PanelId(1),
        WorkspaceId(1),
        PanelKind::Codex,
        PanelContent::Terminal(term),
    );
    assert_eq!(
        derive_panel_attention(&panel, Attention::Idle),
        horizon_sync_protocol::SyncAttention::NeedsYou
    );

    panel
        .terminal_mut()
        .expect("term")
        .replace_synced_lines(&["Run suite? [y/n]: y".to_string(), "18/18 checks passed".to_string()]);
    assert_eq!(
        derive_panel_attention(&panel, Attention::Idle),
        horizon_sync_protocol::SyncAttention::Idle
    );
}
