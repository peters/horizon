//! Lock-free-to-read feed publishing wire-ready story snapshots from the
//! single stories worker thread to the Device Sync home publisher.
//!
//! Only the stories worker writes to the feed. A publisher reader takes an
//! `Arc<StorySnapshot>` in memory and never opens `stories.sqlite` or blocks
//! on disk I/O. When no reader holds a [`StoryFeedReader`], the worker builds
//! no snapshots.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use horizon_sync_protocol::{StoryLooseAgent, StoryRow};
use ring::rand::{SecureRandom as _, SystemRandom};
use uuid::Uuid;

use super::film_source::StoryFilmSource;
use super::model::MediaPresence;
use super::work::StoryWakeFn;

/// Mask keeping revisions inside positive 63-bit unsigned values (`1..=i64::MAX`).
const REVISION_MASK: u64 = 0x7fff_ffff_ffff_ffff;

/// Minimum interval between consecutive story snapshot builds on the worker.
pub const STORY_SNAPSHOT_INTERVAL: Duration = Duration::from_secs(1);

/// Minimum interval between `LivePanels` updates sent from the UI pass.
pub const LIVE_PANELS_INTERVAL: Duration = Duration::from_secs(1);

/// Home-only metadata for one pull request present in a [`StorySnapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoryPrSnapshotMeta {
    pub updated_ms: u64,
    pub has_picture: MediaPresence,
    pub has_film: MediaPresence,
}

/// Process-local random 16-byte film key allocator for `story-films-v1`.
///
/// Keys stay stable across snapshot rebuilds within one home process and reset
/// on restart so an old key returns `NOT_FOUND` until the device reads the next
/// story list.
#[derive(Debug, Default)]
pub struct FilmKeyMap {
    by_source: HashMap<StoryFilmSource, String>,
}

impl FilmKeyMap {
    /// Creates an empty key map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the existing random key for `source` or mints a fresh 16-byte
    /// lowercase hexadecimal key.
    pub fn key_for(&mut self, source: &StoryFilmSource) -> String {
        if let Some(existing) = self.by_source.get(source) {
            return existing.clone();
        }
        let key = random_film_key();
        self.by_source.insert(source.clone(), key.clone());
        key
    }

    /// Drops keys for sources no longer referenced by the newest snapshot.
    pub fn retain_sources(&mut self, active: &HashSet<StoryFilmSource>) {
        self.by_source.retain(|source, _| active.contains(source));
    }
}

fn random_film_key() -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut raw = [0u8; 16];
    let rng = SystemRandom::new();
    if rng.fill(&mut raw).is_err() {
        raw = *Uuid::new_v4().as_bytes();
    }
    let mut out = String::with_capacity(32);
    for byte in raw {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// Wire-ready snapshot of the newest stories and loose open agent panels, plus
/// in-memory home-only maps for film keys and story pull requests.
#[derive(Clone, Debug, PartialEq)]
pub struct StorySnapshot {
    pub revision: u64,
    pub rows: Vec<StoryRow>,
    pub loose: Vec<StoryLooseAgent>,
    pub film_sources: HashMap<String, StoryFilmSource>,
    pub film_fallbacks: HashMap<String, StoryFilmSource>,
    pub story_prs: HashMap<(String, u64), StoryPrSnapshotMeta>,
}

/// Present state of a [`StoryFeed`].
#[derive(Clone, Debug, PartialEq)]
pub enum StoryFeedState {
    /// No snapshot has been built yet for the active publisher.
    Loading,
    /// Story persistence is disabled (for example newer schema version or disk error).
    Off,
    /// Wire-ready snapshot available for immediate serving without disk access.
    Ready(Arc<StorySnapshot>),
}

/// Per-process 63-bit random start value plus a monotonic counter.
///
/// Guarantees a restarted home starts at a different revision and never yields
/// zero (`0` means "no known revision" on the wire).
#[derive(Clone, Copy, Debug)]
pub struct RevisionCounter {
    start: u64,
    counter: u64,
}

impl RevisionCounter {
    /// Creates a counter seeded from a fresh random UUID.
    #[must_use]
    pub fn new() -> Self {
        let raw = u64::try_from(Uuid::new_v4().as_u128() & u128::from(u64::MAX)).unwrap_or(1);
        Self::from_seed(raw)
    }

    /// Creates a counter from an explicit random seed (for deterministic tests).
    #[must_use]
    pub const fn from_seed(seed: u64) -> Self {
        Self {
            start: seed & REVISION_MASK,
            counter: 0,
        }
    }

    /// Returns the masked 63-bit starting base of this process.
    #[must_use]
    pub const fn start(&self) -> u64 {
        self.start
    }

    /// Advances the counter and returns the next non-zero 63-bit revision.
    pub fn next_revision(&mut self) -> u64 {
        loop {
            self.counter = self.counter.wrapping_add(1);
            let value = self.start.wrapping_add(self.counter) & REVISION_MASK;
            if value != 0 {
                return value;
            }
        }
    }
}

impl Default for RevisionCounter {
    fn default() -> Self {
        Self::new()
    }
}

struct StoryFeedInner {
    state: Mutex<StoryFeedState>,
    active_readers: AtomicUsize,
    refresh_requested: AtomicBool,
    snapshots_built: AtomicU64,
    wake: StoryWakeFn,
}

/// Cheaply cloneable read handle to the home's published [`StorySnapshot`].
///
/// Passing this handle into configuration does not by itself activate snapshot
/// builds; a publisher acquires a [`StoryFeedReader`] via [`Self::open_reader`]
/// while serving `stories-v1`.
#[derive(Clone)]
pub struct StoryFeed {
    inner: Arc<StoryFeedInner>,
}

impl fmt::Debug for StoryFeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoryFeed")
            .field("active_readers", &self.inner.active_readers.load(Ordering::Acquire))
            .field("snapshots_built", &self.snapshots_built())
            .finish_non_exhaustive()
    }
}

impl StoryFeed {
    /// Creates a paired `(StoryFeed, StoryFeedWriter)` backed by `wake`.
    #[must_use]
    pub(super) fn channel(wake: StoryWakeFn) -> (Self, StoryFeedWriter) {
        let inner = Arc::new(StoryFeedInner {
            state: Mutex::new(StoryFeedState::Loading),
            active_readers: AtomicUsize::new(0),
            refresh_requested: AtomicBool::new(false),
            snapshots_built: AtomicU64::new(0),
            wake,
        });
        (
            Self {
                inner: Arc::clone(&inner),
            },
            StoryFeedWriter { inner },
        )
    }

    /// Creates a static feed with an initial state and no-op wake callback.
    #[must_use]
    pub fn with_state(state: StoryFeedState) -> Self {
        Self::with_state_and_wake(state, Arc::new(|| {}))
    }

    /// Creates a feed with an explicit initial state and wake callback.
    #[must_use]
    pub fn with_state_and_wake(state: StoryFeedState, wake: StoryWakeFn) -> Self {
        Self {
            inner: Arc::new(StoryFeedInner {
                state: Mutex::new(state),
                active_readers: AtomicUsize::new(0),
                refresh_requested: AtomicBool::new(false),
                snapshots_built: AtomicU64::new(0),
                wake,
            }),
        }
    }

    /// Registers an active publisher reader that keeps snapshots alive until dropped.
    #[must_use]
    pub fn open_reader(&self) -> StoryFeedReader {
        self.inner.active_readers.fetch_add(1, Ordering::AcqRel);
        StoryFeedReader {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Peeks at the present [`StoryFeedState`] without registering as a reader.
    #[must_use]
    pub fn state(&self) -> StoryFeedState {
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Whether at least one publisher currently holds a [`StoryFeedReader`].
    #[must_use]
    pub fn has_reader(&self) -> bool {
        self.inner.active_readers.load(Ordering::Acquire) > 0
    }

    /// Total number of snapshots published into this feed by the worker.
    #[must_use]
    pub fn snapshots_built(&self) -> u64 {
        self.inner.snapshots_built.load(Ordering::Acquire)
    }
}

/// Active reader guard held by `StoriesNodeService` while a home publishes.
///
/// Dropping the last reader clears any `Ready` snapshot back to `Loading` (while
/// preserving `Off`) so the worker stops building snapshots while no home
/// publishes and the first request after a later start triggers a fresh build.
pub struct StoryFeedReader {
    inner: Arc<StoryFeedInner>,
}

impl fmt::Debug for StoryFeedReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoryFeedReader")
            .field("active_readers", &self.inner.active_readers.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl StoryFeedReader {
    /// Takes a cheap clone of the present [`StoryFeedState`] without disk I/O.
    #[must_use]
    pub fn state(&self) -> StoryFeedState {
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Signals the stories worker to build a snapshot without blocking.
    pub fn request_snapshot(&self) {
        self.inner.refresh_requested.store(true, Ordering::Release);
        (self.inner.wake)();
    }
}

impl Drop for StoryFeedReader {
    fn drop(&mut self) {
        let prev = self.inner.active_readers.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let mut guard = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            if matches!(*guard, StoryFeedState::Ready(_)) {
                *guard = StoryFeedState::Loading;
            }
        }
    }
}

/// Single-writer handle owned exclusively by the stories worker thread.
#[derive(Clone)]
pub(super) struct StoryFeedWriter {
    inner: Arc<StoryFeedInner>,
}

impl StoryFeedWriter {
    pub(super) fn has_reader(&self) -> bool {
        self.inner.active_readers.load(Ordering::Acquire) > 0
    }

    pub(super) fn take_refresh_requested(&self) -> bool {
        self.inner.refresh_requested.swap(false, Ordering::AcqRel)
    }

    pub(super) fn is_ready(&self) -> bool {
        let guard = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        matches!(*guard, StoryFeedState::Ready(_))
    }

    pub(super) fn publish_ready(&self, snapshot: Arc<StorySnapshot>) {
        if !self.has_reader() {
            return;
        }
        let mut guard = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.has_reader() {
            return;
        }
        *guard = StoryFeedState::Ready(snapshot);
        self.inner.snapshots_built.fetch_add(1, Ordering::AcqRel);
    }

    pub(super) fn publish_off(&self) {
        let mut guard = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = StoryFeedState::Off;
    }
}
