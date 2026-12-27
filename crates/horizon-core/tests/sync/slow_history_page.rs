//! Older conversation pages on a slow link: a real hub, a real away device and a simulated link
//! between them. A stand-in home answers each page request at once with a page of a given size.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
use horizon_core::sync::{ProfileName, SyncPanelRef, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig};
use horizon_hub::{HubConfig, HubHandle, build_bearer_ws_request, start_hub, unix_now_ms};
use horizon_netsim::{LinkProxy, ProxyConfig};
use horizon_sync_protocol::{
    CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_HISTORY_V1, CAPABILITY_CONVERSATION_V1, DeviceRole,
    EnvelopePayload, Hello, NodePublish, PROTOCOL_VERSION, PanelKind, PanelSummary, Ping, Pong, SyncEnvelope,
    WorkspaceSummary, conversation_full_chunks_from_document, conversation_history_page_chunks_from_blocks,
    decode_and_sanitize_envelope, encode_envelope,
};
use tempfile::tempdir;
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

const NODE: &str = "node-home";
const EPOCH: u64 = 10;
const TAIL_LINE: u64 = 50_000;
const PAGE_LINES: u64 = 512;
const BLOCK_BYTES: usize = 8 * 1024;
const SEEDS: u64 = 8;
const PAGES_PER_PANEL: u32 = 6;
const MEASURE_FOR: Duration = Duration::from_secs(600);

#[derive(Clone, Copy)]
struct Scenario {
    profile: ProfileName,
    panels: usize,
    page_kib: usize,
    /// `false` for an answer above the longest answer time. Its numbers show the limit.
    must_load: bool,
}

struct Measurement {
    pages: u32,
    requests: u32,
    elapsed: Duration,
}

fn block(line: u64, bytes: usize) -> Block {
    Block {
        id: BlockId::new(line),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: "tide log ".repeat(bytes / 9 + 1),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    }
}

struct Home {
    ws: WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    page_kib: usize,
    requests: Arc<AtomicU32>,
}

impl Home {
    fn connect(addr: SocketAddr, token: &str, panels: &[String], page_kib: usize, requests: Arc<AtomicU32>) -> Self {
        let request = build_bearer_ws_request(&format!("ws://{addr}/sync"), token).expect("request");
        let (ws, _) = tungstenite::connect(request).expect("connect");
        if let MaybeTlsStream::Plain(stream) = ws.get_ref() {
            stream
                .set_read_timeout(Some(Duration::from_millis(25)))
                .expect("read timeout");
        }
        let mut home = Self { ws, page_kib, requests };
        home.send(EnvelopePayload::Hello(Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-home".into(),
            node_id: NODE.into(),
            display_name: "Home".into(),
            role: DeviceRole::Full as i32,
            capabilities: [
                CAPABILITY_CONVERSATION_V1,
                CAPABILITY_CONVERSATION_EPOCH_V1,
                CAPABILITY_CONVERSATION_HISTORY_V1,
            ]
            .map(str::to_owned)
            .to_vec(),
            ..Default::default()
        }));
        home.send(EnvelopePayload::NodePublish(NodePublish {
            node_id: NODE.into(),
            catalog_rev: 1,
            workspaces: vec![WorkspaceSummary {
                node_id: NODE.into(),
                workspace_id: "ws-1".into(),
                name: "Main".into(),
                ..Default::default()
            }],
            panels: panels
                .iter()
                .map(|panel| PanelSummary {
                    node_id: NODE.into(),
                    panel_id: panel.clone(),
                    workspace_id: "ws-1".into(),
                    name: panel.clone(),
                    kind: PanelKind::Claude as i32,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }));
        home
    }

    fn send(&mut self, payload: EnvelopePayload) {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
        self.ws.send(Message::Binary(bytes.into())).expect("send");
    }

    fn run(mut self, stop: &AtomicBool) {
        let mut last_ping = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if last_ping.elapsed() > Duration::from_secs(5) {
                last_ping = Instant::now();
                self.send(EnvelopePayload::Ping(Ping {
                    seq: 1,
                    sent_at_ms: 0,
                    node_health: None,
                }));
            }
            // The read timeout gives the next look at `stop`.
            if let Ok(Message::Binary(bytes)) = self.ws.read()
                && let Some(payload) = decode_and_sanitize_envelope(&bytes).expect("decode").payload
            {
                self.answer(payload);
            }
        }
    }

    fn answer(&mut self, payload: EnvelopePayload) {
        match payload {
            EnvelopePayload::Ping(Ping { seq, sent_at_ms, .. }) => {
                self.send(EnvelopePayload::Pong(Pong {
                    seq,
                    sent_at_ms,
                    node_health: Vec::new(),
                }));
            }
            EnvelopePayload::ConversationSubscribe(sub) => {
                let doc = ConversationDocument::from_parts(true, vec![block(TAIL_LINE, 64)], None, 1, Vec::new());
                let mut full =
                    conversation_full_chunks_from_document(NODE, &sub.panel_id, sub.subscriber_id, EPOCH, &doc)
                        .expect("full")
                        .pop()
                        .expect("one part");
                (full.has_more_above, full.unloaded_older_rows, full.loaded_history_rows) = (true, 40_000, 200);
                self.send(EnvelopePayload::ConversationFull(full));
            }
            EnvelopePayload::ConversationHistoryRequest(req) => {
                self.requests.fetch_add(1, Ordering::AcqRel);
                let first = req.before_line - PAGE_LINES;
                let blocks: Vec<Block> = (first..)
                    .take(self.page_kib * 1024 / BLOCK_BYTES)
                    .map(|line| block(line, BLOCK_BYTES))
                    .collect();
                let parts = conversation_history_page_chunks_from_blocks(
                    NODE,
                    &req.panel_id,
                    req.subscriber_id,
                    req.request_id,
                    req.stream_epoch,
                    req.before_line,
                    &blocks,
                    true,
                    40_000,
                    512,
                )
                .expect("page");
                for part in parts {
                    self.send(EnvelopePayload::ConversationHistoryPage(part));
                }
            }
            _ => {}
        }
    }
}

fn token(hub: &HubHandle, id: &str, node: &str) -> String {
    hub.with_store(|store| store.issue_device(id, id, DeviceRole::Full, node, unix_now_ms()))
        .expect("issue")
        .bearer_token
        .to_string()
}

/// Asks for the next page of each panel as soon as the last one is there, as the view does at the
/// top of the loaded text.
fn load_pages(scenario: Scenario, seed: u64) -> Measurement {
    let dir = tempdir().expect("directory");
    let mut hub_cfg = HubConfig::loopback_default(dir.path().join("hub.sqlite"));
    hub_cfg.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    let hub = start_hub(&hub_cfg).expect("hub");
    let link = LinkProxy::start(ProxyConfig::for_target(hub.local_addr(), scenario.profile.profile()).with_seed(seed))
        .expect("link");
    let panels: Vec<String> = (0..scenario.panels).map(|idx| format!("pa-{idx}")).collect();
    let (requests, stop) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
    let home = Home::connect(
        hub.local_addr(),
        &token(&hub, "dev-home", NODE),
        &panels,
        scenario.page_kib,
        Arc::clone(&requests),
    );
    let home_stop = Arc::clone(&stop);
    let home = thread::spawn(move || home.run(&home_stop));

    let mut cfg = SyncSubscriberConfig::new(
        &format!("ws://{}/sync", link.local_addr()),
        SyncSubscriberAuth::bearer(&token(&hub, "dev-away", "")),
        dir.path().join("away.sqlite"),
        "dev-away",
        "Away",
        DeviceRole::Full,
    );
    cfg.enable_conversation_sync = true;
    let mut away = SyncSubscriber::start(cfg).expect("away");
    away.set_conversation_subscriptions(
        panels
            .iter()
            .map(|panel| SyncPanelRef {
                node_id: NODE.into(),
                panel_id: panel.clone(),
            })
            .collect(),
    );
    let ready_by = Instant::now() + Duration::from_secs(60);
    while !panels.iter().all(|panel| {
        away.remote_conversation(NODE, panel)
            .is_some_and(|snap| snap.has_more_above)
    }) {
        assert!(Instant::now() < ready_by, "no live tail");
        sleep(Duration::from_millis(20));
    }

    let started = Instant::now();
    let mut loaded = vec![0; panels.len()];
    while started.elapsed() < MEASURE_FOR && loaded.iter().any(|pages| *pages < PAGES_PER_PANEL) {
        for (panel, pages) in panels.iter().zip(&mut loaded) {
            let Some(snap) = away.remote_conversation(NODE, panel) else {
                continue;
            };
            let first_line = snap
                .history_document
                .and_then(|doc| doc.blocks.first().map(|block| block.id.0));
            *pages = first_line.map_or(0, |line| u32::try_from((TAIL_LINE - line) / PAGE_LINES).expect("pages"));
            if *pages < PAGES_PER_PANEL {
                let _ = away.request_older_conversation_page(NODE, panel);
            }
        }
        sleep(Duration::from_millis(50));
    }
    let measurement = Measurement {
        pages: loaded.iter().sum(),
        requests: requests.load(Ordering::Acquire),
        elapsed: started.elapsed(),
    };
    assert!(away.shutdown(Duration::from_secs(5)));
    stop.store(true, Ordering::Release);
    home.join().expect("home");
    measurement
}

fn scenario(profile: ProfileName, panels: usize, page_kib: usize, must_load: bool) -> Scenario {
    Scenario {
        profile,
        panels,
        page_kib,
        must_load,
    }
}

/// Prints one table row for each scenario. All links run at the same time.
#[test]
#[ignore = "real-time measurement; run it from the procedure sync-conversation-poor-link"]
fn sync_older_pages_load_on_a_slow_link() {
    let scenarios = [
        scenario(ProfileName::WeakCell, 1, 200, true),
        scenario(ProfileName::WeakCell, 1, 400, true),
        scenario(ProfileName::WeakCell, 1, 800, true),
        scenario(ProfileName::WeakCell, 3, 200, true),
        scenario(ProfileName::LossyMobile, 1, 400, true),
        scenario(ProfileName::LossyMobile, 1, 1_600, false),
        scenario(ProfileName::LossyMobile, 3, 800, false),
    ];
    let runs = scenarios.map(|scenario| {
        let seeds = (1..=SEEDS).map(|seed| thread::spawn(move || load_pages(scenario, seed)));
        (scenario, seeds.collect::<Vec<_>>())
    });
    println!("| Link | Panels | Page | Loaded pages | Runs with all pages | Time (median, worst) | Requests |");
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    let mut missing = Vec::new();
    for (scenario, seeds) in runs {
        let mut results: Vec<Measurement> = seeds.into_iter().map(|run| run.join().expect("run")).collect();
        results.sort_by_key(|run| run.elapsed);
        let wanted_per_run = PAGES_PER_PANEL * u32::try_from(scenario.panels).expect("panels");
        let wanted = wanted_per_run * u32::try_from(results.len()).expect("runs");
        let pages: u32 = results.iter().map(|run| run.pages).sum();
        let row = format!(
            "| {} | {} | {} KiB | {pages} of {wanted} | {} of {} | {:.0} s, {:.0} s | {} |",
            scenario.profile.as_str(),
            scenario.panels,
            scenario.page_kib,
            results.iter().filter(|run| run.pages == wanted_per_run).count(),
            results.len(),
            results[results.len() / 2].elapsed.as_secs_f64(),
            results[results.len() - 1].elapsed.as_secs_f64(),
            results.iter().map(|run| run.requests).sum::<u32>(),
        );
        println!("{row}");
        if scenario.must_load && pages < wanted {
            missing.push(row);
        }
    }
    assert!(missing.is_empty(), "pages did not load:\n{}", missing.join("\n"));
}
