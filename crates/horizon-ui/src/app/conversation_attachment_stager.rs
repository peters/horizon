//! Off-UI-thread attachment sizing with bounded parallel workers and
//! UI-side sequence ordering per conversation composer.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use egui::Context;
use horizon_conversation::{
    AssetRef, ComposerAttachment, ComposerError, ComposerLimits, DocumentLimits, SUPPORTED_IMAGE_EXTENSIONS,
};
use horizon_core::PanelId;

use crate::conversation_composer::ComposerWidgetState;

/// Maximum number of concurrent attachment `stat` worker threads across the app.
///
/// Requests enqueued while all worker slots are occupied wait in the FIFO
/// pending queue without blocking the UI thread and are picked up as soon as
/// any running worker finishes.
pub(in crate::app) const MAX_CONCURRENT_ATTACHMENT_STATS: usize = 8;

type AttachmentStatFn = Arc<dyn Fn(&Path) -> Result<usize, String> + Send + Sync>;

/// Result of off-UI-thread attachment sizing for one dropped or picked file.
pub(in crate::app) struct StagedAttachmentResult {
    pub(in crate::app) panel_id: PanelId,
    seq: u64,
    path: PathBuf,
    outcome: Result<usize, String>,
}

struct AttachmentStageRequest {
    panel_id: PanelId,
    seq: u64,
    path: PathBuf,
    repaint_ctx: Context,
}

struct StagerQueue {
    pending: VecDeque<AttachmentStageRequest>,
    active_workers: usize,
}

struct WorkerSlotGuard {
    queue: Arc<Mutex<StagerQueue>>,
    released: bool,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        if !self.released {
            let mut state = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.active_workers = state.active_workers.saturating_sub(1);
        }
    }
}

struct PanelAttachmentOrder {
    next_seq: u64,
    committed_seqs: Vec<u64>,
}

impl Default for PanelAttachmentOrder {
    fn default() -> Self {
        Self {
            // Start at 1 so pre-existing attachments pushed outside the stager
            // can safely sit at sentinel sequence 0 before any enqueued file.
            next_seq: 1,
            committed_seqs: Vec::new(),
        }
    }
}

fn validate_attachment_file(path: &Path) -> Result<usize, String> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => {
            let max = ComposerLimits::MAX_ATTACHMENT_BYTES;
            usize::try_from(meta.len()).map_err(|_| format!("attachment size exceeds limit of {max} bytes"))
        }
        Ok(_) => Err("only regular files can be attached".to_owned()),
        Err(err) => Err(format!("cannot read attachment: {err}")),
    }
}

/// Non-blocking file-size validator for composer attachments so the UI thread
/// never performs `std::fs::metadata`.
///
/// Validation runs in parallel across at most `max_concurrent` (default
/// [`MAX_CONCURRENT_ATTACHMENT_STATS`]) on-demand worker threads so a hung
/// network or FUSE mount never blocks sibling files or other composers.
/// Order is decided on the UI thread at enqueue time via per-panel sequence
/// numbers: finished attachments are inserted into their reserved sequence
/// slot without waiting on unfinished earlier files.
pub(in crate::app) struct ComposerAttachmentStager {
    queue: Arc<Mutex<StagerQueue>>,
    stat_fn: AttachmentStatFn,
    max_concurrent: usize,
    panel_order: HashMap<PanelId, PanelAttachmentOrder>,
    tx: Sender<StagedAttachmentResult>,
    rx: Receiver<StagedAttachmentResult>,
}

impl ComposerAttachmentStager {
    pub(in crate::app) fn new() -> Self {
        Self::with_stat_fn_and_limit(Arc::new(validate_attachment_file), MAX_CONCURRENT_ATTACHMENT_STATS)
    }

    fn with_stat_fn_and_limit(stat_fn: AttachmentStatFn, max_concurrent: usize) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            queue: Arc::new(Mutex::new(StagerQueue {
                pending: VecDeque::new(),
                active_workers: 0,
            })),
            stat_fn,
            max_concurrent: max_concurrent.max(1),
            panel_order: HashMap::new(),
            tx,
            rx,
        }
    }

    fn allocate_seq(&mut self, panel_id: PanelId) -> u64 {
        let order = self.panel_order.entry(panel_id).or_default();
        let seq = order.next_seq;
        order.next_seq = order.next_seq.saturating_add(1);
        seq
    }

    pub(in crate::app) fn enqueue(&mut self, ctx: &Context, panel_id: PanelId, path: PathBuf) {
        let seq = self.allocate_seq(panel_id);
        let request = AttachmentStageRequest {
            panel_id,
            seq,
            path,
            repaint_ctx: ctx.clone(),
        };
        let should_spawn = {
            let mut state = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            state.pending.push_back(request);
            if state.active_workers < self.max_concurrent {
                state.active_workers += 1;
                true
            } else {
                false
            }
        };
        if !should_spawn {
            return;
        }
        let queue = Arc::clone(&self.queue);
        let stat_fn = Arc::clone(&self.stat_fn);
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("horizon-composer-attach".to_owned())
            .spawn(move || {
                let mut slot = WorkerSlotGuard {
                    queue: Arc::clone(&queue),
                    released: false,
                };
                loop {
                    let next = {
                        let mut state = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if let Some(req) = state.pending.pop_front() {
                            Some(req)
                        } else {
                            state.active_workers = state.active_workers.saturating_sub(1);
                            slot.released = true;
                            None
                        }
                    };
                    let Some(request) = next else {
                        break;
                    };
                    let outcome = (stat_fn)(&request.path);
                    let _ = tx.send(StagedAttachmentResult {
                        panel_id: request.panel_id,
                        seq: request.seq,
                        path: request.path,
                        outcome,
                    });
                    request.repaint_ctx.request_repaint();
                }
            });
        if let Err(err) = spawned {
            tracing::warn!(%err, "failed to spawn composer attachment worker");
            let orphaned = {
                let mut state = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                state.active_workers = state.active_workers.saturating_sub(1);
                if state.active_workers == 0 {
                    state.pending.drain(..).collect::<Vec<_>>()
                } else {
                    Vec::new()
                }
            };
            let message = format!("cannot validate attachment: {err}");
            for req in orphaned {
                let _ = self.tx.send(StagedAttachmentResult {
                    panel_id: req.panel_id,
                    seq: req.seq,
                    path: req.path,
                    outcome: Err(message.clone()),
                });
                req.repaint_ctx.request_repaint();
            }
        }
    }

    pub(in crate::app) fn take_finished(&self) -> Vec<StagedAttachmentResult> {
        self.rx.try_iter().collect()
    }

    pub(in crate::app) fn apply_result(&mut self, result: StagedAttachmentResult, state: &mut ComposerWidgetState) {
        match result.outcome {
            Ok(byte_size) => {
                let _ = self.stage_at_seq(result.panel_id, result.seq, state, &result.path, byte_size);
            }
            Err(message) => {
                state.set_submit_error(message);
            }
        }
    }

    pub(in crate::app) fn stage_direct(
        &mut self,
        panel_id: PanelId,
        state: &mut ComposerWidgetState,
        path: &Path,
        byte_size: usize,
    ) -> Result<(), ComposerError> {
        let seq = self.allocate_seq(panel_id);
        self.stage_at_seq(panel_id, seq, state, path, byte_size)
    }

    pub(in crate::app) fn note_removed(&mut self, panel_id: PanelId, index: usize) {
        if let Some(order) = self.panel_order.get_mut(&panel_id)
            && index < order.committed_seqs.len()
        {
            order.committed_seqs.remove(index);
        }
    }

    pub(in crate::app) fn clear_panel(&mut self, panel_id: PanelId) {
        self.panel_order.remove(&panel_id);
    }

    fn stage_at_seq(
        &mut self,
        panel_id: PanelId,
        seq: u64,
        state: &mut ComposerWidgetState,
        path: &Path,
        byte_size: usize,
    ) -> Result<(), ComposerError> {
        let order = self.panel_order.entry(panel_id).or_default();
        if state.draft.attachments.is_empty() {
            order.committed_seqs.clear();
        } else if order.committed_seqs.len() > state.draft.attachments.len() {
            order.committed_seqs.truncate(state.draft.attachments.len());
        } else if order.committed_seqs.len() < state.draft.attachments.len() {
            let pad = order.committed_seqs.last().copied().unwrap_or(0);
            let missing = state.draft.attachments.len() - order.committed_seqs.len();
            order.committed_seqs.extend(std::iter::repeat_n(pad, missing));
        }
        let insert_idx = order.committed_seqs.partition_point(|&existing| existing < seq);
        stage_ready_attachment_at(state, path, byte_size, insert_idx)?;
        order.committed_seqs.insert(insert_idx, seq);
        Ok(())
    }

    #[cfg(test)]
    fn recv_next_for_test(&self, timeout: std::time::Duration) -> StagedAttachmentResult {
        self.rx
            .recv_timeout(timeout)
            .expect("timed out waiting for staged attachment result")
    }

    #[cfg(test)]
    fn queue_counts_for_test(&self) -> (usize, usize) {
        let state = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (state.active_workers, state.pending.len())
    }
}

#[cfg(test)]
pub(in crate::app) fn stage_ready_attachment(
    state: &mut ComposerWidgetState,
    path: &Path,
    byte_size: usize,
) -> Result<(), ComposerError> {
    stage_ready_attachment_at(state, path, byte_size, state.draft.attachments.len())
}

fn stage_ready_attachment_at(
    state: &mut ComposerWidgetState,
    path: &Path,
    byte_size: usize,
    index: usize,
) -> Result<(), ComposerError> {
    let path_str = path.to_string_lossy();
    if path_str.len() > DocumentLimits::MAX_ASSET_REF_BYTES {
        let err = ComposerError::InvalidAttachmentRef {
            len: path_str.len(),
            max: DocumentLimits::MAX_ASSET_REF_BYTES,
        };
        state.set_submit_error(err.to_string());
        return Err(err);
    }
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("attachment")
        .to_owned();
    let is_image = path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|ext| {
        SUPPORTED_IMAGE_EXTENSIONS
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    });
    let attachment = ComposerAttachment {
        asset: AssetRef::new(path_str.into_owned()),
        name,
        byte_size,
        is_image,
        upload_percent: None,
    };
    if let Err(err) = state.draft.insert_attachment(index, attachment) {
        state.set_submit_error(err.to_string());
        return Err(err);
    }
    state.clear_submit_error();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use egui::Context;
    use horizon_core::PanelId;

    use super::ComposerAttachmentStager;
    use crate::conversation_composer::ComposerWidgetState;

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    struct ReleaseAllOnDrop(Vec<Sender<()>>);

    impl Drop for ReleaseAllOnDrop {
        fn drop(&mut self) {
            for tx in self.0.drain(..) {
                let _ = tx.send(());
            }
        }
    }

    fn attachment_names(state: &ComposerWidgetState) -> Vec<String> {
        state.draft.attachments.iter().map(|item| item.name.clone()).collect()
    }

    #[test]
    fn staged_attachments_commit_in_drop_order_for_every_completion_order() {
        let permutations: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
        let files = ["alpha.png", "beta.png", "gamma.pdf"];

        for perm in permutations {
            let mut entered_senders = Vec::new();
            let mut entered_receivers = Vec::new();
            let mut release_senders = Vec::new();
            let mut release_receivers: Vec<Option<Receiver<()>>> = Vec::new();
            for _ in 0..3 {
                let (etx, erx) = mpsc::channel();
                let (rtx, rrx) = mpsc::channel();
                entered_senders.push(etx);
                entered_receivers.push(erx);
                release_senders.push(rtx);
                release_receivers.push(Some(rrx));
            }
            let release_guard = ReleaseAllOnDrop(release_senders.clone());
            let entered_senders = Arc::new(entered_senders);
            let release_receivers = Arc::new(Mutex::new(release_receivers));

            let stat_fn = Arc::new(move |path: &Path| {
                let name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("");
                let idx = match name {
                    "alpha.png" => 0,
                    "beta.png" => 1,
                    "gamma.pdf" => 2,
                    other => panic!("unexpected path: {other}"),
                };
                let _ = entered_senders[idx].send(());
                let rx = release_receivers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)[idx]
                    .take()
                    .expect("single stat per file");
                let _ = rx.recv_timeout(TEST_TIMEOUT);
                Ok(100 + idx)
            });

            let ctx = Context::default();
            let panel = PanelId(1);
            let mut stager = ComposerAttachmentStager::with_stat_fn_and_limit(stat_fn, 8);
            let mut composer = ComposerWidgetState::new();

            for name in files {
                stager.enqueue(&ctx, panel, PathBuf::from(format!("/home/demo/{name}")));
            }

            // All three stats run concurrently; none blocks behind another.
            for (idx, rx) in entered_receivers.iter().enumerate() {
                rx.recv_timeout(TEST_TIMEOUT)
                    .unwrap_or_else(|_| panic!("perm {perm:?}: worker for file {idx} did not start"));
            }

            // Drive completions strictly in `perm` order with zero sleeps.
            for idx in perm {
                release_senders[idx].send(()).expect("release worker");
                let result = stager.recv_next_for_test(TEST_TIMEOUT);
                stager.apply_result(result, &mut composer);
            }
            drop(release_guard);

            assert_eq!(
                attachment_names(&composer),
                vec!["alpha.png", "beta.png", "gamma.pdf"],
                "completion order {perm:?} must still commit in drop order"
            );
        }
    }

    #[test]
    fn hung_stat_does_not_block_sibling_files_or_other_composers() {
        let (hung_started_tx, hung_started_rx) = mpsc::channel();
        let (hung_release_tx, hung_release_rx) = mpsc::channel();
        let hung_release_guard = ReleaseAllOnDrop(vec![hung_release_tx.clone()]);
        let hung_release_rx = Arc::new(Mutex::new(Some(hung_release_rx)));

        let stat_fn = Arc::new(move |path: &Path| {
            let name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("");
            if name == "hung.png" {
                let _ = hung_started_tx.send(());
                let rx = hung_release_rx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                    .expect("single hung stat");
                let _ = rx.recv_timeout(TEST_TIMEOUT);
            }
            Ok(42)
        });

        let ctx = Context::default();
        let panel_a = PanelId(1);
        let panel_b = PanelId(2);
        let mut stager = ComposerAttachmentStager::with_stat_fn_and_limit(stat_fn, 8);
        let mut composer_a = ComposerWidgetState::new();
        let mut composer_b = ComposerWidgetState::new();

        stager.enqueue(&ctx, panel_a, PathBuf::from("/home/demo/hung.png"));
        hung_started_rx
            .recv_timeout(TEST_TIMEOUT)
            .expect("hung stat must enter worker");

        stager.enqueue(&ctx, panel_a, PathBuf::from("/home/demo/second.png"));
        stager.enqueue(&ctx, panel_a, PathBuf::from("/home/demo/third.pdf"));
        stager.enqueue(&ctx, panel_b, PathBuf::from("/home/demo/other-1.png"));
        stager.enqueue(&ctx, panel_b, PathBuf::from("/home/demo/other-2.pdf"));

        for _ in 0..4 {
            let result = stager.recv_next_for_test(TEST_TIMEOUT);
            if result.panel_id == panel_a {
                stager.apply_result(result, &mut composer_a);
            } else {
                stager.apply_result(result, &mut composer_b);
            }
        }

        assert_eq!(
            attachment_names(&composer_a),
            vec!["second.png", "third.pdf"],
            "sibling files of the same drop must appear in order while an earlier stat is hung"
        );
        assert_eq!(
            attachment_names(&composer_b),
            vec!["other-1.png", "other-2.pdf"],
            "a hung stat in one composer must not block another composer"
        );

        // When the hung file eventually finishes, it fills its reserved slot at index 0.
        hung_release_tx.send(()).expect("release hung stat");
        let hung_result = stager.recv_next_for_test(TEST_TIMEOUT);
        stager.apply_result(hung_result, &mut composer_a);
        drop(hung_release_guard);

        assert_eq!(
            attachment_names(&composer_a),
            vec!["hung.png", "second.png", "third.pdf"],
            "late completion must fill its reserved order slot"
        );
    }

    #[test]
    fn concurrent_stat_threads_stay_within_bound_and_drain_overflow() {
        let limit = 3;
        let total = 6;
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_guard = ReleaseAllOnDrop((0..total).map(|_| release_tx.clone()).collect());
        let release_rx = Arc::new(Mutex::new(release_rx));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));

        let stat_in_flight = Arc::clone(&in_flight);
        let stat_peak = Arc::clone(&peak_in_flight);
        let stat_fn = Arc::new(move |_path: &Path| {
            let active = stat_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            stat_peak.fetch_max(active, Ordering::SeqCst);
            let _ = entered_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv_timeout(TEST_TIMEOUT);
            stat_in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(16)
        });

        let ctx = Context::default();
        let panel = PanelId(7);
        let mut stager = ComposerAttachmentStager::with_stat_fn_and_limit(stat_fn, limit);
        let mut composer = ComposerWidgetState::new();

        for i in 0..total {
            stager.enqueue(&ctx, panel, PathBuf::from(format!("/home/demo/file-{i}.png")));
        }

        // Exactly `limit` workers start; the remaining `total - limit` wait in pending.
        for _ in 0..limit {
            entered_rx.recv_timeout(TEST_TIMEOUT).expect("worker started");
        }
        assert_eq!(stager.queue_counts_for_test(), (limit, total - limit));
        assert_eq!(peak_in_flight.load(Ordering::SeqCst), limit);

        for _ in 0..total {
            release_tx.send(()).expect("release one stat");
        }
        for _ in 0..total {
            let result = stager.recv_next_for_test(TEST_TIMEOUT);
            stager.apply_result(result, &mut composer);
        }
        drop(release_guard);

        assert!(
            peak_in_flight.load(Ordering::SeqCst) <= limit,
            "concurrent stat threads exceeded bound {limit}"
        );
        assert_eq!(
            attachment_names(&composer),
            vec![
                "file-0.png",
                "file-1.png",
                "file-2.png",
                "file-3.png",
                "file-4.png",
                "file-5.png",
            ]
        );
    }
}
