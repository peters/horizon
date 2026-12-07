//! Away-side preview of a file that a mirrored home panel names. The file is on the home, so a click on its path
//! opens a preview window, gets the file through the panel file fetch and keeps it in a private folder of this
//! computer. From the window the person saves a copy to the Downloads folder, gives the file to the program that
//! the desktop uses for its type, or copies the home path. The subscriber thread receives the file and worker
//! threads decode, save and open it; the frame loop only polls.

mod save;
mod window;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use egui::{ColorImage, Context, TextureHandle, ViewportId};
use horizon_core::PanelId;
use horizon_core::picture::decode_preview;
use horizon_core::sync::{FetchedPanelFile, PanelFileFetchError, PanelFileFetchHandle};

use self::window::{Action, PictureView};
use super::NOTICE_TTL;
use super::file_upload::display_name;
use crate::app::HorizonApp;
use crate::screenshot::PrivatePngStore;
use crate::terminal_widget::{is_file_url, take_home_file_click};

/// How many previewed files stay on this computer. The program that shows a file can read it again until this
/// many newer files replaced it, or until Horizon exits.
const STORED_FILES: usize = 16;
const FILE_DIRECTORY: &str = "horizon-home-files-";
const TICK: Duration = Duration::from_millis(100);
/// The largest side of the texture of a picture. A larger picture shows smaller, and the saved file is complete.
const MAX_TEXTURE_SIDE: usize = 4096;
/// A window of a detached workspace that stops to draw the preview gives it to the main window after this time.
const VIEWPORT_GRACE: Duration = Duration::from_millis(500);

const HOME_OFFLINE: &str = "The home of this panel is offline, so Horizon cannot get files from it now.";
const HOME_TOO_OLD: &str = "The home runs an older Horizon that cannot send files. Update Horizon on the home.";
const FULL_ACCESS_ONLY: &str =
    "This device has View & approve access. Only a device with Full access can open a file of the home.";
const FILE_LINK: &str = "This link names a file on the home. Horizon can open a home file only from a path that the \
                         panel shows as text.";
const BUSY: &str = "Another file transfer with the home is in progress. Click the path again when it is done.";
const NO_DOWNLOADS: &str = "Horizon found no Downloads folder on this computer, so it saved nothing.";

type Opener = fn(&Path) -> std::io::Result<()>;
type DownloadsFolder = fn() -> Option<PathBuf>;

pub(in crate::app::sync) struct MirrorFileOpens {
    preview: Option<Preview>,
    files: PrivatePngStore,
    opener: Opener,
    downloads: DownloadsFolder,
}

impl Default for MirrorFileOpens {
    fn default() -> Self {
        Self {
            preview: None,
            files: PrivatePngStore::new(FILE_DIRECTORY, STORED_FILES),
            opener: open_on_desktop,
            downloads: save::downloads_folder,
        }
    }
}

/// The preview window of one clicked path of one mirrored panel.
struct Preview {
    panel_id: PanelId,
    name: String,
    home_path: String,
    state: PreviewState,
    copied: bool,
    /// The window that shows the preview: the window of the click.
    viewport: ViewportId,
    opened: Instant,
    drawn: Instant,
}

enum PreviewState {
    Getting(PanelFileFetchHandle),
    Preparing(Receiver<Result<Prepared, String>>),
    Ready(Box<ReadyFile>),
    Failed(Failure),
}

enum Failure {
    /// The home refused the path. It does not say which rule the path broke.
    Refused,
    Other(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Png,
    Jpeg,
    Gif,
    WebP,
    Pdf,
}

impl FileKind {
    fn of(suffix: &str) -> Option<Self> {
        Some(match suffix {
            ".png" => Self::Png,
            ".jpg" => Self::Jpeg,
            ".gif" => Self::Gif,
            ".webp" => Self::WebP,
            ".pdf" => Self::Pdf,
            _ => return None,
        })
    }

    fn is_picture(self) -> bool {
        self != Self::Pdf
    }
}

/// The result of the worker thread that kept and decoded the file.
struct Prepared {
    file: Arc<FetchedPanelFile>,
    kind: FileKind,
    suffix: &'static str,
    /// The private copy on this computer.
    local: PathBuf,
    picture: Option<DecodedPicture>,
}

/// A picture that the worker thread decoded, ready for a texture.
struct DecodedPicture {
    image: ColorImage,
    /// The size of the picture in the file, in pixels.
    file_size: [u32; 2],
}

struct ReadyFile {
    file: Arc<FetchedPanelFile>,
    kind: FileKind,
    suffix: &'static str,
    local: PathBuf,
    /// The decoded picture until the window makes a texture from it.
    picture: Option<ColorImage>,
    /// The size of the picture in the file, in pixels.
    picture_size: Option<[u32; 2]>,
    texture: Option<TextureHandle>,
    view: PictureView,
    saved: Option<PathBuf>,
    /// The save or the open in progress on a worker thread.
    pending: Option<Receiver<Result<Option<PathBuf>, String>>>,
    /// The cause of the last save or open that failed.
    problem: Option<String>,
}

impl HorizonApp {
    /// Open the preview of a clicked home file and advance the preview that is open.
    pub(super) fn advance_mirror_file_opens(&mut self, ctx: &Context) {
        if let Some((panel_id, target, viewport)) = take_home_file_click(ctx) {
            self.start_mirror_file_open(panel_id, &target, viewport);
        }
        let panel_closed = self
            .sync
            .file_opens
            .preview
            .as_ref()
            .is_some_and(|preview| self.board.panel(preview.panel_id).is_none());
        let opens = &mut self.sync.file_opens;
        let Some(preview) = &mut opens.preview else {
            return;
        };
        // The panel closed: the person no longer waits for its file.
        if panel_closed && matches!(preview.state, PreviewState::Getting(_) | PreviewState::Preparing(_)) {
            opens.preview = None;
            ctx.request_repaint();
            return;
        }
        let next = match &mut preview.state {
            PreviewState::Getting(handle) => match handle.try_recv() {
                None => None,
                Some(Err(error)) => Some(PreviewState::Failed(failure(&preview.name, &error))),
                Some(Ok(file)) => Some(match prepare_on_worker(ctx, &opens.files, file, &preview.name) {
                    Ok(result) => PreviewState::Preparing(result),
                    Err(message) => PreviewState::Failed(Failure::Other(message)),
                }),
            },
            PreviewState::Preparing(result) => match result.try_recv() {
                Ok(Ok(prepared)) => Some(PreviewState::Ready(Box::new(ReadyFile::new(prepared)))),
                Ok(Err(message)) => Some(PreviewState::Failed(Failure::Other(message))),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(PreviewState::Failed(Failure::Other(save_failed(&preview.name))))
                }
            },
            PreviewState::Ready(ready) => {
                ready.poll_pending(&preview.name);
                None
            }
            PreviewState::Failed(_) => None,
        };
        if let Some(next) = next {
            preview.state = next;
            ctx.request_repaint();
        }
        let waits = match &preview.state {
            PreviewState::Getting(_) | PreviewState::Preparing(_) => true,
            PreviewState::Ready(ready) => ready.pending.is_some(),
            PreviewState::Failed(_) => false,
        };
        if waits {
            ctx.request_repaint_after(TICK);
        }
    }

    fn start_mirror_file_open(&mut self, panel_id: PanelId, target: &str, viewport: ViewportId) {
        if !self.sync.is_mirror_panel(panel_id) {
            return;
        }
        if is_file_url(target) {
            self.sync.notice = Some((FILE_LINK.to_owned(), Instant::now() + NOTICE_TTL));
            return;
        }
        let name = display_name(Path::new(target));
        let state = match self.request_home_file(panel_id, target, &name) {
            Ok(handle) => PreviewState::Getting(handle),
            Err(failure) => PreviewState::Failed(failure),
        };
        let now = Instant::now();
        self.sync.file_opens.preview = Some(Preview {
            panel_id,
            name,
            home_path: target.to_owned(),
            state,
            copied: false,
            viewport,
            opened: now,
            drawn: now,
        });
    }

    fn request_home_file(&self, panel_id: PanelId, target: &str, name: &str) -> Result<PanelFileFetchHandle, Failure> {
        let offline = || Failure::Other(HOME_OFFLINE.to_owned());
        let key = self.sync.remote_panel_key(panel_id).ok_or_else(offline)?;
        if !self.sync.home_node_reachable(&key.0) {
            return Err(offline());
        }
        self.sync
            .pub_sub
            .1
            .as_ref()
            .ok_or_else(offline)?
            .request_panel_file(&key.0, &key.1, target)
            .map_err(|error| failure(name, &error))
    }

    /// Whether the preview window is open. It is a dialog of the application: the board under it gets no input.
    pub(in crate::app) fn home_file_preview_open(&self) -> bool {
        self.sync.file_opens.preview.is_some()
    }

    /// Draw the preview window in the window of the click, and do what the person selected there.
    pub(in crate::app) fn render_home_file_preview(&mut self, ctx: &Context) {
        let opens = &mut self.sync.file_opens;
        let Some(preview) = &mut opens.preview else {
            return;
        };
        let here = ctx.viewport_id();
        if preview.viewport != here {
            let lost = here == ViewportId::ROOT
                && preview.opened.elapsed() > VIEWPORT_GRACE
                && preview.drawn.elapsed() > VIEWPORT_GRACE;
            if !lost {
                return;
            }
            preview.viewport = here;
        }
        preview.drawn = Instant::now();
        let Some(action) = window::show(ctx, preview) else {
            return;
        };
        ctx.request_repaint();
        if matches!(action, Action::Close) {
            opens.preview = None;
            return;
        }
        match (action, &mut preview.state) {
            (Action::Copy, _) => {
                ctx.copy_text(preview.home_path.clone());
                preview.copied = true;
            }
            (Action::Save, PreviewState::Ready(ready)) => ready.save_on_worker(ctx, opens.downloads, &preview.name),
            (Action::Open, PreviewState::Ready(ready)) => {
                let path = ready.local.clone();
                ready.open_on_worker(ctx, opens.opener, path, &preview.name);
            }
            (Action::ShowFolder, PreviewState::Ready(ready)) => {
                if let Some(folder) = ready.saved.as_deref().and_then(Path::parent) {
                    let folder = folder.to_path_buf();
                    ready.open_on_worker(ctx, opens.opener, folder, &preview.name);
                }
            }
            (Action::Close | Action::Save | Action::Open | Action::ShowFolder, _) => {}
        }
    }
}

impl ReadyFile {
    fn new(prepared: Prepared) -> Self {
        Self {
            picture_size: prepared.picture.as_ref().map(|picture| picture.file_size),
            file: prepared.file,
            kind: prepared.kind,
            suffix: prepared.suffix,
            local: prepared.local,
            picture: prepared.picture.map(|picture| picture.image),
            texture: None,
            view: PictureView::default(),
            saved: None,
            pending: None,
            problem: None,
        }
    }

    fn poll_pending(&mut self, name: &str) {
        let Some(pending) = &self.pending else {
            return;
        };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(save_failed(name)),
        };
        self.pending = None;
        match result {
            Ok(Some(saved)) => (self.saved, self.problem) = (Some(saved), None),
            Ok(None) => self.problem = None,
            Err(problem) => self.problem = Some(problem),
        }
    }

    fn save_on_worker(&mut self, ctx: &Context, downloads: DownloadsFolder, name: &str) {
        let (file, suffix, name) = (Arc::clone(&self.file), self.suffix, name.to_owned());
        self.run_on_worker(ctx, &name.clone(), move || {
            let folder = downloads().ok_or_else(|| NO_DOWNLOADS.to_owned())?;
            save::save_copy(&folder, &save::safe_stem(&file.path), suffix, &file.bytes)
                .map(Some)
                .map_err(|error| {
                    tracing::warn!(%error, "cannot save the file of the home");
                    format!("Horizon could not save {name} in {}.", folder.display())
                })
        });
    }

    fn open_on_worker(&mut self, ctx: &Context, opener: Opener, path: PathBuf, name: &str) {
        let name = name.to_owned();
        self.run_on_worker(ctx, &name.clone(), move || {
            opener(&path).map(|()| None).map_err(|error| {
                tracing::warn!(%error, "cannot open the file of the home");
                format!("This computer started no program to open {name}.")
            })
        });
    }

    fn run_on_worker(
        &mut self,
        ctx: &Context,
        name: &str,
        work: impl FnOnce() -> Result<Option<PathBuf>, String> + Send + 'static,
    ) {
        if self.pending.is_some() {
            return;
        }
        let (tx, result) = sync_channel(1);
        let repaint = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("sync-file-preview".into())
            .spawn(move || {
                let _ = tx.send(work());
                repaint.request_repaint();
            });
        match spawned {
            Ok(_) => self.pending = Some(result),
            Err(_) => self.problem = Some(save_failed(name)),
        }
    }
}

fn prepare_on_worker(
    ctx: &Context,
    files: &PrivatePngStore,
    file: FetchedPanelFile,
    name: &str,
) -> Result<Receiver<Result<Prepared, String>>, String> {
    let (tx, result) = sync_channel(1);
    let max_side = ctx.input(|input| input.max_texture_side).min(MAX_TEXTURE_SIDE);
    let (files, repaint, name) = (files.clone(), ctx.clone(), name.to_owned());
    let failed = save_failed(&name);
    std::thread::Builder::new()
        .name("sync-file-preview".into())
        .spawn(move || {
            let _ = tx.send(prepare(&files, file, &name, max_side));
            repaint.request_repaint();
        })
        .map_err(|_| failed)?;
    Ok(result)
}

/// Keep the file under a name that agrees with its content, and decode a picture for the window. The subscriber
/// compared the type with the first bytes of the file, so the suffix does not come from the name that the home
/// gave. A picture that does not decode still has its file, so the person can save or open it.
fn prepare(files: &PrivatePngStore, file: FetchedPanelFile, name: &str, max_side: usize) -> Result<Prepared, String> {
    let suffix = file.suffix().ok_or_else(|| save_failed(name))?;
    let kind = FileKind::of(suffix).ok_or_else(|| save_failed(name))?;
    let prefix = format!("{}-", save::safe_stem(&file.path));
    let local = files.write_bytes(&file.bytes, &prefix, suffix).map_err(|error| {
        tracing::warn!(%error, "cannot keep the file of the home");
        save_failed(name)
    })?;
    let picture = kind
        .is_picture()
        .then(|| decode_preview(&file.bytes, u32::try_from(max_side).unwrap_or(u32::MAX)))
        .and_then(|decoded| {
            decoded
                .inspect_err(|error| tracing::warn!(%error, "cannot decode the picture of the home"))
                .ok()
        })
        .map(|picture| DecodedPicture {
            image: ColorImage::from_rgba_unmultiplied(picture.size.map(|side| side as usize), &picture.rgba),
            file_size: picture.file_size,
        });
    Ok(Prepared {
        file: Arc::new(file),
        kind,
        suffix,
        local,
        picture,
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

fn failure(name: &str, error: &PanelFileFetchError) -> Failure {
    use PanelFileFetchError as E;
    Failure::Other(match error {
        // The home gives one answer for each refusal of a path, so the window shows all rules.
        E::Refused => return Failure::Refused,
        E::Unsupported => HOME_TOO_OLD.to_owned(),
        E::RoleDenied => FULL_ACCESS_ONLY.to_owned(),
        E::Offline | E::Disconnected => {
            format!("The connection to the home stopped, so Horizon did not get {name}. Click the path again.")
        }
        E::Busy => BUSY.to_owned(),
        E::InvalidRequest(_) => format!("Horizon cannot ask the home for {name}: the path is too long or not valid."),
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
    })
}

#[cfg(test)]
mod tests;
