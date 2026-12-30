//! Tests of the picture stamps through the publisher: real picture files, the real picture
//! worker thread, a live terminal, and a clock that the test moves.
//!
//! The pure model of the stamps has its own tests in the `pictures::stamps` module. The tests
//! here run the exact schedules of the defects that the model replaces.

mod files;
mod guesses;
mod panels;
mod requests;
mod revisions;

use std::path::Path;
use std::sync::{Condvar, Mutex, PoisonError};

use horizon_conversation::{Inline, InlineStyle};
use horizon_sync_protocol::{ConversationPictureChunk, ConversationSubscribe, ConversationUnsubscribe};

use super::*;
use crate::TerminalSpawnOptions;
use crate::panel::conversation::BuildOutcome;
use crate::sync::conversation::CONVERSATION_MIN_UPDATE_INTERVAL;
use crate::sync::conversation::receiver::{DeltaApplyOutcome, RemoteConversationState};

const NODE: &str = "node-home";
const PANEL: &str = "p1";
const SUBSCRIBER: u64 = 7;
const WAIT_LIMIT: Duration = Duration::from_secs(20);

/// Counts the wakes of the picture worker and can hold the worker thread in a wake.
///
/// The worker calls the wake after it sent the result of a job. While the gate holds the worker
/// there, the jobs behind that job stay in the queue. A test uses this to fix the order of
/// "the job ran", "the result is applied" and "the file changed".
#[derive(Default)]
struct WorkerGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    wakes: usize,
    /// `Some(count)`: the worker can leave `count` more wakes. `None`: the gate is open.
    permits: Option<usize>,
}

impl WorkerGate {
    fn wake(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.wakes += 1;
        self.changed.notify_all();
        loop {
            match state.permits {
                None => return,
                Some(0) => state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
                Some(count) => {
                    state.permits = Some(count - 1);
                    return;
                }
            }
        }
    }

    /// Hold the worker in the wake of the next job that it completes.
    fn hold(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).permits = Some(0);
    }

    /// Let the worker leave `count` more wakes.
    fn let_pass(&self, count: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.permits = Some(state.permits.unwrap_or(0) + count);
        self.changed.notify_all();
    }

    fn open(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).permits = None;
        self.changed.notify_all();
    }

    /// Wait until the worker completed `target` jobs since the start of the test.
    fn wait_for_wakes(&self, target: usize) {
        let deadline = Instant::now() + WAIT_LIMIT;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while state.wakes < target {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "the picture worker completed {} of {target} jobs",
                state.wakes
            );
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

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

/// A worker document as the parser gives it: no dimensions in the embeds.
fn worker_doc(revision: u64, blocks: Vec<Block>) -> Arc<ConversationDocument> {
    Arc::new(ConversationDocument {
        has_conversation_form: true,
        blocks,
        revision,
        ..ConversationDocument::default()
    })
}

fn make_live_term(dir: &Path) -> Terminal {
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

fn embed_dims(doc: &ConversationDocument, block_id: u64) -> (u32, u32) {
    let block = doc
        .blocks
        .iter()
        .find(|block| block.id.line() == block_id)
        .expect("block of the document");
    let embed = find_block_embed_by_index(block, 0).expect("embed of the block");
    (embed.width, embed.height)
}

/// Apply the document messages for `subscriber_id` to the state of an away device.
/// Returns the number of messages applied.
fn apply_for_subscriber(payloads: &[EnvelopePayload], subscriber_id: u64, away: &mut RemoteConversationState) -> usize {
    let mut applied = 0;
    for payload in payloads {
        match payload {
            EnvelopePayload::ConversationFull(msg) if msg.subscriber_id == subscriber_id => {
                assert!(
                    away.apply_full(msg.clone()).expect("apply full"),
                    "the full document commits"
                );
                applied += 1;
            }
            EnvelopePayload::ConversationDelta(msg) if msg.subscriber_id == subscriber_id => {
                assert_eq!(
                    away.apply_delta(msg.clone()).expect("apply delta"),
                    DeltaApplyOutcome::Applied
                );
                applied += 1;
            }
            EnvelopePayload::ConversationFallback(msg) if msg.subscriber_id == subscriber_id => {
                panic!("fallback for subscriber {subscriber_id}: {msg:?}");
            }
            _ => {}
        }
    }
    applied
}

fn picture_chunks(payloads: &[EnvelopePayload]) -> Vec<&ConversationPictureChunk> {
    payloads
        .iter()
        .filter_map(|payload| match payload {
            EnvelopePayload::ConversationPictureChunk(chunk) => Some(chunk),
            _ => None,
        })
        .collect()
}

struct TestPanel {
    panel_id: &'static str,
    // Keeps the terminal of the registration live.
    _term: Terminal,
    reg: SyncPanelRegistration,
}

/// A home with one publisher, one or more agent panels in one directory, and a test clock.
struct Home {
    dir: TempDir,
    panels: Vec<TestPanel>,
    publisher: ConversationPublisher,
    gate: Arc<WorkerGate>,
    wake: RepaintHook,
    now: Instant,
    request_seq: u64,
    request_id: u64,
    /// Bytes jobs that the worker got with no sequence number.
    jobs_without_seq: usize,
}

impl Home {
    fn new() -> Self {
        let dir = TempDir::new().expect("panel directory");
        let gate = Arc::new(WorkerGate::default());
        let wake: RepaintHook = {
            let gate = Arc::clone(&gate);
            Arc::new(move || gate.wake())
        };
        let mut home = Self {
            dir,
            panels: Vec::new(),
            publisher: ConversationPublisher::default(),
            gate,
            wake,
            now: Instant::now(),
            request_seq: 0,
            request_id: 0,
            jobs_without_seq: 0,
        };
        home.add_panel(PANEL);
        home
    }

    fn add_panel(&mut self, panel_id: &'static str) {
        let term = make_live_term(self.dir.path());
        let mut reg =
            SyncPanelRegistration::new(panel_id, "w1", "Agent", SyncPanelKind::Claude, Some(term.sync_handle()));
        reg.conversation_assets = PanelConversationAssetSource::local(Some(self.dir.path().to_path_buf()), Vec::new());
        self.panels.push(TestPanel {
            panel_id,
            _term: term,
            reg,
        });
    }

    fn reg_mut(&mut self, panel_id: &str) -> &mut SyncPanelRegistration {
        let panel = self
            .panels
            .iter_mut()
            .find(|panel| panel.panel_id == panel_id)
            .expect("test panel");
        &mut panel.reg
    }

    /// Change what the person attached to the first panel. This changes its allowed roots.
    fn set_attached(&mut self, attached: Vec<PathBuf>) {
        self.reg_mut(PANEL).conversation_assets.attached_files = attached;
    }

    /// Change the launch directory of the first panel. This changes its allowed roots.
    fn set_launch_dir(&mut self, dir: &Path) {
        self.reg_mut(PANEL).conversation_assets.launch_cwd = Some(dir.to_path_buf());
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write_png(&self, name: &str, width: u32, height: u32) {
        fs::write(self.path(name), make_png(width, height)).expect("write picture");
    }

    fn subscribe(&mut self, subscriber_id: u64, stream_epoch: u64, last_revision: u64) {
        self.subscribe_to(PANEL, subscriber_id, stream_epoch, last_revision);
    }

    fn subscribe_to(&mut self, panel_id: &str, subscriber_id: u64, stream_epoch: u64, last_revision: u64) {
        let regs: Vec<&SyncPanelRegistration> = self.panels.iter().map(|panel| &panel.reg).collect();
        let out = self.publisher.handle_subscribe(
            NODE,
            &ConversationSubscribe {
                node_id: NODE.into(),
                panel_id: panel_id.into(),
                last_revision,
                subscriber_id,
                stream_epoch,
                tail: None,
            },
            &regs,
        );
        assert!(out.is_empty(), "subscribe gives no immediate fallback: {out:?}");
    }

    fn unsubscribe(&mut self, subscriber_id: u64) {
        self.unsubscribe_from(PANEL, subscriber_id);
    }

    fn unsubscribe_from(&mut self, panel_id: &str, subscriber_id: u64) {
        self.publisher.handle_unsubscribe(
            NODE,
            &ConversationUnsubscribe {
                node_id: NODE.into(),
                panel_id: panel_id.into(),
                subscriber_id,
            },
        );
    }

    /// Give the publisher a document as the conversation worker of the first panel does.
    fn worker_document(&mut self, doc: Arc<ConversationDocument>) {
        self.worker_document_to(PANEL, doc);
    }

    fn worker_document_to(&mut self, panel_id: &str, doc: Arc<ConversationDocument>) {
        self.request_seq += 1;
        let state = self.publisher.panels.get_mut(panel_id).expect("subscribed panel");
        state
            .reply_tx
            .send(BuildOutcome {
                request_seq: self.request_seq,
                document: doc,
                why_summary: Arc::default(),
                model_info: None,
                interrupt_marker: None,
                controls: horizon_conversation::reader::input_field::AgentControls::default(),
                changed: true,
            })
            .expect("send worker outcome");
    }

    fn advance(&mut self, by: Duration) {
        self.now += by;
    }

    /// One publisher step at the test time.
    ///
    /// The documents of the test come from `worker_document`. The step keeps the publisher from
    /// building a document from the terminal, so the test decides each document.
    fn step(&mut self) -> Vec<EnvelopePayload> {
        for panel in &self.panels {
            if let Some(state) = self.publisher.panels.get_mut(panel.panel_id)
                && let Some(term) = &panel.reg.terminal
            {
                state.last_submitted_gen = Some(term.output_wake.generation());
            }
        }
        let regs: Vec<&SyncPanelRegistration> = self.panels.iter().map(|panel| &panel.reg).collect();
        let (out, _) = self.publisher.step(NODE, &regs, &self.wake, self.now);
        out
    }

    /// Number of jobs that the publisher gave to the picture worker.
    fn jobs_given(&self) -> usize {
        usize::try_from(self.publisher.pictures.issued_seq()).expect("job count") + self.jobs_without_seq
    }

    /// Wait until the picture worker completed each job that it got.
    fn wait_for_jobs(&self) {
        self.gate.wait_for_wakes(self.jobs_given());
    }

    /// Step, wait for the jobs of that step, and step again to apply their results.
    fn step_and_apply(&mut self) -> Vec<EnvelopePayload> {
        let mut out = self.step();
        self.wait_for_jobs();
        out.extend(self.step());
        out
    }

    fn state(&self) -> &PanelConversationState {
        self.publisher.panels.get(PANEL).expect("panel state")
    }

    fn doc(&self) -> Arc<ConversationDocument> {
        self.doc_of(PANEL)
    }

    fn doc_of(&self, panel_id: &str) -> Arc<ConversationDocument> {
        self.publisher
            .panels
            .get(panel_id)
            .and_then(|state| state.current_doc.as_ref())
            .map(|doc| Arc::clone(doc.document()))
            .expect("current document of the home")
    }

    /// Published dimensions of the picture in block `block_id` of the first panel.
    fn dims(&self, block_id: u64) -> (u32, u32) {
        embed_dims(&self.doc(), block_id)
    }

    fn revision(&self) -> u64 {
        self.doc().revision
    }

    /// Dimensions of the picture in block `block_id` in each published revision of the current
    /// stream epoch, oldest first.
    fn history_dims(&self, block_id: u64) -> Vec<(u32, u32)> {
        self.state()
            .history
            .iter()
            .map(|doc| embed_dims(doc, block_id))
            .collect()
    }

    /// Number of job sequence numbers that the picture service gave out.
    fn issued_seq(&self) -> u64 {
        self.publisher.pictures.issued_seq()
    }

    /// Send a picture request from an away device for block `block_id` of `revision` in
    /// `stream_epoch`. Returns the immediate refusal, or `None` when a bytes job was queued.
    fn request_picture_in_epoch(
        &mut self,
        subscriber_id: u64,
        stream_epoch: u64,
        revision: u64,
        block_id: u64,
    ) -> Option<ConversationPictureChunk> {
        self.request_id += 1;
        let req = ConversationPictureRequest {
            node_id: NODE.into(),
            panel_id: PANEL.into(),
            request_id: self.request_id,
            stream_epoch,
            revision,
            block_id,
            embed_index: 0,
            max_side: CONVERSATION_PICTURE_MAX_SIDE,
            subscriber_id,
        };
        let issued_before = self.issued_seq();
        let regs: Vec<&SyncPanelRegistration> = self.panels.iter().map(|panel| &panel.reg).collect();
        let refusal = self
            .publisher
            .handle_picture_request(NODE, &req, &regs, Some(Arc::clone(&self.wake)));
        match refusal {
            Some(EnvelopePayload::ConversationPictureChunk(chunk)) => Some(chunk),
            Some(other) => panic!("a picture request gives a picture chunk: {other:?}"),
            None => {
                if self.issued_seq() == issued_before {
                    self.jobs_without_seq += 1;
                }
                None
            }
        }
    }

    fn request_picture(
        &mut self,
        subscriber_id: u64,
        revision: u64,
        block_id: u64,
    ) -> Option<ConversationPictureChunk> {
        let stream_epoch = self.state().stream_epoch;
        self.request_picture_in_epoch(subscriber_id, stream_epoch, revision, block_id)
    }

    /// Subscribe, publish a document with one picture in block 10, and apply its stamp.
    /// The home is then at revision 2 with the stamp of `asset`, and one update interval later,
    /// so the next stamp revision does not have to wait.
    fn publish_one_stamped_picture(&mut self, asset: &str) {
        self.subscribe(SUBSCRIBER, 0, 0);
        self.worker_document(worker_doc(1, vec![image_block(10, asset)]));
        let _ = self.step_and_apply();
        assert_eq!(self.revision(), 2);
        assert_ne!(self.dims(10), (0, 0), "the picture has a stamp");
        self.advance(CONVERSATION_MIN_UPDATE_INTERVAL);
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.gate.open();
        self.publisher.reset();
    }
}
