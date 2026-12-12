//! Away-side delivery of local files to a mirrored home panel. A local path names nothing on the home, so each file
//! goes to the home through the panel file upload, and the panel gets the paths that the home saved. A worker thread
//! reads the files and the subscriber thread sends them; the frame loop only polls. A card in the panel shows each
//! file of the drop, and the sync notice shows the cause only when no window draws that card.

mod card;
mod composer;

pub(in crate::app) use self::card::paint_drop_hint;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use egui::Context;
pub(in crate::app) use horizon_core::MAX_FILES_PER_DROP;
use horizon_core::PanelId;
use horizon_core::sync::{PanelFileUploadError, PanelFileUploadHandle, PanelUploadFile, SyncSubscriber};

use super::prompt::VIEW_AND_APPROVE_NOTICE;
use super::{NOTICE_TTL, PanelKey};
use crate::app::HorizonApp;
use crate::app::file_drop::format_posix_path;
use crate::pasted_path_check::PastedTextKind;

/// Original pasted text that triggered a mirror file upload, kept so the user
/// can cancel the upload and type the local path text instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct OriginalPastedPath {
    pub(in crate::app) text: String,
    pub(in crate::app) kind: PastedTextKind,
}

const TICK: Duration = Duration::from_millis(100);
const MAX_NAME_CHARS: usize = 48;
/// The time that the card of a completed drop stays.
const DONE_TTL: Duration = Duration::from_secs(4);
/// A failure card that no window drew in this time gives its cause to the sync notice.
const CARD_GRACE: Duration = Duration::from_millis(500);

const NOTHING_SENT: &str = "Nothing was sent";
const SENDING_STOPPED: &str = "Sending stopped";
const ONE_FILE_REFUSED: &str =
    "One file cannot be sent, so nothing was sent and nothing was typed. Drop the others again.";
const PATHS_TYPED: &str = "The paths on the home are typed into the panel.";

const HOME_OFFLINE: &str = "The home of this panel is offline, so Horizon cannot send files to it now.";
const HOME_TOO_OLD: &str = "The home runs an older Horizon that cannot receive files. Update Horizon on the home.";
const HOME_TOO_OLD_ANY: &str =
    "The home runs an older Horizon that accepts only images and PDF files of up to 20 MB. Update Horizon on the home.";
const TOO_MANY_FILES: &str = "Drop at most 8 files on a home panel at one time.";
const READER_FAILED: &str = "Horizon could not read the dropped files.";

enum ReadResult {
    /// The size of each file in bytes, after the check of all files.
    Sizes(Vec<u64>),
    File(usize, Result<PanelUploadFile, PanelFileUploadError>),
}

#[derive(Default)]
pub(in crate::app::sync) struct MirrorFileUploads {
    jobs: VecDeque<UploadJob>,
    /// The last drop that ended, until its card closes.
    ended: Option<EndedDrop>,
    composer: composer::ComposerUploads,
}

/// One file of a drop, as the card shows it.
struct FileRow {
    name: String,
    /// The type tag from the file name, for example `PNG`.
    tag: String,
    /// The size of the file. It is zero until the reader thread has measured it.
    bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowState {
    Waiting,
    /// The percentage of the file that the home has acknowledged.
    Sending(u64),
    Sent,
    /// The file that stopped the drop, with a short cause.
    Refused(&'static str),
    NotSent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Sending,
    Done,
    Failed,
}

/// A drop that ended: the card stays for a short time.
struct EndedDrop {
    panel_id: PanelId,
    tone: Tone,
    title: String,
    count: String,
    text: String,
    rows: Vec<(FileRow, RowState)>,
    /// The cause as one sentence, for the sync notice when no window draws the card.
    cause: Option<String>,
    /// Present only for failed drops that originated from pasted local path
    /// text, so the card can offer "Type the original path". Always `None` once
    /// the home paths have been typed.
    original_paste: Option<OriginalPastedPath>,
    since: Instant,
    until: Instant,
    drawn: bool,
}

/// One drop or paste of files onto one mirrored panel.
struct UploadJob {
    panel_id: PanelId,
    key: PanelKey,
    focus: bool,
    rows: Vec<FileRow>,
    files: Receiver<ReadResult>,
    sending: Option<PanelFileUploadHandle>,
    /// The paths on the home of the files that the home saved, in the order of the drop.
    saved: Vec<String>,
    /// Present only when this upload started from pasted local path text.
    original_paste: Option<OriginalPastedPath>,
    /// Present only when the file is a tile of the composer tray: the path of the tile on this device. The home
    /// path of such a file goes to the composer, not into the panel.
    composer_asset: Option<String>,
    since: Instant,
}

enum Step {
    Wait,
    Done,
    /// The panel closed: its files have no destination.
    Dropped,
    Failed(usize, PanelFileUploadError),
}

impl HorizonApp {
    /// Send dropped or pasted files to the home of a mirrored panel. Returns `false` when the panel is not a mirror,
    /// so that the caller uses the local paths. A mirrored panel never gets a local path.
    #[cfg(test)]
    pub(in crate::app) fn maybe_start_mirror_file_upload(
        &mut self,
        panel_id: PanelId,
        dropped: &[egui::DroppedFileHandle],
        focus: bool,
    ) -> bool {
        self.maybe_start_mirror_file_upload_with_origin(panel_id, dropped, focus, None)
    }

    /// Variant of [`Self::maybe_start_mirror_file_upload`] that carries the
    /// original pasted path text when the upload came from a text paste.
    pub(in crate::app) fn maybe_start_mirror_file_upload_with_origin(
        &mut self,
        panel_id: PanelId,
        dropped: &[egui::DroppedFileHandle],
        focus: bool,
        original_paste: Option<OriginalPastedPath>,
    ) -> bool {
        if !self.sync.is_mirror_panel(panel_id) {
            return false;
        }
        if dropped.is_empty() {
            return true;
        }
        let fallback_paste = (!self.sync.is_mirror_input_blocked(panel_id))
            .then(|| original_paste.clone())
            .flatten();
        if let Err(message) = self.start_mirror_file_upload(panel_id, dropped, focus, original_paste) {
            self.sync.file_uploads.ended = Some(EndedDrop::failed(
                panel_id,
                NOTHING_SENT,
                message.to_owned(),
                Vec::new(),
                Some(message.to_owned()),
                fallback_paste,
            ));
        }
        true
    }

    /// Cancels the active pasted-path upload (if `from_active_job`) or closes
    /// the failed card, and types the original local path text into the panel.
    pub(super) fn cancel_upload_and_type_original_path(&mut self, from_active_job: bool) {
        let target = if from_active_job {
            self.sync
                .file_uploads
                .jobs
                .pop_front()
                .and_then(|job| job.original_paste.map(|paste| (job.panel_id, paste)))
        } else {
            self.sync
                .file_uploads
                .ended
                .take()
                .and_then(|ended| ended.original_paste.map(|paste| (ended.panel_id, paste)))
        };
        if let Some((panel_id, original)) = target {
            self.paste_text_with_kind(panel_id, original.kind, &original.text);
        }
    }

    /// Whether the connected home accepts any regular file of up to 2 GiB on a panel upload.
    pub(in crate::app) fn panel_upload_allows_any(&self) -> bool {
        self.sync
            .pub_sub
            .1
            .as_ref()
            .is_some_and(SyncSubscriber::supports_panel_file_upload_any)
    }

    fn start_mirror_file_upload(
        &mut self,
        panel_id: PanelId,
        dropped: &[egui::DroppedFileHandle],
        focus: bool,
        original_paste: Option<OriginalPastedPath>,
    ) -> Result<(), &'static str> {
        let paths = dropped.iter().map(|file| file.path().to_path_buf()).collect();
        self.queue_mirror_file_upload(panel_id, paths, focus, original_paste, None)
    }

    /// Queue the files for the home of a mirrored panel. `composer_asset` names the composer tile that the one
    /// file belongs to.
    fn queue_mirror_file_upload(
        &mut self,
        panel_id: PanelId,
        paths: Vec<PathBuf>,
        focus: bool,
        original_paste: Option<OriginalPastedPath>,
        composer_asset: Option<String>,
    ) -> Result<(), &'static str> {
        if self.sync.is_mirror_input_blocked(panel_id) {
            return Err(VIEW_AND_APPROVE_NOTICE);
        }
        let key = self.sync.remote_panel_key(panel_id).ok_or(HOME_OFFLINE)?;
        if !self.sync.home_node_reachable(&key.0) {
            return Err(HOME_OFFLINE);
        }
        if !self
            .sync
            .pub_sub
            .1
            .as_ref()
            .is_some_and(SyncSubscriber::supports_panel_file_upload)
        {
            return Err(HOME_TOO_OLD);
        }
        if paths.len() > MAX_FILES_PER_DROP {
            return Err(TOO_MANY_FILES);
        }
        let allow_any = self.panel_upload_allows_any();
        let rows = paths.iter().map(|path| FileRow::new(path)).collect();
        let (tx, files) = sync_channel(1);
        std::thread::Builder::new()
            .name("sync-file-upload-read".into())
            .spawn(move || read_files(&paths, allow_any, &tx))
            .map_err(|_| READER_FAILED)?;
        self.sync.file_uploads.jobs.push_back(UploadJob {
            panel_id,
            key,
            focus,
            rows,
            files,
            sending: None,
            saved: Vec::new(),
            original_paste,
            composer_asset,
            since: Instant::now(),
        });
        // The card of an earlier drop gives its place to this drop.
        self.sync.file_uploads.ended = None;
        Ok(())
    }

    /// Advance the first upload job: the hub permits one transfer for each device at a time.
    pub(super) fn advance_mirror_file_uploads(&mut self, ctx: &Context) {
        self.expire_upload_card(ctx);
        self.sync_mirror_composer_tiles();
        while let Some(mut job) = self.sync.file_uploads.jobs.pop_front() {
            match self.step_mirror_file_upload(&mut job) {
                Step::Wait => {
                    self.sync.file_uploads.jobs.push_front(job);
                    ctx.request_repaint_after(TICK);
                    return;
                }
                Step::Done => {
                    if let Some(asset) = job.composer_asset.clone() {
                        self.finish_composer_upload(job, asset);
                    } else {
                        self.paste_native_text_into_terminal(job.panel_id, &terminal_payload(&job.saved), job.focus);
                        self.sync.file_uploads.ended = Some(EndedDrop::done(&job));
                    }
                }
                Step::Dropped => {}
                Step::Failed(index, error) => {
                    if let Some(asset) = &job.composer_asset {
                        self.remove_composer_tiles(job.panel_id, asset);
                    }
                    self.sync.file_uploads.ended = Some(EndedDrop::stopped(job, index, &error));
                }
            }
            ctx.request_repaint();
        }
    }

    /// Close the card of an ended drop at its time. Give the cause of a failure to the sync notice when no window
    /// drew the card, for example because the panel is not on the screen.
    fn expire_upload_card(&mut self, ctx: &Context) {
        let Some(ended) = &self.sync.file_uploads.ended else {
            return;
        };
        let now = Instant::now();
        let unseen = !ended.drawn && now.duration_since(ended.since) >= CARD_GRACE;
        if now >= ended.until || (unseen && self.board.panel(ended.panel_id).is_none()) {
            self.sync.file_uploads.ended = None;
            ctx.request_repaint();
        } else if unseen && let Some(cause) = ended.cause.clone() {
            self.sync.file_uploads.ended = None;
            self.sync.notice = Some((cause, now + NOTICE_TTL));
            ctx.request_repaint();
        } else {
            let wait = if ended.drawn { ended.until - now } else { CARD_GRACE };
            ctx.request_repaint_after(wait);
        }
    }

    fn step_mirror_file_upload(&self, job: &mut UploadJob) -> Step {
        if self.board.panel(job.panel_id).is_none() {
            return Step::Dropped;
        }
        loop {
            if let Some(handle) = &job.sending {
                match handle.try_recv() {
                    None => return Step::Wait,
                    Some(Err(error)) => return Step::Failed(job.saved.len(), error),
                    Some(Ok(path)) => {
                        job.saved.push(path);
                        job.sending = None;
                        if job.saved.len() == job.rows.len() {
                            return Step::Done;
                        }
                    }
                }
            }
            match job.files.try_recv() {
                Ok(ReadResult::Sizes(sizes)) => {
                    for (row, bytes) in job.rows.iter_mut().zip(sizes) {
                        row.bytes = bytes;
                    }
                }
                Ok(ReadResult::File(index, Ok(file))) => {
                    let Some(sub) = self.sync.pub_sub.1.as_ref() else {
                        return Step::Failed(index, PanelFileUploadError::Offline);
                    };
                    match sub.upload_panel_file(&job.key.0, &job.key.1, file) {
                        Ok(handle) => job.sending = Some(handle),
                        Err(error) => return Step::Failed(index, error),
                    }
                }
                Ok(ReadResult::File(index, Err(error))) => return Step::Failed(index, error),
                Err(TryRecvError::Empty) => return Step::Wait,
                Err(TryRecvError::Disconnected) => {
                    return Step::Failed(job.saved.len(), PanelFileUploadError::Unreadable);
                }
            }
        }
    }
}

impl FileRow {
    fn new(path: &Path) -> Self {
        let tag: String = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_uppercase())
            .filter(|ext| (1..=4).contains(&ext.len()) && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
            .unwrap_or_else(|| "FILE".into());
        Self {
            name: display_name(path),
            tag,
            bytes: 0,
        }
    }
}

impl UploadJob {
    /// The state of each file, and the percentage of all bytes that the home has acknowledged.
    fn progress(&self) -> (Vec<RowState>, u64) {
        let current = self.saved.len();
        let (acknowledged, of) = self.sending.as_ref().map_or((0, 1), PanelFileUploadHandle::progress);
        let states = (0..self.rows.len())
            .map(|index| match index.cmp(&current) {
                std::cmp::Ordering::Less => RowState::Sent,
                std::cmp::Ordering::Equal if self.sending.is_some() => {
                    RowState::Sending(acknowledged.saturating_mul(100) / of.max(1))
                }
                _ => RowState::Waiting,
            })
            .collect();
        let total: u64 = self.rows.iter().map(|row| row.bytes).sum();
        let sent: u64 = self.rows.iter().take(current).map(|row| row.bytes).sum();
        let percent = sent
            .saturating_add(acknowledged.min(of))
            .saturating_mul(100)
            .checked_div(total)
            .unwrap_or(0);
        (states, percent.min(100))
    }
}

impl EndedDrop {
    fn done(job: &UploadJob) -> Self {
        let now = Instant::now();
        let count = job.rows.len();
        let total: u64 = job.rows.iter().map(|row| row.bytes).sum();
        Self {
            panel_id: job.panel_id,
            tone: Tone::Done,
            title: if count == 1 {
                "1 file is on the home".into()
            } else {
                format!("{count} files are on the home")
            },
            count: megabytes(total),
            text: PATHS_TYPED.into(),
            rows: Vec::new(),
            cause: None,
            original_paste: None,
            since: now,
            until: now + DONE_TTL,
            drawn: false,
        }
    }

    /// The drop stopped at the file `index`. Only a fault of that file itself marks its row and asks for a drop of
    /// the other files: a cause that is about the home or the connection is the text of the card.
    fn stopped(job: UploadJob, index: usize, error: &PanelFileUploadError) -> Self {
        let sent = job.saved.len();
        let name = job.rows.get(index).map_or("the file", |row| row.name.as_str());
        let cause = failure_message(name, error);
        let file_fault = file_fault(error);
        // After the first send, a file is on the home, so the text for a drop that sent nothing does not apply.
        let text = if file_fault.is_some() && sent == 0 && job.rows.len() > 1 {
            ONE_FILE_REFUSED.to_owned()
        } else {
            cause.clone()
        };
        let title = if sent == 0 { NOTHING_SENT } else { SENDING_STOPPED };
        let original_paste = (!matches!(error, PanelFileUploadError::RoleDenied))
            .then_some(job.original_paste)
            .flatten();
        let rows = job
            .rows
            .into_iter()
            .enumerate()
            .map(|(row, file)| {
                let state = if row < sent {
                    RowState::Sent
                } else if let Some(fault) = file_fault.filter(|_| row == index) {
                    RowState::Refused(fault)
                } else {
                    RowState::NotSent
                };
                (file, state)
            })
            .collect();
        Self::failed(job.panel_id, title, text, rows, Some(cause), original_paste)
    }

    fn failed(
        panel_id: PanelId,
        title: &str,
        text: String,
        rows: Vec<(FileRow, RowState)>,
        cause: Option<String>,
        original_paste: Option<OriginalPastedPath>,
    ) -> Self {
        let now = Instant::now();
        Self {
            panel_id,
            tone: Tone::Failed,
            title: title.into(),
            count: String::new(),
            text,
            rows,
            cause,
            original_paste,
            since: now,
            until: now + NOTICE_TTL,
            drawn: false,
        }
    }
}

/// The size with one decimal, for example `3.4 MB`.
fn megabytes(bytes: u64) -> String {
    let tenths = bytes.saturating_add(50_000) / 100_000;
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// The short cause for the row of a file that cannot go to the home because of the file itself. `None` for a
/// cause that is about the home, the access or the connection.
fn file_fault(error: &PanelFileUploadError) -> Option<&'static str> {
    use PanelFileUploadError as E;
    match error {
        E::TooLarge => Some("Larger than 2 GB"),
        E::Empty => Some("Empty file"),
        E::FileChanged => Some("File changed"),
        E::InvalidRequest(_) | E::Unreadable => Some("Cannot be read"),
        _ => None,
    }
}

/// Check each file before the first send, so that a drop with a wrong file sends nothing. Then open the files in
/// order, one at a time: the channel holds one open handle while the frame loop sends the file before it.
fn read_files(paths: &[PathBuf], allow_any: bool, tx: &SyncSender<ReadResult>) {
    let mut sizes = Vec::with_capacity(paths.len());
    for (index, path) in paths.iter().enumerate() {
        if let Err(error) = PanelUploadFile::probe(path, allow_any) {
            let _ = tx.send(ReadResult::File(index, Err(error)));
            return;
        }
        sizes.push(std::fs::metadata(path).map_or(0, |metadata| metadata.len()));
    }
    if tx.send(ReadResult::Sizes(sizes)).is_err() {
        return;
    }
    for (index, path) in paths.iter().enumerate() {
        let result = PanelUploadFile::open(path, allow_any);
        let failed = result.is_err();
        if tx.send(ReadResult::File(index, result)).is_err() || failed {
            return;
        }
    }
}

pub(super) fn display_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy());
    let mut clean: String = name
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    if name.chars().count() > MAX_NAME_CHARS {
        clean.push('…');
    }
    clean
}

/// The text that a local drop gives, with the paths on the home: each path quoted for a POSIX shell, and a space
/// after the last one.
fn terminal_payload(saved: &[String]) -> String {
    let mut payload = saved
        .iter()
        .map(|path| format_posix_path(path))
        .collect::<Vec<_>>()
        .join(" ");
    payload.push(' ');
    payload
}

fn failure_message(name: &str, error: &PanelFileUploadError) -> String {
    use PanelFileUploadError as E;
    match error {
        E::Unsupported => HOME_TOO_OLD.to_owned(),
        E::HomeTooOld => HOME_TOO_OLD_ANY.to_owned(),
        E::RoleDenied => VIEW_AND_APPROVE_NOTICE.to_owned(),
        E::Offline | E::Disconnected => {
            format!("The connection to the home stopped, so Horizon did not send {name}. Drop the files again.")
        }
        E::Busy => "Another file transfer with the home is in progress. Drop the files again when it is done.".into(),
        E::InvalidRequest(_) | E::Unreadable => format!("Horizon could not read {name}, so it sent no path."),
        E::Empty => format!("{name} is empty, so Horizon did not send it."),
        E::TooLarge => format!("{name} is larger than 2 GB."),
        E::FileChanged => {
            format!("{name} changed while it was being sent, so Horizon stopped the upload. Drop the files again.")
        }
        E::Refused => format!(
            "The home refused {name}. It accepts files only for a terminal or agent panel that runs on the home itself."
        ),
        E::Disabled => "Panel files are off on the home. Turn on sync.allow_panel_file_fetch in the settings of the \
                        home, then start the home again."
            .into(),
        E::Unavailable => {
            format!("The home could not receive {name}. It can be offline, or it runs an older Horizon.")
        }
        E::RateLimited => format!(
            "The home accepted no more files, so Horizon did not send {name}. Wait one minute. If it fails again, \
             the folder of this panel on the home is full (4 GiB) or the disk is low on free space. The home removes \
             a file after 7 days and all files when the panel closes."
        ),
        E::TimedOut => {
            format!("The home did not answer in time, so Horizon did not send {name}. Drop the files again.")
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
