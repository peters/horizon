//! `conversation-pictures-v1` picture request handling and dimension stamps for
//! [`super::ConversationPublisher`].
//!
//! The model of the stamps, the transition table and the limits are in
//! [`crate::sync::conversation::pictures`] (module `stamps`). This module connects that model to
//! the publisher. It reads the allowed roots of each panel, gives observation jobs to the picture
//! worker, and applies the job results. The panel step in the parent module publishes a new
//! revision when a stamp changed. All of this runs on the publisher thread, which reads no
//! picture file.

use std::collections::HashMap;
use std::time::Instant;

use horizon_conversation::EmbedKind;
use horizon_sync_protocol::{
    ConversationPictureCancel, ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload,
    conversation_picture_error_chunk, find_block_embed_by_index,
};

use super::{ConversationPublisher, PanelConversationState, effective_asset_source};
use crate::conversation_assets::PanelConversationAssetSource;
use crate::panel::conversation::RepaintHook;
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::pictures::ConversationPictureService;

/// Inputs to bring the picture stamps of a panel in step with a new worker document.
pub(super) struct PictureStampInput<'a> {
    /// Panel-owned inputs to the allowed roots of the document.
    pub(super) source: &'a PanelConversationAssetSource,
    /// Highest job sequence number that the picture service gave out up to now.
    pub(super) issued_seq: u64,
    pub(super) now: Instant,
}

impl PanelConversationState {
    /// Give the picture stamps the allowed roots of the panel as they are at this time.
    ///
    /// The registration of a panel can change (for example a new attached file) with no new
    /// worker document. `step` calls this before it applies job results, so a result that a job
    /// computed under other roots is stale when it is applied.
    pub(super) fn sync_picture_roots(&mut self, source: &PanelConversationAssetSource, issued_seq: u64, now: Instant) {
        if self.pictures.is_empty() {
            return;
        }
        let Some(doc) = self.current_doc.as_deref() else {
            return;
        };
        let roots = source.roots_for_document(doc);
        self.pictures.sync_roots(roots, issued_seq, now);
    }

    /// Give the picture worker an observation job for each picture of this panel that is due.
    pub(super) fn queue_picture_observations(
        &mut self,
        pictures: &mut ConversationPictureService,
        panel_id: &str,
        wake: &RepaintHook,
        now: Instant,
        next_wake: &mut Option<Instant>,
    ) {
        let next_due = self.pictures.queue_due(now, |asset, roots| {
            pictures.submit_observation(panel_id, asset, roots, now, Some(wake))
        });
        if let Some(due) = next_due {
            *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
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

        let Some(state) = self.panels.get_mut(&req.panel_id) else {
            return err(ConversationPictureOutcome::NotAllowed);
        };
        if !state.subscribers.contains_key(&req.subscriber_id) {
            return err(ConversationPictureOutcome::NotAllowed);
        }
        if state.stream_epoch != req.stream_epoch {
            return err(ConversationPictureOutcome::NotFound);
        }
        let Some(resolved) = state.document_for_embed(req.subscriber_id, req.revision, req.block_id, req.embed_index)
        else {
            return err(ConversationPictureOutcome::NotFound);
        };
        let Some(block) = resolved.document.blocks.iter().find(|b| b.id.line() == req.block_id) else {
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
        let source = effective_asset_source(self.upload_policy.as_ref(), node_id, reg);
        let roots = resolved.picture_roots(&source);
        let asset = embed.asset.clone();
        // The decoded dimensions are a result for the stamps only if this request resolves the
        // asset under the current roots of the panel. An older revision can have other roots.
        let report_dimensions = state.pictures.observes_under(&roots);

        self.pictures
            .submit_request(
                req.node_id.clone(),
                req.panel_id.clone(),
                req.request_id,
                req.subscriber_id,
                asset,
                roots,
                req.max_side,
                report_dimensions,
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

    /// Poll completed picture jobs. Applies each job result to the stamps of its panel and
    /// returns the ready picture chunks.
    ///
    /// First reads the allowed roots of each panel again from `panels`, so each result is
    /// compared with the roots of this step. `step` calls this before it steps the panels, and
    /// the panel step publishes the stamp changes (`publish_due_picture_stamps`).
    pub(super) fn poll_picture_results(
        &mut self,
        node_id: &str,
        panels: &HashMap<&str, &SyncPanelRegistration>,
        now: Instant,
    ) -> Vec<EnvelopePayload> {
        let issued_seq = self.pictures.issued_seq();
        for (panel_id, state) in &mut self.panels {
            if let Some(reg) = panels.get(panel_id.as_str()) {
                let source = effective_asset_source(self.upload_policy.as_ref(), node_id, reg);
                state.sync_picture_roots(&source, issued_seq, now);
            }
        }
        let (payloads, reports) = self.pictures.poll(now);
        for report in reports {
            let Some(state) = self.panels.get_mut(&report.panel_id) else {
                continue;
            };
            if state.pictures.apply(&report.asset, report.seq, report.event, now) {
                state.stamps_unpublished = true;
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
        CONVERSATION_PICTURE_MAX_SIDE, ConversationPictureOutcome, ConversationPictureRequest, EnvelopePayload,
        PanelKind as SyncPanelKind,
    };
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;
    use crate::conversation_assets::{
        ConversationImageWorker, ImageLoadFailure, ImageLoadPhase, ImageWorkerPayload, MAX_CONVERSATION_ASSET_BYTES,
        PanelConversationAssetSource, PanelUploadScope, panel_conversation_asset_roots_with_upload,
    };
    use crate::picture::MAX_PICTURE_SIDE;
    use crate::sync::conversation::publisher::{PanelConversationState, SubscriberSendState};
    use crate::sync::panel_upload::{OLD_UPLOADS, node_folder, panel_folder, upload_root};
    use crate::{Panel, PanelContent, PanelId, PanelKind, Terminal, WorkspaceId};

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

    fn doc_with_image_and_sent(asset: AssetRef, agent_sent_files: Vec<AssetRef>) -> ConversationDocument {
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
            revision: 1,
            agent_sent_files,
            ..ConversationDocument::default()
        }
    }

    fn run_desktop_verdict(
        panel: &Panel,
        doc: &ConversationDocument,
        asset: &AssetRef,
        panel_upload: Option<PanelUploadScope>,
    ) -> PictureVerdict {
        let roots = panel_conversation_asset_roots_with_upload(panel, doc, panel_upload);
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
                    Err(
                        ImageLoadFailure::Missing
                        | ImageLoadFailure::Transient
                        | ImageLoadFailure::RequestRefused
                        | ImageLoadFailure::UnsupportedByHome
                        | ImageLoadFailure::StreamNotReady,
                    ) => PictureVerdict::NotFound,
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
        panel_upload: Option<PanelUploadScope>,
    ) -> PictureVerdict {
        let mut reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Claude, None);
        // Set `file_working_dir` intentionally to a decoy (such as `.` or another dir)
        // to prove conversation picture serving never falls back to `file_working_dir`.
        reg.file_working_dir = decoy_file_working_dir;
        reg.conversation_assets = PanelConversationAssetSource::from_panel_with_upload(panel, panel_upload);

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
                    .poll_picture_results("node-1", &HashMap::new(), Instant::now())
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
        agent_sent_files: Vec<AssetRef>,
        panel_upload: Option<PanelUploadScope>,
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
                agent_sent_files: Vec::new(),
                panel_upload: None,
                transient: false,
                decoy_file_working_dir,
                asset: asset.into(),
                expected,
            }
        }
    }

    #[cfg(unix)]
    struct UploadParityFixture {
        home_dir: PathBuf,
        own_scope: PanelUploadScope,
        wrong_uid_scope: PanelUploadScope,
        own_dir: PathBuf,
        other_dir: PathBuf,
        node_dir: String,
        own_panel_dir: String,
        other_panel_dir: String,
        own_png: PathBuf,
        own_old_png: PathBuf,
        other_png: PathBuf,
        other_old_png: PathBuf,
        own_non_image: PathBuf,
        own_huge: PathBuf,
        own_part: PathBuf,
        own_foreign: PathBuf,
        own_symlink_abs: PathBuf,
        own_symlink_rel: PathBuf,
    }

    #[cfg(unix)]
    fn create_private_dir(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt as _;

        fs::create_dir_all(path).expect("mkdir private");
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    }

    #[cfg(unix)]
    fn build_upload_parity_fixture(base: &std::path::Path, outside_png: &std::path::Path) -> UploadParityFixture {
        let home_dir = base.join("home");
        fs::create_dir_all(&home_dir).expect("mkdir home");
        let root = upload_root(&home_dir, None);
        let node_dir = node_folder("node-1").expect("node folder");
        let own_panel_dir = panel_folder("node-1", "p1").expect("own panel folder");
        let other_panel_dir = panel_folder("node-1", "p2").expect("other panel folder");

        let horizon_dir = root.parent().expect("horizon cache parent");
        fs::create_dir_all(horizon_dir).expect("mkdir horizon cache");
        create_private_dir(&root);
        create_private_dir(&root.join(&node_dir));
        let own_dir = root.join(&node_dir).join(&own_panel_dir);
        let other_dir = root.join(&node_dir).join(&other_panel_dir);
        create_private_dir(&own_dir);
        create_private_dir(&other_dir);
        fs::create_dir_all(own_dir.join("sub")).expect("mkdir own sub");

        let old_root = home_dir.join(OLD_UPLOADS);
        create_private_dir(&old_root);
        let own_old_dir = old_root.join(&own_panel_dir);
        let other_old_dir = old_root.join(&other_panel_dir);
        create_private_dir(&own_old_dir);
        create_private_dir(&other_old_dir);

        let own_png = own_dir.join("11111111-1111-4111-8111-111111111111.png");
        fs::write(&own_png, make_png(32, 24)).expect("write own upload");
        let own_old_png = own_old_dir.join("22222222-2222-4222-8222-222222222222.png");
        fs::write(&own_old_png, make_png(24, 20)).expect("write legacy own upload");
        let other_png = other_dir.join("33333333-3333-4333-8333-333333333333.png");
        fs::write(&other_png, make_png(24, 24)).expect("write other panel upload");
        let other_old_png = other_old_dir.join("34343434-3434-4343-8343-343434343434.png");
        fs::write(&other_old_png, make_png(24, 24)).expect("write legacy other panel upload");

        let rel_upload_root = root.strip_prefix(&home_dir).expect("upload root under home");
        std::os::unix::fs::symlink(rel_upload_root, home_dir.join("rel-upload-alias")).expect("rel upload alias");
        std::os::unix::fs::symlink(OLD_UPLOADS, home_dir.join("rel-old-upload-alias")).expect("rel old alias");
        std::os::unix::fs::symlink(&other_dir, home_dir.join("sent-other-upload-alias")).expect("sent other alias");
        let own_non_image = own_dir.join("44444444-4444-4444-8444-444444444444.png");
        fs::write(&own_non_image, b"plain text inside upload folder").expect("write non-image upload");
        let own_huge = own_dir.join("55555555-5555-4555-8555-555555555555.png");
        File::create(&own_huge)
            .expect("create huge upload")
            .set_len(MAX_CONVERSATION_ASSET_BYTES + 1)
            .expect("set_len huge upload");
        let own_part = own_dir.join(".66666666-6666-4666-8666-666666666666.part");
        fs::write(&own_part, make_png(16, 16)).expect("write part upload");
        let own_foreign = own_dir.join("readme.png");
        fs::write(&own_foreign, make_png(16, 16)).expect("write foreign upload");

        let own_symlink_abs = own_dir.join("77777777-7777-4777-8777-777777777777.png");
        std::os::unix::fs::symlink(outside_png, &own_symlink_abs).expect("symlink abs");
        let own_symlink_rel = own_dir.join("88888888-8888-4888-8888-888888888888.png");
        std::os::unix::fs::symlink("../../../../../outside/secret.png", &own_symlink_rel).expect("symlink rel");

        let own_scope =
            PanelUploadScope::new(Some(root), Some(home_dir.clone()), "node-1", "p1").expect("own upload scope");
        let wrong_uid_scope = own_scope
            .clone()
            .with_expected_uid(own_scope.expected_uid().wrapping_add(1));

        UploadParityFixture {
            home_dir,
            own_scope,
            wrong_uid_scope,
            own_dir,
            other_dir,
            node_dir,
            own_panel_dir,
            other_panel_dir,
            own_png,
            own_old_png,
            other_png,
            other_old_png,
            own_non_image,
            own_huge,
            own_part,
            own_foreign,
            own_symlink_abs,
            own_symlink_rel,
        }
    }

    #[cfg(unix)]
    fn make_upload_parity_case(
        name: &'static str,
        launch_cwd: Option<PathBuf>,
        decoy_cwd: Option<PathBuf>,
        scope: &PanelUploadScope,
        asset: String,
        expected: PictureVerdict,
    ) -> ParityCase {
        let mut case = ParityCase::new(name, launch_cwd, decoy_cwd, asset, expected);
        case.panel_upload = Some(scope.clone());
        case
    }

    #[cfg(unix)]
    fn append_upload_allow_and_isolation_cases(
        cases: &mut Vec<ParityCase>,
        work_dir: &std::path::Path,
        fixture: &UploadParityFixture,
    ) {
        let cwd = Some(work_dir.to_path_buf());
        let tilde_own = format!(
            "~/{}",
            fixture
                .own_png
                .strip_prefix(&fixture.home_dir)
                .expect("own upload under home")
                .display()
        );
        let mut other_via_sent = make_upload_parity_case(
            "another_panels_upload_refused_even_if_agent_sent",
            cwd.clone(),
            cwd.clone(),
            &fixture.own_scope,
            fixture.other_png.display().to_string(),
            PictureVerdict::NotAllowed,
        );
        other_via_sent
            .agent_sent_files
            .push(AssetRef::new(fixture.other_png.display().to_string()));

        let mut transient_upload = make_upload_parity_case(
            "transient_panel_refuses_own_upload",
            cwd.clone(),
            cwd.clone(),
            &fixture.own_scope,
            fixture.own_png.display().to_string(),
            PictureVerdict::NotAllowed,
        );
        transient_upload.transient = true;

        for (name, launch_cwd, asset, expected) in [
            (
                "own_upload_served",
                cwd.clone(),
                fixture.own_png.display().to_string(),
                PictureVerdict::Allow,
            ),
            (
                "own_upload_tilde_path_served",
                cwd.clone(),
                tilde_own,
                PictureVerdict::Allow,
            ),
            (
                "own_legacy_upload_served",
                cwd.clone(),
                fixture.own_old_png.display().to_string(),
                PictureVerdict::Allow,
            ),
            (
                "another_panels_upload_refused",
                cwd.clone(),
                fixture.other_png.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            (
                "another_panels_upload_refused_when_launch_cwd_is_home",
                Some(fixture.home_dir.clone()),
                fixture.other_png.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            (
                "another_panels_legacy_upload_refused_when_launch_cwd_is_home",
                Some(fixture.home_dir.clone()),
                fixture.other_old_png.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
        ] {
            cases.push(make_upload_parity_case(
                name,
                launch_cwd,
                cwd.clone(),
                &fixture.own_scope,
                asset,
                expected,
            ));
        }

        cases.extend([other_via_sent, transient_upload]);
        append_upload_alias_isolation_cases(cases, work_dir, fixture);
        #[cfg(target_os = "macos")]
        {
            append_macos_case_parity_cases(cases, work_dir, fixture);
            append_macos_nfd_parity_cases(cases, work_dir, fixture);
        }
    }

    #[cfg(unix)]
    fn append_upload_alias_isolation_cases(
        cases: &mut Vec<ParityCase>,
        work_dir: &std::path::Path,
        fixture: &UploadParityFixture,
    ) {
        let cwd = Some(work_dir.to_path_buf());
        for (name, launch_cwd, asset) in [
            (
                "another_panels_upload_via_relative_symlink_in_home_refused",
                Some(fixture.home_dir.clone()),
                format!(
                    "rel-upload-alias/{}/{}/33333333-3333-4333-8333-333333333333.png",
                    fixture.node_dir, fixture.other_panel_dir
                ),
            ),
            (
                "another_panels_legacy_upload_via_relative_symlink_in_home_refused",
                Some(fixture.home_dir.clone()),
                format!(
                    "rel-old-upload-alias/{}/34343434-3434-4343-8343-343434343434.png",
                    fixture.other_panel_dir
                ),
            ),
            (
                "another_panels_upload_refused_when_launch_cwd_is_other_panel_dir",
                Some(fixture.other_dir.clone()),
                "33333333-3333-4333-8333-333333333333.png".to_owned(),
            ),
        ] {
            cases.push(make_upload_parity_case(
                name,
                launch_cwd,
                cwd.clone(),
                &fixture.own_scope,
                asset,
                PictureVerdict::NotAllowed,
            ));
        }

        let sent_symlink_other = fixture
            .home_dir
            .join("sent-other-upload-alias/33333333-3333-4333-8333-333333333333.png");
        let mut other_via_sent_symlink = make_upload_parity_case(
            "another_panels_upload_via_symlink_ancestor_in_agent_sent_refused",
            cwd.clone(),
            cwd,
            &fixture.own_scope,
            sent_symlink_other.display().to_string(),
            PictureVerdict::NotAllowed,
        );
        other_via_sent_symlink
            .agent_sent_files
            .push(AssetRef::new(sent_symlink_other.display().to_string()));
        cases.push(other_via_sent_symlink);
    }

    #[cfg(target_os = "macos")]
    fn append_macos_case_parity_cases(
        cases: &mut Vec<ParityCase>,
        work_dir: &std::path::Path,
        fixture: &UploadParityFixture,
    ) {
        let cwd = Some(work_dir.to_path_buf());
        let home_cwd = Some(fixture.home_dir.clone());
        let cur_changed_rel = format!(
            "library/caches/Horizon/panel-files/{}/{}/33333333-3333-4333-8333-333333333333.png",
            fixture.node_dir, fixture.other_panel_dir
        );
        let cur_changed_abs = format!("{}/{cur_changed_rel}", fixture.home_dir.display());
        let old_changed_rel = format!(
            ".HORIZON-panel-files/{}/34343434-3434-4343-8343-343434343434.png",
            fixture.other_panel_dir
        );
        let old_changed_abs = format!("{}/{old_changed_rel}", fixture.home_dir.display());
        let own_cur_changed_abs = format!(
            "{}/library/caches/Horizon/panel-files/{}/{}/11111111-1111-4111-8111-111111111111.png",
            fixture.home_dir.display(),
            fixture.node_dir,
            fixture.own_panel_dir
        );
        let own_old_changed_abs = format!(
            "{}/.HORIZON-panel-files/{}/22222222-2222-4222-8222-222222222222.png",
            fixture.home_dir.display(),
            fixture.own_panel_dir
        );

        for (name, asset, expected) in [
            (
                "macos_own_upload_changed_case_abs_served",
                own_cur_changed_abs,
                PictureVerdict::Allow,
            ),
            (
                "macos_own_legacy_upload_changed_case_abs_served",
                own_old_changed_abs,
                PictureVerdict::Allow,
            ),
            (
                "macos_other_upload_changed_case_abs_when_cwd_is_home",
                cur_changed_abs.clone(),
                PictureVerdict::NotAllowed,
            ),
            (
                "macos_other_upload_changed_case_rel_when_cwd_is_home",
                cur_changed_rel,
                PictureVerdict::NotAllowed,
            ),
            (
                "macos_other_legacy_upload_changed_case_abs_when_cwd_is_home",
                old_changed_abs,
                PictureVerdict::NotAllowed,
            ),
            (
                "macos_other_legacy_upload_changed_case_rel_when_cwd_is_home",
                old_changed_rel,
                PictureVerdict::NotAllowed,
            ),
        ] {
            cases.push(make_upload_parity_case(
                name,
                home_cwd.clone(),
                cwd.clone(),
                &fixture.own_scope,
                asset,
                expected,
            ));
        }

        let mut changed_case_sent = make_upload_parity_case(
            "macos_other_upload_changed_case_refused_even_if_agent_sent",
            cwd.clone(),
            cwd,
            &fixture.own_scope,
            cur_changed_abs.clone(),
            PictureVerdict::NotAllowed,
        );
        changed_case_sent.agent_sent_files.push(AssetRef::new(cur_changed_abs));
        cases.push(changed_case_sent);
    }

    #[cfg(target_os = "macos")]
    fn append_macos_nfd_parity_cases(
        cases: &mut Vec<ParityCase>,
        work_dir: &std::path::Path,
        fixture: &UploadParityFixture,
    ) {
        let cwd = Some(work_dir.to_path_buf());
        let nfc_parent = fixture.home_dir.parent().expect("fixture base");
        let composed_home = nfc_parent.join("caf\u{00e9}");
        let decomposed_home = nfc_parent.join("cafe\u{0301}");
        fs::create_dir_all(&composed_home).expect("mkdir nfc home");
        let nfc_root = upload_root(&composed_home, None);
        let nfc_other_dir = nfc_root.join(&fixture.node_dir).join(&fixture.other_panel_dir);
        fs::create_dir_all(nfc_root.parent().expect("nfc horizon")).expect("mkdir nfc horizon");
        for private_dir in [&nfc_root, &nfc_root.join(&fixture.node_dir), &nfc_other_dir] {
            create_private_dir(private_dir);
        }
        let nfc_old_root = composed_home.join(OLD_UPLOADS);
        let nfc_old_other = nfc_old_root.join(&fixture.other_panel_dir);
        for private_dir in [&nfc_old_root, &nfc_old_other] {
            create_private_dir(private_dir);
        }
        fs::write(
            nfc_other_dir.join("35353535-3535-4535-8535-353535353535.png"),
            make_png(20, 20),
        )
        .expect("write nfc cur upload");
        fs::write(
            nfc_old_other.join("36363636-3636-4636-8636-363636363636.png"),
            make_png(20, 20),
        )
        .expect("write nfc old upload");
        let nfc_own_scope =
            PanelUploadScope::new(Some(nfc_root), Some(composed_home), "node-1", "p1").expect("nfc own scope");
        let nfd_cur_abs = format!(
            "{}/Library/Caches/horizon/panel-files/{}/{}/35353535-3535-4535-8535-353535353535.png",
            decomposed_home.display(),
            fixture.node_dir,
            fixture.other_panel_dir
        );
        let nfd_old_abs = format!(
            "{}/.horizon-panel-files/{}/36363636-3636-4636-8636-363636363636.png",
            decomposed_home.display(),
            fixture.other_panel_dir
        );
        for (name, asset) in [
            (
                "macos_other_upload_nfd_ancestor_refused_when_cwd_is_parent",
                nfd_cur_abs,
            ),
            (
                "macos_other_legacy_upload_nfd_ancestor_refused_when_cwd_is_parent",
                nfd_old_abs,
            ),
        ] {
            cases.push(make_upload_parity_case(
                name,
                Some(nfc_parent.to_path_buf()),
                cwd.clone(),
                &nfc_own_scope,
                asset,
                PictureVerdict::NotAllowed,
            ));
        }
    }

    #[cfg(unix)]
    fn append_upload_escape_and_type_cases(
        cases: &mut Vec<ParityCase>,
        work_dir: &std::path::Path,
        fixture: &UploadParityFixture,
    ) {
        let cwd = Some(work_dir.to_path_buf());
        let parent_to_other = format!(
            "{}/../{}/33333333-3333-4333-8333-333333333333.png",
            fixture.own_dir.display(),
            fixture.other_panel_dir
        );
        let parent_back_to_own = format!(
            "{}/../{}/11111111-1111-4111-8111-111111111111.png",
            fixture.own_dir.display(),
            fixture.own_panel_dir
        );
        let subdir_parent_to_own = format!(
            "{}/sub/../11111111-1111-4111-8111-111111111111.png",
            fixture.own_dir.display()
        );
        for (name, scope, asset, expected) in [
            (
                "upload_path_with_parent_dir_to_other_panel_refused",
                &fixture.own_scope,
                parent_to_other,
                PictureVerdict::NotAllowed,
            ),
            (
                "upload_path_with_parent_dir_back_to_own_panel_refused",
                &fixture.own_scope,
                parent_back_to_own,
                PictureVerdict::NotAllowed,
            ),
            (
                "upload_path_with_subdir_parent_dir_refused",
                &fixture.own_scope,
                subdir_parent_to_own,
                PictureVerdict::NotAllowed,
            ),
            (
                "upload_symlink_out_absolute_refused",
                &fixture.own_scope,
                fixture.own_symlink_abs.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            (
                "upload_symlink_out_relative_refused",
                &fixture.own_scope,
                fixture.own_symlink_rel.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            (
                "upload_non_image_bytes_refused",
                &fixture.own_scope,
                fixture.own_non_image.display().to_string(),
                PictureVerdict::NotAPicture,
            ),
            (
                "upload_oversized_refused",
                &fixture.own_scope,
                fixture.own_huge.display().to_string(),
                PictureVerdict::TooLarge,
            ),
            (
                "own_upload_wrong_owner_refused",
                &fixture.wrong_uid_scope,
                fixture.own_png.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            (
                "upload_part_file_refused",
                &fixture.own_scope,
                fixture.own_part.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
            (
                "upload_foreign_name_refused",
                &fixture.own_scope,
                fixture.own_foreign.display().to_string(),
                PictureVerdict::NotAllowed,
            ),
        ] {
            cases.push(make_upload_parity_case(
                name,
                cwd.clone(),
                cwd.clone(),
                scope,
                asset,
                expected,
            ));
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

        let mut cases = build_parity_cases(&work_dir, &outside_dir, &inside_png, &outside_png, &attached_png);
        #[cfg(unix)]
        {
            let upload_fixture = build_upload_parity_fixture(tmp.path(), &outside_png);
            append_upload_allow_and_isolation_cases(&mut cases, &work_dir, &upload_fixture);
            append_upload_escape_and_type_cases(&mut cases, &work_dir, &upload_fixture);
        }
        for case in cases {
            let panel = make_panel(case.launch_cwd, &case.attached, case.transient);
            let asset = AssetRef::new(case.asset);
            let doc = doc_with_image_and_sent(asset.clone(), case.agent_sent_files);
            let desktop = run_desktop_verdict(&panel, &doc, &asset, case.panel_upload.clone());
            let home = run_home_server_verdict(&panel, &doc, case.decoy_file_working_dir, case.panel_upload);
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

    #[cfg(unix)]
    #[test]
    fn non_image_embed_in_own_upload_folder_returns_not_a_picture() {
        let tmp = TempDir::new().expect("tempdir");
        let work_dir = tmp.path().join("work");
        let outside_dir = tmp.path().join("outside");
        fs::create_dir_all(&work_dir).expect("mkdir work");
        fs::create_dir_all(&outside_dir).expect("mkdir outside");
        let outside_png = outside_dir.join("secret.png");
        fs::write(&outside_png, make_png(8, 8)).expect("write outside");
        let fixture = build_upload_parity_fixture(tmp.path(), &outside_png);

        let own_txt = fixture.own_dir.join("99999999-9999-4999-8999-999999999999.txt");
        fs::write(&own_txt, b"notes").expect("write txt upload");

        let doc = ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(10),
                body: BlockBody::Person(vec![Node::Embed(Embed {
                    kind: EmbedKind::Other("txt".into()),
                    asset: AssetRef::new(own_txt.display().to_string()),
                    width: 0,
                    height: 0,
                    fallback: "notes.txt".into(),
                })]),
            }],
            revision: 1,
            ..ConversationDocument::default()
        };
        let panel = make_panel(Some(work_dir), &[], false);
        let verdict = run_home_server_verdict(&panel, &doc, None, Some(fixture.own_scope));
        assert_eq!(verdict, PictureVerdict::NotAPicture);
    }

    fn run_desktop_verdict_for_source(
        source: &PanelConversationAssetSource,
        doc: &ConversationDocument,
        asset: &AssetRef,
    ) -> PictureVerdict {
        let roots = source.roots_for_document(doc);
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
                    Err(other) => panic!("unexpected desktop failure: {other:?}"),
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("desktop worker timed out for {}", asset.as_str());
    }

    fn run_home_verdict_for_source(source: PanelConversationAssetSource, doc: &ConversationDocument) -> PictureVerdict {
        let mut reg = SyncPanelRegistration::new("p1", "w1", "Agent", SyncPanelKind::Agy, None);
        reg.conversation_assets = source;
        let mut publisher = ConversationPublisher::default();
        let mut state = PanelConversationState::new(PanelId(1), AgentKind::Agy, 1);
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
                    .poll_picture_results("node-1", &HashMap::new(), Instant::now())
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
            other => panic!("unexpected home outcome: {other:?}"),
        }
    }

    #[test]
    fn desktop_and_home_picture_resolver_agent_output_dir_parity() {
        let tmp = TempDir::new().expect("tempdir");
        let work_dir = tmp.path().join("work");
        let agent_out = tmp.path().join("agent-brain");
        let outside = tmp.path().join("outside");
        for dir in [&work_dir, &agent_out, &outside] {
            fs::create_dir_all(dir).expect("mkdir");
        }

        let valid_png = agent_out.join("capture.png");
        fs::write(&valid_png, make_png(24, 16)).expect("write valid");
        let non_image = agent_out.join("notes.png");
        fs::write(&non_image, b"plain text").expect("write non-image");
        let secret = outside.join("secret.png");
        fs::write(&secret, make_png(16, 16)).expect("write secret");
        #[cfg(unix)]
        let escape = {
            let link = agent_out.join("escape.png");
            std::os::unix::fs::symlink(&secret, &link).expect("symlink");
            link
        };

        let check_source =
            |source: PanelConversationAssetSource, asset_path: &std::path::Path, expected: PictureVerdict| {
                let asset = AssetRef::new(asset_path.display().to_string());
                let doc = doc_with_image_and_sent(asset.clone(), Vec::new());
                let desktop = run_desktop_verdict_for_source(&source, &doc, &asset);
                let home = run_home_verdict_for_source(source, &doc);
                assert_eq!(desktop, expected, "desktop mismatch for {}", asset_path.display());
                assert_eq!(home, desktop, "home mismatch for {}", asset_path.display());
            };

        let local = PanelConversationAssetSource::local(Some(work_dir), Vec::new())
            .with_agent_output_dirs(vec![agent_out.clone()]);
        check_source(local.clone(), &valid_png, PictureVerdict::Allow);
        check_source(local.clone(), &non_image, PictureVerdict::NotAPicture);
        check_source(local.clone(), &secret, PictureVerdict::NotAllowed);
        #[cfg(unix)]
        check_source(local, &escape, PictureVerdict::NotAllowed);

        let disallowed = PanelConversationAssetSource::disallowed().with_agent_output_dirs(vec![agent_out]);
        check_source(disallowed, &valid_png, PictureVerdict::NotAllowed);
    }

    // The tests use a Unix shell and Unix links.
    #[cfg(unix)]
    mod stamps;
}
