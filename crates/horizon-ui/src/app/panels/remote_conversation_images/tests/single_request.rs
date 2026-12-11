use super::*;

struct PendingFakeReq {
    correlation_id: u64,
    reply_tx: Sender<ConversationPictureDelivery>,
    wake: Option<RepaintHook>,
}

struct FakePictureClientState {
    supported: bool,
    next_wire_id: u64,
    max_in_flight: usize,
    request_log: Vec<(u64, ConversationPictureFetchRequest, u64)>,
    in_flight: HashMap<u64, PendingFakeReq>,
    cancelled: Vec<u64>,
    capacity_waiters: Vec<RepaintHook>,
    last_tx: Option<Sender<ConversationPictureDelivery>>,
    last_wake: Option<RepaintHook>,
}

struct FakePictureClient {
    state: Mutex<FakePictureClientState>,
}

impl FakePictureClient {
    fn new(max_in_flight: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakePictureClientState {
                supported: true,
                next_wire_id: 1,
                max_in_flight,
                request_log: Vec::new(),
                in_flight: HashMap::new(),
                cancelled: Vec::new(),
                capacity_waiters: Vec::new(),
                last_tx: None,
                last_wake: None,
            }),
        })
    }

    fn request_count(&self) -> usize {
        self.state.lock().expect("lock").request_log.len()
    }

    fn in_flight_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.state.lock().expect("lock").in_flight.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    fn cancelled_ids(&self) -> Vec<u64> {
        self.state.lock().expect("lock").cancelled.clone()
    }

    fn request_log(&self) -> Vec<(u64, ConversationPictureFetchRequest, u64)> {
        self.state.lock().expect("lock").request_log.clone()
    }

    fn deliver_ready(&self, wire_req_id: u64, orig: [u32; 2], png: Vec<u8>) {
        let (pending, waiters) = {
            let mut guard = self.state.lock().expect("lock");
            let pending = guard.in_flight.remove(&wire_req_id).expect("wire_req_id in flight");
            let waiters = std::mem::take(&mut guard.capacity_waiters);
            (pending, waiters)
        };
        let total_bytes = u32::try_from(png.len()).expect("len");
        let _ = pending.reply_tx.send(ConversationPictureDelivery {
            request_id: wire_req_id,
            correlation_id: pending.correlation_id,
            result: ConversationPictureResult::Ready {
                original_size: orig,
                encoded_size: [
                    orig[0].min(CONVERSATION_PICTURE_MAX_SIDE),
                    orig[1].min(CONVERSATION_PICTURE_MAX_SIDE),
                ],
                format: SyncConversationPictureFormat::Png,
                total_bytes,
                bytes: png,
            },
        });
        if let Some(wake) = pending.wake {
            wake();
        }
        for wake in waiters {
            wake();
        }
    }

    fn deliver_failed(&self, wire_req_id: u64, outcome: SyncConversationPictureOutcome) {
        let (pending, waiters) = {
            let mut guard = self.state.lock().expect("lock");
            let pending = guard.in_flight.remove(&wire_req_id).expect("wire_req_id in flight");
            let waiters = std::mem::take(&mut guard.capacity_waiters);
            (pending, waiters)
        };
        let _ = pending.reply_tx.send(ConversationPictureDelivery {
            request_id: wire_req_id,
            correlation_id: pending.correlation_id,
            result: ConversationPictureResult::Failed(outcome),
        });
        if let Some(wake) = pending.wake {
            wake();
        }
        for wake in waiters {
            wake();
        }
    }

    fn deliver_stale(&self, wire_req_id: u64, correlation_id: u64, result: ConversationPictureResult) {
        let (tx, wake) = {
            let guard = self.state.lock().expect("lock");
            (guard.last_tx.clone(), guard.last_wake.clone())
        };
        if let Some(tx) = tx {
            let _ = tx.send(ConversationPictureDelivery {
                request_id: wire_req_id,
                correlation_id,
                result,
            });
        }
        if let Some(wake) = wake {
            wake();
        }
    }

    fn simulate_disconnect(&self) {
        let (aborted, waiters) = {
            let mut guard = self.state.lock().expect("lock");
            guard.supported = false;
            let aborted: Vec<(u64, PendingFakeReq)> = guard.in_flight.drain().collect();
            let waiters = std::mem::take(&mut guard.capacity_waiters);
            (aborted, waiters)
        };
        for (req_id, pending) in aborted {
            let _ = pending.reply_tx.send(ConversationPictureDelivery {
                request_id: req_id,
                correlation_id: pending.correlation_id,
                result: ConversationPictureResult::Aborted(ConversationPictureAbortReason::Disconnected),
            });
            if let Some(wake) = pending.wake {
                wake();
            }
        }
        for wake in waiters {
            wake();
        }
    }

    fn simulate_reconnect(&self) {
        self.state.lock().expect("lock").supported = true;
    }
}

impl RemotePictureClient for FakePictureClient {
    fn is_supported(&self) -> bool {
        self.state.lock().expect("lock").supported
    }

    fn request(
        &self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
    ) -> Result<u64, ConversationPictureRequestRefusal> {
        let mut guard = self.state.lock().expect("lock");
        if !guard.supported {
            return Err(ConversationPictureRequestRefusal::UnsupportedByHome);
        }
        if req.stream_epoch == 0 || req.revision == 0 {
            return Err(ConversationPictureRequestRefusal::StreamNotReady);
        }
        if guard.in_flight.len() >= guard.max_in_flight {
            if let Some(hook) = wake {
                guard.capacity_waiters.push(hook);
            }
            return Err(ConversationPictureRequestRefusal::CapacityFull);
        }
        let wire_id = guard.next_wire_id;
        guard.next_wire_id = wire_id.saturating_add(1);
        guard.last_tx = Some(reply_tx.clone());
        guard.last_wake = wake.clone();
        guard.request_log.push((wire_id, req, correlation_id));
        guard.in_flight.insert(
            wire_id,
            PendingFakeReq {
                correlation_id,
                reply_tx,
                wake,
            },
        );
        Ok(wire_id)
    }

    fn cancel(&self, request_id: u64) {
        let waiters = {
            let mut guard = self.state.lock().expect("lock");
            let removed = guard.in_flight.remove(&request_id).is_some();
            guard.cancelled.push(request_id);
            if removed {
                std::mem::take(&mut guard.capacity_waiters)
            } else {
                Vec::new()
            }
        };
        for wake in waiters {
            wake();
        }
    }
}

fn wait_for_wake_count(wakes: &AtomicUsize, target: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while wakes.load(Ordering::Acquire) < target {
        assert!(Instant::now() < deadline, "timed out waiting for decode wake {target}");
        thread::sleep(Duration::from_millis(1));
    }
}

type RemoteCacheHarness = (
    ConversationImageCache,
    Arc<Mutex<RemoteDocEmbedMap>>,
    Arc<Mutex<HashMap<AssetRef, AwayPictureContent>>>,
    Arc<AtomicUsize>,
);

fn make_remote_cache(
    client: Arc<FakePictureClient>,
    worker: Arc<DecodeWorker>,
    doc: &ConversationDocument,
    stream_epoch: u64,
    budget_bytes: usize,
) -> RemoteCacheHarness {
    make_remote_cache_with_clock(client, worker, doc, stream_epoch, budget_bytes, Box::new(Instant::now))
}

fn make_remote_cache_with_clock(
    client: Arc<FakePictureClient>,
    worker: Arc<DecodeWorker>,
    doc: &ConversationDocument,
    stream_epoch: u64,
    budget_bytes: usize,
    clock: Box<dyn Fn() -> Instant + Send>,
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
        "panel-1".to_owned(),
        stream_epoch,
        Arc::clone(&doc_map),
        Arc::clone(&content_states),
        wake,
        worker,
    );
    let cache = ConversationImageCache::with_backend_and_clock(
        ConversationAssetRoots::default(),
        Box::new(backend),
        clock,
        budget_bytes,
        128,
        2,
        512,
    );
    (cache, doc_map, content_states, wakes)
}

fn paint_embeds_frame(
    ctx: &egui::Context,
    cache: &mut ConversationImageCache,
    metrics: &ConversationMetrics,
    embeds: &[Embed],
    rev: u64,
    max_width: f32,
) -> Vec<f32> {
    use crate::conversation_view::EmbedPainter;

    let mut heights = Vec::with_capacity(embeds.len());
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        cache.begin_frame(ui.ctx());
        cache.set_document_revision(rev);
        for emb in embeds {
            let top = ui.cursor().top();
            let _ = cache.paint_embed(ui, BlockId::new(12), emb, max_width, metrics);
            heights.push(ui.cursor().top() - top);
        }
        cache.end_frame();
    });
    out.textures_delta.clear();
    heights
}

#[test]
fn unstamped_embed_sends_exactly_one_wire_request_and_never_jumps_after_size_known() {
    for (name, width, height) in [("zero_stamp.png", 0, 0), ("oob_stamp.png", 10_000, 10_000)] {
        let embed = Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(name),
            width,
            height,
            fallback: String::new(),
        };
        let doc = doc_with_embeds(1, vec![embed.clone()]);
        let client = FakePictureClient::new(4);
        let worker = DecodeWorker::spawn();
        let (mut cache, _doc_map, _content_states, wakes) =
            make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc, 5, 64 * 1024 * 1024);
        let ctx = egui::Context::default();
        let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

        // Frame 1: reserves default placeholder height and sends ONE wire request.
        let h1 = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0)[0];
        assert_eq!(client.request_count(), 1, "{name}: initial frame must send 1 request");
        assert_eq!(cache.known_size(&embed.asset), None, "{name}: unstamped starts unknown");

        // Deliver a large image (2000x1000 original, 1600x800 encoded) so shrink hysteresis
        // would have fired if non-budget shrinks were allowed on remote backends.
        let png = make_png(1_600, 800, [40, 120, 220, 255]);
        let wire_id = client.in_flight_ids()[0];
        let before_wakes = wakes.load(Ordering::Acquire);
        client.deliver_ready(wire_id, [2_000, 1_000], png);
        wait_for_wake_count(&wakes, before_wakes + 2);

        // Frame 2: accepts Decoded in the Probing phase, updates height once, uploads texture.
        let h2 = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0)[0];
        assert!(cache.has_uploaded_texture(&embed.asset), "{name}: uploaded on frame 2");
        assert_eq!(cache.known_size(&embed.asset), Some([2_000, 1_000]));
        assert!(
            (h2 - h1).abs() > 1.0,
            "{name}: height should transition once from default placeholder ({h1}) to aspect box ({h2})"
        );
        assert_eq!(
            client.request_count(),
            1,
            "{name}: must not send a second wire request after upload"
        );

        // Frames 3..=5: steady state must never jump layout or send another wire request.
        for _ in 0..3 {
            let h_steady = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0)[0];
            assert!(
                (h_steady - h2).abs() < 0.01,
                "{name}: layout jumped after first size was known ({h2} -> {h_steady})"
            );
            assert_eq!(client.request_count(), 1, "{name}: steady state must keep 1 request");
        }
    }
}

#[test]
fn n_unstamped_embeds_send_exactly_one_wire_request_each() {
    let n = 6usize;
    let embeds: Vec<Embed> = (0..n)
        .map(|i| Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(format!("unstamped_{i}.png")),
            width: 0,
            height: 0,
            fallback: String::new(),
        })
        .collect();
    let doc = doc_with_embeds(1, embeds.clone());
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, _doc_map, _content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc, 9, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);
    let png = make_png(400, 200, [80, 160, 100, 255]);

    for _round in 0..10 {
        let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, &embeds, 1, 600.0);
        let in_flight = client.in_flight_ids();
        if !in_flight.is_empty() {
            let target_wakes = wakes.load(Ordering::Acquire) + in_flight.len() * 2;
            for id in in_flight {
                client.deliver_ready(id, [800, 400], png.clone());
            }
            wait_for_wake_count(&wakes, target_wakes);
        }
    }

    assert_eq!(client.request_count(), n, "expected exactly 1 wire request per picture");
    for emb in &embeds {
        assert!(
            cache.has_uploaded_texture(&emb.asset),
            "expected {} uploaded",
            emb.asset.as_str()
        );
        assert_eq!(cache.known_size(&emb.asset), Some([800, 400]));
    }
}

#[test]
fn neighbour_retry_after_transient_never_duplicates_while_in_flight() {
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("transient.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc = doc_with_embeds(1, vec![embed.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, _doc_map, _content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc, 3, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    // Frame 1: request 1 is in flight. Calling wake_transient_retries while in flight must NOT duplicate.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(client.request_count(), 1);
    cache.wake_transient_retries();
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(
        client.request_count(),
        1,
        "wake while in flight must not send a duplicate"
    );

    // Request 1 fails with Busy -> Transient.
    let (req1_id, _, req1_corr) = client.request_log()[0].clone();
    let before = wakes.load(Ordering::Acquire);
    client.deliver_failed(req1_id, SyncConversationPictureOutcome::Busy);
    wait_for_wake_count(&wakes, before + 2);

    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(cache.failure(&embed.asset), Some(ImageLoadFailure::Transient));

    // Wake transient retries -> request 2 starts.
    cache.wake_transient_retries();
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(client.request_count(), 2);

    // A stale Transient delivery for request 1 while request 2 is in flight must be dropped.
    client.deliver_stale(
        req1_id,
        req1_corr,
        ConversationPictureResult::Failed(SyncConversationPictureOutcome::Busy),
    );
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(
        client.request_count(),
        2,
        "stale transient must not trigger a 3rd request"
    );

    // Request 2 succeeds and uploads.
    let req2_id = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req2_id, [640, 320], make_png(640, 320, [10, 200, 120, 255]));
    wait_for_wake_count(&wakes, before + 2);
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert!(cache.has_uploaded_texture(&embed.asset));
    assert_eq!(client.request_count(), 2);
}

#[test]
fn neighbour_stamp_change_cancels_in_flight_before_refetch() {
    let embed_v1 = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("overwritten.png"),
        width: 800,
        height: 600,
        fallback: String::new(),
    };
    let doc1 = doc_with_embeds(1, vec![embed_v1.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, doc_map, content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc1, 4, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    // Frame 1: rev 1 stamped (800x600) request in flight.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed_v1), 1, 600.0);
    assert_eq!(client.request_count(), 1);
    let (req1_id, _, req1_corr) = client.request_log()[0].clone();

    // Rev 2 arrives with a DIFFERENT stamp (1200x400) while rev 1 is still in flight.
    let embed_v2 = Embed {
        width: 1_200,
        height: 400,
        ..embed_v1
    };
    let doc2 = doc_with_embeds(2, vec![embed_v2.clone()]);
    reconcile_remote_doc_update(&mut cache, &doc_map, &content_states, 4, &doc2);

    // Rev 1 wire request must already be cancelled before rev 2 submits.
    assert!(client.cancelled_ids().contains(&req1_id));
    assert!(client.in_flight_ids().is_empty());

    // Frame 2: submits rev 2 request.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed_v2), 2, 600.0);
    assert_eq!(client.request_count(), 2);
    assert_eq!(client.request_log()[1].1.revision, 2);

    // Late delivery for cancelled rev 1 is dropped; rev 2 delivers and uploads.
    client.deliver_stale(
        req1_id,
        req1_corr,
        ConversationPictureResult::Ready {
            original_size: [400, 400],
            encoded_size: [400, 400],
            format: SyncConversationPictureFormat::Png,
            total_bytes: 16,
            bytes: make_png(400, 400, [255, 0, 0, 255]),
        },
    );
    let req2_id = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req2_id, [1_200, 400], make_png(1_200, 400, [0, 255, 0, 255]));
    wait_for_wake_count(&wakes, before + 2);

    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed_v2), 2, 600.0);
    assert!(cache.has_uploaded_texture(&embed_v2.asset));
    assert_eq!(cache.known_size(&embed_v2.asset), Some([1_200, 400]));
    assert_eq!(client.request_count(), 2);
}

#[test]
fn neighbour_scroll_out_and_in_retains_uploaded_and_cancels_in_flight() {
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("scroll.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc = doc_with_embeds(1, vec![embed.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, _doc_map, _content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc, 6, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    // Scroll in -> request 1 in flight.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(client.request_count(), 1);
    let req1_id = client.in_flight_ids()[0];

    // Scroll out while in flight -> request 1 cancelled immediately.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, &[], 1, 600.0);
    assert!(client.cancelled_ids().contains(&req1_id));
    assert!(client.in_flight_ids().is_empty());

    // Scroll back in -> request 2 starts and completes.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(client.request_count(), 2);
    let req2_id = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req2_id, [500, 300], make_png(500, 300, [90, 90, 200, 255]));
    wait_for_wake_count(&wakes, before + 2);
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert!(cache.has_uploaded_texture(&embed.asset));

    // Scroll out and back in after upload -> texture retained, zero new wire requests.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, &[], 1, 600.0);
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert!(cache.has_uploaded_texture(&embed.asset));
    assert_eq!(client.request_count(), 2);
}

#[test]
fn neighbour_two_panels_of_same_home_panel_send_one_each() {
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("shared_home.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc = doc_with_embeds(1, vec![embed.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache_a, _, _, wakes_a) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc, 8, 64 * 1024 * 1024);
    let (mut cache_b, _, _, wakes_b) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc, 8, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    let _ = paint_embeds_frame(&ctx, &mut cache_a, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    let _ = paint_embeds_frame(&ctx, &mut cache_b, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(client.request_count(), 2, "each away panel owns one request");
    let log = client.request_log();
    assert_ne!(log[0].0, log[1].0, "distinct wire request ids");
    assert_ne!(log[0].2, log[1].2, "distinct correlation ids");

    let png = make_png(320, 240, [200, 100, 40, 255]);
    let before_a = wakes_a.load(Ordering::Acquire);
    let before_b = wakes_b.load(Ordering::Acquire);
    for id in client.in_flight_ids() {
        client.deliver_ready(id, [320, 240], png.clone());
    }
    wait_for_wake_count(&wakes_a, before_a + 2);
    wait_for_wake_count(&wakes_b, before_b + 2);

    let _ = paint_embeds_frame(&ctx, &mut cache_a, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    let _ = paint_embeds_frame(&ctx, &mut cache_b, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert!(cache_a.has_uploaded_texture(&embed.asset));
    assert!(cache_b.has_uploaded_texture(&embed.asset));
    assert_eq!(client.request_count(), 2);
}

#[test]
fn neighbour_reconnect_retries_once_without_duplication() {
    let embed = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("reconnect.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc = doc_with_embeds(1, vec![embed.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, _doc_map, _content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc, 11, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    // Frame 1: request 1 in flight.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(client.request_count(), 1);

    // Disconnect aborts request 1; reconnect wakes retries immediately after poll_worker.
    let before = wakes.load(Ordering::Acquire);
    client.simulate_disconnect();
    wait_for_wake_count(&wakes, before + 2);
    client.simulate_reconnect();
    cache.poll_worker();
    cache.wake_transient_retries();

    // Frame 2: submits exactly 1 retry request.
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert_eq!(client.request_count(), 2);

    let req2_id = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req2_id, [700, 350], make_png(700, 350, [30, 140, 210, 255]));
    wait_for_wake_count(&wakes, before + 2);

    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed), 1, 600.0);
    assert!(cache.has_uploaded_texture(&embed.asset));
    assert_eq!(client.request_count(), 2);
}

#[test]
fn reviewer_unstamped_then_matching_stamp_sends_one_request_and_keeps_texture_without_placeholder_frame() {
    use crate::conversation_view::image_cache::ImageEmbedPaintState;

    let embed_rev_n = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("new_chart.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc_n = doc_with_embeds(10, vec![embed_rev_n.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, doc_map, content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc_n, 21, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    // Frame 1 (rev N, unstamped): paints Placeholder and sends 1 wire request.
    assert!(matches!(
        cache.paint_state_for_embed(&embed_rev_n),
        ImageEmbedPaintState::Placeholder { known_size: None, .. }
    ));
    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_rev_n),
        10,
        600.0,
    );
    assert_eq!(client.request_count(), 1);

    // Wire delivers 960x480 before rev N+1 arrives.
    let req1_id = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req1_id, [960, 480], make_png(960, 480, [40, 180, 120, 255]));
    wait_for_wake_count(&wakes, before + 2);

    // Frame 2: uploads texture and enters Ready paint state.
    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_rev_n),
        10,
        600.0,
    );
    let tex_before = match cache.paint_state_for_embed(&embed_rev_n) {
        ImageEmbedPaintState::Ready {
            texture_id,
            file_size: [960, 480],
            ..
        } => texture_id,
        other => panic!("expected Ready 960x480 before stamp rev, got {other:?}"),
    };

    // Rev N+1 arrives with the matching 960x480 stamp.
    let embed_rev_n1 = Embed {
        width: 960,
        height: 480,
        ..embed_rev_n
    };
    let doc_n1 = doc_with_embeds(11, vec![embed_rev_n1.clone()]);
    reconcile_remote_doc_update(&mut cache, &doc_map, &content_states, 21, &doc_n1);

    // Immediately after reconciling rev N+1 and across subsequent frames:
    // painted state stays Ready with the exact same texture_id, zero placeholder frames, 1 wire request total.
    for _ in 0..3 {
        match cache.paint_state_for_embed(&embed_rev_n1) {
            ImageEmbedPaintState::Ready {
                texture_id,
                file_size: [960, 480],
                ..
            } => assert_eq!(texture_id, tex_before, "texture must not be dropped or re-uploaded"),
            other => panic!("expected Ready without placeholder flicker, got {other:?}"),
        }
        let _ = paint_embeds_frame(
            &ctx,
            &mut cache,
            &metrics,
            std::slice::from_ref(&embed_rev_n1),
            11,
            600.0,
        );
        assert_eq!(client.request_count(), 1, "must send exactly one wire request");
        assert!(client.cancelled_ids().is_empty(), "must cancel nothing");
    }
}

#[test]
fn reviewer_unstamped_then_matching_stamp_while_in_flight_keeps_single_transfer() {
    use crate::conversation_view::image_cache::ImageEmbedPaintState;

    let embed_rev_n = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("in_flight_chart.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc_n = doc_with_embeds(10, vec![embed_rev_n.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, doc_map, content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc_n, 22, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    // Frame 1 (rev N, unstamped): sends 1 wire request.
    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_rev_n),
        10,
        600.0,
    );
    assert_eq!(client.request_count(), 1);
    let req1_id = client.in_flight_ids()[0];

    // Rev N+1 arrives with stamp 960x480 WHILE req 1 is still in flight.
    let embed_rev_n1 = Embed {
        width: 960,
        height: 480,
        ..embed_rev_n
    };
    let doc_n1 = doc_with_embeds(11, vec![embed_rev_n1.clone()]);
    reconcile_remote_doc_update(&mut cache, &doc_map, &content_states, 22, &doc_n1);

    // Transfer must NOT be cancelled or restarted; box immediately reserves 960x480.
    assert!(client.cancelled_ids().is_empty());
    assert_eq!(client.in_flight_ids(), vec![req1_id]);
    assert!(matches!(
        cache.paint_state_for_embed(&embed_rev_n1),
        ImageEmbedPaintState::Placeholder {
            known_size: Some([960, 480]),
            ..
        }
    ));
    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_rev_n1),
        11,
        600.0,
    );
    assert_eq!(client.request_count(), 1);

    // Original in-flight transfer completes with matching 960x480 bytes.
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req1_id, [960, 480], make_png(960, 480, [80, 120, 220, 255]));
    wait_for_wake_count(&wakes, before + 2);

    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_rev_n1),
        11,
        600.0,
    );
    assert!(matches!(
        cache.paint_state_for_embed(&embed_rev_n1),
        ImageEmbedPaintState::Ready {
            file_size: [960, 480],
            ..
        }
    ));
    assert_eq!(client.request_count(), 1, "still exactly one wire request");
}

#[test]
fn stamp_disagreeing_with_delivered_size_after_delivery_keeps_stamp_box_and_refetches_once() {
    use crate::conversation_view::image_cache::ImageEmbedPaintState;

    // Delivered unstamped [960, 480], then rev N+1 stamps [1200, 400] -> refetches once.
    // Even if the refetch also delivers [960, 480], stamp [1200, 400] wins for the box and no 3rd request is sent.
    let embed_n = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("mismatch_a.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc_n = doc_with_embeds(1, vec![embed_n.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, doc_map, content_states, wakes) =
        make_remote_cache(Arc::clone(&client), Arc::clone(&worker), &doc_n, 23, 64 * 1024 * 1024);
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed_n), 1, 600.0);
    let req1 = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req1, [960, 480], make_png(960, 480, [10, 100, 200, 255]));
    wait_for_wake_count(&wakes, before + 2);
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed_n), 1, 600.0);
    assert!(cache.has_uploaded_texture(&embed_n.asset));

    let embed_n1 = Embed {
        width: 1_200,
        height: 400,
        ..embed_n
    };
    let doc_n1 = doc_with_embeds(2, vec![embed_n1.clone()]);
    reconcile_remote_doc_update(&mut cache, &doc_map, &content_states, 23, &doc_n1);
    assert!(!cache.has_uploaded_texture(&embed_n1.asset));
    assert_eq!(cache.known_size(&embed_n1.asset), Some([1_200, 400]));

    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed_n1), 2, 600.0);
    assert_eq!(client.request_count(), 2, "must refetch once on mismatch");
    let req2 = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req2, [960, 480], make_png(960, 480, [20, 140, 200, 255]));
    wait_for_wake_count(&wakes, before + 2);
    let _ = paint_embeds_frame(&ctx, &mut cache, &metrics, std::slice::from_ref(&embed_n1), 2, 600.0);
    assert!(matches!(
        cache.paint_state_for_embed(&embed_n1),
        ImageEmbedPaintState::Ready {
            file_size: [1_200, 400],
            ..
        }
    ));
    assert_eq!(
        client.request_count(),
        2,
        "must not loop past the single mismatch refetch"
    );
}

#[test]
fn stamp_disagreeing_with_delivered_size_while_in_flight_keeps_stamp_box_and_refetches_once() {
    use crate::conversation_view::image_cache::ImageEmbedPaintState;

    // Unstamped in flight, rev N+1 stamps [1200, 400] while in flight, req 1 delivers stale [960, 480].
    // Drops stale bytes, keeps stamp box [1200, 400], fetches once more (req 2), then uploads [1200, 400].
    let embed_initial = Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new("mismatch_b.png"),
        width: 0,
        height: 0,
        fallback: String::new(),
    };
    let doc_initial = doc_with_embeds(1, vec![embed_initial.clone()]);
    let client = FakePictureClient::new(4);
    let worker = DecodeWorker::spawn();
    let (mut cache, doc_map, content_states, wakes) = make_remote_cache(
        Arc::clone(&client),
        Arc::clone(&worker),
        &doc_initial,
        24,
        64 * 1024 * 1024,
    );
    let ctx = egui::Context::default();
    let metrics = crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark);

    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_initial),
        1,
        600.0,
    );
    assert_eq!(client.request_count(), 1);
    let req1 = client.in_flight_ids()[0];

    let embed_stamped = Embed {
        width: 1_200,
        height: 400,
        ..embed_initial
    };
    let doc_stamped = doc_with_embeds(2, vec![embed_stamped.clone()]);
    reconcile_remote_doc_update(&mut cache, &doc_map, &content_states, 24, &doc_stamped);
    assert_eq!(client.request_count(), 1, "kept in flight on a first stamp");

    // Req 1 delivers stale [960, 480] -> backend drops it and sends 1 refetch at rev 2.
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req1, [960, 480], make_png(960, 480, [200, 40, 40, 255]));
    wait_for_wake_count(&wakes, before + 2);
    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_stamped),
        2,
        600.0,
    );
    assert!(!cache.has_uploaded_texture(&embed_stamped.asset));
    assert_eq!(client.request_count(), 2, "refetched once on in-flight mismatch");
    assert_eq!(client.request_log()[1].1.revision, 2);
    assert!(matches!(
        cache.paint_state_for_embed(&embed_stamped),
        ImageEmbedPaintState::Placeholder {
            known_size: Some([1_200, 400]),
            ..
        }
    ));

    // Req 2 delivers matching [1200, 400] -> uploads cleanly.
    let req2 = client.in_flight_ids()[0];
    let before = wakes.load(Ordering::Acquire);
    client.deliver_ready(req2, [1_200, 400], make_png(1_200, 400, [40, 220, 80, 255]));
    wait_for_wake_count(&wakes, before + 2);
    let _ = paint_embeds_frame(
        &ctx,
        &mut cache,
        &metrics,
        std::slice::from_ref(&embed_stamped),
        2,
        600.0,
    );
    assert!(matches!(
        cache.paint_state_for_embed(&embed_stamped),
        ImageEmbedPaintState::Ready {
            file_size: [1_200, 400],
            ..
        }
    ));
    assert_eq!(client.request_count(), 2);
}

mod capacity_wait;
mod paint_states;
