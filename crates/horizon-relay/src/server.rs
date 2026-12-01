use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    COMMAND_TIMEOUT_MS, HELLO_TIMEOUT_MS, MAX_CONCURRENT_CLIENTS, MAX_HELLO_MESSAGE_BYTES, MAX_LABEL_CHARS,
    MAX_PENDING_COMMANDS, MAX_PENDING_COMMANDS_PER_CLIENT, MAX_UPDATES_PER_PUSH, PeerMessage, RelayMessage,
    chunk_snapshot, chunk_sync_events, sanitize_label, validate_and_sanitize_client_command,
    validate_and_sanitize_event_payload, validate_sync_id,
};
use tungstenite::Message;
use tungstenite::handshake::server::{Callback, ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;

use crate::store::{CatchUp, RelayStore};
use crate::{RelayConfig, Result, extract_bearer_token, token_matches, ws_transport_config};

const OUTBOUND_QUEUE_CAPACITY: usize = 512;
const MAX_ACTIVE_SOCKETS: usize = MAX_CONCURRENT_CLIENTS + 4;
const PENDING_SWEEP_INTERVAL: Duration = Duration::from_secs(1);

struct HubState {
    store: RelayStore,
    host_generation: u64,
    host_name: Option<String>,
    host_tx: Option<mpsc::SyncSender<String>>,
    clients: HashMap<u64, ClientSlot>,
    pending_commands: HashMap<String, PendingCommand>,
    next_conn_id: u64,
}

struct ClientSlot {
    tx: mpsc::SyncSender<String>,
    disconnect: Arc<AtomicBool>,
}

struct PendingCommand {
    conn_id: u64,
    host_generation: u64,
    created_at: Instant,
}

struct ActiveSocketGuard {
    counter: Arc<AtomicUsize>,
}

impl Drop for ActiveSocketGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct RelayHandle {
    local_addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl RelayHandle {
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(100));
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the relay listener on a background thread and return its handle.
///
/// # Errors
/// Returns an error if configuration validation fails, or if the SQLite store
/// or TCP listener cannot be opened.
pub fn start_relay(config: &RelayConfig) -> Result<RelayHandle> {
    config.validate()?;
    let store = RelayStore::open(&config.db_path)?;
    let listener = TcpListener::bind(config.listen)?;
    let local_addr = listener.local_addr()?;
    listener.set_nonblocking(false)?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let active_sockets = Arc::new(AtomicUsize::new(0));
    let hub = Arc::new(Mutex::new(HubState {
        store,
        host_generation: 0,
        host_name: None,
        host_tx: None,
        clients: HashMap::new(),
        pending_commands: HashMap::new(),
        next_conn_id: 1,
    }));
    let token = Arc::new(config.token.clone());

    std::thread::Builder::new()
        .name("horizon-relay-accept".to_string())
        .spawn(move || {
            for incoming in listener.incoming() {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                match incoming {
                    Ok(stream) => {
                        let prev = active_sockets.fetch_add(1, Ordering::AcqRel);
                        if prev >= MAX_ACTIVE_SOCKETS {
                            active_sockets.fetch_sub(1, Ordering::AcqRel);
                            tracing::warn!("dropping incoming relay socket: connection limit reached");
                            continue;
                        }
                        let guard = ActiveSocketGuard {
                            counter: Arc::clone(&active_sockets),
                        };
                        let hub_clone = Arc::clone(&hub);
                        let token_clone = Arc::clone(&token);
                        let stop_clone = Arc::clone(&stop_flag);
                        if std::thread::Builder::new()
                            .name("horizon-relay-conn".to_string())
                            .spawn(move || {
                                let _socket_guard = guard;
                                handle_connection(stream, &hub_clone, &token_clone, &stop_clone);
                            })
                            .is_err()
                        {
                            tracing::warn!("failed to spawn relay connection worker thread");
                        }
                    }
                    Err(error) => {
                        tracing::debug!("relay accept error: {error}");
                    }
                }
            }
        })?;

    Ok(RelayHandle { local_addr, stop })
}

fn unauthorized_http_response() -> ErrorResponse {
    let mut response = ErrorResponse::new(Some("unauthorized".to_string()));
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    response
}

struct BearerAuthCallback<'a> {
    expected_token: &'a str,
}

impl Callback for BearerAuthCallback<'_> {
    fn on_request(self, req: &Request, response: Response) -> std::result::Result<Response, ErrorResponse> {
        let authorized = req
            .headers()
            .get("Authorization")
            .and_then(|val| val.to_str().ok())
            .and_then(extract_bearer_token)
            .is_some_and(|candidate| token_matches(self.expected_token, candidate));
        if !authorized {
            return Err(unauthorized_http_response());
        }
        Ok(response)
    }
}

fn handle_connection(mut stream: TcpStream, hub: &Arc<Mutex<HubState>>, expected_token: &str, stop: &AtomicBool) {
    let _ = stream.set_nodelay(true);
    let hello_timeout = Some(Duration::from_millis(HELLO_TIMEOUT_MS));
    let _ = stream.set_read_timeout(hello_timeout);
    let _ = stream.set_write_timeout(hello_timeout);

    let mut peek_buf = [0u8; 64];
    if let Ok(n) = stream.peek(&mut peek_buf)
        && let Ok(head) = std::str::from_utf8(&peek_buf[..n])
        && head.starts_with("GET /healthz ")
    {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        return;
    }

    let Ok(mut ws) = tungstenite::accept_hdr_with_config(
        stream,
        BearerAuthCallback { expected_token },
        Some(ws_transport_config()),
    ) else {
        return;
    };

    let Ok(first_msg) = ws.read() else {
        return;
    };
    let Message::Text(first_text) = first_msg else {
        let _ = send_direct_error(
            &mut ws,
            "expected_hello",
            "first message must be host_hello or client_hello",
        );
        return;
    };
    if first_text.len() > MAX_HELLO_MESSAGE_BYTES {
        let _ = send_direct_error(&mut ws, "hello_too_large", "hello payload exceeds size limit");
        return;
    }
    let Ok(hello) = serde_json::from_str::<PeerMessage>(first_text.as_str()) else {
        let _ = send_direct_error(&mut ws, "invalid_json", "invalid hello payload");
        return;
    };

    dispatch_authenticated_hello(ws, hello, hub, expected_token, stop);
}

fn dispatch_authenticated_hello(
    mut ws: tungstenite::WebSocket<TcpStream>,
    hello: PeerMessage,
    hub: &Arc<Mutex<HubState>>,
    expected_token: &str,
    stop: &AtomicBool,
) {
    match hello {
        PeerMessage::HostHello {
            host_id,
            host_name,
            token,
        } => {
            if !token_matches(expected_token, &token) {
                let _ = send_direct_error(&mut ws, "unauthorized", "invalid relay token");
                return;
            }
            if validate_sync_id(&host_id, "host_id").is_err() {
                let _ = send_direct_error(&mut ws, "invalid_id", "invalid host_id");
                return;
            }
            let clean_name = sanitize_label(&host_name, MAX_LABEL_CHARS);
            let resolved_name = if clean_name.is_empty() {
                "Horizon Host".to_string()
            } else {
                clean_name
            };
            run_host_session(ws, hub, resolved_name, stop);
        }
        PeerMessage::ClientHello {
            client_id,
            client_name: _,
            token,
            since_seq,
        } => {
            if !token_matches(expected_token, &token) {
                let _ = send_direct_error(&mut ws, "unauthorized", "invalid relay token");
                return;
            }
            if validate_sync_id(&client_id, "client_id").is_err() {
                let _ = send_direct_error(&mut ws, "invalid_id", "invalid client_id");
                return;
            }
            run_client_session(ws, hub, &client_id, since_seq, stop);
        }
        _ => {
            let _ = send_direct_error(
                &mut ws,
                "expected_hello",
                "first message must be host_hello or client_hello",
            );
        }
    }
}

fn run_host_session(
    ws: tungstenite::WebSocket<TcpStream>,
    hub: &Arc<Mutex<HubState>>,
    host_name: String,
    stop: &AtomicBool,
) {
    let (tx, rx) = mpsc::sync_channel::<String>(OUTBOUND_QUEUE_CAPACITY);
    let peer_disconnect = AtomicBool::new(false);
    let generation = {
        let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let prev_generation = guard.host_generation;
        if prev_generation != 0 {
            fail_pending_commands_for_host_generation(
                &mut guard,
                prev_generation,
                "previous host session replaced before command completed",
            );
        }
        guard.host_generation = prev_generation.wrapping_add(1);
        let generation = guard.host_generation;
        guard.host_name = Some(host_name.clone());
        guard.host_tx = Some(tx.clone());
        let latest_seq = guard.store.latest_seq().unwrap_or(0);
        if let Ok(welcome) = serde_json::to_string(&RelayMessage::Welcome {
            role: "host".to_string(),
            host_online: true,
            host_name: Some(host_name.clone()),
            latest_seq,
        }) {
            let _ = tx.try_send(welcome);
        }
        broadcast_to_clients(
            &mut guard,
            &RelayMessage::HostStatus {
                host_online: true,
                host_name: Some(host_name),
            },
        );
        generation
    };

    pump_websocket(
        ws,
        &rx,
        stop,
        &peer_disconnect,
        || {
            let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sweep_expired_pending_commands(&mut guard, Instant::now());
        },
        |msg| {
            handle_host_message(hub, msg);
        },
    );

    let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    fail_pending_commands_for_host_generation(&mut guard, generation, "host disconnected before command completed");
    if guard.host_generation == generation {
        guard.host_tx = None;
        let name = guard.host_name.clone();
        broadcast_to_clients(
            &mut guard,
            &RelayMessage::HostStatus {
                host_online: false,
                host_name: name,
            },
        );
    }
}

fn handle_host_message(hub: &Arc<Mutex<HubState>>, msg: PeerMessage) {
    match msg {
        PeerMessage::HostPush { updates } => {
            if updates.len() > MAX_UPDATES_PER_PUSH {
                tracing::warn!(
                    count = updates.len(),
                    max = MAX_UPDATES_PER_PUSH,
                    "dropping oversized host update batch"
                );
                return;
            }
            let mut validated = Vec::with_capacity(updates.len());
            for payload in updates {
                match validate_and_sanitize_event_payload(payload) {
                    Ok(clean) => validated.push(clean),
                    Err(error) => {
                        tracing::warn!("dropping invalid host sync payload: {error}");
                    }
                }
            }
            if validated.is_empty() {
                return;
            }
            let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sweep_expired_pending_commands(&mut guard, Instant::now());
            match guard.store.apply_updates(validated) {
                Ok(events) if !events.is_empty() => {
                    for chunk_msg in chunk_sync_events(events) {
                        broadcast_to_clients(&mut guard, &chunk_msg);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!("failed to persist host updates: {error}");
                }
            }
        }
        PeerMessage::HostCommandResult {
            command_id,
            accepted,
            reason,
        } => {
            if validate_sync_id(&command_id, "command_id").is_err() {
                return;
            }
            let clean_reason = reason
                .map(|r| sanitize_label(&r, MAX_LABEL_CHARS))
                .filter(|r| !r.is_empty());
            let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sweep_expired_pending_commands(&mut guard, Instant::now());
            if let Some(pending) = guard.pending_commands.remove(&command_id) {
                send_to_client_or_evict(
                    &mut guard,
                    pending.conn_id,
                    &RelayMessage::CommandResult {
                        command_id,
                        accepted,
                        reason: clean_reason,
                    },
                );
            }
        }
        PeerMessage::Ping { ts } => {
            let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sweep_expired_pending_commands(&mut guard, Instant::now());
            if let Some(host_tx) = &guard.host_tx
                && let Ok(json) = serde_json::to_string(&RelayMessage::Pong { ts })
            {
                let _ = host_tx.try_send(json);
            }
        }
        _ => {}
    }
}

fn run_client_session(
    mut ws: tungstenite::WebSocket<TcpStream>,
    hub: &Arc<Mutex<HubState>>,
    client_id: &str,
    since_seq: u64,
    stop: &AtomicBool,
) {
    let (tx, rx) = mpsc::sync_channel::<String>(OUTBOUND_QUEUE_CAPACITY);
    let disconnect = Arc::new(AtomicBool::new(false));
    let Some(conn_id) = register_client_and_enqueue_catchup(&mut ws, hub, since_seq, &tx, &disconnect) else {
        return;
    };

    pump_websocket(
        ws,
        &rx,
        stop,
        &disconnect,
        || {
            let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sweep_expired_pending_commands(&mut guard, Instant::now());
        },
        |msg| {
            handle_client_message(hub, conn_id, client_id, &tx, msg);
        },
    );

    let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clients.remove(&conn_id);
    guard.pending_commands.retain(|_, p| p.conn_id != conn_id);
}

fn register_client_and_enqueue_catchup(
    ws: &mut tungstenite::WebSocket<TcpStream>,
    hub: &Arc<Mutex<HubState>>,
    since_seq: u64,
    tx: &mpsc::SyncSender<String>,
    disconnect: &Arc<AtomicBool>,
) -> Option<u64> {
    let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.clients.len() >= MAX_CONCURRENT_CLIENTS {
        drop(guard);
        let _ = send_direct_error(ws, "too_many_clients", "maximum client connections reached");
        return None;
    }
    let conn_id = guard.next_conn_id;
    guard.next_conn_id = guard.next_conn_id.wrapping_add(1);
    let host_online = guard.host_tx.is_some();
    let host_name = guard.host_name.clone();
    let latest_seq = guard.store.latest_seq().unwrap_or(0);

    let Ok(welcome) = serde_json::to_string(&RelayMessage::Welcome {
        role: "client".to_string(),
        host_online,
        host_name: host_name.clone(),
        latest_seq,
    }) else {
        return None;
    };
    if tx.try_send(welcome).is_err() {
        return None;
    }

    if let Ok(catch_up) = guard.store.catch_up(since_seq) {
        let mut messages = match catch_up {
            CatchUp::Snapshot {
                seq,
                workspaces,
                terminals,
                browser_frames,
            } => chunk_snapshot(
                seq,
                host_online,
                host_name.clone(),
                workspaces,
                terminals,
                browser_frames,
            ),
            CatchUp::Events(events) => chunk_sync_events(events),
        };
        if messages.len() >= OUTBOUND_QUEUE_CAPACITY.saturating_sub(1)
            && let Ok(CatchUp::Snapshot {
                seq,
                workspaces,
                terminals,
                browser_frames,
            }) = guard.store.full_snapshot()
        {
            messages = chunk_snapshot(seq, host_online, host_name, workspaces, terminals, browser_frames);
        }
        for msg in messages {
            let Ok(json) = serde_json::to_string(&msg) else {
                return None;
            };
            if tx.try_send(json).is_err() {
                drop(guard);
                let _ = send_direct_error(ws, "catchup_overflow", "initial snapshot exceeded client queue");
                return None;
            }
        }
    }

    guard.clients.insert(
        conn_id,
        ClientSlot {
            tx: tx.clone(),
            disconnect: Arc::clone(disconnect),
        },
    );
    Some(conn_id)
}

fn handle_client_message(
    hub: &Arc<Mutex<HubState>>,
    conn_id: u64,
    client_id: &str,
    client_tx: &mpsc::SyncSender<String>,
    msg: PeerMessage,
) {
    match msg {
        PeerMessage::ClientCommand { command } => {
            forward_validated_client_command(hub, conn_id, client_id, client_tx, command);
        }
        PeerMessage::Ping { ts } => {
            let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            sweep_expired_pending_commands(&mut guard, Instant::now());
            drop(guard);
            if let Ok(json) = serde_json::to_string(&RelayMessage::Pong { ts }) {
                let _ = client_tx.try_send(json);
            }
        }
        _ => {}
    }
}

fn forward_validated_client_command(
    hub: &Arc<Mutex<HubState>>,
    conn_id: u64,
    client_id: &str,
    client_tx: &mpsc::SyncSender<String>,
    command: horizon_sync_protocol::SyncClientCommand,
) {
    let raw_cmd_id = sanitize_label(command.command_id(), MAX_LABEL_CHARS);
    let command = match validate_and_sanitize_client_command(command) {
        Ok(valid) => valid,
        Err(error) => {
            reply_command_rejected(client_tx, raw_cmd_id, &error.to_string());
            return;
        }
    };
    let cmd_id = command.command_id().to_string();
    let now = Instant::now();
    let mut guard = hub.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    sweep_expired_pending_commands(&mut guard, now);

    let client_in_flight = guard.pending_commands.values().filter(|p| p.conn_id == conn_id).count();
    if client_in_flight >= MAX_PENDING_COMMANDS_PER_CLIENT {
        reply_command_rejected(client_tx, cmd_id, "client pending command limit reached");
        return;
    }
    if guard.pending_commands.len() >= MAX_PENDING_COMMANDS {
        reply_command_rejected(client_tx, cmd_id, "relay pending command queue is full");
        return;
    }
    let Some(host_tx) = guard.host_tx.clone() else {
        reply_command_rejected(client_tx, cmd_id, "host is offline (read-only)");
        return;
    };
    let host_generation = guard.host_generation;
    guard.pending_commands.insert(
        cmd_id.clone(),
        PendingCommand {
            conn_id,
            host_generation,
            created_at: now,
        },
    );
    let forward = RelayMessage::ForwardCommand {
        from_client: client_id.to_string(),
        command,
    };
    if let Ok(json) = serde_json::to_string(&forward)
        && host_tx.try_send(json).is_err()
    {
        guard.pending_commands.remove(&cmd_id);
        reply_command_rejected(client_tx, cmd_id, "host command queue full or disconnected");
    }
}

fn reply_command_rejected(client_tx: &mpsc::SyncSender<String>, command_id: String, reason: &str) {
    if let Ok(json) = serde_json::to_string(&RelayMessage::CommandResult {
        command_id,
        accepted: false,
        reason: Some(reason.to_string()),
    }) {
        let _ = client_tx.try_send(json);
    }
}

fn sweep_expired_pending_commands(hub: &mut HubState, now: Instant) {
    let timeout = Duration::from_millis(COMMAND_TIMEOUT_MS);
    let expired: Vec<(String, u64)> = hub
        .pending_commands
        .iter()
        .filter(|(_, p)| now.saturating_duration_since(p.created_at) >= timeout)
        .map(|(id, p)| (id.clone(), p.conn_id))
        .collect();

    for (cmd_id, conn_id) in expired {
        hub.pending_commands.remove(&cmd_id);
        send_to_client_or_evict(
            hub,
            conn_id,
            &RelayMessage::CommandResult {
                command_id: cmd_id,
                accepted: false,
                reason: Some("command timed out waiting for host".to_string()),
            },
        );
    }
}

fn fail_pending_commands_for_host_generation(hub: &mut HubState, generation: u64, reason: &str) {
    let affected: Vec<(String, u64)> = hub
        .pending_commands
        .iter()
        .filter(|(_, p)| p.host_generation == generation)
        .map(|(id, p)| (id.clone(), p.conn_id))
        .collect();

    for (cmd_id, conn_id) in affected {
        hub.pending_commands.remove(&cmd_id);
        send_to_client_or_evict(
            hub,
            conn_id,
            &RelayMessage::CommandResult {
                command_id: cmd_id,
                accepted: false,
                reason: Some(reason.to_string()),
            },
        );
    }
}

fn send_to_client_or_evict(hub: &mut HubState, conn_id: u64, msg: &RelayMessage) {
    let Ok(json) = serde_json::to_string(msg) else {
        return;
    };
    let should_evict = match hub.clients.get(&conn_id) {
        Some(slot) => match slot.tx.try_send(json) {
            Ok(()) => false,
            Err(mpsc::TrySendError::Full(_)) => {
                tracing::warn!(conn_id, "evicting slow sync client: outbound queue full");
                slot.disconnect.store(true, Ordering::Release);
                true
            }
            Err(mpsc::TrySendError::Disconnected(_)) => true,
        },
        None => false,
    };
    if should_evict {
        hub.clients.remove(&conn_id);
        hub.pending_commands.retain(|_, p| p.conn_id != conn_id);
    }
}

fn broadcast_to_clients(hub: &mut HubState, msg: &RelayMessage) {
    let Ok(json) = serde_json::to_string(msg) else {
        return;
    };
    let mut evicted = HashSet::new();
    hub.clients
        .retain(|&conn_id, slot| match slot.tx.try_send(json.clone()) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => {
                tracing::warn!(conn_id, "evicting slow sync client: outbound queue full");
                slot.disconnect.store(true, Ordering::Release);
                evicted.insert(conn_id);
                false
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                evicted.insert(conn_id);
                false
            }
        });
    if !evicted.is_empty() {
        hub.pending_commands.retain(|_, p| !evicted.contains(&p.conn_id));
    }
}

fn pump_websocket(
    mut ws: tungstenite::WebSocket<TcpStream>,
    rx: &mpsc::Receiver<String>,
    stop: &AtomicBool,
    peer_disconnect: &AtomicBool,
    mut on_periodic: impl FnMut(),
    mut on_message: impl FnMut(PeerMessage),
) {
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(40)));
    let _ = ws.get_ref().set_write_timeout(Some(Duration::from_secs(5)));
    let mut last_periodic = Instant::now();

    while !stop.load(Ordering::Acquire) && !peer_disconnect.load(Ordering::Acquire) {
        if last_periodic.elapsed() >= PENDING_SWEEP_INTERVAL {
            on_periodic();
            last_periodic = Instant::now();
        }
        while let Ok(outbound) = rx.try_recv() {
            if ws.send(Message::Text(outbound.into())).is_err() {
                return;
            }
        }
        if peer_disconnect.load(Ordering::Acquire) {
            break;
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                if let Ok(parsed) = serde_json::from_str::<PeerMessage>(text.as_str()) {
                    on_message(parsed);
                }
            }
            Ok(Message::Ping(payload)) => {
                if ws.send(Message::Pong(payload)).is_err() {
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
    let _ = ws.close(None);
}

fn send_direct_error(ws: &mut tungstenite::WebSocket<TcpStream>, code: &str, message: &str) -> Result<()> {
    let json = serde_json::to_string(&RelayMessage::Error {
        code: code.to_string(),
        message: message.to_string(),
    })?;
    ws.send(Message::Text(json.into())).map_err(Box::new)?;
    let _ = ws.close(None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_authenticated_ws_request;
    use horizon_sync_protocol::{MAX_WS_MESSAGE_BYTES, SyncClientCommand, SyncEventPayload, SyncTerminalContent};

    const TEST_TOKEN: &str = "test-relay-token-0123456789";

    #[test]
    fn relay_rejects_missing_or_wrong_bearer_token_before_upgrade() {
        let dir = tempfile::tempdir().expect("tempdir");
        let handle = start_relay(&RelayConfig::new(
            "127.0.0.1:0".parse().expect("addr"),
            dir.path().join("relay.sqlite"),
            TEST_TOKEN.to_string(),
        ))
        .expect("start relay");

        let url = format!("ws://{}/ws", handle.local_addr());

        // Missing Authorization header is rejected at HTTP handshake (401).
        let unauth_err = tungstenite::connect(&url).expect_err("missing bearer header must fail");
        assert!(
            matches!(unauth_err, tungstenite::Error::Http(ref resp) if resp.status() == StatusCode::UNAUTHORIZED),
            "expected HTTP 401, got {unauth_err:?}"
        );

        // Wrong Bearer token is rejected at HTTP handshake (401).
        let wrong_req = build_authenticated_ws_request(&url, "wrong-relay-token-0123456789").expect("req");
        let wrong_err = tungstenite::connect(wrong_req).expect_err("wrong bearer token must fail");
        assert!(
            matches!(wrong_err, tungstenite::Error::Http(ref resp) if resp.status() == StatusCode::UNAUTHORIZED),
            "expected HTTP 401, got {wrong_err:?}"
        );
    }

    #[test]
    fn relay_rejects_oversized_websocket_payload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let handle = start_relay(&RelayConfig::new(
            "127.0.0.1:0".parse().expect("addr"),
            dir.path().join("relay.sqlite"),
            TEST_TOKEN.to_string(),
        ))
        .expect("start relay");

        let url = format!("ws://{}/ws", handle.local_addr());
        let req = build_authenticated_ws_request(&url, TEST_TOKEN).expect("req");
        // Connect client without local send limit so we can transmit an oversized frame to the relay.
        let (mut host_ws, _) = tungstenite::connect(req).expect("connect");
        host_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::HostHello {
                    host_id: "h1".to_string(),
                    host_name: "host-box".to_string(),
                    token: TEST_TOKEN.to_string(),
                })
                .expect("json")
                .into(),
            ))
            .expect("send hello");
        let _welcome = host_ws.read().expect("welcome");

        let huge = "x".repeat(MAX_WS_MESSAGE_BYTES + 4096);
        let _ = host_ws.send(Message::Text(huge.into()));

        // Relay closes/terminates the violating connection promptly.
        let mut closed = false;
        for _ in 0..10 {
            match host_ws.read() {
                Ok(Message::Close(_)) | Err(_) => {
                    closed = true;
                    break;
                }
                Ok(_) => {}
            }
        }
        assert!(closed, "relay must close connection on oversized WebSocket message");
    }

    #[test]
    fn relay_syncs_host_to_client_and_enforces_offline_read_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let handle = start_relay(&RelayConfig::new(
            "127.0.0.1:0".parse().expect("addr"),
            dir.path().join("relay.sqlite"),
            TEST_TOKEN.to_string(),
        ))
        .expect("start relay");

        let url = format!("ws://{}/ws", handle.local_addr());

        let host_req = build_authenticated_ws_request(&url, TEST_TOKEN).expect("host req");
        let (mut host_ws, _) =
            tungstenite::client::connect_with_config(host_req, Some(ws_transport_config()), 3).expect("connect host");
        host_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::HostHello {
                    host_id: "h1".to_string(),
                    host_name: "workstation-a".to_string(),
                    token: TEST_TOKEN.to_string(),
                })
                .expect("json")
                .into(),
            ))
            .expect("send host hello");
        let _welcome = host_ws.read().expect("host welcome");

        host_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::HostPush {
                    updates: vec![SyncEventPayload::TerminalFull {
                        content: SyncTerminalContent {
                            panel_id: "p1".to_string(),
                            rev: 1,
                            lines: vec!["hello from workstation".to_string()],
                        },
                    }],
                })
                .expect("json")
                .into(),
            ))
            .expect("send push");
        std::thread::sleep(Duration::from_millis(60));

        let _ = host_ws.close(None);
        drop(host_ws);
        std::thread::sleep(Duration::from_millis(80));

        let client_req = build_authenticated_ws_request(&url, TEST_TOKEN).expect("client req");
        let (mut client_ws, _) = tungstenite::client::connect_with_config(client_req, Some(ws_transport_config()), 3)
            .expect("connect client");
        client_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::ClientHello {
                    client_id: "client-1".to_string(),
                    client_name: "Mirror".to_string(),
                    token: TEST_TOKEN.to_string(),
                    since_seq: 0,
                })
                .expect("json")
                .into(),
            ))
            .expect("send client hello");

        let msg1: RelayMessage =
            serde_json::from_str(client_ws.read().expect("welcome").to_text().expect("text")).expect("parse");
        assert!(matches!(msg1, RelayMessage::Welcome { host_online: false, .. }));

        let msg2: RelayMessage =
            serde_json::from_str(client_ws.read().expect("snapshot").to_text().expect("text")).expect("parse");
        match msg2 {
            RelayMessage::Snapshot {
                host_online, terminals, ..
            } => {
                assert!(!host_online);
                assert_eq!(terminals.len(), 1);
                assert_eq!(terminals[0].lines, vec!["hello from workstation".to_string()]);
            }
            other => panic!("expected snapshot, got {other:?}"),
        }

        client_ws
            .send(Message::Text(
                serde_json::to_string(&PeerMessage::ClientCommand {
                    command: SyncClientCommand::TerminalInput {
                        command_id: "c1".to_string(),
                        panel_id: "p1".to_string(),
                        data_b64: "eQo=".to_string(),
                        expected_rev: Some(1),
                    },
                })
                .expect("json")
                .into(),
            ))
            .expect("send cmd");
        let msg3: RelayMessage =
            serde_json::from_str(client_ws.read().expect("cmd result").to_text().expect("text")).expect("parse");
        assert!(matches!(msg3, RelayMessage::CommandResult { accepted: false, .. }));
    }
}
