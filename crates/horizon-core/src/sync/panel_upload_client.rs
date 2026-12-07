//! Away-side client of a panel file upload: it sends one local image or PDF to a home panel in chunks, one chunk for
//! each reply, and gives back the path that the home saved. The read of the local file blocks, so it runs on a worker
//! thread; the other calls only take the subscriber lock.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_PANEL_FILE_BYTES, MAX_PANEL_FILE_CHUNK_BYTES, PanelFileChunk, PanelFileOutcome, PanelFileUploadReply,
    detect_allowed_panel_file_media_type,
};
use thiserror::Error;

/// The bytes that hold the signature of each allowed file type.
const PROBE_BYTES: u64 = 64;

/// Typed failure of a panel file upload, before or after the first chunk.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PanelFileUploadError {
    #[error("home does not support panel file upload")]
    Unsupported,
    #[error("device role does not allow panel file upload")]
    RoleDenied,
    #[error("sync subscriber is offline")]
    Offline,
    #[error("invalid panel file upload: {0}")]
    InvalidRequest(String),
    #[error("another panel file transfer is already in progress")]
    Busy,
    #[error("the local file cannot be read")]
    Unreadable,
    #[error("the local file is empty")]
    Empty,
    #[error("the local file is larger than the panel file limit")]
    TooLarge,
    #[error("the local file is not an image or a PDF")]
    UnsupportedType,
    #[error("panel file upload was refused")]
    Refused,
    #[error("panel files are disabled on home")]
    Disabled,
    #[error("home could not receive the panel file")]
    Unavailable,
    #[error("panel file upload was rate limited")]
    RateLimited,
    #[error("panel file upload timed out")]
    TimedOut,
    #[error("panel file upload was interrupted")]
    Disconnected,
}

/// One local file that passed the size and type checks of a panel upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelUploadFile {
    bytes: Vec<u8>,
    media_type: &'static str,
}

impl PanelUploadFile {
    /// Check the size and the type of a local file without the read of its full content, so that a drop of some
    /// files can stop before it sends the first one. This call blocks on file I/O: use a worker thread.
    ///
    /// # Errors
    /// Returns the same [`PanelFileUploadError`] that [`Self::read`] returns for this file.
    pub fn probe(path: &Path) -> Result<(), PanelFileUploadError> {
        let mut header = Vec::new();
        open_regular(path)?
            .take(PROBE_BYTES)
            .read_to_end(&mut header)
            .map_err(|_| PanelFileUploadError::Unreadable)?;
        Self::from_bytes(header).map(drop)
    }

    /// Read and check a local file. This call blocks on file I/O: use a worker thread.
    ///
    /// # Errors
    /// Returns [`PanelFileUploadError`] when the path is not a readable regular file, or the content is empty, too
    /// large or not an allowed type.
    pub fn read(path: &Path) -> Result<Self, PanelFileUploadError> {
        let mut bytes = Vec::new();
        // The file can grow after the length check, so the read stops one byte after the limit.
        open_regular(path)?
            .take(MAX_PANEL_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| PanelFileUploadError::Unreadable)?;
        Self::from_bytes(bytes)
    }

    /// Check file content that is already in memory.
    ///
    /// # Errors
    /// Returns [`PanelFileUploadError`] when the content is empty, too large or not an allowed type.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, PanelFileUploadError> {
        if bytes.is_empty() {
            return Err(PanelFileUploadError::Empty);
        }
        if bytes.len() as u64 > MAX_PANEL_FILE_BYTES {
            return Err(PanelFileUploadError::TooLarge);
        }
        let media_type = detect_allowed_panel_file_media_type(&bytes).ok_or(PanelFileUploadError::UnsupportedType)?;
        Ok(Self { bytes, media_type })
    }

    #[must_use]
    pub fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    #[must_use]
    pub const fn media_type(&self) -> &'static str {
        self.media_type
    }
}

/// Open a regular file of at most [`MAX_PANEL_FILE_BYTES`].
fn open_regular(path: &Path) -> Result<File, PanelFileUploadError> {
    let unreadable = |_| PanelFileUploadError::Unreadable;
    // Examine the path before the open: the open of a FIFO would wait for a writer.
    if !std::fs::metadata(path).map_err(unreadable)?.is_file() {
        return Err(PanelFileUploadError::Unreadable);
    }
    let file = File::open(path).map_err(unreadable)?;
    let meta = file.metadata().map_err(unreadable)?;
    if !meta.is_file() {
        return Err(PanelFileUploadError::Unreadable);
    }
    if meta.len() > MAX_PANEL_FILE_BYTES {
        return Err(PanelFileUploadError::TooLarge);
    }
    Ok(file)
}

/// Handle to one upload. When it drops, the subscriber sends no more chunks of this upload.
pub struct PanelFileUploadHandle {
    rx: Receiver<Result<String, PanelFileUploadError>>,
    cancelled: Arc<AtomicBool>,
    acknowledged: Arc<AtomicU64>,
    total: u64,
}

impl PanelFileUploadHandle {
    /// Non-blocking poll for UI callers. `Ok` carries the path of the saved file on the home.
    #[must_use]
    pub fn try_recv(&self) -> Option<Result<String, PanelFileUploadError>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(PanelFileUploadError::Disconnected)),
        }
    }

    /// Wait up to `timeout` for the end of the upload. Call only on worker threads or tests, never on the UI thread.
    ///
    /// # Errors
    /// Returns [`PanelFileUploadError`] on refusal, timeout or disconnection.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<String, PanelFileUploadError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => Err(PanelFileUploadError::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(PanelFileUploadError::Disconnected),
        }
    }

    /// The bytes that the home acknowledged, and the size of the file.
    #[must_use]
    pub fn progress(&self) -> (u64, u64) {
        (self.acknowledged.load(Ordering::Acquire), self.total)
    }
}

impl Drop for PanelFileUploadHandle {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct ActiveUpload {
    request_id: u64,
    node_id: String,
    panel_id: String,
    file: PanelUploadFile,
    window: usize,
    /// The bytes already sent to the hub.
    send_offset: usize,
    next_send_seq: u32,
    /// The bytes that the home acknowledged.
    acked_offset: usize,
    next_ack_seq: u32,
    /// Lengths of chunks currently in flight awaiting replies, in send order.
    in_flight: VecDeque<usize>,
    last_activity: Instant,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
    acknowledged: Arc<AtomicU64>,
    tx: SyncSender<Result<String, PanelFileUploadError>>,
}

impl ActiveUpload {
    fn drain_window(&mut self, now: Instant) -> Vec<PanelFileChunk> {
        let total = self.file.bytes.len();
        let mut out = Vec::new();
        while self.in_flight.len() < self.window && self.send_offset < total {
            let end = self.send_offset.saturating_add(MAX_PANEL_FILE_CHUNK_BYTES).min(total);
            let len = end - self.send_offset;
            let seq = self.next_send_seq;
            let chunk = PanelFileChunk {
                node_id: self.node_id.clone(),
                panel_id: self.panel_id.clone(),
                request_id: self.request_id,
                seq,
                data: self.file.bytes[self.send_offset..end].to_vec(),
                last: end == total,
                total_size: total as u64,
                media_type: self.file.media_type.to_string(),
                outcome: PanelFileOutcome::Ok as i32,
                ..Default::default()
            };
            self.send_offset = end;
            self.next_send_seq = self.next_send_seq.saturating_add(1);
            self.in_flight.push_back(len);
            self.last_activity = now;
            out.push(chunk);
        }
        out
    }

    fn finish(self, result: Result<String, PanelFileUploadError>) {
        let _ = self.tx.try_send(result);
    }
}

/// The upload of one subscriber connection. The hub permits one transfer for each device, so one upload runs at a time.
#[derive(Default)]
pub(crate) struct SubscriberFileUploadState {
    next_request_id: u64,
    active: Option<ActiveUpload>,
}

impl SubscriberFileUploadState {
    pub(crate) fn has_in_flight(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn start(
        &mut self,
        node_id: &str,
        panel_id: &str,
        file: PanelUploadFile,
        timeout: Duration,
        window: usize,
    ) -> Result<PanelFileUploadHandle, PanelFileUploadError> {
        if self.active.is_some() {
            return Err(PanelFileUploadError::Busy);
        }
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        let (tx, rx) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let acknowledged = Arc::new(AtomicU64::new(0));
        let total = file.len();
        self.active = Some(ActiveUpload {
            request_id: self.next_request_id,
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            file,
            window: window.max(1),
            send_offset: 0,
            next_send_seq: 0,
            acked_offset: 0,
            next_ack_seq: 0,
            in_flight: VecDeque::new(),
            last_activity: Instant::now(),
            timeout,
            cancelled: Arc::clone(&cancelled),
            acknowledged: Arc::clone(&acknowledged),
            tx,
        });
        Ok(PanelFileUploadHandle {
            rx,
            cancelled,
            acknowledged,
            total,
        })
    }

    /// Take up to `window` outbound chunks for the active upload.
    pub(crate) fn take_outbound_chunks(&mut self, now: Instant) -> Vec<PanelFileChunk> {
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.cancelled.load(Ordering::Acquire))
        {
            self.active = None;
        }
        let Some(active) = self.active.as_mut() else {
            return Vec::new();
        };
        active.drain_window(now)
    }

    /// Apply the reply to the oldest chunk in flight. Returns any newly eligible chunks in the window.
    pub(crate) fn on_reply(&mut self, reply: &PanelFileUploadReply, now: Instant) -> Vec<PanelFileChunk> {
        let matches = self.active.as_ref().is_some_and(|a| {
            a.request_id == reply.request_id && a.node_id == reply.node_id && a.panel_id == reply.panel_id
        });
        if !matches {
            return Vec::new();
        }
        let Some(mut active) = self.active.take() else {
            return Vec::new();
        };
        if active.cancelled.load(Ordering::Acquire) {
            return Vec::new();
        }
        let outcome = PanelFileOutcome::try_from(reply.outcome).unwrap_or(PanelFileOutcome::Unspecified);
        if outcome != PanelFileOutcome::Ok {
            active.finish(Err(map_outcome_error(outcome)));
            return Vec::new();
        }
        let Some(sent) = (reply.seq == active.next_ack_seq)
            .then(|| active.in_flight.pop_front())
            .flatten()
        else {
            active.finish(Err(PanelFileUploadError::Unavailable));
            return Vec::new();
        };
        active.acked_offset += sent;
        active.next_ack_seq = active.next_ack_seq.saturating_add(1);
        active.acknowledged.store(active.acked_offset as u64, Ordering::Release);
        active.last_activity = now;
        let complete = active.acked_offset == active.file.bytes.len();
        // The home gives the path with the last reply only: a path at another time is a protocol error.
        if complete == reply.saved_path.is_empty() {
            active.finish(Err(PanelFileUploadError::Unavailable));
            return Vec::new();
        }
        if complete {
            active.finish(Ok(reply.saved_path.clone()));
            return Vec::new();
        }
        let chunks = active.drain_window(now);
        self.active = Some(active);
        chunks
    }

    pub(crate) fn sweep_timeout(&mut self, now: Instant) {
        let Some(active) = &self.active else { return };
        if active.cancelled.load(Ordering::Acquire) {
            self.active = None;
        } else if now.saturating_duration_since(active.last_activity) >= active.timeout
            && let Some(done) = self.active.take()
        {
            done.finish(Err(PanelFileUploadError::TimedOut));
        }
    }

    pub(crate) fn fail_all(&mut self, err: PanelFileUploadError) {
        if let Some(done) = self.active.take() {
            done.finish(Err(err));
        }
    }
}

const fn map_outcome_error(outcome: PanelFileOutcome) -> PanelFileUploadError {
    match outcome {
        PanelFileOutcome::Refused | PanelFileOutcome::Unspecified | PanelFileOutcome::Ok => {
            PanelFileUploadError::Refused
        }
        PanelFileOutcome::Disabled => PanelFileUploadError::Disabled,
        PanelFileOutcome::Unavailable => PanelFileUploadError::Unavailable,
        PanelFileOutcome::RateLimited => PanelFileUploadError::RateLimited,
        PanelFileOutcome::TimedOut => PanelFileUploadError::TimedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn png(len: usize) -> PanelUploadFile {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(len, 0x5A);
        PanelUploadFile::from_bytes(bytes).expect("png")
    }

    fn reply(chunk: &PanelFileChunk, outcome: PanelFileOutcome, saved_path: &str) -> PanelFileUploadReply {
        horizon_sync_protocol::upload_reply(chunk, outcome, saved_path.to_string())
    }

    #[test]
    fn sync_upload_client_checks_the_local_file_before_it_sends() {
        let tmp = tempfile::tempdir().expect("tmp");
        let text = tmp.path().join("notes.txt");
        std::fs::write(&text, "plain text").expect("text");
        let empty = tmp.path().join("empty.png");
        std::fs::write(&empty, "").expect("empty");
        let image = tmp.path().join("shot.png");
        std::fs::write(&image, b"\x89PNG\r\n\x1a\nbody").expect("image");

        assert_eq!(PanelUploadFile::read(&text), Err(PanelFileUploadError::UnsupportedType));
        assert_eq!(PanelUploadFile::read(&empty), Err(PanelFileUploadError::Empty));
        assert_eq!(PanelUploadFile::read(tmp.path()), Err(PanelFileUploadError::Unreadable));
        assert_eq!(
            PanelUploadFile::read(&tmp.path().join("absent.png")),
            Err(PanelFileUploadError::Unreadable)
        );
        assert_eq!(
            PanelUploadFile::probe(&text),
            Err(PanelFileUploadError::UnsupportedType)
        );
        assert_eq!(PanelUploadFile::probe(&empty), Err(PanelFileUploadError::Empty));
        assert_eq!(
            PanelUploadFile::probe(tmp.path()),
            Err(PanelFileUploadError::Unreadable)
        );
        assert_eq!(PanelUploadFile::probe(&image), Ok(()));
        let sparse = tmp.path().join("large.png");
        let file = File::create(&sparse).expect("large");
        file.set_len(MAX_PANEL_FILE_BYTES + 1).expect("length");
        assert_eq!(PanelUploadFile::probe(&sparse), Err(PanelFileUploadError::TooLarge));
        assert_eq!(PanelUploadFile::read(&sparse), Err(PanelFileUploadError::TooLarge));
        let read = PanelUploadFile::read(&image).expect("image");
        assert_eq!((read.len(), read.media_type()), (12, "image/png"));
        let mut large = b"%PDF-".to_vec();
        large.resize(usize::try_from(MAX_PANEL_FILE_BYTES).expect("limit") + 1, 0);
        assert_eq!(PanelUploadFile::from_bytes(large), Err(PanelFileUploadError::TooLarge));
    }

    #[test]
    fn sync_upload_client_sends_one_chunk_for_each_reply_and_returns_the_saved_path() {
        let mut state = SubscriberFileUploadState::default();
        let now = Instant::now();
        let handle = state
            .start("home", "panel", png(MAX_PANEL_FILE_CHUNK_BYTES + 10), TIMEOUT, 1)
            .expect("start");
        assert_eq!(
            state.start("home", "panel", png(16), TIMEOUT, 1).err(),
            Some(PanelFileUploadError::Busy)
        );
        let mut out = state.take_outbound_chunks(now);
        assert_eq!(out.len(), 1);
        let first = out.remove(0);
        assert_eq!(
            (first.seq, first.last, first.data.len()),
            (0, false, MAX_PANEL_FILE_CHUNK_BYTES)
        );
        assert!(state.take_outbound_chunks(now).is_empty(), "one chunk in flight");
        let stray = PanelFileUploadReply {
            request_id: first.request_id + 1,
            ..reply(&first, PanelFileOutcome::Ok, "")
        };
        assert!(state.on_reply(&stray, now).is_empty());
        assert!(
            handle.try_recv().is_none(),
            "a reply to another request changes nothing"
        );

        let mut next = state.on_reply(&reply(&first, PanelFileOutcome::Ok, ""), now);
        assert_eq!(next.len(), 1);
        let second = next.remove(0);
        assert_eq!((second.seq, second.last, second.data.len()), (1, true, 10));
        assert_eq!(handle.progress(), (MAX_PANEL_FILE_CHUNK_BYTES as u64, first.total_size));
        assert!(
            state
                .on_reply(
                    &reply(&second, PanelFileOutcome::Ok, "/home/u/.horizon-panel-files/p/a.png"),
                    now
                )
                .is_empty()
        );
        assert_eq!(
            handle.try_recv(),
            Some(Ok("/home/u/.horizon-panel-files/p/a.png".to_string()))
        );
        assert!(!state.has_in_flight());
    }

    #[test]
    fn sync_upload_client_ends_on_a_refusal_a_wrong_reply_a_timeout_and_a_dropped_handle() {
        let now = Instant::now();
        let outcomes = [
            (PanelFileOutcome::Disabled, PanelFileUploadError::Disabled),
            (PanelFileOutcome::Refused, PanelFileUploadError::Refused),
            (PanelFileOutcome::Unavailable, PanelFileUploadError::Unavailable),
            (PanelFileOutcome::RateLimited, PanelFileUploadError::RateLimited),
            (PanelFileOutcome::TimedOut, PanelFileUploadError::TimedOut),
        ];
        for (outcome, error) in outcomes {
            let mut state = SubscriberFileUploadState::default();
            let handle = state.start("home", "panel", png(32), TIMEOUT, 1).expect("start");
            let chunk = state.take_outbound_chunks(now).remove(0);
            assert!(state.on_reply(&reply(&chunk, outcome, ""), now).is_empty());
            assert_eq!(handle.try_recv(), Some(Err(error)));
            assert!(!state.has_in_flight());
        }

        // A last reply without a path, and a path before the last chunk, are protocol errors.
        let mut state = SubscriberFileUploadState::default();
        let handle = state.start("home", "panel", png(32), TIMEOUT, 1).expect("start");
        let chunk = state.take_outbound_chunks(now).remove(0);
        assert!(state.on_reply(&reply(&chunk, PanelFileOutcome::Ok, ""), now).is_empty());
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::Unavailable)));
        let handle = state
            .start("home", "panel", png(MAX_PANEL_FILE_CHUNK_BYTES + 1), TIMEOUT, 1)
            .expect("start");
        let chunk = state.take_outbound_chunks(now).remove(0);
        assert!(
            state
                .on_reply(&reply(&chunk, PanelFileOutcome::Ok, "/early.png"), now)
                .is_empty()
        );
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::Unavailable)));

        let handle = state.start("home", "panel", png(32), TIMEOUT, 1).expect("start");
        let _ = state.take_outbound_chunks(now);
        state.sweep_timeout(now + TIMEOUT / 2);
        assert!(handle.try_recv().is_none());
        state.sweep_timeout(now + TIMEOUT);
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::TimedOut)));

        let handle = state.start("home", "panel", png(32), TIMEOUT, 1).expect("start");
        drop(handle);
        assert!(
            state.take_outbound_chunks(now).is_empty(),
            "a dropped upload sends nothing"
        );
        assert!(!state.has_in_flight());

        let handle = state.start("home", "panel", png(32), TIMEOUT, 1).expect("start");
        state.fail_all(PanelFileUploadError::Disconnected);
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::Disconnected)));
    }

    #[test]
    fn sync_upload_client_pipelines_up_to_window_and_refills_in_order() {
        let mut state = SubscriberFileUploadState::default();
        let now = Instant::now();
        let handle = state
            .start("home", "panel", png(3 * MAX_PANEL_FILE_CHUNK_BYTES + 10), TIMEOUT, 3)
            .expect("start");
        let burst = state.take_outbound_chunks(now);
        assert_eq!(burst.len(), 3);
        assert_eq!((burst[0].seq, burst[1].seq, burst[2].seq), (0, 1, 2));
        assert!(state.take_outbound_chunks(now).is_empty(), "window is full");

        let refill = state.on_reply(&reply(&burst[0], PanelFileOutcome::Ok, ""), now);
        assert_eq!(refill.len(), 1);
        assert_eq!((refill[0].seq, refill[0].last), (3, true));
        assert!(
            state
                .on_reply(&reply(&burst[1], PanelFileOutcome::Ok, ""), now)
                .is_empty()
        );
        assert!(
            state
                .on_reply(&reply(&burst[2], PanelFileOutcome::Ok, ""), now)
                .is_empty()
        );
        assert!(
            state
                .on_reply(&reply(&refill[0], PanelFileOutcome::Ok, "/home/u/saved.png"), now)
                .is_empty()
        );
        assert_eq!(handle.try_recv(), Some(Ok("/home/u/saved.png".to_string())));
        assert!(!state.has_in_flight());
    }
}
