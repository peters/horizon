//! Pure identity-bound state machine and complete transition table for
//! `conversation-pictures-v1` dimension probing.
//!
//! # Rules
//!
//! - **(a) Identity-bound failures:** every failure state is bound to the
//!   [`PictureIdentity`] observed when it failed. `identity` is `None` only when no
//!   regular file was opened (`InvalidAsset`, `NotFound`, `NotAllowedYet`, or pre-open
//!   `PartialOrUnreadable`). `NotAnImage`, `TooLarge`, and `Unsettled` always carry
//!   `Some(PictureIdentity)`.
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
//! - **(c) Bytes-path isolation and single writer of dimensions:** only a probe result
//!   (`ProbeResultOk`) with a current [`JobToken`] writes `PictureState::Found`
//!   dimensions. `BytesRequestOk` never writes or alters dimensions: for the current
//!   identity `F` it confirms `Found(F)` with no revision; for any other identity or
//!   non-`Found` state it bumps `seq` and emits `ReprobeChanged` so the single writer
//!   (`ProbeResultOk`) probes the current file on disk. A bytes-path failure for identity
//!   `X` never erases a `Found` stamp for a different identity `F != X` and never becomes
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
//! - **(f) Ordering invariant (token guard):** every [`PictureState`] carries a monotonic
//!   observation sequence number `seq` (bumped whenever a newer identity, probe start,
//!   roots change, epoch rotation, eviction, or panel close is observed), the current
//!   document's roots fingerprint `roots_fp`, and the panel's `stream_epoch`. Every
//!   asynchronous or deferred job (probe or bytes encode) captures
//!   `(current_identity, seq, roots_fp, stream_epoch)` in a non-cloneable [`JobToken`]
//!   handed out by the start effect (`QueueProbe`, `ReprobeChanged`, or `start_bytes_job`).
//!   Every completion event (`ProbeResult*`, `BytesRequest*`) requires ownership of a
//!   `JobToken` and cannot be constructed without one. `transition()` drops any completion
//!   whose `token.seq() < state.seq()`, whose `token.identity() != state.current_identity()`,
//!   whose `token.stream_epoch() != state.stream_epoch()`, or whose `token.roots_fp()` does
//!   not match `state.current_roots_fp()` with `TransitionEffects::stale()`, zero state
//!   change, and zero revision. Any caller-side disk `stat` check is an optimization only,
//!   never the correctness guard.
//!
//! - **(g) Stale while revalidating:** a published stamp for identity `X` is removed or
//!   replaced ONLY by positive knowledge: (1) a newer identity was observed for that key
//!   (`stat` shows different size or mtime, or the file is gone), (2) a completed probe
//!   (or settled bytes decode failure) of the current identity reports different dimensions
//!   or a permanent failure, or (3) a positive policy result computed against the CURRENT
//!   roots fingerprint of the CURRENT published document and CURRENT `stream_epoch` reports
//!   the picture is no longer allowed by the roots. A `NotAllowed` answer computed against
//!   an older document revision's roots or an older `stream_epoch` is dropped as stale.
//!   Starting, queueing, deferring, failing to queue (full worker queue), backing off,
//!   evicting entries, a `RootsChange` in itself, or a timer tick never clears or
//!   downgrades a visible stamp. Revalidation is a flag
//!   (`revalidating: Option<RevalidationToken>`) on [`PictureState::Found`], not a
//!   separate state; [`PictureState::Probing`] exists only for a key that has no stamp.
//!   If the LRU evicts a `Found` entry of a picture still present in the previous published
//!   document, [`StampResolution::KeepPrevious`] carries the stamp forward until positive
//!   knowledge replaces or clears it.
//!
//! # Staleness Audit Table
//!
//! Every input that reaches [`transition`] or gates a picture job, checked for whether it
//! could be computed against state that is no longer current:
//!
//! | Field / input | Compared with | Where | Test name |
//! |---|---|---|---|
//! | `token.identity()` (`PictureIdentity`) | `state.current_identity()` | `is_token_current` in `state_machine.rs` | `transition_table_covers_every_state_and_event_cell`, `late_probe_result_after_newer_stamp_is_dropped_by_state_machine` |
//! | `token.seq()` (`u64`) | `state.seq()` (`token.seq() >= state.seq()`) | `is_token_current` in `state_machine.rs` | `transition_table_covers_every_state_and_event_cell`, `late_encode_result_after_newer_stamp_is_dropped_by_state_machine` |
//! | `token.roots_fp()` (`u64`) | `state.current_roots_fp()` (`Some(cur_fp)` on resident states and `ProbeCache` panel context on `Absent`) | `is_token_current` in `state_machine.rs`; `ProbeCache::panel_context` in `probe.rs` | `older_revision_not_allowed_does_not_clear_current_stamp`, `stale_while_revalidating_property_over_multi_picture_documents` |
//! | `req.revision` (historical document revision) | Looked up in `current_doc` or `history`; its `roots_for_document(doc)` fingerprint enters `JobToken.roots_fp`, so older-revision results with different roots are dropped as stale while still serving bytes for that revision | `handle_picture_request` in `publisher/pictures.rs`; `is_token_current` in `state_machine.rs` | `older_revision_not_allowed_does_not_clear_current_stamp`, `stale_while_revalidating_property_over_multi_picture_documents` |
//! | `token.stream_epoch()` / `req.stream_epoch` (`u64`) | `state.stream_epoch` at request ingress and `PictureState::stream_epoch()` in `is_token_current`; rotated by `ProbeCache::set_panel_epoch` on terminal reset or source reset | `handle_picture_request` in `publisher/pictures.rs`; `sync_panel_epoch` in `pictures/mod.rs`; `is_token_current` in `state_machine.rs` | `old_stream_epoch_request_and_late_completion_do_not_clear_stamp`, `stale_while_revalidating_property_over_multi_picture_documents` |
//! | Panel identity (`panel_id` closed and reopened with same key) | `remove_panel` unconditionally bumps `eviction_floor_seq`, clears `panel_context`, and cancels in-flight requests; reopened panel gets a fresh `stream_epoch` | `ProbeCache::remove_panel` in `probe.rs`; `ConversationPictureService::cancel_panel` in `pictures/mod.rs`; `is_token_current` in `state_machine.rs` | `closed_and_reopened_panel_same_key_drops_late_completion_from_closed_panel` |
//! | Settle window clock (`is_within_settle_window`, `now: Instant`) | `now: Instant` is captured synchronously on `horizon-sync-pub` at `transition()` time (monotonic, compared with `recheck_after`/`retry_after`); `settled` compares file `mtime` against `SystemTime::now()` + post-read `metadata()` match | `is_within_settle_window` in `types.rs`; `probe_asset_dimensions_at` in `probe.rs`; `resolve_and_encode_picture` in `encode.rs` | `probe_cache_retry_cap_and_backoff_hold_with_stepped_clock`, `truncated_mid_rewrite_bytes_failure_recovers_stamp_without_roots_change` |
//! | Cache eviction floor (`eviction_floor_seq`) | Used as `Absent { seq }` for absent keys; bumped on every `Eviction`, `PanelClose`, `remove_panel` (even with 0 resident entries), `clear`, and `set_panel_epoch` | `ProbeCache` in `probe.rs`; `is_token_current` in `state_machine.rs` | `lru_eviction_of_found_picture_carries_forward_stamp_across_enrichments_and_worker_docs`, `closed_and_reopened_panel_same_key_drops_late_completion_from_closed_panel` |
//! | Synchronous event `roots_fp` (`DocumentContainsPicture`, `IdentityRecheckChanged`, `IdentityRecheckMissing`, `RootsChange`) | Computed synchronously from `current_doc` on `horizon-sync-pub` and compared with `state.roots_fp` | `sync_document_embeds` / `classify_document_event` in `pictures/mod.rs`; `transition()` in `state_machine.rs` | `roots_change_with_twenty_unchanged_pictures_loses_zero_dimensions_and_emits_zero_enrichment_revisions` |
//! | Completion event payload (`dims`, `identity`, `settled`) | Read from the same opened file handle verified against disk before returning; `token` gate runs first and `ProbeResultOk` is the sole writer of `Found` dims | `probe_asset_dimensions_at` in `probe.rs`; `resolve_and_encode_picture` in `encode.rs`; `transition_found` in `found.rs` | `served_bytes_newer_identity_emits_new_revision_ahead_of_picture_chunks`, `stale_in_flight_probe_is_discarded_and_reprobed_on_overwrite` |
//!
//! # Complete Transition Table
//!
//! Columns: `(Next state | Publish revision | Retry / next trigger)`.
//! Every completion event (`ProbeResult*` and `BytesRequest*`) is **guarded by token**:
//! if `token.seq() < state.seq()`, `token.identity() != state.current_identity()`,
//! `token.stream_epoch() != state.stream_epoch()`, or `state.current_roots_fp()` is
//! `Some(fp)` with `token.roots_fp() != fp`, `transition()` drops it with
//! `TransitionEffects::stale()`, unchanged state, and no revision. The cells below show
//! the behavior when the token is current.
//!
//! | State \ Event | `DocumentContainsPicture` | `IdentityRecheckSame` | `IdentityRecheckChanged` | `IdentityRecheckMissing` |
//! |---|---|---|---|---|
//! | `Absent(s)` | `Probing(s+1)` / no / `QueueProbe(tok)` | `Absent(s)` / no / next doc | `Probing(s+1)` / no / `ReprobeChanged(tok)` | `Temp(s+1, NotFound, None)` / no / timer `1s..16s` + doc + roots |
//! | `Probing(s)` | `Probing(s)` / no / in-flight probe | `Probing(s)` / no / in-flight probe | `Probing(s+1, 0)` / no / `ReprobeChanged(tok)` | `Temp(s+1, NotFound, None)` / no / timer `1s..16s` + doc + roots |
//! | `Found(s, F, d, fp, rc, rv)` | fp diff -> `Found(s+1, rv=Some)`/`ReprobeChanged(tok)`; `rv.is_some()` -> keep `Found(s)` (touch LRU); rc due -> `Found(s+1, rv=Some)`/`ReprobeChanged(tok)`; rc future -> `Found(s)`/`Schedule(rc)`; else `Found(s)` (touch LRU) / no / stat window or roots | `Found(s, F, d, fp, rc, rv)` (touch LRU) / no / `Schedule(rc)` or stat window or roots | unsettled -> `Found(s+1, F, d, fp, now+250ms, None)` / no / timer `250ms`; settled -> `Found(s+1, F, d, cur_fp, None, Some)` / no / `ReprobeChanged(tok)` | `Temp(s+1, NotFound, None)` / yes (`0x0`) / timer `1s..16s` + doc + roots |
//! | `PermanentFailure(s, k, id, fp)` | `id=Some` & fp diff -> `Perm(s+1)`/`ReprobeChanged(tok)`; else keep `s` / no / stat window (if `Some(id)`) or terminal (`InvalidAsset`) | keep `s` / no / stat window (if `Some(id)`) | unsettled -> `Temp(s+1, Unsettled)` / no / timer `250ms`; settled -> `Perm(s+1)` + `ReprobeChanged(tok)` / no / probe completion | `Temp(s+1, NotFound, None)` / no / timer `1s..16s` + doc + roots |
//! | `TemporaryFailure(s, k, id, fp, a, ra)` | fp diff -> `Probing(s+1, 0)`/`QueueProbe(tok)`; `NotAllowedYet` -> keep `s`; `NotFound` due -> `Probing(s+1)`/`QueueProbe(tok)`, future -> `Schedule(ra)`, capped & in_window -> `Probing(s+1)`/`QueueProbe(tok)`; `Partial/Unsettled` due -> `Probing(s+1)`/`QueueProbe(tok)`, future -> `Schedule(ra)` / no / timer or doc or roots | keep `s` / no / existing `ra` | unsettled -> `Temp(s+1, Unsettled)` / no / timer `250ms`; settled -> `Probing(s+1, 0)` + `ReprobeChanged(tok)` / no / probe completion | `Temp(s+1, NotFound, None)` / no / timer `1s..16s` + doc + roots |
//!
//! | State \ Event (all guarded by token) | `ProbeResultOk(tok, id, d)` | `ProbeResultNotAPicture(tok, k, id, settled)` | `ProbeResultTooLarge(tok, id, settled)` | `ProbeResultIoError(tok, k, id)` | `ProbeResultNotAllowed(tok)` |
//! |---|---|---|---|---|---|
//! | `Absent(s)` | `Found(s+1, id, d, rv=None)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(s+1, Unsettled)` / no / `250ms`; else `Perm(s+1, k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(s+1, Unsettled)` / no / `250ms`; else `Perm(s+1, TooLarge, id)` / no / stat + roots | `Temp(s+1, k, id)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` |
//! | `Probing(s)` | `Found(s+1, id, d, rv=None)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(s+1, Unsettled)` / no / `250ms..16s`; else `Perm(s+1, k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(s+1, Unsettled)` / no / `250ms..16s`; else `Perm(s+1, TooLarge, id)` / no / stat + roots | `Temp(s+1, k, id, a+1)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` |
//! | `Found(s, F, d0, fp, _, _)` | `Found(s', id, d, rv=None)` (`s'=s+1` if `id!=F` else `s`) / yes iff `d != d0` / stat + roots | `!settled` -> `Found(s+1, F, d0, fp, now+250ms, None)` / no / timer `250ms`; settled -> `Perm(s+1, k, id)` / yes (`0x0`) / stat (if `Some`) | `!settled` -> `Found(s+1, F, d0, fp, now+250ms, None)` / no / timer `250ms`; settled -> `Perm(s+1, TooLarge, id)` / yes (`0x0`) / stat + roots | `NotFound` -> `Temp(s+1, NotFound)` / yes (`0x0`) / timer `1s..16s`; `NotAllowedYet` -> `Temp(s+1, NotAllowedYet)` / yes (`0x0`) / `RootsChange`; `Unsettled` -> `Found(s+1, F, d0, fp, now+250ms, None)` / no / `250ms`; `PartialOrUnreadable` -> `Found(s+1, F, d0, fp, now+1s, None)` / no / `1s` | `Temp(s+1, NotAllowedYet, None)` / yes (`0x0`) / `RootsChange` |
//! | `PermanentFailure(s)` | `Found(s+1, id, d, rv=None)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(s+1, Unsettled)` / no / `250ms`; else `Perm(s+1, k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(s+1, Unsettled)` / no / `250ms`; else `Perm(s+1, TooLarge, id)` / no / stat + roots | `Temp(s+1, k, id, 1)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` |
//! | `TemporaryFailure(s)` | `Found(s+1, id, d, rv=None)` / yes / stat + roots | `!settled & id.is_some()` -> `Temp(s+1, Unsettled)` / no / `250ms..16s`; else `Perm(s+1, k, id)` / no / stat (if `Some`) | `!settled` -> `Temp(s+1, Unsettled)` / no / `250ms..16s`; else `Perm(s+1, TooLarge, id)` / no / stat + roots | `Temp(s+1, k, id, next_a)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` |
//!
//! | State \ Event | `BytesRequestOk(tok, id, d)` (guarded by token) | `BytesRequestDecodeFailure(tok, k, X, settled)` (guarded by token) | `BytesRequestIoError(tok, k, id)` (guarded by token) | `BytesRequestNotAllowed(tok)` (guarded by token) | `RootsChange(cur_fp)` | `Eviction` | `PanelClose` |
//! |---|---|---|---|---|---|---|---|
//! | `Absent(s)` | `Probing(s+1, 0)` / no / `ReprobeChanged(tok)` | `!settled` -> `Temp(s+1, Unsettled, X)` / no / `250ms`; settled -> `Perm(s+1, k, Some(X))` / no / stat + roots | `Temp(s+1, k, id, 1)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` | `Absent(s)` / no / next doc | `Absent(s+1)` / no / next doc | `Absent(s+1)` / no / none |
//! | `Probing(s)` | `Probing(s+1, 0)` / no / `ReprobeChanged(tok)` | `!settled` -> `Temp(s+1, Unsettled, X)` / no / `250ms..16s`; settled -> `Perm(s+1, k, Some(X))` / no / stat + roots | `Temp(s+1, k, id, a+1)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` | `Probing(s+1, 0)` / no / `QueueProbe(tok)` | `Absent(s+1)` / no / next doc | `Absent(s+1)` / no / none |
//! | `Found(s, F, d0, fp, rc, rv)` | `id == F` -> confirm `Found(s, F, d0, fp, rc, rv)` (touch LRU) / no / none; `id != F` -> `Found(s+1, F, d0, cur_fp, None, Some)` / no / `ReprobeChanged(tok)` | `X != F` or `!settled` -> keep `Found(s', F, d0, fp, now+250ms, rv')` / no / timer `250ms`; `X == F` & `settled` -> `Perm(s+1, k, Some(X))` / yes (`0x0`) / stat + roots | keep `Found(s', F, d0, fp, now+250ms, rv')` / no / timer `250ms` | keep `Found(s, F, d0, fp, now+250ms, rv)` / no / timer `250ms` (mismatched `tok.roots_fp` dropped as stale) | `cur_fp == fp` -> keep `s`; `cur_fp != fp` -> `Found(s+1, ..., cur_fp, None, Some)` + `ReprobeChanged(tok)` / no / probe | `Absent(s+1)` / no / carry-forward keeps stamp | `Absent(s+1)` / no / none |
//! | `PermanentFailure(s, k, id, fp)` | `Perm(s+1, k, id, cur_fp)` / no / `ReprobeChanged(tok)` | `!settled` -> `Temp(s+1, Unsettled, X)` / no / `250ms`; settled -> `Perm(s+1, k, Some(X))` / no / stat + roots | `Temp(s+1, k, id, 1)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` | `id.is_some()` & `cur_fp != fp` -> `Perm(s+1)` + `ReprobeChanged(tok)`; else keep `s` / no / probe or terminal | `Absent(s+1)` / no / next doc | `Absent(s+1)` / no / none |
//! | `TemporaryFailure(s, k, id, fp, a, ra)` | `Probing(s+1, 0)` / no / `ReprobeChanged(tok)` | `!settled` -> `Temp(s+1, Unsettled, X)` / no / `250ms..16s`; settled -> `Perm(s+1, k, Some(X))` / no / stat + roots | `Temp(s+1, k, id, next_a)` / no / timer backoff + doc + roots | `Temp(s+1, NotAllowedYet, None)` / no / `RootsChange` | `cur_fp == fp` -> keep `s`; `cur_fp != fp` -> `Probing(s+1, 0)` + `QueueProbe(tok)` / no / probe | `Absent(s+1)` / no / next doc | `Absent(s+1)` / no / none |

mod found;
mod non_found;

use std::time::Instant;

use self::found::{FoundCtx, transition_found};
use self::non_found::{NonFoundState, TempCtx, transition_non_found};

pub(crate) use super::types::{
    DIMENSION_PROBE_RETRY_BASE_INTERVAL, MAX_DIMENSION_PROBE_ATTEMPTS, MAX_IDENTITY_RECHECKS_PER_DOCUMENT,
    MAX_INLINE_REPROBES_PER_DOCUMENT, MAX_PROBED_DIMENSIONS_PER_PANEL, MAX_PROBED_DIMENSIONS_TOTAL,
    PICTURE_WRITE_SETTLE_WINDOW, PermanentProbeFailure, PictureEvent, PictureIdentity, PictureState, ProbeAction,
    StampResolution, TemporaryProbeFailure, TransitionEffects, is_within_settle_window, retry_backoff_interval,
    unsettled_backoff_interval,
};

/// Copyable revalidation marker stored on [`PictureState::Found`] while an asynchronous
/// or inline revalidation probe is in flight.
///
/// Constructor is private to this module so only [`transition`] can set it when handing
/// out a matching [`JobToken`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RevalidationToken(u64);

impl RevalidationToken {
    #[must_use]
    pub(super) const fn new(seq: u64) -> Self {
        Self(seq)
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn seq(self) -> u64 {
        self.0
    }
}

/// Non-cloneable token handed out by [`self`] when an asynchronous or deferred job
/// (probe or bytes encode/read) starts.
///
/// Captures `(identity, seq, roots_fp, stream_epoch)` at job start. Every completion
/// variant of [`PictureEvent`] requires ownership of a `JobToken`, making it structurally
/// impossible for any caller to construct a completion event without first obtaining a
/// token from the state machine or to forge a different `roots_fp` or `stream_epoch`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct JobToken {
    identity: Option<PictureIdentity>,
    seq: u64,
    roots_fp: u64,
    stream_epoch: u64,
}

impl JobToken {
    #[must_use]
    const fn new(identity: Option<PictureIdentity>, seq: u64, roots_fp: u64, stream_epoch: u64) -> Self {
        Self {
            identity,
            seq,
            roots_fp,
            stream_epoch,
        }
    }

    #[must_use]
    pub(crate) const fn seq(&self) -> u64 {
        self.seq
    }

    #[must_use]
    pub(crate) const fn identity(&self) -> Option<&PictureIdentity> {
        self.identity.as_ref()
    }

    #[must_use]
    pub(crate) const fn roots_fp(&self) -> u64 {
        self.roots_fp
    }

    #[must_use]
    pub(crate) const fn stream_epoch(&self) -> u64 {
        self.stream_epoch
    }
}

/// Issue a non-cloneable [`JobToken`] capturing `(current_identity, seq, roots_fp, stream_epoch)`
/// when an asynchronous bytes encode/read job starts.
#[must_use]
pub(crate) fn start_bytes_job(state: &PictureState, roots_fp: u64, stream_epoch: u64) -> JobToken {
    JobToken::new(state.current_identity().cloned(), state.seq(), roots_fp, stream_epoch)
}

/// Defer a `ReprobeChanged` inline-budget overflow onto the async worker queue.
///
/// Under the stale-while-revalidating invariant, [`PictureState::Found`] stays `Found`
/// with its existing stamp and `revalidating: Some(token)` and reuses `inline_token`
/// directly. Only non-`Found` states (which carry no stamp) transition into
/// [`PictureState::Probing`].
#[must_use]
pub(crate) fn defer_reprobe_to_async(state: &PictureState, inline_token: JobToken) -> (PictureState, JobToken) {
    if matches!(state, PictureState::Found { .. }) {
        return (state.clone(), inline_token);
    }
    let next_seq = state.seq().saturating_add(1);
    let roots_fp = inline_token.roots_fp();
    let stream_epoch = state.stream_epoch();
    (
        PictureState::Probing {
            seq: next_seq,
            attempts: 0,
            previous_identity: None,
            roots_fp,
            stream_epoch,
        },
        JobToken::new(None, next_seq, roots_fp, stream_epoch),
    )
}

/// Handle a full worker queue (or deferred immediate re-check) without ever clearing a
/// [`PictureState::Found`] stamp.
///
/// For `Found`, bumps `seq` (invalidating the unqueued token), clears `revalidating`, and
/// sets `recheck_after = Some(retry_at)` so the next scheduled tick retries without any
/// visible flip. For non-`Found` states (which carry no stamp), reverts to `Absent(seq+1)`.
#[must_use]
pub(crate) fn defer_retry_without_clearing_stamp(state: &PictureState, retry_at: Instant) -> PictureState {
    let next_seq = state.seq().saturating_add(1);
    match state {
        PictureState::Found {
            identity,
            dims,
            roots_fp,
            stream_epoch,
            ..
        } => PictureState::Found {
            seq: next_seq,
            identity: identity.clone(),
            dims: *dims,
            roots_fp: *roots_fp,
            stream_epoch: *stream_epoch,
            recheck_after: Some(retry_at),
            revalidating: None,
        },
        PictureState::Absent { .. }
        | PictureState::Probing { .. }
        | PictureState::PermanentFailure { .. }
        | PictureState::TemporaryFailure { .. } => PictureState::Absent {
            seq: next_seq,
            roots_fp: state.current_roots_fp(),
            stream_epoch: state.stream_epoch(),
        },
    }
}

/// Return whether `token` is still current for `state` (`token.seq() >= state.seq()`,
/// `token.identity() == state.current_identity()`, `token.stream_epoch() == state.stream_epoch()`,
/// and `token.roots_fp()` matches `state.current_roots_fp()` when known).
#[must_use]
pub(crate) fn is_token_current(state: &PictureState, token: &JobToken) -> bool {
    token.seq() >= state.seq()
        && token.identity() == state.current_identity()
        && token.stream_epoch() == state.stream_epoch()
        && state.current_roots_fp().is_none_or(|cur_fp| token.roots_fp() == cur_fp)
}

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

#[allow(clippy::too_many_arguments)]
pub(super) fn make_temporary(
    seq: u64,
    kind: TemporaryProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    stream_epoch: u64,
    attempts: u8,
    now: Instant,
    publish_revision: bool,
) -> (PictureState, TransitionEffects) {
    let retry_after = temporary_retry_after(kind, attempts, now);
    let action = retry_after.map_or(ProbeAction::None, ProbeAction::ScheduleRetryAt);
    (
        PictureState::TemporaryFailure {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
            attempts,
            retry_after,
        },
        TransitionEffects {
            publish_revision,
            action,
            touch_lru: false,
            stale: false,
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_permanent_or_unsettled(
    seq: u64,
    kind: PermanentProbeFailure,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    stream_epoch: u64,
    settled: bool,
    attempts: u8,
    now: Instant,
    publish_on_perm: bool,
) -> (PictureState, TransitionEffects) {
    if !settled && identity.is_some() {
        return make_temporary(
            seq,
            TemporaryProbeFailure::Unsettled,
            identity,
            roots_fp,
            stream_epoch,
            attempts.max(1),
            now,
            false,
        );
    }
    (
        PictureState::PermanentFailure {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
        },
        TransitionEffects {
            publish_revision: publish_on_perm,
            action: ProbeAction::None,
            touch_lru: false,
            stale: false,
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_found(
    seq: u64,
    identity: PictureIdentity,
    dims: [u32; 2],
    roots_fp: u64,
    stream_epoch: u64,
    recheck_after: Option<Instant>,
    revalidating: Option<RevalidationToken>,
    publish_revision: bool,
    action: ProbeAction,
    touch_lru: bool,
) -> (PictureState, TransitionEffects) {
    (
        PictureState::Found {
            seq,
            identity,
            dims,
            roots_fp,
            stream_epoch,
            recheck_after,
            revalidating,
        },
        TransitionEffects {
            publish_revision,
            action,
            touch_lru,
            stale: false,
        },
    )
}

pub(super) fn make_probing(
    seq: u64,
    attempts: u8,
    previous_identity: Option<PictureIdentity>,
    roots_fp: u64,
    stream_epoch: u64,
    action: ProbeAction,
) -> (PictureState, TransitionEffects) {
    (
        PictureState::Probing {
            seq,
            attempts,
            previous_identity,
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

pub(super) fn queue_probe_for(
    seq: u64,
    previous_identity: Option<PictureIdentity>,
    roots_fp: u64,
    stream_epoch: u64,
) -> ProbeAction {
    ProbeAction::QueueProbe {
        token: JobToken::new(None, seq, roots_fp, stream_epoch),
        previous_identity,
    }
}

pub(super) fn reprobe_changed_for(
    seq: u64,
    identity: Option<PictureIdentity>,
    roots_fp: u64,
    stream_epoch: u64,
) -> ProbeAction {
    ProbeAction::ReprobeChanged {
        token: JobToken::new(identity, seq, roots_fp, stream_epoch),
    }
}

/// Single pure state transition function `(state, event) -> (next_state, effects)`.
///
/// Exhaustive over every `(PictureState, PictureEvent)` pair with zero wildcard arms.
/// Drops any completion event whose [`JobToken`] is stale (`token.seq() < state.seq()`,
/// `token.identity() != state.current_identity()`, `token.stream_epoch() !=
/// state.stream_epoch()`, or `token.roots_fp()` does not match `state.current_roots_fp()`)
/// with [`TransitionEffects::stale`] and no state change or revision.
#[must_use]
pub(crate) fn transition(state: PictureState, event: PictureEvent) -> (PictureState, TransitionEffects) {
    if let Some(token) = event.completion_token()
        && !is_token_current(&state, token)
    {
        return (state, TransitionEffects::stale());
    }
    match state {
        PictureState::Found {
            seq,
            identity,
            dims,
            roots_fp,
            stream_epoch,
            recheck_after,
            revalidating,
        } => transition_found(
            FoundCtx {
                seq,
                identity,
                dims,
                roots_fp,
                stream_epoch,
                recheck_after,
                revalidating,
            },
            event,
        ),
        PictureState::Absent {
            seq,
            roots_fp,
            stream_epoch,
        } => transition_non_found(
            NonFoundState::Absent {
                seq,
                roots_fp,
                stream_epoch,
            },
            event,
        ),
        PictureState::Probing {
            seq,
            attempts,
            previous_identity,
            roots_fp,
            stream_epoch,
        } => transition_non_found(
            NonFoundState::Probing {
                seq,
                attempts,
                previous_identity,
                roots_fp,
                stream_epoch,
            },
            event,
        ),
        PictureState::PermanentFailure {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
        } => transition_non_found(
            NonFoundState::Permanent {
                seq,
                kind,
                identity,
                roots_fp,
                stream_epoch,
            },
            event,
        ),
        PictureState::TemporaryFailure {
            seq,
            kind,
            identity,
            roots_fp,
            stream_epoch,
            attempts,
            retry_after,
        } => transition_non_found(
            NonFoundState::Temporary(TempCtx {
                seq,
                kind,
                identity,
                roots_fp,
                stream_epoch,
                attempts,
                retry_after,
            }),
            event,
        ),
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

    const TEST_EPOCH: u64 = 7;

    fn sample_states(id_a: &PictureIdentity, fp1: u64, now: Instant) -> Vec<(&'static str, PictureState)> {
        vec![
            (
                "Absent",
                PictureState::Absent {
                    seq: 10,
                    roots_fp: Some(fp1),
                    stream_epoch: TEST_EPOCH,
                },
            ),
            (
                "Probing",
                PictureState::Probing {
                    seq: 10,
                    attempts: 1,
                    previous_identity: Some(id_a.clone()),
                    roots_fp: fp1,
                    stream_epoch: TEST_EPOCH,
                },
            ),
            (
                "Found",
                PictureState::Found {
                    seq: 10,
                    identity: id_a.clone(),
                    dims: [800, 600],
                    roots_fp: fp1,
                    stream_epoch: TEST_EPOCH,
                    recheck_after: None,
                    revalidating: None,
                },
            ),
            (
                "PermanentFailure",
                PictureState::PermanentFailure {
                    seq: 10,
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: Some(id_a.clone()),
                    roots_fp: fp1,
                    stream_epoch: TEST_EPOCH,
                },
            ),
            (
                "TemporaryFailure",
                PictureState::TemporaryFailure {
                    seq: 10,
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    identity: Some(id_a.clone()),
                    roots_fp: fp1,
                    stream_epoch: TEST_EPOCH,
                    attempts: 1,
                    retry_after: Some(now + Duration::from_secs(1)),
                },
            ),
        ]
    }

    fn sample_bytes_and_lifecycle_events(
        state: &PictureState,
        id_b: &PictureIdentity,
        fp1: u64,
        fp2: u64,
        now: Instant,
    ) -> Vec<(&'static str, PictureEvent)> {
        let tok = || start_bytes_job(state, fp1, TEST_EPOCH);
        vec![
            (
                "BytesRequestOk",
                PictureEvent::BytesRequestOk {
                    token: tok(),
                    dims: [1024, 768],
                    identity: id_b.clone(),
                    now,
                },
            ),
            (
                "BytesRequestDecodeFailure(diff_id,settled)",
                PictureEvent::BytesRequestDecodeFailure {
                    token: tok(),
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: id_b.clone(),
                    settled: true,
                    now,
                },
            ),
            (
                "BytesRequestIoError",
                PictureEvent::BytesRequestIoError {
                    token: tok(),
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    identity: Some(id_b.clone()),
                    now,
                },
            ),
            (
                "BytesRequestNotAllowed(same_fp)",
                PictureEvent::BytesRequestNotAllowed { token: tok(), now },
            ),
            ("RootsChange(new_fp)", PictureEvent::RootsChange { roots_fp: fp2, now }),
            ("Eviction", PictureEvent::Eviction),
            ("PanelClose", PictureEvent::PanelClose),
        ]
    }

    fn sample_events(
        state: &PictureState,
        id_b: &PictureIdentity,
        fp1: u64,
        fp2: u64,
        now: Instant,
    ) -> Vec<(&'static str, PictureEvent)> {
        let tok = || start_bytes_job(state, fp1, TEST_EPOCH);
        let mut events = vec![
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
                    token: tok(),
                    dims: [1024, 768],
                    identity: id_b.clone(),
                    now,
                },
            ),
            (
                "ProbeResultNotAPicture(settled)",
                PictureEvent::ProbeResultNotAPicture {
                    token: tok(),
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: Some(id_b.clone()),
                    settled: true,
                    now,
                },
            ),
            (
                "ProbeResultTooLarge(settled)",
                PictureEvent::ProbeResultTooLarge {
                    token: tok(),
                    identity: Some(id_b.clone()),
                    settled: true,
                    now,
                },
            ),
            (
                "ProbeResultIoError",
                PictureEvent::ProbeResultIoError {
                    token: tok(),
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    identity: Some(id_b.clone()),
                    now,
                },
            ),
            (
                "ProbeResultNotAllowed",
                PictureEvent::ProbeResultNotAllowed { token: tok(), now },
            ),
        ];
        events.extend(sample_bytes_and_lifecycle_events(state, id_b, fp1, fp2, now));
        events
    }

    fn assert_found_probe_failure_cell(e_name: &str, next: &PictureState, eff: &TransitionEffects) {
        assert!(eff.publish_revision);
        match e_name {
            "IdentityRecheckMissing" => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::NotFound,
                        ..
                    }
                ));
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            "ProbeResultNotAPicture(settled)" => assert!(matches!(
                next,
                PictureState::PermanentFailure {
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: Some(_),
                    ..
                }
            )),
            "ProbeResultTooLarge(settled)" => assert!(matches!(
                next,
                PictureState::PermanentFailure {
                    kind: PermanentProbeFailure::TooLarge,
                    identity: Some(_),
                    ..
                }
            )),
            "ProbeResultNotAllowed" => assert!(matches!(
                next,
                PictureState::TemporaryFailure {
                    kind: TemporaryProbeFailure::NotAllowedYet,
                    ..
                }
            )),
            other => panic!("unexpected Found failure cell: {other}"),
        }
    }

    fn assert_found_cell(e_name: &str, next: &PictureState, eff: &TransitionEffects, id_a: &PictureIdentity) {
        match e_name {
            "BytesRequestOk" => {
                assert!(matches!(
                    next,
                    PictureState::Found {
                        seq: 11,
                        identity,
                        dims: [800, 600],
                        recheck_after: None,
                        revalidating: Some(rv),
                        ..
                    } if identity == id_a && rv.seq() == 11
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ReprobeChanged { .. }));
            }
            "BytesRequestDecodeFailure(diff_id,settled)"
            | "BytesRequestIoError"
            | "BytesRequestNotAllowed(same_fp)"
            | "ProbeResultIoError" => {
                assert!(matches!(
                    next,
                    PictureState::Found {
                        identity,
                        dims: [800, 600],
                        recheck_after: Some(_),
                        revalidating: None,
                        ..
                    } if identity == id_a
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            "RootsChange(new_fp)" | "IdentityRecheckChanged(settled)" => {
                assert!(matches!(
                    next,
                    PictureState::Found {
                        seq: 11,
                        dims: [800, 600],
                        revalidating: Some(rv),
                        ..
                    } if rv.seq() == 11
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ReprobeChanged { .. }));
            }
            "DocumentContainsPicture" | "IdentityRecheckSame" => {
                assert!(matches!(
                    next,
                    PictureState::Found {
                        seq: 10,
                        recheck_after: None,
                        revalidating: None,
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
                assert!(eff.touch_lru);
            }
            _ => assert_found_probe_failure_cell(e_name, next, eff),
        }
    }

    fn assert_non_found_failure_cell(e_name: &str, next: &PictureState, eff: &TransitionEffects) {
        assert!(!eff.publish_revision);
        match e_name {
            "IdentityRecheckMissing" => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::NotFound,
                        ..
                    }
                ));
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            "ProbeResultNotAPicture(settled)" | "BytesRequestDecodeFailure(diff_id,settled)" => assert!(matches!(
                next,
                PictureState::PermanentFailure {
                    kind: PermanentProbeFailure::NotAnImage,
                    identity: Some(_),
                    ..
                }
            )),
            "ProbeResultTooLarge(settled)" => assert!(matches!(
                next,
                PictureState::PermanentFailure {
                    kind: PermanentProbeFailure::TooLarge,
                    identity: Some(_),
                    ..
                }
            )),
            "ProbeResultIoError" | "BytesRequestIoError" => {
                assert!(matches!(
                    next,
                    PictureState::TemporaryFailure {
                        kind: TemporaryProbeFailure::PartialOrUnreadable,
                        retry_after: Some(_),
                        ..
                    }
                ));
                assert!(matches!(eff.action, ProbeAction::ScheduleRetryAt(_)));
            }
            "ProbeResultNotAllowed" | "BytesRequestNotAllowed(same_fp)" => assert!(matches!(
                next,
                PictureState::TemporaryFailure {
                    kind: TemporaryProbeFailure::NotAllowedYet,
                    retry_after: None,
                    ..
                }
            )),
            other => panic!("unexpected non-Found failure cell: {other}"),
        }
    }

    fn assert_non_found_cell(s_name: &str, e_name: &str, next: &PictureState, eff: &TransitionEffects, now: Instant) {
        match (s_name, e_name) {
            ("Absent", "DocumentContainsPicture") | ("Probing" | "TemporaryFailure", "RootsChange(new_fp)") => {
                assert!(matches!(
                    next,
                    PictureState::Probing {
                        seq: 11,
                        attempts: 0,
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::QueueProbe { .. }));
            }
            ("Absent", "IdentityRecheckSame") => {
                assert!(matches!(next, PictureState::Absent { seq: 10, .. }));
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::None);
            }
            ("Absent", "RootsChange(new_fp)") => {
                assert!(matches!(next, PictureState::Absent { seq: 10, .. }));
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::None);
            }
            ("Absent" | "Probing" | "TemporaryFailure", "IdentityRecheckChanged(settled)" | "BytesRequestOk") => {
                assert!(matches!(
                    next,
                    PictureState::Probing {
                        seq: 11,
                        attempts: 0,
                        ..
                    }
                ));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ReprobeChanged { .. }));
            }
            ("PermanentFailure", "IdentityRecheckChanged(settled)" | "RootsChange(new_fp)" | "BytesRequestOk") => {
                assert!(matches!(next, PictureState::PermanentFailure { seq: 11, .. }));
                assert!(!eff.publish_revision);
                assert!(matches!(eff.action, ProbeAction::ReprobeChanged { .. }));
            }
            ("PermanentFailure", "DocumentContainsPicture" | "IdentityRecheckSame") => {
                assert!(matches!(next, PictureState::PermanentFailure { seq: 10, .. }));
                assert!(!eff.publish_revision);
                assert_eq!(eff.action, ProbeAction::None);
            }
            ("TemporaryFailure", "DocumentContainsPicture" | "IdentityRecheckSame") => {
                assert!(matches!(next, PictureState::TemporaryFailure { seq: 10, .. }));
                assert_eq!(eff.action, ProbeAction::ScheduleRetryAt(now + Duration::from_secs(1)));
            }
            ("Probing", "DocumentContainsPicture" | "IdentityRecheckSame") => {
                assert!(matches!(next, PictureState::Probing { seq: 10, .. }));
                assert_eq!(eff.action, ProbeAction::None);
            }
            _ => assert_non_found_failure_cell(e_name, next, eff),
        }
    }

    fn assert_rule_f_stale_token_edges(
        found_a: &PictureState,
        id_a: &PictureIdentity,
        id_b: &PictureIdentity,
        fp1: u64,
        now: Instant,
    ) {
        let lower_seq_tok = JobToken::new(Some(id_a.clone()), 9, fp1, TEST_EPOCH);
        let (unchanged_seq, eff_stale_seq) = transition(
            found_a.clone(),
            PictureEvent::BytesRequestOk {
                token: lower_seq_tok,
                dims: [320, 200],
                identity: id_b.clone(),
                now,
            },
        );
        assert_eq!(&unchanged_seq, found_a);
        assert_eq!(eff_stale_seq, TransitionEffects::stale());

        let wrong_id_tok = JobToken::new(Some(id_b.clone()), 10, fp1, TEST_EPOCH);
        let (unchanged_id, eff_stale_id) = transition(
            found_a.clone(),
            PictureEvent::ProbeResultOk {
                token: wrong_id_tok,
                dims: [320, 200],
                identity: id_b.clone(),
                now,
            },
        );
        assert_eq!(&unchanged_id, found_a);
        assert_eq!(eff_stale_id, TransitionEffects::stale());

        // Rule (f)/(g)(3): older-revision roots_fp in BytesRequestNotAllowed or ProbeResultNotAllowed is stale.
        let old_roots_tok = start_bytes_job(found_a, fp1.wrapping_add(99), TEST_EPOCH);
        let (unchanged_roots, eff_stale_roots) = transition(
            found_a.clone(),
            PictureEvent::BytesRequestNotAllowed {
                token: old_roots_tok,
                now,
            },
        );
        assert_eq!(&unchanged_roots, found_a);
        assert_eq!(eff_stale_roots, TransitionEffects::stale());

        let old_roots_probe_tok = start_bytes_job(found_a, fp1.wrapping_add(99), TEST_EPOCH);
        let (unchanged_probe_roots, eff_stale_probe_roots) = transition(
            found_a.clone(),
            PictureEvent::ProbeResultNotAllowed {
                token: old_roots_probe_tok,
                now,
            },
        );
        assert_eq!(&unchanged_probe_roots, found_a);
        assert_eq!(eff_stale_probe_roots, TransitionEffects::stale());

        // Rule (f): older stream_epoch in completion token is stale.
        let old_epoch_tok = start_bytes_job(found_a, fp1, TEST_EPOCH - 1);
        let (unchanged_epoch, eff_stale_epoch) = transition(
            found_a.clone(),
            PictureEvent::ProbeResultNotAllowed {
                token: old_epoch_tok,
                now,
            },
        );
        assert_eq!(&unchanged_epoch, found_a);
        assert_eq!(eff_stale_epoch, TransitionEffects::stale());
    }

    fn assert_rule_c_d_and_f_edges(id_a: &PictureIdentity, id_b: &PictureIdentity, fp1: u64, now: Instant) {
        let found_a = PictureState::Found {
            seq: 10,
            identity: id_a.clone(),
            dims: [800, 600],
            roots_fp: fp1,
            stream_epoch: TEST_EPOCH,
            recheck_after: None,
            revalidating: None,
        };
        // Rule (c): BytesRequestOk for same identity confirms without changing dims or seq.
        let (confirmed, eff_confirm) = transition(
            found_a.clone(),
            PictureEvent::BytesRequestOk {
                token: start_bytes_job(&found_a, fp1, TEST_EPOCH),
                dims: [999, 999],
                identity: id_a.clone(),
                now,
            },
        );
        assert_eq!(confirmed, found_a);
        assert!(!eff_confirm.publish_revision);
        assert!(!eff_confirm.stale);
        assert_eq!(eff_confirm.action, ProbeAction::None);
        assert!(eff_confirm.touch_lru);

        // Rule (c): settled same-identity decode failure transitions to PermanentFailure bound to id_a.
        let (perm_same, eff_same) = transition(
            found_a.clone(),
            PictureEvent::BytesRequestDecodeFailure {
                token: start_bytes_job(&found_a, fp1, TEST_EPOCH),
                kind: PermanentProbeFailure::NotAnImage,
                identity: id_a.clone(),
                settled: true,
                now,
            },
        );
        assert_eq!(
            perm_same,
            PictureState::PermanentFailure {
                seq: 11,
                kind: PermanentProbeFailure::NotAnImage,
                identity: Some(id_a.clone()),
                roots_fp: fp1,
                stream_epoch: TEST_EPOCH,
            }
        );
        assert!(eff_same.publish_revision);

        // Rule (d): unsettled file never produces PermanentFailure and keeps previous Found stamp.
        let (unsettled_found, eff_unsettled) = transition(
            found_a.clone(),
            PictureEvent::BytesRequestDecodeFailure {
                token: start_bytes_job(&found_a, fp1, TEST_EPOCH),
                kind: PermanentProbeFailure::NotAnImage,
                identity: id_a.clone(),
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

        let absent = PictureState::Absent {
            seq: 10,
            roots_fp: Some(fp1),
            stream_epoch: TEST_EPOCH,
        };
        let (unsettled_absent, eff_unsettled_absent) = transition(
            absent.clone(),
            PictureEvent::ProbeResultNotAPicture {
                token: start_bytes_job(&absent, fp1, TEST_EPOCH),
                kind: PermanentProbeFailure::NotAnImage,
                identity: Some(id_b.clone()),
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

        assert_rule_f_stale_token_edges(&found_a, id_a, id_b, fp1, now);
        assert_rule_g_stale_while_revalidating_edges(&found_a, fp1, now);
    }

    fn assert_rule_g_stale_while_revalidating_edges(found_a: &PictureState, fp1: u64, now: Instant) {
        // Rule (g): stale while revalidating: RootsChange keeps Found with revalidating flag,
        // defer_reprobe_to_async keeps Found (never Probing), and queue-full retry keeps Found.
        let (reval_state, reval_eff) =
            transition(found_a.clone(), PictureEvent::RootsChange { roots_fp: fp1 + 1, now });
        assert!(matches!(
            reval_state,
            PictureState::Found {
                seq: 11,
                dims: [800, 600],
                revalidating: Some(rv),
                ..
            } if rv.seq() == 11
        ));
        assert!(!reval_eff.publish_revision);
        let ProbeAction::ReprobeChanged { token: inline_tok } = reval_eff.action else {
            panic!("expected ReprobeChanged");
        };
        let (deferred, async_tok) = defer_reprobe_to_async(&reval_state, inline_tok);
        assert_eq!(deferred, reval_state);
        assert!(is_token_current(&deferred, &async_tok));
        let queued_retry = defer_retry_without_clearing_stamp(&deferred, now + DIMENSION_PROBE_RETRY_BASE_INTERVAL);
        assert!(matches!(
            queued_retry,
            PictureState::Found {
                seq: 12,
                dims: [800, 600],
                recheck_after: Some(_),
                revalidating: None,
                ..
            }
        ));
        assert!(!is_token_current(&queued_retry, &async_tok));

        // Positive knowledge (a): ProbeResultIoError(NotFound) clears Found.
        let (missing_next, missing_eff) = transition(
            found_a.clone(),
            PictureEvent::ProbeResultIoError {
                token: start_bytes_job(found_a, fp1, TEST_EPOCH),
                kind: TemporaryProbeFailure::NotFound,
                identity: None,
                now,
            },
        );
        assert!(matches!(
            missing_next,
            PictureState::TemporaryFailure {
                kind: TemporaryProbeFailure::NotFound,
                ..
            }
        ));
        assert!(missing_eff.publish_revision);
    }

    #[test]
    fn transition_table_covers_every_state_and_event_cell() {
        let now = Instant::now();
        let id_a = id("a.png", 100);
        let id_b = id("a.png", 200);
        let fp1 = 11_u64;
        let fp2 = 22_u64;

        let states = sample_states(&id_a, fp1, now);
        assert_eq!(states.len(), 5);

        let mut checked = 0usize;
        let mut completion_events_checked = 0usize;
        for (s_name, state) in &states {
            let events = sample_events(state, &id_b, fp1, fp2, now);
            assert_eq!(events.len(), 16);
            for (e_name, event) in events {
                let is_completion = event.completion_token().is_some();
                let (next, eff) = transition(state.clone(), event);
                checked += 1;
                assert!(!eff.stale, "current token for ({s_name}, {e_name}) must not be stale");
                assert!(
                    next.seq() >= state.seq(),
                    "seq must be monotonic for ({s_name}, {e_name})"
                );

                if is_completion {
                    completion_events_checked += 1;
                }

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

                match e_name {
                    "Eviction" => {
                        assert!(matches!(
                            next,
                            PictureState::Absent {
                                seq: 11,
                                roots_fp: Some(fp),
                                stream_epoch: TEST_EPOCH,
                            } if fp == fp1
                        ));
                        assert!(!eff.publish_revision);
                        assert_eq!(eff.action, ProbeAction::None);
                    }
                    "PanelClose" => {
                        assert_eq!(
                            next,
                            PictureState::Absent {
                                seq: 11,
                                roots_fp: None,
                                stream_epoch: 0,
                            }
                        );
                        assert!(!eff.publish_revision);
                        assert_eq!(eff.action, ProbeAction::None);
                    }
                    "ProbeResultOk" => {
                        assert_eq!(
                            next,
                            PictureState::Found {
                                seq: 11,
                                identity: id_b.clone(),
                                dims: [1024, 768],
                                roots_fp: fp1,
                                stream_epoch: TEST_EPOCH,
                                recheck_after: None,
                                revalidating: None,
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
        assert_eq!(completion_events_checked, 5 * 9);
        assert_rule_c_d_and_f_edges(&id_a, &id_b, fp1, now);
    }
}
