use std::collections::HashSet;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use horizon_sync_protocol::{
    BoardSummary, BrowserFrame, BrowserFrameAck, BrowserFrameFormat, BrowserWatch, BrowserWatchTarget,
    CAPABILITY_BROWSER_VIDEO_V1, CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1,
    CAPABILITY_DEVICE_VIDEO_V1, ConversationBlock, ConversationBlockKind, ConversationDelta, ConversationFileChunk,
    ConversationFull, ConversationFullReassembler, ConversationInline, ConversationNode, ConversationNodeKind,
    ConversationPictureChunk, ConversationSubscribe, DeviceFrame, DeviceFrameAck, DeviceFrameFormat, DeviceRole,
    DeviceWatch, DeviceWatchTarget, InputAck, InputOutcome, InputStatus, LineLogBatch, NetworkStreamClose, NodePublish,
    PanelFileChunk, PanelKind, PanelSummary, Pong, RepoCloneEvent, RepoCloneState, RetentionPolicy, ScreenSnapshot,
    ScrollbackPageResponse, WorkspaceSummary,
};

mod direct;
mod lines;
mod results;

use super::*;
use crate::auth::AuthenticatedDevice;
use crate::browser::{apply_browser_frame_ack, apply_browser_watch, ingest_browser_frame};
use crate::conversation::{handle_conversation_delta, handle_conversation_full, handle_conversation_subscribe};
use crate::device::{apply_device_frame_ack, apply_device_watch, ingest_device_frame};
use crate::frame_relay::H264_IN_FLIGHT_WINDOW;
use crate::server::offer_status_to_device;
use crate::session::{SessionClientInfo, has_outbound_pending};
use crate::{DeviceInfo, HubConfig, HubHandle, start_hub};

const NODE: &str = "node-a";
const PANELS: [&str; 3] = ["p-1", "p-2", "p-3"];
const CLIENT: u64 = 1_000;
/// Two of these fill a step.
const LARGE: usize = 40 * 1024;

/// A hub with one home, and a client session without a socket. The test takes the steps.
struct Fixture {
    hub: HubHandle,
    poll: mio::Poll,
    _dir: tempfile::TempDir,
}

fn key(panel: &str) -> PanelKey {
    (NODE.into(), panel.into())
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let address = "127.0.0.1:0".parse().expect("address");
    let hub = start_hub(&HubConfig::new(address, dir.path().join("hub.sqlite"))).expect("hub");
    let poll = mio::Poll::new().expect("poll");
    let waker = Arc::new(mio::Waker::new(poll.registry(), mio::Token(1)).expect("waker"));
    let auth = AuthenticatedDevice {
        info: DeviceInfo {
            device_id: "dev-away".into(),
            display_name: "away".into(),
            role: DeviceRole::Full,
            node_id: String::new(),
            created_at_ms: 1,
            revoked_at_ms: None,
            last_seen_ms: 1,
        },
        token_sha256: [0; 32],
    };
    let capabilities = [
        CAPABILITY_CONVERSATION_V1,
        CAPABILITY_CONVERSATION_EPOCH_V1,
        CAPABILITY_BROWSER_VIDEO_V1,
        CAPABILITY_DEVICE_VIDEO_V1,
    ];
    let slot = SessionSlot::new(
        &auth,
        "away".into(),
        None,
        capabilities.map(String::from).into(),
        SessionClientInfo::unknown(),
        Arc::new(AtomicBool::new(false)),
        waker,
    );
    {
        let mut st = hub.shared().lock();
        st.store
            .issue_device("dev-home", "home", DeviceRole::Full, NODE, 1_000)
            .expect("device");
        st.store
            .register_node_online(NODE, "dev-home", "home", 0, 1_000)
            .expect("node");
        let publish = NodePublish {
            node_id: NODE.into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: NODE.into(),
                workspace_id: "ws".into(),
                name: "work".into(),
                ..Default::default()
            }],
            panels: PANELS.map(panel_summary).into(),
            ..Default::default()
        };
        st.store.apply_node_publish(&publish, 1_001).expect("publish");
        st.panel_heads = st.store.load_panel_heads().expect("heads");
        st.sessions.insert(CLIENT, slot);
    }
    Fixture { hub, poll, _dir: dir }
}

fn panel_summary(panel: &str) -> PanelSummary {
    PanelSummary {
        node_id: NODE.into(),
        panel_id: panel.into(),
        workspace_id: "ws".into(),
        title: panel.into(),
        kind: PanelKind::Shell as i32,
        ..Default::default()
    }
}

impl Fixture {
    fn state<T>(&self, change: impl FnOnce(&mut HubState) -> T) -> T {
        change(&mut self.hub.shared().lock())
    }

    fn slot<T>(&self, change: impl FnOnce(&mut SessionSlot) -> T) -> T {
        self.state(|st| change(st.sessions.get_mut(&CLIENT).expect("client")))
    }

    fn drain_wake(&mut self) -> bool {
        let mut events = mio::Events::with_capacity(4);
        self.poll.poll(&mut events, Some(Duration::ZERO)).expect("poll wake");
        events.iter().any(|ev| ev.token() == mio::Token(1))
    }

    fn step(&self) -> Vec<EnvelopePayload> {
        collect_outbound_step(self.hub.shared(), CLIENT)
            .expect("step")
            .into_iter()
            .filter_map(|env| env.payload)
            .collect()
    }

    /// All steps until the hub has nothing more for the client.
    fn all_steps(&self) -> Vec<Vec<EnvelopePayload>> {
        std::iter::from_fn(|| Some(self.step()).filter(|step| !step.is_empty())).collect()
    }

    fn see(&self, panel: &str) {
        self.follow(panel);
        self.slot(|slot| slot.visible_panels.insert(key(panel)));
    }

    fn follow(&self, panel: &str) {
        self.slot(|slot| {
            ensure_cursor(&mut slot.cursors, &key(panel));
        });
    }

    /// Stores `lines` lines of `len` bytes and a screen that shows the last one.
    fn store_log(&self, panel: &str, epoch: u64, lines: usize, len: usize) {
        let batch = LineLogBatch {
            node_id: NODE.into(),
            panel_id: panel.into(),
            epoch,
            base_line_no: 0,
            start_line_no: 0,
            lines: (0..lines).map(|line| format!("{line:0len$}")).collect(),
        };
        let screen = screen(panel, epoch, 1, lines as u64);
        self.state(|st| {
            st.store
                .flush_staged_terminal_state(&[batch], &[(key(panel), screen)].into(), RetentionPolicy::default())
                .expect("store");
            st.panel_heads = st.store.load_panel_heads().expect("heads");
        });
    }

    fn live_screen(&self, screen: ScreenSnapshot) {
        self.slot(|slot| slot.coalesced_screens.insert(key(&screen.panel_id), screen));
    }

    fn pong(&self, seq: u64) {
        assert!(self.slot(|slot| slot.try_push_control(pong(seq))));
    }

    fn picture(&self, request_id: u64, len: usize) {
        let chunk = ConversationPictureChunk {
            request_id,
            data: vec![1; len],
            ..Default::default()
        };
        assert!(self.slot(|slot| slot.conversation.pictures.try_enqueue_data_chunk(chunk)));
    }

    fn panel_file(&self, len: usize) {
        self.slot(|slot| {
            slot.pending_file_chunk = Some(PanelFileChunk {
                data: vec![1; len],
                ..Default::default()
            });
        });
    }

    fn subscribe(&self, panel: &str, last_revision: u64) {
        let subscribe = ConversationSubscribe {
            node_id: NODE.into(),
            panel_id: panel.into(),
            stream_epoch: 1,
            last_revision,
            ..Default::default()
        };
        assert!(self.state(|st| handle_conversation_subscribe(st, CLIENT, subscribe, Instant::now())));
    }

    fn document(&self, panel: &str, chunks: u32, len: usize) {
        self.subscribe(panel, 0);
        self.state(|st| {
            for index in 0..chunks {
                assert!(handle_conversation_full(
                    st,
                    Some(NODE),
                    document_chunk(panel, index, chunks, len)
                ));
            }
        });
    }

    fn delta(&self, panel: &str, revision: u64) {
        let delta = ConversationDelta {
            node_id: NODE.into(),
            panel_id: panel.into(),
            subscriber_id: CLIENT,
            stream_epoch: 1,
            base_revision: revision - 1,
            revision,
            ..Default::default()
        };
        assert!(self.state(|st| handle_conversation_delta(st, Some(NODE), delta)));
    }

    /// One small frame in each bulk lane, in no special order.
    fn fill_each_lane(&self) {
        self.slot(|slot| {
            assert!(
                slot.push_network_control(EnvelopePayload::NetworkStreamClose(NetworkStreamClose { stream_id: 1 }))
            );
            slot.repo_clone.enqueue_event(
                RepoCloneEvent {
                    node_id: NODE.into(),
                    state: RepoCloneState::Progress as i32,
                    ..Default::default()
                },
                false,
                true,
            );
            slot.conversation.files.set_data_chunk(ConversationFileChunk {
                data: vec![1; 10],
                ..Default::default()
            });
        });
        self.panel_file(10);
        self.device_frames(1);
        self.browser_frames(1);
        self.picture(1, 10);
        self.document("p-1", 1, 10);
        self.store_log("p-2", 1, 3, 10);
        self.follow("p-2");
    }

    fn browser_frames(&self, count: u64) {
        let watch = BrowserWatch {
            targets: vec![BrowserWatchTarget {
                node_id: NODE.into(),
                panel_id: "p-1".into(),
                preferred_format: BrowserFrameFormat::H264 as i32,
                ..Default::default()
            }],
        };
        self.state(|st| {
            apply_browser_watch(st, CLIENT, watch, Instant::now());
            for rev in 1..=count {
                let frame = BrowserFrame {
                    node_id: NODE.into(),
                    panel_id: "p-1".into(),
                    frame_rev: rev,
                    viewport_width: 800,
                    viewport_height: 600,
                    format: BrowserFrameFormat::H264 as i32,
                    data: video_data(rev == 1),
                    key_frame: rev == 1,
                    stream_id: 1,
                    ..Default::default()
                };
                assert!(ingest_browser_frame(st, Some(NODE), frame, Instant::now()));
            }
        });
    }

    fn device_frames(&self, count: u64) {
        let watch = DeviceWatch {
            targets: vec![DeviceWatchTarget {
                node_id: NODE.into(),
                panel_id: "p-1".into(),
                preferred_format: DeviceFrameFormat::H264 as i32,
                ..Default::default()
            }],
        };
        self.state(|st| {
            apply_device_watch(st, CLIENT, watch, Instant::now());
            for rev in 1..=count {
                let frame = DeviceFrame {
                    node_id: NODE.into(),
                    panel_id: "p-1".into(),
                    frame_rev: rev,
                    format: DeviceFrameFormat::H264 as i32,
                    data: video_data(rev == 1),
                    key_frame: rev == 1,
                    stream_id: 1,
                    ..Default::default()
                };
                assert!(ingest_device_frame(st, Some(NODE), frame, Instant::now()));
            }
        });
    }
}

fn video_data(key_frame: bool) -> Vec<u8> {
    let mut data = vec![0, 0, 0, 1, if key_frame { 0x65 } else { 0x41 }];
    data.resize(64, 0x33);
    data
}

fn pong(seq: u64) -> EnvelopePayload {
    EnvelopePayload::Pong(Pong {
        seq,
        sent_at_ms: 1,
        node_health: Vec::new(),
    })
}

fn screen(panel: &str, epoch: u64, screen_rev: u64, tail_line_no: u64) -> ScreenSnapshot {
    ScreenSnapshot {
        node_id: NODE.into(),
        panel_id: panel.into(),
        epoch,
        screen_rev,
        tail_line_no,
        rows: 24,
        cols: 80,
        lines: vec!["$".into()],
        ..Default::default()
    }
}

fn document_chunk(panel: &str, chunk_index: u32, chunk_count: u32, len: usize) -> ConversationFull {
    ConversationFull {
        node_id: NODE.into(),
        panel_id: panel.into(),
        subscriber_id: CLIENT,
        stream_epoch: 1,
        revision: 1,
        chunk_index,
        chunk_count,
        has_conversation_form: true,
        blocks: vec![ConversationBlock {
            id: u64::from(chunk_index) + 1,
            kind: ConversationBlockKind::Agent as i32,
            nodes: vec![ConversationNode {
                kind: ConversationNodeKind::Paragraph as i32,
                inlines: vec![ConversationInline {
                    text: "x".repeat(len),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn page(request_id: u64, len: usize) -> EnvelopePayload {
    EnvelopePayload::ScrollbackPageResponse(ScrollbackPageResponse {
        node_id: NODE.into(),
        panel_id: "p-1".into(),
        lines: vec!["x".repeat(len)],
        request_id,
        ..Default::default()
    })
}

fn name(payload: &EnvelopePayload) -> &'static str {
    match payload {
        EnvelopePayload::Pong(_)
        | EnvelopePayload::InputAck(_)
        | EnvelopePayload::InputStatus(_)
        | EnvelopePayload::Ping(_)
        | EnvelopePayload::ScrollbackPageResponse(_) => "control",
        EnvelopePayload::ScreenSnapshot(_) => "screen",
        EnvelopePayload::LineLogBatch(_) => "log",
        EnvelopePayload::ConversationFull(_) | EnvelopePayload::ConversationDelta(_) => "conversation",
        EnvelopePayload::ConversationPictureChunk(_) => "picture",
        EnvelopePayload::ConversationFileChunk(_) => "sent file",
        EnvelopePayload::RepoCloneEvent(_) => "clone",
        EnvelopePayload::BrowserFrame(_) => "browser",
        EnvelopePayload::DeviceFrame(_) => "device",
        EnvelopePayload::PanelFileChunk(_) => "panel file",
        EnvelopePayload::NetworkStreamClose(_) => "network share",
        _ => "other",
    }
}

fn names(step: &[EnvelopePayload]) -> Vec<&'static str> {
    step.iter().map(name).collect()
}

fn bytes(step: &[EnvelopePayload]) -> usize {
    step.iter()
        .map(|payload| env_of(payload.clone()).encoded_len())
        .sum::<usize>()
}

#[test]
fn a_step_holds_the_urgent_messages_and_then_one_frame_of_each_lane() {
    let client = fixture();
    client.fill_each_lane();
    client.see("p-3");
    client.live_screen(screen("p-3", 1, 7, 0));
    client.pong(1);

    let step = client.step();
    assert_eq!(
        names(&step),
        [
            "control",
            "screen",
            "log",
            "conversation",
            "picture",
            "sent file",
            "clone",
            "browser",
            "device",
            "panel file",
            "network share",
        ]
    );
    assert_eq!(names(&client.step()), [""; 0]);
}

#[test]
fn an_urgent_message_waits_for_one_step_at_most() {
    let client = fixture();
    for request_id in 1..=8 {
        client.picture(request_id, LARGE);
    }
    client.document("p-1", 8, LARGE);

    let mut longest_step = 0;
    for seq in 1..=4 {
        client.pong(seq);
        let step = client.step();
        assert_eq!(step[0], pong(seq), "an urgent message goes first");
        assert!(step.len() > 1, "bulk goes in each step");
        longest_step = longest_step.max(bytes(&step));
    }
    assert!(
        longest_step < STEP_BYTES + LARGE + 1024,
        "{longest_step} bytes in one step"
    );
}

#[test]
fn each_lane_gets_its_turn_when_others_have_much_to_send() {
    let client = fixture();
    for request_id in 1..=12 {
        client.picture(request_id, LARGE);
    }
    client.document("p-1", 12, LARGE);
    client.store_log("p-2", 1, 4_000, 200);
    client.follow("p-2");
    client.step();
    client.panel_file(LARGE);

    let mut served = HashSet::new();
    for _ in 0..3 {
        served.extend(names(&client.step()));
    }
    assert_eq!(served, HashSet::from(["log", "conversation", "picture", "panel file"]));
}

#[test]
fn large_replies_count_and_leave_bulk_a_frame_in_each_second_step() {
    let client = fixture();
    for request_id in 1..=6 {
        client.slot(|slot| slot.push_control(page(request_id, LARGE)));
        client.picture(request_id, LARGE);
    }
    let steps: Vec<_> = (0..4).map(|_| names(&client.step())).collect();
    assert_eq!(
        steps,
        [
            vec!["control", "control"],
            vec!["control", "control", "picture"],
            vec!["control", "control"],
            vec!["picture", "picture"],
        ]
    );
}

#[test]
fn control_messages_leave_in_the_order_they_came() {
    let client = fixture();
    client.picture(1, LARGE);
    for seq in 1..=20 {
        client.pong(seq);
    }
    let sent: Vec<_> = client
        .all_steps()
        .into_iter()
        .flatten()
        .filter(|payload| name(payload) == "control")
        .collect();
    assert_eq!(sent, (1..=20).map(pong).collect::<Vec<_>>());
}

#[test]
fn a_delta_waits_for_all_chunks_of_its_document() {
    let client = fixture();
    client.document("p-1", 6, LARGE);
    client.document("p-2", 6, LARGE);
    client.delta("p-1", 2);
    client.delta("p-2", 2);
    client.delta("p-1", 3);

    let mut documents = PANELS.map(|_| ConversationFullReassembler::new());
    let mut revisions = [0; 3];
    for payload in client.all_steps().into_iter().flatten() {
        let panel = |panel: &str| PANELS.iter().position(|known| *known == panel).expect("panel");
        match payload {
            EnvelopePayload::ConversationFull(chunk) => {
                let panel = panel(&chunk.panel_id);
                let whole = documents[panel].push(chunk).expect("the client takes each chunk");
                if let Some(whole) = whole {
                    revisions[panel] = whole.revision;
                }
            }
            EnvelopePayload::ConversationDelta(delta) => {
                let panel = panel(&delta.panel_id);
                assert_eq!(
                    revisions[panel], delta.base_revision,
                    "the client has the base of a delta"
                );
                revisions[panel] = delta.revision;
            }
            other => panic!("unexpected {}", name(&other)),
        }
    }
    assert_eq!(revisions, [3, 2, 0]);
}

#[test]
fn a_delta_from_a_held_cursor_takes_a_bulk_turn_and_never_passes_its_document() {
    let client = fixture();
    client.document("p-2", 4, LARGE);
    client.picture(1, LARGE);
    client.picture(2, LARGE);
    client.subscribe("p-1", 7);
    client.delta("p-1", 8);
    client.pong(1);
    let first = client.step();
    assert_eq!(names(&first), ["control", "conversation", "picture"]);

    client.subscribe("p-2", 7);
    client.delta("p-2", 8);
    client.pong(2);
    let second = client.step();
    assert_eq!(names(&second), ["control", "conversation", "picture", "conversation"]);

    let mut order = Vec::new();
    for payload in [first, second].into_iter().chain(client.all_steps()).flatten() {
        match payload {
            EnvelopePayload::ConversationFull(chunk) => order.push((chunk.panel_id, chunk.chunk_index)),
            EnvelopePayload::ConversationDelta(delta) => order.push((delta.panel_id, u32::MAX)),
            _ => {}
        }
    }
    let expected = [("p-2", 0), ("p-1", u32::MAX), ("p-2", 1), ("p-2", 2), ("p-2", 3)];
    assert_eq!(order, expected.map(|(panel, frame)| (panel.to_owned(), frame)));
    assert!(
        client.slot(|slot| slot.conversation.has_pending_resyncs()),
        "the hub asks for a new document of p-2"
    );
}

fn jpeg_data() -> Vec<u8> {
    let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
    data.resize(64, 0x42);
    data
}

fn device_jpeg_frame(panel: &str, rev: u64) -> DeviceFrame {
    DeviceFrame {
        node_id: NODE.into(),
        panel_id: panel.into(),
        frame_rev: rev,
        framebuffer_width: 1_920,
        framebuffer_height: 1_080,
        encoded_width: 1_280,
        encoded_height: 720,
        format: DeviceFrameFormat::Jpeg as i32,
        data: jpeg_data(),
        captured_at_ms: rev * 50,
        key_frame: false,
        stream_id: 0,
    }
}

fn browser_jpeg_frame(panel: &str, rev: u64) -> BrowserFrame {
    BrowserFrame {
        node_id: NODE.into(),
        panel_id: panel.into(),
        frame_rev: rev,
        viewport_width: 800,
        viewport_height: 600,
        format: BrowserFrameFormat::Jpeg as i32,
        data: jpeg_data(),
        captured_at_ms: rev * 50,
        dirty_rect: None,
        key_frame: false,
        stream_id: 0,
        scroll_overlay: None,
        field_focus: 0,
    }
}

#[test]
fn device_and_browser_frame_ingest_wakes_watching_subscribers_when_ready() {
    let mut client = fixture();
    let _ = client.drain_wake();

    // Unwatched panel ingest does not wake the subscriber.
    assert!(client.state(|st| ingest_device_frame(st, Some(NODE), device_jpeg_frame("p-1", 1), Instant::now())));
    assert!(!client.drain_wake());

    // Watching p-1 wakes immediately because rev 1 is already ready in cache.
    client.state(|st| {
        apply_device_watch(
            st,
            CLIENT,
            DeviceWatch {
                targets: vec![DeviceWatchTarget {
                    node_id: NODE.into(),
                    panel_id: "p-1".into(),
                    preferred_format: DeviceFrameFormat::Jpeg as i32,
                    ..Default::default()
                }],
            },
            Instant::now(),
        );
    });
    assert!(client.drain_wake(), "DeviceWatch must wake when cached frame is ready");
    assert_eq!(names(&client.step()), ["device"]);

    // While rev 1 is in flight (unacked), ingesting rev 2 is held by 1-in-flight and does not wake spuriously.
    assert!(client.state(|st| ingest_device_frame(st, Some(NODE), device_jpeg_frame("p-1", 2), Instant::now())));
    assert!(!client.drain_wake());

    // Acking rev 1 opens the slot; rev 2 drains, then rev 3 ingest wakes immediately.
    client.state(|st| {
        apply_device_frame_ack(
            st,
            CLIENT,
            &DeviceFrameAck {
                node_id: NODE.into(),
                panel_id: "p-1".into(),
                frame_rev: 1,
            },
            Instant::now(),
        );
    });
    assert_eq!(names(&client.step()), ["device"]);
    client.state(|st| {
        apply_device_frame_ack(
            st,
            CLIENT,
            &DeviceFrameAck {
                node_id: NODE.into(),
                panel_id: "p-1".into(),
                frame_rev: 2,
            },
            Instant::now(),
        );
    });
    let _ = client.drain_wake();
    assert!(client.state(|st| ingest_device_frame(st, Some(NODE), device_jpeg_frame("p-1", 3), Instant::now())));
    assert!(client.drain_wake(), "device frame ingest must wake ready watcher");

    // Paused subscriber does not wake on frame ingest.
    client.slot(|slot| slot.outbound_paused = true);
    assert!(client.state(|st| ingest_device_frame(st, Some(NODE), device_jpeg_frame("p-1", 4), Instant::now())));
    assert!(!client.drain_wake());
    client.slot(|slot| slot.outbound_paused = false);

    // Browser watch + frame ingest follows the exact same ready-watcher wake rule.
    client.state(|st| {
        apply_browser_watch(
            st,
            CLIENT,
            BrowserWatch {
                targets: vec![BrowserWatchTarget {
                    node_id: NODE.into(),
                    panel_id: "p-2".into(),
                    preferred_format: BrowserFrameFormat::Jpeg as i32,
                    ..Default::default()
                }],
            },
            Instant::now(),
        );
    });
    let _ = client.drain_wake();
    assert!(client.state(|st| ingest_browser_frame(st, Some(NODE), browser_jpeg_frame("p-2", 1), Instant::now())));
    assert!(client.drain_wake(), "browser frame ingest must wake ready watcher");
}

#[test]
fn has_outbound_pending_is_true_immediately_after_device_and_browser_frame_acks() {
    let client = fixture();

    // 1. Device JPEG 1-in-flight: rev 2 waits while rev 1 is unacked, becomes pending right after ACK.
    client.state(|st| {
        apply_device_watch(
            st,
            CLIENT,
            DeviceWatch {
                targets: vec![DeviceWatchTarget {
                    node_id: NODE.into(),
                    panel_id: "p-1".into(),
                    preferred_format: DeviceFrameFormat::Jpeg as i32,
                    ..Default::default()
                }],
            },
            Instant::now(),
        );
        assert!(ingest_device_frame(
            st,
            Some(NODE),
            device_jpeg_frame("p-1", 1),
            Instant::now()
        ));
    });
    assert!(has_outbound_pending(client.hub.shared(), CLIENT));
    assert_eq!(names(&client.step()), ["device"]);
    assert!(!has_outbound_pending(client.hub.shared(), CLIENT));

    client.state(|st| {
        assert!(ingest_device_frame(
            st,
            Some(NODE),
            device_jpeg_frame("p-1", 2),
            Instant::now()
        ));
    });
    assert!(
        !has_outbound_pending(client.hub.shared(), CLIENT),
        "1-in-flight holds rev 2 until rev 1 is ACKed"
    );
    client.state(|st| {
        apply_device_frame_ack(
            st,
            CLIENT,
            &DeviceFrameAck {
                node_id: NODE.into(),
                panel_id: "p-1".into(),
                frame_rev: 1,
            },
            Instant::now(),
        );
    });
    assert!(
        has_outbound_pending(client.hub.shared(), CLIENT),
        "has_outbound_pending must be true right after DeviceFrameAck when rev 2 waits"
    );
    let next = client.step();
    assert!(matches!(next.as_slice(), [EnvelopePayload::DeviceFrame(f)] if f.frame_rev == 2));

    // 2. Device H.264 8-frame window: after draining 8 frames, ACK opens window and flips pending true.
    client.device_frames((H264_IN_FLIGHT_WINDOW + 2) as u64);
    let burst = client.step();
    assert_eq!(burst.len(), H264_IN_FLIGHT_WINDOW);
    assert!(!has_outbound_pending(client.hub.shared(), CLIENT));
    client.state(|st| {
        apply_device_frame_ack(
            st,
            CLIENT,
            &DeviceFrameAck {
                node_id: NODE.into(),
                panel_id: "p-1".into(),
                frame_rev: 1,
            },
            Instant::now(),
        );
    });
    assert!(
        has_outbound_pending(client.hub.shared(), CLIENT),
        "has_outbound_pending must be true right after H.264 DeviceFrameAck"
    );

    // 3. Browser H.264 8-frame window follows the same rule right after BrowserFrameAck.
    client.browser_frames((H264_IN_FLIGHT_WINDOW + 2) as u64);
    let _ = client.all_steps();
    assert!(!has_outbound_pending(client.hub.shared(), CLIENT));
    client.state(|st| {
        apply_browser_frame_ack(
            st,
            CLIENT,
            &BrowserFrameAck {
                node_id: NODE.into(),
                panel_id: "p-1".into(),
                frame_rev: 1,
            },
            Instant::now(),
        );
    });
    assert!(
        has_outbound_pending(client.hub.shared(), CLIENT),
        "has_outbound_pending must be true right after BrowserFrameAck"
    );
}

#[test]
fn media_lanes_drain_without_starvation_alongside_active_input_control_traffic() {
    let client = fixture();
    client.device_frames(H264_IN_FLIGHT_WINDOW as u64);
    client.browser_frames(2);

    // Queue urgent input control traffic: InputAck, InputStatus, and Pong.
    let status = InputStatus {
        device_id: "dev-away".into(),
        input_seq: 1,
        outcome: InputOutcome::Delivered as i32,
        detail: String::new(),
    };
    client.state(|st| {
        st.store
            .conn
            .execute(
                "INSERT INTO input_queue VALUES (?1, ?2, ?3, 'p-1', 0, 0, X'', ?4, ?5, 0)",
                rusqlite::params![&status.device_id, 1i64, NODE, status.outcome, &status.detail],
            )
            .expect("insert input_status");
        offer_status_to_device(st, &status);
    });
    client.slot(|slot| {
        slot.push_control(EnvelopePayload::InputAck(InputAck {
            device_id: "dev-away".into(),
            acked_input_seq: 1,
        }));
        slot.push_control(pong(1));
    });

    let step = client.step();
    let device_revs: Vec<u64> = step
        .iter()
        .filter_map(|p| match p {
            EnvelopePayload::DeviceFrame(f) => Some(f.frame_rev),
            _ => None,
        })
        .collect();
    let browser_revs: Vec<u64> = step
        .iter()
        .filter_map(|p| match p {
            EnvelopePayload::BrowserFrame(f) => Some(f.frame_rev),
            _ => None,
        })
        .collect();

    // Urgent control packets leave first AND media frames still drain in the same step.
    assert!(matches!(step.first(), Some(EnvelopePayload::InputAck(_))));
    assert!(step.iter().any(|p| matches!(p, EnvelopePayload::InputStatus(_))));
    assert!(step.iter().any(|p| matches!(p, EnvelopePayload::Pong(_))));
    assert_eq!(
        device_revs,
        (1..=H264_IN_FLIGHT_WINDOW as u64).collect::<Vec<_>>(),
        "active InputAck/InputStatus/Pong must not starve device H.264 frames"
    );
    assert_eq!(
        browser_revs,
        vec![1, 2],
        "active InputAck/InputStatus/Pong must not starve browser H.264 frames"
    );
}
