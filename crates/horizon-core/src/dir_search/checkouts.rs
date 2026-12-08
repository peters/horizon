//! Background discovery of local Git checkouts below the home folder.
//!
//! Reads Git metadata from regular files only (no subprocesses), bounded by
//! folder-entry visits, checkout count, depth, file size, and macOS
//! guarded-folder rules.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::SKIP_NAMES;
use super::guard::{GUARDED, guarded_below, guarded_for_search, outside_guarded, own_home, resolved, small_file};
use super::remote::{RemoteName, origin_url, parse_remote_url};

/// How deep below the home folder a checkout is looked for:
/// `~/github/owner/name` is three.
pub const DEPTH: usize = 4;

/// The most checkouts kept; a home with more is searched no further.
pub const LIMIT: usize = 2_000;

/// The most folder entries read while looking, so a huge home never keeps the
/// search busy.
pub const VISITS: usize = 50_000;

/// Folders that usually hold checkouts, read first so a full home reaches them.
const FIRST: [&str; 5] = ["github", "code", "src", "projects", "dev"];

/// The most searches for checkouts whose threads still run at the same time.
const SEARCHES: usize = 2;

/// Number of newly discovered checkouts that triggers an incremental batch.
const BATCH_SIZE: usize = 32;

/// Maximum interval between incremental batches when checkouts are pending.
const BATCH_INTERVAL: Duration = Duration::from_millis(250);

/// How many background checkout searches currently run.
static SEARCHING: AtomicUsize = AtomicUsize::new(0);

/// A local folder containing a Git repository or worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    pub path: PathBuf,
    pub name: String,
    pub remote: Option<RemoteName>,
    pub branch: Option<String>,
}

/// Which walk bound stopped the search before every folder was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundHit {
    /// The folder-entry visit cap was reached.
    Visits,
    /// The checkout count cap was reached.
    Checkouts,
}

/// Completed result of a checkout search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutSearchResult {
    pub checkouts: Vec<Checkout>,
    pub bound_hit: Option<BoundHit>,
}

/// Progress and completion messages emitted by [`spawn_checkout_search`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckoutSearchEvent {
    /// Newly discovered checkouts found while the walk is still running.
    Batch(Vec<Checkout>),
    /// The walk completed (or hit a bound). Carries the deduplicated, sorted
    /// list and whether a bound stopped the walk early.
    Done(CheckoutSearchResult),
}

/// Walk limits for a checkout search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkLimits {
    pub max_depth: usize,
    pub max_checkouts: usize,
    pub max_visits: usize,
}

impl Default for WalkLimits {
    fn default() -> Self {
        Self {
            max_depth: DEPTH,
            max_checkouts: LIMIT,
            max_visits: VISITS,
        }
    }
}

/// Cooperative cancellation handle for a running checkout search.
///
/// Calling [`Self::cancel`] (or dropping the [`CheckoutSearch`] receiver) stops
/// the walk at the next folder or entry check.
#[derive(Clone, Debug, Default)]
pub struct CheckoutSearchCancel {
    cancelled: Arc<AtomicBool>,
}

impl CheckoutSearchCancel {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Receiver and cancel handle for a running background checkout search.
///
/// Dropping this handle cancels the background walk at the next folder check.
pub struct CheckoutSearch {
    receiver: mpsc::Receiver<CheckoutSearchEvent>,
    cancel: CheckoutSearchCancel,
}

impl CheckoutSearch {
    /// Clone the cancel handle so another owner can stop the walk.
    #[must_use]
    pub fn cancel_handle(&self) -> CheckoutSearchCancel {
        self.cancel.clone()
    }

    /// Stop the background walk at the next folder or entry check.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Non-blocking receive for UI polling.
    ///
    /// # Errors
    /// Returns [`mpsc::TryRecvError`] when no event is ready or the worker
    /// finished and closed the channel.
    pub fn try_recv(&self) -> Result<CheckoutSearchEvent, mpsc::TryRecvError> {
        self.receiver.try_recv()
    }

    /// Block until the next event arrives or the channel closes.
    ///
    /// # Errors
    /// Returns [`mpsc::RecvError`] when the worker finished and closed the
    /// channel.
    pub fn recv(&self) -> Result<CheckoutSearchEvent, mpsc::RecvError> {
        self.receiver.recv()
    }

    /// Block until the next event arrives, `timeout` elapses, or the channel
    /// closes.
    ///
    /// # Errors
    /// Returns [`mpsc::RecvTimeoutError`] on timeout or disconnect.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<CheckoutSearchEvent, mpsc::RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }
}

impl Drop for CheckoutSearch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// UI-owned cache of the last completed checkout search and its age.
#[derive(Clone, Debug, Default)]
pub struct CheckoutCache {
    result: Option<CheckoutSearchResult>,
    updated_at: Option<Instant>,
}

impl CheckoutCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a completed search result stamped at `now`.
    pub fn update_at(&mut self, result: CheckoutSearchResult, now: Instant) {
        self.result = Some(result);
        self.updated_at = Some(now);
    }

    /// Store a completed search result stamped at `Instant::now()`.
    pub fn update(&mut self, result: CheckoutSearchResult) {
        self.update_at(result, Instant::now());
    }

    /// Cached checkouts, or an empty slice before any search finishes.
    #[must_use]
    pub fn checkouts(&self) -> &[Checkout] {
        self.result.as_ref().map_or(&[], |res| res.checkouts.as_slice())
    }

    /// Last completed search result, if any.
    #[must_use]
    pub fn result(&self) -> Option<&CheckoutSearchResult> {
        self.result.as_ref()
    }

    /// Age of the cached result at `now`, or `None` if empty.
    #[must_use]
    pub fn age_at(&self, now: Instant) -> Option<Duration> {
        self.updated_at.map(|updated| now.saturating_duration_since(updated))
    }

    /// Age of the cached result right now, or `None` if empty.
    #[must_use]
    pub fn age(&self) -> Option<Duration> {
        self.age_at(Instant::now())
    }

    /// Whether the cache is empty or at least `max_age` old at `now`.
    #[must_use]
    pub fn is_stale_at(&self, max_age: Duration, now: Instant) -> bool {
        self.age_at(now).is_none_or(|age| age >= max_age)
    }

    /// Whether the cache is empty or at least `max_age` old.
    #[must_use]
    pub fn is_stale(&self, max_age: Duration) -> bool {
        self.is_stale_at(max_age, Instant::now())
    }

    /// Drop the cached result.
    pub fn clear(&mut self) {
        self.result = None;
        self.updated_at = None;
    }
}

/// Start a background search for Git checkouts below the user's home folder.
///
/// Returns `None` when [`SEARCHES`] background searches are already running.
#[must_use]
pub fn spawn_checkout_search() -> Option<CheckoutSearch> {
    spawn_checkout_search_root(own_home(), WalkLimits::default(), None)
}

/// Start a background search for Git checkouts below the user's home folder,
/// invoking `on_event` on the worker thread each time a batch or final result
/// is queued.
///
/// Returns `None` when [`SEARCHES`] background searches are already running.
#[must_use]
pub fn spawn_checkout_search_notifying(on_event: impl Fn() + Send + 'static) -> Option<CheckoutSearch> {
    spawn_checkout_search_root(own_home(), WalkLimits::default(), Some(Box::new(on_event)))
}

/// Start a background search for Git checkouts below `root`.
///
/// Returns `None` when [`SEARCHES`] background searches are already running.
#[must_use]
pub fn spawn_checkout_search_in(root: PathBuf) -> Option<CheckoutSearch> {
    spawn_checkout_search_root(Some(root), WalkLimits::default(), None)
}

fn spawn_checkout_search_root(
    root: Option<PathBuf>,
    limits: WalkLimits,
    on_event: Option<Box<dyn Fn() + Send>>,
) -> Option<CheckoutSearch> {
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            SEARCHING.fetch_sub(1, Ordering::AcqRel);
        }
    }

    if SEARCHING.fetch_add(1, Ordering::AcqRel) >= SEARCHES {
        SEARCHING.fetch_sub(1, Ordering::AcqRel);
        return None;
    }

    let (sender, receiver) = mpsc::channel();
    let cancel = CheckoutSearchCancel::new();
    let worker_cancel = cancel.clone();
    let running = Running;

    std::thread::spawn(move || {
        let _running = running;
        let Some(home) = root else {
            if sender
                .send(CheckoutSearchEvent::Done(CheckoutSearchResult {
                    checkouts: Vec::new(),
                    bound_hit: None,
                }))
                .is_ok()
                && let Some(notify) = &on_event
            {
                notify();
            }
            return;
        };

        let mut pending: Vec<Checkout> = Vec::new();
        let mut last_flush = Instant::now();
        let guarded = guarded_for_search(&home);
        let result = walk_checkouts(&home, &guarded, limits, &worker_cancel, &mut |checkout| {
            pending.push(checkout.clone());
            if pending.len() >= BATCH_SIZE || last_flush.elapsed() >= BATCH_INTERVAL {
                last_flush = Instant::now();
                if sender
                    .send(CheckoutSearchEvent::Batch(std::mem::take(&mut pending)))
                    .is_err()
                {
                    worker_cancel.cancel();
                    return false;
                }
                if let Some(notify) = &on_event {
                    notify();
                }
            }
            true
        });

        if !worker_cancel.is_cancelled()
            && sender.send(CheckoutSearchEvent::Done(result)).is_ok()
            && let Some(notify) = &on_event
        {
            notify();
        }
    });

    Some(CheckoutSearch { receiver, cancel })
}

/// Synchronously find Git checkouts below `root` with default bounds.
#[must_use]
pub fn checkouts(root: &Path) -> CheckoutSearchResult {
    let cancel = CheckoutSearchCancel::new();
    checkouts_with_limits(root, WalkLimits::default(), &cancel)
}

/// Synchronously find Git checkouts below `root` with explicit bounds and
/// cancellation handle.
#[must_use]
pub fn checkouts_with_limits(root: &Path, limits: WalkLimits, cancel: &CheckoutSearchCancel) -> CheckoutSearchResult {
    let guarded = guarded_for_search(root);
    walk_checkouts(root, &guarded, limits, cancel, &mut |_| true)
}

/// Read the checkout in `path`, or `None` when it holds no repository.
///
/// On macOS nothing is read in the folders macOS guards below the home folder
/// unless the path itself lies inside one; such a folder itself, or a link into
/// one, is not read as a checkout.
#[must_use]
pub fn checkout_in(path: &Path) -> Option<Checkout> {
    let guarded = own_home().map(|home| guarded_below(&home)).unwrap_or_default();
    checkout_outside(path, &guarded)
}

fn checkout_outside(path: &Path, guarded: &[PathBuf]) -> Option<Checkout> {
    outside_guarded(path, guarded)
        .then(|| read_checkout(path, guarded))
        .flatten()
}

struct WalkState<'a> {
    root: &'a Path,
    guarded: &'a [PathBuf],
    limits: WalkLimits,
    cancel: &'a CheckoutSearchCancel,
    found: Vec<Checkout>,
    bound_hit: Option<BoundHit>,
    preferred: VecDeque<(PathBuf, usize)>,
    queue: VecDeque<(PathBuf, usize)>,
    seen: HashSet<PathBuf>,
    visits: usize,
}

impl<'a> WalkState<'a> {
    fn new(root: &'a Path, guarded: &'a [PathBuf], limits: WalkLimits, cancel: &'a CheckoutSearchCancel) -> Self {
        let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
        Self {
            root,
            guarded,
            limits,
            cancel,
            found: Vec::new(),
            bound_hit: None,
            preferred: VecDeque::new(),
            queue: VecDeque::from([(root.to_owned(), 0)]),
            seen: HashSet::from([canonical_root]),
            visits: 0,
        }
    }

    fn seed_preferred(&mut self, on_found: &mut dyn FnMut(&Checkout) -> bool) -> bool {
        for name in FIRST {
            if self.cancel.is_cancelled() {
                return false;
            }
            if self.found.len() >= self.limits.max_checkouts {
                self.bound_hit = Some(BoundHit::Checkouts);
                return true;
            }
            let place = self.root.join(name);
            if let Some(real) = resolved(&place, self.guarded)
                && real.is_dir()
                && self.seen.insert(real)
            {
                if let Some(checkout) = read_checkout(&place, self.guarded) {
                    let keep_going = on_found(&checkout);
                    self.found.push(checkout);
                    if !keep_going {
                        return false;
                    }
                } else if self.limits.max_depth > 1 {
                    self.preferred.push_back((place, 1));
                }
            }
        }
        true
    }

    fn collect_children(&mut self, folder: &Path, depth: usize) -> Option<Vec<PathBuf>> {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return Some(Vec::new());
        };

        let mut children = Vec::new();
        for entry_res in entries {
            if self.cancel.is_cancelled() {
                return None;
            }
            if self.visits >= self.limits.max_visits {
                self.bound_hit = Some(BoundHit::Visits);
                break;
            }
            self.visits += 1;

            let Ok(entry) = entry_res else {
                continue;
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') {
                continue;
            }
            if depth == 0 && !self.guarded.is_empty() && GUARDED.iter().any(|g| g.eq_ignore_ascii_case(&name_str)) {
                continue;
            }

            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() && !kind.is_symlink() {
                continue;
            }

            let path = entry.path();
            let Some(place) = resolved(&path, self.guarded) else {
                continue;
            };
            if place.is_dir() && self.seen.insert(place) {
                children.push(path);
            }
        }

        children.sort_by_key(|path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            (depth > 0 || !FIRST.contains(&name.as_str()), path.clone())
        });
        Some(children)
    }

    fn visit_children(
        &mut self,
        folder: &Path,
        depth: usize,
        children: Vec<PathBuf>,
        on_found: &mut dyn FnMut(&Checkout) -> bool,
    ) -> bool {
        let below_preferred = depth > 0 && preferred_root(self.root, folder);
        for child in children {
            if self.cancel.is_cancelled() {
                return false;
            }
            if self.found.len() >= self.limits.max_checkouts {
                self.bound_hit = Some(BoundHit::Checkouts);
                break;
            }

            let skipped = child
                .file_name()
                .is_some_and(|name| SKIP_NAMES.contains(&name.to_string_lossy().as_ref()));

            if let Some(checkout) = read_checkout(&child, self.guarded) {
                let keep_going = on_found(&checkout);
                self.found.push(checkout);
                if !keep_going {
                    return false;
                }
            } else if depth + 1 < self.limits.max_depth && !skipped {
                let first = depth == 0
                    && child
                        .file_name()
                        .is_some_and(|name| FIRST.contains(&name.to_string_lossy().as_ref()));
                if first || below_preferred {
                    self.preferred.push_back((child, depth + 1));
                } else {
                    self.queue.push_back((child, depth + 1));
                }
            }
        }
        true
    }

    fn finish(self, cancelled: bool) -> CheckoutSearchResult {
        CheckoutSearchResult {
            checkouts: settled(self.found),
            bound_hit: if cancelled { None } else { self.bound_hit },
        }
    }
}

fn walk_checkouts(
    root: &Path,
    guarded: &[PathBuf],
    limits: WalkLimits,
    cancel: &CheckoutSearchCancel,
    on_found: &mut dyn FnMut(&Checkout) -> bool,
) -> CheckoutSearchResult {
    if limits.max_depth == 0 || limits.max_checkouts == 0 || limits.max_visits == 0 {
        return CheckoutSearchResult {
            checkouts: Vec::new(),
            bound_hit: None,
        };
    }

    let mut state = WalkState::new(root, guarded, limits, cancel);
    if !state.seed_preferred(on_found) {
        return state.finish(true);
    }

    while state.bound_hit.is_none()
        && !state.cancel.is_cancelled()
        && let Some((folder, depth)) = state.preferred.pop_front().or_else(|| state.queue.pop_front())
    {
        if depth >= state.limits.max_depth {
            continue;
        }
        if state.found.len() >= state.limits.max_checkouts {
            state.bound_hit = Some(BoundHit::Checkouts);
            break;
        }
        if state.visits >= state.limits.max_visits {
            state.bound_hit = Some(BoundHit::Visits);
            break;
        }
        state.visits += 1;

        let Some(children) = state.collect_children(&folder, depth) else {
            return state.finish(true);
        };
        if !state.visit_children(&folder, depth, children, on_found) {
            return state.finish(true);
        }
    }

    let cancelled = state.cancel.is_cancelled();
    state.finish(cancelled)
}

fn preferred_root(root: &Path, folder: &Path) -> bool {
    folder
        .strip_prefix(root)
        .ok()
        .and_then(|below| below.components().next())
        .is_some_and(|first| FIRST.contains(&first.as_os_str().to_string_lossy().as_ref()))
}

fn settled(mut found: Vec<Checkout>) -> Vec<Checkout> {
    let mut places = HashSet::new();
    found.retain(|checkout| {
        places.insert(std::fs::canonicalize(&checkout.path).unwrap_or_else(|_| checkout.path.clone()))
    });
    found.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    found
}

fn read_checkout(path: &Path, guarded: &[PathBuf]) -> Option<Checkout> {
    let dot = path.join(".git");
    std::fs::symlink_metadata(&dot).ok()?;

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    let unread = || Checkout {
        path: path.to_owned(),
        name: name.clone(),
        remote: None,
        branch: None,
    };

    let Some(dot) = resolved(&dot, guarded) else {
        return Some(unread());
    };
    let meta = std::fs::symlink_metadata(&dot).ok()?;
    let git = if meta.is_dir() {
        dot
    } else if meta.is_file() {
        let pointer = small_file(&dot, guarded)?;
        let named = PathBuf::from(pointer.strip_prefix("gitdir:")?.trim());
        let named = if named.is_absolute() { named } else { path.join(named) };
        let Some(git) = resolved(&named, guarded) else {
            return Some(unread());
        };
        git
    } else {
        return None;
    };

    let head = small_file(&git.join("HEAD"), guarded).unwrap_or_default();
    let branch = parse_branch(&head);

    let commondir = small_file(&git.join("commondir"), guarded);
    let common = commondir.map_or_else(
        || Some(git.clone()),
        |common| resolved(&git.join(common.trim()), guarded),
    );
    let config = common
        .as_ref()
        .and_then(|common| small_file(&common.join("config"), guarded))
        .unwrap_or_default();
    let remote = origin_url(&config).and_then(|url| parse_remote_url(&url));

    Some(Checkout {
        path: path.to_owned(),
        name,
        remote,
        branch,
    })
}

fn parse_branch(head: &str) -> Option<String> {
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .filter(|name| !name.is_empty() && *name != ".invalid")
        .map(str::to_owned)
}

#[cfg(test)]
#[path = "checkouts_tests.rs"]
mod tests;
