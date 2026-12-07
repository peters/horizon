//! Away-side delivery of local files to a mirrored home panel. A local path names nothing on the home, so each file
//! goes to the home through the panel file upload, and the panel gets the paths that the home saved. A worker thread
//! reads the files and the subscriber thread sends them; the frame loop only polls.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::PanelId;
use horizon_core::sync::{PanelFileUploadError, PanelFileUploadHandle, PanelUploadFile, SyncSubscriber};

use super::prompt::VIEW_AND_APPROVE_NOTICE;
use super::{NOTICE_TTL, PanelKey};
use crate::app::HorizonApp;
use crate::app::file_drop::format_posix_path;

/// The files of one drop. The hub permits 20 transfers in one minute for each device, and the folder of a home panel
/// holds 32 files.
pub(in crate::app) const MAX_FILES_PER_DROP: usize = 8;
const TICK: Duration = Duration::from_millis(100);
const MAX_NAME_CHARS: usize = 48;

const HOME_OFFLINE: &str = "The home of this panel is offline, so Horizon cannot send files to it now.";
const HOME_TOO_OLD: &str = "The home runs an older Horizon that cannot receive files. Update Horizon on the home.";
const TOO_MANY_FILES: &str = "Drop at most 8 files on a home panel at one time.";
const READER_FAILED: &str = "Horizon could not read the dropped files.";

type ReadResult = (usize, Result<PanelUploadFile, PanelFileUploadError>);

#[derive(Default)]
pub(in crate::app::sync) struct MirrorFileUploads {
    jobs: VecDeque<UploadJob>,
    /// The progress text that this module put in the sync notice.
    shown: Option<String>,
}

/// One drop or paste of files onto one mirrored panel.
struct UploadJob {
    panel_id: PanelId,
    key: PanelKey,
    focus: bool,
    names: Vec<String>,
    files: Receiver<ReadResult>,
    sending: Option<PanelFileUploadHandle>,
    /// The paths on the home of the files that the home saved, in the order of the drop.
    saved: Vec<String>,
    /// The file and the percentage that the notice shows.
    progress: Option<(usize, u64)>,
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
    pub(in crate::app) fn maybe_start_mirror_file_upload(
        &mut self,
        panel_id: PanelId,
        dropped: &[egui::DroppedFileHandle],
        focus: bool,
    ) -> bool {
        if !self.sync.is_mirror_panel(panel_id) {
            return false;
        }
        if dropped.is_empty() {
            return true;
        }
        if let Err(message) = self.start_mirror_file_upload(panel_id, dropped, focus) {
            self.sync.notice = Some((message.to_owned(), Instant::now() + NOTICE_TTL));
        }
        true
    }

    fn start_mirror_file_upload(
        &mut self,
        panel_id: PanelId,
        dropped: &[egui::DroppedFileHandle],
        focus: bool,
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
        if dropped.len() > MAX_FILES_PER_DROP {
            return Err(TOO_MANY_FILES);
        }
        let paths: Vec<PathBuf> = dropped.iter().map(|file| file.path().to_path_buf()).collect();
        let names = paths.iter().map(|path| display_name(path)).collect();
        let (tx, files) = sync_channel(1);
        std::thread::Builder::new()
            .name("sync-file-upload-read".into())
            .spawn(move || read_files(&paths, &tx))
            .map_err(|_| READER_FAILED)?;
        self.sync.file_uploads.jobs.push_back(UploadJob {
            panel_id,
            key,
            focus,
            names,
            files,
            sending: None,
            saved: Vec::new(),
            progress: None,
        });
        Ok(())
    }

    /// Advance the first upload job: the hub permits one transfer for each device at a time.
    pub(super) fn advance_mirror_file_uploads(&mut self, ctx: &Context) {
        while let Some(mut job) = self.sync.file_uploads.jobs.pop_front() {
            match self.step_mirror_file_upload(&mut job) {
                Step::Wait => {
                    self.show_upload_progress(&mut job);
                    self.sync.file_uploads.jobs.push_front(job);
                    ctx.request_repaint_after(TICK);
                    return;
                }
                Step::Done => {
                    self.clear_upload_progress();
                    self.paste_native_text_into_terminal(job.panel_id, &terminal_payload(&job.saved), job.focus);
                }
                Step::Dropped => self.clear_upload_progress(),
                Step::Failed(index, error) => {
                    let name = job.names.get(index).map_or("the file", String::as_str);
                    self.sync.file_uploads.shown = None;
                    self.sync.notice = Some((failure_message(name, &error), Instant::now() + NOTICE_TTL));
                }
            }
            ctx.request_repaint();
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
                        if job.saved.len() == job.names.len() {
                            return Step::Done;
                        }
                    }
                }
            }
            match job.files.try_recv() {
                Ok((index, Ok(file))) => {
                    let Some(sub) = self.sync.pub_sub.1.as_ref() else {
                        return Step::Failed(index, PanelFileUploadError::Offline);
                    };
                    match sub.upload_panel_file(&job.key.0, &job.key.1, file) {
                        Ok(handle) => job.sending = Some(handle),
                        Err(error) => return Step::Failed(index, error),
                    }
                }
                Ok((index, Err(error))) => return Step::Failed(index, error),
                Err(TryRecvError::Empty) => return Step::Wait,
                Err(TryRecvError::Disconnected) => {
                    return Step::Failed(job.saved.len(), PanelFileUploadError::Unreadable);
                }
            }
        }
    }

    fn show_upload_progress(&mut self, job: &mut UploadJob) {
        let index = job.saved.len();
        let percent = job.sending.as_ref().map_or(0, |handle| {
            let (acknowledged, total) = handle.progress();
            acknowledged.saturating_mul(100) / total.max(1)
        });
        if job.progress == Some((index, percent)) {
            // A slow link can hold one percentage for longer than the notice lives.
            if let Some((text, until)) = &mut self.sync.notice
                && self.sync.file_uploads.shown.as_ref() == Some(text)
            {
                *until = Instant::now() + NOTICE_TTL;
            }
            return;
        }
        job.progress = Some((index, percent));
        let name = job.names.get(index).map_or("file", String::as_str);
        let text = if job.names.len() == 1 {
            format!("Sending {name} to the home: {percent}%")
        } else {
            format!(
                "Sending file {} of {} to the home ({name}): {percent}%",
                index + 1,
                job.names.len()
            )
        };
        self.sync.notice = Some((text.clone(), Instant::now() + NOTICE_TTL));
        self.sync.file_uploads.shown = Some(text);
    }

    /// Remove the progress text, unless another notice replaced it.
    fn clear_upload_progress(&mut self) {
        let shown = self.sync.file_uploads.shown.take();
        if shown.is_some() && self.sync.notice.as_ref().map(|(text, _)| text) == shown.as_ref() {
            self.sync.notice = None;
        }
    }
}

/// Check each file before the first send, so that a drop with a wrong file sends nothing. Then read the files in
/// order, one at a time: the channel holds one file while the frame loop sends the file before it.
fn read_files(paths: &[PathBuf], tx: &SyncSender<ReadResult>) {
    for (index, path) in paths.iter().enumerate() {
        if let Err(error) = PanelUploadFile::probe(path) {
            let _ = tx.send((index, Err(error)));
            return;
        }
    }
    for (index, path) in paths.iter().enumerate() {
        let result = PanelUploadFile::read(path);
        let failed = result.is_err();
        if tx.send((index, result)).is_err() || failed {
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
        E::RoleDenied => VIEW_AND_APPROVE_NOTICE.to_owned(),
        E::Offline | E::Disconnected => {
            format!("The connection to the home stopped, so Horizon did not send {name}. Drop the files again.")
        }
        E::Busy => "Another file transfer with the home is in progress. Drop the files again when it is done.".into(),
        E::InvalidRequest(_) | E::Unreadable => format!("Horizon could not read {name}, so it sent no path."),
        E::Empty => format!("{name} is empty, so Horizon did not send it."),
        E::TooLarge => format!("{name} is larger than 20 MiB. A home panel accepts files of up to 20 MiB."),
        E::UnsupportedType => {
            format!("{name} is not an image or a PDF. A home panel accepts PNG, JPEG, GIF, WebP and PDF files.")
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
             the folder of this panel on the home is full (32 files)."
        ),
        E::TimedOut => {
            format!("The home did not answer in time, so Horizon did not send {name}. Drop the files again.")
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
