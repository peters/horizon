//! Regression tests for the retry of a picture that did not decode: a file that an agent
//! is still writing must load when the file is complete, and a file that is really corrupt
//! must do bounded work.

use std::collections::VecDeque;
use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Context, Pos2, RawInput, Rect, Vec2};
use horizon_conversation::{AssetRef, Block, BlockBody, BlockId, ConversationDocument, Embed, EmbedKind, Node};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};
use horizon_core::picture::PreviewPicture;

use super::image_budget::{MAX_REDECODES_PER_IMAGE_PER_WINDOW, REDECODE_WINDOW};
use super::image_cache::{
    ConversationImageCache, DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES, ImageDecodeBackend, ImageSubmitRefusal,
    MAX_CACHED_IMAGE_ENTRIES, MAX_UPLOADED_TEXTURES,
};
use super::{ConversationView, ConversationViewOptions};
use crate::test_egui::DiscardTextures as _;

const FILE_SIZE: [u32; 2] = [64, 48];

/// The file that the stand-in worker reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FileState {
    /// The file has no bytes: the probe fails.
    Empty,
    /// The header is complete and the pixel data is not: the probe succeeds, the decode fails.
    Truncated,
    /// The file is complete.
    Complete,
}

struct WorkerState {
    file: FileState,
    outcomes: VecDeque<ImageWorkerOutcome>,
    /// The clock time of each request, in the sequence of the requests.
    requests: Vec<Instant>,
    decodes: usize,
}

struct StandInWorker {
    state: Arc<Mutex<WorkerState>>,
    clock: Arc<Mutex<Instant>>,
    ctx: Context,
}

impl ImageDecodeBackend for StandInWorker {
    fn submit(
        &self,
        generation: u64,
        asset: AssetRef,
        _roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, ImageSubmitRefusal> {
        let now = *self.clock.lock().expect("clock");
        let mut state = self.state.lock().expect("lock");
        state.requests.push(now);
        let result = match (phase, state.file) {
            (ImageLoadPhase::ProbeHeader, FileState::Empty) => Err(ImageLoadFailure::DecodeError),
            (ImageLoadPhase::ProbeHeader, _) => Ok(ImageWorkerPayload::Header {
                file_size: FILE_SIZE,
                byte_len: 205,
            }),
            (ImageLoadPhase::Decode { .. }, FileState::Empty | FileState::Truncated) => {
                state.decodes += 1;
                Err(ImageLoadFailure::DecodeError)
            }
            (ImageLoadPhase::Decode { max_side }, FileState::Complete) => {
                state.decodes += 1;
                let size = [FILE_SIZE[0].min(max_side).max(1), FILE_SIZE[1].min(max_side).max(1)];
                Ok(ImageWorkerPayload::Decoded {
                    preview: PreviewPicture {
                        rgba: vec![128_u8; (size[0] as usize) * (size[1] as usize) * 4],
                        size,
                        file_size: FILE_SIZE,
                    },
                    byte_len: 205,
                })
            }
        };
        state.outcomes.push_back(ImageWorkerOutcome {
            generation,
            asset,
            result,
        });
        drop(state);
        self.ctx.request_repaint();
        Ok(Arc::new(AtomicBool::new(false)))
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.state.lock().expect("lock").outcomes.pop_front()
    }
}

struct Fixture {
    ctx: Context,
    asset: AssetRef,
    state: Arc<Mutex<WorkerState>>,
    clock: Arc<Mutex<Instant>>,
    cache: ConversationImageCache,
    view: ConversationView,
}

impl Fixture {
    fn new(name: &str, file: FileState, view_id: u64) -> Self {
        let ctx = super::tests::test_ctx();
        let state = Arc::new(Mutex::new(WorkerState {
            file,
            outcomes: VecDeque::new(),
            requests: Vec::new(),
            decodes: 0,
        }));
        let clock = Arc::new(Mutex::new(Instant::now()));
        let worker = StandInWorker {
            state: Arc::clone(&state),
            clock: Arc::clone(&clock),
            ctx: ctx.clone(),
        };
        let cache_clock = Arc::clone(&clock);
        let cache = ConversationImageCache::with_backend_and_clock(
            ConversationAssetRoots::default(),
            Box::new(worker),
            Box::new(move || *cache_clock.lock().expect("clock")),
            DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES,
            MAX_UPLOADED_TEXTURES,
            2,
            MAX_CACHED_IMAGE_ENTRIES,
        );
        Self {
            ctx,
            asset: AssetRef::new(name),
            state,
            clock,
            cache,
            view: ConversationView::new(view_id),
        }
    }

    /// Run frames with the document at `revision` until the worker results are applied.
    /// Returns the repaint delay of the last frame.
    fn frames(&mut self, revision: u64) -> Duration {
        let doc = image_doc(self.asset.as_str(), revision);
        let mut delay = Duration::ZERO;
        for _ in 0..4 {
            delay = run_frame(&self.ctx, &mut self.view, &doc, &mut self.cache);
        }
        delay
    }

    fn advance(&self, by: Duration) {
        *self.clock.lock().expect("clock") += by;
    }

    fn set_file(&self, file: FileState) {
        self.state.lock().expect("lock").file = file;
    }

    fn requests(&self) -> usize {
        self.state.lock().expect("lock").requests.len()
    }

    fn decodes(&self) -> usize {
        self.state.lock().expect("lock").decodes
    }
}

fn image_doc(asset: &str, revision: u64) -> ConversationDocument {
    let blocks = vec![Block {
        id: BlockId::new(1),
        body: BlockBody::Agent(vec![Node::Embed(Embed {
            kind: EmbedKind::Image,
            asset: AssetRef::new(asset.to_owned()),
            width: 0,
            height: 0,
            fallback: asset.to_owned(),
        })]),
    }];
    ConversationDocument::from_parts(true, blocks, None, revision, Vec::new())
}

fn run_frame(
    ctx: &Context,
    view: &mut ConversationView,
    doc: &ConversationDocument,
    cache: &mut ConversationImageCache,
) -> Duration {
    let output = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = view.show_with_embed_painter(ui, doc, ConversationViewOptions::default(), cache);
                });
            },
        )
        .discard_textures();
    output
        .viewport_output
        .values()
        .map(|vp| vp.repaint_delay)
        .min()
        .unwrap_or(Duration::MAX)
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        // Pixels that do not compress to a few bytes, so that half of the file has no end.
        let data: Vec<u8> = (0..width * height * 4)
            .map(|i| u8::try_from((i * 31 + i / 7) % 251).expect("fits"))
            .collect();
        writer.write_image_data(&data).expect("png data");
    }
    bytes
}

/// The real worker reads a file that an agent has written in part: one file with half of its
/// bytes and one file with no bytes. The two fail. When the files are complete and the
/// document has a new revision, the two load.
#[test]
fn half_written_and_empty_files_load_when_complete_on_a_new_revision() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let complete = png_bytes(64, 48);
    let half = AssetRef::new("tide-pool-half.png");
    let empty = AssetRef::new("tide-pool-empty.png");
    fs::write(tmp.path().join(half.as_str()), &complete[..complete.len() / 2]).expect("half file");
    fs::write(tmp.path().join(empty.as_str()), b"").expect("empty file");

    let doc = |revision: u64| {
        let blocks = [&half, &empty]
            .into_iter()
            .zip(1_u64..)
            .map(|(asset, id)| Block {
                id: BlockId::new(id),
                body: BlockBody::Agent(vec![Node::Embed(Embed {
                    kind: EmbedKind::Image,
                    asset: asset.clone(),
                    width: 0,
                    height: 0,
                    fallback: asset.as_str().to_owned(),
                })]),
            })
            .collect();
        ConversationDocument::from_parts(true, blocks, None, revision, Vec::new())
    };
    let ctx = super::tests::test_ctx();
    let mut view = ConversationView::new(431);
    let mut cache =
        ConversationImageCache::new(ConversationAssetRoots::for_panel(Some(tmp.path().to_path_buf())), None);

    let first = doc(1);
    let deadline = Instant::now() + Duration::from_secs(10);
    while cache.failure(&half).is_none() || cache.failure(&empty).is_none() {
        let _ = run_frame(&ctx, &mut view, &first, &mut cache);
        assert!(Instant::now() < deadline, "timed out waiting for the two failures");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(cache.failure(&half), Some(ImageLoadFailure::DecodeError));
    assert_eq!(cache.failure(&empty), Some(ImageLoadFailure::DecodeError));

    // The files are complete, but the document did not change: no new request.
    fs::write(tmp.path().join(half.as_str()), &complete).expect("complete file");
    fs::write(tmp.path().join(empty.as_str()), &complete).expect("complete file");
    for _ in 0..3 {
        let _ = run_frame(&ctx, &mut view, &first, &mut cache);
    }
    let requests = cache.stats().header_probes + cache.stats().decode_requests;
    for _ in 0..6 {
        let delay = run_frame(&ctx, &mut view, &first, &mut cache);
        assert_eq!(delay, Duration::MAX, "a failure tile at rest asks for no repaint");
    }
    assert_eq!(cache.stats().header_probes + cache.stats().decode_requests, requests);

    // The next revision requests the two again and they load.
    let second = doc(2);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(cache.has_uploaded_texture(&half) && cache.has_uploaded_texture(&empty)) {
        let _ = run_frame(&ctx, &mut view, &second, &mut cache);
        assert!(Instant::now() < deadline, "timed out waiting for the two pictures");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(cache.failure(&half), None);
    assert_eq!(cache.failure(&empty), None);
}

/// A decode error with a document that does not change does bounded work: no request after
/// the failure, at any time, and no frame asks for a repaint.
#[test]
fn decode_error_with_unchanged_document_does_bounded_work() {
    for (file, view_id) in [(FileState::Truncated, 432), (FileState::Empty, 433)] {
        let mut fixture = Fixture::new("tide-pool-chart.png", file, view_id);
        let _ = fixture.frames(1);
        assert_eq!(
            fixture.cache.failure(&fixture.asset),
            Some(ImageLoadFailure::DecodeError)
        );
        let requests = fixture.requests();
        let repaints = fixture.cache.stats().repaint_requests;

        for round in 0..12 {
            fixture.advance(Duration::from_secs(120));
            let delay = fixture.frames(1);
            assert_eq!(
                delay,
                Duration::MAX,
                "round {round}: a decode error asks for no repaint"
            );
            assert_eq!(
                fixture.requests(),
                requests,
                "round {round}: no request without a new revision"
            );
        }
        assert_eq!(fixture.cache.stats().repaint_requests, repaints);
        assert_eq!(
            fixture.cache.failure(&fixture.asset),
            Some(ImageLoadFailure::DecodeError)
        );

        // The failure is not permanent: the complete file loads on the next revision.
        fixture.set_file(FileState::Complete);
        let _ = fixture.frames(2);
        assert!(fixture.cache.has_uploaded_texture(&fixture.asset));
        assert_eq!(fixture.cache.failure(&fixture.asset), None);
    }
}

/// A file that is really corrupt, with a document that changes 12 times: each revision sends
/// at most one decode, the requests stay in the per-picture rate, and the cache comes to rest.
#[test]
fn corrupt_file_over_twelve_revisions_stays_in_the_rate_bound() {
    for (step, view_id) in [(Duration::from_millis(300), 434), (Duration::from_millis(900), 435)] {
        let mut fixture = Fixture::new("tide-pool-map.png", FileState::Truncated, view_id);
        let _ = fixture.frames(1);
        assert_eq!(
            fixture.cache.failure(&fixture.asset),
            Some(ImageLoadFailure::DecodeError)
        );
        let first_failure_requests = fixture.requests();
        assert_eq!(fixture.decodes(), 1);

        for revision in 2..=13_u64 {
            fixture.advance(step);
            let before = (fixture.requests(), fixture.decodes());
            let _ = fixture.frames(revision);
            assert!(
                fixture.requests() <= before.0 + 1 && fixture.decodes() <= before.1 + 1,
                "revision {revision}: at most one decode for each revision"
            );
            assert_eq!(
                fixture.cache.failure(&fixture.asset),
                Some(ImageLoadFailure::DecodeError),
                "revision {revision}: the failure tile stays"
            );
        }

        // The last revision can wait for the rate. Give it time, then the cache must rest.
        let mut delay = fixture.frames(13);
        if delay != Duration::MAX {
            assert!(
                delay <= REDECODE_WINDOW,
                "the wait is the rate window at most, got {delay:?}"
            );
            fixture.advance(delay);
            let before = fixture.requests();
            delay = fixture.frames(13);
            assert!(fixture.requests() <= before + 1);
        }
        assert_eq!(delay, Duration::MAX, "the cache must come to rest");
        let at_rest = fixture.requests();
        fixture.advance(Duration::from_secs(600));
        assert_eq!(fixture.frames(13), Duration::MAX);
        assert_eq!(fixture.requests(), at_rest, "no request at rest");

        // Each retry is a decode, not a probe followed by a decode.
        let retries = fixture.requests() - first_failure_requests;
        assert_eq!(fixture.decodes() - 1, retries);
        assert!((1..=12).contains(&retries), "got {retries} retries");
        if step >= Duration::from_millis(900) {
            assert_eq!(retries, 12, "revisions slower than the rate get one retry each");
        }

        // No window of the rate length holds more than the rate limit.
        let state = fixture.state.lock().expect("lock");
        let retry_times = &state.requests[first_failure_requests..];
        for (index, start) in retry_times.iter().enumerate() {
            let in_window = retry_times[index..]
                .iter()
                .filter(|time| time.duration_since(*start) < REDECODE_WINDOW)
                .count();
            assert!(
                in_window <= usize::try_from(MAX_REDECODES_PER_IMAGE_PER_WINDOW).expect("fits"),
                "{in_window} requests in one rate window"
            );
        }
    }
}
