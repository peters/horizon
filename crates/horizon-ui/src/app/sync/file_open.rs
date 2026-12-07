//! Away-side opening of a file that a mirrored home panel names. The file is on the home, so a click on its path
//! gets the file through the panel file fetch, keeps it in a private folder of this computer and gives it to the
//! program that the desktop uses for its type. The subscriber thread receives the file and a worker thread saves and
//! opens it; the frame loop only polls.

use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::PanelId;
use horizon_core::sync::{FetchedPanelFile, PanelFileFetchError, PanelFileFetchHandle};

use super::NOTICE_TTL;
use super::file_upload::display_name;
use crate::app::HorizonApp;
use crate::screenshot::PrivatePngStore;
use crate::terminal_widget::{is_file_url, take_home_file_click};

/// How many opened files stay on this computer. The program that shows a file can read it again until this many
/// newer files replaced it, or until Horizon exits.
const STORED_FILES: usize = 16;
const FILE_DIRECTORY: &str = "horizon-home-files-";
const MAX_PREFIX_CHARS: usize = 40;
const TICK: Duration = Duration::from_millis(100);

const HOME_OFFLINE: &str = "The home of this panel is offline, so Horizon cannot get files from it now.";
const HOME_TOO_OLD: &str = "The home runs an older Horizon that cannot send files. Update Horizon on the home.";
const FULL_ACCESS_ONLY: &str =
    "This device has View & approve access. Only a device with Full access can open a file of the home.";
const FILE_LINK: &str = "This link names a file on the home. Horizon can open a home file only from a path that the \
                         panel shows as text.";
const BUSY: &str = "Another file transfer with the home is in progress. Click the path again when it is done.";

type Opener = fn(&Path) -> std::io::Result<()>;

pub(in crate::app::sync) struct MirrorFileOpens {
    job: Option<OpenJob>,
    /// The progress text that this module put in the sync notice.
    shown: Option<String>,
    files: PrivatePngStore,
    opener: Opener,
}

impl Default for MirrorFileOpens {
    fn default() -> Self {
        Self {
            job: None,
            shown: None,
            files: PrivatePngStore::new(FILE_DIRECTORY, STORED_FILES),
            opener: open_on_desktop,
        }
    }
}

/// One click on a path in one mirrored panel.
struct OpenJob {
    panel_id: PanelId,
    name: String,
    state: OpenState,
    /// The text that the notice shows.
    progress: Option<String>,
}

enum OpenState {
    Getting(PanelFileFetchHandle),
    Opening(Receiver<Result<(), String>>),
}

enum Step {
    Wait,
    Opened,
    /// The panel closed: the person no longer waits for its file.
    Dropped,
    Failed(String),
}

impl HorizonApp {
    /// Start the fetch of a clicked home file and advance the fetch in progress.
    pub(super) fn advance_mirror_file_opens(&mut self, ctx: &Context) {
        if let Some((panel_id, target)) = take_home_file_click(ctx)
            && let Err(message) = self.start_mirror_file_open(panel_id, &target)
        {
            self.sync.notice = Some((message, Instant::now() + NOTICE_TTL));
        }
        let Some(mut job) = self.sync.file_opens.job.take() else {
            return;
        };
        match self.step_mirror_file_open(ctx, &mut job) {
            Step::Wait => {
                self.show_open_progress(&mut job);
                self.sync.file_opens.job = Some(job);
                ctx.request_repaint_after(TICK);
                return;
            }
            Step::Opened => {
                self.sync.file_opens.shown = None;
                let text = format!("Opened {} from the home.", job.name);
                self.sync.notice = Some((text, Instant::now() + NOTICE_TTL));
            }
            Step::Dropped => self.clear_open_progress(),
            Step::Failed(message) => {
                self.sync.file_opens.shown = None;
                self.sync.notice = Some((message, Instant::now() + NOTICE_TTL));
            }
        }
        ctx.request_repaint();
    }

    fn start_mirror_file_open(&mut self, panel_id: PanelId, target: &str) -> Result<(), String> {
        if !self.sync.is_mirror_panel(panel_id) {
            return Ok(());
        }
        if is_file_url(target) {
            return Err(FILE_LINK.to_owned());
        }
        if self.sync.file_opens.job.is_some() {
            return Err(BUSY.to_owned());
        }
        let key = self.sync.remote_panel_key(panel_id).ok_or(HOME_OFFLINE)?;
        if !self.sync.home_node_reachable(&key.0) {
            return Err(HOME_OFFLINE.to_owned());
        }
        let name = display_name(Path::new(target));
        let handle = self
            .sync
            .pub_sub
            .1
            .as_ref()
            .ok_or(HOME_OFFLINE)?
            .request_panel_file(&key.0, &key.1, target)
            .map_err(|error| failure_message(&name, &error))?;
        self.sync.file_opens.job = Some(OpenJob {
            panel_id,
            name,
            state: OpenState::Getting(handle),
            progress: None,
        });
        Ok(())
    }

    fn step_mirror_file_open(&self, ctx: &Context, job: &mut OpenJob) -> Step {
        if self.board.panel(job.panel_id).is_none() {
            return Step::Dropped;
        }
        match &job.state {
            OpenState::Getting(handle) => match handle.try_recv() {
                None => Step::Wait,
                Some(Err(error)) => Step::Failed(failure_message(&job.name, &error)),
                Some(Ok(file)) => match self.save_and_open_on_worker(ctx, file, job.name.clone()) {
                    Ok(result) => {
                        job.state = OpenState::Opening(result);
                        Step::Wait
                    }
                    Err(message) => Step::Failed(message),
                },
            },
            OpenState::Opening(result) => match result.try_recv() {
                Ok(Ok(())) => Step::Opened,
                Ok(Err(message)) => Step::Failed(message),
                Err(TryRecvError::Empty) => Step::Wait,
                Err(TryRecvError::Disconnected) => Step::Failed(save_failed(&job.name)),
            },
        }
    }

    fn save_and_open_on_worker(
        &self,
        ctx: &Context,
        file: FetchedPanelFile,
        name: String,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (tx, result) = sync_channel(1);
        let (files, opener) = (self.sync.file_opens.files.clone(), self.sync.file_opens.opener);
        let (repaint, failed) = (ctx.clone(), save_failed(&name));
        std::thread::Builder::new()
            .name("sync-file-open".into())
            .spawn(move || {
                let _ = tx.send(save_and_open(&files, &file, &name, opener));
                repaint.request_repaint();
            })
            .map_err(|_| failed)?;
        Ok(result)
    }

    fn show_open_progress(&mut self, job: &mut OpenJob) {
        let text = match &job.state {
            OpenState::Getting(handle) => {
                let (received, total) = handle.progress();
                let percent = received.saturating_mul(100) / total.max(1);
                format!("Getting {} from the home: {percent}%", job.name)
            }
            OpenState::Opening(_) => format!("Opening {} from the home", job.name),
        };
        if job.progress.as_ref() == Some(&text) {
            // A slow link can hold one percentage for longer than the notice lives.
            if let Some((shown, until)) = &mut self.sync.notice
                && *shown == text
            {
                *until = Instant::now() + NOTICE_TTL;
            }
            return;
        }
        job.progress = Some(text.clone());
        self.sync.notice = Some((text.clone(), Instant::now() + NOTICE_TTL));
        self.sync.file_opens.shown = Some(text);
    }

    /// Remove the progress text, unless another notice replaced it.
    fn clear_open_progress(&mut self) {
        let shown = self.sync.file_opens.shown.take();
        if shown.is_some() && self.sync.notice.as_ref().map(|(text, _)| text) == shown.as_ref() {
            self.sync.notice = None;
        }
    }
}

/// Keep the file under a name that agrees with its content, then give it to the desktop. The subscriber compared
/// the type with the first bytes of the file, so the suffix does not come from the name that the home gave.
fn save_and_open(files: &PrivatePngStore, file: &FetchedPanelFile, name: &str, opener: Opener) -> Result<(), String> {
    let suffix = file.suffix().ok_or_else(|| save_failed(name))?;
    let path = files
        .write_bytes(&file.bytes, &file_prefix(&file.path), suffix)
        .map_err(|error| {
            tracing::warn!(%error, "cannot keep the file of the home");
            save_failed(name)
        })?;
    opener(&path).map_err(|error| {
        tracing::warn!(%error, "cannot open the file of the home");
        format!("Horizon got {name} from the home, but this computer started no program to open it.")
    })
}

fn open_on_desktop(path: &Path) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    horizon_core::open_url(&path.to_string_lossy())
}

fn save_failed(name: &str) -> String {
    format!("Horizon got {name} from the home, but could not keep it on this computer.")
}

/// The start of the local file name: the name on the home without its suffix, with only letters, digits, `-` and
/// `_`. A name from the home thus cannot hide the file, leave the folder or give the file another type.
fn file_prefix(home_path: &str) -> String {
    let stem = Path::new(home_path)
        .file_stem()
        .map(|stem| stem.to_string_lossy())
        .unwrap_or_default();
    let mut prefix: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .take(MAX_PREFIX_CHARS)
        .collect();
    if prefix.is_empty() {
        prefix.push_str("file");
    }
    prefix.push('-');
    prefix
}

fn failure_message(name: &str, error: &PanelFileFetchError) -> String {
    use PanelFileFetchError as E;
    match error {
        E::Unsupported => HOME_TOO_OLD.to_owned(),
        E::RoleDenied => FULL_ACCESS_ONLY.to_owned(),
        E::Offline | E::Disconnected => {
            format!("The connection to the home stopped, so Horizon did not get {name}. Click the path again.")
        }
        E::Busy => BUSY.to_owned(),
        E::InvalidRequest(_) => format!("Horizon cannot ask the home for {name}: the path is too long or not valid."),
        // The notice is one line, and the home gives one answer for each refusal of a path.
        E::Refused => format!(
            "The home refused {name}. It sends an image or a PDF of up to 20 MiB from the user or temporary folder, \
             not from a hidden folder."
        ),
        E::Disabled => "Panel files are off on the home. Turn on sync.allow_panel_file_fetch in the settings of the \
                        home, then start the home again."
            .into(),
        E::Unavailable => {
            format!("The home could not send {name}. It can be offline, or the file changed while the home sent it.")
        }
        E::RateLimited => {
            format!("The home accepted no more file requests, so Horizon did not get {name}. Wait one minute.")
        }
        E::TimedOut => format!("The home did not answer in time, so Horizon did not get {name}. Click the path again."),
    }
}

#[cfg(test)]
mod tests;
