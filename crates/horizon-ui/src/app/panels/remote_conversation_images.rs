//! Remote `conversation-pictures-v1` backend for [`ConversationImageCache`] on an away desktop.
//!
//! # Model
//!
//! - **One owner per panel.** Each mirrored conversation panel owns one
//!   [`RemoteConversationImageBackend`] bound to one `(subscriber, node_id, panel_id, stream_epoch)`.
//!   When the subscriber, remote panel identity, or `stream_epoch` changes, or when the panel
//!   closes or switches to Terminal view, `PanelConversationImageCache` drops the backend,
//!   cancelling all in-flight wire requests and releasing all uploaded GPU textures.
//! - **One shared off-UI-thread decode worker.** All active remote panels share one lazy
//!   `away-convo-pic-decode` thread (`DecodeWorker`). It decodes untrusted PNG/JPEG bytes through
//!   [`horizon_core::picture::decode_preview`] off the UI thread and exits automatically when the
//!   last remote panel drops.
//! - **One acceptor per panel.** [`RemoteConversationImageBackend::accept_outcome`] is the only
//!   place that accepts or drops a decoded outcome for the panel, matching `stream_epoch`,
//!   `correlation_id`, active per-asset job, and cancellation flag.
//! - **One request per picture across phases.** Over the wire there is no cheap header probe:
//!   one `ConversationPictureRequest` transfers and decodes the preview up to `max_side`.
//!   [`RemoteConversationImageBackend`] therefore sends one wire request per
//!   `(panel, stream_epoch, revision, asset, max_side)` whether [`ConversationImageCache`] asks
//!   for `ProbeHeader` or `Decode`, and always returns `ImageWorkerPayload::Decoded`.
//!   `ConversationImageCache::apply_outcome` accepts `Decoded` in the `Probing` phase through
//!   the same single acceptor (`accept_outcome`: matching `stream_epoch`, `correlation_id`,
//!   active job, and not cancelled), so an unstamped picture sets both its size and its texture
//!   in one transfer.
//!   `max_deliverable_side()` clamps planned targets to `CONVERSATION_PICTURE_MAX_SIDE` (`1600`)
//!   so upgrades never loop past the wire cap, and `supports_non_budget_shrink()` returns `false`
//!   so an uploaded picture is never re-fetched over the wire just to shrink outside budget
//!   pressure.
//! - **One owner for each fact of a picture entry.** One picture entry for one
//!   `(panel binding, stream epoch, asset)` has two facts:
//!   - *Content* (which picture it is and which size its box has) is
//!     [`horizon_core::sync::AwayPictureContent`]. The pure function
//!     [`horizon_core::sync::away_picture_content_transition`] is its only writer
//!     (`crates/horizon-core/src/sync/subscriber/conversation_pictures/entry_state.rs`). It gives
//!     `Keep` or `Refetch` for a stamp of a document revision and for delivered bytes.
//!   - *Phase* (where the transfer is and what is painted) is the `EntryJobState` of
//!     [`ConversationImageCache`] (`conversation_view/image_cache/entry.rs`). Wire requests and
//!     the painted state are derived from the phase only.
//!
//!   This backend stores no phase and the cache stores no stamp. A new wire request is sent only
//!   when the content state gives `Refetch` (a different stamp, or a delivered size that is not
//!   the stamp, one time for each stamp), when the retry of a `Transient` or `Missing` failure is
//!   due, or when an entry without a texture is visible. Better knowledge about the same picture
//!   (a first stamp while a transfer is in flight, or a first stamp equal to the delivered size)
//!   gives `Keep`: no cancel, no texture drop, no second wire request.
//! - **Box size rule.** `AwayPictureContent::box_source` is the one source of the box size: the
//!   validated stamp (`1..=16_384` per side, `<= 64M` pixels) wins, then the validated wire
//!   `original_size` of the accepted bytes, then `DEFAULT_EMBED_IMAGE_HEIGHT * zoom`.
//!   [`RemoteConversationImageBackend::accept_outcome`] writes that size into
//!   `PreviewPicture::file_size`, and `reconcile_remote_doc_update` writes a new stamp into the
//!   cache. When the delivered wire `original_size` is not the stamp, the stamp keeps the box and
//!   the entry fetches the picture again one time (`mismatch_retried`).
//! - **Failures.** `Busy`, `Disconnected`, `TimedOut`, `PanelReset` and `Unsubscribed` are
//!   `Transient`: the entry paints the placeholder with the reserved box (or keeps its texture)
//!   in the wait and while the retry is in flight. `NotFound` is `Missing`: the entry paints the
//!   failure tile, also while its re-probe is in flight. `NotAPicture` and a local decode error
//!   are `DecodeError`: the home reads the file for each request, so a file that was not
//!   complete can decode later. The entry paints the failure tile and requests the picture
//!   again one time on each new document revision. `NotAllowed` and `TooLarge` are final: the
//!   failure tile stays until the stamp changes or the binding is made again.
//!
//! # Neighbours of the single-request rule
//!
//! - **Retry after `Transient` while the first is still in flight:** Cannot duplicate.
//!   The cache phase `RetryWait` is only entered after the previous job
//!   terminates and `accept_outcome` removes it from `active_by_asset`. `wake_transient_retries`
//!   ignores in-flight entries, and any late `Transient` from a superseded `correlation_id` is
//!   dropped by `accept_outcome`.
//! - **Refetch on stamp change while in flight:** Single replacement, never two concurrent
//!   requests for the same asset. `refetch_asset` marks the in-flight job cancelled and calls
//!   `flush_cancellations()` immediately (sending `ConversationPictureCancel` and removing the old
//!   job from `active_by_asset` and `worker.pending`) before the new revision submits; late
//!   outcomes for the old `correlation_id` are dropped by `accept_outcome`.
//! - **Scroll out and in:** Scrolling an uploaded picture out of the viewport keeps its GPU
//!   texture (zero extra wire requests on scroll back in, unless LRU-evicted or panel
//!   `mark_offscreen` released VRAM). Scrolling out while a transfer is in flight cancels it
//!   immediately via `flush_cancellations()` before a later scroll-in can submit a fresh request.
//! - **Two away panels of the same home panel:** Ownership is per away panel
//!   `(panel, stream_epoch, revision, asset, max_side)`. Normal board sync creates one mirror
//!   panel per `(node_id, remote_panel_id)`. If two away panels ever view the same home panel,
//!   each owns its own GPU cache and sends its own request with distinct `correlation_id` and
//!   `request_id`, sharing the subscriber's `4` in-flight cap with no cross-panel preview cache.
//! - **Reconnect:** `disconnected()` and `connected()` clear `outbound` and abort all prior-session
//!   in-flight requests before the new session starts; `stream_epoch` changes drop and recreate
//!   `PanelConversationImageCache`; `sync_remote_doc_if_changed` drains outcomes with
//!   `poll_worker()` before `wake_transient_retries()` so reconnect retries once without overlap.
//! - **Decoded preview bounds:** `RemoteConversationImageBackend` caches zero decoded previews.
//!   `ConversationImageCache` holds `ReadyToUpload { preview }` only for visible entries, drops
//!   off-screen previews immediately in `cancel_offscreen_jobs()` and `mark_offscreen()`, drops
//!   over-budget previews in `maybe_upload_ready()`, and gates new `ProbeHeader` submissions with
//!   `in_flight + ready_to_upload_count < MAX_IN_FLIGHT_DECODES` (`8`) and
//!   `ready_to_upload_bytes < budget_bytes` (`64 MiB`).
//! - **Unstamped box layout:** Both `(0, 0)` and out-of-bounds stamps validate to `None` through
//!   `valid_picture_dims`, reserving `DEFAULT_EMBED_IMAGE_HEIGHT * zoom` before delivery, switching
//!   once to the validated wire `original_size` when `Decoded` arrives in the `Probing` phase, and
//!   staying at that exact height when uploaded and on all later frames.
//!
//! # What is compared with "current"
//!
//! | Message or event on the away side | Stale or invalid when | What handles or drops it |
//! |---|---|---|
//! | `ConversationPictureChunk` (bytes or error) | Unknown/late/duplicate `request_id`, wrong `(node_id, panel_id)`, bad `seq`/size/bounds | `ConversationPictureSubState::apply_chunk` drops or aborts with `ConversationPictureCancel` |
//! | `ConversationPictureDelivery` on decode thread | `correlation_id` absent from `worker.pending`, `cancel` set, or worker stopped | `decode_loop` drops it before or after `decode_preview` |
//! | Decoded `ImageWorkerOutcome` on UI thread | `stream_epoch` differs, `correlation_id` is not the asset's current active job, or `cancel` is set | `RemoteConversationImageBackend::accept_outcome` drops it |
//! | Document revision for same asset | It carries a valid stamp that is not the known stamp, or a first stamp that is not the delivered size | `reconcile_remote_doc_update` calls `away_picture_content_transition`: `Refetch` cancels, drops the texture and fetches again; `Keep` only sets the box size |
//! | `stream_epoch`, `(node_id, panel_id)`, or subscriber change | Binding does not match current panel snapshot | `PanelConversationImageCache` is dropped and recreated (cancels wire requests, frees textures) |
//! | Transient failure (`Busy`, `Disconnected`, `TimedOut`, `PanelReset`, `Unsubscribed`) | Network/hub/home temporarily unavailable | Mapped to `ImageLoadFailure::Transient` (cache phase `RetryWait`): placeholder with the reserved box, retry after a bounded wait, on a new document revision, and immediately on reconnect |
//! | `NotFound` | File absent on home or revision evicted from home history | Mapped to `ImageLoadFailure::Missing` (cache phase `Missing`): failure tile, re-probe after a bounded wait, on a new document revision, and immediately on reconnect; the tile stays while the re-probe is in flight |
//! | `NotAPicture`, local decode error | Bytes invalid, or the file on the home was not complete | Mapped to `ImageLoadFailure::DecodeError` (cache phase `DecodeFailed`): failure tile, one request on each new document revision, no retry after a wait; the tile stays while the request is in flight |
//! | Permanent failure (`NotAllowed`, `TooLarge`) | Home refused | Cache phase `Failed`: failure tile until the stamp changes or `stream_epoch` resets |
//! | Panel off-screen, closed, or switched to Terminal | Visibility or view changes | `flush_cancellations` / `Drop` sends `ConversationPictureCancel` immediately; `mark_offscreen` or drop frees GPU textures |

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread;

use horizon_conversation::{AssetRef, BlockBody, ConversationDocument, EmbedKind, Node};
use horizon_core::RepaintHook;
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};
use horizon_core::picture::{PictureError, decode_preview, valid_picture_dims};
use horizon_core::sync::{
    AwayPictureContent, AwayPictureContentAction, AwayPictureContentEvent, CONVERSATION_PICTURE_MAX_SIDE,
    ConversationPictureAbortReason, ConversationPictureClientHandle, ConversationPictureDelivery,
    ConversationPictureFetchRequest, ConversationPictureRequestRefusal, ConversationPictureResult,
    SyncConversationPictureOutcome, away_picture_content_transition,
};

use crate::conversation_view::image_cache::{ConversationImageCache, ImageDecodeBackend, ImageSubmitRefusal};

/// Transport client abstraction for `conversation-pictures-v1`, implemented by
/// [`ConversationPictureClientHandle`] in production and fake clients in tests.
pub(crate) trait RemotePictureClient: Send + Sync {
    fn is_supported(&self) -> bool;

    fn request(
        &self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
    ) -> Result<u64, ConversationPictureRequestRefusal>;

    fn cancel(&self, request_id: u64);
}

impl RemotePictureClient for ConversationPictureClientHandle {
    fn is_supported(&self) -> bool {
        Self::is_supported(self)
    }

    fn request(
        &self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
    ) -> Result<u64, ConversationPictureRequestRefusal> {
        Self::try_request(self, req, correlation_id, reply_tx, wake)
    }

    fn cancel(&self, request_id: u64) {
        Self::cancel(self, request_id);
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RemoteDocEmbedMap {
    pub(crate) stream_epoch: u64,
    pub(crate) revision: u64,
    pub(crate) embeds: HashMap<AssetRef, (u64, u32, Option<[u32; 2]>)>,
}

impl RemoteDocEmbedMap {
    #[must_use]
    pub(crate) fn from_document(stream_epoch: u64, doc: &ConversationDocument) -> Self {
        let mut embeds = HashMap::new();
        for block in &doc.blocks {
            if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
                let mut idx = 0u32;
                collect_doc_embeds(nodes, block.id.line(), &mut idx, &mut embeds);
            }
        }
        Self {
            stream_epoch,
            revision: doc.revision,
            embeds,
        }
    }

    /// Make the content state of each picture of this document from its validated stamp.
    #[must_use]
    pub(crate) fn initial_content_states(&self) -> HashMap<AssetRef, AwayPictureContent> {
        self.embeds
            .iter()
            .map(|(asset, &(_, _, dims))| (asset.clone(), AwayPictureContent::new(dims)))
            .collect()
    }
}

/// Apply a newer remote document revision to the content states of the panel through the one
/// pure function [`away_picture_content_transition`], and tell the cache what follows.
///
/// A revision without a valid stamp for an asset is no event for that asset. A new document
/// revision by itself makes each `RetryWait` and `Missing` entry due in the cache.
pub(crate) fn reconcile_remote_doc_update(
    cache: &mut ConversationImageCache,
    doc_map: &Mutex<RemoteDocEmbedMap>,
    content_states: &Mutex<HashMap<AssetRef, AwayPictureContent>>,
    stream_epoch: u64,
    doc: &ConversationDocument,
) {
    let next_map = RemoteDocEmbedMap::from_document(stream_epoch, doc);
    let mut removed = Vec::new();
    let mut stamped = Vec::new();
    {
        let mut states = content_states.lock().unwrap_or_else(PoisonError::into_inner);
        states.retain(|asset, _| {
            let stays = next_map.embeds.contains_key(asset);
            if !stays {
                removed.push(asset.clone());
            }
            stays
        });
        for (asset, &(_, _, dims)) in &next_map.embeds {
            let Some(state) = states.get_mut(asset) else {
                states.insert(asset.clone(), AwayPictureContent::new(dims));
                continue;
            };
            if let Some(stamp) = dims {
                let tr = away_picture_content_transition(*state, AwayPictureContentEvent::Stamp(stamp));
                *state = tr.next;
                stamped.push((asset.clone(), stamp, tr.action));
            }
        }
    }
    *doc_map.lock().unwrap_or_else(PoisonError::into_inner) = next_map;

    for asset in removed {
        cache.forget_asset(&asset);
    }
    for (asset, stamp, action) in stamped {
        match action {
            AwayPictureContentAction::Keep => cache.set_box_size(&asset, stamp),
            AwayPictureContentAction::Refetch => cache.refetch_asset(&asset, stamp),
        }
    }
}

fn collect_doc_embeds(
    nodes: &[Node],
    block_id: u64,
    embed_index: &mut u32,
    out: &mut HashMap<AssetRef, (u64, u32, Option<[u32; 2]>)>,
) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                let idx = *embed_index;
                *embed_index = embed_index.saturating_add(1);
                if embed.kind == EmbedKind::Image {
                    let dims = valid_picture_dims(embed.width, embed.height);
                    out.entry(embed.asset.clone()).or_insert((block_id, idx, dims));
                }
            }
            Node::Quote(children) => collect_doc_embeds(children, block_id, embed_index, out),
            Node::List { items, .. } => {
                for item in items {
                    collect_doc_embeds(&item.nodes, block_id, embed_index, out);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

struct PendingDecodeMeta {
    stream_epoch: u64,
    generation: u64,
    asset: AssetRef,
    max_side: u32,
    cancel: Arc<AtomicBool>,
    outcome_tx: Sender<TaggedOutcome>,
    wake: RepaintHook,
}

#[derive(Debug)]
struct TaggedOutcome {
    correlation_id: u64,
    stream_epoch: u64,
    wire_original_size: Option<[u32; 2]>,
    max_side: u32,
    outcome: ImageWorkerOutcome,
}

struct ActiveRemoteJob {
    correlation_id: u64,
    wire_req_id: Option<u64>,
    cancel: Arc<AtomicBool>,
}

/// Shared lazy off-UI-thread decode worker (`away-convo-pic-decode`).
pub(crate) struct DecodeWorker {
    next_correlation_id: AtomicU64,
    delivery_tx: Mutex<Option<Sender<ConversationPictureDelivery>>>,
    pending: Arc<Mutex<HashMap<u64, PendingDecodeMeta>>>,
    stop: Arc<AtomicBool>,
}

impl DecodeWorker {
    fn spawn() -> Arc<Self> {
        let (delivery_tx, delivery_rx) = mpsc::channel();
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let worker_pending = Arc::clone(&pending);
        let worker_stop = Arc::clone(&stop);
        let _ = thread::Builder::new()
            .name("away-convo-pic-decode".to_owned())
            .spawn(move || decode_loop(&delivery_rx, &worker_pending, &worker_stop));

        Arc::new(Self {
            next_correlation_id: AtomicU64::new(1),
            delivery_tx: Mutex::new(Some(delivery_tx)),
            pending,
            stop,
        })
    }

    fn shared() -> Arc<Self> {
        static SHARED: Mutex<Weak<DecodeWorker>> = Mutex::new(Weak::new());
        let mut slot = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = slot.upgrade() {
            return existing;
        }
        let worker = Self::spawn();
        *slot = Arc::downgrade(&worker);
        worker
    }

    fn alloc_correlation_id(&self) -> u64 {
        self.next_correlation_id.fetch_add(1, Ordering::Relaxed).max(1)
    }

    fn delivery_sender(&self) -> Option<Sender<ConversationPictureDelivery>> {
        self.delivery_tx.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn remove_pending(&self, correlation_id: u64) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&correlation_id);
    }
}

impl Drop for DecodeWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.delivery_tx.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }
}

/// [`ImageDecodeBackend`] for one mirrored conversation panel using `conversation-pictures-v1`.
pub(crate) struct RemoteConversationImageBackend {
    client: Arc<dyn RemotePictureClient>,
    node_id: String,
    panel_id: String,
    stream_epoch: u64,
    doc_map: Arc<Mutex<RemoteDocEmbedMap>>,
    content_states: Arc<Mutex<HashMap<AssetRef, AwayPictureContent>>>,
    wake: RepaintHook,
    worker: Arc<DecodeWorker>,
    outcome_tx: Sender<TaggedOutcome>,
    outcome_rx: Receiver<TaggedOutcome>,
    active_by_asset: Mutex<HashMap<AssetRef, ActiveRemoteJob>>,
}

impl RemoteConversationImageBackend {
    #[must_use]
    pub(crate) fn new(
        client: ConversationPictureClientHandle,
        node_id: String,
        panel_id: String,
        stream_epoch: u64,
        doc_map: Arc<Mutex<RemoteDocEmbedMap>>,
        content_states: Arc<Mutex<HashMap<AssetRef, AwayPictureContent>>>,
        wake: RepaintHook,
    ) -> Self {
        Self::new_with_client(
            Arc::new(client),
            node_id,
            panel_id,
            stream_epoch,
            doc_map,
            content_states,
            wake,
            DecodeWorker::shared(),
        )
    }

    #[must_use]
    #[expect(clippy::too_many_arguments, reason = "explicit dependencies for test injection")]
    pub(crate) fn new_with_client(
        client: Arc<dyn RemotePictureClient>,
        node_id: String,
        panel_id: String,
        stream_epoch: u64,
        doc_map: Arc<Mutex<RemoteDocEmbedMap>>,
        content_states: Arc<Mutex<HashMap<AssetRef, AwayPictureContent>>>,
        wake: RepaintHook,
        worker: Arc<DecodeWorker>,
    ) -> Self {
        let (outcome_tx, outcome_rx) = mpsc::channel();
        Self {
            client,
            node_id,
            panel_id,
            stream_epoch,
            doc_map,
            content_states,
            wake,
            worker,
            outcome_tx,
            outcome_rx,
            active_by_asset: Mutex::new(HashMap::new()),
        }
    }

    /// Single acceptor for decoded outcomes belonging to this panel.
    ///
    /// Delivered bytes pass the content state of the entry: `Keep` accepts them with the box
    /// size of the content state, `Refetch` drops them and sends the one mismatch request.
    fn accept_outcome(&self, tagged: TaggedOutcome) -> Option<ImageWorkerOutcome> {
        let wire_original_size = tagged.wire_original_size;
        let max_side = tagged.max_side;
        let (mut outcome, cancel) = {
            let mut active = self.active_by_asset.lock().unwrap_or_else(PoisonError::into_inner);
            accept_panel_outcome(self.stream_epoch, &mut active, tagged)?
        };
        let Ok(ImageWorkerPayload::Decoded { preview, .. }) = &mut outcome.result else {
            // A failure or a header changes no content state. The cache owns the phase.
            return Some(outcome);
        };
        let wire_size = wire_original_size.unwrap_or(preview.file_size);
        let tr = {
            let mut states = self.content_states.lock().unwrap_or_else(PoisonError::into_inner);
            // No content state: the asset left the document, so its bytes are dropped.
            let state = states.get_mut(&outcome.asset)?;
            let tr = away_picture_content_transition(*state, AwayPictureContentEvent::Delivered(wire_size));
            *state = tr.next;
            tr
        };
        match tr.action {
            AwayPictureContentAction::Keep => {
                preview.file_size = tr.next.box_source().dims().unwrap_or(wire_size);
                Some(outcome)
            }
            AwayPictureContentAction::Refetch => {
                if self.resubmit_for_mismatch(outcome.generation, &outcome.asset, max_side, cancel) {
                    return None;
                }
                Some(ImageWorkerOutcome {
                    generation: outcome.generation,
                    asset: outcome.asset,
                    result: Err(ImageLoadFailure::Transient),
                })
            }
        }
    }

    /// Re-submit one wire request after a stamp/delivered-size mismatch, reusing the active
    /// `ConversationImageCache` job's `generation` and `cancel` handle, so the cache stays in
    /// its in-flight phase.
    fn resubmit_for_mismatch(&self, generation: u64, asset: &AssetRef, max_side: u32, cancel: Arc<AtomicBool>) -> bool {
        if !self.client.is_supported() || self.stream_epoch == 0 || cancel.load(Ordering::Acquire) {
            return false;
        }
        let Some(delivery_tx) = self.worker.delivery_sender() else {
            return false;
        };
        let Some((stream_epoch, revision, block_id, embed_index)) = self.embed_position(asset) else {
            return false;
        };

        let correlation_id = self.worker.alloc_correlation_id();
        self.register_pending_job(
            correlation_id,
            PendingDecodeMeta {
                stream_epoch,
                generation,
                asset: asset.clone(),
                max_side,
                cancel,
                outcome_tx: self.outcome_tx.clone(),
                wake: Arc::clone(&self.wake),
            },
        );

        let req = ConversationPictureFetchRequest {
            node_id: self.node_id.clone(),
            panel_id: self.panel_id.clone(),
            stream_epoch,
            revision,
            block_id,
            embed_index,
            max_side,
        };
        let Ok(wire_req_id) = self
            .client
            .request(req, correlation_id, delivery_tx, Some(Arc::clone(&self.wake)))
        else {
            self.rollback_pending_job(asset, correlation_id);
            return false;
        };
        if !self.bind_wire_request_id(asset, correlation_id, wire_req_id) {
            self.worker.remove_pending(correlation_id);
            self.client.cancel(wire_req_id);
            return false;
        }
        true
    }

    /// The `(stream_epoch, revision, block_id, embed_index)` that names `asset` in the current
    /// document of this panel binding.
    fn embed_position(&self, asset: &AssetRef) -> Option<(u64, u64, u64, u32)> {
        let map = self.doc_map.lock().unwrap_or_else(PoisonError::into_inner);
        if map.stream_epoch != self.stream_epoch || map.revision == 0 {
            return None;
        }
        let &(block_id, embed_index, _) = map.embeds.get(asset)?;
        Some((map.stream_epoch, map.revision, block_id, embed_index))
    }

    /// Register decode metadata before sending the wire request so a fast reply on
    /// `horizon-sync-sub` can never race ahead of metadata registration.
    fn register_pending_job(&self, correlation_id: u64, meta: PendingDecodeMeta) {
        let asset = meta.asset.clone();
        let cancel = Arc::clone(&meta.cancel);
        self.worker
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(correlation_id, meta);
        let replaced = self
            .active_by_asset
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                asset,
                ActiveRemoteJob {
                    correlation_id,
                    wire_req_id: None,
                    cancel,
                },
            );
        if let Some(old) = replaced {
            old.cancel.store(true, Ordering::Release);
            self.worker.remove_pending(old.correlation_id);
            if let Some(id) = old.wire_req_id {
                self.client.cancel(id);
            }
        }
    }

    fn rollback_pending_job(&self, asset: &AssetRef, correlation_id: u64) {
        self.worker.remove_pending(correlation_id);
        let mut active = self.active_by_asset.lock().unwrap_or_else(PoisonError::into_inner);
        if active
            .get(asset)
            .is_some_and(|job| job.correlation_id == correlation_id)
        {
            active.remove(asset);
        }
    }

    fn bind_wire_request_id(&self, asset: &AssetRef, correlation_id: u64, wire_req_id: u64) -> bool {
        let mut active = self.active_by_asset.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(job) = active.get_mut(asset)
            && job.correlation_id == correlation_id
        {
            if job.cancel.load(Ordering::Acquire) {
                active.remove(asset);
                return false;
            }
            job.wire_req_id = Some(wire_req_id);
            return true;
        }
        false
    }

    fn cancel_dropped_jobs(&self) {
        let cancelled: Vec<(u64, Option<u64>)> = {
            let mut active = self.active_by_asset.lock().unwrap_or_else(PoisonError::into_inner);
            let assets: Vec<AssetRef> = active
                .iter()
                .filter(|(_, job)| job.cancel.load(Ordering::Acquire))
                .map(|(asset, _)| asset.clone())
                .collect();
            let mut out = Vec::with_capacity(assets.len());
            for asset in assets {
                if let Some(job) = active.remove(&asset) {
                    out.push((job.correlation_id, job.wire_req_id));
                }
            }
            out
        };
        for (corr_id, wire_id) in cancelled {
            self.worker.remove_pending(corr_id);
            if let Some(id) = wire_id {
                self.client.cancel(id);
            }
        }
    }
}

impl Drop for RemoteConversationImageBackend {
    fn drop(&mut self) {
        let jobs: Vec<(u64, Option<u64>, Arc<AtomicBool>)> = self
            .active_by_asset
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, job)| (job.correlation_id, job.wire_req_id, job.cancel))
            .collect();
        for (corr_id, wire_id, cancel) in jobs {
            cancel.store(true, Ordering::Release);
            self.worker.remove_pending(corr_id);
            if let Some(id) = wire_id {
                self.client.cancel(id);
            }
        }
    }
}

impl ImageDecodeBackend for RemoteConversationImageBackend {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        _roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageSubmitRefusal> {
        self.cancel_dropped_jobs();
        if !self.client.is_supported() {
            return Err(ImageSubmitRefusal::Final(ImageLoadFailure::UnsupportedByHome));
        }
        if self.stream_epoch == 0 {
            return Err(ImageSubmitRefusal::Final(ImageLoadFailure::StreamNotReady));
        }
        let Some(delivery_tx) = self.worker.delivery_sender() else {
            return Err(ImageSubmitRefusal::Final(ImageLoadFailure::RequestRefused));
        };
        let Some((stream_epoch, revision, block_id, embed_index)) = self.embed_position(&asset) else {
            return Err(ImageSubmitRefusal::Final(ImageLoadFailure::StreamNotReady));
        };

        let max_side = match phase {
            ImageLoadPhase::ProbeHeader => CONVERSATION_PICTURE_MAX_SIDE,
            ImageLoadPhase::Decode { max_side } => max_side.clamp(1, CONVERSATION_PICTURE_MAX_SIDE),
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let correlation_id = self.worker.alloc_correlation_id();
        self.register_pending_job(
            correlation_id,
            PendingDecodeMeta {
                stream_epoch,
                generation,
                asset: asset.clone(),
                max_side,
                cancel: Arc::clone(&cancel),
                outcome_tx: self.outcome_tx.clone(),
                wake: Arc::clone(&self.wake),
            },
        );

        let req = ConversationPictureFetchRequest {
            node_id: self.node_id.clone(),
            panel_id: self.panel_id.clone(),
            stream_epoch,
            revision,
            block_id,
            embed_index,
            max_side,
        };
        let wire_req_id = match self
            .client
            .request(req, correlation_id, delivery_tx, Some(Arc::clone(&self.wake)))
        {
            Ok(id) => id,
            Err(refusal) => {
                self.rollback_pending_job(&asset, correlation_id);
                return Err(match refusal {
                    ConversationPictureRequestRefusal::CapacityFull => ImageSubmitRefusal::CapacityFull,
                    ConversationPictureRequestRefusal::UnsupportedByHome => {
                        ImageSubmitRefusal::Final(ImageLoadFailure::UnsupportedByHome)
                    }
                    ConversationPictureRequestRefusal::StreamNotReady => {
                        ImageSubmitRefusal::Final(ImageLoadFailure::StreamNotReady)
                    }
                });
            }
        };

        if !self.bind_wire_request_id(&asset, correlation_id, wire_req_id) {
            self.worker.remove_pending(correlation_id);
            self.client.cancel(wire_req_id);
            return Err(ImageSubmitRefusal::Final(ImageLoadFailure::RequestRefused));
        }

        Ok(cancel)
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.cancel_dropped_jobs();
        while let Ok(tagged) = self.outcome_rx.try_recv() {
            if let Some(outcome) = self.accept_outcome(tagged) {
                return Some(outcome);
            }
        }
        None
    }

    fn flush_cancellations(&self) {
        self.cancel_dropped_jobs();
    }

    fn max_deliverable_side(&self) -> u32 {
        CONVERSATION_PICTURE_MAX_SIDE
    }

    fn supports_non_budget_shrink(&self) -> bool {
        false
    }
}

fn accept_panel_outcome(
    panel_stream_epoch: u64,
    active_by_asset: &mut HashMap<AssetRef, ActiveRemoteJob>,
    tagged: TaggedOutcome,
) -> Option<(ImageWorkerOutcome, Arc<AtomicBool>)> {
    if tagged.stream_epoch != panel_stream_epoch {
        return None;
    }
    let matches_current = active_by_asset
        .get(&tagged.outcome.asset)
        .is_some_and(|job| job.correlation_id == tagged.correlation_id && !job.cancel.load(Ordering::Acquire));
    if !matches_current {
        return None;
    }
    let job = active_by_asset.remove(&tagged.outcome.asset)?;
    Some((tagged.outcome, job.cancel))
}

fn decode_loop(
    delivery_rx: &Receiver<ConversationPictureDelivery>,
    pending: &Mutex<HashMap<u64, PendingDecodeMeta>>,
    stop: &AtomicBool,
) {
    while let Ok(delivery) = delivery_rx.recv() {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let Some(meta) = pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&delivery.correlation_id)
        else {
            continue;
        };
        if meta.cancel.load(Ordering::Acquire) {
            continue;
        }

        let (result, wire_original_size) = decode_delivery(meta.max_side, delivery.result);
        if meta.cancel.load(Ordering::Acquire) || stop.load(Ordering::Acquire) {
            continue;
        }
        let _ = meta.outcome_tx.send(TaggedOutcome {
            correlation_id: delivery.correlation_id,
            stream_epoch: meta.stream_epoch,
            wire_original_size,
            max_side: meta.max_side,
            outcome: ImageWorkerOutcome {
                generation: meta.generation,
                asset: meta.asset,
                result,
            },
        });
        (meta.wake)();
    }
}

fn decode_delivery(
    max_side: u32,
    delivery: ConversationPictureResult,
) -> (Result<ImageWorkerPayload, ImageLoadFailure>, Option<[u32; 2]>) {
    match delivery {
        ConversationPictureResult::Ready {
            original_size,
            total_bytes,
            bytes,
            ..
        } => {
            let Some(wire_orig) = valid_picture_dims(original_size[0], original_size[1]) else {
                return (Err(ImageLoadFailure::DecodeError), None);
            };
            match decode_preview(&bytes, max_side) {
                Ok(mut preview) => {
                    // The validated wire `original_size`. `accept_outcome` replaces it with
                    // the box size of the content state on the UI thread.
                    preview.file_size = wire_orig;
                    // Over the wire there is no cheap header probe: both `ProbeHeader` and
                    // `Decode` fetch and decode the preview once and hand it straight to the
                    // cache so size and texture are served by a single transfer.
                    (
                        Ok(ImageWorkerPayload::Decoded {
                            preview,
                            byte_len: u64::from(total_bytes),
                        }),
                        Some(wire_orig),
                    )
                }
                Err(PictureError::TooLarge) => (Err(ImageLoadFailure::TooLarge), None),
                Err(PictureError::Unreadable) => (Err(ImageLoadFailure::DecodeError), None),
            }
        }
        ConversationPictureResult::Failed(outcome) => (Err(map_wire_outcome(outcome)), None),
        ConversationPictureResult::Aborted(reason) => (Err(map_abort_reason(reason)), None),
    }
}

const fn map_wire_outcome(outcome: SyncConversationPictureOutcome) -> ImageLoadFailure {
    match outcome {
        SyncConversationPictureOutcome::NotFound => ImageLoadFailure::Missing,
        SyncConversationPictureOutcome::TooLarge => ImageLoadFailure::TooLarge,
        SyncConversationPictureOutcome::NotAPicture => ImageLoadFailure::DecodeError,
        SyncConversationPictureOutcome::Busy => ImageLoadFailure::Transient,
        SyncConversationPictureOutcome::NotAllowed
        | SyncConversationPictureOutcome::Unspecified
        | SyncConversationPictureOutcome::Ok => ImageLoadFailure::Refused,
    }
}

const fn map_abort_reason(reason: ConversationPictureAbortReason) -> ImageLoadFailure {
    match reason {
        ConversationPictureAbortReason::Disconnected
        | ConversationPictureAbortReason::TimedOut
        | ConversationPictureAbortReason::PanelReset
        | ConversationPictureAbortReason::Unsubscribed => ImageLoadFailure::Transient,
    }
}

#[cfg(test)]
mod tests;
