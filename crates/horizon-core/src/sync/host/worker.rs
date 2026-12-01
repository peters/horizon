use std::collections::{HashMap, HashSet};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    HELLO_TIMEOUT_MS, MAX_LABEL_CHARS, MAX_PENDING_COMMANDS, MAX_SYNC_SCROLLBACK_LINES, PeerMessage, RelayMessage,
    SyncAttention, SyncBrowserFrame, SyncEventPayload, SyncPanelSummary, SyncTerminalContent, SyncWorkspace,
    chunk_updates_for_push, compute_terminal_delta_with_base, sanitize_label,
};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

use super::{HostBoardMeta, HostMailbox, HostPanelMeta, PendingBrowserFrame};
use crate::sync::browser_bridge::encode_rgb_png_base64;
use crate::sync::transport::{connect_authenticated_ws, set_stream_timeouts};
use crate::sync::{SyncConfig, SyncWake};

const RECONNECT_DELAY: Duration = Duration::from_millis(1200);
const TERMINAL_POLL_INTERVAL: Duration = Duration::from_millis(100);
const BROWSER_FRAME_INTERVAL: Duration = Duration::from_millis(160);

struct TrackedTerminal {
    rev: u64,
    last_output_gen: u64,
    lines: Vec<String>,
    last_scan: Instant,
}

struct TrackedBrowser {
    rev: u64,
    frame_seq: u64,
    last_push: Instant,
}

struct StagedTerminalCommit {
    panel_id: String,
    rev: u64,
    output_gen: u64,
    lines: Vec<String>,
}

#[derive(Default)]
struct WorkerSessionState {
    terminals: HashMap<String, TrackedTerminal>,
    browsers: HashMap<String, TrackedBrowser>,
    staged_browsers: HashMap<String, PendingBrowserFrame>,
    known_panels: HashSet<String>,
    last_board_snapshot: Vec<SyncWorkspace>,
    force_full_sync: bool,
}

pub(super) fn host_worker_loop(
    config: &SyncConfig,
    mailbox: &Arc<Mutex<HostMailbox>>,
    connected: &AtomicBool,
    stop: &AtomicBool,
    wake: &SyncWake,
) {
    let mut conn_epoch = 0u64;

    while !stop.load(Ordering::Acquire) {
        let Ok(mut ws) = connect_authenticated_ws(&config.url, &config.token) else {
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        };

        let hello = PeerMessage::HostHello {
            host_id: config.device_id.clone(),
            host_name: config.device_name.clone(),
            token: config.token.clone(),
        };
        let Ok(hello_json) = serde_json::to_string(&hello) else {
            return;
        };
        if ws.send(Message::Text(hello_json.into())).is_err() || !await_host_welcome(&mut ws, stop) {
            let _ = ws.close(None);
            sleep_interruptibly(stop, RECONNECT_DELAY);
            continue;
        }
        set_stream_timeouts(&ws, Duration::from_millis(25), Duration::from_secs(5));

        conn_epoch = conn_epoch.wrapping_add(1);
        {
            let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.command_results.retain(|r| r.conn_epoch == conn_epoch);
            guard.force_full_sync = false;
        }

        let mut session = WorkerSessionState {
            force_full_sync: true,
            ..WorkerSessionState::default()
        };
        connected.store(true, Ordering::Release);
        wake();

        run_connected_host_loop(&mut ws, mailbox, &mut session, conn_epoch, stop, wake);

        let _ = ws.close(None);
        if connected.swap(false, Ordering::AcqRel) {
            wake();
        }
        sleep_interruptibly(stop, RECONNECT_DELAY);
    }
}

fn await_host_welcome(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(HELLO_TIMEOUT_MS);
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        match ws.read() {
            Ok(Message::Text(text)) => {
                return matches!(
                    serde_json::from_str::<RelayMessage>(text.as_str()),
                    Ok(RelayMessage::Welcome { .. })
                );
            }
            Ok(Message::Ping(p)) => {
                if ws.send(Message::Pong(p)).is_err() {
                    return false;
                }
            }
            Ok(Message::Close(_)) => return false,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return false,
        }
    }
    false
}

fn run_connected_host_loop(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    mailbox: &Arc<Mutex<HostMailbox>>,
    session: &mut WorkerSessionState,
    conn_epoch: u64,
    stop: &AtomicBool,
    wake: &SyncWake,
) {
    while !stop.load(Ordering::Acquire) {
        if !flush_command_results(ws, mailbox, conn_epoch) {
            return;
        }
        if !export_and_send_board_updates(ws, mailbox, session) {
            return;
        }
        if !encode_and_send_browser_frames(ws, session) {
            return;
        }

        match ws.read() {
            Ok(Message::Text(text)) => {
                if !handle_relay_text_on_host(ws, mailbox, conn_epoch, wake, text.as_str()) {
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

fn flush_command_results(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    mailbox: &Arc<Mutex<HostMailbox>>,
    conn_epoch: u64,
) -> bool {
    let results = {
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut guard.command_results)
    };
    for res in results {
        if res.conn_epoch != conn_epoch {
            continue;
        }
        let msg = PeerMessage::HostCommandResult {
            command_id: res.command_id,
            accepted: res.accepted,
            reason: res.reason,
        };
        if let Ok(json) = serde_json::to_string(&msg)
            && ws.send(Message::Text(json.into())).is_err()
        {
            return false;
        }
    }
    true
}

fn export_and_send_board_updates(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    mailbox: &Arc<Mutex<HostMailbox>>,
    session: &mut WorkerSessionState,
) -> bool {
    let (board_meta, ui_forced, incoming_browsers) = {
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let forced = std::mem::replace(&mut guard.force_full_sync, false);
        let browsers = std::mem::take(&mut guard.browser_frames);
        (guard.board_meta.clone(), forced, browsers)
    };
    if ui_forced {
        session.force_full_sync = true;
    }
    for (panel_id, bf) in incoming_browsers {
        session.staged_browsers.insert(panel_id, bf);
    }

    let Some(meta) = board_meta else {
        return true;
    };

    let now = Instant::now();
    let mut updates = Vec::new();
    let mut commits = Vec::new();
    let mut live_ids = HashSet::new();

    for ws_meta in &meta.workspaces {
        for panel in &ws_meta.panels {
            live_ids.insert(panel.id.clone());
            if let Some((maybe_payload, commit)) = scan_panel_terminal_on_worker(session, panel, now) {
                if let Some(payload) = maybe_payload {
                    updates.push(payload);
                }
                commits.push(commit);
            }
        }
    }

    let removed_ids: Vec<String> = session.known_panels.difference(&live_ids).cloned().collect();
    for old_id in &removed_ids {
        updates.push(SyncEventPayload::PanelRemoved {
            panel_id: old_id.clone(),
        });
    }

    let snapshot = build_worker_snapshot(&meta, session, &commits);
    let board_changed = session.force_full_sync || snapshot != session.last_board_snapshot;
    if board_changed {
        updates.insert(
            0,
            SyncEventPayload::BoardUpdated {
                workspaces: snapshot.clone(),
            },
        );
    }

    for batch in chunk_updates_for_push(updates) {
        let Ok(json) = serde_json::to_string(&PeerMessage::HostPush { updates: batch }) else {
            return false;
        };
        if ws.send(Message::Text(json.into())).is_err() {
            return false;
        }
    }

    // Advance tracked revisions ONLY after every batch was written to the socket.
    commit_staged_terminals(mailbox, session, commits, &removed_ids, live_ids, snapshot, now);
    true
}

fn scan_panel_terminal_on_worker(
    session: &WorkerSessionState,
    panel: &HostPanelMeta,
    now: Instant,
) -> Option<(Option<SyncEventPayload>, StagedTerminalCommit)> {
    let handle = panel.term_handle.as_ref()?;
    let cur_gen = handle.output_generation();
    let tracked = session.terminals.get(&panel.id);
    let is_new = tracked.is_none();
    let changed = tracked.is_none_or(|t| t.last_output_gen != cur_gen);
    let throttled_ready = tracked.is_none_or(|t| now.saturating_duration_since(t.last_scan) >= TERMINAL_POLL_INTERVAL);

    if !(session.force_full_sync || is_new || (changed && throttled_ready)) {
        return None;
    }

    let (lines, _) = handle.ansi_styled_lines(MAX_SYNC_SCROLLBACK_LINES);
    match tracked {
        Some(prev) if !session.force_full_sync => {
            if prev.lines == lines {
                return Some((
                    None,
                    StagedTerminalCommit {
                        panel_id: panel.id.clone(),
                        rev: prev.rev,
                        output_gen: cur_gen,
                        lines,
                    },
                ));
            }
            let next_rev = prev.rev.wrapping_add(1);
            let delta = compute_terminal_delta_with_base(&panel.id, &prev.lines, &lines, prev.rev, next_rev);
            Some((
                Some(SyncEventPayload::TerminalDelta { delta }),
                StagedTerminalCommit {
                    panel_id: panel.id.clone(),
                    rev: next_rev,
                    output_gen: cur_gen,
                    lines,
                },
            ))
        }
        prev_opt => {
            let next_rev = prev_opt.map_or(1, |t| t.rev.wrapping_add(1));
            Some((
                Some(SyncEventPayload::TerminalFull {
                    content: SyncTerminalContent {
                        panel_id: panel.id.clone(),
                        rev: next_rev,
                        lines: lines.clone(),
                    },
                }),
                StagedTerminalCommit {
                    panel_id: panel.id.clone(),
                    rev: next_rev,
                    output_gen: cur_gen,
                    lines,
                },
            ))
        }
    }
}

fn build_worker_snapshot(
    meta: &HostBoardMeta,
    session: &WorkerSessionState,
    commits: &[StagedTerminalCommit],
) -> Vec<SyncWorkspace> {
    let staged_map: HashMap<&str, &StagedTerminalCommit> = commits.iter().map(|c| (c.panel_id.as_str(), c)).collect();

    meta.workspaces
        .iter()
        .map(|ws| {
            let panels = ws
                .panels
                .iter()
                .map(|p| {
                    let (rev, line_count) = if let Some(staged) = staged_map.get(p.id.as_str()) {
                        (staged.rev, staged.lines.len())
                    } else if let Some(tracked) = session.terminals.get(&p.id) {
                        (tracked.rev, tracked.lines.len())
                    } else if let Some(browser) = session.browsers.get(&p.id) {
                        (browser.rev, 0)
                    } else {
                        (1, 0)
                    };
                    let attention = if p.check_tail_prompt
                        && p.term_handle
                            .as_ref()
                            .is_some_and(crate::terminal::SyncTermHandle::has_unanswered_tail_prompt)
                    {
                        SyncAttention::NeedsYou
                    } else {
                        p.base_attention
                    };
                    SyncPanelSummary {
                        id: p.id.clone(),
                        workspace_id: p.workspace_id.clone(),
                        name: p.name.clone(),
                        title: p.title.clone(),
                        kind: p.kind,
                        attention,
                        rev,
                        rows: p.rows,
                        cols: p.cols,
                        position: p.position,
                        size: p.size,
                        line_count,
                        browser_url: p.browser_url.clone(),
                        browser_loading: p.browser_loading,
                        handoff_reason: p.handoff_reason.clone(),
                    }
                })
                .collect();
            SyncWorkspace {
                id: ws.id.clone(),
                name: ws.name.clone(),
                color_idx: ws.color_idx,
                position: ws.position,
                layout: ws.layout.clone(),
                active: ws.active,
                panels,
            }
        })
        .collect()
}

fn commit_staged_terminals(
    mailbox: &Arc<Mutex<HostMailbox>>,
    session: &mut WorkerSessionState,
    commits: Vec<StagedTerminalCommit>,
    removed_ids: &[String],
    live_ids: HashSet<String>,
    snapshot: Vec<SyncWorkspace>,
    now: Instant,
) {
    for old_id in removed_ids {
        session.terminals.remove(old_id);
        session.browsers.remove(old_id);
        session.staged_browsers.remove(old_id);
    }
    for commit in commits {
        session.terminals.insert(
            commit.panel_id,
            TrackedTerminal {
                rev: commit.rev,
                last_output_gen: commit.output_gen,
                lines: commit.lines,
                last_scan: now,
            },
        );
    }
    session.known_panels = live_ids;
    session.last_board_snapshot = snapshot;
    session.force_full_sync = false;

    let rev_snapshot: HashMap<String, u64> = session.terminals.iter().map(|(k, v)| (k.clone(), v.rev)).collect();
    let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.terminal_revs = rev_snapshot;
}

fn encode_and_send_browser_frames(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    session: &mut WorkerSessionState,
) -> bool {
    if session.staged_browsers.is_empty() {
        return true;
    }
    let now = Instant::now();
    let due_ids: Vec<String> = session
        .staged_browsers
        .iter()
        .filter(|(panel_id, pending)| {
            let tracked = session.browsers.get(panel_id.as_str());
            tracked.is_none_or(|b| {
                b.frame_seq != pending.frame_seq && now.saturating_duration_since(b.last_push) >= BROWSER_FRAME_INTERVAL
            })
        })
        .map(|(id, _)| id.clone())
        .collect();

    for panel_id in due_ids {
        let Some(pending) = session.staged_browsers.remove(&panel_id) else {
            continue;
        };
        let next_rev = session.browsers.get(&panel_id).map_or(1, |b| b.rev.wrapping_add(1));
        let Some(png_b64) = encode_rgb_png_base64(pending.frame.width, pending.frame.height, &pending.frame.rgb) else {
            continue;
        };
        let msg = PeerMessage::HostPush {
            updates: vec![SyncEventPayload::BrowserFrame {
                frame: SyncBrowserFrame {
                    panel_id: panel_id.clone(),
                    rev: next_rev,
                    width: pending.frame.width,
                    height: pending.frame.height,
                    png_b64,
                    url: pending.url,
                    title: pending.title,
                },
            }],
        };
        let Ok(json) = serde_json::to_string(&msg) else {
            return false;
        };
        if ws.send(Message::Text(json.into())).is_err() {
            return false;
        }
        session.browsers.insert(
            panel_id,
            TrackedBrowser {
                rev: next_rev,
                frame_seq: pending.frame_seq,
                last_push: now,
            },
        );
    }
    true
}

fn handle_relay_text_on_host(
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    mailbox: &Arc<Mutex<HostMailbox>>,
    conn_epoch: u64,
    wake: &SyncWake,
    text: &str,
) -> bool {
    let Ok(RelayMessage::ForwardCommand { command, .. }) = serde_json::from_str::<RelayMessage>(text) else {
        return true;
    };
    let rejected_id = {
        let mut guard = mailbox.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.inbound_commands.len() >= MAX_PENDING_COMMANDS {
            Some(sanitize_label(command.command_id(), MAX_LABEL_CHARS))
        } else {
            guard.inbound_commands.push_back((conn_epoch, command));
            None
        }
    };
    if let Some(command_id) = rejected_id {
        let rej = PeerMessage::HostCommandResult {
            command_id,
            accepted: false,
            reason: Some("host command queue is full".to_string()),
        };
        if let Ok(json) = serde_json::to_string(&rej)
            && ws.send(Message::Text(json.into())).is_err()
        {
            return false;
        }
    } else {
        wake();
    }
    true
}

fn sleep_interruptibly(stop: &AtomicBool, total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(50));
    }
}
