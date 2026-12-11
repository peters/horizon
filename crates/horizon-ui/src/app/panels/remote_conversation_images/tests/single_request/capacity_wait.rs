//! Two-panel shared device-wide picture limit (`4` in flight) and capacity-wait
//! regression tests for [`RemoteConversationImageBackend`].

use super::*;
use crate::conversation_view::image_cache::{ImageEmbedPaintState, PlaceholderVisual};

fn make_named_remote_cache(
    client: Arc<FakePictureClient>,
    worker: Arc<DecodeWorker>,
    panel_id: &str,
    doc: &ConversationDocument,
    stream_epoch: u64,
) -> RemoteCacheHarness {
    let initial_map = RemoteDocEmbedMap::from_document(stream_epoch, doc);
    let content_states = Arc::new(Mutex::new(initial_map.initial_content_states()));
    let doc_map = Arc::new(Mutex::new(initial_map));
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    let wake: RepaintHook = Arc::new(move || {
        wakes_clone.fetch_add(1, Ordering::Release);
    });
    let backend = RemoteConversationImageBackend::new_with_client(
        client,
        "node-1".to_owned(),
        panel_id.to_owned(),
        stream_epoch,
        Arc::clone(&doc_map),
        Arc::clone(&content_states),
        wake,
        worker,
    );
    let cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(backend),
        Box::new(Instant::now),
        64 * 1024 * 1024,
        128,
        4,
        512,
    );
    (cache, doc_map, content_states, wakes)
}

fn paint_embeds_at_time(
    ctx: &egui::Context,
    cache: &mut ConversationImageCache,
    metrics: &ConversationMetrics,
    embeds: &[Embed],
    rev: u64,
    time_secs: f64,
) -> egui::FullOutput {
    use crate::conversation_view::EmbedPainter;

    let mut out = ctx.run_ui(
        egui::RawInput {
            time: Some(time_secs),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 900.0))),
            ..egui::RawInput::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                cache.begin_frame(ui.ctx());
                cache.set_document_revision(rev);
                for emb in embeds {
                    let _ = cache.paint_embed(ui, BlockId::new(12), emb, 600.0, metrics);
                }
                cache.end_frame();
            });
        },
    );
    out.textures_delta.clear();
    out
}

fn sample_image_embed(name: &str) -> Embed {
    Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(name),
        width: 320,
        height: 200,
        fallback: name.to_owned(),
    }
}

#[test]
fn two_panels_same_home_panel_b_waits_for_capacity_and_loads_after_panel_a_finishes() {
    let worker = DecodeWorker::spawn();
    let shared_client = FakePictureClient::new(4);
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    let panel_a_embeds: Vec<Embed> = (1..=4)
        .map(|i| sample_image_embed(&format!("tide-a-{i}.png")))
        .collect();
    let panel_b_embed = sample_image_embed("tide-b-1.png");

    let doc_a = doc_with_embeds(1, panel_a_embeds.clone());
    let doc_b = doc_with_embeds(1, vec![panel_b_embed.clone()]);

    let (mut cache_a, _, _, wakes_a) =
        make_named_remote_cache(Arc::clone(&shared_client), Arc::clone(&worker), "panel-a", &doc_a, 1);
    let (mut cache_b, _, _, wakes_b) =
        make_named_remote_cache(Arc::clone(&shared_client), Arc::clone(&worker), "panel-b", &doc_b, 1);

    let ctx_a = egui::Context::default();
    let ctx_b = egui::Context::default();

    // Panel A fills the shared 4-request device limit.
    let _ = paint_embeds_at_time(&ctx_a, &mut cache_a, &metrics, &panel_a_embeds, 1, 0.0);
    assert_eq!(shared_client.in_flight_ids().len(), 4);

    // Panel B renders while Panel A holds all 4 slots. Panel B has 0 in-flight
    // requests of its own, so a capacity refusal must NOT fail the card.
    let _ = paint_embeds_at_time(
        &ctx_b,
        &mut cache_b,
        &metrics,
        std::slice::from_ref(&panel_b_embed),
        1,
        0.0,
    );
    let _ = paint_embeds_at_time(
        &ctx_b,
        &mut cache_b,
        &metrics,
        std::slice::from_ref(&panel_b_embed),
        1,
        0.20,
    );
    let out_b_waiting = paint_embeds_at_time(
        &ctx_b,
        &mut cache_b,
        &metrics,
        std::slice::from_ref(&panel_b_embed),
        1,
        0.25,
    );
    assert_eq!(
        cache_b.paint_state_for_embed(&panel_b_embed),
        ImageEmbedPaintState::Placeholder {
            known_size: Some([320, 200]),
            byte_len: None,
            visual: PlaceholderVisual::Loading { shimmer: false },
        },
        "capacity refusal must stay in the waiting loading visual, never failed or resting static"
    );
    let delay = out_b_waiting
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .map_or(Duration::MAX, |vp| vp.repaint_delay);
    assert!(
        delay >= Duration::from_secs(60),
        "capacity-waiting card must request zero repaints at rest, got {delay:?}"
    );
    assert_eq!(cache_b.failure(&panel_b_embed.asset), None);

    // Panel A's 4 requests finish. Panel B's own wake must fire so it is woken
    // without a revision change, reconnect, or scroll.
    let wakes_b_before = wakes_b.load(Ordering::Acquire);
    let png = make_png(8, 8, [64, 128, 192, 255]);
    let ids_a = shared_client.in_flight_ids();
    for id in ids_a {
        shared_client.deliver_ready(id, [320, 200], png.clone());
    }
    wait_for_wake_count(&wakes_a, 4);
    assert!(
        wakes_b.load(Ordering::Acquire) > wakes_b_before,
        "freeing capacity from panel A's completions must wake panel B"
    );

    // Panel B renders on the SAME document revision (1), SAME stream epoch (1),
    // with no reconnect and no scroll, and now submits and loads its picture.
    let _ = paint_embeds_at_time(
        &ctx_b,
        &mut cache_b,
        &metrics,
        std::slice::from_ref(&panel_b_embed),
        1,
        0.30,
    );
    let ids_b = shared_client.in_flight_ids();
    assert_eq!(ids_b.len(), 1, "panel B must submit once capacity frees");
    let wakes_b_submit = wakes_b.load(Ordering::Acquire);
    shared_client.deliver_ready(ids_b[0], [320, 200], png);
    wait_for_wake_count(&wakes_b, wakes_b_submit + 2);

    let _ = paint_embeds_at_time(
        &ctx_b,
        &mut cache_b,
        &metrics,
        std::slice::from_ref(&panel_b_embed),
        1,
        0.50,
    );
    assert!(
        cache_b.has_uploaded_texture(&panel_b_embed.asset),
        "panel B must load its picture after panel A finishes"
    );
}
