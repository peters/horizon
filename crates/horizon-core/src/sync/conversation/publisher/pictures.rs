//! `conversation-pictures-v1` document dimension stamping and picture request handling
//! for [`super::ConversationPublisher`].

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

/// Stamp original pixel dimensions onto unstamped image embeds in `doc`, and queue
/// non-blocking header probes for any remaining unprobed image embeds.
///
/// Enforces monotonic stamps per panel: dimensions already carried on `previous_doc`
/// (the panel's previous published document) are carried forward first, and the bounded
/// LRU probe cache is consulted only as a fallback for embeds not yet stamped.
///
/// Returns `true` if at least one embed's `(width, height)` changed in `doc`.
#[allow(clippy::too_many_arguments)]
pub(super) fn stamp_and_probe_document_embeds(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    reg: &SyncPanelRegistration,
    previous_doc: Option<&ConversationDocument>,
    doc: &mut Arc<ConversationDocument>,
    wake: Option<&RepaintHook>,
    now: Instant,
    next_wake: &mut Option<Instant>,
) -> bool {
    let prev_dims = previous_doc.map(collect_stamped_dimensions).unwrap_or_default();
    let mut missing_probes = Vec::new();
    let mut missing_seen = HashSet::new();
    let mut resolved_dims = HashMap::new();
    let mut any_update = false;

    for block in &doc.blocks {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
            collect_embed_updates(
                pictures,
                panel_id,
                &prev_dims,
                nodes,
                &mut resolved_dims,
                &mut any_update,
                &mut missing_probes,
                &mut missing_seen,
            );
        }
    }

    if !missing_probes.is_empty() {
        let roots = reg.conversation_assets.roots_for_document(doc);
        for asset in missing_probes {
            if let Some(due) = pictures.ensure_dimension_probe(panel_id, &asset, &roots, wake.cloned(), now) {
                *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
            }
        }
    }

    if !any_update {
        return false;
    }

    let doc_mut = Arc::make_mut(doc);
    for block in &mut doc_mut.blocks {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &mut block.body {
            apply_resolved_dims(nodes, &resolved_dims);
        }
    }
    true
}

/// Queue any eligible dimension probes (or fold pending retry deadlines into `next_wake`)
/// for image embeds in `doc` that still lack dimensions, without mutating `doc`.
pub(super) fn schedule_document_embed_probes(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    reg: &SyncPanelRegistration,
    doc: &ConversationDocument,
    wake: Option<&RepaintHook>,
    now: Instant,
    next_wake: &mut Option<Instant>,
) {
    let mut missing_probes = Vec::new();
    let mut missing_seen = HashSet::new();
    for block in &doc.blocks {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
            collect_unprobed_embeds(pictures, panel_id, nodes, &mut missing_probes, &mut missing_seen);
        }
    }
    if missing_probes.is_empty() {
        return;
    }
    let roots = reg.conversation_assets.roots_for_document(doc);
    for asset in missing_probes {
        if let Some(due) = pictures.ensure_dimension_probe(panel_id, &asset, &roots, wake.cloned(), now) {
            *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
        }
    }
}

fn collect_stamped_dimensions(doc: &ConversationDocument) -> HashMap<&AssetRef, [u32; 2]> {
    let mut stamped = HashMap::new();
    for block in &doc.blocks {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
            collect_stamped_dimensions_in_nodes(nodes, &mut stamped);
        }
    }
    stamped
}

fn collect_stamped_dimensions_in_nodes<'a>(nodes: &'a [Node], stamped: &mut HashMap<&'a AssetRef, [u32; 2]>) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image && embed.width > 0 && embed.height > 0 {
                    stamped.entry(&embed.asset).or_insert([embed.width, embed.height]);
                }
            }
            Node::Quote(children) => {
                collect_stamped_dimensions_in_nodes(children, stamped);
            }
            Node::List { items, .. } => {
                for item in items {
                    collect_stamped_dimensions_in_nodes(&item.nodes, stamped);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

fn collect_unprobed_embeds(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    nodes: &[Node],
    missing_probes: &mut Vec<AssetRef>,
    missing_seen: &mut HashSet<AssetRef>,
) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image
                    && (embed.width == 0 || embed.height == 0)
                    && pictures.cached_dimensions(panel_id, &embed.asset).is_none()
                    && missing_seen.insert(embed.asset.clone())
                {
                    missing_probes.push(embed.asset.clone());
                }
            }
            Node::Quote(children) => {
                collect_unprobed_embeds(pictures, panel_id, children, missing_probes, missing_seen);
            }
            Node::List { items, .. } => {
                for item in items {
                    collect_unprobed_embeds(pictures, panel_id, &item.nodes, missing_probes, missing_seen);
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_embed_updates(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    prev_dims: &HashMap<&AssetRef, [u32; 2]>,
    nodes: &[Node],
    resolved_dims: &mut HashMap<AssetRef, [u32; 2]>,
    any_update: &mut bool,
    missing_probes: &mut Vec<AssetRef>,
    missing_seen: &mut HashSet<AssetRef>,
) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image && (embed.width == 0 || embed.height == 0) {
                    let dims = prev_dims
                        .get(&embed.asset)
                        .copied()
                        .or_else(|| resolved_dims.get(&embed.asset).copied())
                        .or_else(|| pictures.cached_dimensions(panel_id, &embed.asset));
                    if let Some(dims) = dims {
                        resolved_dims.entry(embed.asset.clone()).or_insert(dims);
                        *any_update = true;
                    } else if missing_seen.insert(embed.asset.clone()) {
                        missing_probes.push(embed.asset.clone());
                    }
                }
            }
            Node::Quote(children) => {
                collect_embed_updates(
                    pictures,
                    panel_id,
                    prev_dims,
                    children,
                    resolved_dims,
                    any_update,
                    missing_probes,
                    missing_seen,
                );
            }
            Node::List { items, .. } => {
                for item in items {
                    collect_embed_updates(
                        pictures,
                        panel_id,
                        prev_dims,
                        &item.nodes,
                        resolved_dims,
                        any_update,
                        missing_probes,
                        missing_seen,
                    );
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

fn apply_resolved_dims(nodes: &mut [Node], resolved_dims: &HashMap<AssetRef, [u32; 2]>) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if embed.kind == EmbedKind::Image
                    && (embed.width == 0 || embed.height == 0)
                    && let Some(&dims) = resolved_dims.get(&embed.asset)
                {
                    embed.width = dims[0];
                    embed.height = dims[1];
                }
            }
            Node::Quote(children) => {
                apply_resolved_dims(children, resolved_dims);
            }
            Node::List { items, .. } => {
                for item in items {
                    apply_resolved_dims(&mut item.nodes, resolved_dims);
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

    /// Poll completed picture encode/probe jobs and stamp newly probed dimensions into active documents.
    pub(super) fn poll_picture_results(
        &mut self,
        panels: &[&SyncPanelRegistration],
        wake: Option<&RepaintHook>,
        now: Instant,
        next_wake: &mut Option<Instant>,
    ) -> Vec<EnvelopePayload> {
        let (payloads, probed_panels) = self.pictures.poll(now);
        for pid in probed_panels {
            let Some(reg) = panels.iter().find(|p| p.summary.panel_id == pid) else {
                continue;
            };
            let Some(state) = self.panels.get_mut(&pid) else {
                continue;
            };
            state.record_enrichment(|doc| {
                stamp_and_probe_document_embeds(&mut self.pictures, &pid, reg, None, doc, wake, now, next_wake)
            });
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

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
        PermanentProbeFailure, ProbeOutcome, TemporaryProbeFailure, TestProbeFileIdentity, retry_backoff_interval,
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
            None,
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
            None,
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
        fs::write(dir.path().join("notes.png"), b"plain text pretending to be png").expect("write text");
        fs::write(dir.path().join("bomb.png"), make_bomb_png(MAX_PICTURE_SIDE + 1, 16)).expect("write bomb");

        let term = make_live_term(dir.path());
        let mut reg = make_reg(dir.path(), &term);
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
        assert_eq!(
            publisher
                .pictures
                .cached_probe_outcome("p1", &AssetRef::new("notes.png")),
            Some(ProbeOutcome::Permanent(PermanentProbeFailure::NotAnImage))
        );
        assert_eq!(
            publisher
                .pictures
                .cached_probe_outcome("p1", &AssetRef::new("bomb.png")),
            Some(ProbeOutcome::Permanent(PermanentProbeFailure::TooLarge))
        );

        // Advancing time, changing roots, and publishing a new document must not retry permanent failures.
        now += Duration::from_secs(300);
        reg.conversation_assets
            .attached_files
            .push(dir.path().join("notes.png"));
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

    fn found_outcome_for_test(name: &str, dims: [u32; 2]) -> ProbeOutcome {
        ProbeOutcome::Found {
            dims,
            file_identity: TestProbeFileIdentity {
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

    #[derive(Clone, Debug)]
    enum PropOp {
        WorkerDoc(Vec<u8>),
        ProbeComplete(u8),
        OtherPanelEvict(u8),
    }

    fn prop_op_strategy() -> impl Strategy<Value = PropOp> {
        prop_oneof![
            3 => prop::collection::vec(0u8..24, 0..14).prop_map(PropOp::WorkerDoc),
            4 => (0u8..24).prop_map(PropOp::ProbeComplete),
            2 => (0u8..24).prop_map(PropOp::OtherPanelEvict),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]

        #[test]
        fn monotonic_stamps_property_holds_under_arbitrary_docs_probes_and_evictions(
            ops in prop::collection::vec(prop_op_strategy(), 1..80),
        ) {
            const SMALL_PER_PANEL: usize = 6;
            const SMALL_TOTAL: usize = 10;

            let reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, None);
            let mut pictures = ConversationPictureService::with_probe_cache_limits(SMALL_PER_PANEL, SMALL_TOTAL);
            let mut state = PanelConversationState::new(PanelId(1), AgentKind::Claude, 1);
            let initial_epoch = state.stream_epoch;
            let now = Instant::now();
            let mut next_wake = None;
            let mut source_rev = 0u64;
            let mut last_pub_rev = 0u64;
            let mut prev_stamped: HashMap<AssetRef, [u32; 2]> = HashMap::new();

            let dims_for = |id: u8| -> [u32; 2] { [100 + u32::from(id) * 10, 200 + u32::from(id) * 5] };
            let asset_for = |id: u8| -> AssetRef { AssetRef::new(format!("pic-{id}.png")) };

            for op in ops {
                match op {
                    PropOp::WorkerDoc(pic_ids) => {
                        source_rev += 1;
                        let mut blocks = Vec::with_capacity(pic_ids.len());
                        let mut seen = HashSet::new();
                        for (idx, pic_id) in pic_ids.into_iter().enumerate() {
                            if !seen.insert(pic_id) {
                                continue;
                            }
                            let name = format!("pic-{pic_id}.png");
                            let block_id = u64::try_from(idx + 1).expect("fits u64") * 10;
                            blocks.push(image_block(block_id, &name));
                        }
                        let doc = doc_with_blocks(source_rev, blocks);
                        state.record_source_document(doc, |prev_doc, doc_mut| {
                            let _ = stamp_and_probe_document_embeds(
                                &mut pictures,
                                "p1",
                                &reg,
                                prev_doc,
                                doc_mut,
                                None,
                                now,
                                &mut next_wake,
                            );
                        });
                    }
                    PropOp::ProbeComplete(pic_id) => {
                        let name = format!("pic-{pic_id}.png");
                        pictures.record_probe_outcome_for_test(
                            "p1",
                            AssetRef::new(&name),
                            found_outcome_for_test(&name, dims_for(pic_id)),
                            1,
                            now,
                        );
                        let _ = state.record_enrichment(|doc_mut| {
                            stamp_and_probe_document_embeds(
                                &mut pictures,
                                "p1",
                                &reg,
                                None,
                                doc_mut,
                                None,
                                now,
                                &mut next_wake,
                            )
                        });
                    }
                    PropOp::OtherPanelEvict(pic_id) => {
                        let name = format!("other-{pic_id}.png");
                        pictures.record_probe_outcome_for_test(
                            "p2",
                            AssetRef::new(&name),
                            found_outcome_for_test(&name, [32, 32]),
                            1,
                            now,
                        );
                    }
                }

                prop_assert_eq!(state.stream_epoch, initial_epoch);
                prop_assert!(pictures.probe_cache_panel_len("p1") <= SMALL_PER_PANEL);
                prop_assert!(pictures.probe_cache_len() <= SMALL_TOTAL);

                if let Some(cur) = state.current_doc.as_ref() {
                    if cur.revision != last_pub_rev {
                        prop_assert!(cur.revision > last_pub_rev);
                        last_pub_rev = cur.revision;
                    }
                    let cur_map = doc_embed_dims_map(cur);
                    for (asset, prev_dims) in &prev_stamped {
                        if let Some(&cur_dims) = cur_map.get(asset) {
                            prop_assert_eq!(
                                cur_dims,
                                *prev_dims,
                                "monotonic stamp violated for {}",
                                asset.as_str()
                            );
                        }
                    }
                    for pic_id in 0u8..24 {
                        let asset = asset_for(pic_id);
                        if let Some(&cur_dims) = cur_map.get(&asset)
                            && cur_dims != [0, 0]
                        {
                            prop_assert_eq!(cur_dims, dims_for(pic_id));
                        }
                    }
                    prev_stamped = cur_map
                        .into_iter()
                        .filter(|(_, dims)| dims[0] > 0 && dims[1] > 0)
                        .collect();
                }
            }

            // Finish all remaining probes for currently active pictures and verify settling.
            if let Some(cur) = state.current_doc.clone() {
                for pic_id in 0u8..24 {
                    let asset = asset_for(pic_id);
                    if doc_embed_dims_map(&cur).contains_key(&asset) {
                        pictures.record_probe_outcome_for_test(
                            "p1",
                            asset,
                            found_outcome_for_test(&format!("pic-{pic_id}.png"), dims_for(pic_id)),
                            1,
                            now,
                        );
                    }
                }
                let _ = state.record_enrichment(|doc_mut| {
                    stamp_and_probe_document_embeds(
                        &mut pictures,
                        "p1",
                        &reg,
                        None,
                        doc_mut,
                        None,
                        now,
                        &mut next_wake,
                    )
                });
                let settled_rev = state.published_revision;
                // No further enrichment revisions after all probes finished.
                let extra_enriched = state.record_enrichment(|doc_mut| {
                    stamp_and_probe_document_embeds(
                        &mut pictures,
                        "p1",
                        &reg,
                        None,
                        doc_mut,
                        None,
                        now,
                        &mut next_wake,
                    )
                });
                prop_assert!(!extra_enriched);
                prop_assert_eq!(state.published_revision, settled_rev);
                prop_assert_eq!(state.stream_epoch, initial_epoch);
            }
            pictures.reset();
        }
    }

    fn assert_stamped_subset_preserved(doc: &ConversationDocument, stamped_so_far: &HashMap<AssetRef, [u32; 2]>) {
        let cur_map = doc_embed_dims_map(doc);
        for (asset, expected_dims) in stamped_so_far {
            assert_eq!(
                cur_map.get(asset),
                Some(expected_dims),
                "stamped picture {} must never un-stamp after eviction",
                asset.as_str()
            );
        }
    }

    #[test]
    fn document_with_two_thousand_pictures_settles_with_monotonic_stamps() {
        const COUNT: usize = 2_000;

        let reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, None);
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
        let dims_for = |idx: usize| -> [u32; 2] {
            let n = u32::try_from(idx).expect("fits u32");
            [100 + n, 200 + n]
        };

        state.record_source_document(doc_with_blocks(1, make_all_blocks()), |prev_doc, doc| {
            let _ =
                stamp_and_probe_document_embeds(&mut pictures, "p1", &reg, prev_doc, doc, None, now, &mut next_wake);
        });
        let mut last_rev = state.published_revision;
        assert_eq!(last_rev, 1);

        let mut stamped_so_far: HashMap<AssetRef, [u32; 2]> = HashMap::new();
        let mut source_rev = 1u64;

        for batch_start in (0..COUNT).step_by(100).rev() {
            for idx in batch_start..(batch_start + 100).min(COUNT) {
                let name = format!("pic-{idx}.png");
                let asset = AssetRef::new(&name);
                let dims = dims_for(idx);
                pictures.record_probe_outcome_for_test(
                    "p1",
                    asset.clone(),
                    found_outcome_for_test(&name, dims),
                    1,
                    now,
                );
                stamped_so_far.insert(asset, dims);
            }
            assert!(state.record_enrichment(|doc| {
                stamp_and_probe_document_embeds(&mut pictures, "p1", &reg, None, doc, None, now, &mut next_wake)
            }));
            assert!(state.published_revision > last_rev);
            last_rev = state.published_revision;
            assert_eq!(state.stream_epoch, initial_epoch);
            assert!(pictures.probe_cache_panel_len("p1") <= MAX_PROBED_DIMENSIONS_PER_PANEL);
            assert!(pictures.probe_cache_len() <= MAX_PROBED_DIMENSIONS_TOTAL);

            if batch_start % 400 == 0 {
                source_rev += 1;
                state.record_source_document(doc_with_blocks(source_rev, make_all_blocks()), |prev_doc, doc| {
                    let _ = stamp_and_probe_document_embeds(
                        &mut pictures,
                        "p1",
                        &reg,
                        prev_doc,
                        doc,
                        None,
                        now,
                        &mut next_wake,
                    );
                });
                assert!(state.published_revision > last_rev);
                last_rev = state.published_revision;
                assert_eq!(state.stream_epoch, initial_epoch);
            }
            assert_stamped_subset_preserved(state.current_doc.as_ref().expect("current_doc"), &stamped_so_far);
        }

        let settled_rev = state.published_revision;
        assert!(!state.record_enrichment(|doc| {
            stamp_and_probe_document_embeds(&mut pictures, "p1", &reg, None, doc, None, now, &mut next_wake)
        }));
        assert_eq!(state.published_revision, settled_rev);

        let subs_before = pictures.probe_submissions();
        source_rev += 1;
        state.record_source_document(doc_with_blocks(source_rev, make_all_blocks()), |prev_doc, doc| {
            let _ =
                stamp_and_probe_document_embeds(&mut pictures, "p1", &reg, prev_doc, doc, None, now, &mut next_wake);
        });
        assert_eq!(pictures.probe_submissions(), subs_before);
        assert_eq!(state.published_revision, settled_rev + 1);
        assert_eq!(state.stream_epoch, initial_epoch);
        assert_stamped_subset_preserved(state.current_doc.as_ref().expect("final doc"), &stamped_so_far);
        assert!(!state.record_enrichment(|doc| {
            stamp_and_probe_document_embeds(&mut pictures, "p1", &reg, None, doc, None, now, &mut next_wake)
        }));
        assert_eq!(state.published_revision, settled_rev + 1);
        pictures.reset();
    }

    #[cfg(unix)]
    #[test]
    fn panel_resize_preserves_stamps_across_block_id_shift_and_cache_eviction() {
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

        // Evict `chart.png` completely from the probe cache.
        evict_panel_probe_cache(&mut publisher, "p1", now);
        assert_eq!(
            publisher.pictures.cached_dimensions("p1", &AssetRef::new("chart.png")),
            None
        );

        // Simulate a panel resize: re-wrapped lines shift the image embed from BlockId(10) to
        // BlockId(42) with raw (0, 0) parser dimensions.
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

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn clear_removes_and_re_added_picture_recovers_stamp_and_detects_file_change() {
        let dir = TempDir::new().expect("dir");
        fs::write(dir.path().join("kept.png"), make_png(320, 240)).expect("write kept");
        fs::write(dir.path().join("replaced.png"), make_png(500, 300)).expect("write replaced");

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

        // Re-add `kept.png` while still hot in the LRU cache: stamps immediately without re-probing.
        let subs_before = publisher.pictures.probe_submissions();
        push_worker_doc(&mut publisher, 3, doc_with_blocks(3, vec![image_block(10, "kept.png")]));
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_readd, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(publisher.pictures.probe_submissions(), subs_before);
        assert_eq!(apply_for_subscriber(&out_readd, 7, &mut rx), 1);
        let doc_readd = home_current_doc(&publisher);
        let kept_embed = find_block_embed_by_index(&doc_readd.blocks[0], 0).expect("kept");
        assert_eq!((kept_embed.width, kept_embed.height), (320, 240));

        // Evict `replaced.png` while it is absent, overwrite it on disk with new dimensions,
        // and re-add it: re-probing picks up the new file identity and stamps (800, 600).
        evict_panel_probe_cache(&mut publisher, "p1", now);
        fs::write(dir.path().join("replaced.png"), make_png(800, 600)).expect("overwrite replaced");
        push_worker_doc(
            &mut publisher,
            4,
            doc_with_blocks(4, vec![image_block(10, "kept.png"), image_block(20, "replaced.png")]),
        );
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_reprobe, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out_reprobe, 7, &mut rx), 1);
        // `kept.png` stayed stamped (320, 240) via carry-forward even though cache was evicted!
        let doc_mid = home_current_doc(&publisher);
        let kept_mid = find_block_embed_by_index(&doc_mid.blocks[0], 0).expect("kept mid");
        assert_eq!((kept_mid.width, kept_mid.height), (320, 240));

        wait_for_wakes(&wakes, 3);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out_final, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out_final, 7, &mut rx), 1);
        let doc_final = home_current_doc(&publisher);
        let replaced_embed = find_block_embed_by_index(&doc_final.blocks[1], 0).expect("replaced");
        assert_eq!((replaced_embed.width, replaced_embed.height), (800, 600));
        assert_eq!(rx.document().as_deref(), Some(doc_final.as_ref()));
        assert_eq!(publisher.panel_stream_epoch("p1"), Some(epoch));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn new_epoch_from_source_reset_carries_forward_stamps_for_surviving_pictures() {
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
        let mut rx = RemoteConversationState::new();
        let mut now = Instant::now();

        subscribe_panel(&mut publisher, &reg, 7, 0, 0);
        push_worker_doc(
            &mut publisher,
            1,
            doc_with_blocks(5, vec![image_block(10, "chart.png")]),
        );
        let (out1, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out1, 7, &mut rx), 1);
        let old_epoch = rx.stream_epoch();

        wait_for_wakes(&wakes, 1);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 7, &mut rx), 1);

        // Evict `chart.png` from the probe cache before the upstream source revision resets.
        evict_panel_probe_cache(&mut publisher, "p1", now);

        // Worker emits source rev 1 (< 5), triggering a new stream epoch while `chart.png` survives.
        let subs_before = publisher.pictures.probe_submissions();
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(1, vec![image_block(10, "chart.png")]),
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
        let embed = find_block_embed_by_index(&home_new.blocks[0], 0).expect("embed");
        assert_eq!((embed.width, embed.height), (640, 360));
        assert_eq!(rx.document().as_deref(), Some(home_new.as_ref()));

        publisher.reset();
    }

    #[cfg(unix)]
    #[test]
    fn resume_from_old_revision_after_eviction_keeps_monotonic_stamps() {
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
        let mut rx_old_delta = RemoteConversationState::new();
        let mut rx_stamped_delta = RemoteConversationState::new();
        let mut rx_evicted_history = RemoteConversationState::new();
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

        // Probe completes -> rev 2 (stamped). Subscriber 11 receives rev 2.
        wait_for_wakes(&wakes, 1);
        subscribe_panel(&mut publisher, &reg, 11, 0, 0);
        now += CONVERSATION_MIN_UPDATE_INTERVAL;
        let (out2, _) = publisher.step(TEST_NODE_ID, &[&reg], &wake_hook, now);
        assert_eq!(apply_for_subscriber(&out2, 11, &mut rx_stamped_delta), 1);

        // Evict `chart.png` from probe cache, then publish rev 3 with raw (0, 0) embed.
        evict_panel_probe_cache(&mut publisher, "p1", now);
        push_worker_doc(
            &mut publisher,
            2,
            doc_with_blocks(2, vec![image_block(10, "chart.png"), text_block(20, "after eviction")]),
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
        assert_eq!(apply_for_subscriber(&out3, 12, &mut rx_evicted_history), 1);

        let home_rev3 = home_current_doc(&publisher);
        for rx in [&rx_old_delta, &rx_stamped_delta, &rx_evicted_history] {
            assert_eq!(rx.stream_epoch(), epoch);
            assert_eq!(rx.document().as_deref(), Some(home_rev3.as_ref()));
            let doc = rx.document().expect("doc");
            let embed = find_block_embed_by_index(&doc.blocks[0], 0).expect("embed");
            assert_eq!((embed.width, embed.height), (640, 360));
        }

        publisher.reset();
    }
}
