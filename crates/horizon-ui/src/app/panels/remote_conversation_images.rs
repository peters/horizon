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
//!   `ConversationImageCache::apply_outcome` accepts `Decoded` in `PendingHeader` through the same
//!   single acceptor (`accept_outcome`: matching `stream_epoch`, `correlation_id`, active job, and
//!   not cancelled), so an unstamped picture sets both its size and its texture in one transfer.
//!   `max_deliverable_side()` clamps planned targets to `CONVERSATION_PICTURE_MAX_SIDE` (`1600`)
//!   so upgrades never loop past the wire cap, and `supports_non_budget_shrink()` returns `false`
//!   so an uploaded picture is never re-fetched over the wire just to shrink outside budget
//!   pressure.
//! - **Single entry state machine.** One picture entry for one
//!   `(panel binding, stream epoch, asset)` is governed by the pure state table in
//!   [`horizon_core::sync::away_picture_transition`] (`AwayPictureEntryState`,
//!   `crates/horizon-core/src/sync/subscriber/conversation_pictures/entry_state.rs`).
//!   A new wire request is sent ONLY when picture content can have changed (`Dims(a) -> Dims(b)`
//!   with `a != b`, or a delivered wire size disagrees with a stamp), when a transient failure's
//!   retry rule fires, or when an idle/evicted entry becomes visible. Improving knowledge about
//!   the same picture (`None -> Dims(D)` while in flight or after delivering `size == D`) never
//!   cancels a transfer, never drops a matching texture, and never sends a second wire request.
//! - **Stamped size rule.** A validated stamp (`1..=16_384` per side, `<= 64M` pixels) reserves
//!   the picture box from `embed.width` and `embed.height` before bytes arrive, and always wins
//!   for `PreviewPicture::file_size` so the box never jumps when bytes arrive. When the delivered
//!   wire `original_size` disagrees with the stamp, the stamp keeps the box size and the entry
//!   fetches the picture again once (`mismatch_retried`). An unstamped embed (`(0, 0)` or
//!   out-of-bounds stamp) reserves `DEFAULT_EMBED_IMAGE_HEIGHT * zoom` until the single wire
//!   transfer completes, then adopts the validated wire `original_size` once with no further
//!   layout jump when the texture uploads or when a later revision publishes the matching stamp.
//!
//! # Neighbours of the single-request rule
//!
//! - **Retry after `Transient` while the first is still in flight:** Cannot duplicate.
//!   `EntryJobState::Failed { failure: Transient, .. }` is only entered after the previous job
//!   terminates and `accept_outcome` removes it from `active_by_asset`. `wake_transient_retries`
//!   ignores in-flight entries, and any late `Transient` from a superseded `correlation_id` is
//!   dropped by `accept_outcome`.
//! - **Invalidate on stamp change while in flight:** Single replacement, never two concurrent
//!   requests for the same asset. `invalidate_asset` marks the in-flight job cancelled and calls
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
//!   once to the validated wire `original_size` when `Decoded` arrives in `PendingHeader`, and
//!   staying at that exact height when uploaded and on all later frames.
//!
//! # What is compared with "current"
//!
//! | Message or event on the away side | Stale or invalid when | What handles or drops it |
//! |---|---|---|
//! | `ConversationPictureChunk` (bytes or error) | Unknown/late/duplicate `request_id`, wrong `(node_id, panel_id)`, bad `seq`/size/bounds | `ConversationPictureSubState::apply_chunk` drops or aborts with `ConversationPictureCancel` |
//! | `ConversationPictureDelivery` on decode thread | `correlation_id` absent from `worker.pending`, `cancel` set, or worker stopped | `decode_loop` drops it before or after `decode_preview` |
//! | Decoded `ImageWorkerOutcome` on UI thread | `stream_epoch` differs, `correlation_id` is not the asset's current active job, or `cancel` is set | `RemoteConversationImageBackend::accept_outcome` drops it |
//! | Document revision for same asset | Stamp `Dims(a) -> Dims(b)` (`a != b`) or `None -> Dims(D)` with delivered `S != D` | `reconcile_remote_doc_update` calls `away_picture_transition`: keeps in-flight and agreeing textures, invalidates and refetches only on content change or mismatch |
//! | `stream_epoch`, `(node_id, panel_id)`, or subscriber change | Binding does not match current panel snapshot | `PanelConversationImageCache` is dropped and recreated (cancels wire requests, frees textures) |
//! | Transient failure (`Busy`, `Disconnected`, `TimedOut`) | Network/hub/home temporarily unavailable | Mapped to `ImageLoadFailure::Transient`: keeps reserved box, retries with bounded backoff, on doc revision advance, and immediately on reconnect |
//! | `NotFound` | File absent on home or revision evicted from home history | Mapped to `ImageLoadFailure::Missing`: retries on doc revision advance, reconnect, or backoff without deadlock on stamped embeds |
//! | Permanent failure (`NotAllowed`, `TooLarge`, `NotAPicture`, local decode error) | Home refused or bytes invalid | Cached until the asset's stamp changes or `stream_epoch` resets |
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
    AwayPictureEntryState, AwayPictureEvent, AwayPictureFailureKind, AwayPictureKnownStamp, AwayPictureTextureAction,
    AwayPictureTransferState, AwayPictureWireAction, CONVERSATION_PICTURE_MAX_SIDE, ConversationPictureAbortReason,
    ConversationPictureClientHandle, ConversationPictureDelivery, ConversationPictureFetchRequest,
    ConversationPictureResult, SyncConversationPictureOutcome, away_picture_transition,
};

use crate::conversation_view::image_cache::{ConversationImageCache, ImageDecodeBackend};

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
    ) -> Option<u64>;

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
    ) -> Option<u64> {
        Self::request(self, req, correlation_id, reply_tx, wake)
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

    /// Build initial away picture entry states matching the validated stamps of this document.
    #[must_use]
    pub(crate) fn initial_entry_states(&self) -> HashMap<AssetRef, AwayPictureEntryState> {
        self.embeds
            .iter()
            .map(|(asset, &(_, _, dims))| {
                (
                    asset.clone(),
                    AwayPictureEntryState::new(AwayPictureKnownStamp::from_option(dims)),
                )
            })
            .collect()
    }
}

enum DocSyncAction {
    Invalidate(AssetRef, Option<[u32; 2]>),
    AdoptKnownSize(AssetRef, Option<[u32; 2]>),
}

/// Reconcile a newer remote document revision against the panel's away picture entry states
/// through the single pure transition function [`away_picture_transition`].
pub(crate) fn reconcile_remote_doc_update(
    cache: &mut ConversationImageCache,
    doc_map: &Mutex<RemoteDocEmbedMap>,
    entry_states: &Mutex<HashMap<AssetRef, AwayPictureEntryState>>,
    stream_epoch: u64,
    doc: &ConversationDocument,
) {
    let next_map = RemoteDocEmbedMap::from_document(stream_epoch, doc);
    let removed_assets: Vec<AssetRef> = {
        let mut guard = doc_map.lock().unwrap_or_else(PoisonError::into_inner);
        let removed = guard
            .embeds
            .keys()
            .filter(|asset| !next_map.embeds.contains_key(*asset))
            .cloned()
            .collect();
        *guard = next_map.clone();
        removed
    };

    let mut actions = Vec::new();
    {
        let mut states = entry_states.lock().unwrap_or_else(PoisonError::into_inner);
        for asset in removed_assets {
            states.remove(&asset);
            actions.push(DocSyncAction::Invalidate(asset, None));
        }
        for (asset, &(_, _, next_dims)) in &next_map.embeds {
            let next_stamp = AwayPictureKnownStamp::from_option(next_dims);
            let Some(state) = states.get_mut(asset) else {
                states.insert(asset.clone(), AwayPictureEntryState::new(next_stamp));
                continue;
            };
            let tr = away_picture_transition(*state, AwayPictureEvent::DocumentRevision(next_stamp));
            let mut stored = tr.next;
            let must_invalidate = tr.texture == AwayPictureTextureAction::Drop
                || matches!(
                    tr.wire,
                    AwayPictureWireAction::CancelInFlight | AwayPictureWireAction::CancelAndSend
                );
            if must_invalidate {
                // Keep transfer `Idle` until `ConversationImageCache::end_frame` actually submits.
                if stored.transfer == AwayPictureTransferState::InFlight {
                    stored.transfer = AwayPictureTransferState::Idle;
                }
                *state = stored;
                actions.push(DocSyncAction::Invalidate(asset.clone(), next_dims));
            } else if tr.wire == AwayPictureWireAction::Send {
                // Transient failure woken by revision advance; `schedule.rs` submits on `end_frame`.
                if stored.transfer == AwayPictureTransferState::InFlight {
                    stored.transfer = AwayPictureTransferState::Idle;
                }
                *state = stored;
                actions.push(DocSyncAction::AdoptKnownSize(asset.clone(), next_dims));
            } else {
                *state = stored;
                actions.push(DocSyncAction::AdoptKnownSize(asset.clone(), next_dims));
            }
        }
    }

    for action in actions {
        match action {
            DocSyncAction::Invalidate(asset, dims) => cache.invalidate_asset(&asset, dims),
            DocSyncAction::AdoptKnownSize(asset, dims) => cache.adopt_known_size(&asset, dims),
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
    stamped_dims: Option<[u32; 2]>,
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
    entry_states: Arc<Mutex<HashMap<AssetRef, AwayPictureEntryState>>>,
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
        entry_states: Arc<Mutex<HashMap<AssetRef, AwayPictureEntryState>>>,
        wake: RepaintHook,
    ) -> Self {
        Self::new_with_client(
            Arc::new(client),
            node_id,
            panel_id,
            stream_epoch,
            doc_map,
            entry_states,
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
        entry_states: Arc<Mutex<HashMap<AssetRef, AwayPictureEntryState>>>,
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
            entry_states,
            wake,
            worker,
            outcome_tx,
            outcome_rx,
            active_by_asset: Mutex::new(HashMap::new()),
        }
    }

    /// Single acceptor for decoded outcomes belonging to this panel.
    fn accept_outcome(&self, tagged: TaggedOutcome) -> Option<ImageWorkerOutcome> {
        let wire_original_size = tagged.wire_original_size;
        let max_side = tagged.max_side;
        let (mut outcome, cancel) = {
            let mut active = self.active_by_asset.lock().unwrap_or_else(PoisonError::into_inner);
            accept_panel_outcome(self.stream_epoch, &mut active, tagged)?
        };

        let asset = outcome.asset.clone();
        match &mut outcome.result {
            Ok(ImageWorkerPayload::Decoded { preview, .. }) => {
                let wire_size = wire_original_size.unwrap_or(preview.file_size);
                let tr = {
                    let mut states = self.entry_states.lock().unwrap_or_else(PoisonError::into_inner);
                    let entry = states
                        .entry(asset.clone())
                        .or_insert_with(|| AwayPictureEntryState::new(AwayPictureKnownStamp::None));
                    let tr = away_picture_transition(*entry, AwayPictureEvent::BytesDelivered { size: wire_size });
                    if tr.texture == AwayPictureTextureAction::Drop {
                        let mut stored = tr.next;
                        stored.transfer = AwayPictureTransferState::Idle;
                        *entry = stored;
                    } else {
                        *entry = tr.next;
                    }
                    tr
                };
                if let AwayPictureKnownStamp::Dims(stamp) = tr.next.stamp {
                    preview.file_size = stamp;
                }
                if tr.texture == AwayPictureTextureAction::Drop {
                    if self.resubmit_for_mismatch(outcome.generation, &asset, max_side, cancel) {
                        return None;
                    }
                    self.record_transfer_failed(&asset, AwayPictureFailureKind::Transient);
                    return Some(ImageWorkerOutcome {
                        generation: outcome.generation,
                        asset,
                        result: Err(ImageLoadFailure::Transient),
                    });
                }
                Some(outcome)
            }
            Ok(ImageWorkerPayload::Header { .. }) => Some(outcome),
            Err(failure) => {
                let kind = if matches!(failure, ImageLoadFailure::Transient | ImageLoadFailure::Missing) {
                    AwayPictureFailureKind::Transient
                } else {
                    AwayPictureFailureKind::Final
                };
                self.record_transfer_failed(&asset, kind);
                Some(outcome)
            }
        }
    }

    fn record_transfer_failed(&self, asset: &AssetRef, kind: AwayPictureFailureKind) {
        let mut states = self.entry_states.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = states.get_mut(asset) {
            let tr = away_picture_transition(*entry, AwayPictureEvent::TransferFailed(kind));
            *entry = tr.next;
        }
    }

    /// Re-submit one wire request after a stamp/delivered-size mismatch, reusing the active
    /// `ConversationImageCache` job's `generation` and `cancel` handle.
    fn resubmit_for_mismatch(&self, generation: u64, asset: &AssetRef, max_side: u32, cancel: Arc<AtomicBool>) -> bool {
        if !self.client.is_supported() || self.stream_epoch == 0 || cancel.load(Ordering::Acquire) {
            return false;
        }
        let Some(delivery_tx) = self.worker.delivery_sender() else {
            return false;
        };
        let Some((stream_epoch, revision, block_id, embed_index, stamped_dims)) = ({
            let map = self.doc_map.lock().unwrap_or_else(PoisonError::into_inner);
            if map.stream_epoch != self.stream_epoch || map.revision == 0 {
                None
            } else {
                map.embeds
                    .get(asset)
                    .map(|&(block_id, embed_index, dims)| (map.stream_epoch, map.revision, block_id, embed_index, dims))
            }
        }) else {
            return false;
        };

        let correlation_id = self.worker.alloc_correlation_id();
        self.register_pending_job(
            correlation_id,
            PendingDecodeMeta {
                stream_epoch,
                generation,
                asset: asset.clone(),
                stamped_dims,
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
        let Some(wire_req_id) = self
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
        let mut states = self.entry_states.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = states.get_mut(asset) {
            let tr = away_picture_transition(*entry, AwayPictureEvent::ScrolledIn);
            *entry = tr.next;
        }
        true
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
        let cancelled: Vec<(AssetRef, u64, Option<u64>)> = {
            let mut active = self.active_by_asset.lock().unwrap_or_else(PoisonError::into_inner);
            let assets: Vec<AssetRef> = active
                .iter()
                .filter(|(_, job)| job.cancel.load(Ordering::Acquire))
                .map(|(asset, _)| asset.clone())
                .collect();
            let mut out = Vec::with_capacity(assets.len());
            for asset in assets {
                if let Some(job) = active.remove(&asset) {
                    out.push((asset, job.correlation_id, job.wire_req_id));
                }
            }
            out
        };
        if !cancelled.is_empty() {
            let mut states = self.entry_states.lock().unwrap_or_else(PoisonError::into_inner);
            for (asset, _, _) in &cancelled {
                if let Some(entry) = states.get_mut(asset) {
                    let tr = away_picture_transition(*entry, AwayPictureEvent::ScrolledOut);
                    *entry = tr.next;
                }
            }
        }
        for (_, corr_id, wire_id) in cancelled {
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
    ) -> Option<Arc<AtomicBool>> {
        self.cancel_dropped_jobs();
        if !self.client.is_supported() || self.stream_epoch == 0 {
            return None;
        }
        let delivery_tx = self.worker.delivery_sender()?;
        let (stream_epoch, revision, block_id, embed_index, stamped_dims) = {
            let map = self.doc_map.lock().unwrap_or_else(PoisonError::into_inner);
            if map.stream_epoch != self.stream_epoch || map.revision == 0 {
                return None;
            }
            let &(block_id, embed_index, stamped_dims) = map.embeds.get(&asset)?;
            (map.stream_epoch, map.revision, block_id, embed_index, stamped_dims)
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
                stamped_dims,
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
        let Some(wire_req_id) = self
            .client
            .request(req, correlation_id, delivery_tx, Some(Arc::clone(&self.wake)))
        else {
            self.rollback_pending_job(&asset, correlation_id);
            return None;
        };

        if !self.bind_wire_request_id(&asset, correlation_id, wire_req_id) {
            self.worker.remove_pending(correlation_id);
            self.client.cancel(wire_req_id);
            return None;
        }

        {
            let mut states = self.entry_states.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = states
                .entry(asset)
                .or_insert_with(|| AwayPictureEntryState::new(AwayPictureKnownStamp::from_option(stamped_dims)));
            if entry.transfer == AwayPictureTransferState::FailedTransient {
                *entry = away_picture_transition(*entry, AwayPictureEvent::Timeout).next;
            }
            *entry = away_picture_transition(*entry, AwayPictureEvent::ScrolledIn).next;
        }

        Some(cancel)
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

    fn on_asset_evicted(&self, asset: &AssetRef) {
        let mut states = self.entry_states.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = states.get_mut(asset) {
            *entry = away_picture_transition(*entry, AwayPictureEvent::Evicted).next;
        }
    }

    fn on_all_evicted(&self) {
        let mut states = self.entry_states.lock().unwrap_or_else(PoisonError::into_inner);
        for entry in states.values_mut() {
            *entry = away_picture_transition(*entry, AwayPictureEvent::Evicted).next;
        }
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

        let (result, wire_original_size) = decode_delivery(&meta, delivery.result);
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
    meta: &PendingDecodeMeta,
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
            // Stamped size rule: when the document carries a valid stamp, pin `file_size` to
            // the stamp so the box never jumps when bytes arrive. When unstamped `(0, 0)`,
            // adopt the validated wire `original_size`.
            let file_size = meta.stamped_dims.unwrap_or(wire_orig);
            match decode_preview(&bytes, meta.max_side) {
                Ok(mut preview) => {
                    preview.file_size = file_size;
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
