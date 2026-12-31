use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_DEVICE_FRAMES_V1, CAPABILITY_INPUT_SUBMIT_V1,
    CAPABILITY_NODE_PUBLISH_GRANT_V1, CAPABILITY_PANEL_RESTART_V1, ClientInput, ClientInputPayload, DeviceRole,
    EnvelopePayload, InputOutcome, InputStatus, LogApplyOutcome, MAX_PENDING_INPUTS_PER_DEVICE,
    PRUNED_INPUT_STATUS_DETAIL, PanelMirrorState, PanelSyncRequest, Ping, Pong, ScreenApplyOutcome, Welcome,
    decode_and_sanitize_envelope, is_input_expired,
};
use tungstenite::Message;

use super::browser_video::{BrowserVideoRuntime, SessionBrowserVideo, apply_browser_frame};
use super::conversation::{
    apply_conversation_delta, apply_conversation_fallback, apply_conversation_full, apply_conversation_history_page,
    apply_conversation_picture_chunk, flush_conversation_outbound,
};
use super::conversation_files::apply_conversation_file_chunk;
use super::dead_link::{DeadLinkAction, DeadLinkProbe, DeadLinkReason, ack_probe_after};
use super::{
    PanelKey, SharedSub, SubRun, SyncConnectionFailure, SyncInputRecord, SyncSubscriber, SyncSubscriberCache,
    SyncSubscriberConfig, Ws, apply_board_summary, apply_device_frame, classify_protocol_error, flush_outbound,
    folder_list, live_handles, now_ms, panel_files, record_from_input, repo_clone, send_payload,
};
use crate::sync::cache::build_cache_panel_write;
use crate::sync::latency::{InputLatencyTracker, is_tracked_browser_action, log_latency_snapshot};
use crate::sync::ws_poll::{WsPoll, WsRead};
use crate::sync::{HubLatencyHistory, InputLatencySnapshot};
use crate::terminal::{MirrorStateStamp, MirrorUpdate, MirrorUpdateOutcome};

const IDLE_POLL_CAP: Duration = Duration::from_secs(1);
const OUTBOX_SWEEP_INTERVAL: Duration = Duration::from_millis(80);
const FILE_TRANSFER_POLL_CAP: Duration = Duration::from_millis(100);
const MAX_INBOUND_FRAMES_PER_PASS: usize = 16;

impl SyncSubscriber {
    #[must_use]
    pub fn hub_latency(&self) -> Arc<HubLatencyHistory> {
        self.0.lock().hub_pings.history()
    }

    #[must_use]
    pub fn input_latency(&self) -> Arc<InputLatencySnapshot> {
        self.0.lock().input_latency.snapshot_arc()
    }
}

pub(super) fn expire_records(recs: &mut [SyncInputRecord], now: u64) {
    for r in recs {
        if r.outcome.is_none() && !r.acked && is_input_expired(r.created_at_ms, r.ttl_ms, now) {
            (r.outcome, r.detail) = (Some(InputOutcome::Expired), "expired before delivery".into());
        }
    }
}

pub(super) fn sync_view(cache: &SyncSubscriberCache, sh: &SharedSub) -> bool {
    let v = cache.outbox_view();
    let Ok((next_seq, mut recs)) = v else { return false };
    let mut m = sh.lock();
    let max_db = recs.last().map_or(0, |r| r.input_seq);
    for inp in m.outbox.1.iter().map(|s| &s.input).filter(|i| i.input_seq > max_db) {
        recs.push(record_from_input(inp));
    }
    (m.outbox.2, m.outbox.0) = (recs, m.outbox.0.max(next_seq));
    true
}

pub(super) fn apply_panel_payload(state: &mut PanelMirrorState, payload: &EnvelopePayload) -> bool {
    match payload {
        EnvelopePayload::LineLogBatch(batch) => matches!(
            state.apply_line_log_batch(batch),
            LogApplyOutcome::Applied { epoch_reset: true, .. }
                | LogApplyOutcome::Applied {
                    appended_lines: 1..,
                    ..
                }
        ),
        EnvelopePayload::ScreenSnapshot(screen) => {
            matches!(state.apply_screen_snapshot(screen), ScreenApplyOutcome::Applied { .. })
        }
        EnvelopePayload::ScrollbackPageResponse(page) => {
            let _ = state.prepend_scrollback_page(page);
            false
        }
        _ => false,
    }
}

pub(super) fn record_queued_input(tracker: &mut InputLatencyTracker, clean: &ClientInput, seq: u64) {
    let key = (clean.target_node_id.clone(), clean.target_panel_id.clone());
    match clean.payload.as_ref() {
        Some(ClientInputPayload::RawBytes(_)) => {
            tracker.record_typing_queued(key, seq, clean.ttl_ms, Instant::now());
        }
        Some(ClientInputPayload::BrowserAction(action)) if is_tracked_browser_action(action) => {
            tracker.record_browser_action_queued(key, seq, clean.ttl_ms, Instant::now());
        }
        _ => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionEnd {
    Closed,
    DeadLink(DeadLinkReason),
    ReconnectNow,
}

#[derive(Default)]
pub(super) struct Session {
    pub(super) catchup_lines: u32,
    pub(super) sent_inputs: HashSet<u64>,
    pub(super) catchup_requests: HashMap<PanelKey, (u64, u64)>,
    pub(super) dead_link: DeadLinkProbe,
    pub(super) browser_video: SessionBrowserVideo,
    pub(super) simulated_link_gen: u64,
    status_queries: HashSet<u64>,
    last_part_at: Option<Instant>,
}

impl Session {
    /// The time since the hub showed that it is there: with a message at `rx`, or later with a
    /// part of one. The dead link rule does not use a part, because a part answers no input.
    fn silence(&self, rx: Instant) -> Duration {
        self.last_part_at.map_or(rx, |part| part.max(rx)).elapsed()
    }
}

pub(super) struct ConnectedSessionArgs<'a> {
    pub(super) cfg: &'a SyncSubscriberConfig,
    pub(super) video_rt: &'a BrowserVideoRuntime,
    pub(super) known: &'a str,
    pub(super) connected_at: Instant,
    pub(super) welcome_after: Duration,
    pub(super) advertised_browser_video: bool,
    pub(super) simulated_link_gen: u64,
}

pub(super) fn run_connected(
    ws: &mut Ws,
    welcome: Welcome,
    cache: &mut SyncSubscriberCache,
    shared: &SharedSub,
    args: &ConnectedSessionArgs<'_>,
) -> SessionEnd {
    match cache.apply_welcome(&welcome) {
        Ok(changed) => {
            let caps = &welcome.capabilities;
            let reconcile = args.known == welcome.store_id
                && caps
                    .iter()
                    .any(|c| c == horizon_sync_protocol::CAPABILITY_INPUT_STATUS_RECONCILE_V1);
            let has_pub = caps.iter().any(|c| c == CAPABILITY_NODE_PUBLISH_GRANT_V1);
            let has_dev = caps.iter().any(|c| c == CAPABILITY_DEVICE_FRAMES_V1);
            let has_br_video = caps.iter().any(|c| c == CAPABILITY_BROWSER_VIDEO_V1);
            let granted_role = DeviceRole::try_from(welcome.role)
                .ok()
                .filter(|&r| r != DeviceRole::Unspecified);
            let (hs, folder_wakes, repo_clone_wakes) = {
                let mut m = shared.lock();
                m.hub_pings
                    .connected(args.connected_at, args.cfg.ping_interval, changed, args.welcome_after);
                m.input_latency.connected(args.connected_at, changed);
                m.live_board_session = None;
                (m.granted_role, m.hub_device_frames, m.retry_requested) = (granted_role, has_dev, false);
                m.hub_panel_restart = caps.iter().any(|c| c == CAPABILITY_PANEL_RESTART_V1);
                m.direct.connected(caps);
                m.message_submit.connected(caps);
                m.hub_reads_answers = caps.iter().any(|c| c == CAPABILITY_INPUT_SUBMIT_V1);
                m.panel_files.connected(caps);
                let simulated = m.simulated_link.snapshot().0.is_some();
                m.settings
                    .connect(&args.cfg.hub_url, caps, ws.get_ref().tcp().peer_addr().ok(), simulated);
                m.paired_devices.connected(caps);
                let fl_wakes = m.folder_list.connected(caps);
                let rc_wakes = m.repo_clone.connected(caps);
                m.conversation
                    .connected(args.cfg.enable_conversation_sync, caps, changed);
                m.device_watches_dirty = has_dev && !m.device_watches.is_empty();
                (
                    m.core.0,
                    m.core.1,
                    m.dirty,
                    m.last_error,
                    m.last_failure,
                    m.node_publish_grant,
                ) = (
                    true,
                    Some(welcome.store_id),
                    (true, true, true),
                    None,
                    None,
                    Some(has_pub),
                );
                let handles = changed.then(|| {
                    (m.core.3, m.pages.1, m.outbox.0) = (None, VecDeque::new(), 1);
                    m.input_generation = Arc::default();
                    m.outbox.2.clear();
                    m.node_health.clear_entries();
                    (m.mirrors, m.outbox.1, m.dismissed, m.dismissed_ops) = Default::default();
                    shared.clear_input_pending();
                    m.attached.values_mut().flat_map(live_handles).collect::<Vec<_>>()
                });
                (handles, fl_wakes, rc_wakes)
            };
            crate::sync::folder_list_client::fire_wakes(folder_wakes);
            crate::sync::repo_clone_client::fire_wakes(repo_clone_wakes);
            if sync_view(cache, shared) {
                let empty = PanelMirrorState::default();
                for h in hs.into_iter().flatten() {
                    let _ = h.apply_mirror_state(&empty);
                }
                let params = RunSessionParams {
                    cfg: args.cfg,
                    video_rt: args.video_rt,
                    reconcile,
                    advertised_browser_video: args.advertised_browser_video,
                    hub_browser_video: has_br_video,
                    simulated_link_gen: args.simulated_link_gen,
                };
                return run(ws, cache, shared, &params);
            }
        }
        Err(err) => {
            let mut m = shared.lock();
            m.last_failure = Some(SyncConnectionFailure::Other(err.to_string()));
            m.last_error = Some(err.to_string());
        }
    }
    SessionEnd::Closed
}

pub(super) fn on_session_disconnected(shared: &SharedSub) {
    super::direct::stop(shared);
    let (disconnect_browser_handles, desktops, fl_wakes, rc_wakes, health_wakes) = {
        let mut m = shared.lock();
        if m.core.0 {
            m.hub_pings.disconnected(Instant::now());
        }
        m.input_latency.disconnected(Instant::now());
        (m.core.0, m.hub_device_frames, m.hub_panel_restart) = (false, false, false);
        m.message_submit = super::message_submit::MessageSubmitState::default();
        m.panel_files.disconnected();
        m.settings = super::home_settings::Client::default();
        m.paired_devices = super::paired_devices::Client::default();
        let fl_wakes = m.folder_list.disconnected();
        let rc_wakes = m.repo_clone.disconnected();
        let health_wakes = m.node_health.on_disconnected();
        m.conversation.disconnected();
        m.invalidate_offline_history_on_failure();
        (
            m.browser_mirrors
                .values_mut()
                .flat_map(super::browser_video::live_browser_handles)
                .collect::<Vec<_>>(),
            m.device_mirrors
                .values_mut()
                .flat_map(super::live_device_handles)
                .filter(super::SyncDeviceMirrorHandle::is_desktop_stream)
                .collect::<Vec<_>>(),
            fl_wakes,
            rc_wakes,
            health_wakes,
        )
    };
    for handle in desktops {
        handle.apply_synced_meta(horizon_sync_protocol::DevicePanelMeta::default());
    }
    crate::sync::folder_list_client::fire_wakes(fl_wakes);
    crate::sync::repo_clone_client::fire_wakes(rc_wakes);
    super::node_health::fire_health_wakes(health_wakes);
    for handle in &disconnect_browser_handles {
        handle.set_home_online(false);
    }
    super::browser_video::clear_browser_pictures(disconnect_browser_handles);
}

pub(super) struct RunSessionParams<'a> {
    pub(super) cfg: &'a SyncSubscriberConfig,
    pub(super) video_rt: &'a BrowserVideoRuntime,
    pub(super) reconcile: bool,
    pub(super) advertised_browser_video: bool,
    pub(super) hub_browser_video: bool,
    pub(super) simulated_link_gen: u64,
}

pub(super) fn run(
    ws: &mut Ws,
    cache: &mut SyncSubscriberCache,
    shared: &SharedSub,
    params: &RunSessionParams<'_>,
) -> SessionEnd {
    let cfg = params.cfg;
    let mut session = Session {
        catchup_lines: cfg.initial_catchup_lines,
        browser_video: SessionBrowserVideo::new(params.advertised_browser_video, params.hub_browser_video),
        simulated_link_gen: params.simulated_link_gen,
        ..Default::default()
    };
    if params.reconcile {
        session.status_queries = shared
            .lock()
            .outbox
            .2
            .iter()
            .filter(|r| r.acked && r.outcome.is_none())
            .take(MAX_PENDING_INPUTS_PER_DEVICE)
            .map(|r| r.input_seq)
            .collect();
        for &input_seq in &session.status_queries {
            let query = InputStatus {
                device_id: cfg.device_id.clone(),
                input_seq,
                ..Default::default()
            };
            if send_payload(ws, EnvelopePayload::InputStatus(query)).is_err() {
                return SessionEnd::Closed;
            }
        }
    }
    let Ok(mut ws_poll) = WsPoll::new(ws) else {
        return SessionEnd::Closed;
    };
    let _wake_guard = shared.4.attach(ws_poll.waker());
    let now = Instant::now();
    let (mut rx, mut last_sweep, mut last_prune, mut seq) = (now, now, now, 0u64);
    let mut last_ping: Option<Instant> = None;
    let mut ctx = (ws, cache, shared, session);
    let mut end = SessionEnd::Closed;
    while !shared.2.load(Ordering::Acquire) && ctx.3.silence(rx) < cfg.silence_timeout {
        if last_ping.is_none_or(|sent| sent.elapsed() >= cfg.ping_interval) {
            let Some(sent) = send_ping(ctx.0, shared, &mut seq) else {
                break;
            };
            last_ping = Some(sent);
        }
        if last_prune.elapsed() >= Duration::from_secs(1) {
            let now = Instant::now();
            last_prune = now;
            if let Some(snap) = shared.lock().input_latency.prune(now) {
                log_latency_snapshot(&snap);
            }
        }
        ctx.3.browser_video.flush_deferred_key_frame_requests(Instant::now());
        let (out_ok, sent_any) = flush_all_outbound(&mut ctx, params.video_rt, &mut last_sweep);
        if !out_ok {
            break;
        }
        let (in_ok, hit_would_block) = read_inbound(&mut ctx, params.video_rt, &mut rx);
        if !in_ok {
            break;
        }
        if ctx.3.browser_video.capabilities_are_stale(params.video_rt) {
            tracing::info!(
                browser_video = params.video_rt.can_advertise(),
                "browser H.264 decoder state changed; reconnecting subscriber once to advertise current capabilities"
            );
            end = SessionEnd::ReconnectNow;
            break;
        }
        {
            let mut m = shared.lock();
            m.simulated_link.advance_if_due(Instant::now());
            if m.simulated_link.generation() != ctx.3.simulated_link_gen {
                end = SessionEnd::ReconnectNow;
                break;
            }
        }
        match step_dead_link(&mut ctx, &mut seq, &mut last_ping, rx) {
            DeadLinkStep::Continue => {}
            DeadLinkStep::ProbeSent => continue,
            DeadLinkStep::End(reason) => {
                end = reason;
                break;
            }
        }
        if hit_would_block && !sent_any && !shared.2.load(Ordering::Acquire) {
            let wait = next_sub_poll_timeout(shared, cfg, last_ping, rx, last_sweep, last_prune, &ctx.3);
            if !wait.is_zero() {
                ws_poll.wait(Some(wait));
            }
        }
    }
    WsPoll::restore_blocking(ctx.0);
    end
}

fn flush_all_outbound(ctx: &mut SubRun<'_>, video_rt: &BrowserVideoRuntime, last_sweep: &mut Instant) -> (bool, bool) {
    let Ok(sent_direct) = super::direct::flush(ctx, video_rt) else {
        return (false, false);
    };
    let (out_ok, mut sent_any) = flush_outbound(ctx, video_rt, last_sweep);
    sent_any |= sent_direct;
    if !out_ok {
        return (false, sent_any);
    }
    let (convo_ok, convo_sent) = flush_conversation_outbound(ctx);
    sent_any |= convo_sent;
    if !convo_ok {
        return (false, sent_any);
    }
    match super::home_settings::flush(ctx) {
        Ok(sent) => sent_any |= sent,
        Err(()) => return (false, sent_any),
    }
    match super::paired_devices::flush(ctx) {
        Ok(sent) => sent_any |= sent,
        Err(()) => return (false, sent_any),
    }
    let (fl_ok, fl_sent) = folder_list::flush_folder_list_outbound(ctx);
    sent_any |= fl_sent;
    if !fl_ok {
        return (false, sent_any);
    }
    let (rc_ok, rc_sent) = repo_clone::flush_repo_clone_outbound(ctx);
    (rc_ok, sent_any | rc_sent)
}

enum DeadLinkStep {
    Continue,
    ProbeSent,
    End(SessionEnd),
}

fn send_ping(ws: &mut Ws, shared: &SharedSub, seq: &mut u64) -> Option<Instant> {
    *seq = seq.saturating_add(1);
    let sent = Instant::now();
    let sent_at_ms = now_ms();
    let ping = Ping {
        seq: *seq,
        sent_at_ms,
        node_health: None,
    };
    send_payload(ws, EnvelopePayload::Ping(ping)).ok()?;
    shared.lock().hub_pings.sent(*seq, sent_at_ms, sent);
    Some(sent)
}

fn step_dead_link(ctx: &mut SubRun<'_>, seq: &mut u64, last_ping: &mut Option<Instant>, rx: Instant) -> DeadLinkStep {
    let eval_now = Instant::now();
    let (hub_rtt, ping_in_flight) = {
        let m = ctx.2.lock();
        (m.hub_pings.dead_link_rtt(), m.hub_pings.in_flight_sent_at())
    };
    match ctx.3.dead_link.evaluate(eval_now, hub_rtt, ping_in_flight, rx) {
        DeadLinkAction::None => DeadLinkStep::Continue,
        DeadLinkAction::SendProbePing => {
            let Some(sent) = send_ping(ctx.0, ctx.2, seq) else {
                return DeadLinkStep::End(SessionEnd::Closed);
            };
            *last_ping = Some(sent);
            ctx.3.dead_link.record_probe_ping_sent(sent, ack_probe_after(hub_rtt));
            DeadLinkStep::ProbeSent
        }
        DeadLinkAction::DeclareDead(reason) => {
            tracing::warn!(
                target: "horizon::sync::subscriber",
                probe_after_ms = reason.probe_after.as_millis(),
                wait_elapsed_ms = reason.wait_elapsed.as_millis(),
                "ending sync subscriber session: {reason}"
            );
            let mut m = ctx.2.lock();
            m.last_failure = Some(SyncConnectionFailure::Unreachable);
            m.last_error = Some(reason.to_string());
            DeadLinkStep::End(SessionEnd::DeadLink(reason))
        }
    }
}

fn next_sub_poll_timeout(
    shared: &SharedSub,
    cfg: &SyncSubscriberConfig,
    last_ping: Option<Instant>,
    rx: Instant,
    last_sweep: Instant,
    last_prune: Instant,
    session: &Session,
) -> Duration {
    let now = Instant::now();
    let (
        has_pending,
        has_unacked,
        has_file_transfer,
        folder_wait,
        repo_clone_wait,
        hub_rtt,
        ping_in_flight,
        sim_expires_at,
        convo_resync_wait,
        direct_wait,
    ) = {
        let m = shared.lock();
        let pending = m.dirty.0
            || m.dirty.1
            || m.dirty.2
            || session.browser_video.has_watch_dirty()
            || (m.hub_device_frames && m.device_watches_dirty)
            || !m.outbox.1.is_empty()
            || !m.pages.1.is_empty()
            || !m.dismissed_ops.is_empty()
            || m.simulated_link.generation() != session.simulated_link_gen
            || m.folder_list.has_pending_outbound()
            || m.settings.has_outbound()
            || m.paired_devices.has_outbound()
            || m.repo_clone.has_pending_outbound()
            || m.conversation.has_pending_outbound(now);
        let unacked = m.outbox.2.iter().any(|r| r.outcome.is_none() && !r.acked);
        let files = m.panel_files.has_active();
        (
            pending,
            unacked,
            files,
            m.folder_list.next_timeout_wait(now),
            m.repo_clone.next_timeout_wait(now),
            m.hub_pings.dead_link_rtt(),
            m.hub_pings.in_flight_sent_at(),
            m.simulated_link.active_next_deadline(),
            m.conversation.next_resync_wait(now),
            m.direct.next_wait(now),
        )
    };
    if has_pending {
        return Duration::ZERO;
    }
    let mut wait = IDLE_POLL_CAP
        .min(cfg.silence_timeout.saturating_sub(session.silence(rx)))
        .min(Duration::from_secs(1).saturating_sub(last_prune.elapsed()));
    if let Some(sent) = last_ping {
        wait = wait.min(cfg.ping_interval.saturating_sub(sent.elapsed()));
    }
    if has_unacked {
        wait = wait.min(OUTBOX_SWEEP_INTERVAL.saturating_sub(last_sweep.elapsed()));
    }
    if let Some(dead_link_wait) = session.dead_link.next_deadline(now, hub_rtt, ping_in_flight) {
        wait = wait.min(dead_link_wait);
    }
    if let Some(kf_wait) = session.browser_video.next_key_frame_wait(now) {
        wait = wait.min(kf_wait);
    }
    if let Some(remaining) = direct_wait {
        wait = wait.min(remaining);
    }
    if let Some(resync_wait) = convo_resync_wait {
        wait = wait.min(resync_wait);
    }
    if let Some(fl_wait) = folder_wait {
        wait = wait.min(fl_wait);
    }
    if let Some(rc_wait) = repo_clone_wait {
        wait = wait.min(rc_wait);
    }
    if has_file_transfer {
        wait = wait.min(FILE_TRANSFER_POLL_CAP);
    }
    if let Some(exp) = sim_expires_at {
        wait = wait.min(exp.saturating_duration_since(now));
    }
    wait
}

fn read_inbound(ctx: &mut SubRun<'_>, video_rt: &BrowserVideoRuntime, rx: &mut Instant) -> (bool, bool) {
    for _ in 0..MAX_INBOUND_FRAMES_PER_PASS {
        match WsPoll::read(ctx.0) {
            WsRead::Message(Message::Binary(bytes)) => {
                *rx = Instant::now();
                let Ok(env) = decode_and_sanitize_envelope(&bytes) else {
                    return (false, false);
                };
                ctx.3.dead_link.record_inbound_frame();
                if !handle_sub_inbound_payload(ctx, video_rt, *rx, env.payload) {
                    return (false, false);
                }
                if ctx.2.is_input_pending() {
                    return (true, false);
                }
            }
            WsRead::Message(Message::Ping(_)) => {
                *rx = Instant::now();
                ctx.3.dead_link.record_inbound_frame();
                WsPoll::restore_blocking(ctx.0);
                let _ = ctx.0.flush();
                if ctx.2.is_input_pending() {
                    return (true, false);
                }
            }
            WsRead::Message(Message::Pong(_)) => {
                *rx = Instant::now();
                ctx.3.dead_link.record_inbound_frame();
                if ctx.2.is_input_pending() {
                    return (true, false);
                }
            }
            WsRead::Message(Message::Frame(_)) => {
                if ctx.2.is_input_pending() {
                    return (true, false);
                }
            }
            WsRead::Empty { part_arrived } => {
                if part_arrived {
                    ctx.3.last_part_at = Some(Instant::now());
                }
                return (true, true);
            }
            WsRead::Message(Message::Close(_) | Message::Text(_)) | WsRead::Ended => return (false, false),
        }
    }
    (true, false)
}

fn handle_sub_inbound_payload(
    ctx: &mut SubRun<'_>,
    video_rt: &BrowserVideoRuntime,
    rx: Instant,
    payload: Option<EnvelopePayload>,
) -> bool {
    match payload {
        Some(EnvelopePayload::Ping(p)) => {
            let pong = Pong {
                seq: p.seq,
                sent_at_ms: p.sent_at_ms,
                node_health: Vec::new(),
            };
            send_payload(ctx.0, EnvelopePayload::Pong(pong)).is_ok()
        }
        Some(EnvelopePayload::Pong(p)) => {
            let health_wakes = {
                let mut m = ctx.2.lock();
                m.hub_pings.received(&p, rx);
                m.node_health.apply_pong(&p.node_health)
            };
            super::node_health::fire_health_wakes(health_wakes);
            true
        }
        Some(EnvelopePayload::BoardSummary(b)) => apply_board_summary(ctx.1, ctx.2, &b),
        Some(EnvelopePayload::InputAck(a)) => {
            if a.device_id == ctx.2.0.0 {
                ctx.3.dead_link.record_input_acked_through(a.acked_input_seq);
            }
            ctx.1.apply_input_ack(&a).is_ok() && sync_view(ctx.1, ctx.2)
        }
        Some(EnvelopePayload::InputStatus(s)) => apply_status(ctx, &s),
        Some(EnvelopePayload::BrowserFrame(frame)) => apply_browser_frame(ctx, video_rt, &frame),
        Some(EnvelopePayload::DeviceFrame(frame)) => apply_device_frame(ctx, &frame),
        Some(EnvelopePayload::DirectDesktopReply(reply)) => super::direct::reply(ctx.2, &reply, video_rt),
        Some(EnvelopePayload::PanelFileChunk(chunk)) => panel_files::apply_chunk(ctx, &chunk),
        Some(EnvelopePayload::PanelFileUploadReply(r)) => panel_files::apply_upload_reply(ctx, &r),
        Some(EnvelopePayload::FolderListReply(r)) => folder_list::apply_reply(ctx, &r),
        Some(EnvelopePayload::HomeSettingsReply(reply)) => ctx.2.lock().settings.receive(reply),
        Some(EnvelopePayload::PairedDevicesReply(reply)) => ctx.2.lock().paired_devices.receive(reply),
        Some(EnvelopePayload::HomeSettingsRequest(_) | EnvelopePayload::PairedDevicesRequest(_)) => false,
        Some(EnvelopePayload::RepoSearchReply(r)) => repo_clone::apply_search_reply(ctx, &r),
        Some(EnvelopePayload::RepoCloneProbeReply(r)) => repo_clone::apply_probe_reply(ctx, &r),
        Some(EnvelopePayload::RepoCloneEvent(ev)) => repo_clone::apply_clone_event(ctx, &ev),
        Some(EnvelopePayload::ConversationFull(msg)) => apply_conversation_full(ctx, msg),
        Some(EnvelopePayload::ConversationDelta(msg)) => apply_conversation_delta(ctx, msg),
        Some(EnvelopePayload::ConversationFallback(msg)) => apply_conversation_fallback(ctx, &msg),
        Some(EnvelopePayload::ConversationPictureChunk(msg)) => apply_conversation_picture_chunk(ctx, &msg),
        Some(EnvelopePayload::ConversationFileChunk(msg)) => apply_conversation_file_chunk(ctx, msg),
        Some(EnvelopePayload::ConversationHistoryPage(msg)) => apply_conversation_history_page(ctx, msg),
        Some(EnvelopePayload::Error(err)) => {
            let mut m = ctx.2.lock();
            m.last_failure = Some(classify_protocol_error(&err.code, &err.message));
            m.last_error = Some(format!("{}: {}", err.code, err.message));
            !err.fatal
        }
        Some(ref p) => update_panel(ctx, p),
        None => true,
    }
}

fn clone_panel_mirror_for_fallback(shared: &SharedSub, key: &PanelKey) -> Option<PanelMirrorState> {
    let cloned = shared.lock().mirrors.get(key).cloned();
    if cloned.is_some() {
        shared.record_full_mirror_clone();
    }
    cloned
}

fn update_panel(ctx: &mut SubRun<'_>, p: &EnvelopePayload) -> bool {
    let key = match p {
        EnvelopePayload::LineLogBatch(b) => (b.node_id.clone(), b.panel_id.clone()),
        EnvelopePayload::ScreenSnapshot(sc) => (sc.node_id.clone(), sc.panel_id.clone()),
        EnvelopePayload::ScrollbackPageResponse(pg) => (pg.node_id.clone(), pg.panel_id.clone()),
        _ => return true,
    };
    let ret = ctx.2.0.2;
    let prev_persisted = ctx.1.persisted_panel_stamp(&key);
    let (upd, cache_write, handles, heal_cur, log_snap) = {
        let mut m_lock = ctx.2.lock();
        let mem = &mut *m_lock;
        let hs = mem.attached.get_mut(&key).map_or_else(Vec::new, live_handles);
        let mk = || PanelMirrorState::with_retention(&key.0, &key.1, ret);
        let m = mem.mirrors.entry(key.clone()).or_insert_with(mk);
        let before = MirrorStateStamp::from_state(m);
        let changed = apply_panel_payload(m, p);
        let after = MirrorStateStamp::from_state(m);
        let cur = m.needs_catch_up();
        let upd = MirrorUpdate::from_transition(before, after, m, !hs.is_empty());
        let cache_write = build_cache_panel_write(prev_persisted, &upd, m);
        let log_snap = changed
            .then(|| mem.input_latency.record_terminal_mirror_change(&key, Instant::now()))
            .flatten();
        (upd, cache_write, hs, cur, log_snap)
    };
    if let Some(snap) = log_snap {
        log_latency_snapshot(&snap);
    }
    let mut fallback_handles = Vec::new();
    for h in handles {
        if matches!(h.apply_mirror_update(&upd), MirrorUpdateOutcome::NeedsFull) {
            fallback_handles.push(h);
        }
    }
    let mut full_state = None;
    if !fallback_handles.is_empty() {
        full_state = clone_panel_mirror_for_fallback(ctx.2, &key);
        if let Some(state) = full_state.as_ref() {
            for h in fallback_handles {
                let _ = h.apply_mirror_state(state);
            }
        }
    }
    match ctx.1.persist_panel_write((&key.0, &key.1), &upd, &cache_write) {
        Ok(true) => {}
        Ok(false) => {
            let state = full_state.or_else(|| clone_panel_mirror_for_fallback(ctx.2, &key));
            if let Some(state) = state.as_ref() {
                let _ = ctx
                    .1
                    .persist_panel_delta((&key.0, &key.1), state)
                    .inspect_err(|e| tracing::warn!("{e}"));
            }
        }
        Err(e) => tracing::warn!("{e}"),
    }
    let Some(mut cur) = heal_cur else {
        ctx.3.catchup_requests.remove(&key);
        return true;
    };
    if cur.epoch == 0 || cur.acked_line_no == 0 {
        cur.max_catchup_lines = ctx.3.catchup_lines;
    }
    let mark = (cur.epoch, cur.acked_line_no);
    ctx.3.catchup_requests.insert(key, mark) == Some(mark)
        || send_payload(
            ctx.0,
            EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors: vec![cur] }),
        )
        .is_ok()
}

pub(super) fn apply_status(ctx: &mut SubRun<'_>, status: &InputStatus) -> bool {
    if status.device_id != ctx.2.0.0 {
        return true;
    }
    let result = if status.outcome == 0 {
        if status.detail != PRUNED_INPUT_STATUS_DETAIL || !ctx.3.status_queries.remove(&status.input_seq) {
            return true;
        }
        ctx.1.archive_pruned_input(status.input_seq)
    } else {
        ctx.3.status_queries.remove(&status.input_seq);
        ctx.3.dead_link.record_input_acked(status.input_seq);
        ctx.1.apply_status(status)
    };
    let ok = result.is_ok() && sync_view(ctx.1, ctx.2);
    super::message_submit::note_status(ctx.2, status);
    let log_snap = ctx
        .2
        .lock()
        .input_latency
        .record_input_status(status.input_seq, status.outcome, Instant::now());
    if let Some(snap) = log_snap {
        log_latency_snapshot(&snap);
    }
    ok
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::net::{TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::{Arc, mpsc};

    use horizon_netsim::ProfileName;
    use horizon_sync_protocol::{
        CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1, ConversationDelta, DEFAULT_INPUT_TTL_MS,
        LineLogBatch, PROTOCOL_VERSION, PanelRef, RetentionPolicy, SyncEnvelope, encode_envelope,
    };
    use tempfile::tempdir;
    use tungstenite::WebSocket;

    use super::*;
    use crate::sync::subscriber::simulated_link::SimulatedLinkRequest;
    use crate::sync::subscriber::{SharedSub, SubscriberMem, enqueue_mem_raw_chunks};
    use crate::sync::ws_poll::SyncStream;
    use crate::sync::ws_poll::parts::{deliver, deliver_during_the_next_read, hub_frame};
    use crate::sync::{SyncSubscriberAuth, SyncSubscriberConfig};
    use crate::terminal::MirrorInputKind;
    use crate::{OutputWake, Terminal};

    fn loopback_ws_pair() -> (Ws, WebSocket<TcpStream>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback ws");
        let addr = listener.local_addr().expect("local addr");
        let server_handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            tungstenite::accept(stream).expect("accept ws")
        });
        let stream = TcpStream::connect(addr).expect("connect tcp");
        let _ = stream.set_nodelay(true);
        let (client_ws, _) =
            tungstenite::client(format!("ws://{addr}/sync"), SyncStream::new(stream)).expect("connect ws");
        let server_ws = server_handle.join().expect("server accept");
        (client_ws, server_ws)
    }

    fn single_line_batch(line_no: u64, text: &str) -> EnvelopePayload {
        EnvelopePayload::LineLogBatch(LineLogBatch {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            epoch: 1,
            base_line_no: 0,
            start_line_no: line_no,
            lines: vec![text.into()],
        })
    }

    fn ws_server_binary_frame_len(payload_len: usize) -> usize {
        let header_len = if payload_len < 126 {
            2
        } else if u16::try_from(payload_len).is_ok() {
            4
        } else {
            10
        };
        header_len + payload_len
    }

    fn send_env_wire_len(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) -> usize {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        let wire_len = ws_server_binary_frame_len(bytes.len());
        ws.send(Message::Binary(bytes.into())).expect("send ws");
        wire_len
    }

    fn send_env(ws: &mut WebSocket<TcpStream>, payload: EnvelopePayload) {
        let _ = send_env_wire_len(ws, payload);
    }

    /// Sends all `payloads` on `server_ws` and waits until every frame byte has
    /// reached `client_ws`'s kernel receive buffer, so non-blocking reads in the
    /// test do not race loopback TCP delivery.
    fn send_and_wait_readable(
        server_ws: &mut WebSocket<TcpStream>,
        client_ws: &Ws,
        payloads: impl IntoIterator<Item = EnvelopePayload>,
    ) {
        let mut ws_poll = WsPoll::new(client_ws).expect("ws poll");
        let mut expected_bytes = 0usize;
        for payload in payloads {
            expected_bytes += send_env_wire_len(server_ws, payload);
        }
        let mut probe = vec![0u8; expected_bytes];
        let deadline = Instant::now() + Duration::from_secs(5);
        WsPoll::prepare_read(client_ws);
        loop {
            match client_ws.get_ref().tcp().peek(&mut probe) {
                Ok(n) if n >= expected_bytes => break,
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(e) => panic!("unexpected peek error waiting for {expected_bytes} bytes: {e}"),
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(
                !rem.is_zero(),
                "timed out waiting for {expected_bytes} bytes on loopback socket"
            );
            ws_poll.wait(Some(rem.min(Duration::from_millis(5))));
        }
        WsPoll::restore_blocking(client_ws);
    }

    fn recv_env(ws: &mut WebSocket<TcpStream>) -> EnvelopePayload {
        loop {
            match ws.read().expect("read ws") {
                Message::Binary(bytes) => {
                    return decode_and_sanitize_envelope(&bytes)
                        .expect("decode")
                        .payload
                        .expect("payload");
                }
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
                other => panic!("unexpected ws message: {other:?}"),
            }
        }
    }

    fn test_sub_ctx(dir: &std::path::Path) -> (SyncSubscriberCache, Arc<SharedSub>, Arc<BrowserVideoRuntime>, Session) {
        let cache = SyncSubscriberCache::open(&dir.join("sub.sqlite"), "dev-away", RetentionPolicy::default())
            .expect("open cache");
        let mut mem = SubscriberMem::default();
        let mut seed = PanelMirrorState::new("home-a", "p-1");
        let _ = seed.apply_screen_snapshot(&horizon_sync_protocol::ScreenSnapshot {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            epoch: 1,
            screen_rev: 1,
            rows: 6,
            cols: 40,
            lines: vec!["ready".into()],
            ..Default::default()
        });
        mem.mirrors.insert(("home-a".into(), "p-1".into()), seed);
        let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let shared = Arc::new(SharedSub::new(pol, mem));
        let video_rt = BrowserVideoRuntime::for_subscriber(&shared, None, false);
        let session = Session::default();
        (cache, shared, video_rt, session)
    }

    #[test]
    fn sync_direct_desktop_subscriber_sends_only_grants_beside_ordinary_device_watches() {
        use horizon_sync_protocol::{
            BoardSummary, CAPABILITY_DIRECT_DESKTOP_V1, DevicePanelMeta, DeviceWatchTarget, DirectDesktopOperation,
            DirectDesktopOutcome, DirectDesktopReply, NodeSummary, PanelKind, PanelSummary,
        };

        const PANEL: &str = "desktop-direct-0aef348b-2395-4513-bab8-c987123456ef";
        let dir = tempdir().unwrap();
        let (mut client, mut hub) = loopback_ws_pair();
        let (mut cache, shared, video, session) = test_sub_ctx(dir.path());
        let sub = SyncSubscriber(Arc::clone(&shared), None);
        {
            let mut mem = shared.lock();
            mem.core.0 = true;
            mem.granted_role = Some(DeviceRole::Full);
            mem.hub_device_frames = true;
            mem.direct.connected(&[CAPABILITY_DIRECT_DESKTOP_V1.into()]);
        }
        let board = BoardSummary {
            store_id: "store".into(),
            nodes: vec![NodeSummary {
                node_id: "node".into(),
                online: true,
                ..Default::default()
            }],
            panels: vec![PanelSummary {
                node_id: "node".into(),
                panel_id: PANEL.into(),
                kind: PanelKind::Device as i32,
                device_meta: Some(DevicePanelMeta {
                    connected: true,
                    ..Default::default()
                }),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(apply_board_summary(&mut cache, &shared, &board));
        let (_, mirror) = crate::DevicePanelState::synced_mirror(None, DeviceRole::Full);
        sub.register_device_mirror("node", PANEL, &mirror);
        let target = |id: &str| DeviceWatchTarget {
            node_id: "node".into(),
            panel_id: id.into(),
            max_fps: 8,
            ..Default::default()
        };
        sub.set_device_watches(vec![target(PANEL), target("ordinary")]);
        let mut ctx = (&mut client, &mut cache, shared.as_ref(), session);
        let mut sweep = Instant::now();
        assert_eq!(flush_all_outbound(&mut ctx, &video, &mut sweep), (true, true));
        let EnvelopePayload::DirectDesktopRequest(open) = recv_env(&mut hub) else {
            panic!("expected a grant request")
        };
        assert_eq!(open.operation(), DirectDesktopOperation::Open);
        assert!(open.proof_sha256.len() == 32 && !open.control);
        let EnvelopePayload::DeviceWatch(w) = recv_env(&mut hub) else {
            panic!("expected a device watch")
        };
        assert_eq!(w.targets.len(), 1);
        assert_eq!(w.targets[0].panel_id, "ordinary");
        let unavailable = DirectDesktopReply {
            node_id: "node".into(),
            panel_id: PANEL.into(),
            request_id: open.request_id,
            outcome: DirectDesktopOutcome::Unavailable as i32,
            ..Default::default()
        };
        send_and_wait_readable(&mut hub, ctx.0, [EnvelopePayload::DirectDesktopReply(unavailable)]);
        assert!(read_inbound(&mut ctx, &video, &mut Instant::now()).0);
        assert_eq!(flush_all_outbound(&mut ctx, &video, &mut sweep), (true, false));
        assert!(mirror.remote_view_only());
        assert!(mirror.frame_slot().latest().is_none());
        assert!(sub.input_records().is_empty());
    }

    #[test]
    fn sync_home_settings_hub_cannot_inspect_or_remove_away_secrets() {
        use horizon_sync_protocol::{CAPABILITY_HOME_SETTINGS_V1, HomeSettingsAction, HomeSettingsRequest};
        use std::io::Read as _;

        for action in [
            HomeSettingsAction::Inspect(true),
            HomeSettingsAction::Remove("AWAY_ONLY_EXAMPLE".into()),
        ] {
            let dir = tempdir().expect("private cache");
            let (mut client, mut hub) = loopback_ws_pair();
            let (mut cache, shared, video, session) = test_sub_ctx(dir.path());
            {
                let mut m = shared.lock();
                m.core.0 = true;
                m.granted_role = Some(DeviceRole::Full);
                m.settings.connect(
                    "ws://localhost/sync",
                    &[CAPABILITY_HOME_SETTINGS_V1.into()],
                    client.get_ref().tcp().peer_addr().ok(),
                    false,
                );
            }
            // Prove the subscriber processes a valid inbound message first.
            send_and_wait_readable(
                &mut hub,
                &client,
                [EnvelopePayload::Ping(Ping {
                    seq: 1,
                    sent_at_ms: 1,
                    node_health: None,
                })],
            );
            let mut rx = Instant::now();
            let mut ctx = (&mut client, &mut cache, shared.as_ref(), session);
            assert!(read_inbound(&mut ctx, &video, &mut rx).0);
            assert!(matches!(recv_env(&mut hub), EnvelopePayload::Pong(_)));

            let request = HomeSettingsRequest {
                request_id: 1,
                node_id: "dev-away".into(),
                revision: u64::from(matches!(action, HomeSettingsAction::Remove(_))),
                action: Some(action),
            };
            request
                .validate()
                .expect("valid settings operation in the wrong direction");
            send_and_wait_readable(&mut hub, ctx.0, [EnvelopePayload::HomeSettingsRequest(request)]);
            assert!(!read_inbound(&mut ctx, &video, &mut rx).0, "end this connection");
            assert!(!shared.lock().settings.has_outbound());
            drop(client);
            // EOF, with no reply bytes, including names or status.
            let mut first = [0; 1];
            assert_eq!(hub.get_mut().read(&mut first).expect("end of stream"), 0);
        }
    }

    #[test]
    fn sync_part_of_a_message_ends_the_silence_one_time() {
        const LIMIT: Duration = Duration::from_secs(6);
        let dir = tempdir().expect("private cache");
        let (mut client, mut hub) = loopback_ws_pair();
        let (mut cache, shared, video, session) = test_sub_ctx(dir.path());
        let mut ctx = (&mut client, &mut cache, shared.as_ref(), session);
        let frame = hub_frame(EnvelopePayload::Ping(Ping {
            seq: 7,
            sent_at_ms: 9,
            node_health: None,
        }));
        let (first, rest) = frame.split_at(4);
        let now = Instant::now();
        let long_ago = now.checked_sub(LIMIT * 2).expect("uptime");
        let mut rx = long_ago;
        assert!(ctx.3.silence(rx) > LIMIT);

        deliver(hub.get_mut(), ctx.0, first);
        assert_eq!(read_inbound(&mut ctx, &video, &mut rx), (true, true));
        assert!(ctx.3.silence(rx) < LIMIT, "the part must end the silence");
        let mut cfg = SyncSubscriberConfig::new(
            "ws://127.0.0.1/sync",
            SyncSubscriberAuth::bearer("test-token"),
            dir.path().join("sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        cfg.silence_timeout = LIMIT;
        let wait = next_sub_poll_timeout(&shared, &cfg, None, rx, now, now, &ctx.3);
        assert!(!wait.is_zero(), "the loop must sleep until the new limit");

        // A part answers no key: the probe still waits, and the session ends.
        assert_eq!(rx, long_ago);
        ctx.3.dead_link.record_input_sent(1, long_ago);
        ctx.3.dead_link.record_probe_ping_sent(long_ago, LIMIT);
        ctx.3.last_part_at = None;
        assert_eq!(read_inbound(&mut ctx, &video, &mut rx), (true, true));
        assert_eq!(ctx.3.last_part_at, None, "the same part must not count again");
        deliver(hub.get_mut(), ctx.0, &rest[..1]);
        assert_eq!(read_inbound(&mut ctx, &video, &mut rx), (true, true));
        assert!(ctx.3.last_part_at.is_some());
        assert!(matches!(
            ctx.3.dead_link.evaluate(Instant::now(), None, None, rx),
            DeadLinkAction::DeclareDead(_)
        ));

        deliver(hub.get_mut(), ctx.0, &rest[1..]);
        assert_eq!(read_inbound(&mut ctx, &video, &mut rx), (true, true));
        assert!(rx > long_ago);
        ctx.3.last_part_at = Some(long_ago);
        assert!(ctx.3.silence(rx) < LIMIT, "a message after the last part must count");
        assert!(matches!(recv_env(&mut hub), EnvelopePayload::Pong(pong) if pong.seq == 7));
    }

    #[test]
    fn sync_part_of_a_message_that_arrives_during_a_read_ends_the_silence() {
        const LIMIT: Duration = Duration::from_secs(6);
        let dir = tempdir().expect("private cache");
        let (mut client, hub) = loopback_ws_pair();
        let (mut cache, shared, video, session) = test_sub_ctx(dir.path());
        let mut ctx = (&mut client, &mut cache, shared.as_ref(), session);
        let long_ago = Instant::now().checked_sub(LIMIT * 2).expect("uptime");
        let mut rx = long_ago;

        deliver_during_the_next_read(hub.get_ref(), ctx.0, &[0x82]);
        assert_eq!(read_inbound(&mut ctx, &video, &mut rx), (true, true));
        assert!(ctx.3.silence(rx) < LIMIT, "the part arrived before the read took it");

        ctx.3.last_part_at = None;
        assert_eq!(read_inbound(&mut ctx, &video, &mut rx), (true, true));
        assert_eq!(ctx.3.last_part_at, None, "the same part must not count again");
    }

    fn gap_delta(base_revision: u64, revision: u64) -> ConversationDelta {
        ConversationDelta {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
            subscriber_id: 0,
            base_revision,
            revision,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 1,
            agent_sent_files: None,
            ..Default::default()
        }
    }

    #[test]
    fn poll_timeout_fires_conversation_resync_and_simulated_link_timers_together() {
        let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let shared = SharedSub::new(pol, SubscriberMem::default());
        let cfg = SyncSubscriberConfig::new(
            "ws://127.0.0.1:9/sync",
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            PathBuf::from("/tmp/sub.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        let now = Instant::now();
        let armed_at = now.checked_sub(Duration::from_millis(800)).unwrap_or(now);
        {
            let mut m = shared.lock();
            m.simulated_link.set(
                Some(SimulatedLinkRequest::new(ProfileName::MidHaul).with_duration(Duration::from_secs(300))),
                now,
            );
            m.conversation.connected(
                true,
                &[
                    CAPABILITY_CONVERSATION_V1.into(),
                    CAPABILITY_CONVERSATION_EPOCH_V1.into(),
                ],
                false,
            );
            m.conversation.set_desired(vec![PanelRef {
                node_id: "node-home".into(),
                panel_id: "pa-1".into(),
            }]);
            let _ = m.conversation.take_outbound(armed_at);
            m.conversation.apply_delta(gap_delta(5, 6), armed_at);
            assert_eq!(m.conversation.take_outbound(armed_at).len(), 1);
        }

        let sim_gen = shared.lock().simulated_link.generation();
        let session = Session {
            simulated_link_gen: sim_gen,
            ..Default::default()
        };
        let wait = next_sub_poll_timeout(&shared, &cfg, Some(now), now, now, now, &session);
        assert!(
            wait <= Duration::from_millis(350),
            "poll timeout must clamp to conversation resync wait even with 300s simulated link: {wait:?}"
        );

        // Once the resync retry is due, has_pending_outbound wakes the loop immediately.
        let past = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
        {
            let mut m = shared.lock();
            m.conversation.disconnected();
            m.conversation.connected(
                true,
                &[
                    CAPABILITY_CONVERSATION_V1.into(),
                    CAPABILITY_CONVERSATION_EPOCH_V1.into(),
                ],
                false,
            );
            let _ = m.conversation.take_outbound(past);
            m.conversation.apply_delta(gap_delta(5, 6), past);
            assert_eq!(m.conversation.take_outbound(past).len(), 1);
        }
        let due = next_sub_poll_timeout(&shared, &cfg, Some(now), now, now, now, &session);
        assert_eq!(due, Duration::ZERO);

        // Changing simulated link generation also wakes the loop immediately.
        shared.lock().conversation.disconnected();
        shared.lock().simulated_link.set(None, now);
        let sim_wake = next_sub_poll_timeout(&shared, &cfg, Some(now), now, now, now, &session);
        assert_eq!(sim_wake, Duration::ZERO);
    }

    #[test]
    fn queued_key_is_sent_after_at_most_one_frame() {
        // Bound: K = 1 inbound catch-up payload applied before a queued key is written to the socket,
        // while all remaining N - 1 queued catch-up payloads stay in strict arrival order.
        const QUEUED_PAYLOADS: u64 = 12;

        let dir = tempdir().expect("tempdir");
        let (mut client_ws, mut server_ws) = loopback_ws_pair();
        let (mut cache, shared, video_rt, session) = test_sub_ctx(dir.path());

        send_and_wait_readable(
            &mut server_ws,
            &client_ws,
            (0..QUEUED_PAYLOADS).map(|idx| single_line_batch(idx, &format!("catchup-{idx:02}"))),
        );
        assert!(
            enqueue_mem_raw_chunks(
                &shared,
                ("home-a", "p-1"),
                b"k",
                DEFAULT_INPUT_TTL_MS,
                MirrorInputKind::Classified
            )
            .is_ok()
        );
        assert!(shared.is_input_pending());

        let (mut rx, mut last_sweep) = (Instant::now(), Instant::now());
        let mut ctx = (&mut client_ws, &mut cache, shared.as_ref(), session);

        // Even with 12 inbound catch-up payloads ready on the socket, read_inbound exits after K = 1 frame.
        let (in_ok, hit_would_block) = read_inbound(&mut ctx, &video_rt, &mut rx);
        assert!(in_ok);
        assert!(!hit_would_block);
        let tail_before_send = ctx
            .2
            .lock()
            .mirrors
            .get(&("home-a".into(), "p-1".into()))
            .map_or(0, |m| m.tail_line_no());
        assert_eq!(
            tail_before_send, 1,
            "at most K = 1 catch-up payload may apply before send"
        );

        // Next loop step writes the queued key to the socket before any further catch-up payload applies.
        let (out_ok, sent_any) = flush_all_outbound(&mut ctx, &video_rt, &mut last_sweep);
        assert!(out_ok && sent_any);
        assert!(!ctx.2.is_input_pending());
        match recv_env(&mut server_ws) {
            EnvelopePayload::ClientInput(inp) => {
                assert_eq!(inp.target_node_id, "home-a");
                assert_eq!(inp.target_panel_id, "p-1");
                assert_eq!(inp.payload, Some(ClientInputPayload::RawBytes(b"k".to_vec())));
            }
            other => panic!("expected queued ClientInput on socket, got {other:?}"),
        }
        let tail_after_send = ctx
            .2
            .lock()
            .mirrors
            .get(&("home-a".into(), "p-1".into()))
            .map_or(0, |m| m.tail_line_no());
        assert_eq!(tail_after_send, 1);

        // Without further queued input, the remaining 11 catch-up payloads drain in exact arrival order.
        let (in_ok, _) = read_inbound(&mut ctx, &video_rt, &mut rx);
        assert!(in_ok);
        let lines: Vec<String> = ctx
            .2
            .lock()
            .mirrors
            .get(&("home-a".into(), "p-1".into()))
            .expect("mirror state")
            .scrollback()
            .iter()
            .cloned()
            .collect();
        let expected: Vec<String> = (0..QUEUED_PAYLOADS).map(|i| format!("catchup-{i:02}")).collect();
        assert_eq!(lines, expected);
    }

    #[test]
    fn continuous_typing_never_starves_catchup_progress() {
        // Starvation bound: even when a fresh key is queued before every read_inbound pass,
        // every outbound flush cycle advances inbound catch-up by at least 1 payload (N payloads in <= N cycles).
        const QUEUED_PAYLOADS: u64 = 20;

        let dir = tempdir().expect("tempdir");
        let (mut client_ws, mut server_ws) = loopback_ws_pair();
        let (mut cache, shared, video_rt, session) = test_sub_ctx(dir.path());

        send_and_wait_readable(
            &mut server_ws,
            &client_ws,
            (0..QUEUED_PAYLOADS).map(|idx| single_line_batch(idx, &format!("stream-{idx:02}"))),
        );

        let (mut rx, mut last_sweep) = (Instant::now(), Instant::now());
        let mut ctx = (&mut client_ws, &mut cache, shared.as_ref(), session);

        for idx in 0..QUEUED_PAYLOADS {
            let key = b'a' + u8::try_from(idx).expect("u8");
            assert!(
                enqueue_mem_raw_chunks(
                    ctx.2,
                    ("home-a", "p-1"),
                    &[key],
                    DEFAULT_INPUT_TTL_MS,
                    MirrorInputKind::Classified
                )
                .is_ok()
            );

            let (in_ok, hit_would_block) = read_inbound(&mut ctx, &video_rt, &mut rx);
            assert!(in_ok);
            assert!(!hit_would_block || idx + 1 == QUEUED_PAYLOADS);

            let tail = ctx
                .2
                .lock()
                .mirrors
                .get(&("home-a".into(), "p-1".into()))
                .map_or(0, |m| m.tail_line_no());
            assert_eq!(
                tail,
                idx + 1,
                "catch-up must advance by 1 payload per cycle even while typing continuously"
            );

            let (out_ok, sent_any) = flush_all_outbound(&mut ctx, &video_rt, &mut last_sweep);
            assert!(out_ok && sent_any);
            match recv_env(&mut server_ws) {
                EnvelopePayload::ClientInput(inp) => {
                    assert_eq!(inp.input_seq, idx + 1);
                    assert_eq!(inp.payload, Some(ClientInputPayload::RawBytes(vec![key])));
                }
                other => panic!("expected ClientInput #{idx}, got {other:?}"),
            }
        }

        let lines: Vec<String> = ctx
            .2
            .lock()
            .mirrors
            .get(&("home-a".into(), "p-1".into()))
            .expect("mirror state")
            .scrollback()
            .iter()
            .cloned()
            .collect();
        let expected: Vec<String> = (0..QUEUED_PAYLOADS).map(|i| format!("stream-{i:02}")).collect();
        assert_eq!(lines, expected);
    }

    fn spawn_r4_mock_hub(
        queued_payloads: u64,
    ) -> (
        std::net::SocketAddr,
        mpsc::Receiver<()>,
        mpsc::Receiver<()>,
        mpsc::Sender<()>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock hub");
        let addr = listener.local_addr().expect("mock hub addr");
        let (all_sent_tx, all_sent_rx) = mpsc::channel();
        let (key_recv_tx, key_recv_rx) = mpsc::channel();
        let (stop_srv_tx, stop_srv_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept sub");
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut ws = tungstenite::accept(stream).expect("ws accept");
            assert!(matches!(recv_env(&mut ws), EnvelopePayload::Hello(_)));
            send_env(
                &mut ws,
                EnvelopePayload::Welcome(Welcome {
                    protocol_version: PROTOCOL_VERSION,
                    store_id: "store-r4".into(),
                    role: DeviceRole::Full as i32,
                    ..Default::default()
                }),
            );
            loop {
                match recv_env(&mut ws) {
                    EnvelopePayload::SetSubscription(_) => break,
                    EnvelopePayload::Ping(p) => send_env(
                        &mut ws,
                        EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    ),
                    _ => {}
                }
            }
            for idx in 0..queued_payloads {
                send_env(&mut ws, single_line_batch(idx, &format!("live-{idx:02}")));
            }
            all_sent_tx.send(()).expect("signal all sent");
            loop {
                match recv_env(&mut ws) {
                    EnvelopePayload::ClientInput(inp) => {
                        assert_eq!(inp.payload, Some(ClientInputPayload::RawBytes(b"Z".to_vec())));
                        key_recv_tx.send(()).expect("signal key received");
                        break;
                    }
                    EnvelopePayload::Ping(p) => send_env(
                        &mut ws,
                        EnvelopePayload::Pong(Pong {
                            seq: p.seq,
                            sent_at_ms: p.sent_at_ms,
                            node_health: Vec::new(),
                        }),
                    ),
                    _ => {}
                }
            }
            let _ = stop_srv_rx.recv_timeout(Duration::from_secs(5));
        });
        (addr, all_sent_rx, key_recv_rx, stop_srv_tx, server)
    }

    #[test]
    fn queued_key_preempts_catchup_batch_on_live_subscriber_thread() {
        const QUEUED_PAYLOADS: u64 = 16;

        let dir = tempdir().expect("tempdir");
        let (addr, all_sent_rx, key_recv_rx, stop_srv_tx, server) = spawn_r4_mock_hub(QUEUED_PAYLOADS);

        let mut cfg = SyncSubscriberConfig::new(
            &format!("ws://{addr}/sync"),
            SyncSubscriberAuth::bearer("tok_0123456789abcdef0123456789abcdef"),
            dir.path().join("sub-live.sqlite"),
            "dev-away",
            "Away",
            DeviceRole::Full,
        );
        (cfg.poll_interval, cfg.reconnect_min, cfg.reconnect_max) = (
            Duration::from_millis(15),
            Duration::from_millis(40),
            Duration::from_millis(100),
        );
        let mut sub = SyncSubscriber::start(cfg).expect("start sub");

        let (mirror_term, mirror_handle) = Terminal::spawn_synced_mirror(6, 40, 200);
        let (frame1_tx, frame1_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let wake_sync = Arc::new(std::sync::Mutex::new(Some((frame1_tx, resume_rx))));
        let wake_cb: OutputWake = Arc::new(move |_| {
            if let Some((tx, rx)) = wake_sync.lock().expect("wake sync").take() {
                let _ = tx.send(());
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
        });
        mirror_term.attach_output_wake(&wake_cb);
        sub.attach_mirror("home-a", "p-1", &mirror_handle);
        sub.set_visible_panels(vec![PanelRef {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
        }]);

        all_sent_rx.recv_timeout(Duration::from_secs(5)).expect("all sent");
        frame1_rx.recv_timeout(Duration::from_secs(5)).expect("frame 1 wake");

        let (lock_held_tx, lock_held_rx) = mpsc::channel();
        let (release_lock_tx, release_lock_rx) = mpsc::channel();
        let term_thread = std::thread::spawn(move || {
            mirror_term.with_term_lock(|_| {
                mirror_term.write_input(b"Z");
                lock_held_tx.send(()).expect("lock held");
                let _ = release_lock_rx.recv_timeout(Duration::from_secs(5));
            });
            mirror_term
        });

        lock_held_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("term lock held");
        resume_tx.send(()).expect("resume frame 1");

        // Key must arrive on the server socket while the mirror lock still blocks frame 2 (K = 1).
        key_recv_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("queued key must preempt remaining catch-up frames");
        release_lock_tx.send(()).expect("release term lock");

        let mirror_term = term_thread.join().expect("term thread");
        let expected_len = usize::try_from(QUEUED_PAYLOADS).expect("usize");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && mirror_term.history_size() != expected_len {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(mirror_term.history_size(), expected_len);
        let expected: Vec<String> = (0..QUEUED_PAYLOADS).map(|i| format!("live-{i:02}")).collect();
        let actual: Vec<String> = sub
            .panel_mirror("home-a", "p-1")
            .expect("mirror state")
            .scrollback()
            .iter()
            .cloned()
            .collect();
        assert_eq!(actual, expected);

        let _ = stop_srv_tx.send(());
        assert!(sub.shutdown(Duration::from_secs(2)));
        server.join().expect("server join");
    }

    fn panel_batch(pid: &str, epoch: u64, base: u64, start: u64, lines: Vec<String>) -> EnvelopePayload {
        EnvelopePayload::LineLogBatch(LineLogBatch {
            node_id: "home-a".into(),
            panel_id: pid.into(),
            epoch,
            base_line_no: base,
            start_line_no: start,
            lines,
        })
    }

    fn panel_screen(
        pid: &str,
        epoch: u64,
        srev: u64,
        range: (u64, u64),
        dims: (u32, u32),
        line: &str,
    ) -> EnvelopePayload {
        EnvelopePayload::ScreenSnapshot(horizon_sync_protocol::ScreenSnapshot {
            node_id: "home-a".into(),
            panel_id: pid.into(),
            epoch,
            screen_rev: srev,
            base_line_no: range.0,
            tail_line_no: range.1,
            rows: dims.0,
            cols: dims.1,
            lines: vec![line.into()],
            ..Default::default()
        })
    }

    fn assert_disk_mirror_matches_mem(db_path: &std::path::Path, ret: RetentionPolicy, shared: &SharedSub, pid: &str) {
        let key: PanelKey = ("home-a".into(), pid.into());
        let mut reopened = SyncSubscriberCache::open(db_path, "dev-away", ret).expect("reopen cache");
        let (_, _, disk_mirrors, _) = reopened.load_snapshot().expect("load snapshot");
        let disk = disk_mirrors.get(&key).expect("disk mirror");
        let mem = shared.lock().mirrors.get(&key).cloned().expect("mem mirror");
        assert_eq!(disk.epoch(), mem.epoch());
        assert_eq!(disk.base_line_no(), mem.base_line_no());
        assert_eq!(disk.tail_line_no(), mem.tail_line_no());
        assert_eq!(disk.scrollback(), mem.scrollback());
        assert_eq!(disk.screen().map(|s| &s.lines), mem.screen().map(|s| &s.lines));
    }

    #[test]
    fn no_full_mirror_clones_on_normal_streaming_path() {
        use horizon_sync_protocol::ScrollbackPageResponse;

        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("sub-r2-normal.sqlite");
        let ret = RetentionPolicy::new(1_000, 8 * 1024 * 1024);
        let (mut client_ws, _server_ws) = loopback_ws_pair();
        let mut cache = SyncSubscriberCache::open(&db_path, "dev-away", ret).expect("open cache");
        let shared = Arc::new(SharedSub::new(
            ("dev-away".into(), DeviceRole::Full, ret),
            SubscriberMem::default(),
        ));
        let (term, handle) = Terminal::spawn_synced_mirror(6, 40, 1_000);
        shared
            .lock()
            .attached
            .entry(("home-a".into(), "p-1".into()))
            .or_default()
            .push(handle.downgrade());
        let mut ctx = (&mut client_ws, &mut cache, shared.as_ref(), Session::default());

        for chunk in 0..2u64 {
            let start = chunk * 500;
            let lines = (start..start + 500).map(|i| format!("seed-{i:05}")).collect();
            assert!(update_panel(&mut ctx, &panel_batch("p-1", 1, 0, start, lines)));
        }
        assert!(update_panel(
            &mut ctx,
            &panel_screen("p-1", 1, 1, (0, 1_000), (6, 40), "seed-ready")
        ));

        let clones_after_seed = shared.full_mirror_clones();
        let replayed_after_seed = handle.replayed_scrollback_lines();

        let (mut tail, mut srev) = (1_000u64, 1u64);
        for step in 0..100u64 {
            let lines = (0..4).map(|k| format!("live-{:05}", tail + k)).collect();
            let batch = panel_batch("p-1", 1, tail.saturating_sub(1_000), tail, lines);
            assert!(update_panel(&mut ctx, &batch));
            assert!(update_panel(&mut ctx, &batch));
            (tail, srev) = (tail + 4, srev + 1);
            let base = tail.saturating_sub(1_000);
            let scr = panel_screen("p-1", 1, srev, (base, tail), (6, 40), &format!("screen-{step:03}"));
            assert!(update_panel(&mut ctx, &scr));
        }

        assert_eq!(shared.full_mirror_clones(), clones_after_seed);
        assert_eq!(handle.replayed_scrollback_lines(), replayed_after_seed + 400);
        assert_eq!(term.viewport_text(), vec!["screen-099"]);
        assert_disk_mirror_matches_mem(&db_path, ret, &shared, "p-1");

        // Fallback transitions (resize, epoch reset, page prepend) fall back cleanly and resume 0-clone streaming.
        let base = tail.saturating_sub(1_000);
        assert!(update_panel(
            &mut ctx,
            &panel_screen("p-1", 1, srev + 1, (base, tail), (8, 50), "resized")
        ));
        assert_eq!(shared.full_mirror_clones(), clones_after_seed + 1);
        assert_eq!(term.mirror_dimensions(), Some((8, 50)));

        assert!(update_panel(
            &mut ctx,
            &panel_screen("p-1", 2, 1, (10, 10), (8, 50), "epoch-2")
        ));
        assert_eq!(shared.full_mirror_clones(), clones_after_seed + 2);
        assert_eq!(term.viewport_text(), vec!["epoch-2"]);

        assert!(update_panel(
            &mut ctx,
            &panel_batch("p-1", 2, 10, 10, vec!["ep2-10".into(), "ep2-11".into()])
        ));
        assert_eq!(shared.full_mirror_clones(), clones_after_seed + 2);

        let prepend = EnvelopePayload::ScrollbackPageResponse(ScrollbackPageResponse {
            node_id: "home-a".into(),
            panel_id: "p-1".into(),
            epoch: 2,
            base_line_no: 8,
            start_line_no: 8,
            lines: vec!["ep2-08".into(), "ep2-09".into()],
            has_more_older: false,
            request_id: 1,
        });
        assert!(update_panel(&mut ctx, &prepend));
        assert_eq!(shared.full_mirror_clones(), clones_after_seed + 3);
        assert_eq!(term.history_size(), 4);
    }

    #[test]
    fn unattached_panel_has_zero_clones_and_zero_mirror_work() {
        use horizon_sync_protocol::ScrollbackPageResponse;

        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("sub-r2-unattached.sqlite");
        let ret = RetentionPolicy::new(2_000, 16 * 1024 * 1024);
        let (mut client_ws, _server_ws) = loopback_ws_pair();
        let mut cache = SyncSubscriberCache::open(&db_path, "dev-away", ret).expect("open cache");
        let shared = Arc::new(SharedSub::new(
            ("dev-away".into(), DeviceRole::Full, ret),
            SubscriberMem::default(),
        ));
        let mut ctx = (&mut client_ws, &mut cache, shared.as_ref(), Session::default());

        for chunk in 0..4u64 {
            let start = chunk * 500;
            let lines = (start..start + 500).map(|i| format!("u-{i:05}")).collect();
            assert!(update_panel(&mut ctx, &panel_batch("unattached", 1, 0, start, lines)));
        }
        assert!(update_panel(
            &mut ctx,
            &panel_screen("unattached", 1, 1, (0, 2_000), (6, 40), "u-screen-1")
        ));

        // Verify MirrorUpdate skips cloning the screen snapshot on LineLogBatch when no handle is attached.
        let mut probe = shared
            .lock()
            .mirrors
            .get(&("home-a".into(), "unattached".into()))
            .cloned()
            .expect("mirror");
        let before = MirrorStateStamp::from_state(&probe);
        let _ = probe.apply_line_log_batch(&LineLogBatch {
            node_id: "home-a".into(),
            panel_id: "unattached".into(),
            epoch: 1,
            base_line_no: 0,
            start_line_no: 2_000,
            lines: vec!["u-check".into()],
        });
        let upd = MirrorUpdate::from_transition(before, MirrorStateStamp::from_state(&probe), &probe, false);
        assert!(upd.screen.is_none(), "unattached LineLogBatch must not clone screen");
        assert_eq!(upd.appended, vec!["u-check"]);

        let mut tail = 2_000u64;
        for step in 0..50u64 {
            let lines = vec![format!("u-{tail:05}"), format!("u-{:05}", tail + 1)];
            let b = panel_batch("unattached", 1, tail.saturating_sub(2_000), tail, lines);
            assert!(update_panel(&mut ctx, &b));
            assert!(update_panel(&mut ctx, &b));
            tail += 2;
            if step % 10 == 0 {
                let base = tail.saturating_sub(2_000);
                let scr = panel_screen(
                    "unattached",
                    1,
                    step + 2,
                    (base, tail),
                    (8, 60),
                    &format!("u-scr-{step}"),
                );
                assert!(update_panel(&mut ctx, &scr));
            }
        }
        assert!(update_panel(
            &mut ctx,
            &panel_screen("unattached", 1, 100, (1_000, tail), (10, 80), "u-jumped")
        ));
        assert!(update_panel(
            &mut ctx,
            &EnvelopePayload::ScrollbackPageResponse(ScrollbackPageResponse {
                node_id: "home-a".into(),
                panel_id: "unattached".into(),
                epoch: 1,
                base_line_no: 998,
                start_line_no: 998,
                lines: vec!["u-00998".into(), "u-00999".into()],
                has_more_older: true,
                request_id: 1,
            }),
        ));
        assert!(update_panel(
            &mut ctx,
            &panel_screen("unattached", 2, 1, (0, 0), (10, 80), "u-ep2")
        ));
        assert_eq!(shared.full_mirror_clones(), 0);
        assert_disk_mirror_matches_mem(&db_path, ret, &shared, "unattached");
    }

    fn spawn_ui_consistency_reader(
        term: Terminal,
        shared: Arc<SharedSub>,
        key: PanelKey,
        done: Arc<std::sync::atomic::AtomicBool>,
        observations: Arc<std::sync::atomic::AtomicU64>,
    ) -> std::thread::JoinHandle<Terminal> {
        std::thread::spawn(move || {
            let (mut prev_rev, mut prev_ep, mut prev_base) = (0u64, 0u64, 0u64);
            while !done.load(Ordering::Acquire) || observations.load(Ordering::Relaxed) < 10 {
                let vp = term.viewport_text();
                assert!(
                    vp.len() == 1 && vp[0].starts_with("step-"),
                    "UI reader must never observe a cleared or partial screen: {vp:?}"
                );
                let rev = term.mirror_revision();
                assert!(rev >= prev_rev, "mirror revision regressed: {rev} < {prev_rev}");
                prev_rev = rev;
                assert_eq!(term.mirror_dimensions(), Some((6, 40)));
                let (hist, lim) = term.history_meter_counts();
                assert!(hist <= lim, "history meter exceeded limit: {hist} > {lim}");
                if let Some((ep, base)) = shared.lock().mirrors.get(&key).map(|m| (m.epoch(), m.base_line_no())) {
                    assert!(
                        ep > prev_ep || (ep == prev_ep && base >= prev_base),
                        "floor regressed within epoch: ({ep}, {base}) after ({prev_ep}, {prev_base})"
                    );
                    (prev_ep, prev_base) = (ep, base);
                }
                observations.fetch_add(1, Ordering::Relaxed);
                std::thread::yield_now();
            }
            term
        })
    }

    #[test]
    fn ui_readers_observe_consistent_mirror_state_during_updates() {
        use std::sync::atomic::{AtomicBool, AtomicU64};

        let dir = tempdir().expect("tempdir");
        let ret = RetentionPolicy::new(64, 1024 * 1024);
        let (mut client_ws, _server_ws) = loopback_ws_pair();
        let mut cache =
            SyncSubscriberCache::open(&dir.path().join("sub-ui.sqlite"), "dev-away", ret).expect("open cache");
        let shared = Arc::new(SharedSub::new(
            ("dev-away".into(), DeviceRole::Full, ret),
            SubscriberMem::default(),
        ));
        let (term, handle) = Terminal::spawn_synced_mirror(6, 40, 64);
        let key: PanelKey = ("home-a".into(), "p-1".into());
        shared
            .lock()
            .attached
            .entry(key.clone())
            .or_default()
            .push(handle.downgrade());
        let mut ctx = (&mut client_ws, &mut cache, shared.as_ref(), Session::default());

        assert!(update_panel(
            &mut ctx,
            &panel_screen("p-1", 1, 1, (0, 0), (6, 40), "step-0000")
        ));

        let done = Arc::new(AtomicBool::new(false));
        let observations = Arc::new(AtomicU64::new(0));
        let ui_reader = spawn_ui_consistency_reader(
            term,
            Arc::clone(&shared),
            key,
            Arc::clone(&done),
            Arc::clone(&observations),
        );

        let (mut epoch, mut tail, mut srev) = (1u64, 0u64, 1u64);
        for step in 1..=200u64 {
            if step == 120 {
                (epoch, tail, srev) = (2, 0, 1);
                let reset = panel_screen("p-1", epoch, srev, (0, 0), (6, 40), &format!("step-{step:04}"));
                assert!(update_panel(&mut ctx, &reset));
                continue;
            }
            let lines = vec![format!("row-{step:04}-a"), format!("row-{step:04}-b")];
            let batch = panel_batch("p-1", epoch, tail.saturating_sub(64), tail, lines);
            assert!(update_panel(&mut ctx, &batch));
            (tail, srev) = (tail + 2, srev + 1);
            let base = tail.saturating_sub(64);
            let scr = panel_screen("p-1", epoch, srev, (base, tail), (6, 40), &format!("step-{step:04}"));
            assert!(update_panel(&mut ctx, &scr));
        }

        done.store(true, Ordering::Release);
        let term = ui_reader.join().expect("ui reader join");
        assert!(observations.load(Ordering::Relaxed) >= 10);
        assert_eq!(term.viewport_text(), vec!["step-0200"]);
    }
}
