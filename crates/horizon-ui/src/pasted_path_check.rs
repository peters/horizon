//! Off-UI-thread regular-file check for pasted text that looks like local paths.
//!
//! Only remote panels (mirrored home panels and SSH panels) submit candidates
//! here. The worker checks each path with `symlink_metadata` (and follows a
//! symlink via `metadata`, matching `PanelUploadFile`) and wakes the UI thread
//! with `ctx.request_repaint()`. A short deadline bounds how long the UI waits
//! before falling back to pasting the original text.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::time::{Duration, Instant};

use egui::{Context, ViewportId};
use horizon_core::sync::PanelUploadFile;
use horizon_core::{PanelId, PastedPathCandidate, user_home_dir};

/// Maximum time the UI waits for the local `stat` worker before falling back to
/// pasting the original text unchanged.
pub(crate) const CHECK_DEADLINE: Duration = Duration::from_millis(250);

/// Maximum number of pasted-path checks queued at once.
const MAX_PENDING_CHECKS: usize = 8;

/// Which text-paste entry point produced a candidate, so fallback preserves the
/// exact paste semantics of that entry point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PastedTextKind {
    TerminalEventPaste,
    PrimarySelection,
    /// Native paste text exists on Linux only; tests use it on every platform.
    #[cfg(any(target_os = "linux", test))]
    NativeText,
}

/// Submission parameters for checking whether pasted text names local files.
pub(crate) struct PastedPathSubmission {
    pub(crate) panel_id: PanelId,
    pub(crate) viewport_id: ViewportId,
    pub(crate) kind: PastedTextKind,
    pub(crate) original_text: String,
    pub(crate) candidates: Vec<PastedPathCandidate>,
    pub(crate) allow_any: bool,
}

/// Completed check ready for the frame loop to deliver to its panel.
#[derive(Debug)]
pub(crate) struct CheckedPaste {
    pub(crate) panel_id: PanelId,
    pub(crate) viewport_id: ViewportId,
    pub(crate) kind: PastedTextKind,
    pub(crate) original_text: String,
    /// `Some(paths)` when every candidate resolved to an existing regular file
    /// before the deadline; `None` otherwise.
    pub(crate) files: Option<Vec<PathBuf>>,
}

struct CheckRequest {
    id: u64,
    candidates: Vec<PastedPathCandidate>,
    home_dir: Option<PathBuf>,
    allow_any: bool,
    repaint_ctx: Context,
}

struct CheckResult {
    id: u64,
    files: Option<Vec<PathBuf>>,
}

struct PendingCheck {
    id: u64,
    panel_id: PanelId,
    viewport_id: ViewportId,
    kind: PastedTextKind,
    original_text: String,
    deadline: Instant,
}

/// Lazy-spawned bounded worker that checks whether pasted path candidates name
/// regular files on this machine without touching the filesystem on the UI
/// thread.
#[derive(Default)]
pub(crate) struct PastedPathChecker {
    worker_tx: Option<SyncSender<CheckRequest>>,
    results_rx: Option<Receiver<CheckResult>>,
    next_id: u64,
    pending: VecDeque<PendingCheck>,
    completed: HashMap<u64, Option<Vec<PathBuf>>>,
}

impl PastedPathChecker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Submits a parsed candidate list for off-UI-thread regular-file checks.
    ///
    /// Returns `Err(original_text)` if the bounded queue is full or the worker
    /// thread cannot start, so the caller can immediately fall back to pasting
    /// the original text.
    pub(crate) fn submit(&mut self, ctx: &Context, submission: PastedPathSubmission) -> Result<(), String> {
        self.submit_with_home_dir(ctx, submission, user_home_dir(), Instant::now())
    }

    fn submit_with_home_dir(
        &mut self,
        ctx: &Context,
        submission: PastedPathSubmission,
        home_dir: Option<PathBuf>,
        now: Instant,
    ) -> Result<(), String> {
        if self.pending.len() >= MAX_PENDING_CHECKS {
            return Err(submission.original_text);
        }
        if !self.ensure_worker() {
            return Err(submission.original_text);
        }
        let id = self.next_id.wrapping_add(1).max(1);
        self.next_id = id;
        let request = CheckRequest {
            id,
            candidates: submission.candidates,
            home_dir,
            allow_any: submission.allow_any,
            repaint_ctx: ctx.clone(),
        };
        let send_result = self.worker_tx.as_ref().map(|tx| tx.try_send(request));
        match send_result {
            Some(Ok(())) => {
                self.pending.push_back(PendingCheck {
                    id,
                    panel_id: submission.panel_id,
                    viewport_id: submission.viewport_id,
                    kind: submission.kind,
                    original_text: submission.original_text,
                    deadline: now + CHECK_DEADLINE,
                });
                ctx.request_repaint_after(CHECK_DEADLINE);
                Ok(())
            }
            Some(Err(TrySendError::Full(_))) => Err(submission.original_text),
            Some(Err(TrySendError::Disconnected(_))) | None => {
                self.worker_tx = None;
                self.results_rx = None;
                Err(submission.original_text)
            }
        }
    }

    pub(crate) fn has_pending_for(&self, panel_id: PanelId) -> bool {
        self.pending.iter().any(|item| item.panel_id == panel_id)
    }

    pub(crate) fn cancel_panel(&mut self, panel_id: PanelId) {
        self.pending.retain(|item| {
            let keep = item.panel_id != panel_id;
            if !keep {
                self.completed.remove(&item.id);
            }
            keep
        });
    }

    /// Collects checks whose worker result arrived or whose deadline expired,
    /// preserving FIFO submission order.
    pub(crate) fn poll(&mut self, ctx: &Context, now: Instant) -> Vec<CheckedPaste> {
        let mut disconnected = false;
        if let Some(rx) = &self.results_rx {
            loop {
                match rx.try_recv() {
                    Ok(result) => {
                        if self.pending.iter().any(|item| item.id == result.id) {
                            self.completed.insert(result.id, result.files);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.worker_tx = None;
            self.results_rx = None;
        }

        let mut ready = Vec::new();
        while let Some(front) = self.pending.front() {
            if let Some(files) = self.completed.remove(&front.id) {
                if let Some(item) = self.pending.pop_front() {
                    ready.push(CheckedPaste {
                        panel_id: item.panel_id,
                        viewport_id: item.viewport_id,
                        kind: item.kind,
                        original_text: item.original_text,
                        files,
                    });
                }
            } else if disconnected || now >= front.deadline {
                if let Some(item) = self.pending.pop_front() {
                    ready.push(CheckedPaste {
                        panel_id: item.panel_id,
                        viewport_id: item.viewport_id,
                        kind: item.kind,
                        original_text: item.original_text,
                        files: None,
                    });
                }
            } else {
                ctx.request_repaint_after(front.deadline.saturating_duration_since(now));
                break;
            }
        }
        ready
    }

    #[cfg(test)]
    pub(crate) fn worker_spawned(&self) -> bool {
        self.worker_tx.is_some()
    }

    fn ensure_worker(&mut self) -> bool {
        if self.worker_tx.is_some() {
            return true;
        }
        let (req_tx, req_rx) = mpsc::sync_channel::<CheckRequest>(MAX_PENDING_CHECKS);
        let (res_tx, res_rx) = mpsc::channel::<CheckResult>();
        let spawned = std::thread::Builder::new()
            .name("pasted-path-check".into())
            .spawn(move || run_worker(&req_rx, &res_tx));
        match spawned {
            Ok(_) => {
                self.worker_tx = Some(req_tx);
                self.results_rx = Some(res_rx);
                true
            }
            Err(error) => {
                tracing::warn!(%error, "cannot start pasted path check worker");
                false
            }
        }
    }
}

fn run_worker(req_rx: &Receiver<CheckRequest>, res_tx: &mpsc::Sender<CheckResult>) {
    while let Ok(request) = req_rx.recv() {
        let files = check_all_regular_files(&request.candidates, request.home_dir.as_deref(), request.allow_any);
        let _ = res_tx.send(CheckResult { id: request.id, files });
        request.repaint_ctx.request_repaint();
    }
}

fn check_all_regular_files(
    candidates: &[PastedPathCandidate],
    home_dir: Option<&Path>,
    allow_any: bool,
) -> Option<Vec<PathBuf>> {
    let mut resolved = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let path = candidate.resolve(home_dir)?;
        if !is_regular_local_file(&path) || !home_would_accept(&path, allow_any) {
            return None;
        }
        resolved.push(path);
    }
    Some(resolved)
}

/// The same type, size and empty-file checks that the upload makes before its first send. A file that the home
/// refuses can never be sent, so its path stays pasted text (for example a missing file or a file over the limit).
fn home_would_accept(path: &Path, allow_any: bool) -> bool {
    PanelUploadFile::probe(path, allow_any).is_ok()
}

fn is_regular_local_file(path: &Path) -> bool {
    let Ok(sym_meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if sym_meta.file_type().is_symlink() {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
    } else {
        sym_meta.is_file()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use egui::{Context, ViewportId};
    use horizon_core::{PanelId, PastedPathCandidate};

    use super::{CHECK_DEADLINE, CheckedPaste, PastedPathChecker, PastedPathSubmission, PastedTextKind};

    fn wait_for_result(checker: &mut PastedPathChecker, ctx: &Context) -> CheckedPaste {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut results = checker.poll(ctx, Instant::now());
            if let Some(first) = results.pop() {
                return first;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("pasted path check worker did not respond in time");
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic image";

    #[test]
    fn worker_refuses_files_that_the_home_would_not_accept() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let text = tmp.path().join("notes.txt");
        let mp4 = tmp.path().join("clip.mp4");
        let empty = tmp.path().join("empty.png");
        let image = tmp.path().join("shot.png");
        std::fs::write(&text, "plain text").expect("write text");
        std::fs::write(&mp4, b"\x00\x00\x00\x18ftypmp42").expect("write mp4");
        std::fs::write(&empty, b"").expect("write empty");
        std::fs::write(&image, PNG).expect("write image");

        // Older home (allow_any = false): images/PDF only.
        assert!(super::home_would_accept(&image, false));
        assert!(!super::home_would_accept(&text, false));
        assert!(!super::home_would_accept(&mp4, false));
        assert!(!super::home_would_accept(&empty, false));
        let mixed = [
            PastedPathCandidate::Absolute(image.clone()),
            PastedPathCandidate::Absolute(text.clone()),
        ];
        assert_eq!(super::check_all_regular_files(&mixed, None, false), None);

        // Capable home (allow_any = true): any regular non-empty file up to 2 GiB.
        assert!(super::home_would_accept(&image, true));
        assert!(super::home_would_accept(&text, true));
        assert!(super::home_would_accept(&mp4, true));
        assert!(!super::home_would_accept(&empty, true));
        assert_eq!(
            super::check_all_regular_files(&mixed, None, true),
            Some(vec![image, text])
        );

        let over_2g = tmp.path().join("huge.bin");
        let f = std::fs::File::create(&over_2g).expect("create huge");
        f.set_len(horizon_core::sync::MAX_PANEL_UPLOAD_BYTES + 1)
            .expect("set_len");
        assert!(!super::home_would_accept(&over_2g, true));
    }

    #[test]
    fn worker_accepts_regular_files_and_symlinks_to_regular_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let file_a = tmp.path().join("shot.png");
        let file_b = tmp.path().join("doc.pdf");
        std::fs::write(&file_a, PNG).expect("write a");
        std::fs::write(&file_b, b"%PDF-1.7\nsynthetic").expect("write b");

        let ctx = Context::default();
        let mut checker = PastedPathChecker::new();
        assert!(!checker.worker_spawned());

        checker
            .submit_with_home_dir(
                &ctx,
                PastedPathSubmission {
                    panel_id: PanelId(1),
                    viewport_id: ViewportId::ROOT,
                    kind: PastedTextKind::TerminalEventPaste,
                    original_text: format!("{}\n{}", file_a.display(), file_b.display()),
                    candidates: vec![
                        PastedPathCandidate::Absolute(file_a.clone()),
                        PastedPathCandidate::HomeRelative(PathBuf::from("doc.pdf")),
                    ],
                    allow_any: true,
                },
                Some(tmp.path().to_path_buf()),
                Instant::now(),
            )
            .expect("submit");
        assert!(checker.worker_spawned());

        let result = wait_for_result(&mut checker, &ctx);
        assert_eq!(result.panel_id, PanelId(1));
        assert_eq!(result.kind, PastedTextKind::TerminalEventPaste);
        assert_eq!(result.files, Some(vec![file_a.clone(), file_b]));

        #[cfg(unix)]
        {
            let link = tmp.path().join("link.png");
            std::os::unix::fs::symlink(&file_a, &link).expect("symlink");
            checker
                .submit_with_home_dir(
                    &ctx,
                    PastedPathSubmission {
                        panel_id: PanelId(2),
                        viewport_id: ViewportId::ROOT,
                        kind: PastedTextKind::NativeText,
                        original_text: link.display().to_string(),
                        candidates: vec![PastedPathCandidate::Absolute(link.clone())],
                        allow_any: true,
                    },
                    None,
                    Instant::now(),
                )
                .expect("submit symlink");
            let linked = wait_for_result(&mut checker, &ctx);
            assert_eq!(linked.files, Some(vec![link]));
        }
    }

    #[test]
    fn worker_rejects_folder_missing_and_mixed_list() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let file = tmp.path().join("shot.png");
        let folder = tmp.path().join("sub");
        let missing = tmp.path().join("nope.png");
        std::fs::write(&file, PNG).expect("write");
        std::fs::create_dir(&folder).expect("mkdir");

        let ctx = Context::default();
        let mut checker = PastedPathChecker::new();

        for (name, candidates) in [
            ("folder", vec![PastedPathCandidate::Absolute(folder.clone())]),
            ("missing", vec![PastedPathCandidate::Absolute(missing.clone())]),
            (
                "mixed",
                vec![
                    PastedPathCandidate::Absolute(file.clone()),
                    PastedPathCandidate::Absolute(missing),
                ],
            ),
            (
                "file_and_folder",
                vec![
                    PastedPathCandidate::Absolute(file),
                    PastedPathCandidate::Absolute(folder),
                ],
            ),
        ] {
            checker
                .submit_with_home_dir(
                    &ctx,
                    PastedPathSubmission {
                        panel_id: PanelId(3),
                        viewport_id: ViewportId::ROOT,
                        kind: PastedTextKind::PrimarySelection,
                        original_text: name.to_owned(),
                        candidates,
                        allow_any: true,
                    },
                    None,
                    Instant::now(),
                )
                .expect("submit");
            let result = wait_for_result(&mut checker, &ctx);
            assert_eq!(result.files, None, "expected None for {name}");
            assert_eq!(result.original_text, name);
        }
    }

    #[test]
    fn poll_falls_back_after_deadline_without_blocking() {
        let ctx = Context::default();
        let mut checker = PastedPathChecker::new();
        let now = Instant::now();
        // Inject a pending entry with no worker result to simulate a stalled stat.
        checker.pending.push_back(super::PendingCheck {
            id: 99,
            panel_id: PanelId(4),
            viewport_id: ViewportId::ROOT,
            kind: PastedTextKind::TerminalEventPaste,
            original_text: "/mnt/slow/file.png".into(),
            deadline: now + CHECK_DEADLINE,
        });

        assert!(checker.poll(&ctx, now + Duration::from_millis(100)).is_empty());
        assert!(checker.has_pending_for(PanelId(4)));

        let ready = checker.poll(&ctx, now + CHECK_DEADLINE);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].files, None);
        assert_eq!(ready[0].original_text, "/mnt/slow/file.png");
        assert!(!checker.has_pending_for(PanelId(4)));
    }
}
