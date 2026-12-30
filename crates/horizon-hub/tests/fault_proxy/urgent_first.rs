//! A small message that a person waits for must not stand behind a large document on a slow link.
//!
//! Linux only: the bound includes the bytes that the kernel holds, and only there the hub limits them.
#![cfg(target_os = "linux")]

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use horizon_hub::HubHandle;
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1, ClientInput, ClientInputPayload,
    ConversationSubscribe, Ping, conversation_full_chunks_from_document,
};

use super::*;

const CONVERSATION: [&str; 2] = [CAPABILITY_CONVERSATION_V1, CAPABILITY_CONVERSATION_EPOCH_V1];
/// The proxy stands for the link. A large buffer there would measure the proxy, not the hub.
const LINK_BUFFER: usize = 8 * 1024;
const BLOCK_TEXT: usize = 8 * 1024;
/// One step of the hub, the bytes that its kernel may hold, and one frame of 32 KiB for each of the two.
const LARGEST_WAIT_BYTES: usize = 192 * 1024;

struct SlowLink {
    hub: HubHandle,
    proxy: FaultProxy,
    node: WebSocket<TcpStream>,
    viewer: WebSocket<TcpStream>,
    _dir: tempfile::TempDir,
}

/// How long one probe waited, and how many bytes of the document came before its answer.
#[derive(Clone, Copy, Debug, Default)]
struct Wait {
    time: Duration,
    bulk_bytes: usize,
}

impl SlowLink {
    fn start(panels: &[&str]) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = fast_hub_config(dir.path().join("hub.sqlite"));
        (config.ping_interval, config.silence_timeout) = (Duration::from_secs(20), Duration::from_secs(120));
        let hub = start_hub(&config).expect("start hub");
        let proxy = FaultProxy::with_receive_buffer(hub.local_addr(), LINK_BUFFER);
        let (node_token, _, viewer_token) = issue_trio(&hub);
        let role = DeviceRole::Full;
        let (mut node, _) = connect_capable_peer(hub.local_addr(), &node_token, "dev-a", role, "node-a", &CONVERSATION);
        let publish = sample_publish("node-a", "ws-a", panels, 1);
        send_payload(&mut node, EnvelopePayload::NodePublish(publish));
        let (mut viewer, _) = connect_capable_peer(proxy.listen_addr, &viewer_token, "dev-v", role, "", &CONVERSATION);
        let visible_panels = vec![panel_ref(panels[0])];
        let subscription = SetSubscription {
            visible_panels,
            cursors: Vec::new(),
        };
        send_payload(&mut viewer, EnvelopePayload::SetSubscription(subscription));
        Self {
            hub,
            proxy,
            node,
            viewer,
            _dir: dir,
        }
    }

    /// Subscribe to one panel and send its document in the chunks that a home sends.
    fn send_document(&mut self, panel: &str, bytes: usize) {
        let subscribe = ConversationSubscribe {
            node_id: "node-a".into(),
            panel_id: panel.into(),
            last_revision: 0,
            subscriber_id: 0,
            stream_epoch: 0,
            tail: None,
        };
        send_payload(&mut self.viewer, EnvelopePayload::ConversationSubscribe(subscribe));
        let Some(EnvelopePayload::ConversationSubscribe(asked)) =
            recv_until(&mut self.node, Duration::from_secs(10), |payload| {
                matches!(payload, EnvelopePayload::ConversationSubscribe(_))
            })
        else {
            panic!("the hub must ask the home for {panel}");
        };
        let document = document(bytes);
        let chunks = conversation_full_chunks_from_document("node-a", panel, asked.subscriber_id, 1, &document);
        for chunk in chunks.expect("chunks") {
            send_payload(&mut self.node, EnvelopePayload::ConversationFull(chunk));
        }
    }

    /// Wait until the hub has read everything that the home sent.
    fn wait_for_hub(&mut self) {
        send_payload(&mut self.node, EnvelopePayload::Ping(ping(1)));
        let pong = recv_until(&mut self.node, Duration::from_secs(10), is_pong(1));
        assert!(pong.is_some(), "the hub must answer the home");
    }

    /// A key, a ping and a new screen, sent at the same time. The result is the slowest of the three answers.
    fn probe(&mut self, seq: u64) -> Wait {
        let start = Instant::now();
        let screen = sample_screen("node-a", "pa-1", 1, seq, &format!("urgent {seq}"));
        send_payload(&mut self.node, EnvelopePayload::ScreenSnapshot(screen));
        send_payload(&mut self.viewer, EnvelopePayload::ClientInput(key(seq)));
        send_payload(&mut self.viewer, EnvelopePayload::Ping(ping(seq)));

        let (mut acked, mut ponged, mut painted) = (false, false, false);
        let mut wait = Wait::default();
        let done = recv_until(&mut self.viewer, Duration::from_secs(150), |payload| {
            match payload {
                EnvelopePayload::ConversationFull(full) => wait.bulk_bytes += prost::Message::encoded_len(full),
                EnvelopePayload::InputAck(ack) => acked |= ack.acked_input_seq == seq,
                EnvelopePayload::Pong(pong) => ponged |= pong.seq == seq,
                EnvelopePayload::ScreenSnapshot(screen) => painted |= screen.screen_rev == seq,
                _ => {}
            }
            acked && ponged && painted
        });
        assert!(
            done.is_some(),
            "no answer: ack {acked}, pong {ponged}, screen {painted}"
        );
        wait.time = start.elapsed();
        wait
    }
}

fn panel_ref(panel: &str) -> PanelRef {
    PanelRef {
        node_id: "node-a".into(),
        panel_id: panel.into(),
    }
}

fn ping(seq: u64) -> Ping {
    Ping {
        seq,
        sent_at_ms: unix_now_ms(),
        node_health: None,
    }
}

fn is_pong(seq: u64) -> impl FnMut(&EnvelopePayload) -> bool {
    move |payload| matches!(payload, EnvelopePayload::Pong(pong) if pong.seq == seq)
}

fn key(seq: u64) -> ClientInput {
    ClientInput {
        device_id: "dev-v".into(),
        input_seq: seq,
        target_node_id: "node-a".into(),
        target_panel_id: "pa-1".into(),
        created_at_ms: unix_now_ms(),
        ttl_ms: 60_000,
        payload: Some(ClientInputPayload::RawBytes(b"y".to_vec())),
        ..Default::default()
    }
}

fn document(bytes: usize) -> ConversationDocument {
    let blocks = (1..=bytes / BLOCK_TEXT)
        .map(|line| Block {
            id: BlockId::new(line as u64),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: "x".repeat(BLOCK_TEXT - 64),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        })
        .collect();
    ConversationDocument {
        has_conversation_form: true,
        blocks,
        revision: 1,
        ..ConversationDocument::default()
    }
}

/// 2 MiB of conversation text waits while the client asks for something small.
fn slowest_wait(kbit: u64, documents: &[(&str, usize)], probes: u64) -> Wait {
    let mut panels = vec!["pa-1"];
    panels.extend(documents.iter().map(|(panel, _)| *panel));
    let mut link = SlowLink::start(&panels);
    let first = link.probe(2);
    assert_eq!(first.bulk_bytes, 0);
    link.proxy.ctrl.downstream_kbit.store(kbit, Ordering::Relaxed);
    link.hub.set_device_outbound_paused("dev-v", true);
    for (panel, bytes) in documents {
        link.send_document(panel, *bytes);
    }
    link.wait_for_hub();
    link.hub.set_device_outbound_paused("dev-v", false);
    // The first step is on the way when the person does something.
    std::thread::sleep(Duration::from_millis(50));
    let mut slowest = Wait::default();
    for seq in 3..3 + probes {
        let wait = link.probe(seq);
        slowest.time = slowest.time.max(wait.time);
        slowest.bulk_bytes = slowest.bulk_bytes.max(wait.bulk_bytes);
    }
    println!(
        "{kbit} kbit/s, {} documents: slowest answer {slowest:?}",
        documents.len()
    );
    slowest
}

const FOUR_DOCUMENTS: [(&str, usize); 4] = [
    ("doc-1", 512 * 1024),
    ("doc-2", 512 * 1024),
    ("doc-3", 512 * 1024),
    ("doc-4", 512 * 1024),
];

#[test]
fn urgent_messages_pass_a_large_document_at_200_kbit() {
    assert!(slowest_wait(200, &FOUR_DOCUMENTS, 2).bulk_bytes <= LARGEST_WAIT_BYTES);
}

#[test]
fn urgent_messages_pass_a_large_document_at_500_kbit() {
    assert!(slowest_wait(500, &FOUR_DOCUMENTS, 3).bulk_bytes <= LARGEST_WAIT_BYTES);
}

#[test]
fn urgent_messages_pass_a_large_document_at_3000_kbit() {
    assert!(slowest_wait(3000, &FOUR_DOCUMENTS, 4).bulk_bytes <= LARGEST_WAIT_BYTES);
}
