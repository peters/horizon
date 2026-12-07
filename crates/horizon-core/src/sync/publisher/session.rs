use std::time::{Duration, Instant};

use horizon_sync_protocol::{EnvelopePayload, LineLogBatch, Ping, ScreenSnapshot};

use super::super::frame_pacing::{MIN_READ_WAIT, publisher_read_poll};
use super::super::output_coalesce::CoalesceDecision;
use super::super::ws_poll::WsPoll;
use super::{PublisherRuntime, SessionCtx, Ws, now_ms, send_payload};
use crate::sync::{PublisherSlot, SyncPanelRegistration, SyncPublisherConfig};
use crate::terminal::SyncWakeFn;

pub(super) type TerminalExport = (String, (Vec<LineLogBatch>, u64, Option<ScreenSnapshot>));

const IDLE_POLL_CAP: Duration = Duration::from_secs(1);

pub(super) fn run_session(
    ws: &mut Ws,
    cfg: &SyncPublisherConfig,
    slot: &PublisherSlot,
    rt: &mut PublisherRuntime,
    sync_wake: &SyncWakeFn,
) {
    let Ok(mut ws_poll) = WsPoll::new(ws) else { return };
    let _wake_guard = slot.io_wake.attach(ws_poll.waker());
    let mut ctx = SessionCtx {
        ws,
        cfg,
        slot,
        rt,
        sync_wake,
    };
    let (mut last_rx, mut last_ping, mut seq) = (Instant::now(), Instant::now(), 0u64);
    let grace = Instant::now() + cfg.hello_timeout.min(Duration::from_millis(250));
    while !slot.is_stopped() && last_rx.elapsed() < cfg.silence_timeout {
        if last_ping.elapsed() >= cfg.ping_interval {
            (seq, last_ping) = (seq.saturating_add(1), Instant::now());
            let mut ping = Ping::default();
            (ping.seq, ping.sent_at_ms) = (seq, now_ms());
            if send_payload(ctx.ws, EnvelopePayload::Ping(ping)).is_err() {
                break;
            }
        }
        let (alive, hit_would_block) = ctx.read_inbound_step(&mut last_rx);
        if !alive {
            break;
        }
        let now = Instant::now();
        if !ctx.rt.pending_prompt_submits.is_empty() {
            let cat = ctx.slot.catalog_lock().clone();
            ctx.rt.flush_pending_prompt_submits(now, cat.as_ref());
        }
        ctx.rt.panel_files.sweep_expired(now);
        if !ctx.flush_folder_list_replies() || !ctx.flush_board_action_results() {
            break;
        }
        let next_wake = if ctx.rt.initial_synced || now >= grace {
            let (alive, wake) = ctx.publish_step();
            if !alive {
                break;
            }
            wake
        } else {
            Some(grace)
        };
        if hit_would_block && !slot.is_stopped() {
            let wait = next_poll_timeout(&ctx, last_ping, last_rx, next_wake);
            if !wait.is_zero() {
                ws_poll.wait(Some(wait));
            }
        }
    }
    WsPoll::restore_blocking(ctx.ws);
}

fn next_poll_timeout(
    ctx: &SessionCtx<'_>,
    last_ping: Instant,
    last_rx: Instant,
    next_wake: Option<Instant>,
) -> Duration {
    let now = Instant::now();
    let mut wait = IDLE_POLL_CAP
        .min(ctx.cfg.ping_interval.saturating_sub(last_ping.elapsed()))
        .min(ctx.cfg.silence_timeout.saturating_sub(last_rx.elapsed()));
    if let Some(due) = next_wake {
        wait = wait.min(due.saturating_duration_since(now));
    }
    for entry in &ctx.rt.pending_prompt_submits {
        wait = wait.min(entry.due_at.saturating_duration_since(now));
    }
    if ctx.rt.browser_exporter.has_active_watchers()
        || ctx.rt.device_exporter.has_active_watchers()
        || ctx.rt.folder_lists.has_in_flight()
    {
        wait = wait.min(publisher_read_poll(ctx.cfg.poll_interval));
    }
    // A watched browser panel paces its frames on its own schedule (`frame_pacing`):
    // wait no longer than the time to its next due frame.
    if let Some(frame_wait) = ctx.rt.browser_exporter.next_frame_wait(now) {
        wait = wait.min(frame_wait.max(MIN_READ_WAIT));
    }
    if !ctx.slot.board_action_results_lock().is_empty() {
        return Duration::ZERO;
    }
    wait
}

pub(super) fn collect_terminal_exports(
    ctx: &mut SessionCtx<'_>,
    panels: &[&SyncPanelRegistration],
    now: Instant,
) -> (Vec<TerminalExport>, Option<Instant>) {
    let mut exports = Vec::new();
    let mut next_wake: Option<Instant> = None;
    for p in panels {
        let Some(term) = &p.terminal else { continue };
        let (pid, term_id, cur_gen) = (
            &p.summary.panel_id,
            term.output_wake.instance_id(),
            term.output_wake.generation(),
        );
        let is_new = ctx.rt.panels.get(pid).is_none_or(|t| t.term_id != term_id);
        let t = ctx.rt.ensure_track(pid, term_id);
        if is_new {
            term.output_wake.attach_sync_wake(ctx.sync_wake);
        }
        let pend_hist = !t.grid.alt_screen && t.sent.1 < t.grid.tail_line_no;
        let initial_or_epoch = !t.has_published || t.grid.epoch == 0 || t.sent.0 != t.grid.epoch;
        let has_change = t.last_gen != Some(cur_gen) || pend_hist || t.sent.2 < t.grid.screen_rev;
        let should_export = if initial_or_epoch {
            t.coalescer.mark_exported(now);
            true
        } else {
            match t.coalescer.check(has_change, now, ctx.cfg.poll_interval) {
                CoalesceDecision::Idle => {
                    term.output_wake.clear_sync_dirty();
                    if term.output_wake.generation() != cur_gen {
                        next_wake = Some(now);
                    }
                    false
                }
                CoalesceDecision::ExportNow => true,
                CoalesceDecision::WaitUntil(due) => {
                    next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
                    false
                }
            }
        };
        if should_export {
            term.output_wake.clear_sync_dirty();
            let step = term.export_step(&ctx.cfg.node_id, pid, &mut t.grid, t.sent);
            exports.push((pid.clone(), step));
            t.last_gen = Some(cur_gen);
            if term.output_wake.generation() != cur_gen {
                let due = now + ctx.cfg.poll_interval;
                next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
            }
        }
    }
    (exports, next_wake)
}
