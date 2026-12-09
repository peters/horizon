//! Identity-bound off-UI-thread dimension probing and single-map probe state store
//! for `conversation-pictures-v1`.
//!
//! # Model
//!
//! ## Picture identity
//! A [`PictureIdentity`] is `(canonical_path, byte_len, modified)` observed from the
//! **same** confined [`open_resolved_asset`] file handle that probes or serves the picture.
//! A dimension stamp is a fact about a [`PictureIdentity`], never about an asset path alone.
//!
//! ## States per `(panel_id, AssetRef)`
//! All state lives in one bounded LRU map (`ProbeCache::entries`); there are no parallel
//! pending sets or path-only carry-forward maps that can disagree:
//! - **Unprobed**: key is absent from the map (initial state or after LRU eviction).
//! - **[`PictureProbeState::Probing`]**: one probe job is queued or running on
//!   `horizon-sync-convo-pic`. Preserves prior retry context (`attempts`,
//!   `previous_identity`) so temporary retries enforce the retry cap and skip
//!   re-parsing unchanged partial files.
//! - **[`PictureProbeState::Found`]**: `(identity, dims, roots_fp)` verified from the
//!   opened file handle.
//! - **[`PictureProbeState::PermanentFailure`]**: `(kind, identity, roots_fp)` bound to
//!   its cause. File-content failures (`NotAnImage`, opened-file `TooLarge`) carry
//!   `Some(identity)` and are never retried while `identity` is unchanged on disk, but
//!   invalidate immediately if the file changes. Syntax, URL, non-regular-file, and
//!   pre-open size-cap failures carry `None` and are never retried.
//! - **[`PictureProbeState::TemporaryFailure`]**: `(kind, identity, roots_fp, attempts,
//!   retry_after)` retried only while its cause can change:
//!   - `NotAllowedYet` retries immediately when `roots_fp` changes (within
//!     [`MAX_DIMENSION_PROBE_ATTEMPTS`]) and never polls on a timer.
//!   - `NotFound` and `PartialOrUnreadable` retry on `horizon-sync-convo-pic` with
//!     bounded exponential backoff (`1 s` to `16 s`, capped at
//!     [`MAX_DIMENSION_PROBE_ATTEMPTS`] = `5`), or immediately when `roots_fp` changes.
//!
//! ## Transitions and identity re-check trigger
//! - Each time a worker document contains an image embed, `ConversationPublisher`
//!   (running on the `horizon-sync-pub` worker thread, never the UI thread) inspects
//!   the single state map:
//!   - `Unprobed`: leaves `(0, 0)`, transitions to `Probing`, and queues a probe on
//!     `horizon-sync-convo-pic`.
//!   - `Probing`: leaves `(0, 0)` and does not queue a duplicate job.
//!   - `Found(identity, dims, roots_fp)`: verifies that `roots_fp` is unchanged and
//!     runs a cheap metadata `stat` on `identity.canonical_path` (rate-bounded by
//!     [`MAX_IDENTITY_RECHECKS_PER_DOCUMENT`] = `64` stats per worker document using a
//!     rotating per-panel cursor).
//!     - If unchanged (or deferred by the per-document stat budget), stamps `dims` and
//!       refreshes LRU recency.
//!     - If `roots_fp` changed or `stat` mismatches (file overwritten, truncated, or
//!       deleted), re-probes via `open_resolved_asset` (up to
//!       [`MAX_INLINE_REPROBES_PER_DOCUMENT`] = `8` header-only probes inline on
//!       `horizon-sync-pub`; beyond that budget, leaves `(0, 0)`, transitions to
//!       `Probing`, and queues an async probe on `horizon-sync-convo-pic`).
//!   - `PermanentFailure(kind, Some(identity), roots_fp)`: leaves `(0, 0)`. If
//!     `roots_fp` changed or a rate-bounded `stat` sees `identity` changed on disk,
//!     re-probes via the same rule so an overwritten file recovers; otherwise never
//!     retries.
//!   - `TemporaryFailure`: leaves `(0, 0)` and retries per its rule above.
//! - When an async probe completes with `Found(identity, dims)` on
//!   `horizon-sync-convo-pic`, the publisher checks [`identity_matches_disk`] before
//!   committing so a stale probe whose file was overwritten in flight never stamps old
//!   dimensions; if stale, the entry returns to `Unprobed` and a fresh probe is queued.
//! - When the home picture bytes server (`resolve_and_encode_picture`) serves a picture,
//!   it captures `(file_identity, original_size)` from the same `open_resolved_asset`
//!   handle; if that differs from the map's state, the map updates and publishes a new
//!   document revision ahead of the picture chunks so the document stamp and served
//!   bytes agree.
//!
//! ## Cost bound for large documents
//! A document with thousands of pictures (up to `DocumentLimits::MAX_BLOCKS = 4_096`)
//! fits in [`MAX_PROBED_DIMENSIONS_PER_PANEL`] (`4_096`) without thrashing, and each
//! worker document performs at most [`MAX_IDENTITY_RECHECKS_PER_DOCUMENT`] (`64`)
//! metadata `stat` calls and at most [`MAX_INLINE_REPROBES_PER_DOCUMENT`] (`8`)
//! header-only re-probes on `horizon-sync-pub` (O(1) filesystem work per step, zero
//! work on the UI thread). The per-panel rotating cursor advances across steps so every
//! picture in a large document is re-checked without stalling publishing.
//!
//! ## Published document rule and properties in terms of identity
//! - **Current identity only**: a published embed carries dimensions only for the
//!   current [`PictureIdentity`] (or `(0, 0)` until probed). When the identity changes,
//!   the next published revision carries the new dimensions (or `(0, 0)` until probed,
//!   then a further revision), through `PanelConversationState`. If the file is
//!   rewritten with equal dimensions, the published revision keeps those dimensions
//!   with zero visible flip and at most one revision.
//! - **Monotonic per identity**: for an unchanged [`PictureIdentity`] resident in the
//!   bounded store, its stamp never regresses back to `(0, 0)` across worker documents
//!   or resizes.
//! - **One revision owner**: `PanelConversationState` is the sole owner of the strictly
//!   increasing published revision sequence per `(panel_id, stream_epoch)`; committed
//!   revisions are immutable and probe updates never rotate the epoch.
//! - **Negative results bound to their cause**: permanent file failures stay bound to
//!   their [`PictureIdentity`], `NotAllowedYet` stays bound to `roots_fp`, and
//!   `NotFound`/`PartialOrUnreadable` retry with bounded exponential backoff up to
//!   [`MAX_DIMENSION_PROBE_ATTEMPTS`].

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs::Metadata;
use std::hash::{Hash as _, Hasher as _};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use horizon_conversation::AssetRef;

use crate::conversation_assets::{AssetResolveError, ConversationAssetRoots, open_resolved_asset};
use crate::picture::{PictureError, probe_dimensions_from_opened_file};

/// Maximum cached picture probe entries retained in RAM per panel.
/// Matches `DocumentLimits::MAX_BLOCKS` so every picture in one max-size document
/// stays resident without eviction thrashing.
pub(crate) const MAX_PROBED_DIMENSIONS_PER_PANEL: usize = 4_096;

/// Maximum cached picture probe entries retained in RAM across all panels.
pub(crate) const MAX_PROBED_DIMENSIONS_TOTAL: usize = 8_192;

/// Maximum cheap metadata `stat` identity re-checks performed per worker document on
/// `horizon-sync-pub`. Bounds per-document filesystem work to O(1) even for documents
/// with thousands of pictures.
pub(crate) const MAX_IDENTITY_RECHECKS_PER_DOCUMENT: usize = 64;

/// Maximum changed pictures re-probed inline (header-only `open_resolved_asset`) when
/// a `stat` re-check detects an identity change in one worker document. Further changed
/// pictures in the same document publish `(0, 0)` and queue on `horizon-sync-convo-pic`.
pub(crate) const MAX_INLINE_REPROBES_PER_DOCUMENT: usize = 8;

/// Initial backoff before retrying a temporary dimension probe failure
/// (`NotFound` or `PartialOrUnreadable`).
pub(crate) const DIMENSION_PROBE_RETRY_BASE_INTERVAL: Duration = Duration::from_secs(1);

/// Maximum backoff between retries of a temporary dimension probe failure.
pub(crate) const DIMENSION_PROBE_RETRY_MAX_INTERVAL: Duration = Duration::from_secs(16);

/// Maximum total probe attempts for one `(panel_id, asset)` so a persistently
/// missing or unreadable file cannot cause endless worker activity.
pub(crate) const MAX_DIMENSION_PROBE_ATTEMPTS: u8 = 5;

/// Leading bytes inspected to distinguish a non-image file from a partial image write.
const HEADER_SNIFF_BYTES: usize = 16;

/// File identity taken from the same `open_resolved_asset` handle that probes or serves a picture.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PictureIdentity {
    pub(crate) canonical_path: PathBuf,
    pub(crate) byte_len: u64,
    pub(crate) modified: Option<SystemTime>,
}

impl PictureIdentity {
    /// Construct a [`PictureIdentity`] from an already-opened regular file handle's metadata.
    #[must_use]
    pub(crate) fn from_opened(canonical_path: PathBuf, meta: &Metadata) -> Self {
        Self {
            canonical_path,
            byte_len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

/// Cheap metadata `stat` check against an already-verified canonical path on a worker thread.
///
/// Returns `true` iff `identity.canonical_path` is still a regular file with the exact same
/// `(byte_len, modified)`. Never called on the UI thread.
#[must_use]
pub(crate) fn identity_matches_disk(identity: &PictureIdentity) -> bool {
    let Ok(meta) = std::fs::metadata(&identity.canonical_path) else {
        return false;
    };
    meta.file_type().is_file() && meta.len() == identity.byte_len && meta.modified().ok() == identity.modified
}

/// Permanent dimension probe failure whose cause will not clear while the underlying
/// file identity (if any) is unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PermanentProbeFailure {
    /// Invalid asset syntax, URL or network path, or non-regular file target.
    InvalidAsset,
    /// File size exceeds `roots.max_bytes` or declared image dimensions exceed picture caps.
    TooLarge,
    /// File content is complete enough to identify as not a supported image format.
    NotAnImage,
}

/// Temporary dimension probe failure whose cause may clear on a later probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemporaryProbeFailure {
    /// File does not exist yet (`AssetResolveError::Missing`).
    NotFound,
    /// Asset is outside the panel's current allowed roots (for example an attached file
    /// whose catalog has not been republished yet).
    NotAllowedYet,
    /// File exists and is allowed, but is empty, partially written, or temporarily unreadable.
    PartialOrUnreadable,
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
    },
    Temporary {
        kind: TemporaryProbeFailure,
        file_identity: Option<PictureIdentity>,
    },
}

/// Typed state of one `(panel_id, AssetRef)` in the single probe state map.
///
/// Absence from the map represents the `Unprobed` state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PictureProbeState {
    Probing {
        attempts: u8,
        previous_identity: Option<PictureIdentity>,
    },
    Found {
        identity: PictureIdentity,
        dims: [u32; 2],
        roots_fp: u64,
    },
    PermanentFailure {
        kind: PermanentProbeFailure,
        identity: Option<PictureIdentity>,
        roots_fp: u64,
    },
    TemporaryFailure {
        kind: TemporaryProbeFailure,
        identity: Option<PictureIdentity>,
        roots_fp: u64,
        attempts: u8,
        retry_after: Option<Instant>,
    },
}

/// Action returned by [`ProbeCache::decide_async_probe`] for one `(panel_id, asset)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProbeDecision {
    /// Dimensions are already known and cached.
    Ready([u32; 2]),
    /// Queue a probe on `horizon-sync-convo-pic` now, optionally carrying the last partial identity.
    Queue { previous_identity: Option<PictureIdentity> },
    /// Temporary failure is waiting until this monotonic deadline before retrying.
    WaitUntil(Instant),
    /// Already probing, permanent failure, retry cap reached, or `NotAllowedYet` with unchanged roots.
    Skip,
}

#[derive(Clone, Debug)]
struct ProbeCacheEntry {
    state: PictureProbeState,
    last_used: u64,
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

/// Compute the bounded exponential backoff interval after `attempts` failed probes.
#[must_use]
pub(crate) fn retry_backoff_interval(attempts: u8) -> Duration {
    let shift = u32::from(attempts.saturating_sub(1).min(4));
    DIMENSION_PROBE_RETRY_BASE_INTERVAL
        .saturating_mul(1_u32 << shift)
        .min(DIMENSION_PROBE_RETRY_MAX_INTERVAL)
}

/// Single bounded LRU state store keyed by `(panel_id, AssetRef)`.
///
/// Enforces per-panel ([`MAX_PROBED_DIMENSIONS_PER_PANEL`]) and global
/// ([`MAX_PROBED_DIMENSIONS_TOTAL`]) caps with true LRU eviction (preferring non-`Probing`
/// entries) and hit-recency refresh. Tracks a per-panel rotating cursor for rate-bounded
/// identity re-checks on large documents.
pub(crate) struct ProbeCache {
    entries: HashMap<(String, AssetRef), ProbeCacheEntry>,
    panel_counts: HashMap<String, usize>,
    recheck_cursors: HashMap<String, usize>,
    access_seq: u64,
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
            recheck_cursors: HashMap::new(),
            access_seq: 0,
            max_per_panel,
            max_total,
        }
    }

    fn next_access_seq(&mut self) -> u64 {
        self.access_seq = self.access_seq.saturating_add(1);
        self.access_seq
    }

    fn evict_key(&mut self, key: &(String, AssetRef)) {
        if self.entries.remove(key).is_some()
            && let Some(count) = self.panel_counts.get_mut(&key.0)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.panel_counts.remove(&key.0);
            }
        }
    }

    fn evict_lru_for_panel(&mut self, panel_id: &str) -> bool {
        let oldest = self
            .entries
            .iter()
            .filter(|((pid, _), entry)| pid == panel_id && !matches!(entry.state, PictureProbeState::Probing { .. }))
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
            .filter(|(_, entry)| !matches!(entry.state, PictureProbeState::Probing { .. }))
            .min_by_key(|(_, entry)| entry.last_used)
            .or_else(|| self.entries.iter().min_by_key(|(_, entry)| entry.last_used))
            .map(|(k, _)| k.clone());
        let Some(oldest) = oldest else {
            return false;
        };
        self.evict_key(&oldest);
        true
    }

    fn upsert_entry(&mut self, key: (String, AssetRef), state: PictureProbeState) {
        if self.max_per_panel == 0 || self.max_total == 0 {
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

    /// Return whether any entry in the store is currently in [`PictureProbeState::Probing`].
    #[must_use]
    pub(crate) fn has_probing(&self) -> bool {
        self.entries
            .values()
            .any(|entry| matches!(entry.state, PictureProbeState::Probing { .. }))
    }

    /// Read the current state for `(panel_id, asset)` without modifying LRU recency.
    #[must_use]
    pub(crate) fn state(&self, panel_id: &str, asset: &AssetRef) -> Option<&PictureProbeState> {
        self.entries
            .get(&(panel_id.to_owned(), asset.clone()))
            .map(|entry| &entry.state)
    }

    /// Return cached original `[width, height]` if the entry is in [`PictureProbeState::Found`],
    /// refreshing its LRU recency on hit.
    #[must_use]
    pub(crate) fn cached_dimensions(&mut self, panel_id: &str, asset: &AssetRef) -> Option<[u32; 2]> {
        let key = (panel_id.to_owned(), asset.clone());
        let dims = match self.entries.get(&key)?.state {
            PictureProbeState::Found { dims, .. } => dims,
            PictureProbeState::Probing { .. }
            | PictureProbeState::PermanentFailure { .. }
            | PictureProbeState::TemporaryFailure { .. } => return None,
        };
        let seq = self.next_access_seq();
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = seq;
        }
        Some(dims)
    }

    /// Refresh LRU recency for an existing entry without changing its state.
    pub(crate) fn touch(&mut self, panel_id: &str, asset: &AssetRef) {
        let key = (panel_id.to_owned(), asset.clone());
        if self.entries.contains_key(&key) {
            let seq = self.next_access_seq();
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.last_used = seq;
            }
        }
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

    /// Remove one entry (returning it to `Unprobed`), for example when an in-flight probe
    /// completes with a stale identity that no longer matches disk.
    pub(crate) fn remove_entry(&mut self, panel_id: &str, asset: &AssetRef) {
        let key = (panel_id.to_owned(), asset.clone());
        self.evict_key(&key);
    }

    /// Transition `(panel_id, asset)` to [`PictureProbeState::Probing`], preserving prior
    /// temporary retry attempt count if transitioning from `TemporaryFailure`.
    pub(crate) fn mark_probing(
        &mut self,
        key: (String, AssetRef),
        previous_identity: Option<PictureIdentity>,
        preserve_attempts: bool,
    ) {
        let attempts = if preserve_attempts {
            match self.entries.get(&key).map(|e| &e.state) {
                Some(
                    PictureProbeState::TemporaryFailure { attempts, .. } | PictureProbeState::Probing { attempts, .. },
                ) => *attempts,
                _ => 0,
            }
        } else {
            0
        };
        self.upsert_entry(
            key,
            PictureProbeState::Probing {
                attempts,
                previous_identity,
            },
        );
    }

    /// Decide whether `(panel_id, asset)` has ready dimensions, should be probed asynchronously
    /// now, should wait for a retry deadline, or should be skipped.
    ///
    /// Refreshes LRU recency when returning [`ProbeDecision::Ready`].
    #[must_use]
    pub(crate) fn decide_async_probe(
        &mut self,
        key: &(String, AssetRef),
        current_roots_fp: u64,
        now: Instant,
    ) -> ProbeDecision {
        let decision = {
            let Some(entry) = self.entries.get(key) else {
                return ProbeDecision::Queue {
                    previous_identity: None,
                };
            };

            match &entry.state {
                PictureProbeState::Found { dims, .. } => ProbeDecision::Ready(*dims),
                PictureProbeState::Probing { .. } | PictureProbeState::PermanentFailure { .. } => ProbeDecision::Skip,
                PictureProbeState::TemporaryFailure {
                    kind,
                    identity,
                    roots_fp,
                    attempts,
                    retry_after,
                } => {
                    if *attempts >= MAX_DIMENSION_PROBE_ATTEMPTS {
                        ProbeDecision::Skip
                    } else {
                        match kind {
                            TemporaryProbeFailure::NotAllowedYet => {
                                if current_roots_fp == *roots_fp {
                                    ProbeDecision::Skip
                                } else {
                                    ProbeDecision::Queue {
                                        previous_identity: None,
                                    }
                                }
                            }
                            TemporaryProbeFailure::NotFound | TemporaryProbeFailure::PartialOrUnreadable => {
                                if current_roots_fp != *roots_fp {
                                    ProbeDecision::Queue {
                                        previous_identity: identity.clone(),
                                    }
                                } else if let Some(due) = retry_after {
                                    if now >= *due {
                                        ProbeDecision::Queue {
                                            previous_identity: identity.clone(),
                                        }
                                    } else {
                                        ProbeDecision::WaitUntil(*due)
                                    }
                                } else {
                                    ProbeDecision::Skip
                                }
                            }
                        }
                    }
                }
            }
        };

        if matches!(decision, ProbeDecision::Ready(_)) {
            let seq = self.next_access_seq();
            if let Some(entry) = self.entries.get_mut(key) {
                entry.last_used = seq;
            }
        }
        decision
    }

    /// Record one completed probe outcome at `now`, enforcing per-panel and global LRU bounds.
    ///
    /// Returns `true` if the entry's effective stamped dimensions (`Option<[u32; 2]>`) changed
    /// compared to its previous state (including `Found -> Found` with different dims,
    /// `None -> Found`, or `Found -> Failure`).
    pub(crate) fn record(
        &mut self,
        key: (String, AssetRef),
        outcome: ProbeOutcome,
        roots_fp: u64,
        now: Instant,
    ) -> bool {
        let prev_dims = self.entries.get(&key).and_then(|e| match e.state {
            PictureProbeState::Found { dims, .. } => Some(dims),
            _ => None,
        });
        let prev_attempts = self.entries.get(&key).map_or(0, |e| match e.state {
            PictureProbeState::Probing { attempts, .. } | PictureProbeState::TemporaryFailure { attempts, .. } => {
                attempts
            }
            PictureProbeState::Found { .. } | PictureProbeState::PermanentFailure { .. } => 0,
        });

        let (new_state, new_dims) = match outcome {
            ProbeOutcome::Found { dims, file_identity } => (
                PictureProbeState::Found {
                    identity: file_identity,
                    dims,
                    roots_fp,
                },
                Some(dims),
            ),
            ProbeOutcome::Permanent { kind, file_identity } => (
                PictureProbeState::PermanentFailure {
                    kind,
                    identity: file_identity,
                    roots_fp,
                },
                None,
            ),
            ProbeOutcome::Temporary { kind, file_identity } => {
                let attempts = prev_attempts.saturating_add(1);
                let retry_after = match kind {
                    TemporaryProbeFailure::NotAllowedYet => None,
                    TemporaryProbeFailure::NotFound | TemporaryProbeFailure::PartialOrUnreadable => {
                        (attempts < MAX_DIMENSION_PROBE_ATTEMPTS).then(|| now + retry_backoff_interval(attempts))
                    }
                };
                (
                    PictureProbeState::TemporaryFailure {
                        kind,
                        identity: file_identity,
                        roots_fp,
                        attempts,
                        retry_after,
                    },
                    None,
                )
            }
        };

        self.upsert_entry(key, new_state);
        prev_dims != new_dims
    }

    /// Remove all cached entries and re-check cursor belonging to `panel_id`.
    pub(crate) fn remove_panel(&mut self, panel_id: &str) {
        self.entries.retain(|(pid, _), _| pid != panel_id);
        self.panel_counts.remove(panel_id);
        self.recheck_cursors.remove(panel_id);
    }

    /// Clear all cached probe entries and cursors.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.panel_counts.clear();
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
        match self.state(panel_id, asset)? {
            PictureProbeState::Found { identity, dims, .. } => Some(ProbeOutcome::Found {
                dims: *dims,
                file_identity: identity.clone(),
            }),
            PictureProbeState::PermanentFailure { kind, identity, .. } => Some(ProbeOutcome::Permanent {
                kind: *kind,
                file_identity: identity.clone(),
            }),
            PictureProbeState::TemporaryFailure { kind, identity, .. } => Some(ProbeOutcome::Temporary {
                kind: *kind,
                file_identity: identity.clone(),
            }),
            PictureProbeState::Probing { .. } => None,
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
    let mut opened = match open_resolved_asset(asset, roots) {
        Ok(opened) => opened,
        Err(err) => return map_resolve_error_to_probe_outcome(err),
    };

    let Ok(meta) = opened.file.metadata() else {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: None,
        };
    };
    if !meta.file_type().is_file() {
        return ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::InvalidAsset,
            file_identity: None,
        };
    }
    let identity = PictureIdentity::from_opened(opened.resolved.canonical_path, &meta);
    if identity.byte_len > roots.max_bytes {
        return ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::TooLarge,
            file_identity: Some(identity),
        };
    }
    if identity.byte_len == 0 || previous_identity == Some(&identity) {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity),
        };
    }

    let mut head = [0u8; HEADER_SNIFF_BYTES];
    let mut read_total = 0usize;
    while read_total < head.len() {
        match opened.file.read(&mut head[read_total..]) {
            Ok(0) => break,
            Ok(n) => read_total = read_total.saturating_add(n),
            Err(_) => {
                return ProbeOutcome::Temporary {
                    kind: TemporaryProbeFailure::PartialOrUnreadable,
                    file_identity: Some(identity),
                };
            }
        }
    }
    let prefix = &head[..read_total];
    if prefix.is_empty() {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity),
        };
    }
    if !could_be_supported_image_prefix(prefix) && image::guess_format(prefix).is_err() {
        return ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::NotAnImage,
            file_identity: Some(identity),
        };
    }
    if opened.file.seek(SeekFrom::Start(0)).is_err() {
        return ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity),
        };
    }

    match probe_dimensions_from_opened_file(opened.file, roots.max_bytes) {
        Ok(dims) => ProbeOutcome::Found {
            dims,
            file_identity: identity,
        },
        Err(PictureError::TooLarge) => ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::TooLarge,
            file_identity: Some(identity),
        },
        Err(PictureError::Unreadable) => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: Some(identity),
        },
    }
}

const fn map_resolve_error_to_probe_outcome(err: AssetResolveError) -> ProbeOutcome {
    match err {
        AssetResolveError::Missing => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::NotFound,
            file_identity: None,
        },
        AssetResolveError::OutsideAllowedRoots => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::NotAllowedYet,
            file_identity: None,
        },
        AssetResolveError::Unreadable => ProbeOutcome::Temporary {
            kind: TemporaryProbeFailure::PartialOrUnreadable,
            file_identity: None,
        },
        AssetResolveError::TooLarge { .. } => ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::TooLarge,
            file_identity: None,
        },
        AssetResolveError::InvalidSyntax
        | AssetResolveError::NetworkOrUrlRefused
        | AssetResolveError::NotRegularFile => ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::InvalidAsset,
            file_identity: None,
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

    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;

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
            let key = ("p1".to_owned(), AssetRef::new(&name));
            let side = u32::try_from(idx + 1).expect("fits u32");
            let _ = cache.record(key, sample_found(&name, side), 1, now);
            assert!(cache.panel_len("p1") <= 8);
            assert!(cache.len() <= 12);
        }
        assert_eq!(cache.panel_len("p1"), 8);
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-0.png")), None);
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-5.png")), None);

        // Touch the oldest surviving entry (`pic-6.png`) so LRU refreshes its recency;
        // inserting one more entry must evict `pic-7.png` instead of `pic-6.png`.
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-6.png")), Some([7, 7]));
        let _ = cache.record(
            ("p1".to_owned(), AssetRef::new("pic-14.png")),
            sample_found("pic-14.png", 15),
            1,
            now,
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
        let _ = cache.record(
            ("p2".to_owned(), AssetRef::new("other.png")),
            sample_found("other.png", 42),
            1,
            now,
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
                let _ = small.record((pid.clone(), AssetRef::new(&name)), sample_found(&name, 16), 1, now);
            }
        }
        assert_eq!(small.len(), 6);
        // Touch panel-0's first entry so panel-0's second entry becomes globally oldest.
        assert_eq!(
            small.cached_dimensions("panel-0", &AssetRef::new("p0-0.png")),
            Some([16, 16])
        );
        let _ = small.record(
            ("panel-3".to_owned(), AssetRef::new("p3-0.png")),
            sample_found("p3-0.png", 32),
            1,
            now,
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

        for attempt in 1..MAX_DIMENSION_PROBE_ATTEMPTS {
            assert_eq!(
                cache.decide_async_probe(&key, 1, now),
                ProbeDecision::Queue {
                    previous_identity: None
                }
            );
            cache.mark_probing(key.clone(), None, true);
            assert_eq!(cache.decide_async_probe(&key, 1, now), ProbeDecision::Skip);
            let _ = cache.record(
                key.clone(),
                ProbeOutcome::Temporary {
                    kind: TemporaryProbeFailure::NotFound,
                    file_identity: None,
                },
                1,
                now,
            );
            let expected_due = now + retry_backoff_interval(attempt);
            assert_eq!(
                cache.decide_async_probe(&key, 1, now),
                ProbeDecision::WaitUntil(expected_due)
            );
            assert_eq!(
                cache.decide_async_probe(
                    &key,
                    1,
                    expected_due.checked_sub(Duration::from_millis(1)).expect("before due")
                ),
                ProbeDecision::WaitUntil(expected_due)
            );
            now = expected_due;
        }

        // Final allowed attempt.
        assert_eq!(
            cache.decide_async_probe(&key, 1, now),
            ProbeDecision::Queue {
                previous_identity: None
            }
        );
        cache.mark_probing(key.clone(), None, true);
        let _ = cache.record(
            key.clone(),
            ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::NotFound,
                file_identity: None,
            },
            1,
            now,
        );
        // Cap reached: no further retries even far in the future.
        assert_eq!(
            cache.decide_async_probe(&key, 1, now + Duration::from_secs(3600)),
            ProbeDecision::Skip
        );
    }

    #[test]
    fn probe_asset_dimensions_classifies_permanent_and_temporary_outcomes() {
        let dir = TempDir::new().expect("dir");
        let roots = ConversationAssetRoots::for_panel(Some(dir.path().to_path_buf()));

        // Missing file -> Temporary(NotFound).
        assert_eq!(
            probe_asset_dimensions(&AssetRef::new("absent.png"), &roots, None),
            ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::NotFound,
                file_identity: None,
            }
        );

        // Plain text -> Permanent(NotAnImage) with opened file identity.
        let notes_path = dir.path().join("notes.png");
        std::fs::write(&notes_path, b"plain text pretending to be png").expect("write");
        let notes_outcome = probe_asset_dimensions(&AssetRef::new("notes.png"), &roots, None);
        let ProbeOutcome::Permanent {
            kind: PermanentProbeFailure::NotAnImage,
            file_identity: Some(notes_id),
        } = notes_outcome
        else {
            panic!("expected Permanent(NotAnImage) with file identity, got {notes_outcome:?}");
        };
        assert_eq!(notes_id.byte_len, 31);
        assert!(identity_matches_disk(&notes_id));

        // Truncated PNG prefix -> Temporary(PartialOrUnreadable) with file identity.
        let full_png = make_png(320, 200);
        std::fs::write(dir.path().join("partial.png"), &full_png[..12]).expect("write partial");
        let partial = probe_asset_dimensions(&AssetRef::new("partial.png"), &roots, None);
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
        } = probe_asset_dimensions(&AssetRef::new("partial.png"), &roots, Some(&id1))
        else {
            panic!("expected Found outcome after full PNG write");
        };
        assert_eq!(dims, [320, 200]);
        assert_eq!(id2.canonical_path, id1.canonical_path);
        assert_eq!(id2.byte_len, u64::try_from(full_png.len()).expect("fits u64"));
        assert!(identity_matches_disk(&id2));
    }
}
