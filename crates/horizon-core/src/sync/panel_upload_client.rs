//! Away-side client of a panel file upload: it streams one local regular file to a home panel in chunks, keeping the
//! file open and reading one chunk at a time, and gives back the path that the home saved. The probe and open of the
//! local file block, so they run on a worker thread; each active upload spawns a `sync-file-upload-read` thread that
//! reads chunks into a bounded channel so `drain_window` only pulls ready chunks without blocking under the subscriber
//! mutex.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Cursor, ErrorKind, Read, Seek as _, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_PANEL_FILE_BYTES, MAX_PANEL_FILE_CHUNK_BYTES, MAX_PANEL_UPLOAD_BYTES, MAX_PANEL_UPLOAD_FILE_NAME_BYTES,
    PANEL_FILE_UPLOAD_WINDOW, PanelFileChunk, PanelFileOutcome, PanelFileUploadReply,
    detect_legacy_panel_upload_media_type, detect_panel_upload_media_type,
};
use thiserror::Error;

/// The bytes that hold the signature of each allowed file type.
const PROBE_BYTES: u64 = 64;

/// Typed failure of a panel file upload, before or after the first chunk.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum PanelFileUploadError {
    #[error("home does not support panel file upload")]
    Unsupported,
    #[error("the home runs an older Horizon that accepts only images and PDF files of up to 20 MB")]
    HomeTooOld,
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
    #[error("the local file changed while it was being sent")]
    FileChanged,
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

enum UploadSource {
    File(File),
    Bytes(Cursor<Vec<u8>>),
    #[cfg(test)]
    Reader(Box<dyn Read + Send>),
}

impl std::fmt::Debug for UploadSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(_) => f.write_str("UploadSource::File(..)"),
            Self::Bytes(c) => write!(f, "UploadSource::Bytes({} bytes)", c.get_ref().len()),
            #[cfg(test)]
            Self::Reader(_) => f.write_str("UploadSource::Reader(..)"),
        }
    }
}

impl UploadSource {
    fn read_chunk(&mut self, expected_total: u64, offset: u64, want: usize) -> Result<Vec<u8>, PanelFileUploadError> {
        if let Self::File(file) = self {
            let meta = file.metadata().map_err(|_| PanelFileUploadError::Unreadable)?;
            if meta.len() != expected_total {
                return Err(PanelFileUploadError::FileChanged);
            }
        }
        let reader: &mut dyn Read = match self {
            Self::File(file) => file,
            Self::Bytes(cursor) => cursor,
            #[cfg(test)]
            Self::Reader(reader) => reader.as_mut(),
        };
        let mut buf = vec![0u8; want];
        let mut filled = 0;
        while filled < want {
            match reader.read(&mut buf[filled..]) {
                Ok(0) => return Err(PanelFileUploadError::FileChanged),
                Ok(n) => filled += n,
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err(PanelFileUploadError::Unreadable),
            }
        }
        if offset.saturating_add(want as u64) == expected_total {
            let mut extra = [0u8; 1];
            loop {
                match reader.read(&mut extra) {
                    Ok(0) => break,
                    Ok(_) => return Err(PanelFileUploadError::FileChanged),
                    Err(err) if err.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return Err(PanelFileUploadError::Unreadable),
                }
            }
        }
        Ok(buf)
    }
}

/// One local file that passed the size and type checks of a panel upload, backed by an open handle or byte buffer.
#[derive(Debug)]
pub struct PanelUploadFile {
    source: UploadSource,
    len: u64,
    media_type: &'static str,
    file_name: String,
}

impl PanelUploadFile {
    /// Check the size and the type of a local file without reading its full content, so that a drop of some
    /// files can stop before it sends the first one. This call blocks on file I/O: use a worker thread.
    ///
    /// # Errors
    /// Returns the same [`PanelFileUploadError`] that [`Self::open`] returns for this file.
    pub fn probe(path: &Path, allow_any: bool) -> Result<(), PanelFileUploadError> {
        let (file, len) = open_regular(path, allow_any)?;
        let mut header = Vec::new();
        file.take(PROBE_BYTES)
            .read_to_end(&mut header)
            .map_err(|_| PanelFileUploadError::Unreadable)?;
        classify_header(&header, len, allow_any).map(drop)
    }

    /// Open and check a local file for streaming chunk-by-chunk upload without loading it into memory.
    /// This call blocks on file I/O: use a worker thread.
    ///
    /// # Errors
    /// Returns [`PanelFileUploadError`] when the path is not a readable regular file, or the content is empty, too
    /// large, or requires a newer home.
    pub fn open(path: &Path, allow_any: bool) -> Result<Self, PanelFileUploadError> {
        let (mut file, len) = open_regular(path, allow_any)?;
        let mut header = Vec::new();
        (&mut file)
            .take(PROBE_BYTES)
            .read_to_end(&mut header)
            .map_err(|_| PanelFileUploadError::Unreadable)?;
        file.seek(SeekFrom::Start(0))
            .map_err(|_| PanelFileUploadError::Unreadable)?;
        let media_type = classify_header(&header, len, allow_any)?;
        let file_name = path
            .file_name()
            .map(|n| sanitize_upload_file_name(&n.to_string_lossy()))
            .unwrap_or_default();
        Ok(Self {
            source: UploadSource::File(file),
            len,
            media_type,
            file_name,
        })
    }

    /// Check file content that is already in memory.
    ///
    /// # Errors
    /// Returns [`PanelFileUploadError`] when the content is empty, too large, or requires a newer home.
    pub fn from_bytes(bytes: Vec<u8>, allow_any: bool) -> Result<Self, PanelFileUploadError> {
        let len = bytes.len() as u64;
        let media_type = classify_header(&bytes, len, allow_any)?;
        Ok(Self {
            source: UploadSource::Bytes(Cursor::new(bytes)),
            len,
            media_type,
            file_name: String::new(),
        })
    }

    #[must_use]
    pub fn with_file_name(mut self, name: &str) -> Self {
        self.file_name = sanitize_upload_file_name(name);
        self
    }

    #[must_use]
    pub const fn len(&self) -> u64 {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub const fn media_type(&self) -> &'static str {
        self.media_type
    }

    #[must_use]
    pub fn file_name(&self) -> &str {
        &self.file_name
    }
}

fn sanitize_upload_file_name(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars().filter(|ch| !ch.is_control()) {
        if out.len() + ch.len_utf8() > MAX_PANEL_UPLOAD_FILE_NAME_BYTES {
            break;
        }
        out.push(ch);
    }
    out
}

fn classify_header(header: &[u8], len: u64, allow_any: bool) -> Result<&'static str, PanelFileUploadError> {
    if len == 0 || header.is_empty() {
        return Err(PanelFileUploadError::Empty);
    }
    if len > MAX_PANEL_UPLOAD_BYTES {
        return Err(PanelFileUploadError::TooLarge);
    }
    if allow_any {
        return Ok(detect_panel_upload_media_type(header));
    }
    if len > MAX_PANEL_FILE_BYTES {
        return Err(PanelFileUploadError::HomeTooOld);
    }
    detect_legacy_panel_upload_media_type(header).ok_or(PanelFileUploadError::HomeTooOld)
}

/// Open a regular file of at most the active panel upload limit.
fn open_regular(path: &Path, allow_any: bool) -> Result<(File, u64), PanelFileUploadError> {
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
    let len = meta.len();
    if len == 0 {
        return Err(PanelFileUploadError::Empty);
    }
    if len > MAX_PANEL_UPLOAD_BYTES {
        return Err(PanelFileUploadError::TooLarge);
    }
    if !allow_any && len > MAX_PANEL_FILE_BYTES {
        return Err(PanelFileUploadError::HomeTooOld);
    }
    Ok((file, len))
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

/// Callback that wakes the subscriber I/O loop when the reader thread queues a chunk or error.
pub(crate) type UploadWake = Arc<dyn Fn() + Send + Sync>;

type UploadChunkMsg = Result<Vec<u8>, PanelFileUploadError>;

struct ActiveUpload {
    request_id: u64,
    node_id: String,
    panel_id: String,
    total: u64,
    media_type: &'static str,
    file_name: String,
    chunks: Receiver<UploadChunkMsg>,
    window: usize,
    /// The bytes already sent to the hub.
    send_offset: u64,
    next_send_seq: u32,
    /// The bytes that the home acknowledged.
    acked_offset: u64,
    next_ack_seq: u32,
    /// Lengths of chunks currently in flight awaiting replies, in send order.
    in_flight: VecDeque<usize>,
    last_activity: Instant,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
    acknowledged: Arc<AtomicU64>,
    tx: SyncSender<Result<String, PanelFileUploadError>>,
}

impl Drop for ActiveUpload {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl ActiveUpload {
    /// Pull only chunks that the reader thread has already queued. Never blocks or touches the file, because callers
    /// hold the subscriber mutex that the UI thread also takes every frame.
    fn drain_window(&mut self, now: Instant) -> Result<Vec<PanelFileChunk>, PanelFileUploadError> {
        let mut out = Vec::new();
        while self.in_flight.len() < self.window && self.send_offset < self.total {
            let data = match self.chunks.try_recv() {
                Ok(Ok(data)) => data,
                Ok(Err(err)) => return Err(err),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(PanelFileUploadError::Unreadable),
            };
            let len = data.len();
            let end = self.send_offset.saturating_add(len as u64);
            let seq = self.next_send_seq;
            let chunk = PanelFileChunk {
                node_id: self.node_id.clone(),
                panel_id: self.panel_id.clone(),
                request_id: self.request_id,
                seq,
                data,
                last: end == self.total,
                total_size: self.total,
                media_type: self.media_type.to_string(),
                outcome: PanelFileOutcome::Ok as i32,
                detail: String::new(),
                file_name: if seq == 0 {
                    self.file_name.clone()
                } else {
                    String::new()
                },
            };
            self.send_offset = end;
            self.next_send_seq = self.next_send_seq.saturating_add(1);
            self.in_flight.push_back(len);
            self.last_activity = now;
            out.push(chunk);
        }
        Ok(out)
    }

    fn finish(self, result: Result<String, PanelFileUploadError>) {
        let _ = self.tx.try_send(result);
    }
}

fn spawn_upload_reader(
    mut source: UploadSource,
    total: u64,
    channel_cap: usize,
    cancelled: Arc<AtomicBool>,
    wake: Option<UploadWake>,
) -> Result<Receiver<UploadChunkMsg>, PanelFileUploadError> {
    let (chunk_tx, chunk_rx) = mpsc::sync_channel::<UploadChunkMsg>(channel_cap);
    std::thread::Builder::new()
        .name("sync-file-upload-read".into())
        .spawn(move || {
            let mut offset: u64 = 0;
            while offset < total {
                if cancelled.load(Ordering::Acquire) {
                    return;
                }
                let remaining = total.saturating_sub(offset);
                let Ok(len) = usize::try_from(remaining.min(MAX_PANEL_FILE_CHUNK_BYTES as u64)) else {
                    let _ = chunk_tx.send(Err(PanelFileUploadError::Unreadable));
                    if let Some(wake) = &wake {
                        wake();
                    }
                    return;
                };
                match source.read_chunk(total, offset, len) {
                    Ok(data) => {
                        offset = offset.saturating_add(len as u64);
                        if chunk_tx.send(Ok(data)).is_err() {
                            return;
                        }
                        if let Some(wake) = &wake {
                            wake();
                        }
                    }
                    Err(err) => {
                        let _ = chunk_tx.send(Err(err));
                        if let Some(wake) = &wake {
                            wake();
                        }
                        return;
                    }
                }
            }
        })
        .map_err(|_| PanelFileUploadError::Unreadable)?;
    Ok(chunk_rx)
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
        wake: Option<UploadWake>,
    ) -> Result<PanelFileUploadHandle, PanelFileUploadError> {
        if self.active.is_some() {
            return Err(PanelFileUploadError::Busy);
        }
        let window = window.max(1);
        let channel_cap = window.min(PANEL_FILE_UPLOAD_WINDOW);
        let cancelled = Arc::new(AtomicBool::new(false));
        let acknowledged = Arc::new(AtomicU64::new(0));
        let total = file.len;
        let chunks = spawn_upload_reader(file.source, total, channel_cap, Arc::clone(&cancelled), wake)?;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        let (tx, rx) = mpsc::sync_channel(1);
        self.active = Some(ActiveUpload {
            request_id: self.next_request_id,
            node_id: node_id.to_string(),
            panel_id: panel_id.to_string(),
            total,
            media_type: file.media_type,
            file_name: file.file_name,
            chunks,
            window,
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
        match active.drain_window(now) {
            Ok(chunks) => chunks,
            Err(err) => {
                if let Some(done) = self.active.take() {
                    done.finish(Err(err));
                }
                Vec::new()
            }
        }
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
        active.acked_offset = active.acked_offset.saturating_add(sent as u64);
        active.next_ack_seq = active.next_ack_seq.saturating_add(1);
        active.acknowledged.store(active.acked_offset, Ordering::Release);
        active.last_activity = now;
        let complete = active.acked_offset == active.total;
        // The home gives the path with the last reply only: a path at another time is a protocol error.
        if complete == reply.saved_path.is_empty() {
            active.finish(Err(PanelFileUploadError::Unavailable));
            return Vec::new();
        }
        if complete {
            active.finish(Ok(reply.saved_path.clone()));
            return Vec::new();
        }
        match active.drain_window(now) {
            Ok(chunks) => {
                self.active = Some(active);
                chunks
            }
            Err(err) => {
                active.finish(Err(err));
                Vec::new()
            }
        }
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
        PanelUploadFile::from_bytes(bytes, true).expect("png")
    }

    fn reply(chunk: &PanelFileChunk, outcome: PanelFileOutcome, saved_path: &str) -> PanelFileUploadReply {
        horizon_sync_protocol::upload_reply(chunk, outcome, saved_path.to_string())
    }

    fn take_chunks(state: &mut SubscriberFileUploadState, now: Instant, expected: usize) -> Vec<PanelFileChunk> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut out = Vec::new();
        while out.len() < expected && Instant::now() < deadline {
            out.extend(state.take_outbound_chunks(now));
            if out.len() < expected {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(out.len(), expected, "timed out waiting for {expected} outbound chunks");
        out
    }

    fn reply_and_take_chunks(
        state: &mut SubscriberFileUploadState,
        r: &PanelFileUploadReply,
        now: Instant,
        expected: usize,
    ) -> Vec<PanelFileChunk> {
        let mut out = state.on_reply(r, now);
        let deadline = Instant::now() + Duration::from_secs(2);
        while out.len() < expected && Instant::now() < deadline {
            out.extend(state.take_outbound_chunks(now));
            if out.len() < expected {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(out.len(), expected, "timed out waiting for {expected} refill chunks");
        out
    }

    fn wait_until(cond: impl Fn() -> bool, msg: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !cond() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(cond(), "{msg}");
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

        let mp4 = tmp.path().join("clip.mp4");
        std::fs::write(&mp4, b"\x00\x00\x00\x18ftypmp42data").expect("mp4");
        let zip = tmp.path().join("archive.ZIP");
        std::fs::write(&zip, b"PK\x03\x04zipbody").expect("zip");

        // Older home (allow_any = false): rejects non-image/PDF and >20 MiB with HomeTooOld.
        assert_eq!(
            PanelUploadFile::open(&text, false).err(),
            Some(PanelFileUploadError::HomeTooOld)
        );
        assert_eq!(
            PanelUploadFile::open(&mp4, false).err(),
            Some(PanelFileUploadError::HomeTooOld)
        );
        assert_eq!(
            PanelUploadFile::probe(&text, false),
            Err(PanelFileUploadError::HomeTooOld)
        );
        assert_eq!(
            PanelUploadFile::probe(&mp4, false),
            Err(PanelFileUploadError::HomeTooOld)
        );

        // Capable home (allow_any = true): accepts MP4, ZIP, text, and images.
        assert_eq!(PanelUploadFile::probe(&mp4, true), Ok(()));
        assert_eq!(PanelUploadFile::probe(&zip, true), Ok(()));
        assert_eq!(PanelUploadFile::probe(&text, true), Ok(()));
        let opened_mp4 = PanelUploadFile::open(&mp4, true).expect("mp4");
        assert_eq!(opened_mp4.media_type(), "application/octet-stream");
        assert_eq!(opened_mp4.file_name(), "clip.mp4");
        let opened_zip = PanelUploadFile::open(&zip, true).expect("zip");
        assert_eq!(opened_zip.media_type(), "application/octet-stream");
        assert_eq!(opened_zip.file_name(), "archive.ZIP");

        assert_eq!(
            PanelUploadFile::open(&empty, true).err(),
            Some(PanelFileUploadError::Empty)
        );
        assert_eq!(
            PanelUploadFile::open(tmp.path(), true).err(),
            Some(PanelFileUploadError::Unreadable)
        );
        assert_eq!(
            PanelUploadFile::open(&tmp.path().join("absent.png"), true).err(),
            Some(PanelFileUploadError::Unreadable)
        );
        assert_eq!(PanelUploadFile::probe(&empty, true), Err(PanelFileUploadError::Empty));
        assert_eq!(
            PanelUploadFile::probe(tmp.path(), true),
            Err(PanelFileUploadError::Unreadable)
        );
        assert_eq!(PanelUploadFile::probe(&image, true), Ok(()));
        assert_eq!(PanelUploadFile::probe(&image, false), Ok(()));

        // 20 MiB + 1 sparse file: HomeTooOld on older home, allowed on capable home.
        let over_legacy = tmp.path().join("over20.png");
        let f = File::create(&over_legacy).expect("over20");
        f.set_len(MAX_PANEL_FILE_BYTES + 1).expect("length");
        assert_eq!(
            PanelUploadFile::probe(&over_legacy, false),
            Err(PanelFileUploadError::HomeTooOld)
        );
        assert_eq!(
            PanelUploadFile::open(&over_legacy, false).err(),
            Some(PanelFileUploadError::HomeTooOld)
        );
        assert_eq!(PanelUploadFile::probe(&over_legacy, true), Ok(()));

        // 2 GiB + 1 sparse file: TooLarge on both homes.
        let over_limit = tmp.path().join("over2g.bin");
        let f = File::create(&over_limit).expect("over2g");
        f.set_len(MAX_PANEL_UPLOAD_BYTES + 1).expect("length");
        assert_eq!(
            PanelUploadFile::probe(&over_limit, true),
            Err(PanelFileUploadError::TooLarge)
        );
        assert_eq!(
            PanelUploadFile::open(&over_limit, true).err(),
            Some(PanelFileUploadError::TooLarge)
        );
        assert_eq!(
            PanelUploadFile::probe(&over_limit, false),
            Err(PanelFileUploadError::TooLarge)
        );

        let read = PanelUploadFile::open(&image, true).expect("image");
        assert_eq!(
            (read.len(), read.media_type(), read.file_name()),
            (12, "image/png", "shot.png")
        );
        let mut large = b"%PDF-".to_vec();
        large.resize(usize::try_from(MAX_PANEL_FILE_BYTES).expect("limit") + 1, 0);
        assert_eq!(
            PanelUploadFile::from_bytes(large, false).err(),
            Some(PanelFileUploadError::HomeTooOld)
        );
    }

    #[test]
    fn sync_upload_client_sends_one_chunk_for_each_reply_and_returns_the_saved_path() {
        let mut state = SubscriberFileUploadState::default();
        let now = Instant::now();
        let handle = state
            .start("home", "panel", png(MAX_PANEL_FILE_CHUNK_BYTES + 10), TIMEOUT, 1, None)
            .expect("start");
        assert_eq!(
            state.start("home", "panel", png(16), TIMEOUT, 1, None).err(),
            Some(PanelFileUploadError::Busy)
        );
        let mut out = take_chunks(&mut state, now, 1);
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

        let mut next = reply_and_take_chunks(&mut state, &reply(&first, PanelFileOutcome::Ok, ""), now, 1);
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
            let handle = state.start("home", "panel", png(32), TIMEOUT, 1, None).expect("start");
            let chunk = take_chunks(&mut state, now, 1).remove(0);
            assert!(state.on_reply(&reply(&chunk, outcome, ""), now).is_empty());
            assert_eq!(handle.try_recv(), Some(Err(error)));
            assert!(!state.has_in_flight());
        }

        // A last reply without a path, and a path before the last chunk, are protocol errors.
        let mut state = SubscriberFileUploadState::default();
        let handle = state.start("home", "panel", png(32), TIMEOUT, 1, None).expect("start");
        let chunk = take_chunks(&mut state, now, 1).remove(0);
        assert!(state.on_reply(&reply(&chunk, PanelFileOutcome::Ok, ""), now).is_empty());
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::Unavailable)));
        let handle = state
            .start("home", "panel", png(MAX_PANEL_FILE_CHUNK_BYTES + 1), TIMEOUT, 1, None)
            .expect("start");
        let chunk = take_chunks(&mut state, now, 1).remove(0);
        assert!(
            state
                .on_reply(&reply(&chunk, PanelFileOutcome::Ok, "/early.png"), now)
                .is_empty()
        );
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::Unavailable)));

        let handle = state.start("home", "panel", png(32), TIMEOUT, 1, None).expect("start");
        let _ = take_chunks(&mut state, now, 1);
        state.sweep_timeout(now + TIMEOUT / 2);
        assert!(handle.try_recv().is_none());
        state.sweep_timeout(now + TIMEOUT);
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::TimedOut)));

        let handle = state.start("home", "panel", png(32), TIMEOUT, 1, None).expect("start");
        drop(handle);
        assert!(
            state.take_outbound_chunks(now).is_empty(),
            "a dropped upload sends nothing"
        );
        assert!(!state.has_in_flight());

        let handle = state.start("home", "panel", png(32), TIMEOUT, 1, None).expect("start");
        state.fail_all(PanelFileUploadError::Disconnected);
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::Disconnected)));
    }

    #[test]
    fn sync_upload_client_pipelines_up_to_window_and_refills_in_order() {
        let mut state = SubscriberFileUploadState::default();
        let now = Instant::now();
        let handle = state
            .start(
                "home",
                "panel",
                png(3 * MAX_PANEL_FILE_CHUNK_BYTES + 10),
                TIMEOUT,
                3,
                None,
            )
            .expect("start");
        let burst = take_chunks(&mut state, now, 3);
        assert_eq!((burst[0].seq, burst[1].seq, burst[2].seq), (0, 1, 2));
        assert!(state.take_outbound_chunks(now).is_empty(), "window is full");

        let refill = reply_and_take_chunks(&mut state, &reply(&burst[0], PanelFileOutcome::Ok, ""), now, 1);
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

    #[test]
    fn sync_upload_client_stops_when_file_grows_or_shrinks_during_send() {
        let tmp = tempfile::tempdir().expect("tmp");
        let now = Instant::now();

        let drive_until_done = |state: &mut SubscriberFileUploadState, mut pending: VecDeque<PanelFileChunk>| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.has_in_flight() && Instant::now() < deadline {
                if let Some(chunk) = pending.pop_front() {
                    pending.extend(state.on_reply(&reply(&chunk, PanelFileOutcome::Ok, ""), now));
                } else {
                    pending.extend(state.take_outbound_chunks(now));
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        };

        // File grows during send (3 chunks with window 1: at most chunks 0 and 1 can be
        // prefetched before the first take_outbound_chunks, so chunk 2 is always read after mutation).
        let growing = tmp.path().join("grow.bin");
        std::fs::write(&growing, vec![0x41; 2 * MAX_PANEL_FILE_CHUNK_BYTES + 64]).expect("write");
        let opened = PanelUploadFile::open(&growing, true).expect("open");
        let mut state = SubscriberFileUploadState::default();
        let handle = state.start("home", "panel", opened, TIMEOUT, 1, None).expect("start");
        let mut f = File::options().append(true).open(&growing).expect("append");
        std::io::Write::write_all(&mut f, b"extra").expect("grow");
        drive_until_done(&mut state, VecDeque::new());
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::FileChanged)));
        assert!(!state.has_in_flight());

        // File shrinks during send.
        let shrinking = tmp.path().join("shrink.bin");
        std::fs::write(&shrinking, vec![0x42; 2 * MAX_PANEL_FILE_CHUNK_BYTES + 64]).expect("write");
        let opened = PanelUploadFile::open(&shrinking, true).expect("open");
        let mut state = SubscriberFileUploadState::default();
        let handle = state.start("home", "panel", opened, TIMEOUT, 1, None).expect("start");
        File::options()
            .write(true)
            .open(&shrinking)
            .expect("open")
            .set_len(MAX_PANEL_FILE_CHUNK_BYTES as u64)
            .expect("truncate");
        drive_until_done(&mut state, VecDeque::new());
        assert_eq!(handle.try_recv(), Some(Err(PanelFileUploadError::FileChanged)));
        assert!(!state.has_in_flight());
    }

    #[test]
    fn sync_upload_client_reads_chunk_by_chunk_without_buffering_whole_file() {
        struct CountingReader {
            remaining: usize,
            bytes_read: Arc<AtomicU64>,
        }
        impl Read for CountingReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = buf.len().min(self.remaining);
                buf[..n].fill(0x33);
                self.remaining -= n;
                self.bytes_read.fetch_add(n as u64, Ordering::AcqRel);
                Ok(n)
            }
        }

        let total = 12 * MAX_PANEL_FILE_CHUNK_BYTES + 17;
        let bytes_read = Arc::new(AtomicU64::new(0));
        let file = PanelUploadFile {
            source: UploadSource::Reader(Box::new(CountingReader {
                remaining: total,
                bytes_read: Arc::clone(&bytes_read),
            })),
            len: total as u64,
            media_type: "application/octet-stream",
            file_name: "stream.mp4".into(),
        };
        let mut state = SubscriberFileUploadState::default();
        let now = Instant::now();
        let window = 2;
        let handle = state
            .start("home", "panel", file, TIMEOUT, window, None)
            .expect("start");

        // Before taking any chunk, the bounded channel caps prefetch to at most window + 1 chunks
        // (window buffered in the channel + 1 blocked in send), never the whole file.
        wait_until(
            || bytes_read.load(Ordering::Acquire) >= (window * MAX_PANEL_FILE_CHUNK_BYTES) as u64,
            "reader should prefetch the first window",
        );
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            bytes_read.load(Ordering::Acquire) <= ((window + 1) * MAX_PANEL_FILE_CHUNK_BYTES) as u64,
            "bounded channel must backpressure the reader thread instead of buffering the full file"
        );

        let burst = take_chunks(&mut state, now, window);
        assert_eq!(burst[0].file_name, "stream.mp4");
        assert!(burst[1].file_name.is_empty());

        let mut in_flight: VecDeque<PanelFileChunk> = burst.into();
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.has_in_flight() && Instant::now() < deadline {
            if let Some(chunk) = in_flight.pop_front() {
                let saved = if chunk.last { "/home/u/stream.mp4" } else { "" };
                in_flight.extend(state.on_reply(&reply(&chunk, PanelFileOutcome::Ok, saved), now));
            } else {
                in_flight.extend(state.take_outbound_chunks(now));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(bytes_read.load(Ordering::Acquire), total as u64);
        assert_eq!(handle.try_recv(), Some(Ok("/home/u/stream.mp4".to_string())));
    }

    #[test]
    fn sync_upload_client_drain_window_does_not_block_on_slow_reader() {
        use std::sync::Barrier;
        use std::sync::atomic::AtomicUsize;

        struct BarrierReader {
            entered: Arc<AtomicBool>,
            barrier: Arc<Barrier>,
            remaining: usize,
        }
        impl Read for BarrierReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.entered.swap(true, Ordering::AcqRel) {
                    self.barrier.wait();
                }
                let n = buf.len().min(self.remaining);
                buf[..n].fill(0x5A);
                self.remaining -= n;
                Ok(n)
            }
        }

        let entered = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(Barrier::new(2));
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&wakes);
        let wake: UploadWake = Arc::new(move || {
            wake_counter.fetch_add(1, Ordering::AcqRel);
        });
        let file = PanelUploadFile {
            source: UploadSource::Reader(Box::new(BarrierReader {
                entered: Arc::clone(&entered),
                barrier: Arc::clone(&barrier),
                remaining: 64,
            })),
            len: 64,
            media_type: "application/octet-stream",
            file_name: "slow.bin".into(),
        };
        let mut state = SubscriberFileUploadState::default();
        let now = Instant::now();
        let handle = state
            .start("home", "panel", file, TIMEOUT, 1, Some(wake))
            .expect("start");

        wait_until(|| entered.load(Ordering::Acquire), "reader should enter read()");
        assert!(
            state.take_outbound_chunks(now).is_empty(),
            "drain_window must return immediately without blocking on the slow reader"
        );
        assert_eq!(wakes.load(Ordering::Acquire), 0);

        barrier.wait();
        wait_until(
            || wakes.load(Ordering::Acquire) >= 1,
            "reader thread should wake the subscriber after queuing a chunk",
        );
        let chunk = take_chunks(&mut state, now, 1).remove(0);
        assert_eq!((chunk.seq, chunk.last, chunk.data.len()), (0, true, 64));
        assert!(
            state
                .on_reply(&reply(&chunk, PanelFileOutcome::Ok, "/home/u/slow.bin"), now)
                .is_empty()
        );
        assert_eq!(handle.try_recv(), Some(Ok("/home/u/slow.bin".to_string())));
    }

    #[test]
    fn sync_upload_client_dropped_upload_ends_reader_thread() {
        struct TrackedReader {
            remaining: usize,
            bytes_read: Arc<AtomicU64>,
            dropped: Arc<AtomicBool>,
        }
        impl Read for TrackedReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = buf.len().min(self.remaining);
                buf[..n].fill(0x77);
                self.remaining -= n;
                self.bytes_read.fetch_add(n as u64, Ordering::AcqRel);
                Ok(n)
            }
        }
        impl Drop for TrackedReader {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::Release);
            }
        }

        let bytes_read = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicBool::new(false));
        let file = PanelUploadFile {
            source: UploadSource::Reader(Box::new(TrackedReader {
                remaining: 6 * MAX_PANEL_FILE_CHUNK_BYTES,
                bytes_read: Arc::clone(&bytes_read),
                dropped: Arc::clone(&dropped),
            })),
            len: (6 * MAX_PANEL_FILE_CHUNK_BYTES) as u64,
            media_type: "application/octet-stream",
            file_name: "cancel.bin".into(),
        };
        let mut state = SubscriberFileUploadState::default();
        let now = Instant::now();
        let handle = state.start("home", "panel", file, TIMEOUT, 1, None).expect("start");

        // Wait until the reader fills the channel (chunk 0) and blocks on send (chunk 1).
        wait_until(
            || bytes_read.load(Ordering::Acquire) >= (2 * MAX_PANEL_FILE_CHUNK_BYTES) as u64,
            "reader should reach backpressure on bounded channel",
        );
        assert!(!dropped.load(Ordering::Acquire));

        drop(handle);
        assert!(state.take_outbound_chunks(now).is_empty());
        assert!(!state.has_in_flight());
        wait_until(
            || dropped.load(Ordering::Acquire),
            "dropping the active upload must unblock and stop the reader thread",
        );
    }
}
