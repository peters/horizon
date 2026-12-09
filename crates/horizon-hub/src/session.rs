mod input_status;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_BOARD_ACTIONS_V1, CAPABILITY_BROWSER_ENGINE_V1, CAPABILITY_BROWSER_FRAMES_V1,
    CAPABILITY_BROWSER_HOST_REF_V1, CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_CONVERSATION_EPOCH_V1,
    CAPABILITY_CONVERSATION_PICTURES_V1, CAPABILITY_CONVERSATION_V1, CAPABILITY_DEVICE_FRAMES_V1,
    CAPABILITY_DEVICE_SELF_REVOKE_V1, CAPABILITY_DEVICE_VIDEO_V1, CAPABILITY_FOLDER_LIST_V1,
    CAPABILITY_INPUT_STATUS_RECONCILE_V1, CAPABILITY_NETWORK_SHARE_V1, CAPABILITY_NODE_PUBLISH_GRANT_V1,
    CAPABILITY_PANEL_FILE_DISCARD_V1, CAPABILITY_PANEL_FILE_FETCH_V1, CAPABILITY_PANEL_FILE_TRANSFER_V1,
    CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1, CAPABILITY_PANEL_RESTART_V1, CAPABILITY_REPO_CLONE_V1, DeviceRole,
    EnvelopePayload, Hello, InputAck, MAX_BATCH_LINES, PROTOCOL_VERSION, PRUNED_INPUT_STATUS_DETAIL, PanelFileChunk,
    PanelSyncCursor, PanelSyncRequest, Ping, Pong, ProtocolError, ScreenSnapshot, SyncEnvelope, Welcome,
    decode_and_sanitize_envelope, decode_hello_frame, encode_envelope,
};
use socket2::{SockRef, TcpKeepalive};
use tungstenite::{Message, WebSocket};

use crate::auth::{AuthenticatedDevice, UpgradeCallback};
use crate::browser::{
    BrowserSlotState, apply_browser_frame_ack, apply_browser_watch, flush_deferred_browser_key_frame_requests,
    ingest_browser_frame, on_node_disconnect, recompute_browser_demands, request_browser_key_frame,
    sync_node_browser_demands,
};
use crate::conversation::{
    ConversationSlotState, flush_pending_node_control, flush_pending_resyncs_for_session, handle_conversation_delta,
    handle_conversation_fallback, handle_conversation_full, handle_conversation_picture_cancel,
    handle_conversation_picture_chunk, handle_conversation_picture_request, handle_conversation_resync,
    handle_conversation_subscribe, handle_conversation_unsubscribe,
    on_client_disconnect as on_conversation_client_disconnect, on_node_disconnect as on_conversation_node_disconnect,
    sync_node_conversation_subscriptions,
};
use crate::device::{
    DeviceSlotState, apply_device_frame_ack, apply_device_watch, flush_deferred_key_frame_requests,
    ingest_device_frame, on_node_device_disconnect, recompute_device_demands, request_device_key_frame,
    sync_node_device_demands,
};
use crate::folder_list::{
    handle_folder_list_reply, handle_folder_list_request, on_client_disconnect as on_folder_list_client_disconnect,
    on_node_disconnect as on_folder_list_node_disconnect,
};
use crate::network_share::{
    collect_network_share_outbound, handle_network_share_offer, handle_network_stream_close,
    handle_network_stream_data, handle_network_stream_result, handle_network_stream_window,
    on_client_disconnect as on_network_share_client_disconnect,
};
use crate::panel_file::{
    FileOperation, handle_discard, handle_discard_reply, handle_panel_file_chunk, handle_panel_file_chunk_ack,
    handle_panel_file_request, handle_upload, handle_upload_reply,
    on_client_disconnect as on_panel_file_client_disconnect, on_node_disconnect as on_panel_file_node_disconnect,
};
use crate::repo_clone::{
    RepoCloneSlotOutbound, dispatch_repo_clone_payload, flush_pending_cancels_for_node,
    on_client_disconnect as on_repo_clone_client_disconnect, on_node_disconnect as on_repo_clone_node_disconnect,
};
use crate::server::{
    HubState, SharedHub, apply_panel_sync_request, apply_subscription, broadcast_board_summary,
    dispatch_pending_inputs_to_node, flush_and_distribute, offer_status_to_device, refresh_panel_heads,
    stage_line_batch, stage_screen_snapshot,
};
use crate::{DeviceInfo, Result, unix_now_ms, ws_transport_config};

const MAX_CONTROL_QUEUE: usize = 512;
pub(crate) const MAX_NETWORK_CONTROL_QUEUE: usize = 256;
const POLL_READ_TIMEOUT: Duration = Duration::from_millis(15);
const CONN_SOCK_TOKEN: mio::Token = mio::Token(0);
const CONN_WAKE_TOKEN: mio::Token = mio::Token(1);

const fn env_of(payload: EnvelopePayload) -> SyncEnvelope {
    SyncEnvelope { payload: Some(payload) }
}

pub(crate) struct SessionSlot {
    pub(crate) device_id: String,
    pub(crate) display_name: String,
    token_sha256: [u8; 32],
    pub(crate) role: DeviceRole,
    pub(crate) has_node_grant: bool,
    pub(crate) node_id: Option<String>,
    pub(crate) capabilities: HashSet<String>,
    pub(crate) disconnect: Arc<AtomicBool>,
    pub(crate) visible_panels: HashSet<(String, String)>,
    pub(crate) cursors: HashMap<(String, String), PanelSyncCursor>,
    pub(crate) dispatched_inputs: HashSet<(String, u64)>,
    pub(crate) control_queue: VecDeque<SyncEnvelope>,
    pub(crate) network_control: VecDeque<EnvelopePayload>,
    input_status: input_status::InputStatusDelivery,
    pub(crate) coalesced_screens: HashMap<(String, String), ScreenSnapshot>,
    pub(crate) browser: BrowserSlotState,
    pub(crate) device: DeviceSlotState,
    pub(crate) conversation: ConversationSlotState,
    pub(crate) repo_clone: RepoCloneSlotOutbound,
    pub(crate) pending_file_chunk: Option<PanelFileChunk>,
    pub(crate) outbound_paused: bool,
    waker: Arc<mio::Waker>,
}

impl SessionSlot {
    pub(crate) fn new(
        auth: &AuthenticatedDevice,
        display_name: String,
        node_id: Option<String>,
        capabilities: HashSet<String>,
        disconnect: Arc<AtomicBool>,
        waker: Arc<mio::Waker>,
    ) -> Self {
        Self {
            device_id: auth.info.device_id.clone(),
            display_name,
            token_sha256: auth.token_sha256,
            role: auth.info.role,
            has_node_grant: !auth.info.node_id.is_empty(),
            node_id,
            capabilities,
            disconnect,
            visible_panels: HashSet::new(),
            cursors: HashMap::new(),
            dispatched_inputs: HashSet::new(),
            control_queue: VecDeque::new(),
            network_control: VecDeque::new(),
            input_status: input_status::InputStatusDelivery::default(),
            coalesced_screens: HashMap::new(),
            browser: BrowserSlotState::default(),
            device: DeviceSlotState::default(),
            conversation: ConversationSlotState::default(),
            repo_clone: RepoCloneSlotOutbound::default(),
            pending_file_chunk: None,
            outbound_paused: false,
            waker,
        }
    }

    pub(crate) fn wake(&self) {
        let _ = self.waker.wake();
    }

    pub(crate) fn push_control(&mut self, payload: EnvelopePayload) {
        let _ = self.try_push_control(payload);
    }

    pub(crate) fn is_control_queue_full(&self) -> bool {
        self.control_queue.len() >= MAX_CONTROL_QUEUE
    }

    #[must_use]
    pub(crate) fn try_push_control(&mut self, payload: EnvelopePayload) -> bool {
        if self.control_queue.len() < MAX_CONTROL_QUEUE {
            self.control_queue.push_back(env_of(payload));
            self.wake();
            true
        } else {
            false
        }
    }

    #[must_use]
    pub(crate) fn push_network_control(&mut self, payload: EnvelopePayload) -> bool {
        if self.network_control.len() < MAX_NETWORK_CONTROL_QUEUE {
            self.network_control.push_back(payload);
            self.wake();
            true
        } else {
            false
        }
    }

    pub(crate) fn offer_input_status(&mut self, seq: u64) {
        self.input_status.offer(seq);
        self.wake();
    }
}

struct ConnCtx<'a> {
    ws: WebSocket<TcpStream>,
    poll: mio::Poll,
    _mio_stream: mio::net::TcpStream,
    shared: &'a Arc<SharedHub>,
    conn_id: u64,
    disconnect: Arc<AtomicBool>,
    stop: &'a AtomicBool,
    ping_iv: Duration,
    silence_to: Duration,
}

pub(crate) fn run_socket(mut stream: TcpStream, shared: &Arc<SharedHub>, stop: &AtomicBool) {
    let (hello_to, ping_iv, silence_to) = {
        let st = shared.lock();
        (
            st.config.hello_timeout,
            st.config.ping_interval,
            st.config.silence_timeout,
        )
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(hello_to));
    let _ = stream.set_write_timeout(Some(hello_to));
    let ka = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    let _ = SockRef::from(&stream).set_tcp_keepalive(&ka);

    if crate::probe::try_serve_probe(&mut stream, shared.as_ref(), hello_to) {
        return;
    }

    let peer_ip = stream.peer_addr().ok().map(|a| a.ip());
    let mut auth_dev = None;
    let cb = UpgradeCallback {
        shared: shared.as_ref(),
        peer_ip,
        authenticated: &mut auth_dev,
    };
    let Ok(mut ws) = tungstenite::accept_hdr_with_config(stream, cb, Some(ws_transport_config())) else {
        return;
    };
    let Some(auth) = auth_dev else { return };
    let Some(hello) = read_verified_hello(&mut ws, &auth.info) else {
        return;
    };

    let Ok(poll) = mio::Poll::new() else { return };
    let Ok(waker) = mio::Waker::new(poll.registry(), CONN_WAKE_TOKEN).map(Arc::new) else {
        return;
    };
    let Ok(cloned_sock) = ws.get_ref().try_clone() else {
        return;
    };
    let mut mio_stream = mio::net::TcpStream::from_std(cloned_sock);
    if poll
        .registry()
        .register(&mut mio_stream, CONN_SOCK_TOKEN, mio::Interest::READABLE)
        .is_err()
    {
        return;
    }

    let disconnect = Arc::new(AtomicBool::new(false));
    let Some(conn_id) = register_session(shared, &auth, &hello, Arc::clone(&disconnect), waker, &mut ws) else {
        return;
    };
    let _ = ws.get_ref().set_read_timeout(Some(POLL_READ_TIMEOUT));
    let _ = ws
        .get_ref()
        .set_write_timeout(Some(silence_to.min(Duration::from_secs(2))));

    let mut ctx = ConnCtx {
        ws,
        poll,
        _mio_stream: mio_stream,
        shared,
        conn_id,
        disconnect,
        stop,
        ping_iv,
        silence_to,
    };
    ctx.io_loop();
    let _ = ctx.ws.get_ref().set_nonblocking(false);
    unregister_session(shared, conn_id);
    let _ = ctx.ws.close(None);
    let _ = ctx.ws.flush();
    let _ = ctx.ws.get_ref().shutdown(Shutdown::Both);
}

fn read_verified_hello(ws: &mut WebSocket<TcpStream>, dev: &DeviceInfo) -> Option<Hello> {
    let Message::Binary(bytes) = ws.read().ok()? else {
        send_fatal_error(ws, "binary_required", "expected binary Hello frame");
        return None;
    };
    let hello = match decode_hello_frame(&bytes) {
        Ok(h) => h,
        Err(err) => {
            send_fatal_error(ws, "invalid_hello", &err.to_string());
            return None;
        }
    };
    let node_ok = hello.node_id == dev.node_id
        || (dev.role == DeviceRole::Full && !dev.node_id.is_empty() && hello.node_id.is_empty());
    if DeviceRole::try_from(hello.role).ok() != Some(dev.role) || hello.device_id != dev.device_id || !node_ok {
        send_fatal_error(
            ws,
            "identity_mismatch",
            "Hello device_id, node_id, or role violates token grant",
        );
        return None;
    }
    Some(hello)
}

fn negotiate_capabilities(
    dev: &DeviceInfo,
    hello: &Hello,
    store_id: &str,
    node_opt: Option<&str>,
    #[cfg(any(test, feature = "test-support"))] welcome_override: Option<&[String]>,
) -> (Vec<String>, HashSet<String>) {
    let mut caps = vec![
        "line_log_v2".into(),
        "paged_scrollback_v2".into(),
        CAPABILITY_BOARD_ACTIONS_V1.into(),
        CAPABILITY_BROWSER_ENGINE_V1.into(),
        CAPABILITY_BROWSER_FRAMES_V1.into(),
        CAPABILITY_BROWSER_HOST_REF_V1.into(),
        CAPABILITY_BROWSER_VIDEO_V1.into(),
        CAPABILITY_CONVERSATION_V1.into(),
        CAPABILITY_CONVERSATION_EPOCH_V1.into(),
        CAPABILITY_CONVERSATION_PICTURES_V1.into(),
        CAPABILITY_DEVICE_FRAMES_V1.into(),
        CAPABILITY_DEVICE_SELF_REVOKE_V1.into(),
        CAPABILITY_DEVICE_VIDEO_V1.into(),
        CAPABILITY_FOLDER_LIST_V1.into(),
        CAPABILITY_NETWORK_SHARE_V1.into(),
        CAPABILITY_PANEL_FILE_FETCH_V1.into(),
        CAPABILITY_PANEL_RESTART_V1.into(),
        CAPABILITY_REPO_CLONE_V1.into(),
    ];
    if dev.role == DeviceRole::Full && !dev.node_id.is_empty() {
        caps.push(CAPABILITY_NODE_PUBLISH_GRANT_V1.into());
    }
    let mut peer_caps: HashSet<String> = hello.capabilities.iter().cloned().collect();
    if node_opt.is_some() || hello.known_store_id != store_id {
        peer_caps.remove(CAPABILITY_INPUT_STATUS_RECONCILE_V1);
    } else if peer_caps.contains(CAPABILITY_INPUT_STATUS_RECONCILE_V1) {
        caps.push(CAPABILITY_INPUT_STATUS_RECONCILE_V1.into());
    }
    if peer_caps.contains(CAPABILITY_PANEL_FILE_TRANSFER_V1) {
        caps.push(CAPABILITY_PANEL_FILE_TRANSFER_V1.into());
        if peer_caps.contains(CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1) {
            caps.push(CAPABILITY_PANEL_FILE_UPLOAD_WINDOW_V1.into());
        }
    }
    if peer_caps.contains(CAPABILITY_PANEL_FILE_DISCARD_V1) {
        caps.push(CAPABILITY_PANEL_FILE_DISCARD_V1.into());
    }
    #[cfg(any(test, feature = "test-support"))]
    if let Some(override_caps) = welcome_override {
        caps = override_caps.to_vec();
    }
    (caps, peer_caps)
}

fn register_session(
    shared: &Arc<SharedHub>,
    auth: &AuthenticatedDevice,
    hello: &Hello,
    disconnect: Arc<AtomicBool>,
    waker: Arc<mio::Waker>,
    ws: &mut WebSocket<TcpStream>,
) -> Option<u64> {
    let dev = &auth.info;
    let now_ms = unix_now_ms();
    let mut st = shared.lock();
    // A revoke or a pairing code can end the token between the upgrade and this point.
    if !st
        .store
        .holds_credential(&dev.device_id, &auth.token_sha256)
        .unwrap_or(false)
    {
        return None;
    }
    let node_opt = (!hello.node_id.is_empty()).then(|| hello.node_id.clone());
    if let Some(nid) = &node_opt
        && let Err(err) =
            st.store
                .register_node_online(nid, &dev.device_id, &hello.display_name, hello.color_idx, now_ms)
    {
        drop(st);
        send_fatal_error(ws, "node_identity_conflict", &err.to_string());
        return None;
    }
    let conn_id = st.next_conn_id;
    st.next_conn_id = st.next_conn_id.saturating_add(1);
    let replaced_node = if let Some(nid) = &node_opt
        && let Some(prev_id) = st.active_node_conn.insert(nid.clone(), conn_id)
    {
        if let Some(prev) = st.sessions.get(&prev_id) {
            prev.disconnect.store(true, Ordering::Release);
            prev.wake();
        }
        true
    } else {
        false
    };
    let acked_seq = st.store.acked_input_seq(&dev.device_id).unwrap_or(0);
    let _ = st.store.touch_device_seen(&dev.device_id, now_ms);
    let (caps, peer_caps) = negotiate_capabilities(
        dev,
        hello,
        st.store.store_id(),
        node_opt.as_deref(),
        #[cfg(any(test, feature = "test-support"))]
        st.config.welcome_capabilities_override.as_deref(),
    );
    let display_name = if dev.display_name.is_empty() {
        hello.display_name.clone()
    } else {
        dev.display_name.clone()
    };
    let mut slot = SessionSlot::new(auth, display_name, node_opt.clone(), peer_caps, disconnect, waker);
    slot.push_control(EnvelopePayload::Welcome(Welcome {
        protocol_version: PROTOCOL_VERSION,
        store_id: st.store.store_id().into(),
        role: dev.role as i32,
        capabilities: caps,
        server_time_ms: now_ms,
        acked_input_seq: acked_seq,
    }));
    if node_opt.is_none() {
        slot.offer_input_status(1);
    }
    if let Some(nid) = &node_opt
        && let Ok(cursors) = st.store.panel_watermarks_for_node(nid)
        && !cursors.is_empty()
    {
        slot.push_control(EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors }));
    }
    st.sessions.insert(conn_id, slot);
    shared.refresh_online_devices(&st);
    broadcast_board_summary(&mut st);
    if let Some(nid) = &node_opt {
        if replaced_node {
            on_node_disconnect(&mut st, nid);
            on_node_device_disconnect(&mut st, nid);
            on_panel_file_node_disconnect(&mut st, nid);
            on_folder_list_node_disconnect(&mut st, nid);
            on_conversation_node_disconnect(&mut st, nid);
            on_repo_clone_node_disconnect(&mut st, nid);
        }
        dispatch_pending_inputs_to_node(&mut st, nid, now_ms);
        sync_node_browser_demands(&mut st, nid);
        sync_node_device_demands(&mut st, nid);
        sync_node_conversation_subscriptions(&mut st, nid);
    }
    Some(conn_id)
}

impl ConnCtx<'_> {
    fn io_loop(&mut self) {
        let (mut last_rx, mut last_ping, mut ping_seq) = (Instant::now(), Instant::now(), 0u64);
        let mut events = mio::Events::with_capacity(8);
        while !self.stop.load(Ordering::Acquire) && !self.disconnect.load(Ordering::Acquire) {
            if last_rx.elapsed() >= self.silence_to {
                break;
            }
            if last_ping.elapsed() >= self.ping_iv {
                (ping_seq, last_ping) = (ping_seq.saturating_add(1), Instant::now());
                if send_envelope(
                    &mut self.ws,
                    EnvelopePayload::Ping(Ping {
                        seq: ping_seq,
                        sent_at_ms: unix_now_ms(),
                    }),
                )
                .is_err()
                {
                    break;
                }
            }
            let Ok(out) = collect_outbound_step(self.shared, self.conn_id) else {
                break;
            };
            let sent_any = !out.is_empty();
            if sent_any {
                let _ = self.ws.get_ref().set_nonblocking(false);
                for env in out {
                    let Ok(bytes) = encode_envelope(&env) else { return };
                    if self.ws.send(Message::Binary(bytes.into())).is_err() {
                        return;
                    }
                }
            }
            let _ = self.ws.get_ref().set_nonblocking(true);
            let mut hit_would_block = false;
            for _ in 0..16 {
                match self.ws.read() {
                    Ok(Message::Binary(b)) => {
                        last_rx = Instant::now();
                        if !handle_inbound_binary(&mut self.ws, self.shared, self.conn_id, &b) {
                            return;
                        }
                        let _ = self.ws.get_ref().set_nonblocking(true);
                    }
                    Ok(Message::Ping(_)) => {
                        last_rx = Instant::now();
                        touch_session_device(self.shared, self.conn_id);
                        let _ = self.ws.get_ref().set_nonblocking(false);
                        let _ = self.ws.flush();
                        let _ = self.ws.get_ref().set_nonblocking(true);
                    }
                    Ok(Message::Pong(_)) => {
                        last_rx = Instant::now();
                        touch_session_device(self.shared, self.conn_id);
                    }
                    Ok(Message::Text(_)) => {
                        send_fatal_error(
                            &mut self.ws,
                            "binary_required",
                            "text WebSocket frames are not permitted",
                        );
                        return;
                    }
                    Ok(Message::Frame(_)) => {}
                    Err(tungstenite::Error::Io(ref e))
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        hit_would_block = true;
                        break;
                    }
                    Ok(Message::Close(_)) | Err(_) => return,
                }
            }
            if hit_would_block && !sent_any && !has_outbound_pending(self.shared, self.conn_id) {
                let _ = self.poll.poll(&mut events, Some(POLL_READ_TIMEOUT));
            }
        }
    }
}

fn has_outbound_pending(shared: &Arc<SharedHub>, conn_id: u64) -> bool {
    let st = shared.lock();
    st.sessions.get(&conn_id).is_some_and(|slot| {
        !slot.outbound_paused
            && (!slot.control_queue.is_empty()
                || !slot.network_control.is_empty()
                || slot.pending_file_chunk.is_some()
                || !slot.coalesced_screens.is_empty()
                || slot.conversation.has_outbound()
                || slot.repo_clone.has_outbound())
    })
}

pub(crate) fn ensure_cursor<'a>(
    cursors: &'a mut HashMap<(String, String), PanelSyncCursor>,
    key: &(String, String),
) -> &'a mut PanelSyncCursor {
    cursors.entry(key.clone()).or_insert_with(|| PanelSyncCursor {
        node_id: key.0.clone(),
        panel_id: key.1.clone(),
        ..Default::default()
    })
}

fn collect_outbound_step(shared: &Arc<SharedHub>, conn_id: u64) -> Result<Vec<SyncEnvelope>> {
    let mut st = shared.lock();
    let mut out = Vec::new();
    let st = &mut *st;
    let Some(slot) = st.sessions.get_mut(&conn_id) else {
        return Ok(out);
    };
    if slot.outbound_paused {
        return Ok(out);
    }
    let drained_node_id = slot.node_id.clone();
    let mut drained_control = false;
    for _ in 0..8 {
        let Some(env) = slot.control_queue.pop_front() else {
            break;
        };
        drained_control = true;
        if st.panel_files.permits_queued(env.payload.as_ref())
            && st.folder_lists.permits_queued(env.payload.as_ref())
            && st.repo_clones.permits_queued(env.payload.as_ref())
        {
            out.push(env);
        }
    }
    slot.input_status.collect(
        &st.store,
        &slot.device_id,
        MAX_CONTROL_QUEUE - slot.control_queue.len(),
        st.config.silence_timeout,
        &mut out,
    )?;
    let visible: Vec<(String, String)> = slot.visible_panels.iter().cloned().collect();
    for key in &visible {
        if let Some(snap) = slot.coalesced_screens.remove(key) {
            let cur = ensure_cursor(&mut slot.cursors, key);
            if snap.epoch < cur.epoch {
                continue;
            }
            if snap.epoch > cur.epoch {
                (cur.epoch, cur.acked_line_no, cur.known_screen_rev) = (snap.epoch, 0, snap.screen_rev);
            } else {
                cur.known_screen_rev = cur.known_screen_rev.max(snap.screen_rev);
            }
            out.push(env_of(EnvelopePayload::ScreenSnapshot(snap)));
        }
    }
    let cursors: Vec<PanelSyncCursor> = slot.cursors.values().cloned().collect();
    for cur in cursors {
        if out.len() >= 12 {
            break;
        }
        let key = (cur.node_id.clone(), cur.panel_id.clone());
        let Some(&head) = st.panel_heads.get(&key) else {
            continue;
        };
        let is_vis = visible.contains(&key);
        let log_behind = head.log_epoch > 0
            && (cur.epoch < head.log_epoch || (cur.epoch == head.log_epoch && cur.acked_line_no < head.tail_line_no));
        let scr_behind =
            is_vis && head.screen_epoch > 0 && (head.screen_epoch, head.screen_rev) > (cur.epoch, cur.known_screen_rev);
        if !log_behind && !scr_behind {
            continue;
        }
        if let Ok((batches, maybe_scr, updated)) = st.store.catch_up_from_store(&cur, MAX_BATCH_LINES, is_vis)
            && let Some(slot) = st.sessions.get_mut(&conn_id)
        {
            out.extend(batches.into_iter().map(|b| env_of(EnvelopePayload::LineLogBatch(b))));
            if let Some(scr) = maybe_scr {
                out.push(env_of(EnvelopePayload::ScreenSnapshot(scr)));
            }
            slot.cursors.insert(key, updated);
        }
    }
    let mut flush_resyncs = false;
    if let Some(slot) = st.sessions.get_mut(&conn_id) {
        slot.conversation.drain_outbound(4, &mut out);
        slot.repo_clone.drain_outbound(4, &mut out);
        flush_resyncs = slot.conversation.has_pending_resyncs();
    }
    if flush_resyncs {
        flush_pending_resyncs_for_session(st, conn_id);
    }
    if drained_control && let Some(nid) = drained_node_id {
        flush_pending_node_control(st, &nid);
        flush_pending_cancels_for_node(st, &nid);
    }
    if out.is_empty() {
        collect_media_lane(st, conn_id, &mut out);
    }
    collect_network_share_outbound(st, conn_id, &mut out);
    Ok(out)
}

fn collect_media_lane(st: &mut HubState, conn_id: u64, out: &mut Vec<SyncEnvelope>) {
    let now = Instant::now();
    let (browser_out, timed_out_browser_keys, device_out, timed_out_device_keys, file_chunk) = {
        let HubState {
            sessions,
            browser_frames,
            device_frames,
            ..
        } = &mut *st;
        sessions.get_mut(&conn_id).map_or_else(
            || (Vec::new(), Vec::new(), Vec::new(), Vec::new(), None),
            |slot| {
                let supports_browser_video = slot.capabilities.contains(CAPABILITY_BROWSER_VIDEO_V1);
                let (br_frames, timed_out_br) =
                    slot.browser
                        .collect_ready_frames(browser_frames, supports_browser_video, now, 2);
                let supports_device_video = slot.capabilities.contains(CAPABILITY_DEVICE_VIDEO_V1);
                let (dev_frames, timed_out_dev) =
                    slot.device
                        .collect_ready_frames(device_frames, supports_device_video, now, 2);
                (
                    br_frames,
                    timed_out_br,
                    dev_frames,
                    timed_out_dev,
                    slot.pending_file_chunk.take(),
                )
            },
        )
    };
    for key in timed_out_browser_keys {
        request_browser_key_frame(st, &key, now);
    }
    for key in timed_out_device_keys {
        request_device_key_frame(st, &key, now);
    }
    flush_deferred_browser_key_frame_requests(st, now);
    flush_deferred_key_frame_requests(st, now);
    out.extend(
        browser_out
            .into_iter()
            .map(|f| env_of(EnvelopePayload::BrowserFrame(f))),
    );
    out.extend(device_out.into_iter().map(|f| env_of(EnvelopePayload::DeviceFrame(f))));
    if let Some(chunk) = file_chunk {
        out.push(env_of(EnvelopePayload::PanelFileChunk(chunk)));
    }
}

fn handle_inbound_binary(ws: &mut WebSocket<TcpStream>, shared: &Arc<SharedHub>, conn_id: u64, bytes: &[u8]) -> bool {
    let env = match decode_and_sanitize_envelope(bytes) {
        Ok(e) => e,
        Err(err) => {
            send_fatal_error(ws, "invalid_frame", &err.to_string());
            return false;
        }
    };
    let Some(payload) = env.payload else { return false };
    let now_ms = unix_now_ms();
    let accepted = {
        let mut st = shared.lock();
        let Some(s) = st.sessions.get(&conn_id) else {
            return false;
        };
        let (dev_id, token_sha256, role, node_id, closing) = (
            s.device_id.clone(),
            s.token_sha256,
            s.role,
            s.node_id.clone(),
            s.disconnect.load(Ordering::Acquire),
        );
        // A revoke or a later pairing of the device ID ends the token of this session.
        if closing || !st.store.holds_credential(&dev_id, &token_sha256).unwrap_or(false) {
            return false;
        }
        if matches!(payload, EnvelopePayload::DeviceSelfRevoke(_)) {
            return crate::self_revoke::handle_device_self_revoke(ws, shared, st, conn_id, now_ms);
        }
        if let EnvelopePayload::InputStatus(query) = &payload
            && node_id.is_none()
            && s.capabilities.contains(CAPABILITY_INPUT_STATUS_RECONCILE_V1)
            && query.device_id == dev_id
            && query.outcome == 0
            && query.detail.is_empty()
        {
            let pruned = st.store.input_status_pruned(&dev_id, query.input_seq);
            drop(st);
            return match pruned {
                Ok(false) => true,
                Ok(true) => {
                    let mut reply = query.clone();
                    reply.detail = PRUNED_INPUT_STATUS_DETAIL.into();
                    send_envelope(ws, EnvelopePayload::InputStatus(reply)).is_ok()
                }
                Err(_) => false,
            };
        }
        if matches!(payload, EnvelopePayload::Ping(_) | EnvelopePayload::Pong(_)) {
            let _ = st.store.touch_device_seen(&dev_id, now_ms);
        }
        if let Some(nid) = &node_id
            && !matches!(
                payload,
                EnvelopePayload::BrowserFrame(_)
                    | EnvelopePayload::DeviceFrame(_)
                    | EnvelopePayload::PanelFileChunk(_)
                    | EnvelopePayload::PanelFileUploadReply(_)
                    | EnvelopePayload::PanelFileDiscardReply(_)
                    | EnvelopePayload::FolderListReply(_)
                    | EnvelopePayload::ConversationFull(_)
                    | EnvelopePayload::ConversationDelta(_)
                    | EnvelopePayload::ConversationFallback(_)
                    | EnvelopePayload::ConversationPictureChunk(_)
                    | EnvelopePayload::RepoSearchReply(_)
                    | EnvelopePayload::RepoCloneProbeReply(_)
                    | EnvelopePayload::RepoCloneEvent(_)
            )
        {
            let _ = st.store.touch_node_seen(nid, now_ms);
        }
        dispatch_payload(&mut st, conn_id, &dev_id, role, node_id.as_deref(), payload, now_ms)
    };
    if !accepted {
        send_fatal_error(ws, "policy_violation", "frame rejected by hub policy");
    }
    accepted
}

fn dispatch_payload(
    st: &mut HubState,
    cid: u64,
    dev_id: &str,
    role: DeviceRole,
    owned: Option<&str>,
    payload: EnvelopePayload,
    now_ms: u64,
) -> bool {
    match payload {
        EnvelopePayload::Ping(p) => {
            if let Some(s) = st.sessions.get_mut(&cid) {
                s.push_control(EnvelopePayload::Pong(Pong {
                    seq: p.seq,
                    sent_at_ms: p.sent_at_ms,
                }));
            }
        }
        EnvelopePayload::Pong(pong) => {
            if let Some(slot) = st.sessions.get_mut(&cid) {
                return slot.input_status.confirm(&mut st.store, dev_id, &pong).is_ok();
            }
        }
        EnvelopePayload::NodePublish(m) if owned == Some(m.node_id.as_str()) => {
            let Ok(changed) = st.store.apply_node_publish(&m, now_ms) else {
                return false;
            };
            if changed {
                refresh_panel_heads(st);
                broadcast_board_summary(st);
            }
        }
        EnvelopePayload::LineLogBatch(b) => return stage_line_batch(st, owned, b, now_ms),
        EnvelopePayload::ScreenSnapshot(s) => return stage_screen_snapshot(st, owned, s),
        EnvelopePayload::SetSubscription(sub) => apply_subscription(st, cid, sub),
        EnvelopePayload::PanelSyncRequest(req) => apply_panel_sync_request(st, cid, req),
        EnvelopePayload::ScrollbackPageRequest(req) => {
            let _ = flush_and_distribute(st, now_ms);
            let Ok(maybe_resp) = st.store.page_scrollback(&req) else {
                return false;
            };
            if let (Some(resp), Some(slot)) = (maybe_resp, st.sessions.get_mut(&cid)) {
                slot.push_control(EnvelopePayload::ScrollbackPageResponse(resp));
            }
        }
        EnvelopePayload::ClientInput(inp) if inp.device_id == dev_id => {
            return dispatch_client_input(st, cid, dev_id, role, owned, &inp, now_ms);
        }
        EnvelopePayload::InputStatus(status) => {
            let Some(nid) = owned else { return false };
            let Ok(maybe_clean) = st.store.record_input_status(nid, &status) else {
                return false;
            };
            if let Some(clean) = maybe_clean {
                offer_status_to_device(st, &clean);
            }
        }
        EnvelopePayload::BrowserWatch(watch) => apply_browser_watch(st, cid, watch, Instant::now()),
        EnvelopePayload::BrowserFrame(frame) => return ingest_browser_frame(st, owned, frame, Instant::now()),
        EnvelopePayload::BrowserFrameAck(ack) => apply_browser_frame_ack(st, cid, &ack),
        EnvelopePayload::DeviceWatch(watch) => apply_device_watch(st, cid, watch, Instant::now()),
        EnvelopePayload::DeviceFrame(frame) => return ingest_device_frame(st, owned, frame, Instant::now()),
        EnvelopePayload::DeviceFrameAck(ack) => apply_device_frame_ack(st, cid, &ack),
        EnvelopePayload::PanelFileRequest(req) if owned.is_none() => {
            return handle_panel_file_request(st, cid, req, FileOperation::Fetch, Instant::now());
        }
        EnvelopePayload::PanelFilePreview(req) if owned.is_none() => {
            return handle_panel_file_request(st, cid, req, FileOperation::Preview, Instant::now());
        }
        EnvelopePayload::PanelFileUpload(chunk) if owned.is_none() => {
            return handle_upload(st, cid, dev_id, chunk, Instant::now());
        }
        EnvelopePayload::PanelFileUploadReply(reply) if owned.is_some() => {
            return handle_upload_reply(st, cid, reply, Instant::now());
        }
        EnvelopePayload::PanelFileDiscard(req) if owned.is_none() => {
            return handle_discard(st, cid, dev_id, req, Instant::now());
        }
        EnvelopePayload::PanelFileDiscardReply(reply) if owned.is_some() => {
            return handle_discard_reply(st, cid, reply);
        }
        EnvelopePayload::PanelFileChunk(chunk) => return handle_panel_file_chunk(st, owned, chunk, Instant::now()),
        EnvelopePayload::PanelFileChunkAck(ack) => {
            return handle_panel_file_chunk_ack(st, cid, dev_id, &ack, Instant::now());
        }
        EnvelopePayload::FolderListRequest(req) if owned.is_none() => {
            return handle_folder_list_request(st, cid, req, Instant::now());
        }
        EnvelopePayload::FolderListReply(reply) if owned.is_some() => {
            return handle_folder_list_reply(st, owned, reply);
        }
        EnvelopePayload::ConversationSubscribe(_)
        | EnvelopePayload::ConversationUnsubscribe(_)
        | EnvelopePayload::ConversationResync(_)
        | EnvelopePayload::ConversationFull(_)
        | EnvelopePayload::ConversationDelta(_)
        | EnvelopePayload::ConversationFallback(_)
        | EnvelopePayload::ConversationPictureRequest(_)
        | EnvelopePayload::ConversationPictureChunk(_)
        | EnvelopePayload::ConversationPictureCancel(_) => {
            return dispatch_conversation_payload(st, cid, owned, payload);
        }
        other => return dispatch_network_share_payload(st, cid, owned, other),
    }
    true
}

fn dispatch_conversation_payload(st: &mut HubState, cid: u64, owned: Option<&str>, payload: EnvelopePayload) -> bool {
    match payload {
        EnvelopePayload::ConversationSubscribe(sub) => handle_conversation_subscribe(st, cid, sub, Instant::now()),
        EnvelopePayload::ConversationUnsubscribe(unsub) => {
            handle_conversation_unsubscribe(st, cid, unsub, Instant::now())
        }
        EnvelopePayload::ConversationResync(resync) => handle_conversation_resync(st, cid, resync, Instant::now()),
        EnvelopePayload::ConversationFull(full) => handle_conversation_full(st, owned, full),
        EnvelopePayload::ConversationDelta(delta) => handle_conversation_delta(st, owned, delta),
        EnvelopePayload::ConversationFallback(fb) => handle_conversation_fallback(st, owned, fb),
        EnvelopePayload::ConversationPictureRequest(req) => {
            handle_conversation_picture_request(st, cid, req, Instant::now())
        }
        EnvelopePayload::ConversationPictureChunk(chunk) => {
            handle_conversation_picture_chunk(st, owned, chunk, Instant::now())
        }
        EnvelopePayload::ConversationPictureCancel(cancel) => handle_conversation_picture_cancel(st, cid, &cancel),
        _ => true,
    }
}

fn dispatch_client_input(
    st: &mut HubState,
    cid: u64,
    dev_id: &str,
    role: DeviceRole,
    owned: Option<&str>,
    inp: &horizon_sync_protocol::ClientInput,
    now_ms: u64,
) -> bool {
    let Ok((ack, maybe_st)) = st.store.enqueue_client_input(role, inp, now_ms) else {
        return false;
    };
    if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.push_control(EnvelopePayload::InputAck(InputAck {
            device_id: dev_id.into(),
            acked_input_seq: ack,
        }));
        if owned.is_some()
            && let Some(status) = &maybe_st
        {
            slot.push_control(EnvelopePayload::InputStatus(status.clone()));
        }
    }
    if let Some(status) = maybe_st {
        offer_status_to_device(st, &status);
    }
    dispatch_pending_inputs_to_node(st, &inp.target_node_id, now_ms);
    true
}

fn dispatch_network_share_payload(st: &mut HubState, cid: u64, owned: Option<&str>, payload: EnvelopePayload) -> bool {
    let payload = match dispatch_repo_clone_payload(st, cid, owned, payload) {
        std::ops::ControlFlow::Break(accepted) => return accepted,
        std::ops::ControlFlow::Continue(rest) => rest,
    };
    if owned.is_some() {
        return false;
    }
    match payload {
        EnvelopePayload::NetworkShareOffer(offer) => handle_network_share_offer(st, cid, offer),
        EnvelopePayload::NetworkStreamResult(res) => handle_network_stream_result(st, cid, res),
        EnvelopePayload::NetworkStreamData(data) => handle_network_stream_data(st, cid, &data),
        EnvelopePayload::NetworkStreamWindow(win) => handle_network_stream_window(st, cid, win),
        EnvelopePayload::NetworkStreamClose(close) => handle_network_stream_close(st, cid, close),
        _ => false,
    }
}

fn touch_session_device(shared: &Arc<SharedHub>, conn_id: u64) {
    let now_ms = unix_now_ms();
    let st = shared.lock();
    let Some(dev_id) = st.sessions.get(&conn_id).map(|s| s.device_id.clone()) else {
        return;
    };
    let _ = st.store.touch_device_seen(&dev_id, now_ms);
}

fn unregister_session(shared: &Arc<SharedHub>, conn_id: u64) {
    let now_ms = unix_now_ms();
    let mut st = shared.lock();
    let _ = flush_and_distribute(&mut st, now_ms);
    if let Some(mut slot) = st.sessions.remove(&conn_id) {
        shared.refresh_online_devices(&st);
        let _ = st.store.touch_device_seen(&slot.device_id, now_ms);
        on_panel_file_client_disconnect(&mut st, conn_id);
        on_folder_list_client_disconnect(&mut st, conn_id);
        on_repo_clone_client_disconnect(&mut st, conn_id);
        on_network_share_client_disconnect(&mut st, conn_id);
        let convo_subs = slot.conversation.take_subscriptions();
        on_conversation_client_disconnect(&mut st, conn_id, &slot.device_id, convo_subs);
        let watched = slot.browser.watched_keys();
        if !watched.is_empty() {
            recompute_browser_demands(&mut st, watched);
        }
        let watched_dev = slot.device.watched_keys();
        if !watched_dev.is_empty() {
            recompute_device_demands(&mut st, watched_dev);
        }
        if let Some(nid) = slot.node_id
            && st.active_node_conn.get(&nid) == Some(&conn_id)
        {
            st.active_node_conn.remove(&nid);
            on_node_disconnect(&mut st, &nid);
            on_node_device_disconnect(&mut st, &nid);
            on_panel_file_node_disconnect(&mut st, &nid);
            on_folder_list_node_disconnect(&mut st, &nid);
            on_conversation_node_disconnect(&mut st, &nid);
            on_repo_clone_node_disconnect(&mut st, &nid);
            let _ = st.store.set_node_offline(&nid, now_ms);
            broadcast_board_summary(&mut st);
        }
    }
}

pub(crate) fn send_envelope(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) -> Result {
    let _ = ws.get_ref().set_nonblocking(false);
    let bytes = encode_envelope(&env_of(payload))?;
    ws.send(Message::Binary(bytes.into())).map_err(Box::new)?;
    Ok(())
}

pub(crate) fn send_fatal_error(ws: &mut WebSocket<TcpStream>, code: &str, msg: &str) {
    let _ = ws.get_ref().set_nonblocking(false);
    let _ = send_envelope(
        ws,
        EnvelopePayload::Error(ProtocolError {
            code: code.into(),
            message: msg.into(),
            fatal: true,
        }),
    );
    let _ = ws.close(None);
}
