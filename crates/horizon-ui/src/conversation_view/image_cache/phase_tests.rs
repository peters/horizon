//! Direct tests of each cell of the phase tables in [`super::entry`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_conversation::{AssetRef, BlockId, Embed, EmbedKind};
use horizon_core::conversation_assets::{
    ConversationAssetRoots, ImageLoadFailure, ImageLoadPhase, ImageWorkerOutcome, ImageWorkerPayload,
};
use horizon_core::picture::PreviewPicture;

use super::entry::{EntryJobState, FinalFailure};
use super::{
    ConversationImageCache, ImageDecodeBackend, ImageEmbedPaintState, MISSING_REPROBE_BASE_INTERVAL,
    missing_reprobe_interval,
};
use crate::conversation_view::EmbedPainter;
use crate::conversation_view::style::ConversationMetrics;
use crate::theme::ResolvedTheme;

const STAMP: [u32; 2] = [800, 400];
const NEW_STAMP: [u32; 2] = [1_000, 500];
const DELIVERED: [u32; 2] = [640, 320];
const ROOMY_BUDGET: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Script {
    submits: Vec<(bool, Arc<AtomicBool>)>,
    outcomes: VecDeque<ImageWorkerOutcome>,
    flushes: usize,
}

/// A backend like the remote one: no cheap header probe, no cheap shrink.
struct ScriptBackend(Arc<Mutex<Script>>);

impl ImageDecodeBackend for ScriptBackend {
    fn submit(
        &self,
        _generation: u64,
        _asset: AssetRef,
        _roots: ConversationAssetRoots,
        phase: ImageLoadPhase,
    ) -> Result<Arc<AtomicBool>, super::ImageSubmitRefusal> {
        let cancel = Arc::new(AtomicBool::new(false));
        let is_probe = matches!(phase, ImageLoadPhase::ProbeHeader);
        self.0
            .lock()
            .expect("script")
            .submits
            .push((is_probe, Arc::clone(&cancel)));
        Ok(cancel)
    }

    fn try_recv(&self) -> Option<ImageWorkerOutcome> {
        self.0.lock().expect("script").outcomes.pop_front()
    }

    fn flush_cancellations(&self) {
        self.0.lock().expect("script").flushes += 1;
    }

    fn max_deliverable_side(&self) -> u32 {
        1_600
    }

    fn supports_non_budget_shrink(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    NoEntry,
    Idle,
    Probing,
    ReprobingMissing(u8),
    Decoding,
    ReadyToUpload,
    WaitingForBudget,
    WaitingForCapacity,
    RetryWait,
    Missing(u8),
    SubmitRefused(ImageLoadFailure),
    DecodeFailed,
    RetryingDecode,
    Failed(FinalFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Painted {
    Placeholder(Option<[u32; 2]>),
    Picture([u32; 2]),
    Tile(ImageLoadFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    Probing,
    Decoding,
    ReprobingMissing,
    ReadyToUpload,
    WaitingForBudget,
    IdleWithTexture,
    RetryWaitSized,
    RetryWaitUnsized,
    Missing,
    DecodeFailed,
    RetryingDecode,
    Failed,
}

const ALL_STARTS: [Start; 12] = [
    Start::Probing,
    Start::Decoding,
    Start::ReprobingMissing,
    Start::ReadyToUpload,
    Start::WaitingForBudget,
    Start::IdleWithTexture,
    Start::RetryWaitSized,
    Start::RetryWaitUnsized,
    Start::Missing,
    Start::DecodeFailed,
    Start::RetryingDecode,
    Start::Failed,
];

fn embed(name: &str, dims: Option<[u32; 2]>) -> Embed {
    let [width, height] = dims.unwrap_or([0, 0]);
    Embed {
        kind: EmbedKind::Image,
        asset: AssetRef::new(name),
        width,
        height,
        fallback: String::new(),
    }
}

fn decoded(file_size: [u32; 2]) -> ImageWorkerPayload {
    ImageWorkerPayload::Decoded {
        preview: PreviewPicture {
            file_size,
            size: [8, 4],
            rgba: vec![200; 8 * 4 * 4],
        },
        byte_len: 1_234,
    }
}

struct Rig {
    cache: ConversationImageCache,
    script: Arc<Mutex<Script>>,
    clock: Arc<Mutex<Instant>>,
    ctx: Context,
    metrics: ConversationMetrics,
    revision: u64,
}

impl Rig {
    fn new() -> Self {
        let script = Arc::new(Mutex::new(Script::default()));
        let clock = Arc::new(Mutex::new(Instant::now()));
        let cache_clock = Arc::clone(&clock);
        let cache = ConversationImageCache::with_backend_and_clock(
            ConversationAssetRoots::default(),
            Box::new(ScriptBackend(Arc::clone(&script))),
            Box::new(move || *cache_clock.lock().expect("clock")),
            ROOMY_BUDGET,
            16,
            2,
            64,
        );
        Self {
            cache,
            script,
            clock,
            ctx: Context::default(),
            metrics: crate::conversation_view::metrics_for_test(1.0, ResolvedTheme::Dark),
            revision: 1,
        }
    }

    /// Run one frame that paints `embeds` and return the height of each painted box.
    fn frame(&mut self, embeds: &[&Embed]) -> Vec<f32> {
        let (cache, metrics, revision) = (&mut self.cache, &self.metrics, self.revision);
        let mut heights = Vec::with_capacity(embeds.len());
        let mut out = self.ctx.run_ui(egui::RawInput::default(), |ui| {
            cache.begin_frame(ui.ctx());
            cache.set_document_revision(revision);
            for embed in embeds {
                let top = ui.cursor().top();
                let _ = cache.paint_embed(ui, BlockId::new(1), embed, 600.0, metrics);
                heights.push(ui.cursor().top() - top);
            }
            cache.end_frame();
        });
        out.textures_delta.clear();
        heights
    }

    fn push(&self, embed: &Embed, result: Result<ImageWorkerPayload, ImageLoadFailure>) {
        self.script
            .lock()
            .expect("script")
            .outcomes
            .push_back(ImageWorkerOutcome {
                generation: self.cache.generation,
                asset: embed.asset.clone(),
                result,
            });
    }

    /// Push one outcome and apply it without a frame.
    fn apply(&mut self, embed: &Embed, result: Result<ImageWorkerPayload, ImageLoadFailure>) {
        self.push(embed, result);
        self.cache.poll_worker();
    }

    fn advance(&self, by: Duration) {
        *self.clock.lock().expect("clock") += by;
    }

    fn sends(&self) -> usize {
        self.script.lock().expect("script").submits.len()
    }

    fn last_send_is_probe(&self) -> bool {
        self.script
            .lock()
            .expect("script")
            .submits
            .last()
            .is_some_and(|(is_probe, _)| *is_probe)
    }

    fn cancels(&self) -> usize {
        let script = self.script.lock().expect("script");
        script
            .submits
            .iter()
            .filter(|(_, cancel)| cancel.load(Ordering::Acquire))
            .count()
    }

    fn flushes(&self) -> usize {
        self.script.lock().expect("script").flushes
    }

    fn phase(&self, embed: &Embed) -> Phase {
        let Some(entry) = self.cache.entries.get(&embed.asset) else {
            return Phase::NoEntry;
        };
        match entry.job {
            EntryJobState::Idle => Phase::Idle,
            EntryJobState::Probing { .. } => Phase::Probing,
            EntryJobState::ReprobingMissing { missing_retries, .. } => Phase::ReprobingMissing(missing_retries),
            EntryJobState::Decoding { .. } => Phase::Decoding,
            EntryJobState::ReadyToUpload { .. } => Phase::ReadyToUpload,
            EntryJobState::WaitingForBudget => Phase::WaitingForBudget,
            EntryJobState::WaitingForCapacity => Phase::WaitingForCapacity,
            EntryJobState::RetryWait { .. } => Phase::RetryWait,
            EntryJobState::Missing { missing_retries, .. } => Phase::Missing(missing_retries),
            EntryJobState::SubmitRefused { failure, .. } => Phase::SubmitRefused(failure),
            EntryJobState::DecodeFailed { .. } => Phase::DecodeFailed,
            EntryJobState::RetryingDecode { .. } => Phase::RetryingDecode,
            EntryJobState::Failed(failure) => Phase::Failed(failure),
        }
    }

    fn has_texture(&self, embed: &Embed) -> bool {
        self.cache.has_uploaded_texture(&embed.asset)
    }

    fn painted(&self, embed: &Embed) -> Painted {
        match self.cache.paint_state_for_embed(embed) {
            ImageEmbedPaintState::Placeholder { known_size, .. } => Painted::Placeholder(known_size),
            ImageEmbedPaintState::Ready { file_size, .. } => Painted::Picture(file_size),
            ImageEmbedPaintState::Failed { failure, .. } => Painted::Tile(failure),
        }
    }
}

/// Make a rig with one entry in the phase `start`, through real events only.
fn rig_in(start: Start) -> (Rig, Embed) {
    let mut rig = Rig::new();
    let stamped = embed("stamped.png", Some(STAMP));
    let unstamped = embed("unstamped.png", None);
    let (embed, expected) = match start {
        Start::Probing => {
            rig.frame(&[&unstamped]);
            (unstamped, Phase::Probing)
        }
        Start::Decoding => {
            rig.frame(&[&stamped]);
            (stamped, Phase::Decoding)
        }
        Start::ReprobingMissing => {
            rig.frame(&[&unstamped]);
            rig.apply(&unstamped, Err(ImageLoadFailure::Missing));
            rig.advance(MISSING_REPROBE_BASE_INTERVAL);
            rig.frame(&[&unstamped]);
            (unstamped, Phase::ReprobingMissing(1))
        }
        Start::ReadyToUpload => {
            rig.frame(&[&stamped]);
            rig.apply(&stamped, Ok(decoded(STAMP)));
            (stamped, Phase::ReadyToUpload)
        }
        Start::WaitingForBudget => {
            rig.cache.budget_bytes = 1;
            rig.frame(&[&stamped]);
            (stamped, Phase::WaitingForBudget)
        }
        Start::IdleWithTexture => {
            rig.frame(&[&stamped]);
            rig.push(&stamped, Ok(decoded(STAMP)));
            rig.frame(&[&stamped]);
            assert!(rig.has_texture(&stamped));
            (stamped, Phase::Idle)
        }
        Start::RetryWaitSized => {
            rig.frame(&[&stamped]);
            rig.apply(&stamped, Err(ImageLoadFailure::Transient));
            (stamped, Phase::RetryWait)
        }
        Start::RetryWaitUnsized => {
            rig.frame(&[&unstamped]);
            rig.apply(&unstamped, Err(ImageLoadFailure::Transient));
            (unstamped, Phase::RetryWait)
        }
        Start::Missing => {
            rig.frame(&[&unstamped]);
            rig.apply(&unstamped, Err(ImageLoadFailure::Missing));
            (unstamped, Phase::Missing(0))
        }
        Start::DecodeFailed => {
            rig.frame(&[&stamped]);
            rig.apply(&stamped, Err(ImageLoadFailure::DecodeError));
            (stamped, Phase::DecodeFailed)
        }
        Start::RetryingDecode => {
            rig.frame(&[&stamped]);
            rig.apply(&stamped, Err(ImageLoadFailure::DecodeError));
            rig.revision += 1;
            rig.frame(&[&stamped]);
            (stamped, Phase::RetryingDecode)
        }
        Start::Failed => {
            rig.frame(&[&stamped]);
            rig.apply(&stamped, Err(ImageLoadFailure::TooLarge));
            (stamped, Phase::Failed(FinalFailure::TooLarge))
        }
    };
    assert_eq!(rig.phase(&embed), expected, "start {start:?}");
    (rig, embed)
}

const fn is_in_flight(start: Start) -> bool {
    matches!(
        start,
        Start::Probing | Start::Decoding | Start::ReprobingMissing | Start::RetryingDecode
    )
}

#[test]
fn phase_table_visible_cells_send_one_request_or_wait_for_budget() {
    // No entry, no size: one probe.
    let (mut rig, unstamped) = rig_in(Start::Probing);
    assert_eq!(rig.sends(), 1);
    assert!(rig.last_send_is_probe());
    assert_eq!(rig.painted(&unstamped), Painted::Placeholder(None));
    // In flight and visible: nothing more is sent.
    rig.frame(&[&unstamped]);
    assert_eq!((rig.phase(&unstamped), rig.sends()), (Phase::Probing, 1));

    // Size known, no texture, budget free: one decode.
    let (mut rig, stamped) = rig_in(Start::Decoding);
    assert_eq!(rig.sends(), 1);
    assert!(!rig.last_send_is_probe());
    assert_eq!(rig.painted(&stamped), Painted::Placeholder(Some(STAMP)));
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::Decoding, 1));

    // Size known, no texture, budget full: wait, send nothing, keep the reserved box.
    let (mut rig, stamped) = rig_in(Start::WaitingForBudget);
    assert_eq!(rig.sends(), 0);
    assert_eq!(rig.painted(&stamped), Painted::Placeholder(Some(STAMP)));
    // Budget free again: the decode is sent.
    rig.cache.budget_bytes = ROOMY_BUDGET;
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::Decoding, 1));

    // `ReadyToUpload`, budget free: the texture is uploaded and nothing is sent.
    let (mut rig, stamped) = rig_in(Start::ReadyToUpload);
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::Idle, 1));
    assert_eq!(rig.painted(&stamped), Painted::Picture(STAMP));
    // `Idle` with a texture of the planned size: nothing is sent.
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::Idle, 1));

    // `ReadyToUpload`, no texture, budget full: wait for budget.
    let (mut rig, stamped) = rig_in(Start::ReadyToUpload);
    rig.cache.budget_bytes = 1;
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::WaitingForBudget, 1));
    assert_eq!(rig.painted(&stamped), Painted::Placeholder(Some(STAMP)));
}

#[test]
fn phase_table_header_and_decoded_cells() {
    for start in ALL_STARTS {
        // `Header`: a probe in flight goes to `Idle`. Other phases stay.
        let (mut rig, embed) = rig_in(start);
        let before = rig.phase(&embed);
        rig.apply(
            &embed,
            Ok(ImageWorkerPayload::Header {
                file_size: DELIVERED,
                byte_len: 9,
            }),
        );
        let expected = match start {
            Start::Probing | Start::ReprobingMissing | Start::RetryingDecode => Phase::Idle,
            Start::Decoding
            | Start::ReadyToUpload
            | Start::WaitingForBudget
            | Start::IdleWithTexture
            | Start::RetryWaitSized
            | Start::RetryWaitUnsized
            | Start::Missing
            | Start::DecodeFailed
            | Start::Failed => before,
        };
        assert_eq!(rig.phase(&embed), expected, "Header in {start:?}");

        // `Decoded`: each phase in flight goes to `ReadyToUpload`. Other phases stay.
        let (mut rig, embed) = rig_in(start);
        let before = rig.phase(&embed);
        let sends = rig.sends();
        rig.apply(&embed, Ok(decoded(DELIVERED)));
        let expected = if is_in_flight(start) {
            Phase::ReadyToUpload
        } else {
            before
        };
        assert_eq!(rig.phase(&embed), expected, "Decoded in {start:?}");
        assert_eq!(rig.sends(), sends, "Decoded sends nothing in {start:?}");
    }
}

#[test]
fn phase_table_failure_cells() {
    for start in ALL_STARTS {
        // `Err(Transient)`.
        let (mut rig, embed) = rig_in(start);
        let before = rig.phase(&embed);
        let had_texture = rig.has_texture(&embed);
        rig.apply(&embed, Err(ImageLoadFailure::Transient));
        let expected = match start {
            Start::Probing | Start::Decoding | Start::RetryingDecode => Phase::RetryWait,
            Start::ReprobingMissing => Phase::Missing(1),
            Start::ReadyToUpload
            | Start::WaitingForBudget
            | Start::IdleWithTexture
            | Start::RetryWaitSized
            | Start::RetryWaitUnsized
            | Start::Missing
            | Start::DecodeFailed
            | Start::Failed => before,
        };
        assert_eq!(rig.phase(&embed), expected, "Err(Transient) in {start:?}");
        assert_eq!(rig.has_texture(&embed), had_texture, "Transient keeps the texture");

        // `Err(Missing)`.
        let (mut rig, embed) = rig_in(start);
        rig.apply(&embed, Err(ImageLoadFailure::Missing));
        let expected = match start {
            Start::ReprobingMissing => Phase::Missing(1),
            Start::Probing
            | Start::Decoding
            | Start::ReadyToUpload
            | Start::WaitingForBudget
            | Start::IdleWithTexture
            | Start::RetryWaitSized
            | Start::RetryWaitUnsized
            | Start::Missing
            | Start::DecodeFailed
            | Start::RetryingDecode
            | Start::Failed => Phase::Missing(0),
        };
        assert_eq!(rig.phase(&embed), expected, "Err(Missing) in {start:?}");
        assert!(!rig.has_texture(&embed), "Missing drops the texture");
        assert_eq!(rig.painted(&embed), Painted::Tile(ImageLoadFailure::Missing));

        // `Err(Final f)` and `Err(DecodeError)`.
        for (failure, phase) in [
            (ImageLoadFailure::Refused, Phase::Failed(FinalFailure::Refused)),
            (ImageLoadFailure::TooLarge, Phase::Failed(FinalFailure::TooLarge)),
            (ImageLoadFailure::DecodeError, Phase::DecodeFailed),
        ] {
            let (mut rig, embed) = rig_in(start);
            rig.apply(&embed, Err(failure));
            assert_eq!(rig.phase(&embed), phase, "Err({failure:?}) in {start:?}");
            assert!(!rig.has_texture(&embed), "a final failure drops the texture");
            assert_eq!(rig.painted(&embed), Painted::Tile(failure));
        }
    }
}

#[test]
fn phase_table_retry_due_cells() {
    // `RetryWait`, size known: not due before the wait ends.
    let (mut rig, stamped) = rig_in(Start::RetryWaitSized);
    rig.advance(missing_reprobe_interval(1).saturating_sub(Duration::from_millis(1)));
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::RetryWait, 1));
    // Due when the wait ends: `Idle`, and the decode scheduling of the same frame sends.
    rig.advance(Duration::from_millis(1));
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::Decoding, 2));
    assert!(!rig.last_send_is_probe());
    assert_eq!(rig.painted(&stamped), Painted::Placeholder(Some(STAMP)));

    // `RetryWait`, size known: due on a new document revision, without a wait.
    let (mut rig, stamped) = rig_in(Start::RetryWaitSized);
    rig.revision += 1;
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::Decoding, 2));

    // `RetryWait`, no size: one probe. The placeholder stays, not the missing tile.
    let (mut rig, unstamped) = rig_in(Start::RetryWaitUnsized);
    rig.frame(&[&unstamped]);
    assert_eq!((rig.phase(&unstamped), rig.sends()), (Phase::RetryWait, 1));
    rig.advance(missing_reprobe_interval(1));
    rig.frame(&[&unstamped]);
    assert_eq!((rig.phase(&unstamped), rig.sends()), (Phase::Probing, 2));
    assert!(rig.last_send_is_probe());
    assert_eq!(rig.painted(&unstamped), Painted::Placeholder(None));

    // `Missing { n }`: one re-probe with `n + 1`. The tile stays while it is in flight.
    let (mut rig, missing) = rig_in(Start::Missing);
    rig.frame(&[&missing]);
    assert_eq!((rig.phase(&missing), rig.sends()), (Phase::Missing(0), 1));
    rig.advance(MISSING_REPROBE_BASE_INTERVAL);
    rig.frame(&[&missing]);
    assert_eq!((rig.phase(&missing), rig.sends()), (Phase::ReprobingMissing(1), 2));
    assert!(rig.last_send_is_probe());
    assert_eq!(rig.painted(&missing), Painted::Tile(ImageLoadFailure::Missing));
    // The re-probe fails again: `Missing { 1 }` waits longer, then `ReprobingMissing { 2 }`.
    rig.apply(&missing, Err(ImageLoadFailure::Missing));
    rig.advance(missing_reprobe_interval(1).saturating_sub(Duration::from_millis(1)));
    rig.frame(&[&missing]);
    assert_eq!((rig.phase(&missing), rig.sends()), (Phase::Missing(1), 2));
    // A new revision does not wait, and it starts the sequence of re-probes again.
    rig.revision += 1;
    rig.frame(&[&missing]);
    assert_eq!((rig.phase(&missing), rig.sends()), (Phase::ReprobingMissing(1), 3));

    // `DecodeFailed`: no retry after a long wait with the same revision.
    let (mut rig, broken) = rig_in(Start::DecodeFailed);
    rig.advance(Duration::from_secs(3_600));
    rig.frame(&[&broken]);
    assert_eq!((rig.phase(&broken), rig.sends()), (Phase::DecodeFailed, 1));
    // A new revision sends one decode. The tile stays while it is in flight.
    rig.revision += 1;
    rig.frame(&[&broken]);
    assert_eq!((rig.phase(&broken), rig.sends()), (Phase::RetryingDecode, 2));
    assert!(!rig.last_send_is_probe(), "the size is known, thus the retry decodes");
    assert_eq!(rig.painted(&broken), Painted::Tile(ImageLoadFailure::DecodeError));
    // A revision that comes while the retry is in flight stays due after the retry fails.
    rig.revision += 1;
    rig.frame(&[&broken]);
    assert_eq!((rig.phase(&broken), rig.sends()), (Phase::RetryingDecode, 2));
    rig.apply(&broken, Err(ImageLoadFailure::DecodeError));
    assert_eq!(rig.phase(&broken), Phase::DecodeFailed);
    rig.frame(&[&broken]);
    assert_eq!((rig.phase(&broken), rig.sends()), (Phase::RetryingDecode, 3));
    // The retry fails for the current revision: no more request for this revision.
    rig.apply(&broken, Err(ImageLoadFailure::DecodeError));
    rig.frame(&[&broken]);
    assert_eq!((rig.phase(&broken), rig.sends()), (Phase::DecodeFailed, 3));
    // The complete file decodes on the next revision.
    rig.advance(Duration::from_secs(3));
    rig.revision += 1;
    rig.frame(&[&broken]);
    rig.apply(&broken, Ok(decoded(STAMP)));
    rig.frame(&[&broken]);
    assert_eq!((rig.phase(&broken), rig.sends()), (Phase::Idle, 4));
    assert_eq!(rig.painted(&broken), Painted::Picture(STAMP));

    // `DecodeFailed` without a size: the retry is a probe.
    let mut rig = Rig::new();
    let unsized_broken = embed("unstamped.png", None);
    rig.frame(&[&unsized_broken]);
    rig.apply(&unsized_broken, Err(ImageLoadFailure::DecodeError));
    rig.revision += 1;
    rig.frame(&[&unsized_broken]);
    assert_eq!((rig.phase(&unsized_broken), rig.sends()), (Phase::RetryingDecode, 2));
    assert!(rig.last_send_is_probe());

    // `Failed(f)`: no retry after a long wait and a new revision.
    let (mut rig, failed) = rig_in(Start::Failed);
    rig.advance(Duration::from_secs(3_600));
    rig.revision += 1;
    rig.frame(&[&failed]);
    assert_eq!(
        (rig.phase(&failed), rig.sends()),
        (Phase::Failed(FinalFailure::TooLarge), 1)
    );
}

#[test]
fn phase_table_wake_cells() {
    for start in ALL_STARTS {
        let (mut rig, embed) = rig_in(start);
        let before = rig.phase(&embed);
        let painted = rig.painted(&embed);
        let sends = rig.sends();
        rig.cache.wake_transient_retries();
        let expected = match start {
            Start::RetryWaitSized | Start::RetryWaitUnsized => Phase::Idle,
            Start::Missing => Phase::Missing(0),
            Start::Probing
            | Start::Decoding
            | Start::ReprobingMissing
            | Start::ReadyToUpload
            | Start::WaitingForBudget
            | Start::IdleWithTexture
            | Start::DecodeFailed
            | Start::RetryingDecode
            | Start::Failed => before,
        };
        assert_eq!(rig.phase(&embed), expected, "Wake in {start:?}");
        assert_eq!(
            rig.painted(&embed),
            painted,
            "Wake changes no painted state in {start:?}"
        );
        assert_eq!(rig.sends(), sends, "Wake sends nothing by itself in {start:?}");
    }

    // A woken `Missing { n }` is due immediately and its count starts again.
    let (mut rig, missing) = rig_in(Start::ReprobingMissing);
    rig.apply(&missing, Err(ImageLoadFailure::Missing));
    assert_eq!(rig.phase(&missing), Phase::Missing(1));
    rig.cache.wake_transient_retries();
    rig.frame(&[&missing]);
    assert_eq!(rig.phase(&missing), Phase::ReprobingMissing(1));
    assert_eq!(rig.painted(&missing), Painted::Tile(ImageLoadFailure::Missing));

    // A woken `RetryWait` is sent in the next frame.
    let (mut rig, stamped) = rig_in(Start::RetryWaitSized);
    rig.cache.wake_transient_retries();
    rig.frame(&[&stamped]);
    assert_eq!((rig.phase(&stamped), rig.sends()), (Phase::Decoding, 2));
}

#[test]
fn phase_table_scrolled_out_cells() {
    for start in ALL_STARTS {
        let (mut rig, embed) = rig_in(start);
        let before = rig.phase(&embed);
        let had_texture = rig.has_texture(&embed);
        let (sends, cancels, flushes) = (rig.sends(), rig.cancels(), rig.flushes());
        rig.frame(&[]);
        let expected = match start {
            // An entry without size and texture is removed when its probe is cancelled.
            Start::Probing | Start::ReprobingMissing => Phase::NoEntry,
            Start::Decoding | Start::RetryingDecode | Start::ReadyToUpload | Start::WaitingForBudget => Phase::Idle,
            Start::IdleWithTexture
            | Start::RetryWaitSized
            | Start::RetryWaitUnsized
            | Start::Missing
            | Start::DecodeFailed
            | Start::Failed => before,
        };
        assert_eq!(rig.phase(&embed), expected, "ScrolledOut in {start:?}");
        assert_eq!(rig.has_texture(&embed), had_texture, "ScrolledOut keeps the texture");
        assert_eq!(rig.sends(), sends, "ScrolledOut sends nothing in {start:?}");
        let cancelled = usize::from(is_in_flight(start));
        assert_eq!(rig.cancels(), cancels + cancelled, "cancel count in {start:?}");
        assert_eq!(
            rig.flushes() > flushes,
            is_in_flight(start),
            "cancel flush in {start:?}"
        );
    }
}

#[test]
fn phase_table_refetch_forget_and_box_size_cells() {
    for start in ALL_STARTS {
        // `Refetch(size)`: `Idle` with the new size, no texture, the request cancelled.
        let (mut rig, embed) = rig_in(start);
        let (sends, cancels) = (rig.sends(), rig.cancels());
        rig.cache.refetch_asset(&embed.asset, NEW_STAMP);
        assert_eq!(rig.phase(&embed), Phase::Idle, "Refetch in {start:?}");
        assert!(!rig.has_texture(&embed));
        assert_eq!(rig.cache.known_size(&embed.asset), Some(NEW_STAMP));
        // A row that showed the standard box keeps it; each other row has the box of the size.
        let kept = rig.cache.keeps_standard_box(&embed.asset);
        assert_eq!(rig.painted(&embed), Painted::Placeholder((!kept).then_some(NEW_STAMP)));
        assert_eq!(rig.sends(), sends, "Refetch sends nothing before the entry is visible");
        assert_eq!(rig.cancels(), cancels + usize::from(is_in_flight(start)));

        // An asset that left the document has no entry.
        let (mut rig, embed) = rig_in(start);
        let cancels = rig.cancels();
        rig.cache.forget_asset(&embed.asset);
        assert_eq!(rig.phase(&embed), Phase::NoEntry, "forget in {start:?}");
        assert_eq!(rig.cancels(), cancels + usize::from(is_in_flight(start)));

        // A new box size changes no phase, no request and no texture.
        let (mut rig, embed) = rig_in(start);
        let before = rig.phase(&embed);
        let had_texture = rig.has_texture(&embed);
        let (sends, cancels) = (rig.sends(), rig.cancels());
        rig.cache.set_box_size(&embed.asset, NEW_STAMP);
        assert_eq!(rig.phase(&embed), before, "set_box_size in {start:?}");
        assert_eq!(rig.has_texture(&embed), had_texture);
        assert_eq!((rig.sends(), rig.cancels()), (sends, cancels));
        assert_eq!(rig.cache.known_size(&embed.asset), Some(NEW_STAMP));
    }
}

#[test]
fn phase_table_panel_offscreen_cells() {
    for start in ALL_STARTS {
        let (mut rig, embed) = rig_in(start);
        let before = rig.phase(&embed);
        let (sends, cancels) = (rig.sends(), rig.cancels());
        rig.cache.mark_offscreen();
        let expected = match start {
            Start::Probing
            | Start::Decoding
            | Start::ReprobingMissing
            | Start::RetryingDecode
            | Start::ReadyToUpload
            | Start::WaitingForBudget
            | Start::IdleWithTexture => Phase::Idle,
            Start::RetryWaitSized | Start::RetryWaitUnsized | Start::Missing | Start::DecodeFailed | Start::Failed => {
                before
            }
        };
        assert_eq!(rig.phase(&embed), expected, "PanelOffscreen in {start:?}");
        assert!(!rig.has_texture(&embed), "PanelOffscreen drops the texture");
        assert_eq!(rig.sends(), sends);
        assert_eq!(rig.cancels(), cancels + usize::from(is_in_flight(start)));
    }
}

/// Each phase, made directly, with and without a texture.
#[test]
fn painted_state_is_a_total_function_of_phase_and_texture() {
    type MakeJob = fn(Instant) -> EntryJobState;
    let quiet_jobs: [MakeJob; 6] = [
        |_| EntryJobState::Idle,
        |_| EntryJobState::Probing {
            cancel: Arc::new(AtomicBool::new(false)),
            requested_max_side: 1_600,
        },
        |_| EntryJobState::Decoding {
            cancel: Arc::new(AtomicBool::new(false)),
            is_shrink: false,
            requested_max_side: 600,
        },
        |_| EntryJobState::ReadyToUpload {
            preview: PreviewPicture {
                file_size: STAMP,
                size: [8, 4],
                rgba: vec![200; 8 * 4 * 4],
            },
            requested_max_side: 600,
        },
        |_| EntryJobState::WaitingForBudget,
        |now| EntryJobState::RetryWait {
            retry_at: now,
            failed_at_revision: 1,
        },
    ];
    let tile_jobs: [(MakeJob, ImageLoadFailure); 6] = [
        (
            |now| EntryJobState::Missing {
                retry_at: now,
                failed_at_revision: 1,
                missing_retries: 0,
            },
            ImageLoadFailure::Missing,
        ),
        (
            |_| EntryJobState::ReprobingMissing {
                cancel: Arc::new(AtomicBool::new(false)),
                missing_retries: 1,
                requested_max_side: 1_600,
            },
            ImageLoadFailure::Missing,
        ),
        (
            |_| EntryJobState::Failed(FinalFailure::Refused),
            ImageLoadFailure::Refused,
        ),
        (
            |_| EntryJobState::Failed(FinalFailure::TooLarge),
            ImageLoadFailure::TooLarge,
        ),
        (
            |_| EntryJobState::DecodeFailed { failed_at_revision: 1 },
            ImageLoadFailure::DecodeError,
        ),
        (
            |_| EntryJobState::RetryingDecode {
                cancel: Arc::new(AtomicBool::new(false)),
                sent_at_revision: 1,
                requested_max_side: 600,
            },
            ImageLoadFailure::DecodeError,
        ),
    ];

    for with_texture in [true, false] {
        let start = if with_texture {
            Start::IdleWithTexture
        } else {
            Start::WaitingForBudget
        };
        let (mut rig, embed) = rig_in(start);
        let now = Instant::now();
        let set_job = |rig: &mut Rig, job: EntryJobState| {
            rig.cache.entries.get_mut(&embed.asset).expect("entry").job = job;
        };
        for make in quiet_jobs {
            set_job(&mut rig, make(now));
            let expected = if with_texture {
                Painted::Picture(STAMP)
            } else {
                Painted::Placeholder(Some(STAMP))
            };
            assert_eq!(rig.painted(&embed), expected, "{:?}", rig.phase(&embed));
        }
        for (make, failure) in tile_jobs {
            set_job(&mut rig, make(now));
            assert_eq!(rig.painted(&embed), Painted::Tile(failure), "{:?}", rig.phase(&embed));
        }
    }
}

/// Review round 4: an unstamped picture whose first transfer fails transiently.
#[test]
fn unstamped_transient_retry_in_flight_paints_placeholder_never_the_missing_tile() {
    let mut rig = Rig::new();
    let unstamped = embed("unstamped.png", None);
    let mut heights = Vec::new();

    heights.extend(rig.frame(&[&unstamped]));
    assert_eq!(rig.phase(&unstamped), Phase::Probing);

    // The first transfer fails transiently: the wait paints the placeholder.
    rig.push(&unstamped, Err(ImageLoadFailure::Transient));
    heights.extend(rig.frame(&[&unstamped]));
    assert_eq!(rig.phase(&unstamped), Phase::RetryWait);
    assert_eq!(rig.painted(&unstamped), Painted::Placeholder(None));

    // The wait ends: the retry is in flight and still paints the placeholder.
    rig.advance(missing_reprobe_interval(1));
    heights.extend(rig.frame(&[&unstamped]));
    assert_eq!((rig.phase(&unstamped), rig.sends()), (Phase::Probing, 2));
    assert_eq!(rig.painted(&unstamped), Painted::Placeholder(None));
    heights.extend(rig.frame(&[&unstamped]));
    assert_eq!(rig.painted(&unstamped), Painted::Placeholder(None));

    // The same sequence again for the second transient failure.
    rig.push(&unstamped, Err(ImageLoadFailure::Transient));
    heights.extend(rig.frame(&[&unstamped]));
    assert_eq!(rig.painted(&unstamped), Painted::Placeholder(None));
    rig.advance(missing_reprobe_interval(2));
    heights.extend(rig.frame(&[&unstamped]));
    assert_eq!((rig.phase(&unstamped), rig.sends()), (Phase::Probing, 3));
    assert_eq!(rig.painted(&unstamped), Painted::Placeholder(None));

    let first = heights[0];
    assert!(
        heights.iter().all(|h| (h - first).abs() < 0.01),
        "the box height stays the same in the wait and in the retry: {heights:?}"
    );

    // The bytes arrive: the picture, with no failure tile at any time.
    rig.push(&unstamped, Ok(decoded(DELIVERED)));
    rig.frame(&[&unstamped]);
    assert_eq!(rig.painted(&unstamped), Painted::Picture(DELIVERED));
    assert_eq!(rig.sends(), 3);
}
