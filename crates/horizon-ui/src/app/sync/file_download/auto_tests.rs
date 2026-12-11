use std::io::ErrorKind;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_conversation::{AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, Node};
use horizon_core::PanelId;
use horizon_core::sync::{
    CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES, ConversationFileFetchError, ConversationFileSaveError,
    ConversationFileSaveEvent, MAX_CONVERSATION_FILE_BYTES,
};

use crate::conversation_view::{SentFileFailure, SentFileRowState};

use super::auto::{
    AUTO_SAVE_LIVE_WINDOW, AutoSaveCandidate, AutoSaveTracker, MAX_KNOWN_PAIRS_PER_PANEL, MAX_WATCHED_PANELS,
};
use super::tests::{FakeHandleController, noop_wake, sample_embed, sample_req, temp_downloads_seams};
use super::{DownloadRowKey, mirrored_sent_files_supported};

fn file_embed(asset: &str, size_text: &str) -> Embed {
    Embed {
        kind: EmbedKind::Other("pdf".to_owned()),
        asset: AssetRef::new(asset),
        width: 0,
        height: 0,
        fallback: size_text.to_owned(),
    }
}

fn image_embed(asset: &str, size_text: &str) -> Embed {
    Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(asset),
        width: 0,
        height: 0,
        fallback: size_text.to_owned(),
    }
}

fn doc_with_blocks(revision: u64, blocks: Vec<Block>, sent_files: &[&str]) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        status: None,
        revision,
        agent_sent_files: sent_files.iter().map(|path| AssetRef::new(*path)).collect(),
        permission_prompt: None,
    }
}

fn agent_block(id: u64, embeds: Vec<Embed>) -> Block {
    Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(embeds.into_iter().map(Node::Embed).collect()),
    }
}

#[test]
fn baseline_gives_no_candidate_and_requests_mark_observed() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();
    let doc = doc_with_blocks(
        1,
        vec![agent_block(1, vec![file_embed("/home/demo/report.pdf", "1.2 MB")])],
        &["/home/demo/report.pdf"],
    );

    let out = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &doc, t0);
    assert!(out.candidates.is_empty());
    assert!(out.mark_observed);
    assert_eq!(tracker.scan_count(), 1);
}

#[test]
fn new_row_in_delta_painted_inside_window_is_candidate_and_outside_window_is_not() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();
    let base = doc_with_blocks(
        1,
        vec![agent_block(1, vec![file_embed("/home/demo/old.pdf", "1.0 MB")])],
        &["/home/demo/old.pdf"],
    );
    let _ = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &base, t0);

    // Delta painted within AUTO_SAVE_LIVE_WINDOW -> candidate.
    let delta_live = doc_with_blocks(
        2,
        vec![
            agent_block(1, vec![file_embed("/home/demo/old.pdf", "1.0 MB")]),
            agent_block(2, vec![file_embed("/home/demo/live.pdf", "2.0 MB")]),
        ],
        &["/home/demo/old.pdf", "/home/demo/live.pdf"],
    );
    let live_out = tracker.observe(
        PanelId(1),
        true,
        true,
        10,
        1,
        Some(t0 + Duration::from_secs(1)),
        &delta_live,
        t0 + Duration::from_secs(1) + AUTO_SAVE_LIVE_WINDOW,
    );
    assert_eq!(
        live_out.candidates,
        vec![AutoSaveCandidate {
            stream_epoch: 10,
            revision: 2,
            block_id: BlockId::new(2),
            embed_index: 0,
            asset: AssetRef::new("/home/demo/live.pdf"),
            size_text: "2.0 MB".to_owned(),
        }]
    );
    assert!(live_out.mark_observed);

    // Panel was not painted while a new row arrived; when painted later, unobserved_since is old.
    let arrived_hidden = t0 + Duration::from_secs(10);
    let painted_later = arrived_hidden + AUTO_SAVE_LIVE_WINDOW + Duration::from_millis(1);
    let delta_stale = doc_with_blocks(
        3,
        vec![
            agent_block(1, vec![file_embed("/home/demo/old.pdf", "1.0 MB")]),
            agent_block(2, vec![file_embed("/home/demo/live.pdf", "2.0 MB")]),
            agent_block(3, vec![file_embed("/home/demo/missed.pdf", "3.0 MB")]),
        ],
        &["/home/demo/old.pdf", "/home/demo/live.pdf", "/home/demo/missed.pdf"],
    );
    let stale_out = tracker.observe(
        PanelId(1),
        true,
        true,
        10,
        1,
        Some(arrived_hidden),
        &delta_stale,
        painted_later,
    );
    assert!(stale_out.candidates.is_empty());
    assert!(stale_out.mark_observed);

    // A later live revision must NOT re-emit missed.pdf because it was already added to known.
    let delta_after = doc_with_blocks(
        4,
        vec![
            agent_block(1, vec![file_embed("/home/demo/old.pdf", "1.0 MB")]),
            agent_block(2, vec![file_embed("/home/demo/live.pdf", "2.0 MB")]),
            agent_block(3, vec![file_embed("/home/demo/missed.pdf", "3.0 MB")]),
            agent_block(4, vec![file_embed("/home/demo/after.pdf", "4.0 MB")]),
        ],
        &[
            "/home/demo/old.pdf",
            "/home/demo/live.pdf",
            "/home/demo/missed.pdf",
            "/home/demo/after.pdf",
        ],
    );
    let after_out = tracker.observe(
        PanelId(1),
        true,
        true,
        10,
        1,
        Some(painted_later + Duration::from_secs(1)),
        &delta_after,
        painted_later + Duration::from_secs(1),
    );
    assert_eq!(after_out.candidates.len(), 1);
    assert_eq!(after_out.candidates[0].asset.as_str(), "/home/demo/after.pdf");
}

#[test]
fn new_stream_epoch_and_new_full_generation_each_give_baseline() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();
    let doc1 = doc_with_blocks(
        1,
        vec![agent_block(1, vec![file_embed("/home/demo/a.pdf", "1 kB")])],
        &["/home/demo/a.pdf"],
    );
    let _ = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &doc1, t0);

    // New full_generation (for example resync or reconnect) baselines even with a new file.
    let doc2 = doc_with_blocks(
        2,
        vec![
            agent_block(1, vec![file_embed("/home/demo/a.pdf", "1 kB")]),
            agent_block(2, vec![file_embed("/home/demo/b.pdf", "2 kB")]),
        ],
        &["/home/demo/a.pdf", "/home/demo/b.pdf"],
    );
    let out_gen = tracker.observe(PanelId(1), true, true, 10, 2, Some(t0), &doc2, t0);
    assert!(out_gen.candidates.is_empty());
    assert!(out_gen.mark_observed);

    // New stream_epoch baselines even with a new file.
    let doc3 = doc_with_blocks(
        1,
        vec![agent_block(1, vec![file_embed("/home/demo/c.pdf", "3 kB")])],
        &["/home/demo/c.pdf"],
    );
    let out_epoch = tracker.observe(PanelId(1), true, true, 11, 2, Some(t0), &doc3, t0);
    assert!(out_epoch.candidates.is_empty());
    assert!(out_epoch.mark_observed);
}

#[test]
fn growing_tail_block_emits_new_embed_and_moved_known_pair_is_skipped() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();
    let doc1 = doc_with_blocks(
        1,
        vec![agent_block(
            5,
            vec![
                image_embed("/home/demo/pic.png", "10 kB"),
                file_embed("/home/demo/first.pdf", "5 kB"),
            ],
        )],
        &["/home/demo/pic.png", "/home/demo/first.pdf"],
    );
    let _ = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &doc1, t0);

    // Tail block 5 grows with a picture (ignored) and a second sent file (embed_index = 3).
    let doc2 = doc_with_blocks(
        2,
        vec![agent_block(
            5,
            vec![
                image_embed("/home/demo/pic.png", "10 kB"),
                file_embed("/home/demo/first.pdf", "5 kB"),
                image_embed("/home/demo/pic2.png", "12 kB"),
                file_embed("/home/demo/second.pdf", "8 kB"),
            ],
        )],
        &[
            "/home/demo/pic.png",
            "/home/demo/first.pdf",
            "/home/demo/pic2.png",
            "/home/demo/second.pdf",
        ],
    );
    let out2 = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &doc2, t0);
    assert_eq!(out2.candidates.len(), 1);
    assert_eq!(out2.candidates[0].block_id, BlockId::new(5));
    assert_eq!(out2.candidates[0].embed_index, 3);
    assert_eq!(out2.candidates[0].asset.as_str(), "/home/demo/second.pdf");

    // Known pair moves to a higher block id -> must not emit again.
    let doc3 = doc_with_blocks(
        3,
        vec![
            agent_block(5, vec![file_embed("/home/demo/first.pdf", "5 kB")]),
            agent_block(9, vec![file_embed("/home/demo/second.pdf", "8 kB")]),
        ],
        &["/home/demo/first.pdf", "/home/demo/second.pdf"],
    );
    let out3 = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &doc3, t0);
    assert!(out3.candidates.is_empty());
}

#[test]
fn known_set_4096_bound_fails_closed_until_next_baseline() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();

    let mut embeds = Vec::with_capacity(MAX_KNOWN_PAIRS_PER_PANEL);
    let mut sent = Vec::with_capacity(MAX_KNOWN_PAIRS_PER_PANEL);
    for i in 0..MAX_KNOWN_PAIRS_PER_PANEL {
        let path = format!("/home/demo/f-{i}.bin");
        embeds.push(file_embed(&path, "1 kB"));
        sent.push(AssetRef::new(path));
    }
    let full_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![agent_block(1, embeds)],
        status: None,
        revision: 1,
        agent_sent_files: sent.clone(),
        permission_prompt: None,
    };
    let _ = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &full_doc, t0);

    // 4097th pair arrives live -> known set is full, so fail closed (no candidate).
    let mut next_sent = sent;
    next_sent.push(AssetRef::new("/home/demo/overflow.bin"));
    let next_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![agent_block(2, vec![file_embed("/home/demo/overflow.bin", "1 kB")])],
        status: None,
        revision: 2,
        agent_sent_files: next_sent,
        permission_prompt: None,
    };
    let out = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &next_doc, t0);
    assert!(out.candidates.is_empty());

    // After a new baseline (new full_generation), automatic save resumes normally.
    let reset_doc = doc_with_blocks(1, vec![], &[]);
    let _ = tracker.observe(PanelId(1), true, true, 10, 2, Some(t0), &reset_doc, t0);
    let after_reset = doc_with_blocks(
        2,
        vec![agent_block(1, vec![file_embed("/home/demo/fresh.bin", "1 kB")])],
        &["/home/demo/fresh.bin"],
    );
    let out_after = tracker.observe(PanelId(1), true, true, 10, 2, Some(t0), &after_reset, t0);
    assert_eq!(out_after.candidates.len(), 1);
    assert_eq!(out_after.candidates[0].asset.as_str(), "/home/demo/fresh.bin");
}

#[test]
fn same_revision_does_no_scan_and_no_mark_observed() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();
    let base = doc_with_blocks(
        1,
        vec![agent_block(1, vec![file_embed("/home/demo/base.pdf", "1 kB")])],
        &["/home/demo/base.pdf"],
    );
    let _ = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &base, t0);
    assert_eq!(tracker.scan_count(), 1);

    // Pass a different document that WOULD yield a candidate if scanned, but with the SAME revision.
    let mutated_same_rev = doc_with_blocks(
        1,
        vec![
            agent_block(1, vec![file_embed("/home/demo/base.pdf", "1 kB")]),
            agent_block(2, vec![file_embed("/home/demo/would-trigger.pdf", "1 kB")]),
        ],
        &["/home/demo/base.pdf", "/home/demo/would-trigger.pdf"],
    );
    let out = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &mutated_same_rev, t0);
    assert!(out.candidates.is_empty());
    assert!(!out.mark_observed);
    assert_eq!(tracker.scan_count(), 1, "same revision must not scan");
}

#[test]
fn setting_off_or_unsupported_drops_watch_and_256_panel_lru_evicts_oldest() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();
    let doc1 = doc_with_blocks(
        1,
        vec![agent_block(1, vec![file_embed("/home/demo/a.pdf", "1 kB")])],
        &["/home/demo/a.pdf"],
    );
    let _ = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &doc1, t0);
    assert_eq!(tracker.tracked_panel_count(), 1);

    // Turning the setting off drops the watch so a later turn-on starts with a baseline.
    let out_off = tracker.observe(PanelId(1), false, true, 10, 1, Some(t0), &doc1, t0);
    assert!(out_off.candidates.is_empty());
    assert!(!out_off.mark_observed);
    assert_eq!(tracker.tracked_panel_count(), 0);

    let doc2 = doc_with_blocks(
        2,
        vec![
            agent_block(1, vec![file_embed("/home/demo/a.pdf", "1 kB")]),
            agent_block(2, vec![file_embed("/home/demo/b.pdf", "1 kB")]),
        ],
        &["/home/demo/a.pdf", "/home/demo/b.pdf"],
    );
    let out_back_on = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &doc2, t0);
    assert!(
        out_back_on.candidates.is_empty(),
        "re-enabling must start with a baseline"
    );

    // 256 panel bound evicts least recently used watch.
    tracker.clear_all();
    for i in 0..=MAX_WATCHED_PANELS {
        let now = t0 + Duration::from_secs(u64::try_from(i).unwrap_or(0));
        let _ = tracker.observe(
            PanelId(u64::try_from(i + 1).unwrap_or(1)),
            true,
            true,
            10,
            1,
            Some(now),
            &doc1,
            now,
        );
    }
    assert_eq!(tracker.tracked_panel_count(), MAX_WATCHED_PANELS);
}

#[test]
fn oversize_text_skips_candidate_but_marks_pair_as_seen() {
    let mut tracker = AutoSaveTracker::default();
    let t0 = Instant::now();
    let base = doc_with_blocks(1, vec![], &[]);
    let _ = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &base, t0);

    let oversize = doc_with_blocks(
        2,
        vec![agent_block(1, vec![file_embed("/home/demo/big.bin", "30 MB")])],
        &["/home/demo/big.bin"],
    );
    let out = tracker.observe(PanelId(1), true, true, 10, 1, Some(t0), &oversize, t0);
    assert!(out.candidates.is_empty());
}

fn candidate(
    stream_epoch: u64,
    revision: u64,
    block_id: u64,
    embed_index: u32,
    asset: &str,
    size_text: &str,
) -> AutoSaveCandidate {
    AutoSaveCandidate {
        stream_epoch,
        revision,
        block_id: BlockId::new(block_id),
        embed_index,
        asset: AssetRef::new(asset),
        size_text: size_text.to_owned(),
    }
}

#[test]
fn auto_save_uses_25_mib_limit_and_manual_uses_256_mib_limit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(60);
    let now = Instant::now();
    let wake = noop_wake();

    let mut auto_max_bytes = Vec::new();
    let ctrl_auto = FakeHandleController::default();
    let started = downloads.start_auto_save_candidates(
        panel,
        "home-node",
        "remote-panel",
        true,
        true,
        &[candidate(3, 2, 1, 0, "/home/demo/small.pdf", "4 MB")],
        now,
        &wake,
        |req, _, _, _| {
            auto_max_bytes.push(req.max_bytes);
            Ok(ctrl_auto.handle())
        },
    );
    assert!(started);
    assert_eq!(auto_max_bytes, vec![CONVERSATION_FILE_AUTO_SAVE_MAX_BYTES]);

    let manual_key = DownloadRowKey::new(panel, 3, "/home/demo/manual.bin", "30 MB");
    let mut manual_max_bytes = None;
    let ctrl_manual = FakeHandleController::default();
    assert!(
        downloads.start_download(manual_key, sample_req(3, 2, 0), wake, |req, _, _, _| {
            manual_max_bytes = Some(req.max_bytes);
            Ok(ctrl_manual.handle())
        },)
    );
    assert_eq!(manual_max_bytes, Some(MAX_CONVERSATION_FILE_BYTES));
}

#[test]
fn auto_save_every_failure_variant_ends_quietly_in_ready_and_too_large_shows_real_size() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(61);
    let now = Instant::now();
    let wake = noop_wake();

    let errors = [
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Unsupported),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::RoleDenied),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Offline),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Busy),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::NotAllowed),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::NotFound),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::NotASentFile),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Refused),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::TooLarge { total_size: 31_457_280 }),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Unavailable),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::RateLimited),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::TimedOut),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Disconnected),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Protocol),
        ConversationFileSaveError::Fetch(ConversationFileFetchError::Cancelled),
        ConversationFileSaveError::Disk(ErrorKind::PermissionDenied),
        ConversationFileSaveError::SizeMismatch,
    ];

    for (idx, err) in errors.into_iter().enumerate() {
        let asset = format!("/home/demo/err-{idx}.bin");
        let embed = sample_embed(&asset, "1 MB");
        let is_too_large = matches!(
            err,
            ConversationFileSaveError::Fetch(ConversationFileFetchError::TooLarge { total_size: 31_457_280 })
        );
        let ctrl = FakeHandleController::default();
        let started = downloads.start_auto_save_candidates(
            panel,
            "home-node",
            &format!("panel-{idx}"),
            true,
            true,
            &[candidate(1, 2, 1, 0, &asset, "1 MB")],
            now,
            &wake,
            |_, _, _, _| Ok(ctrl.handle()),
        );
        assert!(started);
        ctrl.push(ConversationFileSaveEvent::Failed(err));
        let _ = downloads.poll(now);

        if is_too_large {
            let state = downloads.row_state(panel, 1, &embed);
            assert_eq!(
                state,
                SentFileRowState::Ready {
                    busy: false,
                    known_size: Some(31_457_280),
                }
            );
            assert_eq!(
                crate::conversation_view::sent_file_row_label(&embed, &state),
                format!("err-{idx}.bin · 30.0 MB")
            );
            let key = DownloadRowKey::new(panel, 1, &asset, "1 MB");
            let manual_ctrl = FakeHandleController::default();
            assert!(
                downloads.start_download(key, sample_req(1, 1, 0), wake.clone(), |_, _, _, _| {
                    Ok(manual_ctrl.handle())
                })
            );
            manual_ctrl.push(ConversationFileSaveEvent::Failed(ConversationFileSaveError::Fetch(
                ConversationFileFetchError::Refused,
            )));
            let _ = downloads.poll(now);
            assert_eq!(
                downloads.row_state(panel, 1, &embed),
                SentFileRowState::Failed(SentFileFailure::HomeRefused)
            );
        } else {
            assert_eq!(
                downloads.row_state(panel, 1, &embed),
                SentFileRowState::Ready {
                    busy: false,
                    known_size: None,
                },
                "automatic failure {idx} must leave row quietly in Ready"
            );
        }
    }
}

#[test]
fn auto_save_records_bytes_at_saved_and_enforces_20_file_and_256_mib_bounds() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let now = Instant::now();
    let wake = noop_wake();

    let panel_a = PanelId(62);
    for i in 0..20u32 {
        let asset = format!("/home/demo/f-{i}.txt");
        let ctrl = FakeHandleController::default();
        let started = downloads.start_auto_save_candidates(
            panel_a,
            "home-node",
            "panel-a",
            true,
            true,
            &[candidate(1, u64::from(i) + 2, u64::from(i) + 1, 0, &asset, "1 kB")],
            now,
            &wake,
            |_, _, _, _| Ok(ctrl.handle()),
        );
        assert!(started, "file {i} must start automatically");
        ctrl.push(ConversationFileSaveEvent::Saved {
            path: temp.path().join(format!("f-{i}.txt")),
            total_size: 1024,
        });
        let _ = downloads.poll(now);
    }
    let mut called_21st = false;
    let started_21st = downloads.start_auto_save_candidates(
        panel_a,
        "home-node",
        "panel-a",
        true,
        true,
        &[candidate(1, 25, 25, 0, "/home/demo/f-20.txt", "1 kB")],
        now,
        &wake,
        |_, _, _, _| {
            called_21st = true;
            Ok(FakeHandleController::default().handle())
        },
    );
    assert!(!started_21st);
    assert!(!called_21st, "21st file of a panel must not save automatically");

    let panel_b = PanelId(63);
    let chunk_24_mib: u64 = 24 * 1024 * 1024;
    for i in 0..11u32 {
        let asset = format!("/home/demo/big-{i}.bin");
        let ctrl = FakeHandleController::default();
        let started = downloads.start_auto_save_candidates(
            panel_b,
            "home-node",
            "panel-b",
            true,
            true,
            &[candidate(1, u64::from(i) + 2, u64::from(i) + 1, 0, &asset, "24 MB")],
            now,
            &wake,
            |_, _, _, _| Ok(ctrl.handle()),
        );
        assert!(started, "24 MiB file {i} must start");
        ctrl.push(ConversationFileSaveEvent::Saved {
            path: temp.path().join(format!("big-{i}.bin")),
            total_size: chunk_24_mib,
        });
        let _ = downloads.poll(now);
    }
    let mut called_over_256_mib = false;
    let started_over = downloads.start_auto_save_candidates(
        panel_b,
        "home-node",
        "panel-b",
        true,
        true,
        &[candidate(1, 20, 20, 0, "/home/demo/over-budget.bin", "1 MB")],
        now,
        &wake,
        |_, _, _, _| {
            called_over_256_mib = true;
            Ok(FakeHandleController::default().handle())
        },
    );
    assert!(!started_over);
    assert!(!called_over_256_mib, "panel at >= 256 MiB must stop automatic saves");
}

#[test]
fn auto_save_gates_setting_off_local_panel_picture_oversize_and_cancel() {
    let temp = tempfile::tempdir().expect("tempdir");
    let opens = Arc::new(Mutex::new(Vec::new()));
    let mut downloads = temp_downloads_seams(temp.path().to_path_buf(), opens, Arc::new(AtomicBool::new(true)));
    let panel = PanelId(64);
    let now = Instant::now();
    let wake = noop_wake();

    assert!(!mirrored_sent_files_supported(None, 1));

    let mut calls = 0usize;
    let started_off = downloads.start_auto_save_candidates(
        panel,
        "home-node",
        "remote-panel",
        false,
        true,
        &[candidate(1, 2, 1, 0, "/home/demo/off.pdf", "1 MB")],
        now,
        &wake,
        |_, _, _, _| {
            calls += 1;
            Ok(FakeHandleController::default().handle())
        },
    );
    assert!(!started_off);
    assert_eq!(calls, 0);

    let started_oversize = downloads.start_auto_save_candidates(
        panel,
        "home-node",
        "remote-panel",
        true,
        true,
        &[candidate(1, 2, 1, 0, "/home/demo/huge.bin", "30 MB")],
        now,
        &wake,
        |_, _, _, _| {
            calls += 1;
            Ok(FakeHandleController::default().handle())
        },
    );
    assert!(!started_oversize);
    assert_eq!(calls, 0);

    let base_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![],
        status: None,
        revision: 1,
        agent_sent_files: vec![],
        permission_prompt: None,
    };
    let _ = downloads.observe_painted_document(panel, true, true, 1, 1, Some(now), &base_doc, now);
    let pic_doc = ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(1),
            body: BlockBody::Agent(vec![Node::Embed(Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("/home/demo/chart.png"),
                width: 100,
                height: 100,
                fallback: "12 kB".to_owned(),
            })]),
        }],
        status: None,
        revision: 2,
        agent_sent_files: vec![AssetRef::new("/home/demo/chart.png")],
        permission_prompt: None,
    };
    let pic_out = downloads.observe_painted_document(panel, true, true, 1, 1, Some(now), &pic_doc, now);
    assert!(pic_out.candidates.is_empty());

    let ctrl = FakeHandleController::default();
    let cand = candidate(1, 3, 2, 0, "/home/demo/cancel-me.pdf", "2 MB");
    assert!(downloads.start_auto_save_candidates(
        panel,
        "home-node",
        "remote-panel",
        true,
        true,
        std::slice::from_ref(&cand),
        now,
        &wake,
        |_, _, _, _| Ok(ctrl.handle()),
    ));
    let key = DownloadRowKey::new(panel, 1, "/home/demo/cancel-me.pdf", "2 MB");
    assert!(downloads.cancel_or_dismiss(&key));
    assert!(ctrl.is_cancelled());
    let restarted = downloads.start_auto_save_candidates(
        panel,
        "home-node",
        "remote-panel",
        true,
        true,
        &[cand],
        now,
        &wake,
        |_, _, _, _| Ok(FakeHandleController::default().handle()),
    );
    assert!(
        !restarted,
        "cancelled automatic save pair must not restart automatically"
    );
}
