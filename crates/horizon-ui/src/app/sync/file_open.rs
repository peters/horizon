//! Away-side preview of a file that a mirrored home panel names. The file is on the home, so a click on its path
//! opens a preview window, gets the file through the panel file fetch and keeps it in a private folder of this
//! computer. From the window the person saves a copy to the Downloads folder, gives the file to the program that
//! the desktop uses for its type, or copies the home path. The subscriber thread receives the file and worker
//! threads decode, save and open it; the frame loop only polls.

mod pages;
mod save;
mod window;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};
use std::time::{Duration, Instant};

use egui::{ColorImage, Context, TextureHandle, ViewportId};
use horizon_conversation::{AssetRef, ComposerAttachment};
use horizon_core::PanelId;
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ConversationImageClient, ImageLoadFailure, ImageLoadPhase, ImageWorkerPayload,
    MAX_CONVERSATION_ASSET_BYTES,
};
use horizon_core::picture::decode_preview;
use horizon_core::sync::{FetchedPanelFile, PanelFileFetchError, PanelFileFetchHandle};

use self::window::{Action, PictureView};
use super::NOTICE_TTL;
use super::file_upload::display_name;
use crate::app::HorizonApp;
use crate::pdf_page::Renderer;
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
    restore_composer_focus: Option<(PanelId, u8)>,
    files: PrivatePngStore,
    renderer: Renderer,
    opener: Opener,
    downloads: DownloadsFolder,
}

impl Default for MirrorFileOpens {
    fn default() -> Self {
        Self {
            preview: None,
            restore_composer_focus: None,
            files: PrivatePngStore::new(FILE_DIRECTORY, STORED_FILES),
            renderer: Renderer::default(),
            opener: open_on_desktop,
            downloads: save::downloads_folder,
        }
    }
}

/// Source of the previewed file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewOrigin {
    HomeFile,
    ComposerAttachment,
}

/// The preview window of one clicked path of one mirrored panel or one staged
/// composer picture attachment.
struct Preview {
    origin: PreviewOrigin,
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
    DecodingLocal {
        client: ConversationImageClient,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        cancel: Option<Arc<AtomicBool>>,
    },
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
    Bmp,
    Pdf,
}

impl FileKind {
    fn of(suffix: &str) -> Option<Self> {
        Some(match suffix {
            ".png" => Self::Png,
            ".jpg" | ".jpeg" => Self::Jpeg,
            ".gif" => Self::Gif,
            ".webp" => Self::WebP,
            ".bmp" => Self::Bmp,
            ".pdf" => Self::Pdf,
            _ => return None,
        })
    }

    fn of_path(path: &Path) -> Self {
        let Some(ext) = path.extension().and_then(std::ffi::OsStr::to_str) else {
            return Self::Png;
        };
        if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
            Self::Jpeg
        } else if ext.eq_ignore_ascii_case("gif") {
            Self::Gif
        } else if ext.eq_ignore_ascii_case("webp") {
            Self::WebP
        } else if ext.eq_ignore_ascii_case("bmp") {
            Self::Bmp
        } else {
            Self::Png
        }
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
    file: Option<Arc<FetchedPanelFile>>,
    byte_len: usize,
    kind: FileKind,
    suffix: &'static str,
    local: PathBuf,
    local_asset: Option<(AssetRef, ConversationAssetRoots)>,
    /// The decoded picture until the window makes a texture from it.
    picture: Option<ColorImage>,
    /// The dimensions of the source image or rasterized PDF page, in pixels.
    picture_size: Option<[u32; 2]>,
    texture: Option<TextureHandle>,
    view: PictureView,
    pages: pages::Pages,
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
        if panel_closed
            && (matches!(
                preview.state,
                PreviewState::Getting(_) | PreviewState::Preparing(_) | PreviewState::DecodingLocal { .. }
            ) || matches!(&preview.state, PreviewState::Ready(ready) if ready.pages.loading()))
        {
            if let PreviewState::DecodingLocal {
                cancel: Some(cancel), ..
            } = &preview.state
            {
                cancel.store(true, Ordering::Release);
            }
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
                Ok(Ok(prepared)) => {
                    let mut ready = ReadyFile::new(prepared);
                    if ready.kind == FileKind::Pdf {
                        ready.request_page(0, &opens.renderer, ctx, preview.viewport);
                    }
                    Some(PreviewState::Ready(Box::new(ready)))
                }
                Ok(Err(message)) => Some(PreviewState::Failed(Failure::Other(message))),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(PreviewState::Failed(Failure::Other(save_failed(&preview.name))))
                }
            },
            PreviewState::DecodingLocal {
                client, asset, roots, ..
            } => match client.try_recv() {
                None => None,
                Some(outcome) => match outcome.result {
                    Ok(ImageWorkerPayload::Decoded {
                        preview: decoded,
                        byte_len,
                    }) => {
                        let path = PathBuf::from(asset.as_str());
                        let kind = FileKind::of_path(&path);
                        let image =
                            ColorImage::from_rgba_unmultiplied(decoded.size.map(|side| side as usize), &decoded.rgba);
                        Some(PreviewState::Ready(Box::new(ReadyFile::from_local(
                            path,
                            kind,
                            usize::try_from(byte_len).unwrap_or(usize::MAX),
                            asset.clone(),
                            roots.clone(),
                            image,
                            decoded.file_size,
                        ))))
                    }
                    Ok(ImageWorkerPayload::Header { .. }) => None,
                    Err(err) => Some(PreviewState::Failed(Failure::Other(local_decode_failure(
                        &preview.name,
                        err,
                    )))),
                },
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
            PreviewState::DecodingLocal { .. } | PreviewState::Failed(_) => false,
            PreviewState::Ready(ready) => ready.pending.is_some(),
        };
        if waits {
            ctx.request_repaint_after(TICK);
        }
    }

    /// Open the full-size picture preview modal for a staged composer attachment.
    ///
    /// Decodes the local file off the UI thread through the shared
    /// [`horizon_core::conversation_assets::ConversationImageWorker`] without
    /// spawning a new thread.
    pub(in crate::app) fn open_composer_attachment_preview(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        attachment: ComposerAttachment,
    ) {
        if !attachment.is_image {
            return;
        }
        let repaint_hook = self.ensure_conversation_repaint_hook(ctx);
        let client = self.conversation_image_worker.client(Some(repaint_hook));
        let path = PathBuf::from(attachment.asset.as_str());
        let roots = ConversationAssetRoots {
            attached_files: vec![path],
            max_bytes: MAX_CONVERSATION_ASSET_BYTES,
            ..ConversationAssetRoots::default()
        };
        let max_side = u32::try_from(ctx.input(|input| input.max_texture_side).min(MAX_TEXTURE_SIDE))
            .unwrap_or(4096)
            .max(1);
        let cancel = client.submit(
            0,
            attachment.asset.clone(),
            roots.clone(),
            ImageLoadPhase::Decode { max_side },
        );
        let state = if cancel.is_some() {
            PreviewState::DecodingLocal {
                client,
                asset: attachment.asset.clone(),
                roots,
                cancel,
            }
        } else {
            PreviewState::Failed(Failure::Other(format!(
                "Horizon could not queue {} for preview.",
                attachment.name
            )))
        };
        let now = Instant::now();
        self.sync.file_opens.preview = Some(Preview {
            origin: PreviewOrigin::ComposerAttachment,
            panel_id,
            name: attachment.name,
            home_path: attachment.asset.as_str().to_owned(),
            state,
            copied: false,
            viewport: ctx.viewport_id(),
            opened: now,
            drawn: now,
        });
        ctx.request_repaint();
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
            origin: PreviewOrigin::HomeFile,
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

    #[cfg(test)]
    pub(in crate::app) fn sync_preview_is_loading_for_test(&self) -> bool {
        self.sync.file_opens.preview.as_ref().is_some_and(|preview| {
            matches!(
                preview.state,
                PreviewState::Getting(_) | PreviewState::Preparing(_) | PreviewState::DecodingLocal { .. }
            )
        })
    }

    /// Draw the preview window in the window of the click, and do what the person selected there.
    pub(in crate::app) fn render_home_file_preview(&mut self, ctx: &Context) {
        if self.sync.file_opens.preview.is_none()
            && let Some((panel_id, remaining)) = self.sync.file_opens.restore_composer_focus
        {
            let focused_now = self
                .panel_render_caches
                .conversation_composers
                .get(&panel_id)
                .is_some_and(|composer| composer.has_focus(ctx));
            if focused_now || remaining == 0 || self.board.panel(panel_id).is_none() {
                self.sync.file_opens.restore_composer_focus = None;
            } else {
                if let Some(composer) = self.panel_render_caches.conversation_composers.get_mut(&panel_id) {
                    composer.request_focus();
                }
                self.sync.file_opens.restore_composer_focus = Some((panel_id, remaining - 1));
                ctx.request_repaint();
            }
            return;
        }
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
            let closed_origin = preview.origin;
            let closed_panel_id = preview.panel_id;
            if let PreviewState::DecodingLocal {
                cancel: Some(cancel), ..
            } = &preview.state
            {
                cancel.store(true, Ordering::Release);
            }
            opens.preview = None;
            if closed_origin == PreviewOrigin::ComposerAttachment {
                if let Some(composer) = self
                    .panel_render_caches
                    .conversation_composers
                    .get_mut(&closed_panel_id)
                {
                    composer.request_focus();
                }
                // egui's Modal layer stays active until end of the close pass, so
                // re-arm focus for up to two frames until the text field holds it.
                self.sync.file_opens.restore_composer_focus = Some((closed_panel_id, 2));
            }
            return;
        }
        match (action, &mut preview.state) {
            (Action::Copy, _) => {
                ctx.copy_text(preview.home_path.clone());
                preview.copied = true;
            }
            (Action::Page(index), PreviewState::Ready(ready)) => ready.request_page(index, &opens.renderer, ctx, here),
            (Action::Save, PreviewState::Ready(ready)) => ready.save_on_worker(ctx, opens.downloads, &preview.name),
            (Action::Open, PreviewState::Ready(ready)) => {
                if let Some((asset, roots)) = ready.local_asset.clone() {
                    let _ = self.conversation_image_worker.open_asset(
                        asset,
                        roots,
                        Arc::clone(&self.conversation_embed_opener),
                    );
                } else {
                    let path = ready.local.clone();
                    ready.open_on_worker(ctx, opens.opener, path, &preview.name);
                }
            }
            (Action::ShowFolder, PreviewState::Ready(ready)) => {
                if let Some(folder) = ready.saved.as_deref().and_then(Path::parent) {
                    let folder = folder.to_path_buf();
                    ready.open_on_worker(ctx, opens.opener, folder, &preview.name);
                }
            }
            (Action::Close | Action::Save | Action::Open | Action::ShowFolder | Action::Page(_), _) => {}
        }
    }
}

impl ReadyFile {
    fn new(prepared: Prepared) -> Self {
        let byte_len = prepared.file.bytes.len();
        Self {
            picture_size: prepared.picture.as_ref().map(|picture| picture.file_size),
            file: Some(prepared.file),
            byte_len,
            kind: prepared.kind,
            suffix: prepared.suffix,
            local: prepared.local,
            local_asset: None,
            picture: prepared.picture.map(|picture| picture.image),
            texture: None,
            view: PictureView::default(),
            pages: pages::Pages::default(),
            saved: None,
            pending: None,
            problem: None,
        }
    }

    fn from_local(
        local: PathBuf,
        kind: FileKind,
        byte_len: usize,
        asset: AssetRef,
        roots: ConversationAssetRoots,
        image: ColorImage,
        file_size: [u32; 2],
    ) -> Self {
        Self {
            file: None,
            byte_len,
            kind,
            suffix: "",
            local,
            local_asset: Some((asset, roots)),
            picture: Some(image),
            picture_size: Some(file_size),
            texture: None,
            view: PictureView::default(),
            pages: pages::Pages::default(),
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
        let Some(file) = self.file.as_ref().map(Arc::clone) else {
            return;
        };
        let (suffix, name) = (self.suffix, name.to_owned());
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

fn local_decode_failure(name: &str, error: ImageLoadFailure) -> String {
    match error {
        ImageLoadFailure::Missing => format!("Horizon could not find {name}."),
        ImageLoadFailure::TooLarge => format!("{name} is larger than the preview limit."),
        ImageLoadFailure::Refused => format!("Horizon cannot open {name} for preview."),
        ImageLoadFailure::DecodeError
        | ImageLoadFailure::Transient
        | ImageLoadFailure::RequestRefused
        | ImageLoadFailure::UnsupportedByHome
        | ImageLoadFailure::StreamNotReady => {
            format!("Horizon could not decode {name} as a picture.")
        }
    }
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
