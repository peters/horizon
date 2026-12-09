//! Pure identity-bound state machine and complete transition table for
//! `conversation-pictures-v1` dimension probing.
//!
//! # Rules
//!
//! - **(a) Identity-bound failures:** every failure state is bound to the
//!   [`PictureIdentity`] observed when it failed. `identity` is `None` only when no
//!   regular file was opened (`InvalidSyntax`, `NetworkOrUrlRefused`, `NotFound`,
//!   `NotAllowedYet`, or pre-open `Unreadable`). `NotAnImage`, `TooLarge`, and
//!   `Unsettled` always carry `Some(PictureIdentity)`.
//! - **(b) Guaranteed retry triggers:** every non-terminal failure has a retry trigger
//!   that will certainly fire. An identity change always re-probes. An IO or transient
//!   error (`PartialOrUnreadable`, `Unsettled`) retries with bounded exponential backoff
//!   (`PICTURE_WRITE_SETTLE_WINDOW` = `250 ms` for `Unsettled`;
//!   `DIMENSION_PROBE_RETRY_BASE_INTERVAL` = `1 s` up to
//!   `DIMENSION_PROBE_RETRY_MAX_INTERVAL` = `16 s`) while documents still contain the
//!   picture. `NotFound` retries on timer backoff up to `MAX_DIMENSION_PROBE_ATTEMPTS`
//!   (`5`), then re-checks on worker documents within the rotating cursor window and
//!   immediately on `RootsChange`. `NotAllowedYet` retries immediately on `RootsChange`
//!   with attempt count reset to `0`.
//! - **(c) Bytes-path isolation:** a failure seen by the bytes server for identity `X`
//!   never erases a `Found` stamp for a different identity `F != X` and never becomes
//!   permanent for the path; instead it keeps `Found(F)` and schedules a deferred
//!   re-check. A decode failure of settled identity `X` is permanent only for `X`.
//! - **(d) Unsettled files:** a file being rewritten (size or mtime changing between two
//!   checks, or mtime within `PICTURE_WRITE_SETTLE_WINDOW` = `250 ms`) is treated as
//!   unsettled: keep the previous `Found` stamp (or none) and schedule a re-check; never
//!   record a `PermanentFailure` from an unsettled file.
//! - **(e) Liveness bound:** from any reachable state, once the file is a complete valid
//!   picture within current roots and stays unchanged, and a document with `N` unique
//!   image embeds (`1 <= N <= 4_096`) contains it, the published embed reaches its true
//!   dimensions within at most `max(ceil(N / MAX_IDENTITY_RECHECKS_PER_DOCUMENT), 1)`
//!   worker documents (at most `64` for `N = 4_096`, `1` for `N <= 64`) or `1` timer tick
//!   (at most `DIMENSION_PROBE_RETRY_MAX_INTERVAL` = `16 s`) plus at most `2` probe
//!   completions (1 stale in-flight + 1 fresh), with no other external event.
//!
//! # Complete Transition Table
//!
//! Columns: `(Next state | Publish revision | Retry / next trigger)`.
//!
//! | State \ Event | `DocumentContainsPicture` | `IdentityRecheckSame` | `IdentityRecheckChanged` | `IdentityRecheckMissing` |
//! |---|---|---|---|---|
//! | `Absent` | `Probing` / no / probe completion | `Absent` / no / next doc | `Probing` / no / probe completion (`ReprobeChanged`) | `Temp(NotFound, None)` / no / timer `1s..16s` + doc + roots |
//! | `Probing` | `Probing` / no / in-flight probe | `Probing` / no / in-flight probe | `Probing(0)` / no / `ReprobeChanged` | `Temp(NotFound, None)` / no / timer `1s..16s` + doc + roots |
//! | `Found(F, d, fp, rc)` | fp diff -> `Probing`/`ReprobeChanged`; rc due -> `Found`/`ReprobeChanged`; rc future -> `Found`/`Schedule(rc)`; else `Found` (touch LRU) / no / stat window or roots | `Found(F, d, fp, None)` / no / stat window or roots | unsettled -> `Found(F, d, fp, now+250ms)` / no / timer `250ms`; settled -> `Found(F, d, cur_fp, None)` / no / `ReprobeChanged` | `Temp(NotFound, None)` / yes (`0x0`) / timer `1s..16s` + doc + roots |
//! | `PermanentFailure(k, id, fp)` | `id=Some` & fp diff -> `ReprobeChanged`; else keep / no / stat window (if `Some(id)`) or terminal (`InvalidAsset`) | keep / no / stat window (if `Some(id)`) | unsettled -> `Temp(Unsettled)` / no / timer `250ms`; settled -> keep + `ReprobeChanged` / no / probe completion | `Temp(NotFound, None)` / no / timer `1s..16s` + doc + roots |
//! | `TemporaryFailure(k, id, fp, a, ra)` | fp diff -> `Probing(0)`; `NotAllowedYet` -> keep (roots); `NotFound` due -> `Probing`, future -> `Schedule(ra)`, capped & in_window -> `Probing`; `Partial/Unsettled` due -> `Probing`, future -> `Schedule(ra)` / no / timer or doc or roots | keep / no / existing `ra` | unsettled -> `Temp(Unsettled)` / no / timer `250ms`; settled -> `Probing(0)` + `ReprobeChanged` / no / probe completion | `Temp(NotFound, None)` / no / timer `1s..16s` + doc + roots |
//!
//! | State \ Event | `ProbeResultOk(id, d)` | `ProbeResultNotAPicture(k, id, settled)` | `ProbeResultTooLarge(id, settled)` | `ProbeResultIoError(k, id)` | `ProbeResultNotAllowed` |
//! |---|---|---|---|---|---|
//! | `Absent` | `Found(id, d)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(Unsettled)` / no / `250ms`; else `Perm(k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(Unsettled)` / no / `250ms`; else `Perm(TooLarge, id)` / no / stat + roots | `Temp(k, id)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` |
//! | `Probing` | `Found(id, d)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(Unsettled)` / no / `250ms..16s`; else `Perm(k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(Unsettled)` / no / `250ms..16s`; else `Perm(TooLarge, id)` / no / stat + roots | `Temp(k, id, a+1)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` |
//! | `Found(F, d0, fp, _)` | `Found(id, d)` / yes iff `d != d0` / stat + roots | `!settled` -> `Found(F, d0, fp, now+250ms)` / no / timer `250ms`; settled -> `Perm(k, id)` / yes (`0x0`) / stat (if `Some`) | `!settled` -> `Found(F, d0, fp, now+250ms)` / no / timer `250ms`; settled -> `Perm(TooLarge, id)` / yes (`0x0`) / stat + roots | `Unsettled` -> `Found(F, d0, fp, now+250ms)` / no / timer `250ms`; else `Temp(k, id, 1)` / yes (`0x0`) / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / yes (`0x0`) / `RootsChange` |
//! | `PermanentFailure` | `Found(id, d)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(Unsettled)` / no / `250ms`; else `Perm(k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(Unsettled)` / no / `250ms`; else `Perm(TooLarge, id)` / no / stat + roots | `Temp(k, id, 1)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` |
//! | `TemporaryFailure` | `Found(id, d)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(Unsettled)` / no / `250ms..16s`; else `Perm(k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(Unsettled)` / no / `250ms..16s`; else `Perm(TooLarge, id)` / no / stat + roots | `Temp(k, id, next_a)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` |
//!
//! | State \ Event | `BytesRequestOk(id, d)` | `BytesRequestDecodeFailure(k, X, settled)` | `BytesRequestIoError(k, id)` | `BytesRequestNotAllowed(req_fp)` | `RootsChange(cur_fp)` | `Eviction` | `PanelClose` |
//! |---|---|---|---|---|---|---|---|
//! | `Absent` | `Found(id, d)` / yes / stat + roots | `!settled` -> `Temp(Unsettled, X)` / no / `250ms`; settled -> `Perm(k, Some(X))` / no / stat + roots | `Temp(k, id, 1)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` | `Absent` / no / next doc | `Absent` / no / next doc | `Absent` / no / none |
//! | `Probing` | `Found(id, d)` / yes / stat + roots | `!settled` -> `Temp(Unsettled, X)` / no / `250ms..16s`; settled -> `Perm(k, Some(X))` / no / stat + roots | `Temp(k, id, a+1)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` | `Probing(0)` / no / `QueueProbe` | `Absent` / no / next doc | `Absent` / no / none |
//! | `Found(F, d0, fp, _)` | `Found(id, d)` / yes iff `d != d0` / stat + roots | `X != F` or `!settled` -> keep `Found(F, d0, fp, now+250ms)` / no / timer `250ms`; `X == F` & `settled` -> `Perm(k, Some(X))` / yes (`0x0`) / stat + roots | keep `Found(F, d0, fp, now+250ms)` / no / timer `250ms` | `req_fp == fp` -> keep `Found(F, d0, fp, now+250ms)` / no / timer `250ms`; `req_fp != fp` -> `Temp(NotAllowedYet)` / yes (`0x0`) / `RootsChange` | `cur_fp == fp` -> keep; `cur_fp != fp` -> `Found(..., cur_fp)` + `ReprobeChanged` / no / probe | `Absent` / no / next doc | `Absent` / no / none |
//! | `PermanentFailure(k, id, fp)` | `Found(id, d)` / yes / stat + roots | `!settled` -> `Temp(Unsettled, X)` / no / `250ms`; settled -> `Perm(k, Some(X))` / no / stat + roots | `Temp(k, id, 1)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` | `id.is_some()` & `cur_fp != fp` -> `ReprobeChanged`; else keep / no / probe or terminal | `Absent` / no / next doc | `Absent` / no / none |
//! | `TemporaryFailure(k, id, fp, a, ra)` | `Found(id, d)` / yes / stat + roots | `!settled` -> `Temp(Unsettled, X)` / no / `250ms..16s`; settled -> `Perm(k, Some(X))` / no / stat + roots | `Temp(k, id, next_a)` / no / timer backoff + doc + roots | `Temp(NotAllowedYet, None)` / no / `RootsChange` | `cur_fp == fp` -> keep; `cur_fp != fp` -> `Probing(0)` + `QueueProbe` / no / probe | `Absent` / no / next doc | `Absent` / no / none |

use std::time::Instant;

pub(crate) use super::types::{
    DIMENSION_PROBE_RETRY_BASE_INTERVAL, MAX_DIMENSION_PROBE_ATTEMPTS, MAX_IDENTITY_RECHECKS_PER_DOCUMENT,
    MAX_INLINE_REPROBES_PER_DOCUMENT, MAX_PROBED_DIMENSIONS_PER_PANEL, MAX_PROBED_DIMENSIONS_TOTAL,
    PICTURE_WRITE_SETTLE_WINDOW, PermanentProbeFailure, PictureEvent, PictureIdentity, PictureState, ProbeAction,
    TemporaryProbeFailure, TransitionEffects, is_within_settle_window, retry_backoff_interval,
    unsettled_backoff_interval,
};

fn temporary_retry_after(kind: TemporaryProbeFailure, attempts: u8, now: Instant) -> Option<Instant> {
    match kind {
        TemporaryProbeFailure::NotAllowedYet => None,
        TemporaryProbeFailure::NotFound => {
            (attempts < MAX_DIMENSION_PROBE_ATTEMPTS).then(|| now + retry_backoff_interval(attempts))
        }
        TemporaryProbeFailure::PartialOrUnreadable => Some(now + retry_backoff_interval(attempts)),
        TemporaryProbeFailure::Unsettled => Some(now + unsettled_backoff_interval(attempts)),
    }
}

fn make_temporary(
    kind: TemporaryProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    attempts: u8,
    now: Instant,
    publish_revision: bool,
) -> (PictureState, TransitionEffects) {
    let retry_after = temporary_retry_after(kind, attempts, now);
    let action = retry_after.map_or(ProbeAction::None, ProbeAction::ScheduleRetryAt);
    (
        PictureState::TemporaryFailure {
            kind,
            identity,
            roots_fp,
            attempts,
            retry_after,
        },
        TransitionEffects {
            publish_revision,
            action,
            touch_lru: false,
        },
    )
}

fn make_permanent_or_unsettled(
    kind: PermanentProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    settled: bool,
    attempts: u8,
    now: Instant,
    publish_on_perm: bool,
) -> (PictureState, TransitionEffects) {
    if !settled && identity.is_some() {
        return make_temporary(
            TemporaryProbeFailure::Unsettled,
            identity,
            roots_fp,
            attempts.max(1),
            now,
            false,
        );
    }
    (
        PictureState::PermanentFailure {
            kind,
            identity,
            roots_fp,
        },
        TransitionEffects {
            publish_revision: publish_on_perm,
            action: ProbeAction::None,
            touch_lru: false,
        },
    )
}

fn make_found(
    identity: PictureIdentity,
    dims: [u32; 2],
    roots_fp: u64,
    recheck_after: Option<Instant>,
    publish_revision: bool,
    action: ProbeAction,
    touch_lru: bool,
) -> (PictureState, TransitionEffects) {
    (
        PictureState::Found {
            identity,
            dims,
            roots_fp,
            recheck_after,
        },
        TransitionEffects {
            publish_revision,
            action,
            touch_lru,
        },
    )
}

fn make_probing(
    attempts: u8,
    previous_identity: Option<PictureIdentity>,
    action: ProbeAction,
) -> (PictureState, TransitionEffects) {
    (
        PictureState::Probing {
            attempts,
            previous_identity,
        },
        TransitionEffects {
            publish_revision: false,
            action,
            touch_lru: false,
        },
    )
}

fn keep_found_with_recheck(
    identity: PictureIdentity,
    dims: [u32; 2],
    roots_fp: u64,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    let due = now + PICTURE_WRITE_SETTLE_WINDOW;
    make_found(
        identity,
        dims,
        roots_fp,
        Some(due),
        false,
        ProbeAction::ScheduleRetryAt(due),
        false,
    )
}

/// Single pure state transition function `(state, event) -> (next_state, effects)`.
///
/// Exhaustive over every `(PictureState, PictureEvent)` pair with zero wildcard arms.
/// Called by every path (document sync, identity re-check, async probe completion,
/// home bytes server, roots change, LRU eviction, and panel close).
#[must_use]
pub(crate) fn transition(state: PictureState, event: PictureEvent) -> (PictureState, TransitionEffects) {
    match state {
        PictureState::Absent => transition_absent(event),
        PictureState::Probing {
            attempts,
            previous_identity,
        } => transition_probing(attempts, previous_identity, event),
        PictureState::Found {
            identity,
            dims,
            roots_fp,
            recheck_after,
        } => transition_found(
            FoundCtx {
                identity,
                dims,
                roots_fp,
                recheck_after,
            },
            event,
        ),
        PictureState::PermanentFailure {
            kind,
            identity,
            roots_fp,
        } => transition_permanent(kind, identity.as_ref(), roots_fp, event),
        PictureState::TemporaryFailure {
            kind,
            identity,
            roots_fp,
            attempts,
            retry_after,
        } => transition_temporary(
            TempCtx {
                kind,
                identity,
                roots_fp,
                attempts,
                retry_after,
            },
            event,
        ),
    }
}

fn transition_absent(event: PictureEvent) -> (PictureState, TransitionEffects) {
    match event {
        PictureEvent::DocumentContainsPicture { .. } => make_probing(
            0,
            None,
            ProbeAction::QueueProbe {
                previous_identity: None,
            },
        ),
        PictureEvent::IdentityRecheckSame { .. }
        | PictureEvent::RootsChange { .. }
        | PictureEvent::Eviction
        | PictureEvent::PanelClose => (PictureState::Absent, TransitionEffects::default()),
        PictureEvent::IdentityRecheckChanged { .. } => make_probing(0, None, ProbeAction::ReprobeChanged),
        PictureEvent::IdentityRecheckMissing { roots_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotFound, None, roots_fp, 1, now, false)
        }
        PictureEvent::ProbeResultOk {
            dims,
            identity,
            roots_fp,
            ..
        }
        | PictureEvent::BytesRequestOk {
            dims,
            identity,
            roots_fp,
            ..
        } => make_found(identity, dims, roots_fp, None, true, ProbeAction::None, false),
        PictureEvent::ProbeResultNotAPicture {
            kind,
            identity,
            roots_fp,
            settled,
            now,
        } => make_permanent_or_unsettled(kind, identity, roots_fp, settled, 1, now, false),
        PictureEvent::ProbeResultTooLarge {
            identity,
            roots_fp,
            settled,
            now,
        } => make_permanent_or_unsettled(
            PermanentProbeFailure::TooLarge,
            identity,
            roots_fp,
            settled,
            1,
            now,
            false,
        ),
        PictureEvent::ProbeResultIoError {
            kind,
            identity,
            roots_fp,
            now,
        }
        | PictureEvent::BytesRequestIoError {
            kind,
            identity,
            roots_fp,
            now,
        } => make_temporary(kind, identity, roots_fp, 1, now, false),
        PictureEvent::ProbeResultNotAllowed { roots_fp, now }
        | PictureEvent::BytesRequestNotAllowed { roots_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotAllowedYet, None, roots_fp, 1, now, false)
        }
        PictureEvent::BytesRequestDecodeFailure {
            kind,
            identity,
            roots_fp,
            settled,
            now,
        } => make_permanent_or_unsettled(kind, Some(identity), roots_fp, settled, 1, now, false),
    }
}

fn queue_probe_none() -> ProbeAction {
    ProbeAction::QueueProbe {
        previous_identity: None,
    }
}

fn next_io_attempts(attempts: u8, prev: Option<&PictureIdentity>, cur: Option<&PictureIdentity>) -> u8 {
    if cur.is_some() && cur != prev {
        1
    } else {
        attempts.saturating_add(1)
    }
}

fn transition_probing(
    attempts: u8,
    previous_identity: Option<PictureIdentity>,
    event: PictureEvent,
) -> (PictureState, TransitionEffects) {
    let next_a = attempts.saturating_add(1);
    match event {
        PictureEvent::DocumentContainsPicture { .. } | PictureEvent::IdentityRecheckSame { .. } => {
            make_probing(attempts, previous_identity, ProbeAction::None)
        }
        PictureEvent::IdentityRecheckChanged { .. } => make_probing(0, None, ProbeAction::ReprobeChanged),
        PictureEvent::IdentityRecheckMissing { roots_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotFound, None, roots_fp, 1, now, false)
        }
        PictureEvent::ProbeResultOk {
            dims,
            identity,
            roots_fp,
            ..
        }
        | PictureEvent::BytesRequestOk {
            dims,
            identity,
            roots_fp,
            ..
        } => make_found(identity, dims, roots_fp, None, true, ProbeAction::None, false),
        PictureEvent::ProbeResultNotAPicture {
            kind,
            identity,
            roots_fp,
            settled,
            now,
        } => make_permanent_or_unsettled(kind, identity, roots_fp, settled, next_a, now, false),
        PictureEvent::ProbeResultTooLarge {
            identity,
            roots_fp,
            settled,
            now,
        } => make_permanent_or_unsettled(
            PermanentProbeFailure::TooLarge,
            identity,
            roots_fp,
            settled,
            next_a,
            now,
            false,
        ),
        PictureEvent::ProbeResultIoError {
            kind,
            identity,
            roots_fp,
            now,
        }
        | PictureEvent::BytesRequestIoError {
            kind,
            identity,
            roots_fp,
            now,
        } => {
            let a = next_io_attempts(attempts, previous_identity.as_ref(), identity.as_ref());
            make_temporary(kind, identity, roots_fp, a, now, false)
        }
        PictureEvent::ProbeResultNotAllowed { roots_fp, now }
        | PictureEvent::BytesRequestNotAllowed { roots_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotAllowedYet, None, roots_fp, next_a, now, false)
        }
        PictureEvent::BytesRequestDecodeFailure {
            kind,
            identity,
            roots_fp,
            settled,
            now,
        } => make_permanent_or_unsettled(kind, Some(identity), roots_fp, settled, next_a, now, false),
        PictureEvent::RootsChange { .. } => make_probing(0, None, queue_probe_none()),
        PictureEvent::Eviction | PictureEvent::PanelClose => (PictureState::Absent, TransitionEffects::default()),
    }
}

struct FoundCtx {
    identity: PictureIdentity,
    dims: [u32; 2],
    roots_fp: u64,
    recheck_after: Option<Instant>,
}

fn transition_found_doc(ctx: FoundCtx, cur_fp: u64, now: Instant) -> (PictureState, TransitionEffects) {
    if cur_fp != ctx.roots_fp {
        return make_found(
            ctx.identity,
            ctx.dims,
            cur_fp,
            None,
            false,
            ProbeAction::ReprobeChanged,
            false,
        );
    }
    if let Some(due) = ctx.recheck_after {
        return if now >= due {
            make_found(
                ctx.identity,
                ctx.dims,
                ctx.roots_fp,
                None,
                false,
                ProbeAction::ReprobeChanged,
                true,
            )
        } else {
            make_found(
                ctx.identity,
                ctx.dims,
                ctx.roots_fp,
                Some(due),
                false,
                ProbeAction::ScheduleRetryAt(due),
                true,
            )
        };
    }
    make_found(
        ctx.identity,
        ctx.dims,
        ctx.roots_fp,
        None,
        false,
        ProbeAction::None,
        true,
    )
}

fn found_settled_or_recheck(
    ctx: FoundCtx,
    perm_kind: PermanentProbeFailure,
    perm_id: Option<PictureIdentity>,
    cur_fp: u64,
    settled: bool,
    now: Instant,
) -> (PictureState, TransitionEffects) {
    if settled {
        make_permanent_or_unsettled(perm_kind, perm_id, cur_fp, true, 1, now, true)
    } else {
        keep_found_with_recheck(ctx.identity, ctx.dims, ctx.roots_fp, now)
    }
}

impl FoundCtx {
    fn keep_recheck(self, now: Instant) -> (PictureState, TransitionEffects) {
        keep_found_with_recheck(self.identity, self.dims, self.roots_fp, now)
    }

    fn keep_same(self, touch_lru: bool) -> (PictureState, TransitionEffects) {
        make_found(
            self.identity,
            self.dims,
            self.roots_fp,
            self.recheck_after,
            false,
            ProbeAction::None,
            touch_lru,
        )
    }

    fn reprobe(self, cur_fp: u64) -> (PictureState, TransitionEffects) {
        make_found(
            self.identity,
            self.dims,
            cur_fp,
            None,
            false,
            ProbeAction::ReprobeChanged,
            false,
        )
    }
}

fn transition_found(ctx: FoundCtx, event: PictureEvent) -> (PictureState, TransitionEffects) {
    match event {
        PictureEvent::DocumentContainsPicture {
            roots_fp: cur_fp,
            now,
            in_recheck_window: _,
        } => transition_found_doc(ctx, cur_fp, now),
        PictureEvent::IdentityRecheckSame { .. } => make_found(
            ctx.identity,
            ctx.dims,
            ctx.roots_fp,
            None,
            false,
            ProbeAction::None,
            true,
        ),
        PictureEvent::IdentityRecheckChanged {
            roots_fp: cur_fp,
            now,
            settled,
        } => {
            if settled {
                ctx.reprobe(cur_fp)
            } else {
                ctx.keep_recheck(now)
            }
        }
        PictureEvent::IdentityRecheckMissing { roots_fp: cur_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotFound, None, cur_fp, 1, now, true)
        }
        PictureEvent::ProbeResultOk {
            dims: new_dims,
            identity: new_id,
            roots_fp: cur_fp,
            ..
        }
        | PictureEvent::BytesRequestOk {
            dims: new_dims,
            identity: new_id,
            roots_fp: cur_fp,
            ..
        } => {
            let changed = new_dims != ctx.dims;
            make_found(new_id, new_dims, cur_fp, None, changed, ProbeAction::None, !changed)
        }
        PictureEvent::ProbeResultNotAPicture {
            kind,
            identity: new_id,
            roots_fp: cur_fp,
            settled,
            now,
        } => found_settled_or_recheck(ctx, kind, new_id, cur_fp, settled, now),
        PictureEvent::ProbeResultTooLarge {
            identity: new_id,
            roots_fp: cur_fp,
            settled,
            now,
        } => found_settled_or_recheck(ctx, PermanentProbeFailure::TooLarge, new_id, cur_fp, settled, now),
        PictureEvent::ProbeResultIoError {
            kind,
            identity: new_id,
            roots_fp: cur_fp,
            now,
        } => {
            if kind == TemporaryProbeFailure::Unsettled {
                ctx.keep_recheck(now)
            } else {
                make_temporary(kind, new_id, cur_fp, 1, now, true)
            }
        }
        PictureEvent::ProbeResultNotAllowed { roots_fp: cur_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotAllowedYet, None, cur_fp, 1, now, true)
        }
        PictureEvent::BytesRequestDecodeFailure {
            kind,
            identity: req_id,
            roots_fp: cur_fp,
            settled,
            now,
        } => {
            let allow_perm = req_id == ctx.identity && settled;
            found_settled_or_recheck(ctx, kind, Some(req_id), cur_fp, allow_perm, now)
        }
        PictureEvent::BytesRequestIoError { now, .. } => ctx.keep_recheck(now),
        PictureEvent::BytesRequestNotAllowed { roots_fp: req_fp, now } => {
            if req_fp == ctx.roots_fp {
                ctx.keep_recheck(now)
            } else {
                make_temporary(TemporaryProbeFailure::NotAllowedYet, None, req_fp, 1, now, true)
            }
        }
        PictureEvent::RootsChange { roots_fp: cur_fp, .. } => {
            if cur_fp == ctx.roots_fp {
                ctx.keep_same(false)
            } else {
                ctx.reprobe(cur_fp)
            }
        }
        PictureEvent::Eviction | PictureEvent::PanelClose => (PictureState::Absent, TransitionEffects::default()),
    }
}

fn transition_permanent(
    kind: PermanentProbeFailure,
    identity: Option<&PictureIdentity>,
    roots_fp: u64,
    event: PictureEvent,
) -> (PictureState, TransitionEffects) {
    let keep = |fp, action| {
        (
            PictureState::PermanentFailure {
                kind,
                identity: identity.cloned(),
                roots_fp: fp,
            },
            TransitionEffects {
                publish_revision: false,
                action,
                touch_lru: false,
            },
        )
    };
    match event {
        PictureEvent::DocumentContainsPicture { roots_fp: cur_fp, .. }
        | PictureEvent::RootsChange { roots_fp: cur_fp, .. } => {
            if identity.is_some() && cur_fp != roots_fp {
                keep(cur_fp, ProbeAction::ReprobeChanged)
            } else {
                keep(roots_fp, ProbeAction::None)
            }
        }
        PictureEvent::IdentityRecheckSame { .. } => keep(roots_fp, ProbeAction::None),
        PictureEvent::IdentityRecheckChanged {
            roots_fp: cur_fp,
            now,
            settled,
        } => {
            if settled {
                keep(cur_fp, ProbeAction::ReprobeChanged)
            } else {
                make_temporary(TemporaryProbeFailure::Unsettled, None, cur_fp, 1, now, false)
            }
        }
        PictureEvent::IdentityRecheckMissing { roots_fp: cur_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotFound, None, cur_fp, 1, now, false)
        }
        PictureEvent::ProbeResultOk {
            dims,
            identity: new_id,
            roots_fp: cur_fp,
            ..
        }
        | PictureEvent::BytesRequestOk {
            dims,
            identity: new_id,
            roots_fp: cur_fp,
            ..
        } => make_found(new_id, dims, cur_fp, None, true, ProbeAction::None, false),
        PictureEvent::ProbeResultNotAPicture {
            kind: nk,
            identity: nid,
            roots_fp: fp,
            settled,
            now,
        } => make_permanent_or_unsettled(nk, nid, fp, settled, 1, now, false),
        PictureEvent::ProbeResultTooLarge {
            identity: nid,
            roots_fp: fp,
            settled,
            now,
        } => make_permanent_or_unsettled(PermanentProbeFailure::TooLarge, nid, fp, settled, 1, now, false),
        PictureEvent::ProbeResultIoError {
            kind: tk,
            identity: nid,
            roots_fp: fp,
            now,
        }
        | PictureEvent::BytesRequestIoError {
            kind: tk,
            identity: nid,
            roots_fp: fp,
            now,
        } => make_temporary(tk, nid, fp, 1, now, false),
        PictureEvent::ProbeResultNotAllowed { roots_fp: fp, now }
        | PictureEvent::BytesRequestNotAllowed { roots_fp: fp, now } => {
            make_temporary(TemporaryProbeFailure::NotAllowedYet, None, fp, 1, now, false)
        }
        PictureEvent::BytesRequestDecodeFailure {
            kind: nk,
            identity: rid,
            roots_fp: fp,
            settled,
            now,
        } => make_permanent_or_unsettled(nk, Some(rid), fp, settled, 1, now, false),
        PictureEvent::Eviction | PictureEvent::PanelClose => (PictureState::Absent, TransitionEffects::default()),
    }
}

struct TempCtx {
    kind: TemporaryProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    attempts: u8,
    retry_after: Option<Instant>,
}

fn keep_temporary(ctx: TempCtx, action: ProbeAction) -> (PictureState, TransitionEffects) {
    (
        PictureState::TemporaryFailure {
            kind: ctx.kind,
            identity: ctx.identity,
            roots_fp: ctx.roots_fp,
            attempts: ctx.attempts,
            retry_after: ctx.retry_after,
        },
        TransitionEffects {
            publish_revision: false,
            action,
            touch_lru: false,
        },
    )
}

fn transition_temporary_doc(
    ctx: TempCtx,
    cur_fp: u64,
    now: Instant,
    in_recheck_window: bool,
) -> (PictureState, TransitionEffects) {
    if cur_fp != ctx.roots_fp {
        let prev = ctx.identity.clone();
        return make_probing(
            0,
            ctx.identity,
            ProbeAction::QueueProbe {
                previous_identity: prev,
            },
        );
    }
    match ctx.kind {
        TemporaryProbeFailure::NotAllowedYet => keep_temporary(ctx, ProbeAction::None),
        TemporaryProbeFailure::NotFound => match ctx.retry_after {
            Some(due) if now >= due => make_probing(ctx.attempts, None, queue_probe_none()),
            Some(due) => keep_temporary(ctx, ProbeAction::ScheduleRetryAt(due)),
            None if in_recheck_window => {
                make_probing(MAX_DIMENSION_PROBE_ATTEMPTS.saturating_sub(1), None, queue_probe_none())
            }
            None => keep_temporary(ctx, ProbeAction::None),
        },
        TemporaryProbeFailure::PartialOrUnreadable | TemporaryProbeFailure::Unsettled => match ctx.retry_after {
            Some(due) if now < due => keep_temporary(ctx, ProbeAction::ScheduleRetryAt(due)),
            _ => {
                let prev = ctx.identity.clone();
                make_probing(
                    ctx.attempts,
                    ctx.identity,
                    ProbeAction::QueueProbe {
                        previous_identity: prev,
                    },
                )
            }
        },
    }
}

fn transition_temporary(ctx: TempCtx, event: PictureEvent) -> (PictureState, TransitionEffects) {
    let next_a = ctx.attempts.saturating_add(1);
    match event {
        PictureEvent::DocumentContainsPicture {
            roots_fp: cur_fp,
            now,
            in_recheck_window,
        } => transition_temporary_doc(ctx, cur_fp, now, in_recheck_window),
        PictureEvent::IdentityRecheckSame { .. } => {
            let action = ctx.retry_after.map_or(ProbeAction::None, ProbeAction::ScheduleRetryAt);
            keep_temporary(ctx, action)
        }
        PictureEvent::IdentityRecheckChanged {
            roots_fp: cur_fp,
            now,
            settled,
        } => {
            if settled {
                make_probing(0, None, ProbeAction::ReprobeChanged)
            } else {
                make_temporary(TemporaryProbeFailure::Unsettled, None, cur_fp, 1, now, false)
            }
        }
        PictureEvent::IdentityRecheckMissing { roots_fp: cur_fp, now } => {
            make_temporary(TemporaryProbeFailure::NotFound, None, cur_fp, 1, now, false)
        }
        PictureEvent::ProbeResultOk {
            dims,
            identity: nid,
            roots_fp: fp,
            ..
        }
        | PictureEvent::BytesRequestOk {
            dims,
            identity: nid,
            roots_fp: fp,
            ..
        } => make_found(nid, dims, fp, None, true, ProbeAction::None, false),
        PictureEvent::ProbeResultNotAPicture {
            kind: pk,
            identity: nid,
            roots_fp: fp,
            settled,
            now,
        } => make_permanent_or_unsettled(pk, nid, fp, settled, next_a, now, false),
        PictureEvent::ProbeResultTooLarge {
            identity: nid,
            roots_fp: fp,
            settled,
            now,
        } => make_permanent_or_unsettled(PermanentProbeFailure::TooLarge, nid, fp, settled, next_a, now, false),
        PictureEvent::ProbeResultIoError {
            kind: nk,
            identity: nid,
            roots_fp: fp,
            now,
        }
        | PictureEvent::BytesRequestIoError {
            kind: nk,
            identity: nid,
            roots_fp: fp,
            now,
        } => {
            let a = next_io_attempts(ctx.attempts, ctx.identity.as_ref(), nid.as_ref());
            make_temporary(nk, nid, fp, a, now, false)
        }
        PictureEvent::ProbeResultNotAllowed { roots_fp: fp, now }
        | PictureEvent::BytesRequestNotAllowed { roots_fp: fp, now } => {
            make_temporary(TemporaryProbeFailure::NotAllowedYet, None, fp, next_a, now, false)
        }
        PictureEvent::BytesRequestDecodeFailure {
            kind: pk,
            identity: rid,
            roots_fp: fp,
            settled,
            now,
        } => make_permanent_or_unsettled(pk, Some(rid), fp, settled, next_a, now, false),
        PictureEvent::RootsChange { roots_fp: cur_fp, .. } => {
            if cur_fp == ctx.roots_fp {
                let action = ctx.retry_after.map_or(ProbeAction::None, ProbeAction::ScheduleRetryAt);
                keep_temporary(ctx, action)
            } else {
                let prev = ctx.identity.clone();
                make_probing(
                    0,
                    ctx.identity,
                    ProbeAction::QueueProbe {
                        previous_identity: prev,
                    },
                )
            }
        }
        PictureEvent::Eviction | PictureEvent::PanelClose => (PictureState::Absent, TransitionEffects::default()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;

    fn id(name: &str, len: u64) -> PictureIdentity {
        PictureIdentity {
            canonical_path: PathBuf::from(format!("/home/demo/tide-pool/{name}")),
            byte_len: len,
            modified: None,
        }
    }

    fn sample_states(id_a: &PictureIdentity, fp1: u64, now: Instant) -> Vec<(&'static str, PictureState)> {
        vec![
            ("Absent", PictureState::Absent),
            (
                "Probing",
                PictureState::Probing {
                    attempts: 1,
                    previous_identity: Some(id_a.clone()),
                },
            ),
            (
                "Found",
                PictureState::Found {
                    identity: id_a.clone(),
                    dims: [800, 600],
                    roots_fp: fp1,
                    recheck_after: None,
                },
            ),
            (
                "PermanentFailure",
                PictureState::PermanentFailure {
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: Some(id_a.clone()),
                    roots_fp: fp1,
                },
            ),
            (
                "TemporaryFailure",
                PictureState::TemporaryFailure {
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    identity: Some(id_a.clone()),
                    roots_fp: fp1,
                    attempts: 1,
                    retry_after: Some(now + Duration::from_secs(1)),
                },
            ),
        ]
    }

    fn sample_events(id_b: &PictureIdentity, fp1: u64, fp2: u64, now: Instant) -> Vec<(&'static str, PictureEvent)> {
        vec![
            (
                "DocumentContainsPicture",
                PictureEvent::DocumentContainsPicture {
                    roots_fp: fp1,
                    now,
                    in_recheck_window: true,
                },
            ),
            ("IdentityRecheckSame", PictureEvent::IdentityRecheckSame { now }),
            (
                "IdentityRecheckChanged(settled)",
                PictureEvent::IdentityRecheckChanged {
                    roots_fp: fp1,
                    now,
                    settled: true,
                },
            ),
            (
                "IdentityRecheckMissing",
                PictureEvent::IdentityRecheckMissing { roots_fp: fp1, now },
            ),
            (
                "ProbeResultOk",
                PictureEvent::ProbeResultOk {
                    dims: [1024, 768],
                    identity: id_b.clone(),
                    roots_fp: fp1,
                    now,
                },
            ),
            (
                "ProbeResultNotAPicture(settled)",
                PictureEvent::ProbeResultNotAPicture {
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: Some(id_b.clone()),
                    roots_fp: fp1,
                    settled: true,
                    now,
                },
            ),
            (
                "ProbeResultTooLarge(settled)",
                PictureEvent::ProbeResultTooLarge {
                    identity: Some(id_b.clone()),
                    roots_fp: fp1,
                    settled: true,
                    now,
                },
            ),
            (
                "ProbeResultIoError",
                PictureEvent::ProbeResultIoError {
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    identity: Some(id_b.clone()),
                    roots_fp: fp1,
                    now,
                },
            ),
            (
                "ProbeResultNotAllowed",
                PictureEvent::ProbeResultNotAllowed { roots_fp: fp1, now },
            ),
            (
                "BytesRequestOk",
                PictureEvent::BytesRequestOk {
                    dims: [1024, 768],
                    identity: id_b.clone(),
                    roots_fp: fp1,
                    now,
                },
            ),
            (
                "BytesRequestDecodeFailure(diff_id,settled)",
                PictureEvent::BytesRequestDecodeFailure {
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: id_b.clone(),
                    roots_fp: fp1,
                    settled: true,
                    now,
                },
            ),
            (
                "BytesRequestIoError",
                PictureEvent::BytesRequestIoError {
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    identity: Some(id_b.clone()),
                    roots_fp: fp1,
                    now,
                },
            ),
            (
                "BytesRequestNotAllowed(same_fp)",
                PictureEvent::BytesRequestNotAllowed { roots_fp: fp1, now },
            ),
            ("RootsChange(new_fp)", PictureEvent::RootsChange { roots_fp: fp2, now }),
            ("Eviction", PictureEvent::Eviction),
            ("PanelClose", PictureEvent::PanelClose),
        ]
    }

    fn assert_found_cell(e_name: &str, next: &PictureState, eff: &TransitionEffects, id_a: &PictureIdentity) {
        match e_name {
            "BytesRequestDecodeFailure(diff_id,settled)"
            | "BytesRequestIoError"
            | "BytesRequestNotAllowed(same_fp)" => {
                assert!(matches!(
                    next,
                    PictureState::Found {
                        identity,
                        dims: [800, 600],
                        recheck_after: Some(_),
                        ..
                    } if identity == id_a
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            "IdentityRecheckMissing" => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::NotFound,
                        ..
                    }
                ));
                assert!(eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            "ProbeResultNotAPicture(settled)" => {
                assert!(matches!(
                    next,
                    PictureState::PermanentFailure {
                        kind: PermanentProbeFailure::NotAnImage,
                        identity: Some(_),
                        ..
                    }
                ));
                assert!(eff.publish_revision);
            }
            "ProbeResultTooLarge(settled)" => {
                assert!(matches!(
                    next,
                    PictureState::PermanentFailure {
                        kind: PermanentProbeFailure::TooLarge,
                        identity: Some(_),
                        ..
                    }
                ));
                assert!(eff.publish_revision);
            }
            "ProbeResultIoError" => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::PartialOrUnreadable,
                        ..
                    }
                ));
                assert!(eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            "ProbeResultNotAllowed" => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::NotAllowedYet,
                        ..
                    }
                ));
                assert!(eff.publish_revision);
            }
            "RootsChange(new_fp)" | "IdentityRecheckChanged(settled)" => {
                assert!(matches!(next, PictureState::Found { .. }));
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::ReprobeChanged);
            }
            "DocumentContainsPicture" | "IdentityRecheckSame" => {
                assert!(matches!(
                    next,
                    PictureState::Found {
                        recheck_after: None,
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
                assert!(eff.touch_lru);
            }
            other => panic!("unexpected Found cell: {other}"),
        }
    }

    fn assert_non_found_cell(s_name: &str, e_name: &str, next: &PictureState, eff: &TransitionEffects, now: Instant) {
        match (s_name, e_name) {
            ("Absent", "DocumentContainsPicture") | ("Probing" | "TemporaryFailure", "RootsChange(new_fp)") => {
                assert!(matches!(next, PictureState::Probing { attempts: 0, .. }));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::QueueProbe { .. }));
            }
            ("Absent", "IdentityRecheckSame" | "RootsChange(new_fp)") => {
                assert_eq!(*next, PictureState::Absent);
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::None);
            }
            ("Absent" | "Probing" | "TemporaryFailure", "IdentityRecheckChanged(settled)") => {
                assert!(matches!(next, PictureState::Probing { attempts: 0, .. }));
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::ReprobeChanged);
            }
            ("PermanentFailure", "IdentityRecheckChanged(settled)" | "RootsChange(new_fp)") => {
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::ReprobeChanged);
            }
            ("PermanentFailure", "DocumentContainsPicture" | "IdentityRecheckSame") => {
                assert!(matches!(next, PictureState::PermanentFailure { .. }));
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::None);
            }
            ("TemporaryFailure", "DocumentContainsPicture" | "IdentityRecheckSame") => {
                assert!(matches!(next, PictureState::TemporaryFailure { .. }));
                assert_eq!(eff.action, ProbeAction::ScheduleRetryAt(now + Duration::from_secs(1)));
            }
            ("Probing", "DocumentContainsPicture" | "IdentityRecheckSame") => {
                assert!(matches!(next, PictureState::Probing { .. }));
                assert_eq!(eff.action, ProbeAction::None);
            }
            (_, "IdentityRecheckMissing") => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::NotFound,
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            (_, "ProbeResultNotAPicture(settled)" | "BytesRequestDecodeFailure(diff_id,settled)") => {
                assert!(matches!(
                    next,
                    PictureState::PermanentFailure {
                        kind: PermanentProbeFailure::NotAnImage,
                        identity: Some(_),
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
            }
            (_, "ProbeResultTooLarge(settled)") => {
                assert!(matches!(
                    next,
                    PictureState::PermanentFailure {
                        kind: PermanentProbeFailure::TooLarge,
                        identity: Some(_),
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
            }
            (_, "ProbeResultIoError" | "BytesRequestIoError") => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::PartialOrUnreadable,
                        retry_after: Some(_),
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            (_, "ProbeResultNotAllowed" | "BytesRequestNotAllowed(same_fp)") => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::NotAllowedYet,
                        retry_after: None,
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
            }
            other => panic!("unexpected table cell: {other:?}"),
        }
    }

    fn assert_rule_c_and_d_edges(id_a: &PictureIdentity, id_b: &PictureIdentity, fp1: u64, now: Instant) {
        let found_a = PictureState::Found {
            identity: id_a.clone(),
            dims: [800, 600],
            roots_fp: fp1,
            recheck_after: None,
        };
        // Rule (c): settled same-identity decode failure transitions to PermanentFailure bound to id_a.
        let (perm_same, eff_same) = transition(
            found_a.clone(),
            PictureEvent::BytesRequestDecodeFailure {
                kind: PermanentProbeFailure::NotAnImage,
                identity: id_a.clone(),
                roots_fp: fp1,
                settled: true,
                now,
            },
        );
        assert_eq!(
            perm_same,
            PictureState::PermanentFailure {
                kind: PermanentProbeFailure::NotAnImage,
                identity: Some(id_a.clone()),
                roots_fp: fp1,
            }
        );
        assert!(eff_same.publish_revision);

        // Rule (d): unsettled file never produces PermanentFailure and keeps previous Found stamp.
        let (unsettled_found, eff_unsettled) = transition(
            found_a,
            PictureEvent::BytesRequestDecodeFailure {
                kind: PermanentProbeFailure::NotAnImage,
                identity: id_a.clone(),
                roots_fp: fp1,
                settled: false,
                now,
            },
        );
        assert!(matches!(
            unsettled_found,
            PictureState::Found {
                ref identity,
                dims: [800, 600],
                recheck_after: Some(_),
                ..
            } if identity == id_a
        ));
        assert!(!eff_unsettled.publish_revision);
        assert_eq!(
            eff_unsettled.action,
            ProbeAction::ScheduleRetryAt(now + PICTURE_WRITE_SETTLE_WINDOW)
        );

        let (unsettled_absent, eff_unsettled_absent) = transition(
            PictureState::Absent,
            PictureEvent::ProbeResultNotAPicture {
                kind: PermanentProbeFailure::NotAnImage,
                identity: Some(id_b.clone()),
                roots_fp: fp1,
                settled: false,
                now,
            },
        );
        assert!(matches!(
            unsettled_absent,
            PictureState::TemporaryFailure {
                kind: TemporaryProbeFailure::Unsettled,
                identity: Some(_),
                retry_after: Some(_),
                ..
            }
        ));
        assert!(!eff_unsettled_absent.publish_revision);
        assert_eq!(
            eff_unsettled_absent.action,
            ProbeAction::ScheduleRetryAt(now + PICTURE_WRITE_SETTLE_WINDOW)
        );
    }

    #[test]
    fn transition_table_covers_every_state_and_event_cell() {
        let now = Instant::now();
        let id_a = id("a.png", 100);
        let id_b = id("a.png", 200);
        let fp1 = 11_u64;
        let fp2 = 22_u64;

        let states = sample_states(&id_a, fp1, now);
        let events = sample_events(&id_b, fp1, fp2, now);
        assert_eq!(states.len(), 5);
        assert_eq!(events.len(), 16);

        let mut checked = 0usize;
        for (s_name, state) in &states {
            for (e_name, event) in &events {
                let (next, eff) = transition(state.clone(), event.clone());
                checked += 1;

                if let PictureState::PermanentFailure { kind, identity, .. } = &next
                    && matches!(
                        kind,
                        PermanentProbeFailure::NotAnImage | PermanentProbeFailure::TooLarge
                    )
                {
                    assert!(
                        identity.is_some(),
                        "({s_name}, {e_name}) produced identity-less PermanentFailure({kind:?})"
                    );
                }
                if let PictureState::TemporaryFailure {
                    kind: TemporaryProbeFailure::PartialOrUnreadable | TemporaryProbeFailure::Unsettled,
                    retry_after,
                    ..
                } = &next
                {
                    assert!(
                        retry_after.is_some(),
                        "({s_name}, {e_name}) produced IO/Unsettled TemporaryFailure with no retry_after"
                    );
                }

                match *e_name {
                    "Eviction" | "PanelClose" => {
                        assert_eq!(next, PictureState::Absent);
                        assert!(!eff.publish_revision);
                        assert_eq!(eff.action, ProbeAction::None);
                    }
                    "ProbeResultOk" | "BytesRequestOk" => {
                        assert_eq!(
                            next,
                            PictureState::Found {
                                identity: id_b.clone(),
                                dims: [1024, 768],
                                roots_fp: fp1,
                                recheck_after: None,
                            }
                        );
                        assert!(eff.publish_revision);
                    }
                    _ if *s_name == "Found" => assert_found_cell(e_name, &next, &eff, &id_a),
                    _ => assert_non_found_cell(s_name, e_name, &next, &eff, now),
                }
            }
        }
        assert_eq!(checked, 5 * 16);
        assert_rule_c_and_d_edges(&id_a, &id_b, fp1, now);
    }
}
