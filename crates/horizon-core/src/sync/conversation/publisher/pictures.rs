//! `conversation-pictures-v1` document dimension stamping and picture request handling
//! for [`super::ConversationPublisher`].

use std::sync::Arc;
use std::time::Instant;

use horizon_conversation::{BlockBody, ConversationDocument, EmbedKind, Node};
use horizon_sync_protocol::{
    ConversationPictureCancel, ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload,
    conversation_picture_error_chunk, find_block_embed_by_index,
};

use super::ConversationPublisher;
use crate::panel::conversation::RepaintHook;
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::pictures::ConversationPictureService;

/// Stamp already-probed original pixel dimensions onto image embeds in `doc`, and queue
/// non-blocking header probes for any remaining unprobed image embeds.
///
/// Returns `true` if at least one embed's `(width, height)` changed in `doc`.
pub(super) fn stamp_and_probe_document_embeds(
    pictures: &mut ConversationPictureService,
    panel_id: &str,
    reg: &SyncPanelRegistration,
    doc: &mut Arc<ConversationDocument>,
    wake: Option<&RepaintHook>,
) -> bool {
    let mut missing_probes = Vec::new();
    let mut updates = Vec::new();

    for (block_idx, block) in doc.blocks.iter().enumerate() {
        if let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &block.body {
            let mut embed_idx = 0usize;
            collect_embed_updates(
                pictures,
                panel_id,
                nodes,
                block_idx,
                &mut embed_idx,
                &mut updates,
                &mut missing_probes,
            );
        }
    }

    if !missing_probes.is_empty() {
        let roots = reg.conversation_assets.roots_for_document(doc);
        for asset in missing_probes {
            pictures.ensure_dimension_probe(panel_id, &asset, roots.clone(), wake.cloned());
        }
    }

    if updates.is_empty() {
        return false;
    }

    let doc_mut = Arc::make_mut(doc);
    for (block_idx, target_embed_idx, dims) in updates {
        if let Some(block) = doc_mut.blocks.get_mut(block_idx)
            && let BlockBody::Person(nodes) | BlockBody::Agent(nodes) = &mut block.body
        {
            let mut current = 0usize;
            let _ = apply_embed_dims(nodes, target_embed_idx, dims, &mut current);
        }
    }
    true
}

fn collect_embed_updates(
    pictures: &ConversationPictureService,
    panel_id: &str,
    nodes: &[Node],
    block_idx: usize,
    embed_idx: &mut usize,
    updates: &mut Vec<(usize, usize, [u32; 2])>,
    missing_probes: &mut Vec<horizon_conversation::AssetRef>,
) {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                let idx = *embed_idx;
                *embed_idx = embed_idx.saturating_add(1);
                if embed.kind == EmbedKind::Image && (embed.width == 0 || embed.height == 0) {
                    if let Some(dims) = pictures.cached_dimensions(panel_id, &embed.asset) {
                        updates.push((block_idx, idx, dims));
                    } else if !missing_probes.contains(&embed.asset) {
                        missing_probes.push(embed.asset.clone());
                    }
                }
            }
            Node::Quote(children) => {
                collect_embed_updates(
                    pictures,
                    panel_id,
                    children,
                    block_idx,
                    embed_idx,
                    updates,
                    missing_probes,
                );
            }
            Node::List { items, .. } => {
                for item in items {
                    collect_embed_updates(
                        pictures,
                        panel_id,
                        &item.nodes,
                        block_idx,
                        embed_idx,
                        updates,
                        missing_probes,
                    );
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
}

fn apply_embed_dims(nodes: &mut [Node], target: usize, dims: [u32; 2], current: &mut usize) -> bool {
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                if *current == target {
                    embed.width = dims[0];
                    embed.height = dims[1];
                    return true;
                }
                *current = current.saturating_add(1);
            }
            Node::Quote(children) => {
                if apply_embed_dims(children, target, dims, current) {
                    return true;
                }
            }
            Node::List { items, .. } => {
                for item in items {
                    if apply_embed_dims(&mut item.nodes, target, dims, current) {
                        return true;
                    }
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
    false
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
    ) -> Vec<EnvelopePayload> {
        let (payloads, probed_panels) = self.pictures.poll(now);
        for pid in probed_panels {
            let Some(reg) = panels.iter().find(|p| p.summary.panel_id == pid) else {
                continue;
            };
            let Some(state) = self.panels.get_mut(&pid) else {
                continue;
            };
            let Some(mut doc) = state.current_doc.clone() else {
                continue;
            };
            if stamp_and_probe_document_embeds(&mut self.pictures, &pid, reg, &mut doc, wake) {
                Arc::make_mut(&mut doc).revision = doc.revision.saturating_add(1);
                state.record_document(doc);
            }
        }
        payloads
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use horizon_conversation::{AgentKind, AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, Node};
    use horizon_sync_protocol::{
        CONVERSATION_PICTURE_MAX_SIDE, ConversationPictureFormat, ConversationPictureOutcome,
        ConversationPictureRequest, EnvelopePayload, PanelKind as SyncPanelKind,
    };
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;
    use crate::conversation_assets::{
        ConversationImageWorker, ImageLoadFailure, ImageLoadPhase, ImageWorkerPayload, MAX_CONVERSATION_ASSET_BYTES,
        PanelConversationAssetSource, panel_conversation_asset_roots,
    };
    use crate::picture::MAX_PICTURE_SIDE;
    use crate::sync::conversation::publisher::{PanelConversationState, SubscriberSendState};
    use crate::{Panel, PanelContent, PanelId, PanelKind, Terminal, WorkspaceId};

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
        // First pass queues probe, returns false because dimensions are not cached yet.
        assert!(!stamp_and_probe_document_embeds(
            &mut pictures,
            "p1",
            &reg,
            &mut doc,
            None
        ));

        // Poll until probe finishes.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let (_, probed) = pictures.poll(Instant::now());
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
            None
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
                if let Some(EnvelopePayload::ConversationPictureChunk(chunk)) = publisher
                    .poll_picture_results(&[&reg], None, Instant::now())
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
}
