//! Off-publisher-thread worker for panel file verification and opening.
//!
//! Keeps scrollback scanning (`contains_output_text`) and filesystem checks (`canonicalize`,
//! `symlink_metadata`, `openat`, first-chunk read) off `horizon-sync-pub` so typing input and
//! terminal output export never stall behind a file click.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    PanelFileChunk, PanelFileFetchTypes, PanelFileOutcome, PanelFileRequest, panel_file_terminal_chunk,
};

use super::panel_file::document::PanelDocumentPaths;
use super::panel_file::{
    OpenPanelFile, PanelFileClientMeta, PanelFilePolicy, log_and_refuse, open_validated_panel_file_with_types,
    path_scope_label,
};
use crate::terminal::{SyncTerminalHandle, SyncWakeFn};

/// Maximum concurrent panel-file verification/open worker threads on a home node.
pub(crate) const MAX_INFLIGHT_PANEL_FILE_OPENS: usize = 4;
const PANEL_FILE_OPEN_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) struct ReadyPanelFileOpen {
    pub(crate) request_id: u64,
    pub(crate) chunk: PanelFileChunk,
    pub(crate) open: Option<OpenPanelFile>,
}

struct PendingOpen {
    node_id: String,
    panel_id: String,
    request_id: u64,
    scoped: bool,
    client: PanelFileClientMeta,
    deadline: Instant,
    rx: Receiver<ReadyPanelFileOpen>,
}

struct ActiveWorkerGuard(Arc<AtomicUsize>);

impl Drop for ActiveWorkerGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
pub(crate) struct PendingPanelFileOpens {
    in_flight: Vec<PendingOpen>,
    active_workers: Arc<AtomicUsize>,
}

pub(crate) struct PanelFileOpenJob {
    pub(crate) policy: PanelFilePolicy,
    pub(crate) req: PanelFileRequest,
    pub(crate) fetch_types: PanelFileFetchTypes,
    pub(crate) terminal: SyncTerminalHandle,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) document: Option<PanelDocumentPaths>,
    pub(crate) client: PanelFileClientMeta,
    pub(crate) wake: SyncWakeFn,
}

impl PendingPanelFileOpens {
    pub(crate) fn clear(&mut self) {
        self.in_flight.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.in_flight.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.in_flight.is_empty()
    }

    pub(crate) fn contains_request_id(&self, request_id: u64) -> bool {
        self.in_flight.iter().any(|p| p.request_id == request_id)
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.in_flight.iter().map(|p| p.deadline).min()
    }

    /// Submit one panel file verification + open job to a bounded worker thread.
    ///
    /// Returns `Some(chunk)` immediately when the worker pool is full or thread spawn fails.
    pub(crate) fn submit(&mut self, job: PanelFileOpenJob) -> Option<PanelFileChunk> {
        let PanelFileOpenJob {
            policy,
            req,
            fetch_types,
            terminal,
            cwd,
            document,
            client,
            wake,
        } = job;
        let scoped = cwd.is_some();
        if self.in_flight.len() >= MAX_INFLIGHT_PANEL_FILE_OPENS
            || self.active_workers.load(Ordering::Acquire) >= MAX_INFLIGHT_PANEL_FILE_OPENS
        {
            return Some(log_and_refuse(&req, scoped, &client, "too_many_transfers"));
        }

        let (tx, rx) = mpsc::sync_channel(1);
        let deadline = Instant::now() + PANEL_FILE_OPEN_TIMEOUT;
        let node_id = req.node_id.clone();
        let panel_id = req.panel_id.clone();
        let request_id = req.request_id;
        let worker_client = client.clone();
        self.active_workers.fetch_add(1, Ordering::AcqRel);
        let guard_counter = Arc::clone(&self.active_workers);
        let spawned = std::thread::Builder::new()
            .name("horizon-panel-file".into())
            .spawn(move || {
                let _guard = ActiveWorkerGuard(guard_counter);
                let panel_has_path = terminal.contains_output_text(&req.path)
                    || document.is_some_and(|document| document.names(&req.path, policy.home_dir.as_deref()));
                let outcome = match open_validated_panel_file_with_types(
                    &policy,
                    &req,
                    fetch_types,
                    panel_has_path,
                    cwd.as_deref(),
                    &worker_client,
                ) {
                    Ok((chunk, open)) => ReadyPanelFileOpen {
                        request_id: req.request_id,
                        chunk,
                        open,
                    },
                    Err(reason) => ReadyPanelFileOpen {
                        request_id: req.request_id,
                        chunk: log_and_refuse(&req, scoped, &worker_client, reason),
                        open: None,
                    },
                };
                let _ = tx.send(outcome);
                wake();
            });

        if spawned.is_err() {
            self.active_workers.fetch_sub(1, Ordering::AcqRel);
            tracing::info!(
                node_id = %node_id,
                panel_id = %panel_id,
                request_id,
                path_scope = path_scope_label(scoped),
                client_software = %client.software,
                client_version = %client.version,
                reason = "worker_spawn_failed",
                "refused panel file fetch"
            );
            return Some(panel_file_terminal_chunk(
                node_id,
                panel_id,
                request_id,
                PanelFileOutcome::Unavailable,
                "",
            ));
        }

        self.in_flight.push(PendingOpen {
            node_id,
            panel_id,
            request_id,
            scoped,
            client,
            deadline,
            rx,
        });
        None
    }

    pub(crate) fn take_ready(&mut self, now: Instant) -> Vec<ReadyPanelFileOpen> {
        let mut ready = Vec::new();
        let mut idx = 0;
        while idx < self.in_flight.len() {
            let result = match self.in_flight[idx].rx.try_recv() {
                Ok(done) => Some(done),
                Err(TryRecvError::Disconnected) => {
                    let item = &self.in_flight[idx];
                    tracing::info!(
                        node_id = %item.node_id,
                        panel_id = %item.panel_id,
                        request_id = item.request_id,
                        path_scope = path_scope_label(item.scoped),
                        client_software = %item.client.software,
                        client_version = %item.client.version,
                        reason = "worker_disconnected",
                        "refused panel file fetch"
                    );
                    Some(ReadyPanelFileOpen {
                        request_id: item.request_id,
                        chunk: panel_file_terminal_chunk(
                            item.node_id.clone(),
                            item.panel_id.clone(),
                            item.request_id,
                            PanelFileOutcome::Unavailable,
                            "",
                        ),
                        open: None,
                    })
                }
                Err(TryRecvError::Empty) if now >= self.in_flight[idx].deadline => {
                    let item = &self.in_flight[idx];
                    tracing::info!(
                        node_id = %item.node_id,
                        panel_id = %item.panel_id,
                        request_id = item.request_id,
                        path_scope = path_scope_label(item.scoped),
                        client_software = %item.client.software,
                        client_version = %item.client.version,
                        reason = "open_timed_out",
                        "refused panel file fetch"
                    );
                    Some(ReadyPanelFileOpen {
                        request_id: item.request_id,
                        chunk: panel_file_terminal_chunk(
                            item.node_id.clone(),
                            item.panel_id.clone(),
                            item.request_id,
                            PanelFileOutcome::TimedOut,
                            "",
                        ),
                        open: None,
                    })
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(done) = result {
                ready.push(done);
                self.in_flight.swap_remove(idx);
            } else {
                idx += 1;
            }
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::sync::panel_file::PanelFileNodeService;
    use crate::terminal::Terminal;

    const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRtest-png";

    #[test]
    fn submit_open_runs_off_session_thread_and_wakes_on_completion() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        fs::create_dir_all(&home).expect("home");
        let file_path = home.join("shot.png");
        fs::write(&file_path, PNG_BYTES).expect("write png");

        let (term, _mirror) = Terminal::spawn_synced_mirror(24, 120, 64);
        let handle = term.sync_handle();
        handle.feed_test_bytes(format!("saved {}\r\n", file_path.display()).as_bytes());

        let policy = PanelFilePolicy::new(Some(home), Some(dir.path().join("tmp")));
        let mut svc = PanelFileNodeService::new(policy);
        let notified = Arc::new(AtomicBool::new(false));
        let notify_flag = Arc::clone(&notified);
        let wake: SyncWakeFn = Arc::new(move || notify_flag.store(true, Ordering::Release));

        let req = PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            path: file_path.to_string_lossy().into_owned(),
        };

        // Hold the terminal lock so a synchronous scan would deadlock.
        let (locked_tx, locked_rx) = mpsc::sync_channel::<()>(1);
        let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
        let lock_term = handle.clone();
        let holder = std::thread::spawn(move || {
            let _guard = lock_term.lock_for_test();
            let _ = locked_tx.send(());
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });
        locked_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("holder acquired lock");
        let immediate = svc.submit_open(
            req,
            crate::sync::panel_file::PanelFileOpenContext {
                allow_enabled: true,
                scoped: false,
                terminal: Some(handle),
                cwd: None,
                document: None,
                client: PanelFileClientMeta::unknown(),
            },
            wake,
        );
        let _ = done_tx.send(());
        holder.join().expect("join holder");
        assert!(immediate.is_none(), "open must run off-thread without blocking");
        assert!(svc.has_pending_opens());

        let deadline = Instant::now() + Duration::from_secs(5);
        while !notified.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(notified.load(Ordering::Acquire), "worker must wake publisher session");

        let chunks = svc.take_ready_opens(Instant::now());
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].outcome, PanelFileOutcome::Ok as i32);
        assert_eq!(chunks[0].data, PNG_BYTES);
        assert!(!svc.has_pending_opens());
    }
}
