use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_PANEL_FILE_BYTES, PANEL_FILE_MEDIA_GIF, PANEL_FILE_MEDIA_JPEG, PANEL_FILE_MEDIA_MP4, PANEL_FILE_MEDIA_PDF,
    PANEL_FILE_MEDIA_PNG, PANEL_FILE_MEDIA_QUICKTIME, PANEL_FILE_MEDIA_WEBP, PanelFileChunk, PanelFileChunkAck,
    PanelFileOutcome, PanelFileRequest, detect_allowed_panel_file_media_type, is_allowed_panel_file_media_type,
};
use thiserror::Error;

pub(crate) const DEFAULT_CLIENT_PANEL_FILE_TIMEOUT: Duration = Duration::from_secs(45);

/// Completed file fetched from a home panel through Device Sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedPanelFile {
    pub node_id: String,
    pub panel_id: String,
    pub path: String,
    pub media_type: String,
    pub bytes: Vec<u8>,
}

impl FetchedPanelFile {
    /// The file name suffix of the type, with the dot. The subscriber compared the type with the first bytes of the
    /// file, so the suffix agrees with the content.
    #[must_use]
    pub fn suffix(&self) -> Option<&'static str> {
        match self.media_type.as_str() {
            PANEL_FILE_MEDIA_PNG => Some(".png"),
            PANEL_FILE_MEDIA_JPEG => Some(".jpg"),
            PANEL_FILE_MEDIA_GIF => Some(".gif"),
            PANEL_FILE_MEDIA_WEBP => Some(".webp"),
            PANEL_FILE_MEDIA_PDF => Some(".pdf"),
            PANEL_FILE_MEDIA_MP4 => Some(".mp4"),
            PANEL_FILE_MEDIA_QUICKTIME => Some(".mov"),
            _ => None,
        }
    }
}

/// Typed failure returned when a panel file fetch cannot start or complete.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PanelFileFetchError {
    #[error("home does not support panel file fetch")]
    Unsupported,
    #[error("device role does not allow panel file fetch")]
    RoleDenied,
    #[error("sync subscriber is offline")]
    Offline,
    #[error("invalid panel file request: {0}")]
    InvalidRequest(String),
    #[error("another panel file transfer is already in progress")]
    Busy,
    #[error("panel file request was refused")]
    Refused,
    #[error("panel file fetch is disabled on home")]
    Disabled,
    #[error("panel file is unavailable")]
    Unavailable,
    #[error("panel file request was rate limited")]
    RateLimited,
    #[error("panel file transfer timed out")]
    TimedOut,
    #[error("panel file transfer was interrupted")]
    Disconnected,
}

/// Handle to one in-flight panel file fetch. Dropping it cancels local assembly.
pub struct PanelFileFetchHandle {
    request_id: u64,
    rx: Receiver<Result<FetchedPanelFile, PanelFileFetchError>>,
    cancelled: Arc<AtomicBool>,
    progress: Arc<FetchProgress>,
}

/// The bytes that the subscriber received, and the size that the home declared.
#[derive(Default)]
struct FetchProgress {
    received: AtomicU64,
    total: AtomicU64,
}

impl PanelFileFetchHandle {
    #[must_use]
    pub const fn request_id(&self) -> u64 {
        self.request_id
    }

    /// The bytes received, and the size of the file. The size is 0 until the first chunk arrives.
    #[must_use]
    pub fn progress(&self) -> (u64, u64) {
        (
            self.progress.received.load(Ordering::Acquire),
            self.progress.total.load(Ordering::Acquire),
        )
    }

    /// Non-blocking poll for UI callers; returns `None` while the transfer is still running.
    #[must_use]
    pub fn try_recv(&self) -> Option<Result<FetchedPanelFile, PanelFileFetchError>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(PanelFileFetchError::Disconnected)),
        }
    }

    /// Wait up to `timeout` for completion. Call only on worker threads or tests, never on the UI thread.
    ///
    /// # Errors
    /// Returns [`PanelFileFetchError`] on refusal, unavailability, timeout, or disconnection.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<FetchedPanelFile, PanelFileFetchError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(PanelFileFetchError::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(PanelFileFetchError::Disconnected),
        }
    }
}

impl Drop for PanelFileFetchHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct ActiveClientFetch {
    request_id: u64,
    node_id: String,
    panel_id: String,
    path: String,
    expected_seq: u32,
    total_size: Option<u64>,
    media_type: Option<String>,
    bytes: Vec<u8>,
    last_activity: Instant,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
    progress: Arc<FetchProgress>,
    tx: SyncSender<Result<FetchedPanelFile, PanelFileFetchError>>,
}

#[derive(Default)]
pub(crate) struct SubscriberFileFetchState {
    next_request_id: u64,
    queued: Option<(PanelFileRequest, ActiveClientFetch)>,
    active: Option<ActiveClientFetch>,
}

impl SubscriberFileFetchState {
    fn prune_cancelled(&mut self) {
        if self
            .queued
            .as_ref()
            .is_some_and(|(_, f)| f.cancelled.load(Ordering::Acquire))
        {
            self.queued = None;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.cancelled.load(Ordering::Acquire))
        {
            self.active = None;
        }
    }

    pub(crate) fn has_in_flight(&self) -> bool {
        let queued = self
            .queued
            .as_ref()
            .is_some_and(|(_, f)| !f.cancelled.load(Ordering::Acquire));
        let active = self
            .active
            .as_ref()
            .is_some_and(|a| !a.cancelled.load(Ordering::Acquire));
        queued || active
    }

    pub(crate) fn start_request(
        &mut self,
        node_id: &str,
        panel_id: &str,
        path: &str,
        timeout: Duration,
    ) -> Result<PanelFileFetchHandle, PanelFileFetchError> {
        self.prune_cancelled();
        if self.has_in_flight() {
            return Err(PanelFileFetchError::Busy);
        }
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        let request_id = self.next_request_id;
        let (tx, rx) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(FetchProgress::default());
        let req = PanelFileRequest {
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            request_id,
            path: path.to_string(),
        };
        let active = ActiveClientFetch {
            request_id,
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            path: path.to_string(),
            expected_seq: 0,
            total_size: None,
            media_type: None,
            bytes: Vec::new(),
            last_activity: Instant::now(),
            timeout,
            cancelled: Arc::clone(&cancelled),
            progress: Arc::clone(&progress),
            tx,
        };
        self.queued = Some((req, active));
        Ok(PanelFileFetchHandle {
            request_id,
            rx,
            cancelled,
            progress,
        })
    }

    pub(crate) fn take_outbound_request(&mut self) -> Option<PanelFileRequest> {
        let (req, mut fetch) = self.queued.take()?;
        if fetch.cancelled.load(Ordering::Acquire) {
            return None;
        }
        fetch.last_activity = Instant::now();
        self.active = Some(fetch);
        Some(req)
    }

    pub(crate) fn on_chunk(&mut self, chunk: &PanelFileChunk) -> Option<PanelFileChunkAck> {
        let matches = self.active.as_ref().is_some_and(|a| {
            a.request_id == chunk.request_id && a.node_id == chunk.node_id && a.panel_id == chunk.panel_id
        });
        if !matches {
            return None;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.cancelled.load(Ordering::Acquire))
        {
            self.active = None;
            return None;
        }

        let outcome = PanelFileOutcome::try_from(chunk.outcome).unwrap_or(PanelFileOutcome::Unspecified);
        if outcome != PanelFileOutcome::Ok {
            let err = map_outcome_error(outcome);
            if let Some(done) = self.active.take() {
                let _ = done.tx.try_send(Err(err));
            }
            return None;
        }

        let active = self.active.as_mut()?;
        if !validate_chunk_against_active(active, chunk) {
            if let Some(done) = self.active.take() {
                let _ = done.tx.try_send(Err(PanelFileFetchError::Unavailable));
            }
            return None;
        }

        if active.bytes.is_empty()
            && let Ok(cap) = usize::try_from(chunk.total_size)
        {
            let max_cap = usize::try_from(MAX_PANEL_FILE_BYTES).unwrap_or(usize::MAX);
            active.bytes.reserve(cap.min(max_cap));
        }
        active.bytes.extend_from_slice(&chunk.data);
        active.progress.total.store(chunk.total_size, Ordering::Release);
        active
            .progress
            .received
            .store(active.bytes.len() as u64, Ordering::Release);
        active.expected_seq = active.expected_seq.saturating_add(1);
        active.last_activity = Instant::now();

        if chunk.last {
            let done = self.active.take()?;
            let result = if done.total_size == Some(done.bytes.len() as u64)
                && let Some(media_type) = done.media_type
            {
                Ok(FetchedPanelFile {
                    node_id: done.node_id,
                    panel_id: done.panel_id,
                    path: done.path,
                    media_type,
                    bytes: done.bytes,
                })
            } else {
                Err(PanelFileFetchError::Unavailable)
            };
            let _ = done.tx.try_send(result);
            return None;
        }

        Some(PanelFileChunkAck {
            node_id: chunk.node_id.clone(),
            panel_id: chunk.panel_id.clone(),
            request_id: chunk.request_id,
            seq: chunk.seq,
        })
    }

    pub(crate) fn sweep_timeout(&mut self, now: Instant) {
        if let Some(active) = &self.active {
            if active.cancelled.load(Ordering::Acquire) {
                self.active = None;
            } else if now.saturating_duration_since(active.last_activity) >= active.timeout
                && let Some(done) = self.active.take()
            {
                let _ = done.tx.try_send(Err(PanelFileFetchError::TimedOut));
            }
        }
    }

    pub(crate) fn fail_all(&mut self, err: PanelFileFetchError) {
        if let Some((_, done)) = self.queued.take() {
            let _ = done.tx.try_send(Err(err.clone()));
        }
        if let Some(done) = self.active.take() {
            let _ = done.tx.try_send(Err(err));
        }
    }
}

fn validate_chunk_against_active(active: &mut ActiveClientFetch, chunk: &PanelFileChunk) -> bool {
    if chunk.seq != active.expected_seq || chunk.total_size == 0 || chunk.total_size > MAX_PANEL_FILE_BYTES {
        return false;
    }
    if !is_allowed_panel_file_media_type(&chunk.media_type) {
        return false;
    }
    if chunk.seq == 0 && detect_allowed_panel_file_media_type(&chunk.data) != Some(chunk.media_type.as_str()) {
        return false;
    }
    let total = *active.total_size.get_or_insert(chunk.total_size);
    let media = active.media_type.get_or_insert_with(|| chunk.media_type.clone());
    if total != chunk.total_size || media != &chunk.media_type {
        return false;
    }
    let next_len = (active.bytes.len() as u64).saturating_add(chunk.data.len() as u64);
    next_len <= total && (!chunk.last || next_len == total)
}

const fn map_outcome_error(outcome: PanelFileOutcome) -> PanelFileFetchError {
    match outcome {
        PanelFileOutcome::Refused | PanelFileOutcome::Unspecified | PanelFileOutcome::Ok => {
            PanelFileFetchError::Refused
        }
        PanelFileOutcome::Disabled => PanelFileFetchError::Disabled,
        PanelFileOutcome::Unavailable => PanelFileFetchError::Unavailable,
        PanelFileOutcome::RateLimited => PanelFileFetchError::RateLimited,
        PanelFileOutcome::TimedOut => PanelFileFetchError::TimedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_fetch_handle_reports_the_received_bytes_and_the_file_size() {
        let mut state = SubscriberFileFetchState::default();
        let handle = state
            .start_request("n", "p", "/home/u/a.png", Duration::from_secs(5))
            .expect("request");
        let request_id = state.take_outbound_request().expect("outbound").request_id;
        assert_eq!(handle.progress(), (0, 0));

        let chunk = |seq, data: Vec<u8>, last| PanelFileChunk {
            node_id: "n".into(),
            panel_id: "p".into(),
            request_id,
            seq,
            data,
            last,
            total_size: 24,
            media_type: PANEL_FILE_MEDIA_PNG.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        };
        let mut first = b"\x89PNG\r\n\x1a\n".to_vec();
        first.resize(16, 0);
        assert!(state.on_chunk(&chunk(0, first, false)).is_some());
        assert_eq!(handle.progress(), (16, 24));
        assert!(state.on_chunk(&chunk(1, vec![0; 8], true)).is_none());
        assert_eq!(handle.progress(), (24, 24));
        let file = handle.try_recv().and_then(Result::ok).expect("file");
        assert_eq!((file.bytes.len(), file.suffix()), (24, Some(".png")));
        let mp4 = FetchedPanelFile {
            media_type: PANEL_FILE_MEDIA_MP4.into(),
            ..file.clone()
        };
        assert_eq!(mp4.suffix(), Some(".mp4"));
        let mov = FetchedPanelFile {
            media_type: PANEL_FILE_MEDIA_QUICKTIME.into(),
            ..file.clone()
        };
        assert_eq!(mov.suffix(), Some(".mov"));
        let unknown = FetchedPanelFile {
            media_type: "text/html".into(),
            ..file
        };
        assert_eq!(unknown.suffix(), None);
    }

    #[test]
    fn sync_dropped_fetch_handle_clears_busy_immediately_for_next_request() {
        let mut state = SubscriberFileFetchState::default();
        let first = state
            .start_request("n", "p", "/home/u/first.png", Duration::from_secs(5))
            .expect("first request");
        assert!(state.has_in_flight());
        drop(first);
        assert!(!state.has_in_flight());

        let second = state
            .start_request("n", "p", "/home/u/second.png", Duration::from_secs(5))
            .expect("second request after cancelled queued");
        let _ = state.take_outbound_request().expect("sent second");
        drop(second);
        assert!(!state.has_in_flight());

        let third = state
            .start_request("n", "p", "/home/u/third.png", Duration::from_secs(5))
            .expect("third request after cancelled active");
        assert_eq!(third.request_id(), 3);
    }
}
