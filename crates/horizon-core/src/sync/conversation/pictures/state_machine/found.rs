//! `PictureState::Found` transition helpers for [`super::transition`].

use std::time::{Duration, Instant};

use super::{
    DIMENSION_PROBE_RETRY_BASE_INTERVAL, PICTURE_WRITE_SETTLE_WINDOW, PermanentProbeFailure, PictureEvent,
    PictureIdentity, PictureState, ProbeAction, RevalidationToken, TemporaryProbeFailure, TransitionEffects,
    make_found, make_permanent_or_unsettled, make_temporary, reprobe_changed_for,
};

pub(super) struct FoundCtx {
    pub(super) seq: u64,
    pub(super) identity: PictureIdentity,
    pub(super) dims: [u32; 2],
    pub(super) roots_fp: u64,
    pub(super) stream_epoch: u64,
    pub(super) recheck_after: Option<Instant>,
    pub(super) revalidating: Option<RevalidationToken>,
}

#[allow(clippy::too_many_arguments)]
fn keep_found_with_recheck(
    seq: u64,
    identity: PictureIdentity,
    dims: [u32; 2],
    roots_fp: u64,
    stream_epoch: u64,
    revalidating: Option<RevalidationToken>,
    delay: Duration,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    let due = now + delay;
    make_found(
        seq,
        identity,
        dims,
        roots_fp,
        stream_epoch,
        Some(due),
        revalidating,
        false,
        ProbeAction::ScheduleRetryAt(due),
        false,
    )
}

impl FoundCtx {
    fn keep_recheck(
        self,
        next_seq: u64,
        delay: Duration,
        revalidating: Option<RevalidationToken>,
        now: Instant,
    ) -> (PictureState, TransitionEffects) {
        keep_found_with_recheck(
            next_seq,
            self.identity,
            self.dims,
            self.roots_fp,
            self.stream_epoch,
            revalidating,
            delay,
            now,
        )
    }

    fn keep_same(self, touch_lru: bool) -> (PictureState, TransitionEffects) {
        make_found(
            self.seq,
            self.identity,
            self.dims,
            self.roots_fp,
            self.stream_epoch,
            self.recheck_after,
            self.revalidating,
            false,
            ProbeAction::None,
            touch_lru,
        )
    }

    fn reprobe(self, cur_fp: u64) -> (PictureState, TransitionEffects) {
        let next_seq = self.seq.saturating_add(1);
        let tok_id = Some(self.identity.clone());
        let epoch = self.stream_epoch;
        make_found(
            next_seq,
            self.identity,
            self.dims,
            cur_fp,
            epoch,
            None,
            Some(RevalidationToken::new(next_seq)),
            false,
            reprobe_changed_for(next_seq, tok_id, cur_fp, epoch),
            false,
        )
    }
}

fn transition_found_doc(ctx: FoundCtx, cur_fp: u64, now: Instant) -> (PictureState, TransitionEffects) {
    if cur_fp != ctx.roots_fp {
        return ctx.reprobe(cur_fp);
    }
    if ctx.revalidating.is_some() {
        return ctx.keep_same(true);
    }
    if let Some(due) = ctx.recheck_after {
        return if now >= due {
            let next_seq = ctx.seq.saturating_add(1);
            let tok_id = Some(ctx.identity.clone());
            let fp = ctx.roots_fp;
            let epoch = ctx.stream_epoch;
            make_found(
                next_seq,
                ctx.identity,
                ctx.dims,
                fp,
                epoch,
                None,
                Some(RevalidationToken::new(next_seq)),
                false,
                reprobe_changed_for(next_seq, tok_id, fp, epoch),
                true,
            )
        } else {
            make_found(
                ctx.seq,
                ctx.identity,
                ctx.dims,
                ctx.roots_fp,
                ctx.stream_epoch,
                Some(due),
                None,
                false,
                ProbeAction::ScheduleRetryAt(due),
                true,
            )
        };
    }
    ctx.keep_same(true)
}

fn found_settled_or_recheck(
    ctx: FoundCtx,
    perm_kind: PermanentProbeFailure,
    perm_id: Option<PictureIdentity>,
    cur_fp: u64,
    settled: bool,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    let next_seq = ctx.seq.saturating_add(1);
    if settled {
        make_permanent_or_unsettled(
            next_seq,
            perm_kind,
            perm_id,
            cur_fp,
            ctx.stream_epoch,
            true,
            1,
            now,
            true,
        )
    } else {
        keep_found_with_recheck(
            next_seq,
            ctx.identity,
            ctx.dims,
            ctx.roots_fp,
            ctx.stream_epoch,
            None,
            PICTURE_WRITE_SETTLE_WINDOW,
            now,
        )
    }
}

fn found_probe_ok(
    ctx: &FoundCtx,
    new_dims: [u32; 2],
    new_id: PictureIdentity,
    cur_fp: u64,
) -> (PictureState, TransitionEffects) {
    let out_seq = if new_id == ctx.identity {
        ctx.seq
    } else {
        ctx.seq.saturating_add(1)
    };
    let changed = new_dims != ctx.dims;
    make_found(
        out_seq,
        new_id,
        new_dims,
        cur_fp,
        ctx.stream_epoch,
        None,
        None,
        changed,
        ProbeAction::None,
        !changed,
    )
}

fn found_bytes_ok(ctx: FoundCtx, served_id: &PictureIdentity, cur_fp: u64) -> (PictureState, TransitionEffects) {
    if served_id == &ctx.identity {
        // Single writer of dimensions: confirm current identity without changing dims.
        make_found(
            ctx.seq,
            ctx.identity,
            ctx.dims,
            ctx.roots_fp,
            ctx.stream_epoch,
            ctx.recheck_after,
            ctx.revalidating,
            false,
            ProbeAction::None,
            true,
        )
    } else {
        // Different identity observed on disk: bump seq and trigger a probe re-check.
        ctx.reprobe(cur_fp)
    }
}

fn found_bytes_decode_failure(
    ctx: FoundCtx,
    kind: PermanentProbeFailure,
    req_id: PictureIdentity,
    cur_fp: u64,
    settled: bool,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    let next_seq = ctx.seq.saturating_add(1);
    if req_id == ctx.identity && settled {
        make_permanent_or_unsettled(
            next_seq,
            kind,
            Some(req_id),
            cur_fp,
            ctx.stream_epoch,
            true,
            1,
            now,
            true,
        )
    } else {
        let (out_seq, out_reval) = if req_id == ctx.identity {
            (ctx.seq, ctx.revalidating)
        } else {
            (next_seq, None)
        };
        ctx.keep_recheck(out_seq, PICTURE_WRITE_SETTLE_WINDOW, out_reval, now)
    }
}

fn found_bytes_not_allowed(ctx: FoundCtx, now: Instant) -> (PictureState, TransitionEffects) {
    // `is_token_current` already verified `token.roots_fp() == ctx.roots_fp` and
    // `token.stream_epoch() == ctx.stream_epoch`. Keep the stamp and schedule a
    // single-writer probe re-check under the current roots instead of clearing directly.
    let seq = ctx.seq;
    let reval = ctx.revalidating;
    ctx.keep_recheck(seq, PICTURE_WRITE_SETTLE_WINDOW, reval, now)
}

fn found_probe_io_error(
    ctx: FoundCtx,
    kind: TemporaryProbeFailure,
    roots_fp: u64,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    let next_seq = ctx.seq.saturating_add(1);
    match kind {
        TemporaryProbeFailure::NotFound | TemporaryProbeFailure::NotAllowedYet => {
            make_temporary(next_seq, kind, None, roots_fp, ctx.stream_epoch, 1, now, true)
        }
        TemporaryProbeFailure::Unsettled => ctx.keep_recheck(next_seq, PICTURE_WRITE_SETTLE_WINDOW, None, now),
        TemporaryProbeFailure::PartialOrUnreadable => {
            ctx.keep_recheck(next_seq, DIMENSION_PROBE_RETRY_BASE_INTERVAL, None, now)
        }
    }
}

fn found_bytes_io_error(
    ctx: FoundCtx,
    req_id: Option<&PictureIdentity>,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    let (out_seq, out_reval) = if req_id.is_some_and(|id| id != &ctx.identity) {
        (ctx.seq.saturating_add(1), None)
    } else {
        (ctx.seq, ctx.revalidating)
    };
    ctx.keep_recheck(out_seq, PICTURE_WRITE_SETTLE_WINDOW, out_reval, now)
}

fn found_recheck_same(ctx: FoundCtx) -> (PictureState, TransitionEffects) {
    let action = ctx
        .recheck_after
        .map_or(ProbeAction::None, ProbeAction::ScheduleRetryAt);
    make_found(
        ctx.seq,
        ctx.identity,
        ctx.dims,
        ctx.roots_fp,
        ctx.stream_epoch,
        ctx.recheck_after,
        ctx.revalidating,
        false,
        action,
        true,
    )
}

pub(super) fn transition_found(ctx: FoundCtx, event: PictureEvent) -> (PictureState, TransitionEffects) {
    let next_seq = ctx.seq.saturating_add(1);
    let epoch = ctx.stream_epoch;
    match event {
        PictureEvent::DocumentContainsPicture {
            roots_fp: cur_fp, now, ..
        } => transition_found_doc(ctx, cur_fp, now),
        PictureEvent::IdentityRecheckSame { .. } => found_recheck_same(ctx),
        PictureEvent::IdentityRecheckChanged {
            roots_fp: cur_fp,
            now,
            settled,
        } => {
            if settled {
                ctx.reprobe(cur_fp)
            } else {
                ctx.keep_recheck(next_seq, PICTURE_WRITE_SETTLE_WINDOW, None, now)
            }
        }
        PictureEvent::IdentityRecheckMissing { roots_fp: cur_fp, now } => make_temporary(
            next_seq,
            TemporaryProbeFailure::NotFound,
            None,
            cur_fp,
            epoch,
            1,
            now,
            true,
        ),
        PictureEvent::ProbeResultOk {
            token, dims, identity, ..
        } => found_probe_ok(&ctx, dims, identity, token.roots_fp()),
        PictureEvent::BytesRequestOk { token, identity, .. } => found_bytes_ok(ctx, &identity, token.roots_fp()),
        PictureEvent::ProbeResultNotAPicture {
            token,
            kind,
            identity,
            settled,
            now,
        } => found_settled_or_recheck(ctx, kind, identity, token.roots_fp(), settled, now),
        PictureEvent::ProbeResultTooLarge {
            token,
            identity,
            settled,
            now,
        } => found_settled_or_recheck(
            ctx,
            PermanentProbeFailure::TooLarge,
            identity,
            token.roots_fp(),
            settled,
            now,
        ),
        PictureEvent::ProbeResultIoError { token, kind, now, .. } => {
            found_probe_io_error(ctx, kind, token.roots_fp(), now)
        }
        PictureEvent::ProbeResultNotAllowed { token, now } => make_temporary(
            next_seq,
            TemporaryProbeFailure::NotAllowedYet,
            None,
            token.roots_fp(),
            epoch,
            1,
            now,
            true,
        ),
        PictureEvent::BytesRequestDecodeFailure {
            token,
            kind,
            identity,
            settled,
            now,
        } => found_bytes_decode_failure(ctx, kind, identity, token.roots_fp(), settled, now),
        PictureEvent::BytesRequestIoError { identity, now, .. } => found_bytes_io_error(ctx, identity.as_ref(), now),
        PictureEvent::BytesRequestNotAllowed { now, .. } => found_bytes_not_allowed(ctx, now),
        PictureEvent::RootsChange { roots_fp: cur_fp, .. } => {
            if cur_fp == ctx.roots_fp {
                ctx.keep_same(false)
            } else {
                ctx.reprobe(cur_fp)
            }
        }
        PictureEvent::Eviction => (
            PictureState::Absent {
                seq: next_seq,
                roots_fp: Some(ctx.roots_fp),
                stream_epoch: epoch,
            },
            TransitionEffects::default(),
        ),
        PictureEvent::PanelClose => (
            PictureState::Absent {
                seq: next_seq,
                roots_fp: None,
                stream_epoch: 0,
            },
            TransitionEffects::default(),
        ),
    }
}
