//! Picture and embed cache wiring for the conversation view body.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use egui::Ui;
use horizon_conversation::{AssetRef, ComposerAttachment, ConversationDocument};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ConversationImageWorker, ImageLoadFailure, MAX_CONVERSATION_ASSET_BYTES,
    panel_conversation_asset_roots, panel_conversation_asset_roots_for_node,
};
use horizon_core::sync::{AwayPictureContent, ConversationPictureClientHandle, SyncSubscriber};
use horizon_core::{Panel, PanelId, PanelView, RepaintHook};

use super::super::super::HorizonApp;
use super::super::super::sync::file_download::{
    ConversationFileDownloads, MirroredSentFilePainter, mirrored_sent_files_supported,
};
use super::super::remote_conversation_images::{
    RemoteConversationImageBackend, RemoteDocEmbedMap, reconcile_remote_doc_update,
};
use crate::conversation_composer::AttachmentTileCacheState;
use crate::conversation_view::find::{FindPaint, ScrollbarFindMarks};
use crate::conversation_view::image_cache::ConversationImageCache;
use crate::conversation_view::image_cache::thumbnails::ThumbnailCacheState;
use crate::conversation_view::{
    ConversationView, ConversationViewOptions, ConversationViewOutput, EmbedOpenPolicy, PlaceholderEmbedPainter,
    UnavailableEmbedPainter,
};

/// Shared callback that opens a resolver-approved local file path with the OS viewer.
pub(crate) type ConversationEmbedOpener = Arc<dyn Fn(&Path) + Send + Sync>;

/// Default embed opener using the application's non-blocking system opener.
pub(crate) fn default_conversation_embed_opener() -> ConversationEmbedOpener {
    Arc::new(|path: &Path| {
        let target = path.to_string_lossy();
        if let Err(error) = horizon_core::open_url(&target) {
            tracing::warn!(%error, path = %target, "failed to open conversation embed");
        }
    })
}

struct RemotePanelBinding {
    client: ConversationPictureClientHandle,
    node_id: String,
    panel_id: String,
    stream_epoch: u64,
    last_session_epoch: u64,
    doc_map: Arc<Mutex<RemoteDocEmbedMap>>,
    content_states: Arc<Mutex<HashMap<AssetRef, AwayPictureContent>>>,
}

impl RemotePanelBinding {
    fn matches(&self, sub: &SyncSubscriber, node_id: &str, panel_id: &str, stream_epoch: u64) -> bool {
        self.client.same_subscriber(sub)
            && self.node_id == node_id
            && self.panel_id == panel_id
            && self.stream_epoch == stream_epoch
    }
}

/// Per-panel image texture cache and root-sync metadata.
///
/// Created lazily only for panels whose active [`ConversationDocument`] contains
/// at least one embed. Dropping this state cancels all in-flight worker jobs and
/// releases every uploaded GPU texture.
pub(crate) struct PanelConversationImageCache {
    pub(super) cache: ConversationImageCache,
    remote: Option<RemotePanelBinding>,
    #[cfg(test)]
    worker_repaint_requests: Arc<AtomicU64>,
    last_doc_revision: u64,
    last_history_generation: u64,
    last_attached_version: u64,
    last_launch_cwd: Option<PathBuf>,
    last_local_node_id: Option<String>,
    last_rendered_frame: u64,
}

pub(super) fn local_panel_asset_roots(
    panel: &Panel,
    doc: &ConversationDocument,
    local_node_id: Option<&str>,
) -> ConversationAssetRoots {
    match local_node_id {
        Some(node_id) => panel_conversation_asset_roots_for_node(panel, doc, node_id),
        None => panel_conversation_asset_roots(panel, doc),
    }
}

impl PanelConversationImageCache {
    fn new(
        panel: &Panel,
        doc: &ConversationDocument,
        history_generation: u64,
        local_node_id: Option<&str>,
        worker: &ConversationImageWorker,
        repaint_hook: &RepaintHook,
        frame_index: u64,
    ) -> Self {
        let roots = local_panel_asset_roots(panel, doc, local_node_id);
        #[cfg(test)]
        let (worker_repaint_requests, hook) = {
            let worker_repaint_requests = Arc::new(AtomicU64::new(0));
            let counter = Arc::clone(&worker_repaint_requests);
            let inner_hook = Arc::clone(repaint_hook);
            let counted_hook: RepaintHook = Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
                inner_hook();
            });
            (worker_repaint_requests, counted_hook)
        };
        #[cfg(not(test))]
        let hook = Arc::clone(repaint_hook);
        let client = worker.client(Some(hook));
        Self {
            cache: ConversationImageCache::with_shared_worker(roots, client),
            remote: None,
            #[cfg(test)]
            worker_repaint_requests,
            last_doc_revision: doc.revision,
            last_history_generation: history_generation,
            last_attached_version: panel.attached_files_version(),
            last_launch_cwd: panel.launch_cwd.clone(),
            last_local_node_id: local_node_id.map(str::to_owned),
            last_rendered_frame: frame_index,
        }
    }

    fn new_remote(
        sub: &SyncSubscriber,
        node_id: &str,
        remote_panel_id: &str,
        stream_epoch: u64,
        doc: &ConversationDocument,
        repaint_hook: &RepaintHook,
        frame_index: u64,
    ) -> Self {
        let client = sub.conversation_picture_client();
        let last_session_epoch = client.session_epoch();
        let initial_map = RemoteDocEmbedMap::from_document(stream_epoch, doc);
        let content_states = Arc::new(Mutex::new(initial_map.initial_content_states()));
        let doc_map = Arc::new(Mutex::new(initial_map));
        let backend = RemoteConversationImageBackend::new(
            client.clone(),
            node_id.to_owned(),
            remote_panel_id.to_owned(),
            stream_epoch,
            Arc::clone(&doc_map),
            Arc::clone(&content_states),
            Arc::clone(repaint_hook),
        );
        let mut cache = ConversationImageCache::with_backend(ConversationAssetRoots::default(), Box::new(backend));
        cache.set_open_policy(EmbedOpenPolicy::RemoteHomeOnly);
        Self {
            cache,
            remote: Some(RemotePanelBinding {
                client,
                node_id: node_id.to_owned(),
                panel_id: remote_panel_id.to_owned(),
                stream_epoch,
                last_session_epoch,
                doc_map,
                content_states,
            }),
            #[cfg(test)]
            worker_repaint_requests: Arc::new(AtomicU64::new(0)),
            last_doc_revision: doc.revision,
            last_history_generation: 0,
            last_attached_version: 0,
            last_launch_cwd: None,
            last_local_node_id: None,
            last_rendered_frame: frame_index,
        }
    }

    fn matches_remote(&self, sub: &SyncSubscriber, node_id: &str, remote_panel_id: &str, stream_epoch: u64) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|b| b.matches(sub, node_id, remote_panel_id, stream_epoch))
    }

    fn sync_remote_doc_if_changed(&mut self, stream_epoch: u64, doc: &ConversationDocument) {
        let Some(binding) = &mut self.remote else {
            return;
        };
        let session_epoch = binding.client.session_epoch();
        if session_epoch != binding.last_session_epoch {
            binding.last_session_epoch = session_epoch;
            if binding.client.is_supported() {
                self.cache.poll_worker();
                self.cache.wake_transient_retries();
            }
        }
        if self.last_doc_revision == doc.revision {
            return;
        }
        self.last_doc_revision = doc.revision;
        reconcile_remote_doc_update(
            &mut self.cache,
            &binding.doc_map,
            &binding.content_states,
            stream_epoch,
            doc,
        );
    }

    const fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    fn sync_roots_if_changed(
        &mut self,
        panel: &Panel,
        doc: &ConversationDocument,
        history_generation: u64,
        local_node_id: Option<&str>,
    ) {
        let attached_version = panel.attached_files_version();
        if self.last_doc_revision == doc.revision
            && self.last_history_generation == history_generation
            && self.last_attached_version == attached_version
            && self.last_launch_cwd == panel.launch_cwd
            && self.last_local_node_id.as_deref() == local_node_id
        {
            return;
        }
        self.last_doc_revision = doc.revision;
        self.last_history_generation = history_generation;
        self.last_attached_version = attached_version;
        self.last_launch_cwd.clone_from(&panel.launch_cwd);
        self.last_local_node_id = local_node_id.map(str::to_owned);
        let roots = local_panel_asset_roots(panel, doc, local_node_id);
        self.cache.set_roots(roots);
    }

    pub(crate) const fn is_rendered_in(&self, frame_index: u64) -> bool {
        self.last_rendered_frame == frame_index
    }

    pub(crate) fn mark_offscreen(&mut self) {
        self.cache.mark_offscreen();
    }

    #[cfg(test)]
    pub(crate) const fn cache(&self) -> &ConversationImageCache {
        &self.cache
    }

    #[cfg(test)]
    pub(crate) fn hold_clock(&mut self) {
        self.cache.hold_clock();
    }

    #[cfg(test)]
    pub(crate) fn total_repaint_requests(&self) -> u64 {
        self.cache
            .stats()
            .repaint_requests
            .saturating_add(self.worker_repaint_requests.load(Ordering::Relaxed))
    }
}

/// Per-panel thumbnail texture cache for staged composer image attachments.
///
/// Always resolves local desktop paths on the shared [`ConversationImageWorker`]
/// (both for local panels and away mirror panels, because staged composer files
/// live on this desktop until sent). Created lazily only when at least one
/// image attachment is staged, and dropped once none remain.
pub(crate) struct PanelComposerAttachmentImageCache {
    cache: ConversationImageCache,
    #[cfg(test)]
    worker_repaint_requests: Arc<AtomicU64>,
    last_image_assets: Vec<AssetRef>,
    last_rendered_frame: u64,
}

impl PanelComposerAttachmentImageCache {
    fn new(
        image_assets: Vec<AssetRef>,
        worker: &ConversationImageWorker,
        repaint_hook: &RepaintHook,
        frame_index: u64,
    ) -> Self {
        let roots = composer_attachment_roots(&image_assets);
        #[cfg(test)]
        let (worker_repaint_requests, hook) = {
            let worker_repaint_requests = Arc::new(AtomicU64::new(0));
            let counter = Arc::clone(&worker_repaint_requests);
            let inner_hook = Arc::clone(repaint_hook);
            let counted_hook: RepaintHook = Arc::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
                inner_hook();
            });
            (worker_repaint_requests, counted_hook)
        };
        #[cfg(not(test))]
        let hook = Arc::clone(repaint_hook);
        let client = worker.client(Some(hook));
        Self {
            cache: ConversationImageCache::with_shared_worker(roots, client),
            #[cfg(test)]
            worker_repaint_requests,
            last_image_assets: image_assets,
            last_rendered_frame: frame_index,
        }
    }

    fn sync_assets_if_changed(&mut self, image_assets: &[AssetRef]) {
        if self.last_image_assets == image_assets {
            return;
        }
        self.last_image_assets = image_assets.to_vec();
        self.cache.set_roots(composer_attachment_roots(image_assets));
    }

    pub(crate) const fn is_rendered_in(&self, frame_index: u64) -> bool {
        self.last_rendered_frame == frame_index
    }

    pub(crate) fn mark_offscreen(&mut self) {
        self.cache.mark_offscreen();
    }

    #[cfg(test)]
    pub(crate) const fn cache(&self) -> &ConversationImageCache {
        &self.cache
    }

    #[cfg(test)]
    pub(crate) fn total_repaint_requests(&self) -> u64 {
        self.cache
            .stats()
            .repaint_requests
            .saturating_add(self.worker_repaint_requests.load(Ordering::Relaxed))
    }
}

fn composer_attachment_roots(image_assets: &[AssetRef]) -> ConversationAssetRoots {
    ConversationAssetRoots {
        attached_files: image_assets.iter().map(|asset| PathBuf::from(asset.as_str())).collect(),
        max_bytes: MAX_CONVERSATION_ASSET_BYTES,
        ..ConversationAssetRoots::default()
    }
}

const COMPOSER_TILE_LOGICAL_SIZE: f32 = 56.0;

pub(super) fn resolve_composer_attachment_thumbs(
    ui: &Ui,
    panel_id: PanelId,
    attachments: &[ComposerAttachment],
    composer_image_caches: &mut HashMap<PanelId, PanelComposerAttachmentImageCache>,
    image_worker: &ConversationImageWorker,
    repaint_hook: &RepaintHook,
    frame_index: u64,
) -> Vec<AttachmentTileCacheState> {
    if attachments.is_empty() {
        composer_image_caches.remove(&panel_id);
        return Vec::new();
    }
    let image_assets: Vec<AssetRef> = attachments
        .iter()
        .filter(|item| item.is_image)
        .map(|item| item.asset.clone())
        .collect();
    if image_assets.is_empty() {
        composer_image_caches.remove(&panel_id);
        return vec![AttachmentTileCacheState::NotImage; attachments.len()];
    }

    let state = composer_image_caches.entry(panel_id).or_insert_with(|| {
        PanelComposerAttachmentImageCache::new(image_assets.clone(), image_worker, repaint_hook, frame_index)
    });
    state.sync_assets_if_changed(&image_assets);
    state.last_rendered_frame = frame_index;

    let ppp = ui.ctx().pixels_per_point().clamp(1.0, 4.0);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "56 pt * clamp(1..=4) is in 56..=224"
    )]
    let desired_side = (COMPOSER_TILE_LOGICAL_SIZE * ppp).ceil() as u32;

    state.cache.begin_thumbnail_frame(ui.ctx());
    let mut thumbs = Vec::with_capacity(attachments.len());
    for item in attachments {
        let thumb = if item.is_image {
            match state.cache.track_thumbnail(&item.asset, desired_side) {
                ThumbnailCacheState::Loading => AttachmentTileCacheState::Loading,
                ThumbnailCacheState::Ready { texture_id, size } => AttachmentTileCacheState::Ready { texture_id, size },
                ThumbnailCacheState::Failed => AttachmentTileCacheState::Failed,
            }
        } else {
            AttachmentTileCacheState::NotImage
        };
        thumbs.push(thumb);
    }
    state.cache.end_thumbnail_frame();
    thumbs
}

impl HorizonApp {
    /// Reconcile per-panel conversation image caches after all viewports have rendered.
    ///
    /// - When `features.conversation_view` is off, drops every cache immediately.
    /// - When a panel no longer exists or switched to Terminal view, drops its cache.
    /// - When a panel is still in Conversation view but was not rendered this frame
    ///   (for example moved off-screen or hidden), releases its GPU textures and
    ///   cancels in-flight worker jobs while retaining probed dimensions.
    pub(in crate::app) fn reconcile_conversation_image_caches(&mut self) {
        if self.panel_render_caches.conversation_image_caches.is_empty() {
            return;
        }
        if !self.template_config.features.conversation_view {
            self.panel_render_caches.conversation_image_caches.clear();
            return;
        }
        let frame_index = self.panel_render_caches.conversation_frame_index;
        let board = &self.board;
        self.panel_render_caches
            .conversation_image_caches
            .retain(|panel_id, state| {
                if state.is_rendered_in(frame_index) {
                    return true;
                }
                let still_conversation = board
                    .panel(*panel_id)
                    .is_some_and(|panel| panel.effective_view(true) == PanelView::Conversation);
                if !still_conversation {
                    return false;
                }
                state.mark_offscreen();
                true
            });
    }

    /// Reconcile per-panel composer attachment thumbnail caches after all
    /// viewports have rendered.
    pub(in crate::app) fn reconcile_composer_attachment_image_caches(&mut self) {
        if self.panel_render_caches.composer_attachment_image_caches.is_empty() {
            return;
        }
        if !self.template_config.features.conversation_view {
            self.panel_render_caches.composer_attachment_image_caches.clear();
            return;
        }
        let frame_index = self.panel_render_caches.conversation_frame_index;
        let board = &self.board;
        self.panel_render_caches
            .composer_attachment_image_caches
            .retain(|panel_id, state| {
                if state.is_rendered_in(frame_index) {
                    return true;
                }
                let still_conversation = board
                    .panel(*panel_id)
                    .is_some_and(|panel| panel.effective_view(true) == PanelView::Conversation);
                if !still_conversation {
                    return false;
                }
                state.mark_offscreen();
                true
            });
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders the conversation list with lazy local or remote embed image caching without borrowing HorizonApp"
)]
pub(super) fn show_conversation_list_with_images(
    ui: &mut Ui,
    panel: &Panel,
    conversation_view: &mut ConversationView,
    render_doc: &ConversationDocument,
    conv_options: ConversationViewOptions,
    history_generation: u64,
    local_node_id: Option<&str>,
    image_caches: &mut HashMap<PanelId, PanelConversationImageCache>,
    image_worker: &ConversationImageWorker,
    repaint_hook: &RepaintHook,
    frame_index: u64,
    remote_sync: Option<(&SyncSubscriber, &str, &str)>,
    remote_stream_epoch: u64,
    sent_file_downloads: &ConversationFileDownloads,
    find_paint: Option<&mut FindPaint<'_>>,
    find_marks: Option<ScrollbarFindMarks<'_>>,
) -> ConversationViewOutput {
    if conversation_view.document_has_embeds_for_generation(render_doc, history_generation) {
        if let Some((sub, node_id, remote_panel_id)) = remote_sync {
            show_remote_conversation_list(
                ui,
                panel.id,
                conversation_view,
                render_doc,
                conv_options,
                image_caches,
                repaint_hook,
                frame_index,
                sub,
                node_id,
                remote_panel_id,
                remote_stream_epoch,
                sent_file_downloads,
                find_paint,
                find_marks,
            )
        } else if panel.terminal().is_some_and(horizon_core::Terminal::is_synced_mirror) {
            image_caches.remove(&panel.id);
            let mut painter =
                UnavailableEmbedPainter::new(ImageLoadFailure::StreamNotReady, EmbedOpenPolicy::RemoteHomeOnly);
            conversation_view.show_with_embeds_and_find(
                ui,
                render_doc,
                conv_options,
                &mut painter,
                find_paint,
                find_marks,
            )
        } else {
            if image_caches
                .get(&panel.id)
                .is_some_and(PanelConversationImageCache::is_remote)
            {
                image_caches.remove(&panel.id);
            }
            let img_state = image_caches.entry(panel.id).or_insert_with(|| {
                PanelConversationImageCache::new(
                    panel,
                    render_doc,
                    history_generation,
                    local_node_id,
                    image_worker,
                    repaint_hook,
                    frame_index,
                )
            });
            img_state.sync_roots_if_changed(panel, render_doc, history_generation, local_node_id);
            img_state.last_rendered_frame = frame_index;
            conversation_view.show_with_embeds_and_find(
                ui,
                render_doc,
                conv_options,
                &mut img_state.cache,
                find_paint,
                find_marks,
            )
        }
    } else {
        image_caches.remove(&panel.id);
        let mut placeholder = PlaceholderEmbedPainter;
        conversation_view.show_with_embeds_and_find(
            ui,
            render_doc,
            conv_options,
            &mut placeholder,
            find_paint,
            find_marks,
        )
    }
}

/// Why a mirrored panel cannot ask for pictures. Only a connected home can lack the support:
/// without a connection nothing is known about the home.
fn missing_pictures_reason(home_sends_pictures: bool, online: bool) -> ImageLoadFailure {
    if home_sends_pictures || !online {
        ImageLoadFailure::StreamNotReady
    } else {
        ImageLoadFailure::UnsupportedByHome
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders the mirrored conversation list with remote picture and sent-file painters without borrowing HorizonApp"
)]
fn show_remote_conversation_list(
    ui: &mut Ui,
    panel_id: PanelId,
    conversation_view: &mut ConversationView,
    render_doc: &ConversationDocument,
    conv_options: ConversationViewOptions,
    image_caches: &mut HashMap<PanelId, PanelConversationImageCache>,
    repaint_hook: &RepaintHook,
    frame_index: u64,
    sub: &SyncSubscriber,
    node_id: &str,
    remote_panel_id: &str,
    remote_stream_epoch: u64,
    sent_file_downloads: &ConversationFileDownloads,
    find_paint: Option<&mut FindPaint<'_>>,
    find_marks: Option<ScrollbarFindMarks<'_>>,
) -> ConversationViewOutput {
    let files_supported = mirrored_sent_files_supported(Some((sub, node_id, remote_panel_id)), remote_stream_epoch);
    if sub.hub_supports_conversation_pictures() && remote_stream_epoch > 0 {
        if image_caches
            .get(&panel_id)
            .is_some_and(|c| !c.matches_remote(sub, node_id, remote_panel_id, remote_stream_epoch))
        {
            image_caches.remove(&panel_id);
        }
        let img_state = image_caches.entry(panel_id).or_insert_with(|| {
            PanelConversationImageCache::new_remote(
                sub,
                node_id,
                remote_panel_id,
                remote_stream_epoch,
                render_doc,
                repaint_hook,
                frame_index,
            )
        });
        img_state.sync_remote_doc_if_changed(remote_stream_epoch, render_doc);
        img_state.last_rendered_frame = frame_index;
        let mut painter = MirroredSentFilePainter::new(
            &mut img_state.cache,
            sent_file_downloads,
            panel_id,
            remote_stream_epoch,
            render_doc,
            files_supported,
        );
        conversation_view.show_with_embeds_and_find(ui, render_doc, conv_options, &mut painter, find_paint, find_marks)
    } else {
        // Home lacks `conversation-pictures-v1` or remote stream is not
        // ready yet: paint the failed state in the reserved box with the typed reason
        // instead of a bare resting placeholder.
        image_caches.remove(&panel_id);
        let reason = missing_pictures_reason(sub.hub_supports_conversation_pictures(), sub.is_online());
        let mut unavailable = UnavailableEmbedPainter::new(reason, EmbedOpenPolicy::RemoteHomeOnly);
        let mut painter = MirroredSentFilePainter::new(
            &mut unavailable,
            sent_file_downloads,
            panel_id,
            remote_stream_epoch,
            render_doc,
            files_supported,
        );
        conversation_view.show_with_embeds_and_find(ui, render_doc, conv_options, &mut painter, find_paint, find_marks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_connected_home_without_the_support_does_not_send_pictures() {
        assert_eq!(
            missing_pictures_reason(false, true),
            ImageLoadFailure::UnsupportedByHome
        );
        for (home_sends_pictures, online) in [(false, false), (true, false), (true, true)] {
            assert_eq!(
                missing_pictures_reason(home_sends_pictures, online),
                ImageLoadFailure::StreamNotReady
            );
        }
    }
}
