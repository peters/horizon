//! Non-`Found` state transition helpers for [`super::transition`].

use std::time::Instant;

use super::{
    MAX_DIMENSION_PROBE_ATTEMPTS, PermanentProbeFailure, PictureEvent, PictureIdentity, PictureState, ProbeAction,
    TemporaryProbeFailure, TransitionEffects, make_found, make_permanent_or_unsettled, make_probing, make_temporary,
    queue_probe_for, reprobe_changed_for,
};

pub(super) enum NonFoundState {
    Absent {
        seq: u64,
        roots_fp: Option<u64>,
        stream_epoch: u64,
    },
    Probing {
        seq: u64,
        attempts: u8,
        previous_identity: Option<PictureIdentity>,
        roots_fp: u64,
        stream_epoch: u64,
    },
    Permanent {
        seq: u64,
        kind: PermanentProbeFailure,
        identity: Option<PictureIdentity>,
        roots_fp: u64,
        stream_epoch: u64,
    },
    Temporary(TempCtx),
}

pub(super) struct TempCtx {
    pub(super) seq: u64,
    pub(super) kind: TemporaryProbeFailure,
    pub(super) identity: Option<PictureIdentity>,
    pub(super) roots_fp: u64,
    pub(super) stream_epoch: u64,
    pub(super) attempts: u8,
    pub(super) retry_after: Option<Instant>,
}

impl NonFoundState {
    const fn seq(&self) -> u64 {
        match self {
            Self::Absent { seq, .. } | Self::Probing { seq, .. } | Self::Permanent { seq, .. } => *seq,
            Self::Temporary(ctx) => ctx.seq,
        }
    }

    const fn attempts(&self) -> u8 {
        match self {
            Self::Absent { .. } | Self::Permanent { .. } => 0,
            Self::Probing { attempts, .. } => *attempts,
            Self::Temporary(ctx) => ctx.attempts,
        }
    }

    const fn previous_identity(&self) -> Option<&PictureIdentity> {
        match self {
            Self::Absent { .. } | Self::Permanent { .. } => None,
            Self::Probing { previous_identity, .. } => previous_identity.as_ref(),
            Self::Temporary(ctx) => ctx.identity.as_ref(),
        }
    }

    const fn current_roots_fp(&self) -> Option<u64> {
        match self {
            Self::Absent { roots_fp, .. } => *roots_fp,
            Self::Probing { roots_fp, .. } | Self::Permanent { roots_fp, .. } => Some(*roots_fp),
            Self::Temporary(ctx) => Some(ctx.roots_fp),
        }
    }

    const fn stream_epoch(&self) -> u64 {
        match self {
            Self::Absent { stream_epoch, .. }
            | Self::Probing { stream_epoch, .. }
            | Self::Permanent { stream_epoch, .. } => *stream_epoch,
            Self::Temporary(ctx) => ctx.stream_epoch,
        }
    }
}

fn next_io_attempts(attempts: u8, prev: Option<&PictureIdentity>, cur: Option<&PictureIdentity>) -> u8 {
    if cur.is_some() && cur != prev {
        1
    } else {
        attempts.saturating_add(1)
    }
}

fn keep_permanent(
    seq: u64,
    kind: PermanentProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    stream_epoch: u64,
    action: ProbeAction,
) -> (PictureState, TransitionEffects) {
    (
        PictureState::PermanentFailure {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
        },
        TransitionEffects {
            publish_revision: false,
            action,
            touch_lru: false,
            stale: false,
        },
    )
}

fn keep_temporary(ctx: TempCtx, action: ProbeAction) -> (PictureState, TransitionEffects) {
    (
        PictureState::TemporaryFailure {
            seq: ctx.seq,
            kind: ctx.kind,
            identity: ctx.identity,
            roots_fp: ctx.roots_fp,
            stream_epoch: ctx.stream_epoch,
            attempts: ctx.attempts,
            retry_after: ctx.retry_after,
        },
        TransitionEffects {
            publish_revision: false,
            action,
            touch_lru: false,
            stale: false,
        },
    )
}

fn non_found_doc(
    state: NonFoundState,
    next_seq: u64,
    cur_fp: u64,
    now: Instant,
    in_recheck_window: bool,
) -> (PictureState, TransitionEffects) {
    match state {
        NonFoundState::Absent { stream_epoch, .. } => make_probing(
            next_seq,
            0,
            None,
            cur_fp,
            stream_epoch,
            queue_probe_for(next_seq, None, cur_fp, stream_epoch),
        ),
        NonFoundState::Probing {
            seq,
            attempts,
            previous_identity,
            roots_fp,
            stream_epoch,
        } => {
            if cur_fp == roots_fp {
                make_probing(
                    seq,
                    attempts,
                    previous_identity,
                    roots_fp,
                    stream_epoch,
                    ProbeAction::None,
                )
            } else {
                make_probing(
                    next_seq,
                    0,
                    None,
                    cur_fp,
                    stream_epoch,
                    queue_probe_for(next_seq, None, cur_fp, stream_epoch),
                )
            }
        }
        NonFoundState::Permanent {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
        } => {
            if identity.is_some() && cur_fp != roots_fp {
                let tok_id = identity.clone();
                keep_permanent(
                    next_seq,
                    kind,
                    identity,
                    cur_fp,
                    stream_epoch,
                    reprobe_changed_for(next_seq, tok_id, cur_fp, stream_epoch),
                )
            } else {
                keep_permanent(seq, kind, identity, roots_fp, stream_epoch, ProbeAction::None)
            }
        }
        NonFoundState::Temporary(ctx) => transition_temporary_doc(ctx, cur_fp, now, in_recheck_window),
    }
}

fn non_found_recheck_same(state: NonFoundState) -> (PictureState, TransitionEffects) {
    match state {
        NonFoundState::Absent {
            seq,
            roots_fp,
            stream_epoch,
        } => (
            PictureState::Absent {
                seq,
                roots_fp,
                stream_epoch,
            },
            TransitionEffects::default(),
        ),
        NonFoundState::Probing {
            seq,
            attempts,
            previous_identity,
            roots_fp,
            stream_epoch,
        } => make_probing(
            seq,
            attempts,
            previous_identity,
            roots_fp,
            stream_epoch,
            ProbeAction::None,
        ),
        NonFoundState::Permanent {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
        } => keep_permanent(seq, kind, identity, roots_fp, stream_epoch, ProbeAction::None),
        NonFoundState::Temporary(ctx) => {
            let action = ctx.retry_after.map_or(ProbeAction::None, ProbeAction::ScheduleRetryAt);
            keep_temporary(ctx, action)
        }
    }
}

fn non_found_recheck_changed(
    state: NonFoundState,
    next_seq: u64,
    cur_fp: u64,
    now: Instant,
    settled: bool,
) -> (PictureState, TransitionEffects) {
    match state {
        NonFoundState::Absent { stream_epoch, .. } | NonFoundState::Probing { stream_epoch, .. } => make_probing(
            next_seq,
            0,
            None,
            cur_fp,
            stream_epoch,
            reprobe_changed_for(next_seq, None, cur_fp, stream_epoch),
        ),
        NonFoundState::Permanent {
            kind,
            identity,
            stream_epoch,
            ..
        } => {
            if settled {
                let tok_id = identity.clone();
                keep_permanent(
                    next_seq,
                    kind,
                    identity,
                    cur_fp,
                    stream_epoch,
                    reprobe_changed_for(next_seq, tok_id, cur_fp, stream_epoch),
                )
            } else {
                make_temporary(
                    next_seq,
                    TemporaryProbeFailure::Unsettled,
                    None,
                    cur_fp,
                    stream_epoch,
                    1,
                    now,
                    false,
                )
            }
        }
        NonFoundState::Temporary(ctx) => {
            if settled {
                make_probing(
                    next_seq,
                    0,
                    None,
                    cur_fp,
                    ctx.stream_epoch,
                    reprobe_changed_for(next_seq, None, cur_fp, ctx.stream_epoch),
                )
            } else {
                make_temporary(
                    next_seq,
                    TemporaryProbeFailure::Unsettled,
                    None,
                    cur_fp,
                    ctx.stream_epoch,
                    1,
                    now,
                    false,
                )
            }
        }
    }
}

fn non_found_roots_change(state: NonFoundState, next_seq: u64, cur_fp: u64) -> (PictureState, TransitionEffects) {
    match state {
        NonFoundState::Absent {
            seq,
            roots_fp,
            stream_epoch,
        } => (
            PictureState::Absent {
                seq,
                roots_fp: roots_fp.map(|_| cur_fp),
                stream_epoch,
            },
            TransitionEffects::default(),
        ),
        NonFoundState::Probing { stream_epoch, .. } => make_probing(
            next_seq,
            0,
            None,
            cur_fp,
            stream_epoch,
            queue_probe_for(next_seq, None, cur_fp, stream_epoch),
        ),
        NonFoundState::Permanent {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
        } => {
            if identity.is_some() && cur_fp != roots_fp {
                let tok_id = identity.clone();
                keep_permanent(
                    next_seq,
                    kind,
                    identity,
                    cur_fp,
                    stream_epoch,
                    reprobe_changed_for(next_seq, tok_id, cur_fp, stream_epoch),
                )
            } else {
                keep_permanent(seq, kind, identity, roots_fp, stream_epoch, ProbeAction::None)
            }
        }
        NonFoundState::Temporary(ctx) => {
            if cur_fp == ctx.roots_fp {
                let action = ctx.retry_after.map_or(ProbeAction::None, ProbeAction::ScheduleRetryAt);
                keep_temporary(ctx, action)
            } else {
                let prev = ctx.identity.clone();
                let epoch = ctx.stream_epoch;
                make_probing(
                    next_seq,
                    0,
                    ctx.identity,
                    cur_fp,
                    epoch,
                    queue_probe_for(next_seq, prev, cur_fp, epoch),
                )
            }
        }
    }
}

fn non_found_bytes_ok(state: NonFoundState, next_seq: u64, cur_fp: u64) -> (PictureState, TransitionEffects) {
    match state {
        NonFoundState::Absent { stream_epoch, .. } | NonFoundState::Probing { stream_epoch, .. } => make_probing(
            next_seq,
            0,
            None,
            cur_fp,
            stream_epoch,
            reprobe_changed_for(next_seq, None, cur_fp, stream_epoch),
        ),
        NonFoundState::Temporary(ctx) => make_probing(
            next_seq,
            0,
            None,
            cur_fp,
            ctx.stream_epoch,
            reprobe_changed_for(next_seq, None, cur_fp, ctx.stream_epoch),
        ),
        NonFoundState::Permanent {
            kind,
            identity,
            stream_epoch,
            ..
        } => {
            let tok_id = identity.clone();
            keep_permanent(
                next_seq,
                kind,
                identity,
                cur_fp,
                stream_epoch,
                reprobe_changed_for(next_seq, tok_id, cur_fp, stream_epoch),
            )
        }
    }
}

fn non_found_io_error(
    state: &NonFoundState,
    next_seq: u64,
    kind: TemporaryProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    let a = next_io_attempts(state.attempts(), state.previous_identity(), identity.as_ref());
    make_temporary(next_seq, kind, identity, roots_fp, state.stream_epoch(), a, now, false)
}

fn non_found_not_allowed(
    next_seq: u64,
    roots_fp: u64,
    epoch: u64,
    next_a: u8,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    make_temporary(
        next_seq,
        TemporaryProbeFailure::NotAllowedYet,
        None,
        roots_fp,
        epoch,
        next_a,
        now,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn non_found_permanent_result(
    next_seq: u64,
    kind: PermanentProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    epoch: u64,
    settled: bool,
    next_a: u8,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    make_permanent_or_unsettled(next_seq, kind, identity, roots_fp, epoch, settled, next_a, now, false)
}

fn non_found_probe_ok(
    next_seq: u64,
    identity: PictureIdentity,
    dims: [u32; 2],
    roots_fp: u64,
    epoch: u64,
) -> (PictureState, TransitionEffects) {
    make_found(
        next_seq,
        identity,
        dims,
        roots_fp,
        epoch,
        None,
        None,
        true,
        ProbeAction::None,
        false,
    )
}

fn non_found_absent(seq: u64, roots_fp: Option<u64>, stream_epoch: u64) -> (PictureState, TransitionEffects) {
    (
        PictureState::Absent {
            seq,
            roots_fp,
            stream_epoch,
        },
        TransitionEffects::default(),
    )
}

pub(super) fn transition_non_found(state: NonFoundState, event: PictureEvent) -> (PictureState, TransitionEffects) {
    let next_seq = state.seq().saturating_add(1);
    let next_a = state.attempts().saturating_add(1);
    let epoch = state.stream_epoch();
    match event {
        PictureEvent::ProbeResultOk {
            token, dims, identity, ..
        } => non_found_probe_ok(next_seq, identity, dims, token.roots_fp(), epoch),
        PictureEvent::ProbeResultNotAPicture {
            token,
            kind,
            identity,
            settled,
            now,
        } => non_found_permanent_result(next_seq, kind, identity, token.roots_fp(), epoch, settled, next_a, now),
        PictureEvent::ProbeResultTooLarge {
            token,
            identity,
            settled,
            now,
        } => non_found_permanent_result(
            next_seq,
            PermanentProbeFailure::TooLarge,
            identity,
            token.roots_fp(),
            epoch,
            settled,
            next_a,
            now,
        ),
        PictureEvent::ProbeResultIoError {
            token,
            kind,
            identity,
            now,
        }
        | PictureEvent::BytesRequestIoError {
            token,
            kind,
            identity,
            now,
        } => non_found_io_error(&state, next_seq, kind, identity, token.roots_fp(), now),
        PictureEvent::ProbeResultNotAllowed { token, now } | PictureEvent::BytesRequestNotAllowed { token, now } => {
            non_found_not_allowed(next_seq, token.roots_fp(), epoch, next_a, now)
        }
        PictureEvent::BytesRequestDecodeFailure {
            token,
            kind,
            identity,
            settled,
            now,
        } => non_found_permanent_result(
            next_seq,
            kind,
            Some(identity),
            token.roots_fp(),
            epoch,
            settled,
            next_a,
            now,
        ),
        PictureEvent::IdentityRecheckMissing { roots_fp, now } => make_temporary(
            next_seq,
            TemporaryProbeFailure::NotFound,
            None,
            roots_fp,
            epoch,
            1,
            now,
            false,
        ),
        PictureEvent::Eviction => non_found_absent(next_seq, state.current_roots_fp(), epoch),
        PictureEvent::PanelClose => non_found_absent(next_seq, None, 0),
        PictureEvent::DocumentContainsPicture {
            roots_fp: cur_fp,
            now,
            in_recheck_window,
        } => non_found_doc(state, next_seq, cur_fp, now, in_recheck_window),
        PictureEvent::IdentityRecheckSame { .. } => non_found_recheck_same(state),
        PictureEvent::IdentityRecheckChanged {
            roots_fp: cur_fp,
            now,
            settled,
        } => non_found_recheck_changed(state, next_seq, cur_fp, now, settled),
        PictureEvent::BytesRequestOk { token, .. } => non_found_bytes_ok(state, next_seq, token.roots_fp()),
        PictureEvent::RootsChange { roots_fp: cur_fp, .. } => non_found_roots_change(state, next_seq, cur_fp),
    }
}

fn transition_temporary_doc(
    ctx: TempCtx,
    cur_fp: u64,
    now: Instant,
    in_recheck_window: bool,
) -> (PictureState, TransitionEffects) {
    let next_seq = ctx.seq.saturating_add(1);
    let epoch = ctx.stream_epoch;
    if cur_fp != ctx.roots_fp {
        let prev = ctx.identity.clone();
        return make_probing(
            next_seq,
            0,
            ctx.identity,
            cur_fp,
            epoch,
            queue_probe_for(next_seq, prev, cur_fp, epoch),
        );
    }
    match ctx.kind {
        TemporaryProbeFailure::NotAllowedYet => keep_temporary(ctx, ProbeAction::None),
        TemporaryProbeFailure::NotFound => match ctx.retry_after {
            Some(due) if now >= due => make_probing(
                next_seq,
                ctx.attempts,
                None,
                cur_fp,
                epoch,
                queue_probe_for(next_seq, None, cur_fp, epoch),
            ),
            Some(due) => keep_temporary(ctx, ProbeAction::ScheduleRetryAt(due)),
            None if in_recheck_window => make_probing(
                next_seq,
                MAX_DIMENSION_PROBE_ATTEMPTS.saturating_sub(1),
                None,
                cur_fp,
                epoch,
                queue_probe_for(next_seq, None, cur_fp, epoch),
            ),
            None => keep_temporary(ctx, ProbeAction::None),
        },
        TemporaryProbeFailure::PartialOrUnreadable | TemporaryProbeFailure::Unsettled => match ctx.retry_after {
            Some(due) if now < due => keep_temporary(ctx, ProbeAction::ScheduleRetryAt(due)),
            _ => {
                let prev = ctx.identity.clone();
                make_probing(
                    next_seq,
                    ctx.attempts,
                    ctx.identity,
                    cur_fp,
                    epoch,
                    queue_probe_for(next_seq, prev, cur_fp, epoch),
                )
            }
        },
    }
}
