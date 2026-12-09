//! Off-UI-thread dimension probing, confined identity checks, and single-map LRU
//! probe state store for `conversation-pictures-v1`.
//!
//! All state transitions are governed by [`super::state_machine::transition`]; see
//! [`super::state_machine`] for the complete transition table, invariants, and
//! liveness bound.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::time::{Instant, SystemTime};

use horizon_conversation::AssetRef;

use super::state_machine::{
    JobToken, MAX_PROBED_DIMENSIONS_PER_PANEL, MAX_PROBED_DIMENSIONS_TOTAL, PermanentProbeFailure, PictureEvent,
    PictureIdentity, PictureState, StampResolution, TemporaryProbeFailure, TransitionEffects, defer_reprobe_to_async,
    defer_retry_without_clearing_stamp, is_token_current, is_within_settle_window, start_bytes_job, transition,
};
use crate::conversation_assets::{AssetResolveError, ConversationAssetRoots, open_resolved_asset};
use crate::picture::{PictureError, probe_dimensions_from_opened_file};

/// Leading bytes inspected to distinguish a non-image file from a partial image write.
const HEADER_SNIFF_BYTES: usize = 16;

/// Result of a cheap metadata `stat` check against a resident [`PictureIdentity`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdentityStatResult {
    Same,
    Changed,
    Missing,
}

/// Cheap metadata `stat` check against an already-verified canonical path on a worker thread.
///
/// Never called on the UI thread.
#[must_use]
pub(crate) fn stat_identity_on_disk(identity: &PictureIdentity) -> IdentityStatResult {
    let Ok(meta) = std::fs::metadata(&identity.canonical_path) else {
        return IdentityStatResult::Missing;
    };
    if !meta.file_type().is_file() {
        return IdentityStatResult::Missing;
    }
    if meta.len() == identity.byte_len && meta.modified().ok() == identity.modified {
        IdentityStatResult::Same
    } else {
        IdentityStatResult::Changed
    }
}

/// Convenience boolean wrapper around [`stat_identity_on_disk`].
#[must_use]
pub(crate) fn identity_matches_disk(identity: &PictureIdentity) -> bool {
    stat_identity_on_disk(identity) == IdentityStatResult::Same
}

/// Typed outcome of one off-UI-thread dimension probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    Found {
        dims: [u32; 2],
        file_identity: PictureIdentity,
    },
    Permanent {
        kind: PermanentProbeFailure,
        file_identity: Option<PictureIdentity>,
        settled: bool,
    },
    Temporary {
        kind: TemporaryProbeFailure,
        file_identity: Option<PictureIdentity>,
    },
}

impl ProbeOutcome {
    /// Convert a completed probe outcome into the corresponding [`PictureEvent`],
    /// consuming the [`JobToken`] captured when the probe started.
    #[must_use]
    pub(crate) fn into_event(self, token: JobToken, now: Instant) -> PictureEvent {
        match self {
            Self::Found { dims, file_identity } => PictureEvent::ProbeResultOk {
                token,
                dims,
                identity: file_identity,
                now,
            },
            Self::Permanent {
                kind: PermanentProbeFailure::TooLarge,
                file_identity,
                settled,
            } => PictureEvent::ProbeResultTooLarge {
                token,
                identity: file_identity,
                settled,
                now,
            },
            Self::Permanent {
                kind: kind @ (PermanentProbeFailure::NotAnImage | PermanentProbeFailure::InvalidAsset),
                file_identity,
                settled,
            } => PictureEvent::ProbeResultNotAPicture {
                token,
                kind,
                identity: file_identity,
                settled,
                now,
            },
            Self::Temporary {
                kind: TemporaryProbeFailure::NotAllowedYet,
                ..
            } => PictureEvent::ProbeResultNotAllowed { token, now },
            Self::Temporary {
                kind:
                    kind @ (TemporaryProbeFailure::NotFound
                    | TemporaryProbeFailure::PartialOrUnreadable
                    | TemporaryProbeFailure::Unsettled),
                file_identity,
            } => PictureEvent::ProbeResultIoError {
                token,
                kind,
                identity: file_identity,
                now,
            },
        }
    }
}

#[derive(Clone, Debug)]
struct ProbeCacheEntry {
    state: PictureState,
    last_used: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct PanelPictureContext {
    roots_fp: Option<u64>,
    stream_epoch: u64,
}

/// Compute a compact 64-bit fingerprint of `roots` so catalog or document root changes
/// (such as newly attached files or `agent_sent_files`) invalidate `NotAllowedYet` entries
/// and trigger identity re-checks on root changes.
#[must_use]
pub(crate) fn roots_fingerprint(roots: &ConversationAssetRoots) -> u64 {
    let mut h = DefaultHasher::new();
    roots.panel_cwd.hash(&mut h);
    roots.attached_files.hash(&mut h);
    roots.agent_output_dirs.hash(&mut h);
    roots.agent_sent_files.hash(&mut h);
    roots.max_bytes.hash(&mut h);
    h.finish()
}

/// Single bounded LRU state store keyed by `(panel_id, AssetRef)`.
///
/// Enforces per-panel ([`MAX_PROBED_DIMENSIONS_PER_PANEL`]) and global
/// ([`MAX_PROBED_DIMENSIONS_TOTAL`]) caps with true LRU eviction (preferring non-`Probing`
/// entries) and hit-recency refresh. All state transitions flow through
/// [`super::state_machine::transition`].
pub(crate) struct ProbeCache {
    entries: HashMap<(String, AssetRef), ProbeCacheEntry>,
    panel_counts: HashMap<String, usize>,
    panel_context: HashMap<String, PanelPictureContext>,
    recheck_cursors: HashMap<String, usize>,
    access_seq: u64,
    eviction_floor_seq: u64,
    max_per_panel: usize,
    max_total: usize,
}

impl Default for ProbeCache {
    fn default() -> Self {
        Self::with_limits(MAX_PROBED_DIMENSIONS_PER_PANEL, MAX_PROBED_DIMENSIONS_TOTAL)
    }
}

impl ProbeCache {
    #[must_use]
    pub(crate) fn with_limits(max_per_panel: usize, max_total: usize) -> Self {
        Self {
            entries: HashMap::new(),
            panel_counts: HashMap::new(),
            panel_context: HashMap::new(),
            recheck_cursors: HashMap::new(),
            access_seq: 0,
            eviction_floor_seq: 0,
            max_per_panel,
            max_total,
        }
    }

    /// Record the current `roots_fp` for `panel_id` so even `Absent` (evicted) keys reject
    /// stale policy completions computed against an older revision's roots.
    pub(crate) fn set_panel_roots_fp(&mut self, panel_id: &str, roots_fp: u64) {
        self.panel_context.entry(panel_id.to_owned()).or_default().roots_fp = Some(roots_fp);
    }

    /// Synchronize the active `stream_epoch` for `panel_id`.
    ///
    /// Returns `true` when `panel_id` rotated from a different non-zero epoch, in which case
    /// all resident states for that panel advance their `stream_epoch` and `seq` (dropping
    /// in-flight `Probing` entries and clearing `revalidating` flags) so any completion from
    /// the old epoch is structurally rejected by `is_token_current`.
    pub(crate) fn set_panel_epoch(&mut self, panel_id: &str, stream_epoch: u64) -> bool {
        let prev = self.panel_context.get(panel_id).copied();
        if let Some(ctx) = prev
            && ctx.stream_epoch == stream_epoch
        {
            return false;
        }
        let rotated = prev.is_some_and(|ctx| ctx.stream_epoch != 0 && ctx.stream_epoch != stream_epoch);
        self.panel_context.insert(
            panel_id.to_owned(),
            PanelPictureContext {
                roots_fp: if rotated { None } else { prev.and_then(|c| c.roots_fp) },
                stream_epoch,
            },
        );
        if !rotated {
            return false;
        }
        let mut max_seq = self.eviction_floor_seq;
        let mut removed_count = 0usize;
        self.entries.retain(|(pid, _), entry| {
            if pid != panel_id {
                return true;
            }
            let next_seq = entry.state.seq().saturating_add(1);
            max_seq = max_seq.max(next_seq);
            match &mut entry.state {
                PictureState::Absent { .. } | PictureState::Probing { .. } => {
                    removed_count = removed_count.saturating_add(1);
                    false
                }
                PictureState::Found {
                    seq,
                    stream_epoch: ep,
                    revalidating,
                    ..
                } => {
                    *seq = next_seq;
                    *ep = stream_epoch;
                    *revalidating = None;
                    true
                }
                PictureState::PermanentFailure {
                    seq, stream_epoch: ep, ..
                }
                | PictureState::TemporaryFailure {
                    seq, stream_epoch: ep, ..
                } => {
                    *seq = next_seq;
                    *ep = stream_epoch;
                    true
                }
            }
        });
        if removed_count > 0
            && let Some(count) = self.panel_counts.get_mut(panel_id)
        {
            *count = count.saturating_sub(removed_count);
            if *count == 0 {
                self.panel_counts.remove(panel_id);
            }
        }
        self.eviction_floor_seq = max_seq.max(self.eviction_floor_seq.saturating_add(1));
        true
    }

    /// Return the currently recorded `roots_fp` for `panel_id`, if set.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn panel_roots_fp(&self, panel_id: &str) -> Option<u64> {
        self.panel_context.get(panel_id).and_then(|ctx| ctx.roots_fp)
    }

    /// Return the currently recorded `stream_epoch` for `panel_id` (`0` if unset).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn panel_epoch(&self, panel_id: &str) -> u64 {
        self.panel_context.get(panel_id).map_or(0, |ctx| ctx.stream_epoch)
    }

    fn next_access_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.saturating_add(1);
        self.access_seq
    }

    fn evict_key(&mut self, key: &(String, AssetRef)) {
        if let Some(removed) = self.entries.remove(key) {
            let (next, _) = transition(removed.state, PictureEvent::Eviction);
            debug_assert!(matches!(next, PictureState::Absent { .. }));
            self.eviction_floor_seq = self.eviction_floor_seq.max(next.seq());
            if let Some(count) = self.panel_counts.get_mut(&key.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.panel_counts.remove(&key.0);
                }
            }
        }
    }

    fn evict_lru_for_panel(&mut self, panel_id: &str) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter(|((pid, _), entry)| pid == panel_id && !entry.state.is_in_flight())
            .min_by_key(|(_, entry)| entry.last_used)
            .or_else(|| {
                self.entries
                    .iter()
                    .filter(|((pid, _), _)| pid == panel_id)
                    .min_by_key(|(_, entry)| entry.last_used)
            })
            .map(|(k, _)| k.clone());
        let Some(oldest) = oldest else {
            return false;
        };
        self.evict_key(&oldest);
        true
    }

    fn evict_lru_global(&mut self) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry.state.is_in_flight())
            .min_by_key(|(_, entry)| entry.last_used)
            .or_else(|| self.entries.iter().min_by_key(|(_, entry)| entry.last_used))
            .map(|(k, _)| k.clone());
        let Some(oldest) = oldest else {
            return false;
        };
        self.evict_key(&oldest);
        true
    }

    fn upsert_entry(&mut self, key: (String, AssetRef), state: PictureState) {
        if matches!(state, PictureState::Absent { .. }) {
            self.eviction_floor_seq = self.eviction_floor_seq.max(state.seq());
            self.evict_key(&key);
            return;
        }
        if self.max_per_panel == 0 || self.max_total == 0 {
            self.eviction_floor_seq = self.eviction_floor_seq.max(state.seq().saturating_add(1));
            return;
        }
        let last_used = self.next_access_seq();
        if let Some(slot) = self.entries.get_mut(&key) {
            slot.state = state;
            slot.last_used = last_used;
            return;
        }
        while self.panel_counts.get(&key.0).copied().unwrap_or(0) >= self.max_per_panel {
            if !self.evict_lru_for_panel(&key.0) {
                break;
            }
        }
        while self.entries.len() >= self.max_total {
            if !self.evict_lru_global() {
                break;
            }
        }
        let count = self.panel_counts.entry(key.0.clone()).or_insert(0);
        *count = count.saturating_add(1);
        self.entries.insert(key, ProbeCacheEntry { state, last_used });
    }

    /// Apply one [`PictureEvent`] to `(panel_id, asset)` through [`transition`], storing
    /// the resulting [`PictureState`] under LRU bounds and returning `(next_state, effects)`.
    pub(crate) fn apply(&mut self, key: (String, AssetRef), event: PictureEvent) -> (PictureState, TransitionEffects) {
        if let PictureEvent::DocumentContainsPicture { roots_fp, .. } | PictureEvent::RootsChange { roots_fp, .. } =
            &event
        {
            self.set_panel_roots_fp(&key.0, *roots_fp);
        }
        let prev = self.state(&key.0, &key.1);
        let (next, effects) = transition(prev, event);
        if effects.stale {
            return (next, effects);
        }
        if matches!(next, PictureState::Absent { .. }) {
            self.eviction_floor_seq = self.eviction_floor_seq.max(next.seq());
            self.evict_key(&key);
        } else if self.entries.contains_key(&key) {
            let refresh = effects.touch_lru || !matches!(next, PictureState::Found { .. });
            let seq = refresh.then(|| self.next_access_seq());
            if let Some(slot) = self.entries.get_mut(&key) {
                slot.state = next.clone();
                if let Some(seq) = seq {
                    slot.last_used = seq;
                }
            }
        } else {
            self.upsert_entry(key, next.clone());
        }
        (next, effects)
    }

    /// Issue a non-cloneable [`JobToken`] for a bytes encode/read job starting on
    /// `(panel_id, asset)` against `roots_fp` and `stream_epoch`.
    #[must_use]
    pub(crate) fn start_bytes_job(
        &self,
        panel_id: &str,
        asset: &AssetRef,
        roots_fp: u64,
        stream_epoch: u64,
    ) -> JobToken {
        start_bytes_job(&self.state(panel_id, asset), roots_fp, stream_epoch)
    }

    /// Return whether `token` is still current for `(panel_id, asset)`.
    #[must_use]
    pub(crate) fn is_token_current(&self, panel_id: &str, asset: &AssetRef, token: &JobToken) -> bool {
        is_token_current(&self.state(panel_id, asset), token)
    }

    /// Defer an inline-budget-overflowed `ReprobeChanged` onto the async worker queue.
    ///
    /// Keeps [`PictureState::Found`] in place with `revalidating: Some(token)` and reuses
    /// `inline_token`; transitions non-`Found` states into `PictureState::Probing`.
    pub(crate) fn defer_reprobe_to_async(&mut self, key: (String, AssetRef), inline_token: JobToken) -> JobToken {
        let prev = self.state(&key.0, &key.1);
        let (next, async_token) = defer_reprobe_to_async(&prev, inline_token);
        if next != prev {
            self.upsert_entry(key, next);
        }
        async_token
    }

    /// Schedule a retry after a full worker queue or disk-change race without ever clearing
    /// a [`PictureState::Found`] stamp.
    pub(crate) fn defer_retry_without_clearing_stamp(&mut self, key: (String, AssetRef), retry_at: Instant) {
        let prev = self.state(&key.0, &key.1);
        let next = defer_retry_without_clearing_stamp(&prev, retry_at);
        self.upsert_entry(key, next);
    }

    /// Return whether any entry in the store has an async probe or revalidation in flight.
    #[must_use]
    pub(crate) fn has_probing(&self) -> bool {
        self.entries.values().any(|entry| entry.state.is_in_flight())
    }

    /// Resolve how `(panel_id, asset)` maps into a published stamp, refreshing LRU recency
    /// on a `Found` hit.
    #[must_use]
    pub(crate) fn stamp_resolution(&mut self, panel_id: &str, asset: &AssetRef) -> StampResolution {
        let key = (panel_id.to_owned(), asset.clone());
        let resolution = self.state(panel_id, asset).stamp_resolution();
        if matches!(resolution, StampResolution::Dims(_)) {
            let seq = self.next_access_seq();
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.last_used = seq;
            }
        }
        resolution
    }

    /// Read the current state for `(panel_id, asset)` without modifying LRU recency.
    #[must_use]
    pub(crate) fn state(&self, panel_id: &str, asset: &AssetRef) -> PictureState {
        self.entries.get(&(panel_id.to_owned(), asset.clone())).map_or_else(
            || {
                let ctx = self.panel_context.get(panel_id).copied().unwrap_or_default();
                PictureState::Absent {
                    seq: self.eviction_floor_seq,
                    roots_fp: ctx.roots_fp,
                    stream_epoch: ctx.stream_epoch,
                }
            },
            |entry| entry.state.clone(),
        )
    }

    /// Return cached original `[width, height]` if the entry is in [`PictureState::Found`],
    /// refreshing its LRU recency on hit.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn cached_dimensions(&mut self, panel_id: &str, asset: &AssetRef) -> Option<[u32; 2]> {
        let key = (panel_id.to_owned(), asset.clone());
        let dims = self.entries.get(&key)?.state.stamped_dims()?;
        let seq = self.next_access_seq();
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = seq;
        }
        Some(dims)
    }

    /// Return the current rotating re-check cursor for `panel_id` and advance it by `step`
    /// modulo `total_assets`.
    pub(crate) fn take_and_advance_recheck_cursor(
        &mut self,
        panel_id: &str,
        total_assets: usize,
        step: usize,
    ) -> usize {
        if total_assets == 0 {
            return 0;
        }
        let cursor = self.recheck_cursors.get(panel_id).copied().unwrap_or(0) % total_assets;
        let next = (cursor + step) % total_assets;
        self.recheck_cursors.insert(panel_id.to_owned(), next);
        cursor
    }

    /// Remove all cached entries and re-check cursor belonging to `panel_id` via `PanelClose`.
    pub(crate) fn remove_panel(&mut self, panel_id: &str) {
        let mut max_seq = self.eviction_floor_seq;
        self.entries.retain(|(pid, _), entry| {
            if pid == panel_id {
                let (next, _) = transition(entry.state.clone(), PictureEvent::PanelClose);
                debug_assert!(matches!(next, PictureState::Absent { .. }));
                max_seq = max_seq.max(next.seq());
                false
            } else {
                true
            }
        });
        // Unconditionally advance the floor by at least 1 so jobs started while the panel
        // had zero resident entries (from `Absent`) cannot apply to a reopened panel reusing
        // the same `panel_id` key.
        self.eviction_floor_seq = max_seq.max(self.eviction_floor_seq.saturating_add(1));
        self.panel_counts.remove(panel_id);
        self.panel_context.remove(panel_id);
        self.recheck_cursors.remove(panel_id);
    }

    /// Clear all cached probe entries and cursors.
    pub(crate) fn clear(&mut self) {
        let mut max_seq = self.eviction_floor_seq;
        for entry in self.entries.values() {
            max_seq = max_seq.max(entry.state.seq().saturating_add(1));
        }
        self.eviction_floor_seq = max_seq.max(self.eviction_floor_seq.saturating_add(1));
        self.entries.clear();
        self.panel_counts.clear();
        self.panel_context.clear();
        self.recheck_cursors.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) fn panel_len(&self, panel_id: &str) -> usize {
        self.panel_counts.get(panel_id).copied().unwrap_or(0)
    }

    #[cfg(test)]
    pub(crate) fn outcome(&self, panel_id: &str, asset: &AssetRef) -> Option<ProbeOutcome> {
        match self.state(panel_id, asset) {
            PictureState::Found { identity, dims, .. } => Some(ProbeOutcome::Found {
                dims,
                file_identity: identity,
            }),
            PictureState::PermanentFailure { kind, identity, .. } => Some(ProbeOutcome::Permanent {
                kind,
                file_identity: identity,
                settled: true,
            }),
            PictureState::TemporaryFailure { kind, identity, .. } => Some(ProbeOutcome::Temporary {
                kind,
                file_identity: identity,
            }),
            PictureState::Absent { .. } | PictureState::Probing { .. } => None,
        }
    }
}

/// Run one dimension probe off the UI thread using `open_resolved_asset` and header-only
/// dimension parsing, returning a typed [`ProbeOutcome`] bound to the opened file's
/// [`PictureIdentity`].
pub(crate) fn probe_asset_dimensions(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    previous_identity: Option<&PictureIdentity>,
) -> ProbeOutcome {
    probe_asset_dimensions_at(asset, roots, previous_identity, SystemTime::now())
}

/// Deterministic wall-clock variant of [`probe_asset_dimensions`] for settle-window checks.
pub(crate) fn probe_asset_dimensions_at(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    previous_identity: Option<&PictureIdentity>,
    wall_now: SystemTime,
) -> ProbeOutcome {
    let mut opened = match open_resolved_asset(asset, roots) {
        Ok(opened) => opened,
        Err(AssetResolveError::TooLarge { .. }) => {
            return classify_oversized_asset(asset, roots, wall_now);
        }
        Err(err) => return map_resolve_error_to_probe_outcome(err),
    };

    let Ok(meta) = opened.file.metadata() else {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: None,
        };
    };
    if !meta.file_type().is_file() {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::NotFound,
            file_identity: None,
        };
    }
    let identity = PictureIdentity::from_opened(opened.resolved.canonical_path, &meta);
    let settled_window = !is_within_settle_window(identity.modified, wall_now);
    if identity.byte_len > roots.max_bytes {
        return if settled_window {
            ProbeOutcome::Permanent {
                kind: PermanentProbeFailure::TooLarge,
                file_identity: Some(identity),
                settled: true,
            }
        } else {
            ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::Unsettled,
                file_identity: Some(identity),
            }
        };
    }
    if identity.byte_len == 0 || previous_identity == Some(&identity) {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity),
        };
    }

    if let Some(early) = sniff_header_prefix(&mut opened.file, &identity, settled_window) {
        return early;
    }

    let probe_res = probe_dimensions_from_opened_file(opened.file, roots.max_bytes);
    // Verify size/mtime did not change while reading the file header.
    if !identity_matches_disk(&identity) {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::Unsettled,
            file_identity: Some(identity),
        };
    }

    match probe_res {
        Ok(dims) => ProbeOutcome::Found {
            dims,
            file_identity: identity,
        },
        Err(PictureError::TooLarge) => {
            if settled_window {
                ProbeOutcome::Permanent {
                    kind: PermanentProbeFailure::TooLarge,
                    file_identity: Some(identity),
                    settled: true,
                }
            } else {
                ProbeOutcome::Temporary {
                    kind: TemporaryProbeFailure::Unsettled,
                    file_identity: Some(identity),
                }
            }
        }
        Err(PictureError::Unreadable) => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity),
        },
    }
}

fn sniff_header_prefix(
    file: &mut std::fs::File,
    identity: &PictureIdentity,
    settled_window: bool,
) -> Option<ProbeOutcome> {
    let mut head = [0u8; HEADER_SNIFF_BYTES];
    let mut read_total = 0usize;
    while read_total < head.len() {
        match file.read(&mut head[read_total..]) {
            Ok(0) => break,
            Ok(n) => read_total = read_total.saturating_add(n),
            Err(_) => {
                return Some(ProbeOutcome::Temporary {
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    file_identity: Some(identity.clone()),
                });
            }
        }
    }
    let prefix = &head[..read_total];
    if prefix.is_empty() {
        return Some(ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity.clone()),
        });
    }
    if !could_be_supported_image_prefix(prefix) && image::guess_format(prefix).is_err() {
        let still_same = file
            .metadata()
            .is_ok_and(|after| PictureIdentity::from_opened(identity.canonical_path.clone(), &after) == *identity);
        return Some(if still_same && settled_window {
            ProbeOutcome::Permanent {
                kind: PermanentProbeFailure::NotAnImage,
                file_identity: Some(identity.clone()),
                settled: true,
            }
        } else {
            ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::Unsettled,
                file_identity: Some(identity.clone()),
            }
        });
    }
    if file.seek(SeekFrom::Start(0)).is_err() {
        return Some(ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity.clone()),
        });
    }
    None
}

/// Capture the opened file's [`PictureIdentity`] for an oversized asset without reading
/// any file bytes, so `PermanentFailure(TooLarge)` is always bound to `Some(identity)`.
fn classify_oversized_asset(asset: &AssetRef, roots: &ConversationAssetRoots, wall_now: SystemTime) -> ProbeOutcome {
    let mut stat_roots = roots.clone();
    stat_roots.max_bytes = u64::MAX;
    let Ok(opened) = open_resolved_asset(asset, &stat_roots) else {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: None,
        };
    };
    let Ok(meta) = opened.file.metadata() else {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: None,
        };
    };
    if !meta.file_type().is_file() {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::NotFound,
            file_identity: None,
        };
    }
    let identity = PictureIdentity::from_opened(opened.resolved.canonical_path, &meta);
    if is_within_settle_window(identity.modified, wall_now) {
        ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::Unsettled,
            file_identity: Some(identity),
        }
    } else {
        ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::TooLarge,
            file_identity: Some(identity),
            settled: true,
        }
    }
}

const fn map_resolve_error_to_probe_outcome(err: AssetResolveError) -> ProbeOutcome {
    match err {
        AssetResolveError::Missing | AssetResolveError::NotRegularFile => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::NotFound,
            file_identity: None,
        },
        AssetResolveError::OutsideAllowedRoots => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::NotAllowedYet,
            file_identity: None,
        },
        AssetResolveError::Unreadable | AssetResolveError::TooLarge { .. } => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: None,
        },
        AssetResolveError::InvalidSyntax | AssetResolveError::NetworkOrUrlRefused => ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::InvalidAsset,
            file_identity: None,
            settled: true,
        },
    }
}

fn matches_or_is_prefix(prefix: &[u8], magic: &[u8]) -> bool {
    if prefix.len() < magic.len() {
        magic.starts_with(prefix)
    } else {
        prefix.starts_with(magic)
    }
}

fn could_be_supported_image_prefix(prefix: &[u8]) -> bool {
    if matches_or_is_prefix(prefix, b"\x89PNG\r\n\x1a\n")
        || matches_or_is_prefix(prefix, &[0xFF, 0xD8, 0xFF])
        || matches_or_is_prefix(prefix, b"GIF87a")
        || matches_or_is_prefix(prefix, b"GIF89a")
        || matches_or_is_prefix(prefix, b"BM")
    {
        return true;
    }
    // WebP: "RIFF" + 4 size bytes + "WEBP".
    if prefix.len() <= 4 {
        b"RIFF".starts_with(prefix)
    } else if prefix.len() <= 8 {
        prefix.starts_with(b"RIFF")
    } else if prefix.len() <= 12 {
        prefix.starts_with(b"RIFF") && b"WEBP".starts_with(&prefix[8..])
    } else {
        prefix.starts_with(b"RIFF") && &prefix[8..12] == b"WEBP"
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::time::Duration;

    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;
    use crate::sync::conversation::pictures::state_machine::{
        MAX_DIMENSION_PROBE_ATTEMPTS, ProbeAction, retry_backoff_interval,
    };

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([10, 90, 180, 255])));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).expect("encode png");
        out.into_inner()
    }

    fn sample_found(name: &str, side: u32) -> ProbeOutcome {
        ProbeOutcome::Found {
            dims: [side, side],
            file_identity: PictureIdentity {
                canonical_path: PathBuf::from(format!("/home/demo/tide-pool/{name}")),
                byte_len: u64::from(side) * 4,
                modified: None,
            },
        }
    }

    #[test]
    fn probe_cache_enforces_per_panel_and_global_lru_bounds_with_hit_refresh() {
        let mut cache = ProbeCache::with_limits(8, 12);
        let now = Instant::now();
        for idx in 0..14usize {
            let name = format!("pic-{idx}.png");
            let asset = AssetRef::new(&name);
            let tok = cache.start_bytes_job("p1", &asset, 1, 0);
            let key = ("p1".to_owned(), asset);
            let side = u32::try_from(idx + 1).expect("fits u32");
            let _ = cache.apply(key, sample_found(&name, side).into_event(tok, now));
            assert!(cache.panel_len("p1") <= 8);
            assert!(cache.len() <= 12);
        }
        assert_eq!(cache.panel_len("p1"), 8);
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-0.png")), None);
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-5.png")), None);

        // Touch the oldest surviving entry (`pic-6.png`) so LRU refreshes its recency;
        // inserting one more entry must evict `pic-7.png` instead of `pic-6.png`.
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-6.png")), Some([7, 7]));
        let a14 = AssetRef::new("pic-14.png");
        let tok14 = cache.start_bytes_job("p1", &a14, 1, 0);
        let _ = cache.apply(
            ("p1".to_owned(), a14),
            sample_found("pic-14.png", 15).into_event(tok14, now),
        );
        assert_eq!(
            cache.cached_dimensions("p1", &AssetRef::new("pic-6.png")),
            Some([7, 7]),
            "LRU hit must keep pic-6.png resident"
        );
        assert_eq!(
            cache.cached_dimensions("p1", &AssetRef::new("pic-7.png")),
            None,
            "untouched pic-7.png must be evicted first"
        );

        // Panel isolation: another panel keeps its own entries even when p1 is at its per-panel cap.
        let other = AssetRef::new("other.png");
        let tok_other = cache.start_bytes_job("p2", &other, 1, 0);
        let _ = cache.apply(
            ("p2".to_owned(), other),
            sample_found("other.png", 42).into_event(tok_other, now),
        );
        assert_eq!(cache.panel_len("p1"), 8);
        assert_eq!(cache.panel_len("p2"), 1);
        assert_eq!(
            cache.cached_dimensions("p2", &AssetRef::new("other.png")),
            Some([42, 42])
        );

        // Global cap enforcement across panels with true LRU.
        let mut small = ProbeCache::with_limits(4, 6);
        for panel_idx in 0..3 {
            let pid = format!("panel-{panel_idx}");
            for pic_idx in 0..2 {
                let name = format!("p{panel_idx}-{pic_idx}.png");
                let asset = AssetRef::new(&name);
                let tok = small.start_bytes_job(&pid, &asset, 1, 0);
                let _ = small.apply((pid.clone(), asset), sample_found(&name, 16).into_event(tok, now));
            }
        }
        assert_eq!(small.len(), 6);
        assert_eq!(
            small.cached_dimensions("panel-0", &AssetRef::new("p0-0.png")),
            Some([16, 16])
        );
        let p3_asset = AssetRef::new("p3-0.png");
        let tok_p3 = small.start_bytes_job("panel-3", &p3_asset, 1, 0);
        let _ = small.apply(
            ("panel-3".to_owned(), p3_asset),
            sample_found("p3-0.png", 32).into_event(tok_p3, now),
        );
        assert_eq!(small.len(), 6);
        assert_eq!(
            small.cached_dimensions("panel-0", &AssetRef::new("p0-0.png")),
            Some([16, 16])
        );
        assert_eq!(small.cached_dimensions("panel-0", &AssetRef::new("p0-1.png")), None);

        cache.remove_panel("p1");
        assert_eq!(cache.panel_len("p1"), 0);
        assert_eq!(cache.panel_len("p2"), 1);
    }

    #[test]
    fn probe_cache_retry_cap_and_backoff_hold_with_stepped_clock() {
        let mut cache = ProbeCache::default();
        let key = ("p1".to_owned(), AssetRef::new("missing.png"));
        let mut now = Instant::now();
        let doc_event = |at, in_recheck_window| PictureEvent::DocumentContainsPicture {
            roots_fp: 1,
            now: at,
            in_recheck_window,
        };
        let not_found = |token, at| PictureEvent::ProbeResultIoError {
            token,
            kind: TemporaryProbeFailure::NotFound,
            identity: None,
            now: at,
        };

        for attempt in 1..MAX_DIMENSION_PROBE_ATTEMPTS {
            let ProbeAction::QueueProbe {
                token,
                previous_identity: None,
            } = cache.apply(key.clone(), doc_event(now, false)).1.action
            else {
                panic!("expected QueueProbe on attempt {attempt}");
            };
            assert_eq!(
                cache.apply(key.clone(), doc_event(now, false)).1.action,
                ProbeAction::None
            );

            let _ = cache.apply(key.clone(), not_found(token, now));
            let expected_due = now + retry_backoff_interval(attempt);
            assert_eq!(
                cache.apply(key.clone(), doc_event(now, false)).1.action,
                ProbeAction::ScheduleRetryAt(expected_due)
            );
            let before = expected_due.checked_sub(Duration::from_millis(1)).expect("before due");
            assert_eq!(
                cache.apply(key.clone(), doc_event(before, false)).1.action,
                ProbeAction::ScheduleRetryAt(expected_due)
            );
            now = expected_due;
        }

        // Final allowed timer-driven attempt.
        let ProbeAction::QueueProbe {
            token: final_token,
            previous_identity: None,
        } = cache.apply(key.clone(), doc_event(now, false)).1.action
        else {
            panic!("expected QueueProbe on final attempt");
        };
        let _ = cache.apply(key.clone(), not_found(final_token, now));

        // Timer-driven polling stops at cap when not in a new worker document recheck window.
        let far = now + Duration::from_secs(3600);
        assert_eq!(
            cache.apply(key.clone(), doc_event(far, false)).1.action,
            ProbeAction::None
        );

        // A new worker document in the recheck window retries so liveness holds if the file appears.
        assert!(matches!(
            cache.apply(key, doc_event(far, true)).1.action,
            ProbeAction::QueueProbe {
                previous_identity: None,
                ..
            }
        ));
    }

    #[test]
    fn probe_asset_dimensions_classifies_permanent_and_temporary_outcomes() {
        let dir = TempDir::new().expect("dir");
        let roots = ConversationAssetRoots::for_panel(Some(dir.path().to_path_buf()));
        let settled_wall_now = SystemTime::now() + Duration::from_secs(10);

        // Missing file -> Temporary(NotFound).
        assert_eq!(
            probe_asset_dimensions_at(&AssetRef::new("absent.png"), &roots, None, settled_wall_now),
            ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::NotFound,
                file_identity: None,
            }
        );

        // Plain text within settle window -> Temporary(Unsettled) (never PermanentFailure!).
        let notes_path = dir.path().join("notes.png");
        std::fs::write(&notes_path, b"plain text pretending to be png").expect("write");
        let unsettled_notes = probe_asset_dimensions_at(&AssetRef::new("notes.png"), &roots, None, SystemTime::now());
        assert!(matches!(
            unsettled_notes,
            ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::Unsettled,
                file_identity: Some(_),
            }
        ));

        // Same plain text once settled -> Permanent(NotAnImage) with opened file identity.
        let notes_outcome = probe_asset_dimensions_at(&AssetRef::new("notes.png"), &roots, None, settled_wall_now);
        let ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::NotAnImage,
            file_identity: Some(notes_id),
            settled: true,
        } = notes_outcome
        else {
            panic!("expected Permanent(NotAnImage) with file identity, got {notes_outcome:?}");
        };
        assert_eq!(notes_id.byte_len, 31);
        assert!(identity_matches_disk(&notes_id));

        // Truncated PNG prefix -> Temporary(PartialOrUnreadable) with file identity.
        let full_png = make_png(320, 200);
        std::fs::write(dir.path().join("partial.png"), &full_png[..12]).expect("write partial");
        let partial = probe_asset_dimensions_at(&AssetRef::new("partial.png"), &roots, None, settled_wall_now);
        let ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(id1),
        } = partial
        else {
            panic!("expected partial temporary failure, got {partial:?}");
        };
        assert_eq!(id1.byte_len, 12);

        // Once full PNG is written, file identity changes and dimensions succeed.
        std::fs::write(dir.path().join("partial.png"), &full_png).expect("write full");
        let ProbeOutcome::Found {
            dims,
            file_identity: id2,
        } = probe_asset_dimensions_at(&AssetRef::new("partial.png"), &roots, Some(&id1), settled_wall_now)
        else {
            panic!("expected Found outcome after full PNG write");
        };
        assert_eq!(dims, [320, 200]);
        assert_eq!(id2.canonical_path, id1.canonical_path);
        assert_eq!(id2.byte_len, u64::try_from(full_png.len()).expect("fits u64"));
        assert!(identity_matches_disk(&id2));
    }
}
