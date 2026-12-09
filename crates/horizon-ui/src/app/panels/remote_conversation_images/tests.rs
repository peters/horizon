use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use horizon_conversation::{Block, BlockId, Embed};
use horizon_core::sync::SyncConversationPictureFormat;

use super::*;
use crate::conversation_view::image_cache::{ConversationImageCache, ImageDecodeBackend};
use crate::conversation_view::style::ConversationMetrics;
use crate::theme::ResolvedTheme;

fn make_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("header");
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for px in pixels.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&rgba);
    }
    writer.write_image_data(&pixels).expect("write png");
    drop(writer);
    png
}

fn doc_with_embeds(rev: u64, embeds: Vec<Embed>) -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        blocks: vec![Block {
            id: BlockId::new(12),
            body: BlockBody::Agent(embeds.into_iter().map(Node::Embed).collect()),
        }],
        status: None,
        revision: rev,
        agent_sent_files: Vec::new(),
        permission_prompt: None,
    }
}

#[test]
fn remote_doc_embed_map_extracts_validates_and_diffs_stamps() {
    let doc1 = doc_with_embeds(
        5,
        vec![
            Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("first.png"),
                width: 800,
                height: 600,
                fallback: String::new(),
            },
            Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("second.png"),
                width: 0,
                height: 0,
                fallback: String::new(),
            },
            Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("bad_stamp.png"),
                width: 10_000,
                height: 10_000, // 100M > 64M pixel cap -> treated as unstamped
                fallback: String::new(),
            },
        ],
    );
    let map1 = RemoteDocEmbedMap::from_document(77, &doc1);
    assert_eq!(map1.stream_epoch, 77);
    assert_eq!(map1.revision, 5);
    assert_eq!(
        map1.embeds.get(&AssetRef::new("first.png")),
        Some(&(12, 0, Some([800, 600])))
    );
    assert_eq!(map1.embeds.get(&AssetRef::new("second.png")), Some(&(12, 1, None)));
    assert_eq!(map1.embeds.get(&AssetRef::new("bad_stamp.png")), Some(&(12, 2, None)));

    // Overwrite first.png with new dimensions; stamp second.png.
    let doc2 = doc_with_embeds(
        6,
        vec![
            Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("first.png"),
                width: 1_200,
                height: 400,
                fallback: String::new(),
            },
            Embed {
                kind: EmbedKind::Image,
                asset: AssetRef::new("second.png"),
                width: 640,
                height: 480,
                fallback: String::new(),
            },
        ],
    );
    let map2 = RemoteDocEmbedMap::from_document(77, &doc2);
    let diff = map1.diff_stamps(&map2);
    assert!(diff.contains(&(AssetRef::new("first.png"), Some([1_200, 400]))));
    assert!(diff.contains(&(AssetRef::new("second.png"), Some([640, 480]))));
    assert!(diff.contains(&(AssetRef::new("bad_stamp.png"), None)));
}

fn insert_test_job(
    worker: &DecodeWorker,
    correlation_id: u64,
    asset: &str,
    stamped_dims: Option<[u32; 2]>,
    cancelled: bool,
    outcome_tx: &Sender<TaggedOutcome>,
    wake: &RepaintHook,
) {
    worker.pending.lock().expect("lock").insert(
        correlation_id,
        PendingDecodeMeta {
            stream_epoch: 7,
            generation: 1,
            asset: AssetRef::new(asset),
            stamped_dims,
            max_side: 1_600,
            phase: ImageLoadPhase::Decode { max_side: 1_600 },
            cancel: Arc::new(AtomicBool::new(cancelled)),
            outcome_tx: outcome_tx.clone(),
            wake: Arc::clone(wake),
        },
    );
}

fn send_test_png(tx: &Sender<ConversationPictureDelivery>, req_id: u64, corr_id: u64, orig: [u32; 2], png: Vec<u8>) {
    let total_bytes = u32::try_from(png.len()).expect("len");
    tx.send(ConversationPictureDelivery {
        request_id: req_id,
        correlation_id: corr_id,
        result: ConversationPictureResult::Ready {
            original_size: orig,
            encoded_size: [400, 200],
            format: SyncConversationPictureFormat::Png,
            total_bytes,
            bytes: png,
        },
    })
    .expect("send delivery");
}

#[test]
fn away_remote_image_backend_decodes_cancels_and_respects_size_rule() {
    let metrics = ConversationMetrics::for_zoom(1.0, ResolvedTheme::Dark);
    let (box_h, fitted) = metrics.embed_image_box_size(2_000, 1_000, 720.0);
    assert!((fitted.x - 720.0).abs() < 0.01);
    assert!((fitted.y - 360.0).abs() < 0.01);
    assert!((box_h - 360.0).abs() < 0.01);

    let png = make_png(400, 200, [20, 120, 200, 255]);
    let worker = DecodeWorker::spawn();
    let delivery_tx = worker.delivery_sender().expect("sender");
    let (outcome_tx, outcome_rx) = mpsc::channel();
    let woken = Arc::new(AtomicBool::new(false));
    let wake_flag = Arc::clone(&woken);
    let wake: RepaintHook = Arc::new(move || wake_flag.store(true, Ordering::Release));

    insert_test_job(
        &worker,
        1,
        "stamped.png",
        Some([2_000, 1_000]),
        false,
        &outcome_tx,
        &wake,
    );
    insert_test_job(&worker, 2, "cancelled.png", Some([400, 200]), true, &outcome_tx, &wake);
    insert_test_job(&worker, 3, "unstamped.png", None, false, &outcome_tx, &wake);

    send_test_png(&delivery_tx, 102, 2, [400, 200], png.clone());
    send_test_png(&delivery_tx, 101, 1, [1_999, 999], png.clone());
    send_test_png(&delivery_tx, 103, 3, [1_200, 600], png);

    let first = outcome_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("stamped outcome");
    assert_eq!(first.correlation_id, 1);
    assert_eq!(first.outcome.asset, AssetRef::new("stamped.png"));
    match first.outcome.result {
        Ok(ImageWorkerPayload::Decoded { preview, .. }) => {
            assert_eq!(preview.file_size, [2_000, 1_000], "stamped size must never jump");
            assert_eq!(preview.size, [400, 200]);
        }
        other => panic!("expected Decoded, got {other:?}"),
    }

    let second = outcome_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("unstamped outcome");
    assert_eq!(second.correlation_id, 3);
    assert_eq!(second.outcome.asset, AssetRef::new("unstamped.png"));
    match second.outcome.result {
        Ok(ImageWorkerPayload::Decoded { preview, .. }) => {
            assert_eq!(preview.file_size, [1_200, 600]);
        }
        other => panic!("expected Decoded, got {other:?}"),
    }
    assert!(woken.load(Ordering::Acquire));
}

#[test]
fn wire_outcome_and_abort_mappings_treat_transient_errors_as_retryable() {
    assert_eq!(
        map_wire_outcome(SyncConversationPictureOutcome::Busy),
        ImageLoadFailure::Transient
    );
    assert_eq!(
        map_wire_outcome(SyncConversationPictureOutcome::NotFound),
        ImageLoadFailure::Missing
    );
    assert_eq!(
        map_wire_outcome(SyncConversationPictureOutcome::NotAllowed),
        ImageLoadFailure::Refused
    );
    assert_eq!(
        map_wire_outcome(SyncConversationPictureOutcome::TooLarge),
        ImageLoadFailure::TooLarge
    );
    assert_eq!(
        map_wire_outcome(SyncConversationPictureOutcome::NotAPicture),
        ImageLoadFailure::DecodeError
    );
    assert_eq!(
        map_abort_reason(ConversationPictureAbortReason::Disconnected),
        ImageLoadFailure::Transient
    );
    assert_eq!(
        map_abort_reason(ConversationPictureAbortReason::TimedOut),
        ImageLoadFailure::Transient
    );
}

struct MockRetryBackend {
    submits: Arc<AtomicUsize>,
    flushes: Arc<AtomicUsize>,
    next_outcomes: Arc<Mutex<Vec<ImageWorkerOutcome>>>,
}

impl ImageDecodeBackend for MockRetryBackend {
    fn submit(
        &self,
        _generation: u64,
        _asset: AssetRef,
        _roots: ConversationAssetRoots,
        _phase: ImageLoadPhase,
    ) -> Option<Arc<AtomicBool>> {
        self.submits.fetch_add(1, Ordering::Relaxed);
        Some(Arc::new(AtomicBool::new(false)))
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        let mut q = self.next_outcomes.lock().expect("lock");
        if q.is_empty() { None } else { Some(q.remove(0)) }
    }

    fn flush_cancellations(&self) {
        self.flushes.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn stamped_transient_failure_keeps_placeholder_retries_on_reconnect_and_invalidates_on_stamp_change() {
    use crate::conversation_view::EmbedPainter;

    let submits = Arc::new(AtomicUsize::new(0));
    let flushes = Arc::new(AtomicUsize::new(0));
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let clock_now = Arc::new(Mutex::new(Instant::now()));
    let clock_clone = Arc::clone(&clock_now);

    let asset = AssetRef::new("chart.png");
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: asset.clone(),
        width: 800,
        height: 400,
        fallback: String::new(),
    };

    let png_bytes = make_png(800, 400, [10, 200, 80, 255]);
    let mut decoded_preview = decode_preview(&png_bytes, 800).expect("decode");
    decoded_preview.file_size = [800, 400];

    let backend = MockRetryBackend {
        submits: Arc::clone(&submits),
        flushes: Arc::clone(&flushes),
        next_outcomes: Arc::clone(&outcomes),
    };

    let mut cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(backend),
        Box::new(move || *clock_clone.lock().expect("clock")),
        8 * 1024 * 1024,
        16,
        2,
        64,
    );

    let ctx = egui::Context::default();
    let metrics = ConversationMetrics::for_zoom(1.0, ResolvedTheme::Dark);
    let run_frame = |cache: &mut ConversationImageCache, emb: &Embed, rev: u64| {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            cache.begin_frame(ui.ctx());
            cache.set_document_revision(rev);
            let _ = cache.paint_embed(ui, BlockId::new(1), emb, 600.0, &metrics);
            cache.end_frame();
        });
        out.textures_delta.clear();
    };

    // Frame 1: submits initial Decode for stamped embed (skips ProbeHeader).
    run_frame(&mut cache, &embed, 1);
    assert_eq!(submits.load(Ordering::Relaxed), 1);

    // Deliver Transient failure (e.g. Busy or Disconnected) for request 1.
    outcomes.lock().expect("lock").push(ImageWorkerOutcome {
        generation: 1,
        asset: asset.clone(),
        result: Err(ImageLoadFailure::Transient),
    });

    // Frame 2: receives Transient failure; box stays Placeholder (not Failed).
    run_frame(&mut cache, &embed, 1);
    assert_eq!(cache.failure(&asset), Some(ImageLoadFailure::Transient));
    // Reconnect wakes transient retries immediately!
    cache.wake_transient_retries();

    // Frame 3: re-submits Decode immediately on reconnect (no ProbeHeader deadlock!).
    run_frame(&mut cache, &embed, 1);
    assert_eq!(submits.load(Ordering::Relaxed), 2);

    // Deliver Decoded outcome for request 2.
    outcomes.lock().expect("lock").push(ImageWorkerOutcome {
        generation: 1,
        asset: asset.clone(),
        result: Ok(ImageWorkerPayload::Decoded {
            preview: decoded_preview,
            byte_len: png_bytes.len() as u64,
        }),
    });

    // Frame 4: receives Decoded outcome and uploads GPU texture.
    run_frame(&mut cache, &embed, 1);
    assert!(cache.has_uploaded_texture(&asset));
    assert_eq!(cache.known_size(&asset), Some([800, 400]));

    // Stamp changes on home file overwrite -> invalidate_asset drops old texture and updates stamp.
    cache.invalidate_asset(&asset, Some([1_000, 500]));
    assert!(!cache.has_uploaded_texture(&asset));
    assert_eq!(cache.known_size(&asset), Some([1_000, 500]));

    // Frame 5: re-fetches for the new stamp.
    let updated_embed = Embed {
        width: 1_000,
        height: 500,
        ..embed
    };
    run_frame(&mut cache, &updated_embed, 2);
    assert_eq!(submits.load(Ordering::Relaxed), 3);

    // Moving offscreen flushes cancellations immediately.
    cache.mark_offscreen();
    assert!(flushes.load(Ordering::Relaxed) >= 1);
}

#[test]
fn accept_panel_outcome_drops_wrong_epoch_superseded_and_cancelled_outcomes() {
    let asset = AssetRef::new("pic.png");
    let cancel_live = Arc::new(AtomicBool::new(false));
    let mut active = HashMap::new();
    active.insert(
        asset.clone(),
        ActiveRemoteJob {
            correlation_id: 20,
            wire_req_id: Some(5),
            cancel: Arc::clone(&cancel_live),
        },
    );

    let make_tagged = |corr: u64, epoch: u64| TaggedOutcome {
        correlation_id: corr,
        stream_epoch: epoch,
        outcome: ImageWorkerOutcome {
            generation: 1,
            asset: asset.clone(),
            result: Err(ImageLoadFailure::Missing),
        },
    };

    // Wrong stream_epoch is dropped and leaves active job intact.
    assert!(accept_panel_outcome(10, &mut active, make_tagged(20, 9)).is_none());
    assert!(active.contains_key(&asset));

    // Superseded correlation_id (old request 19) is dropped and leaves active job 20 intact.
    assert!(accept_panel_outcome(10, &mut active, make_tagged(19, 10)).is_none());
    assert!(active.contains_key(&asset));

    // Cancelled active job is dropped.
    cancel_live.store(true, Ordering::Release);
    assert!(accept_panel_outcome(10, &mut active, make_tagged(20, 10)).is_none());

    // Matching epoch, correlation_id, and uncancelled job is accepted once and removed.
    cancel_live.store(false, Ordering::Release);
    assert!(accept_panel_outcome(10, &mut active, make_tagged(20, 10)).is_some());
    assert!(!active.contains_key(&asset));

    // Duplicate delivery for the same correlation_id is dropped.
    assert!(accept_panel_outcome(10, &mut active, make_tagged(20, 10)).is_none());
}
