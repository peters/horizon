//! Decides which sent pictures get a copy, and which copies leave the folder.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use rustix::fs::{AtFlags, Dir, unlinkat};
use rustix::process::getuid;

use super::{
    KeepOutcome, KeptFile, is_copy_name, is_panel_folder, is_part_name, keep_copy, kept_root, open_folder, stat_kept,
};
use crate::agent_work::AgentSentPicture;
use crate::sync::panel_upload::upload_root;

/// The limits of the folder of all copies. Tests use smaller values.
#[derive(Clone, Copy, Debug)]
pub(in crate::conversation_assets) struct KeepLimits {
    pub max_age: Duration,
    /// The bytes of the copies of all panels.
    pub max_bytes: u64,
    /// The bytes that stay free on the disk after a copy.
    pub min_free_bytes: u64,
    /// The pictures and the bytes of one pass. The same thread reads the state of the agents.
    pub pass_pictures: usize,
    pub pass_bytes: u64,
    pub clean_every: Duration,
}

impl Default for KeepLimits {
    fn default() -> Self {
        Self {
            max_age: Duration::from_hours(30 * 24),
            max_bytes: 1024 * 1024 * 1024,
            min_free_bytes: 1024 * 1024 * 1024,
            pass_pictures: 8,
            pass_bytes: 32 * 1024 * 1024,
            clean_every: Duration::from_hours(6),
        }
    }
}

/// An unfinished copy with this age has no writer.
const STALE_PART_AGE: Duration = Duration::from_hours(1);

/// Keeps a copy of each picture that a local agent sends. Use it only on a worker thread.
pub struct SentPictureKeeper {
    root: Option<PathBuf>,
    home: Option<PathBuf>,
    limits: KeepLimits,
    seen: HashMap<String, Arc<Vec<AgentSentPicture>>>,
    waiting: Vec<(String, PathBuf)>,
    cleaned: Option<Instant>,
}

impl SentPictureKeeper {
    /// The keeper for the copies of the user with the home folder `home`.
    #[must_use]
    pub fn for_home(home: Option<&Path>) -> Self {
        // The cache variable belongs to the user of this process, not to a different home folder.
        let own_home = home.is_some() && home == crate::user_home_dir().as_deref();
        let cache = own_home
            .then(|| std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from))
            .flatten();
        Self {
            root: home.map(|home| kept_root(&upload_root(home, cache))),
            home: home.map(Path::to_path_buf),
            limits: KeepLimits::default(),
            seen: HashMap::new(),
            waiting: Vec::new(),
            cleaned: None,
        }
    }

    #[cfg(test)]
    pub(in crate::conversation_assets) fn with_limits(mut self, limits: KeepLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Copy the new pictures in `sent`, which has the sent pictures for each panel.
    ///
    /// One pass has a limit, and the newest picture comes first. The next pass continues.
    pub fn pass(&mut self, sent: &HashMap<String, Arc<Vec<AgentSentPicture>>>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.add_new(sent);
        let mut bytes = 0;
        for _ in 0..self.limits.pass_pictures {
            if bytes >= self.limits.pass_bytes {
                break;
            }
            let Some((panel, path)) = self.waiting.pop() else {
                break;
            };
            match keep_copy(&root, self.home.as_deref(), &panel, &path, self.limits.min_free_bytes) {
                KeepOutcome::Written(written) => bytes += written,
                KeepOutcome::Unchanged => {}
                KeepOutcome::Skipped(reason) => tracing::debug!(panel, reason, "no copy of a sent picture"),
            }
        }
        let due = self
            .cleaned
            .is_none_or(|cleaned| cleaned.elapsed() >= self.limits.clean_every);
        if bytes > 0 || due {
            self.cleaned = Some(Instant::now());
            clean(&root, &self.limits, SystemTime::now());
        }
    }

    fn add_new(&mut self, sent: &HashMap<String, Arc<Vec<AgentSentPicture>>>) {
        self.seen.retain(|panel, _| sent.contains_key(panel));
        for (panel, pictures) in sent {
            let before = self.seen.insert(panel.clone(), Arc::clone(pictures));
            if before.as_ref().is_some_and(|before| Arc::ptr_eq(before, pictures)) {
                continue;
            }
            for picture in pictures.iter() {
                if before.as_ref().is_some_and(|before| before.contains(picture)) {
                    continue;
                }
                let next = (panel.clone(), picture.path.clone());
                // A picture that was sent again goes to the end, where the newest pictures are.
                self.waiting.retain(|waiting| *waiting != next);
                self.waiting.push(next);
            }
        }
    }
}

/// Delete the copies that are too old, and then the oldest copies above the size limit.
pub(in crate::conversation_assets) fn clean(root: &Path, limits: &KeepLimits, now: SystemTime) {
    let uid = getuid().as_raw();
    let Ok((top, _)) = open_folder(root, None, false, uid) else {
        return;
    };
    let age = |file: &KeptFile| now.duration_since(file.written).unwrap_or_default();
    let mut kept = Vec::new();
    for panel in names(&top).into_iter().filter(|name| is_panel_folder(name)) {
        let Ok((dir, _)) = open_folder(root, Some(&panel), false, uid) else {
            continue;
        };
        for name in names(&dir) {
            let Some(file) = stat_kept(&dir, &panel, &name) else {
                continue;
            };
            let old = (is_copy_name(&name) && age(&file) > limits.max_age)
                || (is_part_name(&name) && age(&file) > STALE_PART_AGE);
            if old {
                let _ = unlinkat(&dir, name.as_str(), AtFlags::empty());
            } else if is_copy_name(&name) {
                kept.push(file);
            }
        }
    }
    kept.sort_by_key(|file| file.written);
    let mut total: u64 = kept.iter().map(|file| file.bytes).sum();
    for file in kept {
        if total <= limits.max_bytes {
            break;
        }
        if let Ok((dir, _)) = open_folder(root, Some(&file.panel), false, uid)
            && unlinkat(&dir, file.name.as_str(), AtFlags::empty()).is_ok()
        {
            total = total.saturating_sub(file.bytes);
        }
    }
}

fn names(dir: &OwnedFd) -> Vec<String> {
    let Ok(entries) = Dir::read_from(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str().ok().map(str::to_owned))
        .collect()
}
