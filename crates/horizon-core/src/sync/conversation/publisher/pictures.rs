//! `conversation-pictures-v1` identity-bound document dimension stamping and picture
//! request handling for [`super::ConversationPublisher`].
//!
//! # Model summary
//! Full state machine and limits live in [`crate::sync::conversation::pictures::probe`]
//! and `docs/review/trust-boundaries/sync-publisher.md`:
//! - **Identity, not path:** a picture identity is `(canonical_path, byte_len, modified)`
//!   captured from the same confined `open_resolved_asset` handle that probes or serves
//!   the file. A dimension stamp is a fact about that identity, never about a path alone.
//! - **Single state map:** every `(panel_id, AssetRef)` lives in one bounded LRU map
//!   (`Unprobed` when absent, `Probing`, `Found(identity, dims, roots_fp)`,
//!   `PermanentFailure(kind, identity, roots_fp)`, or
//!   `TemporaryFailure(kind, identity, roots_fp, attempts, retry_after)`). There is no
//!   separate pending set and no path-only carry-forward from previous documents.
//! - **Worker-thread identity re-check:** each time a worker document contains an image
//!   embed, `stamp_and_probe_document_embeds` runs on `horizon-sync-pub` (never the UI
//!   thread) and rate-bounds cheap metadata `stat` checks to
//!   `MAX_IDENTITY_RECHECKS_PER_DOCUMENT` (`64`) per document via a rotating per-panel
//!   cursor, with at most `MAX_INLINE_REPROBES_PER_DOCUMENT` (`8`) inline header-only
//!   re-probes on detected changes and async fallback on `horizon-sync-convo-pic`.
//! - **Published document rule & served-bytes agreement:** a published embed carries
//!   dimensions only for the current identity (or `(0, 0)` until probed). When the
//!   identity changes, the next published revision carries the new dimensions (or `(0, 0)`
//!   until probed, then a further revision) through `PanelConversationState`, the sole
//!   revision owner. When the home bytes server (`resolve_and_encode_picture`) serves a
//!   newer identity than the current stamp, `poll_picture_results` updates the map and
//!   commits a new revision ahead of the picture chunks in `ConversationPublisher::step`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{AssetRef, BlockBody, ConversationDocument, EmbedKind, Node};
use horizon_sync_protocol::{
    ConversationPictureCancel, ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload,
    conversation_picture_error_chunk, find_block_embed_by_index,
};

use super::ConversationPublisher;
use crate::panel::conversation::RepaintHook;
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::pictures::ConversationPictureService;

/// Synchronize image embeds in a new worker `doc` against the single identity-bound probe
/// state map, stamping verified current-identity dimensions and queuing probes for unprobed
/// or changed embeds.
///
/// Runs on `horizon-sync-pub` (never the UI thread). Returns `true` if at least one embed's
/// `(width, height)` changed in `doc`.
pub(super) fn stamp_and_probe_document_embeds(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    reg: &SyncPanelRegistration,
    doc: &mut Arc<ConversationDocument>,
    wake: Option<&RepaintHook>,
    now: Instant,
    next_wake: &mut Option<Instant>,
) -> bool {
    let assets = collect_unique_image_assets(doc);
    if assets.is_empty() {
        return false;
    }
    let roots = reg.conversation_assets.roots_for_document(doc);
    let target_dims = pictures.sync_document_embeds(panel_id, &assets, &roots, wake, now, next_wake);
    apply_target_dims_if_changed(doc, &target_dims)
}

/// Apply current `Found` dimensions (or `(0, 0)` if cleared/failed/unprobed) from the single
/// probe state map onto `doc` after an async probe or picture encode completes.
///
/// Returns `true` if at least one embed's `(width, height)` changed in `doc`.
pub(super) fn apply_probe_results_to_document(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    doc: &mut Arc<ConversationDocument>,
) -> bool {
    let assets = collect_unique_image_assets(doc);
    if assets.is_empty() {
        return false;
    }
    let mut target_dims = HashMap::with_capacity(assets.len());
    for asset in assets {
        let dims = pictures.cached_dimensions(panel_id, &asset).unwrap_or([0, 0]);
        target_dims.insert(asset, dims);
    }
    apply_target_dims_if_changed(doc, &target_dims)
}

/// Queue any eligible dimension probes or deferred `Found` re-checks (and fold pending
/// retry deadlines into `next_wake`) for image embeds in `doc`.
///
/// Returns `true` if an inline re-check changed at least one asset's stamped dimensions.
pub(super) fn schedule_document_embed_probes(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    reg: &SyncPanelRegistration,
    doc: &ConversationDocument,
    wake: Option<&RepaintHook>,
    now: Instant,
    next_wake: &mut Option<Instant>,
) -> bool {
    let assets = collect_unique_image_assets(doc);
    if assets.is_empty() {
        return false;
    }
    let roots = reg.conversation_assets.roots_for_document(doc);
    let roots_fp = crate::sync::conversation::pictures::roots_fingerprint_for_roots(&roots);
    let mut dims_changed = false;
    for asset in assets {
        if !pictures.needs_scheduled_check(panel_id, &asset, roots_fp) {
            continue;
        }
        let (changed, due) = pictures.ensure_dimension_probe(panel_id, &asset, &roots, wake, now);
        if changed {
            dims_changed = true;
        }
        if let Some(due) = due {
            *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
        }
    }
    dims_changed
}

fn collect_unique_image_assets(doc: &ConversationDocument) -> Vec<AssetRef> {
    let mut assets = Vec::new();
    let mut seen = HashSet::new();
    for block in &doc.blocks {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
            collect_image_assets_in_nodes(nodes, &mut assets, &mut seen);
        }
    }
    assets
}

fn collect_image_assets_in_nodes(nodes: &[Node], assets: &mut Vec<AssetRef>, seen: &mut HashSet<AssetRef>) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image && seen.insert(embed.asset.clone()) {
                    assets.push(embed.asset.clone());
                }
            }
            Node::Quote(children) => {
                collect_image_assets_in_nodes(children, assets, seen);
            }
            Node::List { items, .. } => {
                for item in items {
                    collect_image_assets_in_nodes(&item.nodes, assets, seen);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

fn doc_needs_dim_update(doc: &ConversationDocument, target_dims: &HashMap<AssetRef, [u32; 2]>) -> bool {
    for block in &doc.blocks {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body
            && nodes_need_dim_update(nodes, target_dims)
        {
            return true;
        }
    }
    false
}

fn nodes_need_dim_update(nodes: &[Node], target_dims: &HashMap<AssetRef, [u32; 2]>) -> bool {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image
                    && let Some(&dims) = target_dims.get(&embed.asset)
                    && [embed.width, embed.height] != dims
                {
                    return true;
                }
            }
            Node::Quote(children) => {
                if nodes_need_dim_update(children, target_dims) {
                    return true;
                }
            }
            Node::List { items, .. } => {
                for item in items {
                    if nodes_need_dim_update(&item.nodes, target_dims) {
                        return true;
                    }
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
    false
}

fn apply_target_dims_if_changed(
    doc: &mut Arc<ConversationDocument>,
    target_dims: &HashMap<AssetRef, [u32; 2]>,
) -> bool {
    if !doc_needs_dim_update(doc, target_dims) {
        return false;
    }
    let doc_mut = Arc::make_mut(doc);
    for block in &mut doc_mut.blocks {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &mut block.body {
            apply_target_dims(nodes, target_dims);
        }
    }
    true
}

fn apply_target_dims(nodes: &mut [Node], target_dims: &HashMap<AssetRef, [u32; 2]>) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image
                    && let Some(&dims) = target_dims.get(&embed.asset)
                {
                    embed.width = dims[0];
                    embed.height = dims[1];
                }
            }
            Node::Quote(children) => {
                apply_target_dims(children, target_dims);
            }
            Node::List { items, .. } => {
                for item in items {
                    apply_target_dims(&mut item.nodes, target_dims);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

impl ConversationPublisher {
    /// Handle an inbound `ConversationPictureRequest` for a subscribed panel.
    pub(crate) fn handle_picture_request(
        &mut self,
        node_id: &str,
        req: &ConversationPictureRequest,
        panels: &[&SyncPanelRegistration],
        wake: Option<RepaintHook>,
    ) -> Option<EnvelopePayload> {
        if req.node_id != node_id || req.subscriber_id == 0 {
            return None;
        }
        let err = |outcome| {
            Some(EnvelopePayload::ConversationPictureChunk(
                conversation_picture_error_chunk(
                    req.node_id.clone(),
                    req.panel_id.clone(),
                    req.request_id,
                    req.subscriber_id,
                    outcome,
                ),
            ))
        };

        let Some(state) = self.panels.get(&req.panel_id) else {
            return err(ConversationPictureOutcome::NotAllowed);
        };
        if !state.subscribers.contains_key(&req.subscriber_id) {
            return err(ConversationPictureOutcome::NotAllowed);
        }
        if state.stream_epoch != req.stream_epoch {
            return err(ConversationPictureOutcome::NotFound);
        }
        let doc = state
            .current_doc
            .as_ref()
            .filter(|d| d.revision == req.revision)
            .or_else(|| state.find_history(req.revision));
        let Some(doc) = doc else {
            return err(ConversationPictureOutcome::NotFound);
        };
        let Some(block) = doc.blocks.iter().find(|b| b.id.line() == req.block_id) else {
            return err(ConversationPictureOutcome::NotFound);
        };
        let Some(embed) = find_block_embed_by_index(block, req.embed_index) else {
            return err(ConversationPictureOutcome::NotFound);
        };
        if embed.kind != EmbedKind::Image {
            return err(ConversationPictureOutcome::NotAPicture);
        }
        let Some(reg) = panels.iter().find(|p| p.summary.panel_id == req.panel_id) else {
            return err(ConversationPictureOutcome::NotFound);
        };
        let roots = reg.conversation_assets.roots_for_document(doc);
        let asset = embed.asset.clone();

        self.pictures
            .submit_request(
                req.node_id.clone(),
                req.panel_id.clone(),
                req.request_id,
                req.subscriber_id,
                asset,
                roots,
                req.max_side,
                wake,
            )
            .map(EnvelopePayload::ConversationPictureChunk)
    }

    /// Handle an inbound `ConversationPictureCancel`.
    pub(crate) fn handle_picture_cancel(&mut self, node_id: &str, cancel: &ConversationPictureCancel) {
        if cancel.node_id == node_id {
            self.pictures.handle_cancel(cancel);
        }
    }

    /// Poll completed picture encode/probe jobs and update active documents through
    /// `PanelConversationState` so published stamps and served bytes agree.
    pub(super) fn poll_picture_results(
        &mut self,
        panels: &[&SyncPanelRegistration],
        wake: Option<&RepaintHook>,
        now: Instant,
        next_wake: &mut Option<Instant>,
    ) -> Vec<EnvelopePayload> {
        let (payloads, updated_panels) = self.pictures.poll(now);
        for pid in updated_panels {
            let Some(reg) = panels.iter().find(|p| p.summary.panel_id == pid) else {
                continue;
            };
            let Some(state) = self.panels.get_mut(&pid) else {
                continue;
            };
            state.record_enrichment(|doc| apply_probe_results_to_document(&mut self.pictures, &pid, doc));
            if let Some(doc) = state.current_doc.clone()
                && schedule_document_embed_probes(&mut self.pictures, &pid, reg, &doc, wake, now, next_wake)
            {
                state.record_enrichment(|doc| apply_probe_results_to_document(&mut self.pictures, &pid, doc));
            }
        }
        payloads
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs::{self, File};
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant, SystemTime};

    use horizon_conversation::{
        AgentKind, AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, Inline, InlineStyle, Node,
    };
    use horizon_sync_protocol::{
        CONVERSATION_PICTURE_MAX_SIDE, ConversationPictureFormat, ConversationPictureOutcome,
        ConversationPictureRequest, ConversationSubscribe, EnvelopePayload, PanelKind as SyncPanelKind,
    };
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use proptest::prelude::*;
    use tempfile::TempDir;

    use super::*;
    use crate::conversation_assets::{
        ConversationImageWorker, ImageLoadFailure, ImageLoadPhase, ImageWorkerPayload, MAX_CONVERSATION_ASSET_BYTES,
        PanelConversationAssetSource, panel_conversation_asset_roots,
    };
    use crate::panel::conversation::BuildOutcome;
    use crate::picture::MAX_PICTURE_SIDE;
    use crate::sync::conversation::pictures::{
        MAX_DIMENSION_PROBE_ATTEMPTS, MAX_PROBED_DIMENSIONS_PER_PANEL, MAX_PROBED_DIMENSIONS_TOTAL,
        PICTURE_WRITE_SETTLE_WINDOW, ProbeOutcome, TEST_MAX_IDENTITY_RECHECKS_PER_DOCUMENT,
        TestPermanentProbeFailure as PermanentProbeFailure, TestPictureEncodeCache, TestPictureEvent,
        TestPictureIdentity, TestPictureState, TestTemporaryProbeFailure as TemporaryProbeFailure,
        retry_backoff_interval, roots_fingerprint_for_roots, test_resolve_and_encode_picture,
    };
    use crate::sync::conversation::publisher::{
        CONVERSATION_MIN_UPDATE_INTERVAL, PanelConversationState, SubscriberSendState,
    };
    use crate::sync::conversation::receiver::{DeltaApplyOutcome, RemoteConversationState};
    use crate::{Panel, PanelContent, PanelId, PanelKind, Terminal, TerminalSpawnOptions, WorkspaceId};

    #[test]
    fn home_publisher_stamps_original_dimensions_into_conversation_document() {
        let dir = TempDir::new().expect("dir");
        fs::write(dir.path().join("chart.png"), make_png(640, 360)).expect("write");

        let mut reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, None);
        reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_path_buf()), Vec::new());

        let mut doc = Arc::new(ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(10),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: AssetRef::new("chart.png"),
                    width: 0,
                    height: 0,
                    fallback: "chart.png".into(),
                })]),
            }],
            status: None,
            revision: 1,
            agent_sent_files: Vec::new(),
            permission_prompt: None,
        });

        let mut pictures = ConversationPictureService::default();
        let now = Instant::now();
        let mut next_wake = None;
        // First pass queues probe, returns false because dimensions are not cached yet.
        assert!(!stamp_and_probe_document_embeds(
            &mut pictures,
            "p1",
            &reg,
            &mut doc,
            None,
            now,
            &mut next_wake,
        ));

        // Poll until probe finishes.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let (_, probed) = pictures.poll(now);
            if probed.iter().any(|p| p == "p1") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            pictures.cached_dimensions("p1", &AssetRef::new("chart.png")),
            Some([640, 360])
        );

        // Second pass stamps dimensions synchronously.
        assert!(stamp_and_probe_document_embeds(
            &mut pictures,
            "p1",
            &reg,
            &mut doc,
            None,
            now,
            &mut next_wake,
        ));
        let embed = find_block_embed_by_index(&doc.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (640, 360));
        let _ = (ConversationPictureFormat::Png, ConversationPictureRequest::default());
        pictures.reset();
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PictureVerdict {
        Allow,
        NotFound,
        NotAllowed,
        TooLarge,
        NotAPicture,
    }

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([30, 110, 200, 255])));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).expect("encode png");
        out.into_inner()
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        !crc
    }

    fn make_bomb_png(w: u32, h: u32) -> Vec<u8> {
        let mut png = make_png(16, 16);
        png[16..20].copy_from_slice(&w.to_be_bytes());
        png[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        png
    }

    fn make_panel(launch_cwd: Option<PathBuf>, attached: &[PathBuf], transient: bool) -> Panel {
        let terminal = Terminal::new_static(24, 80, 200, false, b"", false);
        let mut panel = Panel::from_content(
            PanelId(1),
            WorkspaceId(1),
            PanelKind::Claude,
            PanelContent::Terminal(terminal),
        );
        panel.launch_cwd = launch_cwd;
        panel.transient = transient;
        for file in attached {
            panel.record_attached_file(file.clone());
        }
        panel
    }

    fn doc_with_image(asset: AssetRef) -> ConversationDocument {
        ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(10),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset,
                    width: 0,
                    height: 0,
                    fallback: "pic".into(),
                })]),
            }],
            status: None,
            revision: 1,
            agent_sent_files: Vec::new(),
            permission_prompt: None,
        }
    }

    fn run_desktop_verdict(panel: &Panel, doc: &ConversationDocument, asset: &AssetRef) -> PictureVerdict {
        let roots = panel_conversation_asset_roots(panel, doc);
        let worker = ConversationImageWorker::new();
        let client = worker.client(None);
        let _cancel = client
            .submit(
                1,
                asset.clone(),
                roots,
                ImageLoadPhase::Decode {
                    max_side: CONVERSATION_PICTURE_MAX_SIDE,
                },
            )
            .expect("submit desktop image job");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(outcome) = client.try_recv() {
                return match outcome.result {
                    Ok(ImageWorkerPayload::Decoded { .. } | ImageWorkerPayload::Header { .. }) => PictureVerdict::Allow,
                    Err(ImageLoadFailure::Missing) => PictureVerdict::NotFound,
                    Err(ImageLoadFailure::Refused) => PictureVerdict::NotAllowed,
                    Err(ImageLoadFailure::TooLarge) => PictureVerdict::TooLarge,
                    Err(ImageLoadFailure::DecodeError) => PictureVerdict::NotAPicture,
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("desktop worker timed out for {}", asset.as_str());
    }

    fn run_home_server_verdict(
        panel: &Panel,
        doc: &ConversationDocument,
        decoy_file_working_dir: Option<PathBuf>,
    ) -> PictureVerdict {
        let mut reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, None);
        // Set `file_working_dir` intentionally to a decoy (such as `.` or another dir)
        // to prove conversation picture serving never falls back to `file_working_dir`.
        reg.file_working_dir = decoy_file_working_dir;
        reg.conversation_assets = PanelConversationAssetSource::from_panel(panel);

        let mut publisher = ConversationPublisher::default();
        let mut state = PanelConversationState::new(PanelId(1), AgentKind::Claude, 1);
        let stream_epoch = state.stream_epoch;
        state.current_doc = Some(Arc::new(doc.clone()));
        state.subscribers.insert(7, SubscriberSendState::default());
        publisher.panels.insert("p1".into(), state);

        let req = ConversationPictureRequest {
            node_id: "node-1".into(),
            panel_id: "p1".into(),
            request_id: 1,
            stream_epoch,
            revision: doc.revision,
            block_id: 10,
            embed_index: 0,
            max_side: CONVERSATION_PICTURE_MAX_SIDE,
            subscriber_id: 7,
        };

        let chunk = if let Some(EnvelopePayload::ConversationPictureChunk(chunk)) =
            publisher.handle_picture_request("node-1", &req, &[&reg], None)
        {
            chunk
        } else {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut found = None;
            while Instant::now() < deadline {
                let mut next_wake = None;
                if let Some(EnvelopePayload::ConversationPictureChunk(chunk)) = publisher
                    .poll_picture_results(&[&reg], None, Instant::now(), &mut next_wake)
                    .into_iter()
                    .find(|p| matches!(p, EnvelopePayload::ConversationPictureChunk(_)))
                {
                    found = Some(chunk);
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            found.expect("home picture server timed out")
        };

        publisher.reset();
        match ConversationPictureOutcome::try_from(chunk.outcome).expect("valid outcome") {
            ConversationPictureOutcome::Ok => PictureVerdict::Allow,
            ConversationPictureOutcome::NotFound => PictureVerdict::NotFound,
            ConversationPictureOutcome::NotAllowed => PictureVerdict::NotAllowed,
            ConversationPictureOutcome::TooLarge => PictureVerdict::TooLarge,
            ConversationPictureOutcome::NotAPicture => PictureVerdict::NotAPicture,
            other => panic!("unexpected home picture outcome: {other:?}"),
        }
    }

    struct ParityCase {
        name: &'static str,
        launch_cwd: Option<PathBuf>,
        attached: Vec<PathBuf>,
        transient: bool,
        decoy_file_working_dir: Option<PathBuf>,
        asset: String,
        expected: PictureVerdict,
    }

    impl ParityCase {
        fn new(
            name: &'static str,
            launch_cwd: Option<PathBuf>,
            decoy_file_working_dir: Option<PathBuf>,
            asset: impl Into<String>,
            expected: PictureVerdict,
        ) -> Self {
            Self {
                name,
                launch_cwd,
                attached: Vec::new(),
                transient: false,
                decoy_file_working_dir,
                asset: asset.into(),
                expected,
            }
        }
    }

    fn build_parity_cases(
        work_dir: &std::path::Path,
        outside_dir: &std::path::Path,
        inside_png: &std::path::Path,
        outside_png: &std::path::Path,
        attached_png: &std::path::Path,
    ) -> Vec<ParityCase> {
        let cwd = Some(work_dir.to_path_buf());
        let out_decoy = Some(outside_dir.to_path_buf());

        let mut attached_case = ParityCase::new(
            "attached_file_outside_cwd",
            cwd.clone(),
            cwd.clone(),
            attached_png.display().to_string(),
            PictureVerdict::Allow,
        );
        attached_case.attached.push(attached_png.to_path_buf());

        let mut transient_case = ParityCase::new(
            "transient_panel_disallows_all_local_roots",
            cwd.clone(),
            cwd.clone(),
            "chart.png",
            PictureVerdict::NotAllowed,
        );
        transient_case.attached.push(attached_png.to_path_buf());
        transient_case.transient = true;

        let mut cases = vec![
            ParityCase::new(
                "inside_root",
                cwd.clone(),
                cwd.clone(),
                "chart.png",
                PictureVerdict::Allow,
            ),
            ParityCase::new(
                "outside_root",
                cwd.clone(),
                out_decoy.clone(),
                outside_png.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            ParityCase::new(
                "traversal",
                cwd.clone(),
                cwd.clone(),
                "../outside/secret.png",
                PictureVerdict::NotAllowed,
            ),
            attached_case,
            ParityCase::new(
                "no_launch_directory_relative",
                None,
                cwd.clone(),
                "chart.png",
                PictureVerdict::NotAllowed,
            ),
            ParityCase::new(
                "no_launch_directory_absolute_with_dot_decoy",
                None,
                Some(PathBuf::from(".")),
                inside_png.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            ParityCase::new(
                "oversized_file",
                cwd.clone(),
                cwd.clone(),
                "huge.png",
                PictureVerdict::TooLarge,
            ),
            ParityCase::new(
                "oversized_dimensions",
                cwd.clone(),
                cwd.clone(),
                "bomb.png",
                PictureVerdict::TooLarge,
            ),
            ParityCase::new(
                "non_picture_type",
                cwd.clone(),
                cwd.clone(),
                "notes.png",
                PictureVerdict::NotAPicture,
            ),
            ParityCase::new(
                "missing_file",
                cwd.clone(),
                cwd.clone(),
                "missing.png",
                PictureVerdict::NotFound,
            ),
            transient_case,
        ];

        #[cfg(unix)]
        cases.push(ParityCase::new(
            "symlink_out",
            cwd,
            out_decoy,
            "escape.png",
            PictureVerdict::NotAllowed,
        ));

        cases
    }

    #[test]
    fn desktop_and_home_picture_resolver_parity_table() {
        let tmp = TempDir::new().expect("tempdir");
        let work_dir = tmp.path().join("work");
        let outside_dir = tmp.path().join("outside");
        let attached_dir = tmp.path().join("attached");
        for dir in [&work_dir, &outside_dir, &attached_dir] {
            fs::create_dir_all(dir).expect("mkdir");
        }

        let inside_png = work_dir.join("chart.png");
        fs::write(&inside_png, make_png(32, 24)).expect("write inside");
        let outside_png = outside_dir.join("secret.png");
        fs::write(&outside_png, make_png(16, 16)).expect("write outside");
        let attached_png = attached_dir.join("pasted.png");
        fs::write(&attached_png, make_png(24, 24)).expect("write attached");
        let huge_png = work_dir.join("huge.png");
        File::create(&huge_png)
            .expect("create huge")
            .set_len(MAX_CONVERSATION_ASSET_BYTES + 1)
            .expect("set_len huge");
        fs::write(work_dir.join("bomb.png"), make_bomb_png(MAX_PICTURE_SIDE + 1, 16)).expect("write bomb");
        fs::write(work_dir.join("notes.png"), b"plain text pretending to be png").expect("write text");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside_png, work_dir.join("escape.png")).expect("symlink");

        let cases = build_parity_cases(&work_dir, &outside_dir, &inside_png, &outside_png, &attached_png);
        for case in cases {
            let panel = make_panel(case.launch_cwd, &case.attached, case.transient);
            let asset = AssetRef::new(case.asset);
            let doc = doc_with_image(asset.clone());
            let desktop = run_desktop_verdict(&panel, &doc, &asset);
            let home = run_home_server_verdict(&panel, &doc, case.decoy_file_working_dir);
            assert_eq!(
                desktop, case.expected,
                "case `{}`: desktop verdict did not match expected",
                case.name
            );
            assert_eq!(
                home, desktop,
                "case `{}`: home server verdict differed from desktop verdict",
                case.name
            );
        }
    }

    const TEST_NODE_ID: &str = "node-home";

    fn image_block(id: u64, asset: &str) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new(asset),
                width: 0,
                height: 0,
                fallback: asset.into(),
            })]),
        }
    }

    fn text_block(id: u64, text: &str) -> Block {
        Block {
            id: BlockId::new(id),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: text.to_owned(),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        }
    }

    fn doc_with_blocks(revision: u64, blocks: Vec<Block>) -> Arc<ConversationDocument> {
        Arc::new(ConversationDocument {
            has_conversation_form: true,
            blocks,
            status: None,
            revision,
            agent_sent_files: Vec::new(),
            permission_prompt: None,
        })
    }

    #[cfg(unix)]
    fn make_live_term(dir: &std::path::Path) -> Terminal {
        Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "stty -echo raw; exec cat".into()],
            cwd: Some(dir.to_path_buf()),
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 200,
            window_id: 1,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("spawn test terminal")
    }

    fn make_reg(dir: &std::path::Path, term: &Terminal) -> SyncPanelRegistration {
        let mut reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, Some(term.sync_handle()));
        reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.to_path_buf()), Vec::new());
        reg
    }

    fn subscribe_panel(
        publisher: &mut ConversationPublisher,
        reg: &SyncPanelRegistration,
        subscriber_id: u64,
        stream_epoch: u64,
        last_revision: u64,
    ) {
        let out = publisher.handle_subscribe(
            TEST_NODE_ID,
            &ConversationSubscribe {
                node_id: TEST_NODE_ID.into(),
                panel_id: "p1".into(),
                last_revision,
                subscriber_id,
                stream_epoch,
            },
            &[reg],
        );
        assert!(out.is_empty(), "subscribe should not emit immediate fallback: {out:?}");
        if let Some(state) = publisher.panels.get_mut("p1")
            && let Some(term) = &reg.terminal
        {
            // Keep the test deterministic by suppressing automatic PTY worker builds;
            // tests inject worker outputs directly onto `state.reply_tx`.
            state.last_submitted_gen = Some(term.output_wake.generation());
        }
    }

    fn push_worker_doc(publisher: &mut ConversationPublisher, request_seq: u64, doc: Arc<ConversationDocument>) {
        let state = publisher.panels.get_mut("p1").expect("subscribed panel");
        state
            .reply_tx
            .send(BuildOutcome {
                request_seq,
                document: doc,
                model_info: None,
                changed: true,
            })
            .expect("send worker outcome");
    }

    fn apply_for_subscriber(
        payloads: &[EnvelopePayload],
        subscriber_id: u64,
        rx: &mut RemoteConversationState,
    ) -> usize {
        let mut applied = 0;
        for payload in payloads {
            match payload {
                EnvelopePayload::ConversationFull(msg) if msg.subscriber_id == subscriber_id => {
                    assert!(
                        rx.apply_full(msg.clone()).expect("apply full"),
                        "expected full to commit"
                    );
                    applied += 1;
                }
                EnvelopePayload::ConversationDelta(msg) if msg.subscriber_id == subscriber_id => {
                    assert_eq!(
                        rx.apply_delta(msg.clone()).expect("apply delta"),
                        DeltaApplyOutcome::Applied,
                        "expected delta to apply cleanly"
                    );
                    applied += 1;
                }
                EnvelopePayload::ConversationFallback(msg) if msg.subscriber_id == subscriber_id => {
                    panic!("unexpected fallback for subscriber {subscriber_id}: {msg:?}");
                }
                _ => {}
            }
        }
        applied
    }

    fn wait_for_wakes(wakes: &AtomicUsize, target: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if wakes.load(Ordering::Acquire) >= target {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!(
            "timed out waiting for {target} probe wake(s), saw {}",
            wakes.load(Ordering::Acquire)
        );
    }

    fn home_current_doc(publisher: &ConversationPublisher) -> Arc<ConversationDocument> {
        publisher
            .panels
            .get("p1")
            .and_then(|st| st.current_doc.clone())
            .expect("home current_doc")
    }

    #[cfg(unix)]
    #[test]
    fn probe_between_worker_outputs_keeps_epoch_and_monotonic_revisions() {
        let dir = TempDir::new().expect("dir");
        fs::write(dir.path().join("chart.png"), make_png(640, 360)).expect("write");

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx1 = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);

        // 1. Worker emits source rev 1 with unprobed image embed (0x0).
        let worker_rev1 = doc_with_blocks(1, vec![image_block(10, "chart.png")]);
        push_worker_doc(&mut publisher, 1, Arc::clone(&worker_rev1));
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(matches!(
            out1.as_slice(),
            [EnvelopePayload::ConversationFull(f)] if f.revision == 1 && f.subscriber_id == 7
        ));
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx1), 1);
        let epoch = rx1.stream_epoch();
        assert_ne!(epoch, 0);
        assert_eq!(rx1.document().as_deref(), Some(home_current_doc(&publisher).as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        // 2. Probe finishes: publisher allocates rev 2 on the same epoch and sends a delta.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(matches!(
            out2.as_slice(),
            [EnvelopePayload::ConversationDelta(d)]
                if d.stream_epoch == epoch && d.base_revision == 1 && d.revision == 2 && d.subscriber_id == 7
        ));
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx1), 1);
        let home_rev2 = home_current_doc(&publisher);
        assert_eq!(home_rev2.revision, 2);
        let embed2 = find_block_embed_by_index(&home_rev2.blocks[0], 0).expect("embed");
        assert_eq!((embed2.width, embed2.height), (640, 360));
        assert_eq!(rx1.document().as_deref(), Some(home_rev2.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        // 3. Unchanged worker output still at source rev 1: must NOT rotate epoch or overwrite rev 2.
        push_worker_doc(&mut publisher, 2, Arc::clone(&worker_rev1));
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_same, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out_same.is_empty(), "unchanged worker output must emit nothing");
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));
        assert_eq!(home_current_doc(&publisher).as_ref(), home_rev2.as_ref());
        assert_eq!(rx1.document().as_deref(), Some(home_rev2.as_ref()));

        // 4. Next worker output at source rev 2 (new text block + raw 0x0 image embed):
        //    publisher stamps cached dims and allocates published rev 3 (no collision with rev 2).
        let worker_rev2 = doc_with_blocks(2, vec![image_block(10, "chart.png"), text_block(20, "done")]);
        push_worker_doc(&mut publisher, 3, worker_rev2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(matches!(
            out3.as_slice(),
            [EnvelopePayload::ConversationDelta(d)]
                if d.stream_epoch == epoch && d.base_revision == 2 && d.revision == 3 && d.subscriber_id == 7
        ));
        assert_eq!(apply_for_subscriber(&out3, 7, &mut rx1), 1);
        let home_rev3 = home_current_doc(&publisher);
        assert_eq!(home_rev3.revision, 3);
        let embed3 = find_block_embed_by_index(&home_rev3.blocks[0], 0).expect("embed");
        assert_eq!((embed3.width, embed3.height), (640, 360));
        assert_eq!(rx1.document().as_deref(), Some(home_rev3.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        // 5. Full path for a fresh subscriber receives rev 3 with stamped dims on the same epoch.
        subscribe_panel(&mut publisher, &reg, 8, 0, 0);
        let mut rx2 = RemoteConversationState::new();
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_full, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(matches!(
            out_full.as_slice(),
            [EnvelopePayload::ConversationFull(f)]
                if f.stream_epoch == epoch && f.revision == 3 && f.subscriber_id == 8
        ));
        assert_eq!(apply_for_subscriber(&out_full, 8, &mut rx2), 1);
        assert_eq!(rx2.document().as_deref(), Some(home_rev3.as_ref()));
        assert_eq!(rx2.stream_epoch(), epoch);

        // 6. History retains distinct immutable documents for rev 1, 2, 3 and resolves picture requests for each.
        assert_stamped_history_and_picture_requests(&mut publisher, &reg, epoch);

        publisher.reset();
    }

    #[cfg(unix)]
    fn assert_stamped_history_and_picture_requests(
        publisher: &mut ConversationPublisher,
        reg: &SyncPanelRegistration,
        epoch: u64,
    ) {
        let state = publisher.panels.get("p1").expect("state");
        assert_eq!(state.history.len(), 3);
        let h1 = state.find_history(1).expect("rev 1 in history");
        let h2 = state.find_history(2).expect("rev 2 in history");
        let h3 = state.find_history(3).expect("rev 3 in history");
        let e1 = find_block_embed_by_index(&h1.blocks[0], 0).expect("e1");
        let e2 = find_block_embed_by_index(&h2.blocks[0], 0).expect("e2");
        let e3 = find_block_embed_by_index(&h3.blocks[0], 0).expect("e3");
        assert_eq!((e1.width, e1.height), (0, 0));
        assert_eq!((e2.width, e2.height), (640, 360));
        assert_eq!((e3.width, e3.height), (640, 360));
        assert_eq!(h2.blocks.len(), 1);
        assert_eq!(h3.blocks.len(), 2);

        for rev in [1u64, 2, 3] {
            let req = ConversationPictureRequest {
                node_id: TEST_NODE_ID.into(),
                panel_id: "p1".into(),
                request_id: rev,
                stream_epoch: epoch,
                revision: rev,
                block_id: 10,
                embed_index: 0,
                max_side: CONVERSATION_PICTURE_MAX_SIDE,
                subscriber_id: 7,
            };
            assert!(
                publisher
                    .handle_picture_request(TEST_NODE_ID, &req, &[reg], None)
                    .is_none(),
                "picture request for rev {rev} should be accepted by worker"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn probe_without_later_worker_output_still_reaches_subscribers() {
        let dir = TempDir::new().expect("dir");
        fs::write(dir.path().join("solo.png"), make_png(480, 270)).expect("write");

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, "solo.png")]));

        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();
        assert_eq!(rx.document().as_deref(), Some(home_current_doc(&publisher).as_ref()));

        // Agent stays completely idle; no further worker output arrives.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(matches!(
            out2.as_slice(),
            [EnvelopePayload::ConversationDelta(d)]
                if d.stream_epoch == epoch && d.base_revision == 1 && d.revision == 2 && d.subscriber_id == 7
        ));
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let home_doc = home_current_doc(&publisher);
        let embed = find_block_embed_by_index(&home_doc.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (480, 270));
        assert_eq!(rx.document().as_deref(), Some(home_doc.as_ref()));
        assert_eq!(rx.stream_epoch(), epoch);

        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_idle, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out_idle.is_empty());

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn two_probes_completing_in_one_step_coalesce_into_one_revision() {
        let dir = TempDir::new().expect("dir");
        fs::write(dir.path().join("first.png"), make_png(320, 240)).expect("write first");
        fs::write(dir.path().join("second.png"), make_png(800, 600)).expect("write second");

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "first.png"), image_block(20, "second.png")]),
        );

        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();
        assert_eq!(rx.document().as_deref(), Some(home_current_doc(&publisher).as_ref()));

        // Wait until both probes have finished and queued their results before stepping once.
        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(matches!(
            out2.as_slice(),
            [EnvelopePayload::ConversationDelta(d)]
                if d.stream_epoch == epoch && d.base_revision == 1 && d.revision == 2 && d.subscriber_id == 7
        ));
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);

        let home_doc = home_current_doc(&publisher);
        assert_eq!(home_doc.revision, 2);
        let e1 = find_block_embed_by_index(&home_doc.blocks[0], 0).expect("e1");
        let e2 = find_block_embed_by_index(&home_doc.blocks[1], 0).expect("e2");
        assert_eq!((e1.width, e1.height), (320, 240));
        assert_eq!((e2.width, e2.height), (800, 600));
        assert_eq!(rx.document().as_deref(), Some(home_doc.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn reconnect_resume_before_and_after_dimension_stamp_via_delta_and_full() {
        let dir = TempDir::new().expect("dir");
        fs::write(dir.path().join("chart.png"), make_png(640, 360)).expect("write");

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx_before = RemoteConversationState::new();
        let mut rx_after = RemoteConversationState::new();
        let mut rx_at_stamp = RemoteConversationState::new();
        let mut now = Instant::now();

        // Subscriber 10 receives rev 1 (before stamp), then disconnects.
        subscribe_panel(&mut publisher, &reg, 10, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "chart.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 10, &mut rx_before), 1);
        let epoch = rx_before.stream_epoch();
        assert_eq!(rx_before.last_revision(), 1);
        assert_eq!(
            rx_before.document().as_deref(),
            Some(home_current_doc(&publisher).as_ref())
        );

        // Probe completes -> rev 2 (stamped). Subscribers 11 and 12 join at rev 2.
        wait_for_wakes(&wakes, 1);
        subscribe_panel(&mut publisher, &reg, 11, 0, 0);
        subscribe_panel(&mut publisher, &reg, 12, 0, 0);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 11, &mut rx_after), 1);
        assert_eq!(apply_for_subscriber(&out2, 12, &mut rx_at_stamp), 1);
        assert_eq!(rx_after.last_revision(), 2);
        assert_eq!(rx_at_stamp.last_revision(), 2);
        assert_eq!(
            rx_after.document().as_deref(),
            Some(home_current_doc(&publisher).as_ref())
        );

        // Subscriber 12 reconnects at rev 2 while home is still at rev 2: no-op, same epoch, equal docs.
        subscribe_panel(&mut publisher, &reg, 12, epoch, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_noop, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(
            !out_noop.iter().any(|p| matches!(
                p,
                EnvelopePayload::ConversationFull(f) if f.subscriber_id == 12
            ) || matches!(
                p,
                EnvelopePayload::ConversationDelta(d) if d.subscriber_id == 12
            )),
            "resuming at current stamped revision must emit nothing"
        );
        assert_eq!(
            rx_at_stamp.document().as_deref(),
            Some(home_current_doc(&publisher).as_ref())
        );

        // Worker emits source rev 2 -> home publishes rev 3 (stamped dims + new text block).
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(2, vec![image_block(10, "chart.png"), text_block(20, "after stamp")]),
        );
        // Reconnect subscriber 10 from before stamp (rev 1) and subscriber 11 from after stamp (rev 2),
        // plus subscriber 13 requesting a full document (last_revision = 0).
        subscribe_panel(&mut publisher, &reg, 10, epoch, 1);
        subscribe_panel(&mut publisher, &reg, 11, epoch, 2);
        subscribe_panel(&mut publisher, &reg, 13, 0, 0);
        let mut rx_full = RemoteConversationState::new();

        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out3.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationDelta(d)
                if d.subscriber_id == 10 && d.stream_epoch == epoch && d.base_revision == 1 && d.revision == 3
        )));
        assert!(out3.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationDelta(d)
                if d.subscriber_id == 11 && d.stream_epoch == epoch && d.base_revision == 2 && d.revision == 3
        )));
        assert!(out3.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationFull(f)
                if f.subscriber_id == 13 && f.stream_epoch == epoch && f.revision == 3
        )));

        assert_eq!(apply_for_subscriber(&out3, 10, &mut rx_before), 1);
        assert_eq!(apply_for_subscriber(&out3, 11, &mut rx_after), 1);
        assert_eq!(apply_for_subscriber(&out3, 13, &mut rx_full), 1);

        let home_rev3 = home_current_doc(&publisher);
        assert_eq!(home_rev3.revision, 3);
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));
        for rx in [&rx_before, &rx_after, &rx_full] {
            assert_eq!(rx.stream_epoch(), epoch);
            assert_eq!(rx.document().as_deref(), Some(home_rev3.as_ref()));
        }

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn probe_retries_when_missing_file_appears_later_and_stamps_next_revision() {
        let dir = TempDir::new().expect("dir");
        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, "late.png")]));

        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();
        assert_eq!(publisher.pictures.probe_submissions(), 1);

        // First probe fails with NotFound and schedules retry backoff.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_fail, next_wake_1) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out_fail.is_empty());
        assert_eq!(
            publisher
                .pictures
                .cached_probe_outcome("p1", &AssetRef::new("late.png")),
            Some(ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::NotFound,
                file_identity: None,
            })
        );
        let due1 = next_wake_1.expect("missing file must schedule backoff wake");
        assert_eq!(due1, now + retry_backoff_interval(1));

        // Before the backoff deadline, no retry is queued.
        let before_due1 = due1.checked_sub(Duration::from_millis(1)).expect("before due1");
        let (_, wake_early) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, before_due1);
        assert_eq!(wake_early, Some(due1));
        assert_eq!(publisher.pictures.probe_submissions(), 1);

        // File appears on disk; stepping to `due1` queues retry probe.
        fs::write(dir.path().join("late.png"), make_png(512, 288)).expect("write late");
        now = due1;
        let (out_retry, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out_retry.is_empty());
        assert_eq!(publisher.pictures.probe_submissions(), 2);

        // Retry succeeds and stamps rev 2 through the single revision owner.
        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, wake_done) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(wake_done.is_none());
        assert!(matches!(
            out2.as_slice(),
            [EnvelopePayload::ConversationDelta(d)]
                if d.stream_epoch == epoch && d.base_revision == 1 && d.revision == 2 && d.subscriber_id == 7
        ));
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let home_doc = home_current_doc(&publisher);
        assert_eq!(home_doc.revision, 2);
        let embed = find_block_embed_by_index(&home_doc.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (512, 288));
        assert_eq!(rx.document().as_deref(), Some(home_doc.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn probe_retries_when_partial_file_grows_to_complete_image() {
        let dir = TempDir::new().expect("dir");
        let full_png = make_png(400, 300);
        let path = dir.path().join("growing.png");
        fs::write(&path, &full_png[..12]).expect("write partial");

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "growing.png")]),
        );

        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();
        assert_eq!(publisher.pictures.probe_submissions(), 1);

        // Attempt 1 sees partial 12-byte PNG.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (_, next_wake_1) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        let due1 = next_wake_1.expect("partial file must schedule retry");
        assert!(matches!(
            publisher
                .pictures
                .cached_probe_outcome("p1", &AssetRef::new("growing.png")),
            Some(ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::PartialOrUnreadable,
                file_identity: Some(id),
            }) if id.byte_len == 12
        ));

        // Attempt 2 while file is still unchanged at 12 bytes backs off further.
        now = due1;
        let _ = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(publisher.pictures.probe_submissions(), 2);
        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (_, next_wake_2) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        let due2 = next_wake_2.expect("still-partial file must schedule second retry");
        assert_eq!(due2, now + retry_backoff_interval(2));

        // Agent finishes writing the full PNG; attempt 3 succeeds and stamps rev 2.
        fs::write(&path, &full_png).expect("write full");
        now = due2;
        let _ = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(publisher.pictures.probe_submissions(), 3);
        wait_for_wakes(&wakes, 3);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, wake_done) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(wake_done.is_none());
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let home_doc = home_current_doc(&publisher);
        assert_eq!(home_doc.revision, 2);
        let embed = find_block_embed_by_index(&home_doc.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (400, 300));
        assert_eq!(rx.document().as_deref(), Some(home_doc.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn probe_retries_immediately_when_attached_file_catalog_publishes() {
        let tmp = TempDir::new().expect("tmp");
        let work_dir = tmp.path().join("work");
        let attached_dir = tmp.path().join("attached");
        fs::create_dir_all(&work_dir).expect("mkdir work");
        fs::create_dir_all(&attached_dir).expect("mkdir attached");
        let attached_png = attached_dir.join("pasted.png");
        fs::write(&attached_png, make_png(320, 180)).expect("write attached");
        let asset_str = attached_png.display().to_string();

        let term = make_live_term(&work_dir);
        let mut reg = make_reg(&work_dir, &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, &asset_str)]));

        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();
        assert_eq!(publisher.pictures.probe_submissions(), 1);

        // First probe returns NotAllowedYet with no timer polling while roots are unchanged.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_refused, wake_refused) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out_refused.is_empty());
        assert!(wake_refused.is_none());
        assert_eq!(
            publisher
                .pictures
                .cached_probe_outcome("p1", &AssetRef::new(&asset_str)),
            Some(ProbeOutcome::Temporary {
                kind: TemporaryProbeFailure::NotAllowedYet,
                file_identity: None,
            })
        );

        // Stepping time forward without a catalog change must not retry.
        now += Duration::from_secs(120);
        let (_, wake_later) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(wake_later.is_none());
        assert_eq!(publisher.pictures.probe_submissions(), 1);

        // Catalog republishes with the attached file: retry runs immediately.
        reg.conversation_assets.attached_files.push(attached_png);
        let _ = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(publisher.pictures.probe_submissions(), 2);

        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, wake_done) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(wake_done.is_none());
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let home_doc = home_current_doc(&publisher);
        assert_eq!(home_doc.revision, 2);
        let embed = find_block_embed_by_index(&home_doc.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (320, 180));
        assert_eq!(rx.document().as_deref(), Some(home_doc.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn probe_does_not_retry_permanent_failures() {
        let dir = TempDir::new().expect("dir");
        let notes_path = dir.path().join("notes.png");
        let bomb_path = dir.path().join("bomb.png");
        fs::write(&notes_path, b"plain text pretending to be png").expect("write text");
        fs::write(&bomb_path, make_bomb_png(MAX_PICTURE_SIDE + 1, 16)).expect("write bomb");
        bump_mtime(&notes_path, 0);
        bump_mtime(&bomb_path, 0);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "notes.png"), image_block(20, "bomb.png")]),
        );

        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        assert_eq!(publisher.pictures.probe_submissions(), 2);

        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_fail, wake_fail) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out_fail.is_empty());
        assert!(wake_fail.is_none());
        assert!(matches!(
            publisher
                .pictures
                .cached_probe_outcome("p1", &AssetRef::new("notes.png")),
            Some(ProbeOutcome::Permanent {
                kind: PermanentProbeFailure::NotAnImage,
                file_identity: Some(_),
                settled: true,
            })
        ));
        assert!(matches!(
            publisher
                .pictures
                .cached_probe_outcome("p1", &AssetRef::new("bomb.png")),
            Some(ProbeOutcome::Permanent {
                kind: PermanentProbeFailure::TooLarge,
                file_identity: Some(_),
                settled: true,
            })
        ));

        // Advancing time, changing roots, and publishing a new document must not retry permanent
        // failures while the underlying file identities are unchanged.
        now += Duration::from_secs(300);
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(
                2,
                vec![
                    image_block(10, "notes.png"),
                    image_block(20, "bomb.png"),
                    text_block(30, "more text"),
                ],
            ),
        );
        let (_, wake_later) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(wake_later.is_none());
        assert_eq!(publisher.pictures.probe_submissions(), 2);

        // Overwriting `notes.png` with a valid PNG changes its file identity and recovers its stamp.
        let notes_path = dir.path().join("notes.png");
        fs::write(&notes_path, make_png(320, 200)).expect("overwrite notes with valid png");
        bump_mtime(&notes_path, 5);
        push_worker_doc(
            &mut publisher,
            3,
            doc_with_blocks(
                3,
                vec![
                    image_block(10, "notes.png"),
                    image_block(20, "bomb.png"),
                    text_block(30, "after overwrite"),
                ],
            ),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let _ = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        let recovered = home_current_doc(&publisher);
        let notes_embed = find_block_embed_by_index(&recovered.blocks[0], 0).expect("notes embed");
        assert_eq!((notes_embed.width, notes_embed.height), (320, 200));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn probe_stops_retrying_missing_file_at_retry_cap() {
        let dir = TempDir::new().expect("dir");
        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "never_appears.png")]),
        );

        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        assert_eq!(publisher.pictures.probe_submissions(), 1);

        for attempt in 1..MAX_DIMENSION_PROBE_ATTEMPTS {
            wait_for_wakes(&wakes, usize::from(attempt));
            now += CONVERSATION_MIN_UPDATE_INTERVAL;
            let (_, wake) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
            let due = wake.expect("retry before cap must schedule next wake");
            assert_eq!(due, now + retry_backoff_interval(attempt));
            now = due;
            let _ = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
            assert_eq!(publisher.pictures.probe_submissions(), u64::from(attempt) + 1);
        }

        // Wait for final attempt to fail; cap is now reached and no further wake is scheduled.
        wait_for_wakes(&wakes, usize::from(MAX_DIMENSION_PROBE_ATTEMPTS));
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (_, wake_capped) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(wake_capped.is_none());

        now += Duration::from_secs(600);
        let (_, wake_far_future) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(wake_far_future.is_none());
        assert_eq!(
            publisher.pictures.probe_submissions(),
            u64::from(MAX_DIMENSION_PROBE_ATTEMPTS)
        );

        publisher.reset();
    }

    fn bump_mtime(path: &std::path::Path, offset_secs: u64) {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open for set_modified");
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + offset_secs))
            .expect("set_modified");
    }

    fn pad_png_to_len(png: &[u8], target_len: usize) -> Vec<u8> {
        assert!(png.len() >= 12, "valid png must contain IEND");
        assert!(
            target_len >= png.len() + 12,
            "target_len {target_len} must leave room for tEXt chunk overhead over {}",
            png.len()
        );
        let payload_len = target_len - png.len() - 12;
        let iend_pos = png.len() - 12;
        let mut out = Vec::with_capacity(target_len);
        out.extend_from_slice(&png[..iend_pos]);
        let chunk_len = u32::try_from(payload_len).expect("payload fits u32");
        out.extend_from_slice(&chunk_len.to_be_bytes());
        let chunk_start = out.len();
        out.extend_from_slice(b"tEXt");
        out.resize(out.len() + payload_len, b'a');
        let crc = crc32(&out[chunk_start..]);
        out.extend_from_slice(&crc.to_be_bytes());
        out.extend_from_slice(&png[iend_pos..]);
        assert_eq!(out.len(), target_len);
        out
    }

    fn found_outcome_for_test(name: &str, dims: [u32; 2]) -> ProbeOutcome {
        ProbeOutcome::Found {
            dims,
            file_identity: TestPictureIdentity {
                canonical_path: PathBuf::from(format!("/home/demo/tide-pool/{name}")),
                byte_len: u64::from(dims[0]) * u64::from(dims[1]),
                modified: None,
            },
        }
    }

    fn doc_embed_dims_map(doc: &ConversationDocument) -> HashMap<AssetRef, [u32; 2]> {
        let mut out = HashMap::new();
        for block in &doc.blocks {
            if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
                for node in nodes {
                    if let Node::Embed(embed) = node
                        && embed.kind == EmbedKind::Image
                    {
                        out.insert(embed.asset.clone(), [embed.width, embed.height]);
                    }
                }
            }
        }
        out
    }

    fn evict_panel_probe_cache(publisher: &mut ConversationPublisher, panel_id: &str, now: Instant) {
        for idx in 0..(MAX_PROBED_DIMENSIONS_PER_PANEL + 16) {
            let name = format!("evict-{idx}.png");
            publisher.pictures.record_probe_outcome_for_test(
                panel_id,
                AssetRef::new(&name),
                found_outcome_for_test(&name, [16, 16]),
                1,
                now,
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn overwrite_at_same_path_updates_stamp_without_eviction_or_block_drop() {
        let dir = TempDir::new().expect("dir");
        let plot_path = dir.path().join("plot.png");
        fs::write(&plot_path, make_png(800, 600)).expect("write v1");
        bump_mtime(&plot_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, "plot.png")]));
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        // Initial probe stamps 800x600 at rev 2.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let rev2 = home_current_doc(&publisher);
        assert_eq!(rev2.revision, 2);
        let e2 = find_block_embed_by_index(&rev2.blocks[0], 0).expect("e2");
        assert_eq!((e2.width, e2.height), (800, 600));

        // Overwrite `plot.png` at the SAME path WITHOUT evicting anything and WITH block 10
        // still present in the previous document.
        fs::write(&plot_path, make_png(1200, 400)).expect("overwrite v2");
        bump_mtime(&plot_path, 2);
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(2, vec![image_block(10, "plot.png"), text_block(20, "replotted")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out3, 7, &mut rx), 1);

        // The very next published revision (rev 3) has the new 1200x400 size on the same epoch.
        let rev3 = home_current_doc(&publisher);
        assert_eq!(rev3.revision, 3);
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));
        let e3 = find_block_embed_by_index(&rev3.blocks[0], 0).expect("e3");
        assert_eq!((e3.width, e3.height), (1200, 400));
        assert_eq!(rx.document().as_deref(), Some(rev3.as_ref()));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn overwrite_same_byte_length_new_mtime_updates_stamp() {
        let dir = TempDir::new().expect("dir");
        let plot_path = dir.path().join("same_len.png");
        let raw_a = make_png(800, 600);
        let raw_b = make_png(1200, 400);
        let target_len = raw_a.len().max(raw_b.len()) + 32;
        let png_a = pad_png_to_len(&raw_a, target_len);
        let png_b = pad_png_to_len(&raw_b, target_len);
        assert_eq!(png_a.len(), png_b.len());

        fs::write(&plot_path, &png_a).expect("write a");
        bump_mtime(&plot_path, 10);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "same_len.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        assert_eq!(home_current_doc(&publisher).revision, 2);

        // Overwrite with exact same byte length but new modification time and new dimensions.
        fs::write(&plot_path, &png_b).expect("write b");
        bump_mtime(&plot_path, 20);
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(2, vec![image_block(10, "same_len.png"), text_block(20, "v2")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out3, 7, &mut rx), 1);

        let rev3 = home_current_doc(&publisher);
        assert_eq!(rev3.revision, 3);
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));
        let e3 = find_block_embed_by_index(&rev3.blocks[0], 0).expect("e3");
        assert_eq!((e3.width, e3.height), (1200, 400));
        assert_eq!(rx.document().as_deref(), Some(rev3.as_ref()));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn rewrite_same_bytes_new_mtime_has_no_visible_flip_and_at_most_one_revision() {
        let dir = TempDir::new().expect("dir");
        let plot_path = dir.path().join("same_bytes.png");
        let bytes = make_png(800, 600);
        fs::write(&plot_path, &bytes).expect("write v1");
        bump_mtime(&plot_path, 100);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "same_bytes.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        assert_eq!(home_current_doc(&publisher).revision, 2);

        // Rewrite exact same bytes with a newer modification time (identity changes, dims equal).
        fs::write(&plot_path, &bytes).expect("rewrite same bytes");
        bump_mtime(&plot_path, 200);
        let subs_before = publisher.pictures.probe_submissions();
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(2, vec![image_block(10, "same_bytes.png"), text_block(20, "reprinted")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out3, 7, &mut rx), 1);

        // At most one revision (rev 3 for the worker doc), no visible flip to 0x0, no async follow-up.
        let rev3 = home_current_doc(&publisher);
        assert_eq!(rev3.revision, 3);
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));
        assert_eq!(publisher.pictures.probe_submissions(), subs_before);
        let e3 = find_block_embed_by_index(&rev3.blocks[0], 0).expect("e3");
        assert_eq!((e3.width, e3.height), (800, 600));
        assert_eq!(rx.document().as_deref(), Some(rev3.as_ref()));

        // Subsequent idle step emits nothing.
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_idle, wake_idle) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(out_idle.is_empty());
        assert!(wake_idle.is_none());
        assert_eq!(home_current_doc(&publisher).revision, 3);

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn served_bytes_newer_identity_emits_new_revision_ahead_of_picture_chunks() {
        let dir = TempDir::new().expect("dir");
        let plot_path = dir.path().join("plot.png");
        fs::write(&plot_path, make_png(800, 600)).expect("write v1");
        bump_mtime(&plot_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, "plot.png")]));
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        // Probe completes -> rev 2 stamped 800x600.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        assert_eq!(home_current_doc(&publisher).revision, 2);

        // Overwrite `plot.png` on disk to 1200x400 WITHOUT any new worker document.
        fs::write(&plot_path, make_png(1200, 400)).expect("overwrite v2");
        bump_mtime(&plot_path, 2);

        // Away device requests picture bytes for rev 2.
        let req = ConversationPictureRequest {
            node_id: TEST_NODE_ID.into(),
            panel_id: "p1".into(),
            request_id: 55,
            stream_epoch: epoch,
            revision: 2,
            block_id: 10,
            embed_index: 0,
            max_side: CONVERSATION_PICTURE_MAX_SIDE,
            subscriber_id: 7,
        };
        assert!(
            publisher
                .handle_picture_request(TEST_NODE_ID, &req, &[&reg], Some(Arc::clone(&wake_hook)))
                .is_none()
        );

        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);

        // Outbound frames must emit ConversationDelta (rev 3, 1200x400) BEFORE ConversationPictureChunk.
        let delta_idx = out3
            .iter()
            .position(|p| {
                matches!(
                    p,
                    EnvelopePayload::ConversationDelta(d)
                        if d.stream_epoch == epoch && d.base_revision == 2 && d.revision == 3 && d.subscriber_id == 7
                )
            })
            .expect("expected rev 3 delta updating stamp from served bytes");
        let chunk_idx = out3
            .iter()
            .position(|p| {
                matches!(
                    p,
                    EnvelopePayload::ConversationPictureChunk(c)
                        if c.request_id == 55
                            && c.outcome == ConversationPictureOutcome::Ok as i32
                            && c.original_width == 1200
                            && c.original_height == 400
                )
            })
            .expect("expected picture chunk carrying 1200x400 original size");
        assert!(
            delta_idx < chunk_idx,
            "new revision delta (idx {delta_idx}) must be emitted ahead of picture chunk (idx {chunk_idx})"
        );

        assert_eq!(apply_for_subscriber(&out3, 7, &mut rx), 1);
        let rev3 = home_current_doc(&publisher);
        assert_eq!(rev3.revision, 3);
        let e3 = find_block_embed_by_index(&rev3.blocks[0], 0).expect("e3");
        assert_eq!((e3.width, e3.height), (1200, 400));
        assert_eq!(rx.document().as_deref(), Some(rev3.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn stale_in_flight_probe_is_discarded_and_reprobed_on_overwrite() {
        let dir = TempDir::new().expect("dir");
        let plot_path = dir.path().join("race.png");
        fs::write(&plot_path, make_png(800, 600)).expect("write v1");
        bump_mtime(&plot_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, "race.png")]));
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        // Wait for worker probe of v1 (800x600) to sit in the reply channel, then overwrite on disk
        // BEFORE `publisher.step` drains it.
        wait_for_wakes(&wakes, 1);
        fs::write(&plot_path, make_png(1200, 400)).expect("overwrite v2 during probe");
        bump_mtime(&plot_path, 2);

        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_stale, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(
            out_stale.is_empty(),
            "stale 800x600 probe result must be discarded without publishing a revision"
        );
        let doc_after_discard = home_current_doc(&publisher);
        assert_eq!(doc_after_discard.revision, 1);
        let e1 = find_block_embed_by_index(&doc_after_discard.blocks[0], 0).expect("e1");
        assert_eq!((e1.width, e1.height), (0, 0));

        // Fresh probe queued automatically finishes with 1200x400 and publishes rev 2.
        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let rev2 = home_current_doc(&publisher);
        assert_eq!(rev2.revision, 2);
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));
        let e2 = find_block_embed_by_index(&rev2.blocks[0], 0).expect("e2");
        assert_eq!((e2.width, e2.height), (1200, 400));
        assert_eq!(rx.document().as_deref(), Some(rev2.as_ref()));

        publisher.reset();
    }

    #[derive(Clone, Debug)]
    enum IdentityPropOp {
        WriteOrOverwrite { pic: u8, variant: u8 },
        Delete(u8),
        Print(Vec<u8>),
        EvictOtherPanel(u8),
        PollProbes,
    }

    fn identity_prop_op_strategy() -> impl Strategy<Value = IdentityPropOp> {
        prop_oneof![
            3 => (0u8..8, 0u8..4).prop_map(|(pic, variant)| IdentityPropOp::WriteOrOverwrite { pic, variant }),
            2 => (0u8..8).prop_map(IdentityPropOp::Delete),
            3 => prop::collection::vec(0u8..8, 0..6).prop_map(IdentityPropOp::Print),
            2 => (0u8..8).prop_map(IdentityPropOp::EvictOtherPanel),
            3 => Just(IdentityPropOp::PollProbes),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        #[test]
        fn identity_property_holds_under_arbitrary_file_ops_docs_evictions_and_probes(
            ops in prop::collection::vec(identity_prop_op_strategy(), 1..48),
        ) {
            const SMALL_PER_PANEL: usize = 4;
            const SMALL_TOTAL: usize = 6;

            let dir = TempDir::new().expect("tempdir");
            let mut reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, None);
            reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_path_buf()), Vec::new());

            let png_v0 = make_png(16, 12);
            let png_v1 = make_png(24, 8);
            let same_len_target = png_v0.len().max(png_v1.len()) + 32;
            let png_variants = [
                pad_png_to_len(&png_v0, same_len_target),
                pad_png_to_len(&png_v1, same_len_target),
                make_png(12, 20),
                pad_png_to_len(&png_v0, same_len_target),
            ];

            let mut pictures = ConversationPictureService::with_probe_cache_limits(SMALL_PER_PANEL, SMALL_TOTAL);
            let mut state = PanelConversationState::new(PanelId(1), AgentKind::Claude, 1);
            let initial_epoch = state.stream_epoch;
            let now = Instant::now();
            let mut next_wake = None;
            let mut source_rev = 0u64;
            let mut last_pub_rev = 0u64;
            let mut mtime_tick = 1u64;
            let cancel = AtomicBool::new(false);
            let mut encode_cache = TestPictureEncodeCache::default();

            for op in ops {
                match op {
                    IdentityPropOp::WriteOrOverwrite { pic, variant } => {
                        let path = dir.path().join(format!("pic-{pic}.png"));
                        fs::write(&path, &png_variants[usize::from(variant)]).expect("write variant");
                        mtime_tick += 1;
                        bump_mtime(&path, mtime_tick);
                    }
                    IdentityPropOp::Delete(pic) => {
                        let path = dir.path().join(format!("pic-{pic}.png"));
                        let _ = fs::remove_file(&path);
                    }
                    IdentityPropOp::Print(pic_ids) => {
                        source_rev += 1;
                        let mut blocks = Vec::with_capacity(pic_ids.len());
                        let mut seen = HashSet::new();
                        for (idx, pic_id) in pic_ids.into_iter().enumerate() {
                            if !seen.insert(pic_id) {
                                continue;
                            }
                            let block_id = u64::try_from(idx + 1).expect("fits u64") * 10;
                            blocks.push(image_block(block_id, &format!("pic-{pic_id}.png")));
                        }
                        let doc = doc_with_blocks(source_rev, blocks);
                        state.record_source_document(doc, |doc_mut| {
                            let _ = stamp_and_probe_document_embeds(
                                &mut pictures,
                                "p1",
                                &reg,
                                doc_mut,
                                None,
                                now,
                                &mut next_wake,
                            );
                        });
                    }
                    IdentityPropOp::EvictOtherPanel(pic_id) => {
                        let name = format!("other-{pic_id}.png");
                        pictures.record_probe_outcome_for_test(
                            "p2",
                            AssetRef::new(&name),
                            found_outcome_for_test(&name, [32, 32]),
                            1,
                            now,
                        );
                    }
                    IdentityPropOp::PollProbes => {
                        let (_, updated) = pictures.poll(now);
                        if updated.iter().any(|p| p == "p1") {
                            let _ = state.record_enrichment(|doc_mut| {
                                apply_probe_results_to_document(&mut pictures, "p1", doc_mut)
                            });
                        }
                    }
                }

                prop_assert_eq!(state.stream_epoch, initial_epoch);
                prop_assert!(pictures.probe_cache_panel_len("p1") <= SMALL_PER_PANEL);
                prop_assert!(pictures.probe_cache_len() <= SMALL_TOTAL);

                // Every time a new revision is published, every stamped embed MUST equal the
                // dimensions of the file identity that the bytes server would serve right now,
                // or carry (0, 0) (none).
                if let Some(cur) = state.current_doc.as_ref()
                    && cur.revision != last_pub_rev
                {
                    prop_assert!(cur.revision > last_pub_rev);
                    last_pub_rev = cur.revision;
                    let roots = reg.conversation_assets.roots_for_document(cur);
                    for (asset, dims) in doc_embed_dims_map(cur) {
                        if dims != [0, 0] {
                            let served = test_resolve_and_encode_picture(&asset, &roots, 0, &cancel, &mut encode_cache);
                            prop_assert!(
                                matches!(served, Ok((ref enc, _)) if enc.original_size == dims),
                                "published rev {} stamped {:?} for {} but bytes server returned {:?}",
                                cur.revision,
                                dims,
                                asset.as_str(),
                                served.map(|(e, _)| e.original_size)
                            );
                        }
                    }
                }
            }

            // Drain any remaining worker probes and verify the system settles with no further revisions.
            let deadline = Instant::now() + Duration::from_secs(2);
            while pictures.has_pending_work() && Instant::now() < deadline {
                let (_, updated) = pictures.poll(now);
                if updated.iter().any(|p| p == "p1") {
                    let _ = state.record_enrichment(|doc_mut| {
                        apply_probe_results_to_document(&mut pictures, "p1", doc_mut)
                    });
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let (_, updated) = pictures.poll(now);
            if updated.iter().any(|p| p == "p1") {
                let _ = state.record_enrichment(|doc_mut| {
                    apply_probe_results_to_document(&mut pictures, "p1", doc_mut)
                });
            }
            let settled_rev = state.published_revision;
            let extra_enriched = state.record_enrichment(|doc_mut| {
                apply_probe_results_to_document(&mut pictures, "p1", doc_mut)
            });
            prop_assert!(!extra_enriched);
            prop_assert_eq!(state.published_revision, settled_rev);
            prop_assert_eq!(state.stream_epoch, initial_epoch);
            pictures.reset();
        }
    }

    #[cfg(unix)]
    #[test]
    fn document_with_two_thousand_pictures_settles_with_bounded_identity_checks() {
        const COUNT: usize = 2_000;

        let dir = TempDir::new().expect("dir");
        let base_paths: Vec<PathBuf> = (0..4)
            .map(|k| {
                let path = dir.path().join(format!("base-{k}.png"));
                let w = 100 + u32::try_from(k).expect("fits u32") * 20;
                let h = 200 + u32::try_from(k).expect("fits u32") * 10;
                fs::write(&path, make_png(w, h)).expect("write base");
                path
            })
            .collect();

        let mut expected_dims: HashMap<AssetRef, [u32; 2]> = HashMap::with_capacity(COUNT);
        for idx in 0..COUNT {
            let k = idx % base_paths.len();
            let name = format!("pic-{idx}.png");
            let dest = dir.path().join(&name);
            fs::hard_link(&base_paths[k], &dest).expect("hard link");
            let w = 100 + u32::try_from(k).expect("fits u32") * 20;
            let h = 200 + u32::try_from(k).expect("fits u32") * 10;
            expected_dims.insert(AssetRef::new(&name), [w, h]);
        }

        let mut reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, None);
        reg.conversation_assets = PanelConversationAssetSource::local(Some(dir.path().to_path_buf()), Vec::new());
        let mut pictures = ConversationPictureService::default();
        let mut state = PanelConversationState::new(PanelId(1), AgentKind::Claude, 1);
        let initial_epoch = state.stream_epoch;
        let now = Instant::now();
        let mut next_wake = None;

        let make_all_blocks = || -> Vec<Block> {
            (0..COUNT)
                .map(|idx| {
                    let block_id = u64::try_from(idx + 1).expect("fits u64") * 10;
                    image_block(block_id, &format!("pic-{idx}.png"))
                })
                .collect()
        };

        let doc1 = doc_with_blocks(1, make_all_blocks());
        let roots = reg.conversation_assets.roots_for_document(&doc1);
        // Populate all 2,000 real file identities in the single probe map (all fit within
        // MAX_PROBED_DIMENSIONS_PER_PANEL = 4_096).
        for idx in 0..COUNT {
            let name = format!("pic-{idx}.png");
            let path = fs::canonicalize(dir.path().join(&name)).expect("canon");
            let meta = fs::metadata(&path).expect("meta");
            let dims = expected_dims[&AssetRef::new(&name)];
            let identity = TestPictureIdentity {
                canonical_path: path,
                byte_len: meta.len(),
                modified: meta.modified().ok(),
            };
            // Compute matching roots_fp by letting sync_document_embeds check the first doc after recording.
            pictures.record_probe_outcome_for_test(
                "p1",
                AssetRef::new(&name),
                ProbeOutcome::Found {
                    dims,
                    file_identity: identity,
                },
                roots_fingerprint_for_test(&roots),
                now,
            );
        }
        assert_eq!(pictures.probe_cache_panel_len("p1"), COUNT);
        assert!(pictures.probe_cache_panel_len("p1") <= MAX_PROBED_DIMENSIONS_PER_PANEL);
        assert!(pictures.probe_cache_len() <= MAX_PROBED_DIMENSIONS_TOTAL);

        let stats_before = pictures.identity_stat_checks();
        let subs_before = pictures.probe_submissions();
        state.record_source_document(doc1, |doc| {
            let _ = stamp_and_probe_document_embeds(&mut pictures, "p1", &reg, doc, None, now, &mut next_wake);
        });
        let stats_used = pictures.identity_stat_checks() - stats_before;
        assert!(
            stats_used <= u64::try_from(TEST_MAX_IDENTITY_RECHECKS_PER_DOCUMENT).expect("fits u64"),
            "2,000-picture document performed {stats_used} stats, exceeding cap {TEST_MAX_IDENTITY_RECHECKS_PER_DOCUMENT}"
        );
        assert_eq!(
            stats_used,
            u64::try_from(TEST_MAX_IDENTITY_RECHECKS_PER_DOCUMENT).expect("fits u64")
        );
        assert_eq!(pictures.probe_submissions(), subs_before);
        assert_eq!(state.published_revision, 1);
        assert_eq!(state.stream_epoch, initial_epoch);
        assert_eq!(
            doc_embed_dims_map(state.current_doc.as_ref().expect("doc1")),
            expected_dims
        );

        // Second worker document settles with zero probes and bounded stats.
        let stats_before_2 = pictures.identity_stat_checks();
        state.record_source_document(doc_with_blocks(2, make_all_blocks()), |doc| {
            let _ = stamp_and_probe_document_embeds(&mut pictures, "p1", &reg, doc, None, now, &mut next_wake);
        });
        assert_eq!(
            pictures.identity_stat_checks() - stats_before_2,
            u64::try_from(TEST_MAX_IDENTITY_RECHECKS_PER_DOCUMENT).expect("fits u64")
        );
        assert_eq!(pictures.probe_submissions(), subs_before);
        assert_eq!(state.published_revision, 2);
        assert!(!state.record_enrichment(|doc| { apply_probe_results_to_document(&mut pictures, "p1", doc) }));
        assert_eq!(state.published_revision, 2);
        assert_eq!(state.stream_epoch, initial_epoch);
        pictures.reset();
    }

    fn roots_fingerprint_for_test(roots: &crate::conversation_assets::ConversationAssetRoots) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash as _, Hasher as _};
        let mut h = DefaultHasher::new();
        roots.panel_cwd.hash(&mut h);
        roots.attached_files.hash(&mut h);
        roots.agent_output_dirs.hash(&mut h);
        roots.agent_sent_files.hash(&mut h);
        roots.max_bytes.hash(&mut h);
        h.finish()
    }

    #[cfg(unix)]
    #[test]
    fn panel_resize_preserves_stamps_across_block_id_shift_and_eviction_does_not_stamp_stale() {
        let dir = TempDir::new().expect("dir");
        let chart_path = dir.path().join("chart.png");
        fs::write(&chart_path, make_png(640, 360)).expect("write");
        bump_mtime(&chart_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "chart.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        assert_eq!(home_current_doc(&publisher).revision, 2);

        // Panel resize: re-wrapped lines shift BlockId(10) -> BlockId(42) while file identity
        // is unchanged and resident in the single map -> keeps (640, 360) with zero re-probes.
        let subs_before = publisher.pictures.probe_submissions();
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(2, vec![text_block(12, "wrapped line"), image_block(42, "chart.png")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, next_wake_after_resize) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(next_wake_after_resize.is_none());
        assert_eq!(publisher.pictures.probe_submissions(), subs_before);
        assert_eq!(apply_for_subscriber(&out3, 7, &mut rx), 1);

        let home_rev3 = home_current_doc(&publisher);
        assert_eq!(home_rev3.revision, 3);
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));
        let embed = find_block_embed_by_index(&home_rev3.blocks[1], 0).expect("resized embed");
        assert_eq!((embed.width, embed.height), (640, 360));
        assert_eq!(rx.document().as_deref(), Some(home_rev3.as_ref()));

        // If `chart.png` IS evicted AND overwritten while evicted, the publisher must NOT stamp
        // stale (640, 360): it publishes (0, 0) until re-probed and then stamps (1200, 400).
        evict_panel_probe_cache(&mut publisher, "p1", now);
        fs::write(&chart_path, make_png(1200, 400)).expect("overwrite while evicted");
        bump_mtime(&chart_path, 2);
        push_worker_doc(
            &mut publisher,
            3,
            doc_with_blocks(3, vec![text_block(12, "wrapped line 2"), image_block(42, "chart.png")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out4, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out4, 7, &mut rx), 1);
        let rev4 = home_current_doc(&publisher);
        let e4 = find_block_embed_by_index(&rev4.blocks[1], 0).expect("e4");
        assert_eq!((e4.width, e4.height), (0, 0));

        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out5, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out5, 7, &mut rx), 1);
        let rev5 = home_current_doc(&publisher);
        let e5 = find_block_embed_by_index(&rev5.blocks[1], 0).expect("e5");
        assert_eq!((e5.width, e5.height), (1200, 400));
        assert_eq!(rx.document().as_deref(), Some(rev5.as_ref()));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn clear_removes_and_re_added_picture_recovers_stamp_and_detects_overwrite_without_eviction() {
        let dir = TempDir::new().expect("dir");
        let kept_path = dir.path().join("kept.png");
        let replaced_path = dir.path().join("replaced.png");
        fs::write(&kept_path, make_png(320, 240)).expect("write kept");
        fs::write(&replaced_path, make_png(500, 300)).expect("write replaced");
        bump_mtime(&kept_path, 1);
        bump_mtime(&replaced_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "kept.png"), image_block(20, "replaced.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);

        // Simulate `/clear`: worker emits higher source revision with empty block list.
        push_worker_doc(&mut publisher, 2, doc_with_blocks(2, Vec::new()));
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_clear, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out_clear, 7, &mut rx), 1);
        assert!(home_current_doc(&publisher).blocks.is_empty());
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        // Overwrite `replaced.png` on disk WITHOUT evicting the cache, then re-add both pictures.
        fs::write(&replaced_path, make_png(800, 600)).expect("overwrite replaced");
        bump_mtime(&replaced_path, 2);
        let subs_before = publisher.pictures.probe_submissions();
        push_worker_doc(
            &mut publisher,
            3,
            doc_with_blocks(3, vec![image_block(10, "kept.png"), image_block(20, "replaced.png")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_readd, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(publisher.pictures.probe_submissions(), subs_before);
        assert_eq!(apply_for_subscriber(&out_readd, 7, &mut rx), 1);

        let doc_final = home_current_doc(&publisher);
        let kept_embed = find_block_embed_by_index(&doc_final.blocks[0], 0).expect("kept");
        let replaced_embed = find_block_embed_by_index(&doc_final.blocks[1], 0).expect("replaced");
        assert_eq!((kept_embed.width, kept_embed.height), (320, 240));
        assert_eq!((replaced_embed.width, replaced_embed.height), (800, 600));
        assert_eq!(rx.document().as_deref(), Some(doc_final.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn new_epoch_from_source_reset_verifies_identity_and_detects_overwrite() {
        let dir = TempDir::new().expect("dir");
        let chart_path = dir.path().join("chart.png");
        let replaced_path = dir.path().join("replaced.png");
        fs::write(&chart_path, make_png(640, 360)).expect("write chart");
        fs::write(&replaced_path, make_png(500, 300)).expect("write replaced");
        bump_mtime(&chart_path, 1);
        bump_mtime(&replaced_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(5, vec![image_block(10, "chart.png"), image_block(20, "replaced.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let old_epoch = rx.stream_epoch();

        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);

        // Overwrite `replaced.png` before source reset while keeping `chart.png` unchanged.
        fs::write(&replaced_path, make_png(1200, 400)).expect("overwrite replaced");
        bump_mtime(&replaced_path, 2);

        // Worker emits source rev 1 (< 5), triggering a new stream epoch.
        let subs_before = publisher.pictures.probe_submissions();
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(1, vec![image_block(10, "chart.png"), image_block(20, "replaced.png")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_new_epoch, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(publisher.pictures.probe_submissions(), subs_before);
        assert!(matches!(
            out_new_epoch.as_slice(),
            [EnvelopePayload::ConversationFull(f)] if f.stream_epoch != old_epoch && f.revision == 1
        ));
        assert_eq!(apply_for_subscriber(&out_new_epoch, 7, &mut rx), 1);

        let home_new = home_current_doc(&publisher);
        assert_ne!(rx.stream_epoch(), old_epoch);
        assert_eq!(home_new.revision, 1);
        let chart_embed = find_block_embed_by_index(&home_new.blocks[0], 0).expect("chart");
        let replaced_embed = find_block_embed_by_index(&home_new.blocks[1], 0).expect("replaced");
        assert_eq!((chart_embed.width, chart_embed.height), (640, 360));
        assert_eq!((replaced_embed.width, replaced_embed.height), (1200, 400));
        assert_eq!(rx.document().as_deref(), Some(home_new.as_ref()));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn resume_from_old_revision_delivers_updated_dimensions_after_overwrite() {
        let dir = TempDir::new().expect("dir");
        let chart_path = dir.path().join("chart.png");
        fs::write(&chart_path, make_png(640, 360)).expect("write v1");
        bump_mtime(&chart_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx_old_delta = RemoteConversationState::new();
        let mut rx_stamped_delta = RemoteConversationState::new();
        let mut rx_full_resync = RemoteConversationState::new();
        let mut now = Instant::now();

        // Subscriber 10 receives rev 1 (unstamped).
        subscribe_panel(&mut publisher, &reg, 10, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(1, vec![image_block(10, "chart.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 10, &mut rx_old_delta), 1);
        let epoch = rx_old_delta.stream_epoch();

        // Probe completes -> rev 2 (stamped 640x360). Subscriber 11 receives rev 2.
        wait_for_wakes(&wakes, 1);
        subscribe_panel(&mut publisher, &reg, 11, 0, 0);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 11, &mut rx_stamped_delta), 1);

        // Overwrite `chart.png` to 1200x400 and publish rev 3.
        fs::write(&chart_path, make_png(1200, 400)).expect("overwrite v2");
        bump_mtime(&chart_path, 2);
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(2, vec![image_block(10, "chart.png"), text_block(20, "after overwrite")]),
        );

        // Reconnect: sub 10 from rev 1 (delta), sub 11 from rev 2 (delta), sub 12 from stale rev 99 (full).
        subscribe_panel(&mut publisher, &reg, 10, epoch, 1);
        subscribe_panel(&mut publisher, &reg, 11, epoch, 2);
        subscribe_panel(&mut publisher, &reg, 12, epoch, 99);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out3, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);

        assert!(out3.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationDelta(d)
                if d.subscriber_id == 10 && d.base_revision == 1 && d.revision == 3
        )));
        assert!(out3.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationDelta(d)
                if d.subscriber_id == 11 && d.base_revision == 2 && d.revision == 3
        )));
        assert!(out3.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationFull(f)
                if f.subscriber_id == 12 && f.revision == 3
        )));

        assert_eq!(apply_for_subscriber(&out3, 10, &mut rx_old_delta), 1);
        assert_eq!(apply_for_subscriber(&out3, 11, &mut rx_stamped_delta), 1);
        assert_eq!(apply_for_subscriber(&out3, 12, &mut rx_full_resync), 1);

        let home_rev3 = home_current_doc(&publisher);
        for rx in [&rx_old_delta, &rx_stamped_delta, &rx_full_resync] {
            assert_eq!(rx.stream_epoch(), epoch);
            assert_eq!(rx.document().as_deref(), Some(home_rev3.as_ref()));
            let doc = rx.document().expect("doc");
            let embed = find_block_embed_by_index(&doc.blocks[0], 0).expect("embed");
            assert_eq!((embed.width, embed.height), (1200, 400));
        }

        publisher.reset();
    }

    /// Exact reported case (Finding 5): `plot.png` is stamped `800x600`, then truncated
    /// mid-rewrite while an away device requests bytes. The bytes request fails with
    /// `NotAPicture`, then the file finishes rewriting to `1024x768`. Without any roots
    /// change, the stamp must NOT stay stranded at `0x0` and must reach `1024x768`.
    #[cfg(unix)]
    #[test]
    fn truncated_mid_rewrite_bytes_failure_recovers_stamp_without_roots_change() {
        let dir = TempDir::new().expect("dir");
        let plot_path = dir.path().join("plot.png");
        fs::write(&plot_path, make_png(800, 600)).expect("write v1");
        bump_mtime(&plot_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, "plot.png")]));
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        // Initial probe completes -> 800x600.
        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let rev_stamped = rx.last_revision();
        let stamped_doc = rx.document().expect("doc");
        let embed = find_block_embed_by_index(&stamped_doc.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (800, 600));

        // Agent truncates `plot.png` mid-rewrite (partial PNG header + corrupt/short bytes).
        let full_v2 = make_png(1024, 768);
        fs::write(&plot_path, &full_v2[..24]).expect("write truncated mid-rewrite");
        bump_mtime(&plot_path, 2);

        // Away device requests bytes while the file is truncated.
        let req = ConversationPictureRequest {
            node_id: TEST_NODE_ID.into(),
            panel_id: "p1".into(),
            request_id: 55,
            stream_epoch: epoch,
            revision: rev_stamped,
            block_id: 10,
            embed_index: 0,
            max_side: CONVERSATION_PICTURE_MAX_SIDE,
            subscriber_id: 7,
        };
        assert!(
            publisher
                .handle_picture_request(TEST_NODE_ID, &req, &[&reg], Some(wake_hook.clone()))
                .is_none()
        );
        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_err, wake_after_err) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);

        // Wire response to away device is `NotAPicture`, while probe state keeps the previous
        // `Found` stamp with a scheduled deferred re-check (never `PermanentFailure(NotAnImage, None)`).
        assert!(out_err.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationPictureChunk(c)
                if c.request_id == 55 && c.outcome == ConversationPictureOutcome::NotAPicture as i32
        )));
        assert!(
            matches!(
                publisher.pictures.cached_probe_state("p1", &AssetRef::new("plot.png")),
                TestPictureState::Found {
                    dims: [800, 600],
                    recheck_after: Some(_),
                    ..
                }
            ),
            "bytes decode failure for truncated rewrite must not wipe Found(800x600) to identity-less failure"
        );
        let recheck_due = wake_after_err.expect("deferred re-check wake must be scheduled");

        // Agent finishes writing `plot.png` (1024x768). No roots change, no new worker document.
        fs::write(&plot_path, &full_v2).expect("write complete v2");
        bump_mtime(&plot_path, 3);

        // Advance to the scheduled re-check tick; publisher must discover 1024x768 and emit a new revision.
        now = recheck_due.max(now + CONVERSATION_MIN_UPDATE_INTERVAL);
        let (out_recovered, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(apply_for_subscriber(&out_recovered, 7, &mut rx) >= 1);
        assert_eq!(rx.stream_epoch(), epoch);
        assert!(rx.last_revision() > rev_stamped);
        let recovered_doc = rx.document().expect("recovered doc");
        let embed_after = find_block_embed_by_index(&recovered_doc.blocks[0], 0).expect("embed");
        assert_eq!((embed_after.width, embed_after.height), (1024, 768));

        publisher.reset();
    }

    /// Read-error case: a bytes-path or probe-path IO/read error on an allowed file must never
    /// map to `NotAllowedYet` (which only retries on roots change); it must retry with bounded
    /// backoff and recover the true dimensions without any roots change.
    #[cfg(unix)]
    #[test]
    fn bytes_request_read_error_does_not_strand_stamp_at_zero() {
        let dir = TempDir::new().expect("dir");
        let plot_path = dir.path().join("plot.png");
        fs::write(&plot_path, make_png(640, 480)).expect("write v1");
        bump_mtime(&plot_path, 1);

        let term = make_live_term(dir.path());
        let reg = make_reg(dir.path(), &term);
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_hook: RepaintHook = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::Release);
            })
        };

        let mut publisher = ConversationPublisher::default();
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(&mut publisher, 1, doc_with_blocks(1, vec![image_block(10, "plot.png")]));
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let epoch = rx.stream_epoch();

        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);
        let rev_v1 = rx.last_revision();

        let doc_now = home_current_doc(&publisher);
        let roots = reg.conversation_assets.roots_for_document(&doc_now);
        let roots_fp = roots_fingerprint_for_roots(&roots);

        // 1. Report a bytes-path IO error while `Found(640x480)` is active: must keep `Found`
        //    with a scheduled re-check (never `NotAllowedYet`).
        let (state_after_bytes_io, eff_bytes_io) = publisher.pictures.report_event_for_test(
            "p1",
            AssetRef::new("plot.png"),
            TestPictureEvent::BytesRequestIoError {
                kind: TemporaryProbeFailure::PartialOrUnreadable,
                identity: None,
                roots_fp,
                now,
            },
        );
        assert!(matches!(
            state_after_bytes_io,
            TestPictureState::Found {
                dims: [640, 480],
                recheck_after: Some(_),
                ..
            }
        ));
        assert!(!eff_bytes_io.publish_revision);

        // 2. Also exercise a probe-path IO error (e.g. EIO / permission error) transitioning to
        //    `TemporaryFailure(PartialOrUnreadable)` with bounded backoff (NOT `NotAllowedYet`).
        let (state_after_probe_io, _) = publisher.pictures.report_event_for_test(
            "p1",
            AssetRef::new("plot.png"),
            TestPictureEvent::ProbeResultIoError {
                kind: TemporaryProbeFailure::PartialOrUnreadable,
                identity: None,
                roots_fp,
                now,
            },
        );
        assert!(matches!(
            state_after_probe_io,
            TestPictureState::TemporaryFailure {
                kind: TemporaryProbeFailure::PartialOrUnreadable,
                retry_after: Some(_),
                ..
            }
        ));

        // File is now readable with new dimensions `900x500`. No roots change!
        fs::write(&plot_path, make_png(900, 500)).expect("write v2");
        bump_mtime(&plot_path, 2);

        // Step schedules the bounded backoff wake; advancing to that wake re-probes and recovers.
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (_, wake_retry) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        let due = wake_retry.expect("IO error must schedule bounded backoff wake");
        now = due.max(now + CONVERSATION_MIN_UPDATE_INTERVAL);
        let _ = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        wait_for_wakes(&wakes, 2);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_recovered, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert!(apply_for_subscriber(&out_recovered, 7, &mut rx) >= 1);
        assert_eq!(rx.stream_epoch(), epoch);
        assert!(rx.last_revision() > rev_v1);
        let recovered = rx.document().expect("doc");
        let embed = find_block_embed_by_index(&recovered.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (900, 500));

        publisher.reset();
    }

    #[derive(Clone, Debug)]
    enum ModelOp {
        WriteValid { w: u32, h: u32, settled: bool },
        WriteTruncated { bytes: usize },
        WriteNonImage { settled: bool },
        DeleteFile,
        InjectIoError,
        BytesRequest,
        WorkerDoc,
        TimerTick { millis: u64 },
        PollProbes,
        EvictCache,
    }

    fn model_op_strategy() -> impl Strategy<Value = ModelOp> {
        prop_oneof![
            (16u32..=512u32, 16u32..=512u32, any::<bool>()).prop_map(|(w, h, settled)| ModelOp::WriteValid {
                w,
                h,
                settled
            }),
            (0usize..=24usize).prop_map(|bytes| ModelOp::WriteTruncated { bytes }),
            any::<bool>().prop_map(|settled| ModelOp::WriteNonImage { settled }),
            Just(ModelOp::DeleteFile),
            Just(ModelOp::InjectIoError),
            Just(ModelOp::BytesRequest),
            Just(ModelOp::WorkerDoc),
            (100u64..=20_000u64).prop_map(|millis| ModelOp::TimerTick { millis }),
            Just(ModelOp::PollProbes),
            Just(ModelOp::EvictCache),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: std::env::var("PROPTEST_CASES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(32),
            ..ProptestConfig::default()
        })]

        /// Model-based property test checking safety (every stamped dimension equals an identity
        /// that actually existed on disk, revisions strictly increase, zero epoch rotation, one
        /// revision owner) and liveness rule (e) (once the file settles as a complete valid
        /// picture and stays unchanged while a document contains it, the published embed reaches
        /// its true dimensions within a bounded number of worker documents / timer ticks with no
        /// roots change or other external event).
        #[cfg(unix)]
        #[test]
        fn state_machine_model_property_checks_safety_and_liveness(
            ops in prop::collection::vec(model_op_strategy(), 4..20),
            final_w in 32u32..=400u32,
            final_h in 32u32..=400u32,
        ) {
            let dir = TempDir::new().expect("dir");
            let file_path = dir.path().join("prop.png");
            let sample_valid_png = make_png(128, 96);
            let mut mtime_seq = 1_u64;
            let mut ever_existed_dims: HashSet<[u32; 2]> = HashSet::new();

            let term = make_live_term(dir.path());
            let reg = make_reg(dir.path(), &term);
            let wakes = Arc::new(AtomicUsize::new(0));
            let wake_hook: RepaintHook = {
                let wakes = Arc::clone(&wakes);
                Arc::new(move || {
                    wakes.fetch_add(1, Ordering::Release);
                })
            };

            let mut publisher = ConversationPublisher::default();
            let mut rx = RemoteConversationState::new();
            let mut now = Instant::now();
            let mut worker_rev = 1_u64;
            let mut next_req_id = 1_u64;

            subscribe_panel(&mut publisher, &reg, 7, 0, 0);
            push_worker_doc(
                &mut publisher,
                worker_rev,
                doc_with_blocks(worker_rev, vec![image_block(10, "prop.png")]),
            );
            let (out0, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
            let _ = apply_for_subscriber(&out0, 7, &mut rx);
            let epoch = rx.stream_epoch();
            let mut last_published_rev = rx.last_revision();

            for op in ops {
                match op {
                    ModelOp::WriteValid { w, h, settled } => {
                        fs::write(&file_path, make_png(w, h)).expect("write valid");
                        if settled {
                            mtime_seq += 1;
                            bump_mtime(&file_path, mtime_seq);
                        }
                        ever_existed_dims.insert([w, h]);
                    }
                    ModelOp::WriteTruncated { bytes } => {
                        let len = bytes.min(sample_valid_png.len().saturating_sub(1));
                        fs::write(&file_path, &sample_valid_png[..len]).expect("write truncated");
                        mtime_seq += 1;
                        bump_mtime(&file_path, mtime_seq);
                    }
                    ModelOp::WriteNonImage { settled } => {
                        fs::write(&file_path, b"not a valid image payload").expect("write text");
                        if settled {
                            mtime_seq += 1;
                            bump_mtime(&file_path, mtime_seq);
                        }
                    }
                    ModelOp::DeleteFile => {
                        let _ = fs::remove_file(&file_path);
                    }
                    ModelOp::InjectIoError => {
                        let cur_doc = home_current_doc(&publisher);
                        let roots = reg.conversation_assets.roots_for_document(&cur_doc);
                        let fp = roots_fingerprint_for_roots(&roots);
                        let _ = publisher.pictures.report_event_for_test(
                            "p1",
                            AssetRef::new("prop.png"),
                            TestPictureEvent::BytesRequestIoError {
                                kind: TemporaryProbeFailure::PartialOrUnreadable,
                                identity: None,
                                roots_fp: fp,
                                now,
                            },
                        );
                    }
                    ModelOp::BytesRequest => {
                        let req = ConversationPictureRequest {
                            node_id: TEST_NODE_ID.into(),
                            panel_id: "p1".into(),
                            request_id: next_req_id,
                            stream_epoch: epoch,
                            revision: rx.last_revision(),
                            block_id: 10,
                            embed_index: 0,
                            max_side: CONVERSATION_PICTURE_MAX_SIDE,
                            subscriber_id: 7,
                        };
                        next_req_id += 1;
                        let _ = publisher.handle_picture_request(
                            TEST_NODE_ID,
                            &req,
                            &[&reg],
                            Some(wake_hook.clone()),
                        );
                    }
                    ModelOp::WorkerDoc => {
                        worker_rev += 1;
                        push_worker_doc(
                            &mut publisher,
                            worker_rev,
                            doc_with_blocks(
                                worker_rev,
                                vec![image_block(10, "prop.png"), text_block(20, &format!("r{worker_rev}"))],
                            ),
                        );
                        now += CONVERSATION_MIN_UPDATE_INTERVAL;
                        let (out, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
                        let _ = apply_for_subscriber(&out, 7, &mut rx);
                    }
                    ModelOp::TimerTick { millis } => {
                        now += Duration::from_millis(millis).max(CONVERSATION_MIN_UPDATE_INTERVAL);
                        let (out, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
                        let _ = apply_for_subscriber(&out, 7, &mut rx);
                    }
                    ModelOp::PollProbes => {
                        std::thread::sleep(Duration::from_millis(5));
                        now += CONVERSATION_MIN_UPDATE_INTERVAL;
                        let (out, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
                        let _ = apply_for_subscriber(&out, 7, &mut rx);
                    }
                    ModelOp::EvictCache => {
                        let _ = publisher.pictures.report_event_for_test(
                            "p1",
                            AssetRef::new("prop.png"),
                            TestPictureEvent::Eviction,
                        );
                    }
                }

                // SAFETY checks after every operation.
                prop_assert_eq!(rx.stream_epoch(), epoch, "epoch must never rotate");
                prop_assert!(
                    rx.last_revision() >= last_published_rev,
                    "revisions must be monotonically non-decreasing"
                );
                last_published_rev = rx.last_revision();
                if let Some(doc) = rx.document()
                    && let Some(embed) = find_block_embed_by_index(&doc.blocks[0], 0)
                    && (embed.width != 0 || embed.height != 0)
                {
                    prop_assert!(
                        ever_existed_dims.contains(&[embed.width, embed.height]),
                        "stamped dims ({}, {}) never existed on disk",
                        embed.width,
                        embed.height
                    );
                }
            }

            // LIVENESS check (Rule e): write a complete settled valid picture and keep it
            // unchanged with no roots change or bytes request. Within bounded worker documents
            // and timer ticks, the published embed must reach `[final_w, final_h]`.
            fs::write(&file_path, make_png(final_w, final_h)).expect("write final valid");
            mtime_seq += 1;
            bump_mtime(&file_path, mtime_seq);
            ever_existed_dims.insert([final_w, final_h]);

            let mut reached = false;
            for tick in 0..8u64 {
                if tick == 0 || tick == 4 {
                    worker_rev += 1;
                    push_worker_doc(
                        &mut publisher,
                        worker_rev,
                        doc_with_blocks(
                            worker_rev,
                            vec![image_block(10, "prop.png"), text_block(20, &format!("settle-{tick}"))],
                        ),
                    );
                }
                now += Duration::from_secs(20).max(PICTURE_WRITE_SETTLE_WINDOW);
                let (out, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
                let _ = apply_for_subscriber(&out, 7, &mut rx);
                // Allow any queued async probe to complete.
                let deadline = Instant::now() + Duration::from_secs(2);
                while publisher.pictures.has_pending_work() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                    now += CONVERSATION_MIN_UPDATE_INTERVAL;
                    let (out_poll, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
                    let _ = apply_for_subscriber(&out_poll, 7, &mut rx);
                }
                prop_assert_eq!(rx.stream_epoch(), epoch);
                prop_assert!(rx.last_revision() >= last_published_rev);
                last_published_rev = rx.last_revision();
                if let Some(doc) = rx.document()
                    && let Some(embed) = find_block_embed_by_index(&doc.blocks[0], 0)
                    && [embed.width, embed.height] == [final_w, final_h]
                {
                    reached = true;
                    break;
                }
            }
            prop_assert!(
                reached,
                "liveness failed: published embed did not reach ({final_w}, {final_h}); state={:?}",
                publisher.pictures.cached_probe_state("p1", &AssetRef::new("prop.png"))
            );

            publisher.reset();
        }
    }
}
