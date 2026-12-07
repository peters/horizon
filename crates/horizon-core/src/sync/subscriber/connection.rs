use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, EnvelopePayload, InputStatus, LogApplyOutcome, MAX_PENDING_INPUTS_PER_DEVICE,
    PRUNED_INPUT_STATUS_DETAIL, PanelMirrorState, Ping, Pong, ScreenApplyOutcome, decode_and_sanitize_envelope,
};
use tungstenite::{Error as WsErr, Message};

use super::dead_link::{DeadLinkAction, DeadLinkProbe, DeadLinkReason, ack_probe_after};
use super::{
    PanelKey, SharedSub, SubRun, SyncConnectionFailure, SyncSubscriber, SyncSubscriberCache, SyncSubscriberConfig, Ws,
    apply_board_summary, apply_browser_frame, apply_device_frame, classify_protocol_error, flush_outbound, now_ms,
    panel_files, send_payload, sync_view, update_panel,
};
use crate::sync::latency::{InputLatencyTracker, is_tracked_browser_action, log_latency_snapshot};
use crate::sync::ws_poll::WsPoll;
use crate::sync::{HubLatencyHistory, InputLatencySnapshot};

const IDLE_POLL_CAP: Duration = Duration::from_secs(1);
const OUTBOX_SWEEP_INTERVAL: Duration = Duration::from_millis(80);
const FILE_TRANSFER_POLL_CAP: Duration = Duration::from_millis(100);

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
}

#[derive(Default)]
pub(super) struct Session {
    pub(super) catchup_lines: u32,
    pub(super) sent_inputs: HashSet<u64>,
    pub(super) catchup_requests: HashMap<PanelKey, (u64, u64)>,
    pub(super) dead_link: DeadLinkProbe,
    status_queries: HashSet<u64>,
}

pub(super) fn run(
    ws: &mut Ws,
    cache: &mut SyncSubscriberCache,
    shared: &SharedSub,
    cfg: &SyncSubscriberConfig,
    reconcile: bool,
) -> SessionEnd {
    let mut session = Session {
        catchup_lines: cfg.initial_catchup_lines,
        ..Default::default()
    };
    if reconcile {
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
    while !shared.2.load(Ordering::Acquire) && rx.elapsed() < cfg.silence_timeout {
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
        let (out_ok, sent_any) = flush_outbound(&mut ctx, &mut last_sweep);
        if !out_ok {
            break;
        }
        let (in_ok, hit_would_block) = read_inbound(&mut ctx, &mut rx);
        if !in_ok {
            break;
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
            let wait = next_sub_poll_timeout(shared, cfg, last_ping, rx, last_sweep, last_prune, &ctx.3.dead_link);
            if !wait.is_zero() {
                ws_poll.wait(Some(wait));
            }
        }
    }
    WsPoll::restore_blocking(ctx.0);
    end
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
    send_payload(ws, EnvelopePayload::Ping(Ping { seq: *seq, sent_at_ms })).ok()?;
    shared.lock().hub_pings.sent(*seq, sent_at_ms, sent);
    Some(sent)
}

fn step_dead_link(ctx: &mut SubRun<'_>, seq: &mut u64, last_ping: &mut Option<Instant>, rx: Instant) -> DeadLinkStep {
    let eval_now = Instant::now();
    let (rtt_p95, ping_in_flight) = {
        let m = ctx.2.lock();
        (m.hub_pings.rtt_p95(), m.hub_pings.in_flight_sent_at())
    };
    match ctx.3.dead_link.evaluate(eval_now, rtt_p95, ping_in_flight, rx) {
        DeadLinkAction::None => DeadLinkStep::Continue,
        DeadLinkAction::SendProbePing => {
            let Some(sent) = send_ping(ctx.0, ctx.2, seq) else {
                return DeadLinkStep::End(SessionEnd::Closed);
            };
            *last_ping = Some(sent);
            ctx.3.dead_link.record_probe_ping_sent(sent, ack_probe_after(rtt_p95));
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
    dead_link: &DeadLinkProbe,
) -> Duration {
    let (has_pending, has_unacked, has_file_transfer, rtt_p95, ping_in_flight) = {
        let m = shared.lock();
        let pending = m.dirty.0
            || m.dirty.1
            || m.dirty.2
            || (m.hub_device_frames && m.device_watches_dirty)
            || !m.outbox.1.is_empty()
            || !m.pages.1.is_empty()
            || !m.dismissed_ops.is_empty();
        let unacked = m.outbox.2.iter().any(|r| r.outcome.is_none() && !r.acked);
        let files = m.panel_files.has_active();
        (
            pending,
            unacked,
            files,
            m.hub_pings.rtt_p95(),
            m.hub_pings.in_flight_sent_at(),
        )
    };
    if has_pending {
        return Duration::ZERO;
    }
    let now = Instant::now();
    let mut wait = IDLE_POLL_CAP
        .min(cfg.silence_timeout.saturating_sub(rx.elapsed()))
        .min(Duration::from_secs(1).saturating_sub(last_prune.elapsed()));
    if let Some(sent) = last_ping {
        wait = wait.min(cfg.ping_interval.saturating_sub(sent.elapsed()));
    }
    if has_unacked {
        wait = wait.min(OUTBOX_SWEEP_INTERVAL.saturating_sub(last_sweep.elapsed()));
    }
    if let Some(dead_link_wait) = dead_link.next_deadline(now, rtt_p95, ping_in_flight) {
        wait = wait.min(dead_link_wait);
    }
    if has_file_transfer {
        wait = wait.min(FILE_TRANSFER_POLL_CAP);
    }
    wait
}

fn read_inbound(ctx: &mut SubRun<'_>, rx: &mut Instant) -> (bool, bool) {
    WsPoll::prepare_read(ctx.0);
    for _ in 0..16 {
        match ctx.0.read() {
            Ok(Message::Binary(bytes)) => {
                *rx = Instant::now();
                let Ok(env) = decode_and_sanitize_envelope(&bytes) else {
                    return (false, false);
                };
                ctx.3.dead_link.record_inbound_frame();
                let ok = match env.payload {
                    Some(EnvelopePayload::Ping(p)) => {
                        let (seq, sent_at_ms) = (p.seq, p.sent_at_ms);
                        send_payload(ctx.0, EnvelopePayload::Pong(Pong { seq, sent_at_ms })).is_ok()
                    }
                    Some(EnvelopePayload::Pong(p)) => {
                        ctx.2.lock().hub_pings.received(&p, *rx);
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
                    Some(EnvelopePayload::BrowserFrame(frame)) => apply_browser_frame(ctx, &frame),
                    Some(EnvelopePayload::DeviceFrame(frame)) => apply_device_frame(ctx, &frame),
                    Some(EnvelopePayload::PanelFileChunk(chunk)) => panel_files::apply_chunk(ctx, &chunk),
                    Some(EnvelopePayload::PanelFileUploadReply(r)) => panel_files::apply_upload_reply(ctx, &r),
                    Some(EnvelopePayload::Error(err)) => {
                        let mut m = ctx.2.lock();
                        m.last_failure = Some(classify_protocol_error(&err.code, &err.message));
                        m.last_error = Some(format!("{}: {}", err.code, err.message));
                        !err.fatal
                    }
                    Some(ref p) => update_panel(ctx, p),
                    None => true,
                };
                if !ok {
                    return (false, false);
                }
                WsPoll::prepare_read(ctx.0);
            }
            Ok(Message::Ping(_)) => {
                *rx = Instant::now();
                ctx.3.dead_link.record_inbound_frame();
                WsPoll::restore_blocking(ctx.0);
                let _ = ctx.0.flush();
                WsPoll::prepare_read(ctx.0);
            }
            Ok(Message::Pong(_)) => {
                *rx = Instant::now();
                ctx.3.dead_link.record_inbound_frame();
            }
            Ok(Message::Frame(_)) => {}
            Err(WsErr::Io(ref e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return (true, true);
            }
            Ok(Message::Close(_) | Message::Text(_)) | Err(_) => return (false, false),
        }
    }
    (true, false)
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
