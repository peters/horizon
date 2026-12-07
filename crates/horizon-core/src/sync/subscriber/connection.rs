use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, EnvelopePayload, InputStatus, LogApplyOutcome, MAX_PENDING_INPUTS_PER_DEVICE,
    PRUNED_INPUT_STATUS_DETAIL, PanelMirrorState, Ping, ScreenApplyOutcome,
};

use super::{
    PanelKey, SharedSub, SubRun, SyncSubscriber, SyncSubscriberCache, SyncSubscriberConfig, Ws, flush_outbound, now_ms,
    read_inbound, send_payload, sync_view,
};
use crate::sync::latency::{InputLatencyTracker, is_tracked_browser_action, log_latency_snapshot};
use crate::sync::{HubLatencyHistory, InputLatencySnapshot};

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

#[derive(Default)]
pub(super) struct Session {
    pub(super) catchup_lines: u32,
    pub(super) sent_inputs: HashSet<u64>,
    pub(super) catchup_requests: HashMap<PanelKey, (u64, u64)>,
    status_queries: HashSet<u64>,
}

pub(super) fn run(
    ws: &mut Ws,
    cache: &mut SyncSubscriberCache,
    shared: &SharedSub,
    cfg: &SyncSubscriberConfig,
    reconcile: bool,
) {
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
                return;
            }
        }
    }
    let now = Instant::now();
    let (mut rx, mut last_sweep, mut last_prune, mut seq) = (now, now, now, 0u64);
    let mut last_ping: Option<Instant> = None;
    let mut ctx = (ws, cache, shared, session);
    while !shared.2.load(Ordering::Acquire) && rx.elapsed() < cfg.silence_timeout {
        if last_ping.is_none_or(|sent| sent.elapsed() >= cfg.ping_interval) {
            seq = seq.saturating_add(1);
            let sent = Instant::now();
            let sent_at_ms = now_ms();
            if send_payload(ctx.0, EnvelopePayload::Ping(Ping { seq, sent_at_ms })).is_err() {
                break;
            }
            shared.lock().hub_pings.sent(seq, sent_at_ms, sent);
            last_ping = Some(sent);
        }
        if last_prune.elapsed() >= Duration::from_secs(1) {
            let now = Instant::now();
            last_prune = now;
            let log_snap = shared.lock().input_latency.prune(now);
            if let Some(snap) = log_snap {
                log_latency_snapshot(&snap);
            }
        }
        if !flush_outbound(&mut ctx, &mut last_sweep) || !read_inbound(&mut ctx, &mut rx) {
            break;
        }
    }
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
