use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    FolderEntry, FolderListOutcome, FolderListReply, FolderListRequest, MAX_FOLDER_LIST_ENTRIES,
    MAX_FOLDER_LIST_RECENT, folder_list_error_reply, validate_folder_abs_path, validate_folder_entry_name,
    validate_folder_list_request_path,
};

pub const DEFAULT_FOLDER_LIST_NODE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_INFLIGHT_FOLDER_LISTS: usize = 8;
const MAX_DIR_SCAN_ENTRIES: usize = 10_000;

struct PendingFolderList {
    node_id: String,
    request_id: u64,
    deadline: Instant,
    rx: Receiver<FolderListReply>,
}

struct ActiveWorkerGuard(Arc<AtomicUsize>);

impl Drop for ActiveWorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Off-UI-thread, off-publisher-loop folder listing manager for a home node.
pub(crate) struct FolderListNodeService {
    home_dir: Option<PathBuf>,
    timeout: Duration,
    in_flight: Vec<PendingFolderList>,
    active_workers: Arc<AtomicUsize>,
}

impl Default for FolderListNodeService {
    fn default() -> Self {
        Self::new(crate::user_home_dir(), DEFAULT_FOLDER_LIST_NODE_TIMEOUT)
    }
}

impl FolderListNodeService {
    pub(crate) fn new(home_dir: Option<PathBuf>, timeout: Duration) -> Self {
        Self {
            home_dir,
            timeout,
            in_flight: Vec::new(),
            active_workers: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.in_flight.clear();
    }

    pub(crate) fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Submit a listing request to a worker thread so a slow disk cannot stall sync.
    /// Returns an immediate error reply if the node is already at its concurrency limit.
    pub(crate) fn submit(
        &mut self,
        req: FolderListRequest,
        recent_candidates: Vec<PathBuf>,
    ) -> Option<FolderListReply> {
        if self.in_flight.len() >= MAX_INFLIGHT_FOLDER_LISTS
            || self.active_workers.load(Ordering::Acquire) >= MAX_INFLIGHT_FOLDER_LISTS
        {
            return Some(folder_list_error_reply(
                req.node_id,
                req.request_id,
                FolderListOutcome::Unavailable,
                "",
            ));
        }

        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + self.timeout;
        let home_dir = self.home_dir.clone();
        let node_id = req.node_id.clone();
        let request_id = req.request_id;
        self.active_workers.fetch_add(1, Ordering::AcqRel);
        let guard_counter = Arc::clone(&self.active_workers);
        let spawned = std::thread::Builder::new()
            .name("horizon-folder-list".into())
            .spawn(move || {
                let _guard = ActiveWorkerGuard(guard_counter);
                let reply = list_home_folder(home_dir.as_deref(), &req, &recent_candidates, deadline);
                let _ = tx.send(reply);
            });
        if spawned.is_err() {
            self.active_workers.fetch_sub(1, Ordering::AcqRel);
            return Some(folder_list_error_reply(
                node_id,
                request_id,
                FolderListOutcome::Unavailable,
                "",
            ));
        }
        self.in_flight.push(PendingFolderList {
            node_id,
            request_id,
            deadline,
            rx,
        });
        None
    }

    /// Drain completed or timed-out folder listing replies.
    pub(crate) fn take_ready(&mut self, now: Instant) -> Vec<FolderListReply> {
        let mut ready = Vec::new();
        let mut idx = 0;
        while idx < self.in_flight.len() {
            let outcome = match self.in_flight[idx].rx.try_recv() {
                Ok(reply) => Some(reply),
                Err(TryRecvError::Disconnected) => {
                    let item = &self.in_flight[idx];
                    Some(folder_list_error_reply(
                        item.node_id.clone(),
                        item.request_id,
                        FolderListOutcome::Unavailable,
                        "",
                    ))
                }
                Err(TryRecvError::Empty) if now >= self.in_flight[idx].deadline => {
                    let item = &self.in_flight[idx];
                    Some(folder_list_error_reply(
                        item.node_id.clone(),
                        item.request_id,
                        FolderListOutcome::Unavailable,
                        "",
                    ))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(reply) = outcome {
                ready.push(reply);
                self.in_flight.swap_remove(idx);
            } else {
                idx += 1;
            }
        }
        ready
    }
}

/// List one level of one directory confined to `home_dir` and its subfolders.
#[must_use]
pub fn list_home_folder(
    home_dir: Option<&Path>,
    req: &FolderListRequest,
    recent_candidates: &[PathBuf],
    deadline: Instant,
) -> FolderListReply {
    let Some(home_dir) = home_dir else {
        return folder_list_error_reply(&req.node_id, req.request_id, FolderListOutcome::Unavailable, "");
    };
    let Ok(canon_home) = std::fs::canonicalize(home_dir) else {
        return folder_list_error_reply(&req.node_id, req.request_id, FolderListOutcome::Unavailable, "");
    };
    let Some(home_str) = path_to_wire_string(&canon_home, "folder_list_reply.home") else {
        return folder_list_error_reply(&req.node_id, req.request_id, FolderListOutcome::Unavailable, "");
    };
    if validate_folder_list_request_path(&req.path).is_err() {
        return folder_list_error_reply(&req.node_id, req.request_id, FolderListOutcome::Invalid, &home_str);
    }

    let target_raw = if req.path.is_empty() {
        canon_home.clone()
    } else {
        PathBuf::from(&req.path)
    };
    let canon_target = match std::fs::canonicalize(&target_raw) {
        Ok(path) => path,
        Err(err) => {
            return folder_list_error_reply(&req.node_id, req.request_id, io_error_outcome(err.kind()), &home_str);
        }
    };
    if !canon_target.starts_with(&canon_home) {
        return folder_list_error_reply(&req.node_id, req.request_id, FolderListOutcome::Denied, &home_str);
    }
    let Some(target_str) = path_to_wire_string(&canon_target, "folder_list_reply.path") else {
        return folder_list_error_reply(&req.node_id, req.request_id, FolderListOutcome::Invalid, &home_str);
    };

    let meta = match std::fs::metadata(&canon_target) {
        Ok(m) => m,
        Err(err) => {
            return folder_list_error_reply(&req.node_id, req.request_id, io_error_outcome(err.kind()), &home_str);
        }
    };
    if !meta.is_dir() {
        return folder_list_error_reply(
            &req.node_id,
            req.request_id,
            FolderListOutcome::NotADirectory,
            &home_str,
        );
    }
    let read_dir = match std::fs::read_dir(&canon_target) {
        Ok(rd) => rd,
        Err(err) => {
            return folder_list_error_reply(&req.node_id, req.request_id, io_error_outcome(err.kind()), &home_str);
        }
    };

    let Some((entries, truncated)) = collect_dir_entries(read_dir, &canon_home, req.show_hidden, deadline) else {
        return folder_list_error_reply(&req.node_id, req.request_id, FolderListOutcome::Unavailable, &home_str);
    };

    let parent = if canon_target == canon_home {
        String::new()
    } else {
        canon_target
            .parent()
            .filter(|p| p.starts_with(&canon_home))
            .and_then(|p| path_to_wire_string(p, "folder_list_reply.parent"))
            .unwrap_or_default()
    };
    let recent = if req.path.is_empty() {
        collect_recent_folders(&canon_home, recent_candidates)
    } else {
        Vec::new()
    };

    FolderListReply {
        node_id: req.node_id.clone(),
        request_id: req.request_id,
        outcome: FolderListOutcome::Ok as i32,
        path: target_str,
        parent,
        entries,
        truncated,
        recent,
        home: home_str,
    }
}

fn collect_dir_entries(
    read_dir: std::fs::ReadDir,
    canon_home: &Path,
    show_hidden: bool,
    deadline: Instant,
) -> Option<(Vec<FolderEntry>, bool)> {
    let mut entries = Vec::new();
    let mut truncated = false;
    for (scanned, item) in read_dir.enumerate() {
        if scanned >= MAX_DIR_SCAN_ENTRIES {
            truncated = true;
            break;
        }
        if scanned % 64 == 0 && Instant::now() >= deadline {
            return None;
        }
        let Ok(entry) = item else { continue };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else { continue };
        if (!show_hidden && name.starts_with('.')) || validate_folder_entry_name(name).is_err() {
            continue;
        }
        let Ok(file_type) = entry.file_type() else { continue };
        let is_allowed_dir = if file_type.is_dir() {
            true
        } else if file_type.is_symlink() {
            std::fs::canonicalize(entry.path()).is_ok_and(|target| target.starts_with(canon_home) && target.is_dir())
        } else {
            false
        };
        if !is_allowed_dir {
            continue;
        }
        let is_git_repo = std::fs::symlink_metadata(entry.path().join(".git")).is_ok();
        entries.push(FolderEntry {
            name: name.to_string(),
            is_git_repo,
        });
        if entries.len() >= MAX_FOLDER_LIST_ENTRIES * 2 {
            sort_entries(&mut entries);
            entries.truncate(MAX_FOLDER_LIST_ENTRIES);
            truncated = true;
        }
    }
    sort_entries(&mut entries);
    if entries.len() > MAX_FOLDER_LIST_ENTRIES {
        entries.truncate(MAX_FOLDER_LIST_ENTRIES);
        truncated = true;
    }
    Some((entries, truncated))
}

fn sort_entries(entries: &mut [FolderEntry]) {
    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn collect_recent_folders(canon_home: &Path, candidates: &[PathBuf]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for candidate in candidates {
        if out.len() >= MAX_FOLDER_LIST_RECENT {
            break;
        }
        let Ok(canon) = std::fs::canonicalize(candidate) else {
            continue;
        };
        if !canon.starts_with(canon_home) || !std::fs::metadata(&canon).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let Some(wire) = path_to_wire_string(&canon, "folder_list_reply.recent") else {
            continue;
        };
        if seen.insert(wire.clone()) {
            out.push(wire);
        }
    }
    out
}

fn path_to_wire_string(path: &Path, field: &'static str) -> Option<String> {
    let s = path.to_str()?;
    validate_folder_abs_path(s, field).ok()?;
    Some(s.to_string())
}

fn io_error_outcome(kind: ErrorKind) -> FolderListOutcome {
    match kind {
        ErrorKind::NotFound => FolderListOutcome::NotFound,
        ErrorKind::NotADirectory => FolderListOutcome::NotADirectory,
        ErrorKind::PermissionDenied => FolderListOutcome::Denied,
        _ => FolderListOutcome::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    fn mk_req(path: impl Into<String>, show_hidden: bool) -> FolderListRequest {
        FolderListRequest {
            node_id: "home-1".into(),
            request_id: 1,
            path: path.into(),
            show_hidden,
        }
    }

    fn setup_home() -> (TempDir, PathBuf, PathBuf) {
        let base = TempDir::new().expect("tempdir");
        let home = base.path().join("home");
        let outside = base.path().join("outside");
        fs::create_dir_all(&home).expect("home");
        fs::create_dir_all(&outside).expect("outside");
        (base, home, outside)
    }

    #[test]
    fn sync_folder_list_lists_only_directories_sorted_with_hidden_and_git_flags() {
        let (_base, home, _outside) = setup_home();
        fs::create_dir_all(home.join("zeta")).expect("zeta");
        fs::create_dir_all(home.join("Alpha/.git")).expect("Alpha");
        fs::create_dir_all(home.join("beta")).expect("beta");
        fs::create_dir_all(home.join(".hidden-dir")).expect("hidden");
        fs::write(home.join("plain-file.txt"), b"hello").expect("file");
        fs::write(home.join(".hidden-file"), b"secret").expect("hidden file");
        // Non-UTF-8 directory name must be skipped cleanly.
        let non_utf8 = home.join(OsStr::from_bytes(b"bad-\xff-name"));
        let _ = fs::create_dir(&non_utf8);

        let reply = list_home_folder(
            Some(&home),
            &mk_req("", false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(reply.outcome, FolderListOutcome::Ok as i32);
        assert_eq!(reply.path, fs::canonicalize(&home).expect("canon").to_string_lossy());
        assert_eq!(reply.home, reply.path);
        assert!(reply.parent.is_empty());
        assert!(!reply.truncated);
        let names: Vec<(&str, bool)> = reply.entries.iter().map(|e| (e.name.as_str(), e.is_git_repo)).collect();
        assert_eq!(names, vec![("Alpha", true), ("beta", false), ("zeta", false)]);

        let reply_hidden = list_home_folder(
            Some(&home),
            &mk_req("", true),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(reply_hidden.outcome, FolderListOutcome::Ok as i32);
        let hidden_names: Vec<&str> = reply_hidden.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(hidden_names, vec![".hidden-dir", "Alpha", "beta", "zeta"]);
    }

    #[test]
    fn sync_folder_list_truncates_at_500_sorted_entries() {
        let (_base, home, _outside) = setup_home();
        for idx in 0..520 {
            fs::create_dir(home.join(format!("dir-{idx:04}"))).expect("mkdir");
        }
        let reply = list_home_folder(
            Some(&home),
            &mk_req("", false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(reply.outcome, FolderListOutcome::Ok as i32);
        assert!(reply.truncated);
        assert_eq!(reply.entries.len(), MAX_FOLDER_LIST_ENTRIES);
        assert_eq!(reply.entries[0].name, "dir-0000");
        assert_eq!(reply.entries[499].name, "dir-0499");
    }

    #[test]
    fn sync_folder_list_enforces_home_confinement_and_symlink_rules() {
        let (_base, home, outside) = setup_home();
        let inside_target = home.join("projects/repo");
        fs::create_dir_all(&inside_target).expect("inside_target");
        fs::create_dir_all(inside_target.join("nested")).expect("nested");
        fs::create_dir_all(outside.join("secret")).expect("outside secret");

        let link_inside = home.join("shortcut");
        symlink(&inside_target, &link_inside).expect("link_inside");
        let link_outside = home.join("escape");
        symlink(&outside, &link_outside).expect("link_outside");

        // Direct path outside home -> Denied.
        let out_reply = list_home_folder(
            Some(&home),
            &mk_req(outside.to_string_lossy(), false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(out_reply.outcome, FolderListOutcome::Denied as i32);
        assert!(out_reply.path.is_empty());
        assert!(out_reply.entries.is_empty());

        // Symlink leaving home -> Denied.
        let esc_reply = list_home_folder(
            Some(&home),
            &mk_req(link_outside.to_string_lossy(), false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(esc_reply.outcome, FolderListOutcome::Denied as i32);
        assert!(esc_reply.path.is_empty());

        // Symlink staying inside home -> listed as its canonical target with parent inside home.
        let in_reply = list_home_folder(
            Some(&home),
            &mk_req(link_inside.to_string_lossy(), false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(in_reply.outcome, FolderListOutcome::Ok as i32);
        let canon_target = fs::canonicalize(&inside_target).expect("canon_target");
        assert_eq!(in_reply.path, canon_target.to_string_lossy());
        assert_eq!(
            in_reply.parent,
            canon_target.parent().expect("parent").to_string_lossy()
        );
        assert_eq!(in_reply.entries.len(), 1);
        assert_eq!(in_reply.entries[0].name, "nested");

        // Listing home includes link_inside but omits link_outside.
        let home_reply = list_home_folder(
            Some(&home),
            &mk_req("", false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        let names: Vec<&str> = home_reply.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"shortcut"));
        assert!(!names.contains(&"escape"));
    }

    #[test]
    fn sync_folder_list_reports_not_found_and_not_a_directory() {
        let (_base, home, _outside) = setup_home();
        let file = home.join("readme.md");
        fs::write(&file, b"hi").expect("file");

        let missing = list_home_folder(
            Some(&home),
            &mk_req(home.join("no-such-dir").to_string_lossy(), false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(missing.outcome, FolderListOutcome::NotFound as i32);
        assert!(missing.path.is_empty());

        let not_dir = list_home_folder(
            Some(&home),
            &mk_req(file.to_string_lossy(), false),
            &[],
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(not_dir.outcome, FolderListOutcome::NotADirectory as i32);
        assert!(not_dir.path.is_empty());
    }

    #[test]
    fn sync_folder_list_recent_is_bounded_deduped_inside_home_and_only_on_empty_path() {
        let (_base, home, outside) = setup_home();
        let mut candidates = Vec::new();
        candidates.push(outside.clone());
        candidates.push(home.join("missing-recent"));
        let file = home.join("file.txt");
        fs::write(&file, b"x").expect("file");
        candidates.push(file);
        for i in 0..16 {
            let d = home.join(format!("proj-{i:02}"));
            fs::create_dir(&d).expect("mkdir");
            candidates.push(d.clone());
            if i == 0 {
                candidates.push(d); // duplicate
            }
        }

        let first_page = list_home_folder(
            Some(&home),
            &mk_req("", false),
            &candidates,
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(first_page.outcome, FolderListOutcome::Ok as i32);
        assert_eq!(first_page.recent.len(), MAX_FOLDER_LIST_RECENT);
        let canon_home = fs::canonicalize(&home).expect("canon_home");
        assert!(first_page.recent.iter().all(|p| Path::new(p).starts_with(&canon_home)));
        assert_eq!(first_page.recent[0], canon_home.join("proj-00").to_string_lossy());
        assert_eq!(first_page.recent[1], canon_home.join("proj-01").to_string_lossy());

        let sub_page = list_home_folder(
            Some(&home),
            &mk_req(home.join("proj-00").to_string_lossy(), false),
            &candidates,
            Instant::now() + Duration::from_secs(3),
        );
        assert_eq!(sub_page.outcome, FolderListOutcome::Ok as i32);
        assert!(sub_page.recent.is_empty());
    }

    #[test]
    fn sync_folder_list_worker_service_runs_off_thread_and_returns_reply() {
        let (_base, home, _outside) = setup_home();
        fs::create_dir(home.join("work")).expect("work");
        let mut svc = FolderListNodeService::new(Some(home), Duration::from_secs(3));
        assert!(svc.submit(mk_req("", false), Vec::new()).is_none());

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut replies = Vec::new();
        while Instant::now() < deadline && replies.is_empty() {
            replies = svc.take_ready(Instant::now());
            if replies.is_empty() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].outcome, FolderListOutcome::Ok as i32);
        assert_eq!(replies[0].entries.len(), 1);
        assert_eq!(replies[0].entries[0].name, "work");
    }
}
