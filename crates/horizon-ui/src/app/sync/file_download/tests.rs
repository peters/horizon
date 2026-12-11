use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_conversation::{
    AssetRef, Block, BlockBody, BlockId, ConversationDocument, ConversationDocumentBuilder, Embed, EmbedKind, ListItem,
    Node,
};
use horizon_core::PanelId;
use horizon_core::sync::{
    ConversationFileFetchError, ConversationFileFetchRequest, ConversationFileSaveError, ConversationFileSaveEvent,
    ConversationFileSaveWake, MAX_CONVERSATION_FILE_BYTES, find_block_embed_by_index, sanitize_conversation_file_name,
};

use crate::conversation_view::{EmbedPainter, PlaceholderEmbedPainter, SentFileFailure, SentFileRowState};

use super::{
    ConversationFileDownloads, DownloadPollOutcome, DownloadRowKey, MAX_ROWS_PER_PANEL, MAX_ROWS_TOTAL,
    MISSING_FILE_NOTICE_TTL, MirroredSentFilePainter, OpenOutcome, OpenRequest, PanelDownloadStatus, SaveErrorOutcome,
    SaveHandle, classify_fetch_error, classify_save_error, find_sent_file_embed,
};

#[derive(Default)]
struct FakeHandleInner {
    events: Mutex<VecDeque<ConversationFileSaveEvent>>,
    received: AtomicU64,
    total: AtomicU64,
    cancelled: AtomicBool,
    poll_calls: AtomicU64,
}

#[derive(Clone, Default)]
pub(super) struct FakeHandleController {
    inner: Arc<FakeHandleInner>,
}

impl FakeHandleController {
    pub(super) fn push(&self, event: ConversationFileSaveEvent) {
        self.inner
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(event);
    }

    pub(super) fn set_progress(&self, received: u64, total: u64) {
        self.inner.received.store(received, Ordering::Release);
        self.inner.total.store(total, Ordering::Release);
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::Acquire)
    }

    fn poll_calls(&self) -> u64 {
        self.inner.poll_calls.load(Ordering::Acquire)
    }

    pub(super) fn handle(&self) -> Box<dyn SaveHandle> {
        Box::new(FakeSaveHandle {
            inner: Arc::clone(&self.inner),
        })
    }
}

struct FakeSaveHandle {
    inner: Arc<FakeHandleInner>,
}

impl SaveHandle for FakeSaveHandle {
    fn progress(&self) -> (u64, u64) {
        self.inner.poll_calls.fetch_add(1, Ordering::AcqRel);
        (
            self.inner.received.load(Ordering::Acquire),
            self.inner.total.load(Ordering::Acquire),
        )
    }

    fn try_recv(&self) -> Option<ConversationFileSaveEvent> {
        self.inner.poll_calls.fetch_add(1, Ordering::AcqRel);
        self.inner
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::Release);
    }
}

pub(super) fn noop_wake() -> ConversationFileSaveWake {
    Arc::new(|| {})
}

pub(super) fn sample_embed(asset: &str, size_text: &str) -> Embed {
    Embed {
        kind: EmbedKind::Other("pdf".to_owned()),
        asset: AssetRef::new(asset),
        width: 0,
        height: 0,
        fallback: size_text.to_owned(),
    }
}

pub(super) fn sample_req(stream_epoch: u64, block_id: u64, embed_index: u32) -> ConversationFileFetchRequest {
    ConversationFileFetchRequest {
        node_id: "home-node".to_owned(),
        panel_id: "remote-panel".to_owned(),
        stream_epoch,
        revision: 1,
        block_id,
        embed_index,
        max_bytes: MAX_CONVERSATION_FILE_BYTES,
    }
}

pub(super) fn temp_downloads_seams(
    dir: PathBuf,
    recorded_opens: Arc<Mutex<Vec<OpenRequest>>>,
    file_exists: Arc<AtomicBool>,
) -> ConversationFileDownloads {
    let dir_clone = dir;
    let folder_fn = Arc::new(move || Some(dir_clone.clone()));
    let opener = Arc::new(move |req: OpenRequest, wake: ConversationFileSaveWake| {
        recorded_opens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(req.clone());
        let (tx, rx) = sync_channel(1);
        let outcome = match req {
            OpenRequest::File(_) => {
                if file_exists.load(Ordering::Acquire) {
                    OpenOutcome::Opened
                } else {
                    OpenOutcome::FileMissing
                }
            }
            OpenRequest::Folder(_) => OpenOutcome::Opened,
        };
        let _ = tx.send(outcome);
        wake();
        rx
    });
    ConversationFileDownloads::with_seams(folder_fn, opener)
}

#[test]
fn download_flow_waiting_saving_progress_and_saved_with_standin_handle() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(10);
    let embed = sample_embed("/home/demo/tide-pool-report.pdf", "12.4 MB");
    let key = DownloadRowKey::new(panel, 3, embed.asset.as_str(), &embed.fallback);
    let ctrl = FakeHandleController::default();
    let now = Instant::now();

    assert_eq!(
        downloads.row_state(panel, 3, &embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );

    let started = downloads.start_download(key, sample_req(3, 1, 0), noop_wake(), |req, target_dir, _, _| {
        assert_eq!(req.max_bytes, MAX_CONVERSATION_FILE_BYTES);
        assert_eq!(target_dir, temp.path());
        Ok(ctrl.handle())
    });
    assert!(started);
    assert_eq!(downloads.row_state(panel, 3, &embed), SentFileRowState::Waiting);

    ctrl.set_progress(3_250_586, 13_002_342);
    ctrl.push(ConversationFileSaveEvent::Started { total_size: 13_002_342 });
    let poll = downloads.poll(now);
    assert!(poll.request_repaint);
    assert_eq!(
        downloads.row_state(panel, 3, &embed),
        SentFileRowState::Saving {
            received: 3_250_586,
            total: 13_002_342,
        }
    );

    ctrl.set_progress(6_501_171, 13_002_342);
    let poll = downloads.poll(now);
    assert!(poll.request_repaint);
    assert_eq!(
        downloads.row_state(panel, 3, &embed),
        SentFileRowState::Saving {
            received: 6_501_171,
            total: 13_002_342,
        }
    );

    let saved_path = temp.path().join("tide-pool-report.pdf");
    ctrl.push(ConversationFileSaveEvent::Saved {
        path: saved_path,
        total_size: 13_002_342,
    });
    let poll = downloads.poll(now);
    assert!(poll.request_repaint);
    assert_eq!(downloads.row_state(panel, 3, &embed), SentFileRowState::Saved);
}

#[test]
fn cancel_in_waiting_and_saving_cancels_handle_and_returns_to_ready() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(11);
    let embed = sample_embed("/home/demo/notes.md", "4 kB");
    let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);

    // Cancel in Waiting
    let ctrl_wait = FakeHandleController::default();
    assert!(
        downloads.start_download(key.clone(), sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(ctrl_wait.handle())
        })
    );
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::Waiting);
    assert!(downloads.cancel_or_dismiss(&key));
    assert!(ctrl_wait.is_cancelled());
    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );

    // Cancel in Saving
    let ctrl_save = FakeHandleController::default();
    assert!(
        downloads.start_download(key.clone(), sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(ctrl_save.handle())
        })
    );
    ctrl_save.push(ConversationFileSaveEvent::Started { total_size: 4096 });
    let _ = downloads.poll(Instant::now());
    assert!(matches!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::Saving { .. }
    ));
    assert!(downloads.cancel_or_dismiss(&key));
    assert!(ctrl_save.is_cancelled());
    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );
}

#[test]
fn every_save_and_fetch_error_maps_to_expected_text_and_try_again_starts_new_request() {
    let cases = [
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::NotFound),
            SaveErrorOutcome::Failed(SentFileFailure::NoLongerThere),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::NotAllowed),
            SaveErrorOutcome::Failed(SentFileFailure::HomeRefused),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::NotASentFile),
            SaveErrorOutcome::Failed(SentFileFailure::HomeRefused),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Refused),
            SaveErrorOutcome::Failed(SentFileFailure::HomeRefused),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::RoleDenied),
            SaveErrorOutcome::Failed(SentFileFailure::HomeRefused),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Unsupported),
            SaveErrorOutcome::Failed(SentFileFailure::HomeRefused),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::RateLimited),
            SaveErrorOutcome::Failed(SentFileFailure::HomeRefused),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Offline),
            SaveErrorOutcome::Failed(SentFileFailure::ConnectionLost),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Unavailable),
            SaveErrorOutcome::Failed(SentFileFailure::ConnectionLost),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::TimedOut),
            SaveErrorOutcome::Failed(SentFileFailure::ConnectionLost),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Disconnected),
            SaveErrorOutcome::Failed(SentFileFailure::ConnectionLost),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Protocol),
            SaveErrorOutcome::Failed(SentFileFailure::CouldNotSave),
        ),
        (
            ConversationFileSaveError::Disk(ErrorKind::PermissionDenied),
            SaveErrorOutcome::Failed(SentFileFailure::CouldNotSave),
        ),
        (
            ConversationFileSaveError::SizeMismatch,
            SaveErrorOutcome::Failed(SentFileFailure::CouldNotSave),
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Busy),
            SaveErrorOutcome::Busy,
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::TooLarge {
                total_size: 310 * 1024 * 1024,
            }),
            SaveErrorOutcome::TooLarge {
                total_size: 310 * 1024 * 1024,
            },
        ),
        (
            ConversationFileSaveError::Fetch(ConversationFileFetchError::Cancelled),
            SaveErrorOutcome::Cancelled,
        ),
    ];

    for (err, expected) in cases {
        assert_eq!(classify_save_error(err), expected);
        if let ConversationFileSaveError::Fetch(fetch) = err {
            assert_eq!(classify_fetch_error(fetch), expected);
        }
    }
}

#[test]
fn failed_row_try_again_starts_new_request() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(12);
    let embed = sample_embed("/home/demo/tide-pool-report.pdf", "1 MB");
    let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);

    let first = FakeHandleController::default();
    assert!(
        downloads.start_download(key.clone(), sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(first.handle())
        })
    );
    first.push(ConversationFileSaveEvent::Failed(ConversationFileSaveError::Fetch(
        ConversationFileFetchError::Disconnected,
    )));
    let _ = downloads.poll(Instant::now());
    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::Failed(SentFileFailure::ConnectionLost)
    );

    let second = FakeHandleController::default();
    assert!(
        downloads.start_download(key, sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(second.handle())
        })
    );
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::Waiting);
}

#[test]
fn busy_keeps_row_ready_and_too_large_error_uses_real_size() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(13);
    let embed = sample_embed("/home/demo/archive.tar", "10 MB");
    let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);

    assert!(
        downloads.start_download(key.clone(), sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Err(ConversationFileSaveError::Fetch(ConversationFileFetchError::Busy))
        })
    );
    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::Ready {
            busy: true,
            known_size: None,
        }
    );

    let ctrl = FakeHandleController::default();
    assert!(
        downloads.start_download(key, sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(ctrl.handle())
        })
    );
    let real_size = 310 * 1024 * 1024;
    ctrl.push(ConversationFileSaveEvent::Failed(ConversationFileSaveError::Fetch(
        ConversationFileFetchError::TooLarge { total_size: real_size },
    )));
    let _ = downloads.poll(Instant::now());
    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::TooLarge { total_size: real_size }
    );
}

#[test]
fn size_text_above_hard_limit_shows_too_large_and_refuses_download_start() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(14);
    let embed = sample_embed("/home/demo/big.bin", "310 MB");
    let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);

    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::TooLarge {
            total_size: 310 * 1024 * 1024,
        }
    );

    let called = Arc::new(AtomicBool::new(false));
    let called_clone = Arc::clone(&called);
    let started = downloads.start_download(key, sample_req(1, 1, 0), noop_wake(), move |_, _, _, _| {
        called_clone.store(true, Ordering::Release);
        Ok(FakeHandleController::default().handle())
    });
    assert!(!started);
    assert!(!called.load(Ordering::Acquire), "starter must not run above hard limit");
}

#[test]
fn open_and_show_in_folder_reach_open_seam_and_missing_file_recovers_on_click_or_4s() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let exists = Arc::new(AtomicBool::new(true));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), Arc::clone(&opens), Arc::clone(&exists));
    let panel = PanelId(15);
    let embed = sample_embed("/home/demo/notes.md", "2 kB");
    let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);
    let saved_path = temp.path().join("notes.md");

    let ctrl = FakeHandleController::default();
    assert!(
        downloads.start_download(key.clone(), sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(ctrl.handle())
        })
    );
    ctrl.push(ConversationFileSaveEvent::Saved {
        path: saved_path.clone(),
        total_size: 2048,
    });
    let t0 = Instant::now();
    let _ = downloads.poll(t0);
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::Saved);

    // Open while file exists
    downloads.open_saved_file(&key, noop_wake());
    let _ = downloads.poll(t0);
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::Saved);

    // Show in folder
    downloads.show_in_folder(&key, noop_wake());
    {
        let log = opens.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            log.as_slice(),
            &[
                OpenRequest::File(saved_path.clone()),
                OpenRequest::Folder(temp.path().to_path_buf()),
            ]
        );
    }

    // File deleted -> Open shows SavedMissing, then 4s clock expiry returns to Ready
    exists.store(false, Ordering::Release);
    downloads.open_saved_file(&key, noop_wake());
    let poll = downloads.poll(t0);
    assert!(poll.request_repaint);
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::SavedMissing);

    let poll_before = downloads.poll(t0 + Duration::from_secs(3));
    assert!(!poll_before.request_repaint);
    assert_eq!(poll_before.repaint_after, Some(Duration::from_secs(1)));
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::SavedMissing);

    let poll_after = downloads.poll(t0 + MISSING_FILE_NOTICE_TTL);
    assert!(poll_after.request_repaint);
    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );

    // Missing notice also clears immediately on click (cancel_or_dismiss)
    let ctrl2 = FakeHandleController::default();
    assert!(
        downloads.start_download(key.clone(), sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(ctrl2.handle())
        })
    );
    ctrl2.push(ConversationFileSaveEvent::Saved {
        path: saved_path,
        total_size: 2048,
    });
    let _ = downloads.poll(t0);
    downloads.open_saved_file(&key, noop_wake());
    let _ = downloads.poll(t0);
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::SavedMissing);
    assert!(downloads.cancel_or_dismiss(&key));
    assert_eq!(
        downloads.row_state(panel, 1, &embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );
}

#[test]
fn open_check_never_blocks_ui_thread_while_worker_waits() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (gate_tx, gate_rx) = sync_channel::<()>(1);
    let gate_rx = Arc::new(Mutex::new(Some(gate_rx)));
    let (release_tx, release_rx) = sync_channel::<()>(1);
    let release_thread = std::thread::spawn(move || {
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
        let _ = gate_tx.send(());
    });

    let dir = temp.path().to_path_buf();
    let opener = Arc::new(move |_req: OpenRequest, wake: ConversationFileSaveWake| {
        let (tx, rx) = sync_channel(1);
        let rx_slot = Arc::clone(&gate_rx);
        std::thread::spawn(move || {
            if let Some(wait_rx) = rx_slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ = wait_rx.recv();
            }
            let _ = tx.send(OpenOutcome::Opened);
            wake();
        });
        rx
    });
    let mut downloads = ConversationFileDownloads::with_seams(Arc::new(move || Some(dir.clone())), opener);
    let panel = PanelId(16);
    let embed = sample_embed("/home/demo/report.pdf", "10 kB");
    let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);
    let ctrl = FakeHandleController::default();
    assert!(
        downloads.start_download(key.clone(), sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(ctrl.handle())
        })
    );
    ctrl.push(ConversationFileSaveEvent::Saved {
        path: temp.path().join("report.pdf"),
        total_size: 10_240,
    });
    let now = Instant::now();
    let _ = downloads.poll(now);

    let started = Instant::now();
    downloads.open_saved_file(&key, noop_wake());
    let poll_while_blocked = downloads.poll(now);
    let elapsed = started.elapsed();

    let _ = release_tx.send(());
    assert!(elapsed < Duration::from_secs(2), "UI calls blocked for {elapsed:?}");
    assert_eq!(poll_while_blocked, DownloadPollOutcome::idle());
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::Saved);
    release_thread.join().expect("release thread join");
}

#[test]
fn map_bounds_evict_oldest_non_active_row_at_64_per_panel_and_512_total() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(20);
    let now = Instant::now();

    // Insert 1 active Waiting row first (oldest seq), then 63 Saved rows = 64 total.
    let active_embed = sample_embed("/home/demo/active.pdf", "1 MB");
    let active_key = DownloadRowKey::new(panel, 1, active_embed.asset.as_str(), &active_embed.fallback);
    let active_ctrl = FakeHandleController::default();
    assert!(
        downloads.start_download(active_key, sample_req(1, 1, 0), noop_wake(), |_, _, _, _| {
            Ok(active_ctrl.handle())
        })
    );

    for i in 1..MAX_ROWS_PER_PANEL {
        let embed = sample_embed(&format!("/home/demo/file-{i}.pdf"), "1 kB");
        let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);
        let ctrl = FakeHandleController::default();
        assert!(
            downloads.start_download(key, sample_req(1, i as u64, 0), noop_wake(), |_, _, _, _| {
                Ok(ctrl.handle())
            })
        );
        ctrl.push(ConversationFileSaveEvent::Saved {
            path: temp.path().join(format!("file-{i}.pdf")),
            total_size: 1024,
        });
        let _ = downloads.poll(now);
    }
    assert_eq!(downloads.len(), MAX_ROWS_PER_PANEL);

    // Inserting one more on the same panel evicts file-1.pdf (oldest non-active), NOT active.pdf.
    let extra_embed = sample_embed("/home/demo/file-extra.pdf", "1 kB");
    let extra_key = DownloadRowKey::new(panel, 1, extra_embed.asset.as_str(), &extra_embed.fallback);
    let extra_ctrl = FakeHandleController::default();
    assert!(
        downloads.start_download(extra_key, sample_req(1, 99, 0), noop_wake(), |_, _, _, _| {
            Ok(extra_ctrl.handle())
        })
    );
    assert_eq!(downloads.len(), MAX_ROWS_PER_PANEL);
    assert_eq!(downloads.row_state(panel, 1, &active_embed), SentFileRowState::Waiting);
    assert_eq!(
        downloads.row_state(panel, 1, &sample_embed("/home/demo/file-1.pdf", "1 kB")),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );

    // Fill across multiple panels past MAX_ROWS_TOTAL (512) and verify cap holds.
    for p in 21..32u64 {
        let pid = PanelId(p);
        for i in 0..MAX_ROWS_PER_PANEL {
            let embed = sample_embed(&format!("/home/demo/p{p}-f{i}.pdf"), "1 kB");
            let key = DownloadRowKey::new(pid, 1, embed.asset.as_str(), &embed.fallback);
            let ctrl = FakeHandleController::default();
            assert!(
                downloads.start_download(key, sample_req(1, i as u64, 0), noop_wake(), |_, _, _, _| {
                    Ok(ctrl.handle())
                })
            );
            ctrl.push(ConversationFileSaveEvent::Saved {
                path: temp.path().join(format!("p{p}-f{i}.pdf")),
                total_size: 1024,
            });
            let _ = downloads.poll(now);
        }
    }
    assert_eq!(downloads.len(), MAX_ROWS_TOTAL);
    assert_eq!(downloads.row_state(panel, 1, &active_embed), SentFileRowState::Waiting);
}

#[test]
fn panel_close_stream_epoch_change_and_unsubscribe_cancel_active_saves_and_drop_rows() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let embed = sample_embed("/home/demo/notes.md", "2 kB");

    // Panel close / unsubscribe
    let p1 = PanelId(31);
    let c1 = FakeHandleController::default();
    let k1 = DownloadRowKey::new(p1, 1, embed.asset.as_str(), &embed.fallback);
    assert!(downloads.start_download(k1, sample_req(1, 1, 0), noop_wake(), |_, _, _, _| Ok(c1.handle())));
    downloads.clear_panel(p1);
    assert!(c1.is_cancelled());
    assert_eq!(
        downloads.row_state(p1, 1, &embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );

    // Stream epoch change
    let p2 = PanelId(32);
    let c2 = FakeHandleController::default();
    let k2 = DownloadRowKey::new(p2, 1, embed.asset.as_str(), &embed.fallback);
    assert!(downloads.start_download(k2, sample_req(1, 1, 0), noop_wake(), |_, _, _, _| Ok(c2.handle())));
    downloads.observe_panel_stream_epoch(p2, 2);
    assert!(c2.is_cancelled());
    assert_eq!(
        downloads.row_state(p2, 1, &embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        }
    );
}

#[test]
fn advance_if_live_does_no_work_with_only_passive_rows_and_reconciles_live_epoch_change() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(41);
    let now = Instant::now();

    // Populate passive rows: Saved, Failed, TooLarge.
    let saved_embed = sample_embed("/home/demo/saved.pdf", "4 kB");
    let saved_ctrl = FakeHandleController::default();
    assert!(downloads.start_download(
        DownloadRowKey::new(panel, 1, saved_embed.asset.as_str(), &saved_embed.fallback),
        sample_req(1, 1, 0),
        noop_wake(),
        |_, _, _, _| Ok(saved_ctrl.handle()),
    ));
    saved_ctrl.push(ConversationFileSaveEvent::Saved {
        path: temp.path().join("saved.pdf"),
        total_size: 4096,
    });
    let _ = downloads.poll(now);

    let failed_embed = sample_embed("/home/demo/failed.pdf", "4 kB");
    assert!(downloads.start_download(
        DownloadRowKey::new(panel, 1, failed_embed.asset.as_str(), &failed_embed.fallback),
        sample_req(1, 2, 0),
        noop_wake(),
        |_, _, _, _| Err(ConversationFileSaveError::Fetch(
            ConversationFileFetchError::Disconnected
        )),
    ));

    let large_embed = sample_embed("/home/demo/large.bin", "10 MB");
    assert!(downloads.start_download(
        DownloadRowKey::new(panel, 1, large_embed.asset.as_str(), &large_embed.fallback),
        sample_req(1, 3, 0),
        noop_wake(),
        |_, _, _, _| Err(ConversationFileSaveError::Fetch(ConversationFileFetchError::TooLarge {
            total_size: 310 * 1024 * 1024,
        })),
    ));

    assert!(!downloads.has_live_rows());
    let calls_before = saved_ctrl.poll_calls();
    let mut panel_lookups = 0usize;
    let (live, outcome) = downloads.advance_if_live(now, |_| {
        panel_lookups += 1;
        PanelDownloadStatus::ActiveEpoch(1)
    });
    assert!(!live, "passive-only rows must report nothing live");
    assert_eq!(outcome, DownloadPollOutcome::idle());
    assert_eq!(
        panel_lookups, 0,
        "must not query panel status when only passive rows exist"
    );
    assert_eq!(saved_ctrl.poll_calls(), calls_before, "must make zero handle calls");

    // Starting a download on the same panel at a new stream epoch drops older-epoch passive rows.
    let live_embed = sample_embed("/home/demo/new-epoch.pdf", "8 kB");
    let live_ctrl = FakeHandleController::default();
    assert!(downloads.start_download(
        DownloadRowKey::new(panel, 2, live_embed.asset.as_str(), &live_embed.fallback),
        sample_req(2, 4, 0),
        noop_wake(),
        |_, _, _, _| Ok(live_ctrl.handle()),
    ));
    assert_eq!(
        downloads.row_state(panel, 1, &saved_embed),
        SentFileRowState::Ready {
            busy: false,
            known_size: None,
        },
        "older-epoch passive row must be dropped when a new-epoch download starts"
    );
    assert!(downloads.has_live_rows());

    // With one live row, a stream epoch change cancels the save and drops all rows of that panel.
    let (live_after, _) = downloads.advance_if_live(now, |pid| {
        assert_eq!(pid, panel);
        panel_lookups += 1;
        PanelDownloadStatus::ActiveEpoch(3)
    });
    assert!(live_after);
    assert_eq!(panel_lookups, 1);
    assert!(live_ctrl.is_cancelled());
    assert!(!downloads.has_live_rows());
    assert_eq!(downloads.len(), 0);
}

#[test]
fn idle_poll_with_only_ready_and_saved_rows_makes_zero_handle_calls_and_no_repaint() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(40);
    let embed = sample_embed("/home/demo/notes.md", "4 kB");
    let key = DownloadRowKey::new(panel, 1, embed.asset.as_str(), &embed.fallback);
    let now = Instant::now();

    // Ready only (empty map)
    assert_eq!(downloads.poll(now), DownloadPollOutcome::idle());

    // Transition one row to Saved
    let ctrl = FakeHandleController::default();
    assert!(downloads.start_download(key, sample_req(1, 1, 0), noop_wake(), |_, _, _, _| Ok(ctrl.handle())));
    ctrl.push(ConversationFileSaveEvent::Saved {
        path: temp.path().join("notes.md"),
        total_size: 4096,
    });
    let _ = downloads.poll(now);
    assert_eq!(downloads.row_state(panel, 1, &embed), SentFileRowState::Saved);

    let calls_before = ctrl.poll_calls();
    for _ in 0..5 {
        assert_eq!(downloads.poll(now), DownloadPollOutcome::idle());
    }
    assert_eq!(ctrl.poll_calls(), calls_before, "idle poll must make zero handle calls");
}

#[test]
fn no_support_local_older_home_and_view_only_role_keep_base_row_and_action() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let embed = sample_embed("/home/demo/tide-pool-report.pdf", "12.4 MB");
    let image_embed = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("/home/demo/chart.png"),
        width: 100,
        height: 100,
        fallback: "12 kB".to_owned(),
    };
    let mut builder = ConversationDocumentBuilder::new(1);
    builder
        .push_block(Block {
            id: BlockId(1),
            body: BlockBody::Agent(vec![Node::Embed(image_embed.clone()), Node::Embed(embed.clone())]),
        })
        .expect("block");
    let doc: ConversationDocument = builder
        .agent_sent_files(vec![embed.asset.clone(), image_embed.asset.clone()])
        .build();

    // Local panel uses PlaceholderEmbedPainter (default trait method -> None)
    let local_painter = PlaceholderEmbedPainter;
    assert_eq!(local_painter.sent_file_row_state(&embed), None);

    // Older home or role without Full access -> supported == false -> None
    let mut inner = PlaceholderEmbedPainter;
    let unsupported_painter = MirroredSentFilePainter::new(&mut inner, &downloads, PanelId(50), 1, &doc, false);
    assert_eq!(unsupported_painter.sent_file_row_state(&embed), None);

    // Supported mirrored panel -> Some(Ready) for non-picture sent file, None for picture
    let mut inner2 = PlaceholderEmbedPainter;
    let supported_painter = MirroredSentFilePainter::new(&mut inner2, &downloads, PanelId(50), 1, &doc, true);
    assert_eq!(
        supported_painter.sent_file_row_state(&embed),
        Some(SentFileRowState::Ready {
            busy: false,
            known_size: None,
        })
    );
    assert_eq!(supported_painter.sent_file_row_state(&image_embed), None);

    // Embed index lookup matches find_block_embed_by_index (image is 0, pdf is 1)
    let found = find_sent_file_embed(&doc, BlockId(1), &embed.asset).expect("sent file found");
    assert_eq!(found.0, 1);
    assert_eq!(found.1.fallback, "12.4 MB");
}

#[test]
fn find_sent_file_embed_pins_index_across_picture_quote_and_list_embeds() {
    let picture = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("/home/demo/chart.png"),
        width: 100,
        height: 100,
        fallback: "12 kB".to_owned(),
    };
    let quoted = sample_embed("/home/demo/quoted.pdf", "1 kB");
    let listed = sample_embed("/home/demo/listed.pdf", "2 kB");
    let target = sample_embed("/home/demo/tide-pool-report.pdf", "12.4 MB");

    let mut builder = ConversationDocumentBuilder::new(1);
    builder
        .push_block(Block {
            id: BlockId(9),
            body: BlockBody::Agent(vec![
                Node::Embed(picture),
                Node::Quote(vec![Node::Embed(quoted)]),
                Node::List {
                    ordered: false,
                    start: 1,
                    items: vec![ListItem {
                        task: None,
                        nodes: vec![Node::Embed(listed)],
                    }],
                },
                Node::Embed(target.clone()),
            ]),
        })
        .expect("block");
    let doc = builder.agent_sent_files(vec![target.asset.clone()]).build();

    let (index, found) = find_sent_file_embed(&doc, BlockId(9), &target.asset).expect("target sent file");
    assert_eq!(index, 3);
    assert_eq!(found.asset, target.asset);
    assert_eq!(
        find_block_embed_by_index(&doc.blocks[0], index).map(|e| &e.asset),
        Some(&target.asset)
    );
}

#[test]
fn hostile_asset_name_uses_save_engine_disk_name_and_sanitized_display_name() {
    let hostile = "/home/demo/../../evil\u{202E}fdp.exe\x07";
    let disk_name = sanitize_conversation_file_name(hostile);
    assert!(!disk_name.contains('/'));
    assert!(!disk_name.contains(".."));
    assert!(!disk_name.contains('\u{202E}'));
    assert!(!disk_name.contains('\x07'));

    let embed = sample_embed(hostile, "4 kB");
    let display = crate::conversation_view::sent_file_row_label(
        &embed,
        &SentFileRowState::Ready {
            busy: false,
            known_size: None,
        },
    );
    assert!(!display.contains('\u{202E}'));
    assert!(!display.contains('\x07'));
}
