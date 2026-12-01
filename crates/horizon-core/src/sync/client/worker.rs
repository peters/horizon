use std::collections::HashMap;
use std::io::Write as _;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_LABEL_CHARS, MAX_SYNC_TOTAL_PANELS, PeerMessage, RelayMessage, SyncBrowserFrame, SyncClientCommand, SyncEvent,
    SyncEventPayload, SyncTerminalContent, apply_terminal_delta, sanitize_and_cap_scrollback, sanitize_label,
    validate_and_sanitize_event_payload,
};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::{ClientInbound, DecodedBrowserFrame, PersistedClientCache};
use crate::sync::browser_bridge::decode_png_base64_rgb;
use crate::sync::transport::{connect_authenticated_ws, set_stream_timeouts};
use crate::sync::{SyncConfig, SyncWake, read_regular_bounded};

const RECONNECT_DELAY: Duration = Duration::from_millis(1200);
const MAX_CLIENT_CACHE_FILE_BYTES: u64 = 32 * 1024 * 1024;

pub(super) fn client_worker_loop(
    config: &SyncConfig,
    cmd_rx: &mpsc::Receiver<SyncClientCommand>,
    in_tx: &mpsc::SyncSender<ClientInbound>,
    stop: &AtomicBool,
    wake: &SyncWake,
) {
    let mut persisted = load_and_sanitize_cache(&config.cache_path);
    if !persisted.workspaces.is_empty() {
        let decoded = decode_browser_map(persisted.browsers.values());
        let terminals: Vec<SyncTerminalContent> = persisted.terminals.values().cloned().collect();
        if in_tx
            .try_send(ClientInbound::CachedHydration {
                host_name: persisted.host_name.clone(),
                workspaces: persisted.workspaces.clone(),
                terminals,
                decoded_browsers: decoded,
            })
            .is_ok()
        {
            wake();
        }
    }

    while !stop.load(Ordering::Acquire) {
        let Ok(mut ws) = connect_authenticated_ws(&config.url, &config.token) else {
            if in_tx.try_send(ClientInbound::Disconnected).is_ok() {
                wake();
            }
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        };

        let hello = PeerMessage::ClientHello {
            client_id: config.device_id.clone(),
            client_name: config.device_name.clone(),
            token: config.token.clone(),
            since_seq: persisted.last_seq,
        };
        let Ok(hello_json) = serde_json::to_string(&hello) else {
            return;
        };
        if ws.send(Message::Text(hello_json.into())).is_err() {
            let _ = ws.close(None);
            if in_tx.try_send(ClientInbound::Disconnected).is_ok() {
                wake();
            }
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        }
        set_stream_timeouts(&ws, Duration::from_millis(40), Duration::from_secs(5));

        run_connected_client_loop(&mut ws, config, &mut persisted, cmd_rx, in_tx, stop, wake);

        let _ = ws.close(None);
        if in_tx.try_send(ClientInbound::Disconnected).is_ok() {
            wake();
        }
        sleep_interruptibly(stop, RECONNECT_DELAY);
    }
}

fn run_connected_client_loop(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    config: &SyncConfig,
    persisted: &mut PersistedClientCache,
    cmd_rx: &mpsc::Receiver<SyncClientCommand>,
    in_tx: &mpsc::SyncSender<ClientInbound>,
    stop: &AtomicBool,
    wake: &SyncWake,
) {
    while !stop.load(Ordering::Acquire) {
        while let Ok(command) = cmd_rx.try_recv() {
            if let Ok(json) = serde_json::to_string(&PeerMessage::ClientCommand { command })
                && ws.send(Message::Text(json.into())).is_err()
            {
                return;
            }
        }

        match ws.read() {
            Ok(Message::Text(text)) => {
                if let Ok(msg) = serde_json::from_str::<RelayMessage>(text.as_str())
                    && !handle_relay_msg_on_worker(msg, persisted, &config.cache_path, in_tx, wake)
                {
                    return;
                }
            }
            Ok(Message::Ping(p)) => {
                if ws.send(Message::Pong(p)).is_err() {
                    return;
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

fn handle_relay_msg_on_worker(
    msg: RelayMessage,
    persisted: &mut PersistedClientCache,
    cache_path: &Path,
    in_tx: &mpsc::SyncSender<ClientInbound>,
    wake: &SyncWake,
) -> bool {
    match msg {
        RelayMessage::Welcome {
            host_online, host_name, ..
        }
        | RelayMessage::HostStatus { host_online, host_name } => {
            let clean_host = host_name
                .map(|n| sanitize_label(&n, MAX_LABEL_CHARS))
                .filter(|n| !n.is_empty());
            if clean_host.is_some() {
                persisted.host_name.clone_from(&clean_host);
            }
            if in_tx
                .try_send(ClientInbound::HostStatus {
                    host_online,
                    host_name: clean_host,
                })
                .is_ok()
            {
                wake();
            }
            true
        }
        RelayMessage::Snapshot {
            seq,
            host_online,
            host_name,
            workspaces,
            terminals,
            browser_frames,
        } => {
            handle_worker_snapshot(
                seq,
                host_online,
                host_name,
                workspaces,
                terminals,
                browser_frames,
                persisted,
                cache_path,
                in_tx,
                wake,
            );
            true
        }
        RelayMessage::Events { events } => {
            handle_worker_events(events, persisted, cache_path, in_tx, wake);
            true
        }
        RelayMessage::Error { code, message } => {
            tracing::warn!(%code, %message, "relay closed client session with error");
            false
        }
        _ => true,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_worker_snapshot(
    seq: u64,
    host_online: bool,
    host_name: Option<String>,
    workspaces: Vec<horizon_sync_protocol::SyncWorkspace>,
    terminals: Vec<SyncTerminalContent>,
    browser_frames: Vec<SyncBrowserFrame>,
    persisted: &mut PersistedClientCache,
    cache_path: &Path,
    in_tx: &mpsc::SyncSender<ClientInbound>,
    wake: &SyncWake,
) {
    let Ok(SyncEventPayload::BoardUpdated {
        workspaces: clean_workspaces,
    }) = validate_and_sanitize_event_payload(SyncEventPayload::BoardUpdated { workspaces })
    else {
        return;
    };
    let clean_terminals: Vec<SyncTerminalContent> = terminals
        .into_iter()
        .take(MAX_SYNC_TOTAL_PANELS)
        .filter_map(
            |content| match validate_and_sanitize_event_payload(SyncEventPayload::TerminalFull { content }) {
                Ok(SyncEventPayload::TerminalFull { content }) => Some(content),
                _ => None,
            },
        )
        .collect();
    let clean_browsers: Vec<SyncBrowserFrame> = browser_frames
        .into_iter()
        .take(MAX_SYNC_TOTAL_PANELS)
        .filter_map(
            |frame| match validate_and_sanitize_event_payload(SyncEventPayload::BrowserFrame { frame }) {
                Ok(SyncEventPayload::BrowserFrame { frame }) => Some(frame),
                _ => None,
            },
        )
        .collect();
    let decoded_browsers = decode_browser_map(clean_browsers.iter());
    let clean_host = host_name
        .map(|n| sanitize_label(&n, MAX_LABEL_CHARS))
        .filter(|n| !n.is_empty());

    persisted.last_seq = seq;
    if clean_host.is_some() {
        persisted.host_name.clone_from(&clean_host);
    }
    persisted.workspaces.clone_from(&clean_workspaces);
    persisted.terminals = clean_terminals
        .iter()
        .cloned()
        .map(|t| (t.panel_id.clone(), t))
        .collect();
    persisted.browsers = clean_browsers.into_iter().map(|b| (b.panel_id.clone(), b)).collect();
    save_cache_private(cache_path, persisted);

    if in_tx
        .try_send(ClientInbound::Snapshot {
            host_online,
            host_name: clean_host,
            workspaces: clean_workspaces,
            terminals: clean_terminals,
            decoded_browsers,
        })
        .is_ok()
    {
        wake();
    }
}

fn handle_worker_events(
    events: Vec<SyncEvent>,
    persisted: &mut PersistedClientCache,
    cache_path: &Path,
    in_tx: &mpsc::SyncSender<ClientInbound>,
    wake: &SyncWake,
) {
    let mut clean_events = Vec::with_capacity(events.len());
    let mut decoded_browsers = HashMap::new();

    for ev in events {
        let Ok(clean_payload) = validate_and_sanitize_event_payload(ev.payload) else {
            continue;
        };
        if let SyncEventPayload::BrowserFrame { ref frame } = clean_payload
            && let Some(decoded) = decode_single_browser_frame(frame)
        {
            decoded_browsers.insert(frame.panel_id.clone(), decoded);
        }
        persisted.last_seq = ev.seq;
        apply_worker_cache_event(persisted, &clean_payload);
        clean_events.push(SyncEvent {
            seq: ev.seq,
            payload: clean_payload,
        });
    }
    if !clean_events.is_empty() {
        save_cache_private(cache_path, persisted);
        if in_tx
            .try_send(ClientInbound::Events {
                events: clean_events,
                decoded_browsers,
            })
            .is_ok()
        {
            wake();
        }
    }
}

fn apply_worker_cache_event(cache: &mut PersistedClientCache, payload: &SyncEventPayload) {
    match payload {
        SyncEventPayload::BoardUpdated { workspaces } => cache.workspaces.clone_from(workspaces),
        SyncEventPayload::TerminalFull { content } => {
            if cache.terminals.len() < MAX_SYNC_TOTAL_PANELS || cache.terminals.contains_key(&content.panel_id) {
                cache.terminals.insert(content.panel_id.clone(), content.clone());
            }
        }
        SyncEventPayload::TerminalDelta { delta } => {
            if cache.terminals.len() < MAX_SYNC_TOTAL_PANELS || cache.terminals.contains_key(&delta.panel_id) {
                let entry = cache
                    .terminals
                    .entry(delta.panel_id.clone())
                    .or_insert_with(|| SyncTerminalContent {
                        panel_id: delta.panel_id.clone(),
                        rev: 0,
                        lines: Vec::new(),
                    });
                apply_terminal_delta(&mut entry.lines, delta);
                entry.rev = delta.rev;
            }
        }
        SyncEventPayload::BrowserFrame { frame } => {
            if cache.browsers.len() < MAX_SYNC_TOTAL_PANELS || cache.browsers.contains_key(&frame.panel_id) {
                cache.browsers.insert(frame.panel_id.clone(), frame.clone());
            }
        }
        SyncEventPayload::PanelRemoved { panel_id } => {
            cache.terminals.remove(panel_id);
            cache.browsers.remove(panel_id);
        }
    }
}

fn decode_browser_map<'a>(frames: impl Iterator<Item = &'a SyncBrowserFrame>) -> HashMap<String, DecodedBrowserFrame> {
    let mut map = HashMap::new();
    for frame in frames {
        if let Some(decoded) = decode_single_browser_frame(frame) {
            map.insert(frame.panel_id.clone(), decoded);
        }
    }
    map
}

fn decode_single_browser_frame(frame: &SyncBrowserFrame) -> Option<DecodedBrowserFrame> {
    let rgb = decode_png_base64_rgb(frame.width, frame.height, &frame.png_b64)?;
    Some(DecodedBrowserFrame {
        width: frame.width,
        height: frame.height,
        rgb,
        url: frame.url.clone(),
        title: frame.title.clone(),
    })
}

fn load_and_sanitize_cache(path: &Path) -> PersistedClientCache {
    let Some(raw) = read_regular_bounded(path, MAX_CLIENT_CACHE_FILE_BYTES) else {
        return PersistedClientCache::default();
    };
    let Ok(parsed) = serde_json::from_str::<PersistedClientCache>(&raw) else {
        return PersistedClientCache::default();
    };
    let clean_workspaces = match validate_and_sanitize_event_payload(SyncEventPayload::BoardUpdated {
        workspaces: parsed.workspaces,
    }) {
        Ok(SyncEventPayload::BoardUpdated { workspaces }) => workspaces,
        _ => Vec::new(),
    };
    let clean_terminals = parsed
        .terminals
        .into_iter()
        .take(MAX_SYNC_TOTAL_PANELS)
        .map(|(k, v)| {
            (
                k,
                SyncTerminalContent {
                    panel_id: v.panel_id,
                    rev: v.rev,
                    lines: sanitize_and_cap_scrollback(v.lines),
                },
            )
        })
        .collect();
    let clean_browsers = parsed
        .browsers
        .into_iter()
        .take(MAX_SYNC_TOTAL_PANELS)
        .filter_map(
            |(k, frame)| match validate_and_sanitize_event_payload(SyncEventPayload::BrowserFrame { frame }) {
                Ok(SyncEventPayload::BrowserFrame { frame }) => Some((k, frame)),
                _ => None,
            },
        )
        .collect();

    PersistedClientCache {
        last_seq: parsed.last_seq,
        host_name: parsed
            .host_name
            .map(|n| sanitize_label(&n, MAX_LABEL_CHARS))
            .filter(|n| !n.is_empty()),
        workspaces: clean_workspaces,
        terminals: clean_terminals,
        browsers: clean_browsers,
    }
}

fn save_cache_private(path: &Path, cache: &PersistedClientCache) {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        if let Ok(meta) = std::fs::symlink_metadata(parent)
            && meta.file_type().is_symlink()
        {
            return;
        }
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return;
    }
    let tmp: PathBuf = path.with_extension("json.tmp");
    if let Ok(meta) = std::fs::symlink_metadata(&tmp)
        && meta.file_type().is_symlink()
    {
        return;
    }
    let Ok(json) = serde_json::to_string(cache) else {
        return;
    };
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(&tmp) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        if file.write_all(json.as_bytes()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

fn sleep_interruptibly(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(50));
    }
}
