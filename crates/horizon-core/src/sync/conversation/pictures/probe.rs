//! Typed off-UI-thread dimension probing and bounded LRU probe cache
//! for `conversation-pictures-v1`.
//!
//! Published documents carry stamped dimensions forward from the panel's previous
//! published document first; this cache is a bounded LRU fallback for pictures not
//! yet stamped on the active document (and for negative outcomes):
//! - [`ProbeOutcome::Found`] caches `[width, height]` together with the opened-file
//!   identity (`canonical_path`, `byte_len`, `modified`) until LRU eviction or panel
//!   close.
//! - [`ProbeOutcome::Permanent`] (`InvalidAsset`, `TooLarge`, `NotAnImage`) is cached
//!   and never retried.
//! - [`ProbeOutcome::Temporary`] is retried per cause:
//!   - [`TemporaryProbeFailure::NotAllowedYet`] retries immediately when the panel's
//!     allowed roots fingerprint changes (for example after an attached-file catalog
//!     republish) and does not poll on a timer while roots are unchanged.
//!   - [`TemporaryProbeFailure::NotFound`] and [`TemporaryProbeFailure::PartialOrUnreadable`]
//!     retry with bounded exponential backoff up to [`MAX_DIMENSION_PROBE_ATTEMPTS`]
//!     attempts (or immediately if roots change within the cap). On retries of a
//!     partial file, the worker compares `(canonical_path, byte_len, modified)` on the
//!     opened handle and skips header re-parsing when the file identity has not changed.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use horizon_conversation::AssetRef;

use crate::conversation_assets::{AssetResolveError, ConversationAssetRoots, open_resolved_asset};
use crate::picture::{PictureError, probe_dimensions_from_opened_file};

/// Maximum cached dimension probe entries retained in RAM per panel.
pub(crate) const MAX_PROBED_DIMENSIONS_PER_PANEL: usize = 256;

/// Maximum cached dimension probe entries retained in RAM across all panels.
pub(crate) const MAX_PROBED_DIMENSIONS_TOTAL: usize = 1_024;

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

/// File identity observed from an already-opened regular file handle on the worker thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProbeFileIdentity {
    pub(crate) canonical_path: PathBuf,
    pub(crate) byte_len: u64,
    pub(crate) modified: Option<SystemTime>,
}

/// Permanent dimension probe failure whose cause will not clear on a retry.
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
        file_identity: ProbeFileIdentity,
    },
    Permanent(PermanentProbeFailure),
    Temporary {
        kind: TemporaryProbeFailure,
        file_identity: Option<ProbeFileIdentity>,
    },
}

/// Action returned by [`ProbeCache::decide`] for one `(panel_id, asset)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProbeDecision {
    /// Dimensions are already known and cached.
    Ready([u32; 2]),
    /// Queue a probe on the worker now, optionally carrying the last observed file identity.
    Queue {
        previous_identity: Option<ProbeFileIdentity>,
    },
    /// Temporary failure is waiting until this monotonic deadline before retrying.
    WaitUntil(Instant),
    /// Permanent failure, retry cap reached, or `NotAllowedYet` with unchanged roots.
    Skip,
}

#[derive(Clone, Debug)]
struct ProbeCacheEntry {
    outcome: ProbeOutcome,
    roots_fingerprint: u64,
    attempts: u8,
    retry_after: Option<Instant>,
    last_used: u64,
}

/// Compute a compact 64-bit fingerprint of `roots` so catalog or document root changes
/// (such as newly attached files or `agent_sent_files`) invalidate `NotAllowedYet` entries.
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

/// Bounded LRU in-memory cache of typed dimension probe outcomes keyed by `(panel_id, asset)`.
///
/// Enforces both a per-panel cap ([`MAX_PROBED_DIMENSIONS_PER_PANEL`]) so one busy panel
/// cannot evict another panel's entries while total entries fit, and a global cap
/// ([`MAX_PROBED_DIMENSIONS_TOTAL`]). Hits refresh recency so active entries are retained.
pub(crate) struct ProbeCache {
    entries: HashMap<(String, AssetRef), ProbeCacheEntry>,
    panel_counts: HashMap<String, usize>,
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
        let Some(oldest) = self
            .entries
            .iter()
            .filter(|((pid, _), _)| pid == panel_id)
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(k, _)| k.clone())
        else {
            return false;
        };
        self.evict_key(&oldest);
        true
    }

    fn evict_lru_global(&mut self) -> bool {
        let Some(oldest) = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(k, _)| k.clone())
        else {
            return false;
        };
        self.evict_key(&oldest);
        true
    }

    /// Return cached original `[width, height]` if a probe succeeded for `(panel_id, asset)`,
    /// refreshing its LRU recency on hit.
    #[must_use]
    pub(crate) fn cached_dimensions(&mut self, panel_id: &str, asset: &AssetRef) -> Option<[u32; 2]> {
        let key = (panel_id.to_owned(), asset.clone());
        let dims = match self.entries.get(&key)?.outcome {
            ProbeOutcome::Found { dims, .. } => dims,
            ProbeOutcome::Permanent(_) | ProbeOutcome::Temporary { .. } => return None,
        };
        let seq = self.next_access_seq();
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = seq;
        }
        Some(dims)
    }

    /// Decide whether `(panel_id, asset)` has ready dimensions, should be probed now,
    /// should wait for a retry deadline, or should be skipped.
    ///
    /// Refreshes LRU recency when returning [`ProbeDecision::Ready`].
    #[must_use]
    pub(crate) fn decide(&mut self, key: &(String, AssetRef), current_roots_fp: u64, now: Instant) -> ProbeDecision {
        let decision = {
            let Some(entry) = self.entries.get(key) else {
                return ProbeDecision::Queue {
                    previous_identity: None,
                };
            };

            match &entry.outcome {
                ProbeOutcome::Found { dims, .. } => ProbeDecision::Ready(*dims),
                ProbeOutcome::Permanent(_) => ProbeDecision::Skip,
                ProbeOutcome::Temporary { kind, file_identity } => {
                    if entry.attempts >= MAX_DIMENSION_PROBE_ATTEMPTS {
                        ProbeDecision::Skip
                    } else {
                        match kind {
                            TemporaryProbeFailure::NotAllowedYet => {
                                if current_roots_fp == entry.roots_fingerprint {
                                    ProbeDecision::Skip
                                } else {
                                    ProbeDecision::Queue {
                                        previous_identity: None,
                                    }
                                }
                            }
                            TemporaryProbeFailure::NotFound | TemporaryProbeFailure::PartialOrUnreadable => {
                                if current_roots_fp != entry.roots_fingerprint {
                                    ProbeDecision::Queue {
                                        previous_identity: file_identity.clone(),
                                    }
                                } else if let Some(due) = entry.retry_after {
                                    if now >= due {
                                        ProbeDecision::Queue {
                                            previous_identity: file_identity.clone(),
                                        }
                                    } else {
                                        ProbeDecision::WaitUntil(due)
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
    pub(crate) fn record(&mut self, key: (String, AssetRef), outcome: ProbeOutcome, roots_fp: u64, now: Instant) {
        if self.max_per_panel == 0 || self.max_total == 0 {
            return;
        }
        let attempts = self.entries.get(&key).map_or(1, |prev| prev.attempts.saturating_add(1));
        let retry_after = match &outcome {
            ProbeOutcome::Found { .. }
            | ProbeOutcome::Permanent(_)
            | ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::NotAllowedYet,
                ..
            } => None,
            ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::NotFound | TemporaryProbeFailure::PartialOrUnreadable,
                ..
            } => (attempts < MAX_DIMENSION_PROBE_ATTEMPTS).then(|| now + retry_backoff_interval(attempts)),
        };

        let last_used = self.next_access_seq();
        let entry = ProbeCacheEntry {
            outcome,
            roots_fingerprint: roots_fp,
            attempts,
            retry_after,
            last_used,
        };

        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = entry;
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
        self.entries.insert(key, entry);
    }

    /// Remove all cached entries belonging to `panel_id`.
    pub(crate) fn remove_panel(&mut self, panel_id: &str) {
        self.entries.retain(|(pid, _), _| pid != panel_id);
        self.panel_counts.remove(panel_id);
    }

    /// Clear all cached probe entries.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.panel_counts.clear();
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
        self.entries
            .get(&(panel_id.to_owned(), asset.clone()))
            .map(|entry| entry.outcome.clone())
    }
}

/// Run one dimension probe on the worker thread using `open_resolved_asset` and
/// header-only dimension parsing, returning a typed [`ProbeOutcome`].
pub(crate) fn probe_asset_dimensions(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    previous_identity: Option<&ProbeFileIdentity>,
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
        return ProbeOutcome::Permanent(PermanentProbeFailure::InvalidAsset);
    }
    let byte_len = meta.len();
    if byte_len > roots.max_bytes {
        return ProbeOutcome::Permanent(PermanentProbeFailure::TooLarge);
    }
    let identity = ProbeFileIdentity {
        canonical_path: opened.resolved.canonical_path,
        byte_len,
        modified: meta.modified().ok(),
    };
    if byte_len == 0 || previous_identity == Some(&identity) {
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
        return ProbeOutcome::Permanent(PermanentProbeFailure::NotAnImage);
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
        Err(PictureError::TooLarge) => ProbeOutcome::Permanent(PermanentProbeFailure::TooLarge),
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
        AssetResolveError::TooLarge { .. } => ProbeOutcome::Permanent(PermanentProbeFailure::TooLarge),
        AssetResolveError::InvalidSyntax
        | AssetResolveError::NetworkOrUrlRefused
        | AssetResolveError::NotRegularFile => ProbeOutcome::Permanent(PermanentProbeFailure::InvalidAsset),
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
            file_identity: ProbeFileIdentity {
                canonical_path: PathBuf::from(format!("/home/demo/tide-pool/{name}")),
                byte_len: u64::from(side) * 4,
                modified: None,
            },
        }
    }

    #[test]
    fn probe_cache_enforces_per_panel_and_global_lru_bounds_with_hit_refresh() {
        let mut cache = ProbeCache::default();
        let now = Instant::now();
        let total = MAX_PROBED_DIMENSIONS_PER_PANEL + 100;
        for idx in 0..total {
            let name = format!("pic-{idx}.png");
            let key = ("p1".to_owned(), AssetRef::new(&name));
            let side = u32::try_from(idx + 1).expect("fits u32");
            cache.record(key, sample_found(&name, side), 1, now);
            assert!(cache.panel_len("p1") <= MAX_PROBED_DIMENSIONS_PER_PANEL);
            assert!(cache.len() <= MAX_PROBED_DIMENSIONS_TOTAL);
        }
        assert_eq!(cache.panel_len("p1"), MAX_PROBED_DIMENSIONS_PER_PANEL);
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-0.png")), None);
        assert_eq!(cache.cached_dimensions("p1", &AssetRef::new("pic-99.png")), None);

        // Touch the oldest surviving entry (`pic-100.png`) so LRU refreshes its recency;
        // inserting one more entry must evict `pic-101.png` instead of `pic-100.png`.
        assert_eq!(
            cache.cached_dimensions("p1", &AssetRef::new("pic-100.png")),
            Some([101, 101])
        );
        let extra = format!("pic-{total}.png");
        let extra_side = u32::try_from(total + 1).expect("fits u32");
        cache.record(
            ("p1".to_owned(), AssetRef::new(&extra)),
            sample_found(&extra, extra_side),
            1,
            now,
        );
        assert_eq!(
            cache.cached_dimensions("p1", &AssetRef::new("pic-100.png")),
            Some([101, 101]),
            "LRU hit must keep pic-100.png resident"
        );
        assert_eq!(
            cache.cached_dimensions("p1", &AssetRef::new("pic-101.png")),
            None,
            "untouched pic-101.png must be evicted first"
        );

        // Panel isolation: another panel keeps its own entries even when p1 is at its per-panel cap.
        cache.record(
            ("p2".to_owned(), AssetRef::new("other.png")),
            sample_found("other.png", 42),
            1,
            now,
        );
        assert_eq!(cache.panel_len("p1"), MAX_PROBED_DIMENSIONS_PER_PANEL);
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
                small.record((pid.clone(), AssetRef::new(&name)), sample_found(&name, 16), 1, now);
            }
        }
        assert_eq!(small.len(), 6);
        // Touch panel-0's first entry so panel-0's second entry becomes globally oldest.
        assert_eq!(
            small.cached_dimensions("panel-0", &AssetRef::new("p0-0.png")),
            Some([16, 16])
        );
        small.record(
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
                cache.decide(&key, 1, now),
                ProbeDecision::Queue {
                    previous_identity: None
                }
            );
            cache.record(
                key.clone(),
                ProbeOutcome::Temporary {
                    kind: TemporaryProbeFailure::NotFound,
                    file_identity: None,
                },
                1,
                now,
            );
            let expected_due = now + retry_backoff_interval(attempt);
            assert_eq!(cache.decide(&key, 1, now), ProbeDecision::WaitUntil(expected_due));
            assert_eq!(
                cache.decide(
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
            cache.decide(&key, 1, now),
            ProbeDecision::Queue {
                previous_identity: None
            }
        );
        cache.record(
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
            cache.decide(&key, 1, now + Duration::from_secs(3600)),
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

        // Plain text -> Permanent(NotAnImage).
        std::fs::write(dir.path().join("notes.png"), b"plain text pretending to be png").expect("write");
        assert_eq!(
            probe_asset_dimensions(&AssetRef::new("notes.png"), &roots, None),
            ProbeOutcome::Permanent(PermanentProbeFailure::NotAnImage)
        );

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
    }
}
