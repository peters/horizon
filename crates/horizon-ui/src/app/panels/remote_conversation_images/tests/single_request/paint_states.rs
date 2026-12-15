//! What an away picture entry paints through failures and retries, with the real backend, the
//! real cache and a fake wire client.

use super::*;
use crate::conversation_view::image_cache::ImageEmbedPaintState;

const DIMS_A: [u32; 2] = [800, 400];
const DIMS_B: [u32; 2] = [1_200, 400];
const BIG_BUDGET: usize = 64 * 1024 * 1024;

fn picture_embed(name: &str, stamp: Option<[u32; 2]>) -> Embed {
    let [width, height] = stamp.unwrap_or([0, 0]);
    Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(name),
        width,
        height,
        fallback: String::new(),
    }
}

struct PaintRig {
    cache: ConversationImageCache,
    doc_map: Arc<Mutex<RemoteDocEmbedMap>>,
    content_states: Arc<Mutex<HashMap<AssetRef, AwayPictureContent>>>,
    wakes: Arc<AtomicUsize>,
    client: Arc<FakePictureClient>,
    clock: Arc<Mutex<Instant>>,
    ctx: egui::Context,
    metrics: ConversationMetrics,
    stream_epoch: u64,
    revision: u64,
}

impl PaintRig {
    fn new(worker: &Arc<DecodeWorker>, embed: &Embed, stream_epoch: u64) -> Self {
        let client = FakePictureClient::new(4);
        let clock = Arc::new(Mutex::new(Instant::now()));
        let cache_clock = Arc::clone(&clock);
        let doc = doc_with_embeds(1, vec![embed.clone()]);
        let (cache, doc_map, content_states, wakes) = make_remote_cache_with_clock(
            Arc::clone(&client),
            Arc::clone(worker),
            &doc,
            stream_epoch,
            BIG_BUDGET,
            Box::new(move || *cache_clock.lock().expect("clock")),
        );
        Self {
            cache,
            doc_map,
            content_states,
            wakes,
            client,
            clock,
            ctx: egui::Context::default(),
            metrics: crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark),
            stream_epoch,
            revision: 1,
        }
    }

    /// Paint one frame with `embed` visible and return the height of its box.
    fn visible_frame(&mut self, embed: &Embed) -> f32 {
        let heights = paint_embeds_frame(
            &self.ctx,
            &mut self.cache,
            &self.metrics,
            std::slice::from_ref(embed),
            self.revision,
            600.0,
        );
        heights[0]
    }

    fn hidden_frame(&mut self) {
        let _ = paint_embeds_frame(&self.ctx, &mut self.cache, &self.metrics, &[], self.revision, 600.0);
    }

    fn new_revision(&mut self, embed: &Embed) {
        self.revision += 1;
        let doc = doc_with_embeds(self.revision, vec![embed.clone()]);
        reconcile_remote_doc_update(
            &mut self.cache,
            &self.doc_map,
            &self.content_states,
            self.stream_epoch,
            &doc,
        );
    }

    fn advance(&self, by: Duration) {
        *self.clock.lock().expect("clock") += by;
    }

    fn in_flight(&self) -> Option<u64> {
        self.client.in_flight_ids().first().copied()
    }

    fn deliver_ready(&self, wire_id: u64, size: [u32; 2]) {
        self.deliver_png(wire_id, size, make_png(16, 8, [10, 100, 200, 255]));
    }

    fn deliver_png(&self, wire_id: u64, size: [u32; 2], png: Vec<u8>) {
        let before = self.wakes.load(Ordering::Acquire);
        self.client.deliver_ready(wire_id, size, png);
        wait_for_wake_count(&self.wakes, before + 2);
    }

    fn deliver_failed(&self, wire_id: u64, outcome: SyncConversationPictureOutcome) {
        let before = self.wakes.load(Ordering::Acquire);
        self.client.deliver_failed(wire_id, outcome);
        wait_for_wake_count(&self.wakes, before + 2);
    }

    fn painted(&self, embed: &Embed) -> ImageEmbedPaintState {
        self.cache.paint_state_for_embed(embed)
    }
}

fn assert_placeholder(state: ImageEmbedPaintState, box_size: Option<[u32; 2]>, when: &str) {
    match state {
        ImageEmbedPaintState::Placeholder { known_size, .. } => assert_eq!(known_size, box_size, "{when}"),
        other => panic!("{when}: expected the placeholder, got {other:?}"),
    }
}

fn assert_same_height(heights: &[f32], when: &str) {
    let first = heights[0];
    assert!(
        heights.iter().all(|h| (h - first).abs() < 0.01),
        "{when}: the box height must not change: {heights:?}"
    );
}

pub(super) fn check_unstamped_delivery(delay: Duration) {
    let worker = DecodeWorker::spawn();
    for (name, stamp) in [("zero_stamp.png", None), ("oob_stamp.png", Some([10_000, 10_000]))] {
        let embed = picture_embed(name, stamp);
        let mut rig = PaintRig::new(&worker, &embed, 5);
        let initial = rig.visible_frame(&embed);
        assert_eq!(rig.client.request_count(), 1, "{name}: initial request");
        assert_eq!(rig.cache.known_size(&embed.asset), None, "{name}");

        // A large decode exercises the remote shrink policy. Its cost must not set the arrival time.
        let wire_id = rig.in_flight().expect("first request");
        rig.advance(delay);
        rig.deliver_png(wire_id, [2_000, 1_000], make_png(1_600, 800, [40, 120, 220, 255]));
        let uploaded = rig.visible_frame(&embed);
        assert!(rig.cache.has_uploaded_texture(&embed.asset), "{name}");
        assert_eq!(rig.cache.known_size(&embed.asset), Some([2_000, 1_000]));
        assert_eq!(rig.client.request_count(), 1, "{name}: after upload");
        for _ in 0..3 {
            rig.advance(Duration::from_millis(16));
            assert_same_height(&[uploaded, rig.visible_frame(&embed)], name);
            assert_eq!(rig.client.request_count(), 1, "{name}: steady state");
        }
        rig.hidden_frame();
        let returned = rig.visible_frame(&embed);
        assert!((returned - initial).abs() > 1.0, "{name}: use the known size on return");
        assert_eq!(painted_box(rig.painted(&embed)), Some([2_000, 1_000]));
        let expected = if delay < Duration::from_millis(120) {
            returned
        } else {
            initial
        };
        assert_same_height(&[uploaded, expected], name);
        assert_eq!(rig.client.request_count(), 1, "{name}: back in view");
    }
}

/// Review round 4: an unstamped picture gets `Busy`, the wait ends, the retry is in flight.
#[test]
fn reviewer_unstamped_busy_retry_in_flight_paints_placeholder_with_constant_box() {
    let worker = DecodeWorker::spawn();
    let embed = picture_embed("busy_unstamped.png", None);
    let mut rig = PaintRig::new(&worker, &embed, 31);
    let mut heights = Vec::new();

    heights.push(rig.visible_frame(&embed));
    let first = rig.in_flight().expect("first request");
    rig.deliver_failed(first, SyncConversationPictureOutcome::Busy);

    // The wait between attempts.
    heights.push(rig.visible_frame(&embed));
    assert_eq!(rig.cache.failure(&embed.asset), Some(ImageLoadFailure::Transient));
    assert_placeholder(rig.painted(&embed), None, "in the wait");
    assert_eq!(rig.client.request_count(), 1);

    // The wait ends: the retry is in flight.
    rig.advance(Duration::from_secs(4));
    heights.push(rig.visible_frame(&embed));
    assert_eq!(rig.client.request_count(), 2, "one retry");
    assert_placeholder(rig.painted(&embed), None, "retry in flight");
    heights.push(rig.visible_frame(&embed));
    assert_placeholder(rig.painted(&embed), None, "retry in flight, next frame");
    assert_same_height(&heights, "unstamped, before the bytes");

    // The bytes arrive: the picture. The box gets the delivered size one time.
    let retry = rig.in_flight().expect("retry request");
    rig.deliver_ready(retry, DIMS_A);
    let _ = rig.visible_frame(&embed);
    assert!(matches!(
        rig.painted(&embed),
        ImageEmbedPaintState::Ready { file_size: DIMS_A, .. }
    ));
    let after = [rig.visible_frame(&embed), rig.visible_frame(&embed)];
    assert_same_height(&after, "unstamped, after the bytes");
    assert_eq!(rig.client.request_count(), 2);
}

/// The same sequence with a stamp: the box height is the same in each frame, also after upload.
#[test]
fn stamped_busy_retry_keeps_the_reserved_box_through_wait_retry_and_upload() {
    let worker = DecodeWorker::spawn();
    let embed = picture_embed("busy_stamped.png", Some(DIMS_A));
    let mut rig = PaintRig::new(&worker, &embed, 32);
    let mut heights = Vec::new();

    heights.push(rig.visible_frame(&embed));
    for attempt in 1..=2_u32 {
        let wire_id = rig.in_flight().expect("request in flight");
        rig.deliver_failed(wire_id, SyncConversationPictureOutcome::Busy);
        heights.push(rig.visible_frame(&embed));
        assert_placeholder(rig.painted(&embed), Some(DIMS_A), "in the wait");
        rig.advance(Duration::from_secs(30));
        heights.push(rig.visible_frame(&embed));
        assert_placeholder(rig.painted(&embed), Some(DIMS_A), "retry in flight");
        assert_eq!(rig.client.request_count(), 1 + attempt as usize);
    }
    let wire_id = rig.in_flight().expect("last request");
    rig.deliver_ready(wire_id, DIMS_A);
    heights.push(rig.visible_frame(&embed));
    heights.push(rig.visible_frame(&embed));
    assert!(matches!(
        rig.painted(&embed),
        ImageEmbedPaintState::Ready { file_size: DIMS_A, .. }
    ));
    assert_same_height(&heights, "stamped, whole sequence");
    assert_eq!(rig.client.request_count(), 3);
}

/// `NotFound` is the `Missing` class: the tile stays while the re-probe is in flight.
#[test]
fn not_found_keeps_the_failure_tile_while_its_reprobe_is_in_flight() {
    let worker = DecodeWorker::spawn();
    for stamp in [None, Some(DIMS_A)] {
        let embed = picture_embed("absent.png", stamp);
        let mut rig = PaintRig::new(&worker, &embed, 33);
        let mut tile_heights = Vec::new();

        let _ = rig.visible_frame(&embed);
        let first = rig.in_flight().expect("first request");
        rig.deliver_failed(first, SyncConversationPictureOutcome::NotFound);
        tile_heights.push(rig.visible_frame(&embed));
        assert!(matches!(
            rig.painted(&embed),
            ImageEmbedPaintState::Failed {
                failure: ImageLoadFailure::Missing,
                ..
            }
        ));

        rig.advance(Duration::from_secs(2));
        tile_heights.push(rig.visible_frame(&embed));
        assert_eq!(rig.client.request_count(), 2, "one re-probe");
        assert!(
            matches!(
                rig.painted(&embed),
                ImageEmbedPaintState::Failed {
                    failure: ImageLoadFailure::Missing,
                    ..
                }
            ),
            "the tile stays while the re-probe is in flight"
        );
        tile_heights.push(rig.visible_frame(&embed));
        assert_same_height(&tile_heights, "missing tile");

        let reprobe = rig.in_flight().expect("re-probe request");
        rig.deliver_ready(reprobe, DIMS_A);
        let _ = rig.visible_frame(&embed);
        assert!(matches!(
            rig.painted(&embed),
            ImageEmbedPaintState::Ready { file_size: DIMS_A, .. }
        ));
        assert_eq!(rig.client.request_count(), 2);
    }
}

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// The size that reserves the box of a painted state, or `None` for the standard box. A
/// failure tile has a box as each other state has.
fn painted_box(state: ImageEmbedPaintState) -> Option<[u32; 2]> {
    match state {
        ImageEmbedPaintState::Placeholder { known_size, .. } => known_size,
        ImageEmbedPaintState::Ready {
            file_size,
            standard_box,
            ..
        } => (!standard_box).then_some(file_size),
        ImageEmbedPaintState::Failed { box_size, .. } => box_size,
    }
}

/// Model property over random event orders for one picture entry:
///
/// (a) wire requests never exceed the first fetch plus content changes, allowed retries and
///     cancelled or dropped transfers;
/// (b) the failure tile is painted only after a `NotFound` or a final failure, never for a
///     transient failure;
/// (c) the box size changes only when the stamp of the document changes, when bytes are
///     accepted, or while the row is not on the screen.
#[test]
fn model_property_random_event_orders_bound_requests_painted_state_and_box_size() {
    let worker = DecodeWorker::spawn();
    for seed in 1..=150_u64 {
        run_paint_model(&worker, seed);
    }
}

const MODEL_STAMPS: [Option<[u32; 2]>; 3] = [None, Some(DIMS_A), Some(DIMS_B)];

fn pick<T: Copy>(rng: &mut XorShift, items: &[T]) -> T {
    let index = usize::try_from(rng.below(items.len() as u64)).expect("index");
    items[index]
}

/// What the model knows about one picture entry, apart from the code under test.
struct PaintModel {
    embed: Embed,
    stamp: Option<[u32; 2]>,
    /// The last valid stamp that a document revision gave.
    known_stamp: Option<[u32; 2]>,
    /// Upper bound of the wire requests that the events up to now permit.
    credits: usize,
    /// A `NotFound` or a final failure was delivered since the last uploaded texture.
    hard_failure: bool,
    hard_failure_unapplied: bool,
    /// Bytes were delivered and the cache did not poll them yet.
    ready_unapplied: bool,
    /// Bytes were polled outside a frame and wait for their upload.
    preview_pending: bool,
    last_box: Option<[u32; 2]>,
}

impl PaintModel {
    fn new(rig: &PaintRig, embed: Embed, stamp: Option<[u32; 2]>) -> Self {
        let last_box = painted_box(rig.painted(&embed));
        Self {
            embed,
            stamp,
            known_stamp: stamp,
            // The first fetch, and one mismatch refetch if the entry starts with a stamp.
            credits: 1 + usize::from(stamp.is_some()),
            hard_failure: false,
            hard_failure_unapplied: false,
            ready_unapplied: false,
            preview_pending: false,
            last_box,
        }
    }

    /// Apply one random event. Return `true` if the event permits a change of the box size.
    fn apply_event(&mut self, rig: &mut PaintRig, rng: &mut XorShift, event: u64) -> bool {
        match event {
            0..=3 => {
                let _ = rig.visible_frame(&self.embed);
                self.frame_polled(false)
            }
            4 => {
                if rig.in_flight().is_some() || self.ready_unapplied || self.preview_pending {
                    // A cancelled transfer or a dropped preview is fetched again.
                    self.credits += 1;
                }
                rig.hidden_frame();
                let _ = self.frame_polled(false);
                // A row that is not on the screen can take the box of its size.
                true
            }
            5 => {
                let next = pick(rng, &MODEL_STAMPS);
                if let Some(dims) = next {
                    self.credits += match self.known_stamp {
                        Some(known) if known == dims => 0,
                        // A different stamp: one refetch and at most one mismatch refetch.
                        Some(_) => 2,
                        // A first stamp: at most one mismatch refetch.
                        None => 1,
                    };
                    self.known_stamp = Some(dims);
                }
                let stamp_changed = next != self.stamp;
                self.stamp = next;
                self.embed = picture_embed("model.png", next);
                rig.new_revision(&self.embed);
                stamp_changed
            }
            6..=10 => {
                if let Some(wire_id) = rig.in_flight() {
                    self.deliver(rig, wire_id, event);
                }
                false
            }
            _ => {
                if rng.below(2) == 0 {
                    rig.advance(Duration::from_secs(pick(rng, &[1, 5, 40])));
                    false
                } else {
                    // A sync reconnect.
                    rig.cache.poll_worker();
                    rig.cache.wake_transient_retries();
                    self.frame_polled(true)
                }
            }
        }
    }

    fn deliver(&mut self, rig: &PaintRig, wire_id: u64, event: u64) {
        match event {
            6 | 7 => {
                rig.deliver_ready(wire_id, if event == 6 { DIMS_A } else { DIMS_B });
                self.ready_unapplied = true;
            }
            8 => {
                rig.deliver_failed(wire_id, SyncConversationPictureOutcome::Busy);
                self.credits += 1;
            }
            9 => {
                rig.deliver_failed(wire_id, SyncConversationPictureOutcome::NotFound);
                self.credits += 1;
                (self.hard_failure, self.hard_failure_unapplied) = (true, true);
            }
            _ => {
                rig.deliver_failed(wire_id, SyncConversationPictureOutcome::TooLarge);
                (self.hard_failure, self.hard_failure_unapplied) = (true, true);
            }
        }
    }

    /// The cache polled its outcomes. Delivered bytes permit a change of the box size.
    fn frame_polled(&mut self, outside_frame: bool) -> bool {
        let bytes_accepted = self.ready_unapplied;
        self.preview_pending = outside_frame && (self.preview_pending || bytes_accepted);
        (self.ready_unapplied, self.hard_failure_unapplied) = (false, false);
        bytes_accepted
    }

    fn check(&mut self, rig: &PaintRig, box_may_change: bool, when: &str) {
        // (a) Requests are bounded, and one asset never has two requests at the same time.
        let requests = rig.client.request_count();
        assert!(
            requests <= self.credits,
            "{when}: {requests} wire requests, {} permitted",
            self.credits
        );
        assert!(rig.client.in_flight_ids().len() <= 1, "{when}: two requests in flight");
        assert!(rig.cache.in_flight_count() <= 1, "{when}");

        // (b) The failure tile needs a `NotFound` or a final failure.
        let painted = rig.painted(&self.embed);
        if let ImageEmbedPaintState::Failed { failure, .. } = painted {
            assert!(
                self.hard_failure,
                "{when}: failure tile {failure:?} without a hard failure"
            );
            assert_ne!(failure, ImageLoadFailure::Transient, "{when}");
        }
        if rig.cache.has_uploaded_texture(&self.embed.asset) && !self.hard_failure_unapplied {
            self.hard_failure = false;
        }

        // (c) The box changes only with the stamp of the document, with accepted bytes, or
        // while the row is not on the screen.
        let now_box = painted_box(painted);
        assert!(
            now_box == self.last_box || box_may_change,
            "{when}: box changed from {:?} to {now_box:?}",
            self.last_box
        );
        self.last_box = now_box;
    }
}

fn run_paint_model(worker: &Arc<DecodeWorker>, seed: u64) {
    let mut rng = XorShift(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let stamp = pick(&mut rng, &MODEL_STAMPS[..2]);
    let embed = picture_embed("model.png", stamp);
    let mut rig = PaintRig::new(worker, &embed, 40);
    let mut model = PaintModel::new(&rig, embed, stamp);
    for step in 0..80 {
        let event = rng.below(12);
        let box_may_change = model.apply_event(&mut rig, &mut rng, event);
        model.check(
            &rig,
            box_may_change,
            &format!("seed {seed}, step {step}, event {event}"),
        );
    }
}
