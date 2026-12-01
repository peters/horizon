use std::collections::HashMap;
use std::io::Write as _;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_LABEL_CHARS, MAX_SYNC_PANEL_ANSI_BYTES, MAX_SYNC_SCROLLBACK_LINES, MAX_SYNC_TOTAL_PANELS, PeerMessage,
    RelayMessage, SyncBrowserFrame, SyncClientCommand, SyncEvent, SyncEventPayload, SyncTerminalContent,
    SyncTerminalDelta, apply_terminal_delta, sanitize_and_cap_scrollback, sanitize_ansi_sgr_line, sanitize_label,
    validate_and_sanitize_event_payload,
};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::{ClientMailbox, DecodedBrowserFrame, PersistedClientCache};
use crate::sync::browser_bridge::decode_png_base64_rgb;
use crate::sync::transport::{connect_authenticated_ws, set_stream_timeouts};
use crate::sync::{SyncConfig, SyncWake, read_regular_bounded};
use crate::terminal::PreparedSyncedGrid;

const RECONNECT_DELAY: Duration = Duration::from_millis(1200);
const MAX_CLIENT_CACHE_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Default)]
struct WorkerClientState {
    persisted: PersistedClientCache,
    grids: HashMap<String, PreparedSyncedGrid>,
}

enum DeltaApplyOutcome {
    AppendedInPlace,
    Rebuilt(PreparedSyncedGrid),
    RevGap,
}

pub(super) fn client_worker_loop(
    config: &SyncConfig,
    cmd_rx: &mpsc::Receiver<SyncClientCommand>,
    mailbox: &Arc<Mutex<ClientMailbox>>,
    stop: &AtomicBool,
    wake: &SyncWake,
) {
    let mut state = WorkerClientState {
        persisted: load_and_sanitize_cache(&config.cache_path),
        grids: HashMap::new(),
    };
    hydrate_cached_state(&mut state, mailbox, wake);

    while !stop.load(Ordering::Acquire) {
        let Ok(mut ws) = connect_authenticated_ws(&config.url, &config.token) else {
            mark_client_disconnected(mailbox, wake);
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        };

        let hello = PeerMessage::ClientHello {
            client_id: config.device_id.clone(),
            client_name: config.device_name.clone(),
            token: config.token.clone(),
            since_seq: state.persisted.last_seq,
        };
        let Ok(hello_json) = serde_json::to_string(&hello) else {
            return;
        };
        if ws.send(Message::Text(hello_json.into())).is_err() {
            let _ = ws.close(None);
            mark_client_disconnected(mailbox, wake);
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        }
        set_stream_timeouts(&ws, Duration::from_millis(40), Duration::from_secs(5));

        run_connected_client_loop(&mut ws, config, &mut state, cmd_rx, mailbox, stop, wake);

        let _ = ws.close(None);
        mark_client_disconnected(mailbox, wake);
        sleep_interruptibly(stop, RECONNECT_DELAY);
    }
}

fn hydrate_cached_state(state: &mut WorkerClientState, mailbox: &Arc<Mutex<ClientMailbox>>, wake: &SyncWake) {
    if state.persisted.workspaces.is_empty() {
        return;
    }
    let dims = panel_dims_from_workspaces(&state.persisted.workspaces, &HashMap::new());
    for (panel_id, term) in &state.persisted.terminals {
        let (rows, cols) = dims.get(panel_id).copied().unwrap_or((24, 80));
        let grid = PreparedSyncedGrid::build_from_sanitized(rows, cols, &term.lines);
        state.grids.insert(panel_id.clone(), grid);
    }
    let decoded_browsers = decode_browser_map(state.persisted.browsers.values());

    {
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.host_name.clone_from(&state.persisted.host_name);
        guard.workspaces.clone_from(&state.persisted.workspaces);
        guard.board_dirty = true;
        guard.all_grids.clone_from(&state.grids);
        guard.swapped_grids.clone_from(&state.grids);
        guard.all_browsers.clone_from(&decoded_browsers);
        guard.dirty_browsers = decoded_browsers;
    }
    wake();
}

fn mark_client_disconnected(mailbox: &Arc<Mutex<ClientMailbox>>, wake: &SyncWake) {
    let was_connected = {
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut guard.relay_connected, false)
    };
    if was_connected {
        wake();
    }
}

fn run_connected_client_loop(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    config: &SyncConfig,
    state: &mut WorkerClientState,
    cmd_rx: &mpsc::Receiver<SyncClientCommand>,
    mailbox: &Arc<Mutex<ClientMailbox>>,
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
                    && !handle_relay_msg_on_worker(msg, state, &config.cache_path, mailbox, wake)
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
    state: &mut WorkerClientState,
    cache_path: &Path,
    mailbox: &Arc<Mutex<ClientMailbox>>,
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
                state.persisted.host_name.clone_from(&clean_host);
            }
            {
                let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.relay_connected = true;
                guard.host_online = host_online;
                if clean_host.is_some() {
                    guard.host_name = clean_host;
                }
            }
            wake();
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
                state,
                cache_path,
                mailbox,
                wake,
            );
            true
        }
        RelayMessage::SnapshotChunk {
            seq,
            terminals,
            browser_frames,
        } => {
            handle_worker_snapshot_chunk(seq, terminals, browser_frames, state, cache_path, mailbox, wake);
            true
        }
        RelayMessage::Events { events } => handle_worker_events(events, state, cache_path, mailbox, wake),
        RelayMessage::Error { code, message } => {
            tracing::warn!(%code, %message, "relay closed client session with error");
            if code == "catchup_overflow" && state.persisted.last_seq != 0 {
                state.persisted.last_seq = 0;
                save_cache_private(cache_path, &state.persisted);
            }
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
    state: &mut WorkerClientState,
    cache_path: &Path,
    mailbox: &Arc<Mutex<ClientMailbox>>,
    wake: &SyncWake,
) {
    let Ok(SyncEventPayload::BoardUpdated {
        workspaces: clean_workspaces,
    }) = validate_and_sanitize_event_payload(SyncEventPayload::BoardUpdated { workspaces })
    else {
        return;
    };
    let clean_terminals = sanitize_terminal_vec(terminals);
    let clean_browsers = sanitize_browser_vec(browser_frames);
    let decoded_browsers = decode_browser_map(clean_browsers.iter());
    let clean_host = host_name
        .map(|n| sanitize_label(&n, MAX_LABEL_CHARS))
        .filter(|n| !n.is_empty());

    let observed_dims = {
        let guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.observed_dims.clone()
    };
    let dims = panel_dims_from_workspaces(&clean_workspaces, &observed_dims);

    let mut fresh_grids = HashMap::with_capacity(clean_terminals.len());
    for content in &clean_terminals {
        let (rows, cols) = dims.get(&content.panel_id).copied().unwrap_or((24, 80));
        let grid = PreparedSyncedGrid::build_from_sanitized(rows, cols, &content.lines);
        fresh_grids.insert(content.panel_id.clone(), grid);
    }
    for ws in &clean_workspaces {
        for p in &ws.panels {
            if p.kind != horizon_sync_protocol::SyncPanelKind::Browser && !fresh_grids.contains_key(&p.id) {
                let (rows, cols) = dims.get(&p.id).copied().unwrap_or((24, 80));
                fresh_grids.insert(p.id.clone(), PreparedSyncedGrid::build_from_sanitized(rows, cols, &[]));
            }
        }
    }

    state.persisted.last_seq = seq;
    if clean_host.is_some() {
        state.persisted.host_name.clone_from(&clean_host);
    }
    state.persisted.workspaces.clone_from(&clean_workspaces);
    state.persisted.terminals = clean_terminals.into_iter().map(|t| (t.panel_id.clone(), t)).collect();
    state.persisted.browsers = clean_browsers.into_iter().map(|b| (b.panel_id.clone(), b)).collect();
    state.grids.clone_from(&fresh_grids);
    save_cache_private(cache_path, &state.persisted);

    {
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.relay_connected = true;
        guard.host_online = host_online;
        if clean_host.is_some() {
            guard.host_name = clean_host;
        }
        guard.workspaces = clean_workspaces;
        guard.board_dirty = true;
        guard.all_grids.clone_from(&fresh_grids);
        guard.swapped_grids = fresh_grids;
        guard.appended_terminals.clear();
        guard.all_browsers.clone_from(&decoded_browsers);
        guard.dirty_browsers = decoded_browsers;
    }
    wake();
}

fn handle_worker_snapshot_chunk(
    seq: u64,
    terminals: Vec<SyncTerminalContent>,
    browser_frames: Vec<SyncBrowserFrame>,
    state: &mut WorkerClientState,
    cache_path: &Path,
    mailbox: &Arc<Mutex<ClientMailbox>>,
    wake: &SyncWake,
) {
    let clean_terminals = sanitize_terminal_vec(terminals);
    let clean_browsers = sanitize_browser_vec(browser_frames);
    let decoded_browsers = decode_browser_map(clean_browsers.iter());

    let observed_dims = {
        let guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.observed_dims.clone()
    };
    let dims = panel_dims_from_workspaces(&state.persisted.workspaces, &observed_dims);

    let mut chunk_grids = HashMap::with_capacity(clean_terminals.len());
    for content in clean_terminals {
        if state.persisted.terminals.len() >= MAX_SYNC_TOTAL_PANELS
            && !state.persisted.terminals.contains_key(&content.panel_id)
        {
            continue;
        }
        let (rows, cols) = dims.get(&content.panel_id).copied().unwrap_or((24, 80));
        let grid = PreparedSyncedGrid::build_from_sanitized(rows, cols, &content.lines);
        state.grids.insert(content.panel_id.clone(), grid.clone());
        chunk_grids.insert(content.panel_id.clone(), grid);
        state.persisted.terminals.insert(content.panel_id.clone(), content);
    }
    for frame in clean_browsers {
        if state.persisted.browsers.len() < MAX_SYNC_TOTAL_PANELS
            || state.persisted.browsers.contains_key(&frame.panel_id)
        {
            state.persisted.browsers.insert(frame.panel_id.clone(), frame);
        }
    }
    state.persisted.last_seq = state.persisted.last_seq.max(seq);
    save_cache_private(cache_path, &state.persisted);

    {
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.relay_connected = true;
        for (id, grid) in chunk_grids {
            guard.all_grids.insert(id.clone(), grid.clone());
            guard.swapped_grids.insert(id, grid);
        }
        for (id, decoded) in decoded_browsers {
            guard.all_browsers.insert(id.clone(), decoded.clone());
            guard.dirty_browsers.insert(id, decoded);
        }
    }
    wake();
}

fn handle_worker_events(
    events: Vec<SyncEvent>,
    state: &mut WorkerClientState,
    cache_path: &Path,
    mailbox: &Arc<Mutex<ClientMailbox>>,
    wake: &SyncWake,
) -> bool {
    let observed_dims = {
        let guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.observed_dims.clone()
    };
    let mut swapped_grids = HashMap::new();
    let mut appended_ids = Vec::new();
    let mut decoded_browsers = HashMap::new();
    let mut removed_ids = Vec::new();
    let mut board_changed = false;
    let mut applied_any = false;

    for ev in events {
        if state.persisted.last_seq > 0 && ev.seq != state.persisted.last_seq.saturating_add(1) {
            tracing::warn!(
                expected = state.persisted.last_seq.saturating_add(1),
                got = ev.seq,
                "sync event sequence gap detected; reconnecting for full snapshot"
            );
            state.persisted.last_seq = 0;
            return false;
        }
        let Ok(clean_payload) = validate_and_sanitize_event_payload(ev.payload) else {
            state.persisted.last_seq = ev.seq;
            continue;
        };
        if !apply_single_worker_event(
            state,
            &observed_dims,
            clean_payload,
            &mut swapped_grids,
            &mut appended_ids,
            &mut decoded_browsers,
            &mut removed_ids,
            &mut board_changed,
        ) {
            state.persisted.last_seq = 0;
            return false;
        }
        state.persisted.last_seq = ev.seq;
        applied_any = true;
    }

    if applied_any {
        save_cache_private(cache_path, &state.persisted);
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.relay_connected = true;
        if board_changed {
            guard.workspaces.clone_from(&state.persisted.workspaces);
            guard.board_dirty = true;
        }
        for old_id in removed_ids {
            guard.all_grids.remove(&old_id);
            guard.swapped_grids.remove(&old_id);
            guard.appended_terminals.remove(&old_id);
            guard.all_browsers.remove(&old_id);
            guard.dirty_browsers.remove(&old_id);
        }
        for (id, grid) in swapped_grids {
            guard.appended_terminals.remove(&id);
            guard.all_grids.insert(id.clone(), grid.clone());
            guard.swapped_grids.insert(id, grid);
        }
        for id in appended_ids {
            if !guard.swapped_grids.contains_key(&id) {
                guard.appended_terminals.insert(id);
            }
        }
        for (id, decoded) in decoded_browsers {
            guard.all_browsers.insert(id.clone(), decoded.clone());
            guard.dirty_browsers.insert(id, decoded);
        }
        drop(guard);
        wake();
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn apply_single_worker_event(
    state: &mut WorkerClientState,
    observed_dims: &HashMap<String, (u16, u16)>,
    payload: SyncEventPayload,
    swapped_grids: &mut HashMap<String, PreparedSyncedGrid>,
    appended_ids: &mut Vec<String>,
    decoded_browsers: &mut HashMap<String, DecodedBrowserFrame>,
    removed_ids: &mut Vec<String>,
    board_changed: &mut bool,
) -> bool {
    match payload {
        SyncEventPayload::BoardUpdated { workspaces } => {
            let dims = panel_dims_from_workspaces(&workspaces, observed_dims);
            for ws in &workspaces {
                for p in &ws.panels {
                    if p.kind != horizon_sync_protocol::SyncPanelKind::Browser && !state.grids.contains_key(&p.id) {
                        let (rows, cols) = dims.get(&p.id).copied().unwrap_or((24, 80));
                        let empty = PreparedSyncedGrid::build_from_sanitized(rows, cols, &[]);
                        state.grids.insert(p.id.clone(), empty.clone());
                        swapped_grids.insert(p.id.clone(), empty);
                    }
                }
            }
            state.persisted.workspaces = workspaces;
            *board_changed = true;
            true
        }
        SyncEventPayload::TerminalFull { content } => {
            if state.persisted.terminals.len() >= MAX_SYNC_TOTAL_PANELS
                && !state.persisted.terminals.contains_key(&content.panel_id)
            {
                return true;
            }
            let dims = panel_dims_from_workspaces(&state.persisted.workspaces, observed_dims);
            let (rows, cols) = dims.get(&content.panel_id).copied().unwrap_or((24, 80));
            let grid = PreparedSyncedGrid::build_from_sanitized(rows, cols, &content.lines);
            state.grids.insert(content.panel_id.clone(), grid.clone());
            swapped_grids.insert(content.panel_id.clone(), grid);
            state.persisted.terminals.insert(content.panel_id.clone(), content);
            true
        }
        SyncEventPayload::TerminalDelta { delta } => match apply_delta_on_worker(state, observed_dims, &delta) {
            DeltaApplyOutcome::AppendedInPlace => {
                appended_ids.push(delta.panel_id);
                true
            }
            DeltaApplyOutcome::Rebuilt(grid) => {
                swapped_grids.insert(delta.panel_id, grid);
                true
            }
            DeltaApplyOutcome::RevGap => false,
        },
        SyncEventPayload::BrowserFrame { frame } => {
            if (state.persisted.browsers.len() < MAX_SYNC_TOTAL_PANELS
                || state.persisted.browsers.contains_key(&frame.panel_id))
                && let Some(decoded) = decode_single_browser_frame(&frame)
            {
                decoded_browsers.insert(frame.panel_id.clone(), decoded);
                state.persisted.browsers.insert(frame.panel_id.clone(), frame);
            }
            true
        }
        SyncEventPayload::PanelRemoved { panel_id } => {
            state.persisted.terminals.remove(&panel_id);
            state.persisted.browsers.remove(&panel_id);
            state.grids.remove(&panel_id);
            removed_ids.push(panel_id);
            *board_changed = true;
            true
        }
    }
}

fn apply_delta_on_worker(
    state: &mut WorkerClientState,
    observed_dims: &HashMap<String, (u16, u16)>,
    delta: &SyncTerminalDelta,
) -> DeltaApplyOutcome {
    let Some(entry) = state.persisted.terminals.get_mut(&delta.panel_id) else {
        tracing::warn!(panel_id = %delta.panel_id, "terminal delta arrived before base content; resyncing");
        return DeltaApplyOutcome::RevGap;
    };
    if delta.base_rev != 0 && entry.rev != 0 && delta.base_rev != entry.rev {
        tracing::warn!(
            panel_id = %delta.panel_id,
            expected_base = entry.rev,
            got_base = delta.base_rev,
            "terminal delta base_rev mismatch; resyncing"
        );
        return DeltaApplyOutcome::RevGap;
    }

    let prev_len = entry.lines.len();
    let prev_bytes: usize = entry.lines.iter().map(String::len).sum();
    let clean_tail: Vec<String> = delta
        .lines
        .iter()
        .take(MAX_SYNC_SCROLLBACK_LINES)
        .map(|l| sanitize_ansi_sgr_line(l))
        .collect();
    let tail_bytes: usize = clean_tail.iter().map(String::len).sum();

    let can_append_in_place = delta.dropped_top == 0
        && prev_len > 0
        && delta.replace_from == prev_len
        && prev_len.saturating_add(clean_tail.len()) <= MAX_SYNC_SCROLLBACK_LINES
        && prev_bytes.saturating_add(tail_bytes) <= MAX_SYNC_PANEL_ANSI_BYTES;

    if can_append_in_place && let Some(grid) = state.grids.get(&delta.panel_id) {
        entry.lines.extend(clean_tail.iter().cloned());
        entry.rev = delta.rev;
        grid.append_sanitized_lines(&clean_tail);
        return DeltaApplyOutcome::AppendedInPlace;
    }

    apply_terminal_delta(&mut entry.lines, delta);
    entry.rev = delta.rev;
    let lines_snapshot = entry.lines.clone();
    let dims = panel_dims_from_workspaces(&state.persisted.workspaces, observed_dims);
    let (rows, cols) = dims.get(&delta.panel_id).copied().unwrap_or((24, 80));
    let rebuilt = PreparedSyncedGrid::build_from_sanitized(rows, cols, &lines_snapshot);
    state.grids.insert(delta.panel_id.clone(), rebuilt.clone());
    DeltaApplyOutcome::Rebuilt(rebuilt)
}

fn panel_dims_from_workspaces(
    workspaces: &[horizon_sync_protocol::SyncWorkspace],
    observed: &HashMap<String, (u16, u16)>,
) -> HashMap<String, (u16, u16)> {
    let mut out = HashMap::new();
    for ws in workspaces {
        for p in &ws.panels {
            let fallback = (p.rows.max(24), p.cols.max(80));
            let resolved = observed.get(&p.id).copied().unwrap_or(fallback);
            out.insert(p.id.clone(), resolved);
        }
    }
    out
}

fn sanitize_terminal_vec(terminals: Vec<SyncTerminalContent>) -> Vec<SyncTerminalContent> {
    terminals
        .into_iter()
        .take(MAX_SYNC_TOTAL_PANELS)
        .filter_map(
            |content| match validate_and_sanitize_event_payload(SyncEventPayload::TerminalFull { content }) {
                Ok(SyncEventPayload::TerminalFull { content }) => Some(content),
                _ => None,
            },
        )
        .collect()
}

fn sanitize_browser_vec(frames: Vec<SyncBrowserFrame>) -> Vec<SyncBrowserFrame> {
    frames
        .into_iter()
        .take(MAX_SYNC_TOTAL_PANELS)
        .filter_map(
            |frame| match validate_and_sanitize_event_payload(SyncEventPayload::BrowserFrame { frame }) {
                Ok(SyncEventPayload::BrowserFrame { frame }) => Some(frame),
                _ => None,
            },
        )
        .collect()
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
