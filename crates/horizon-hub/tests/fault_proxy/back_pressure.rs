//! A link that stands still for some seconds does not end a session, and the
//! hub reads from a client while it still has bytes to write to it.

use std::sync::{Condvar, PoisonError};

use horizon_hub::HubHandle;
use horizon_sync_protocol::{ClientInput, ClientInputPayload, Ping};
use tempfile::TempDir;

use super::*;

const PAGE_LINES: u32 = 512;
const LINE_BYTES: usize = 500;
/// 64 pages of 250 KiB are more than the socket buffers of Linux and macOS hold.
const PAGES: u64 = 64;
/// The link is full when the hub could write no byte for this time.
const LINK_FULL_AFTER: Duration = Duration::from_millis(500);
const HANDLED_WITHIN: Duration = Duration::from_secs(1);
/// What a link of 24 kbit/s brings in 25 s. A client ends its session after that time without
/// a complete message.
const SILENCE_LIMIT_BYTES: usize = 24_000 / 8 * 25;

/// `cargo test` runs all tests in one process. Each hub with its proxy and its
/// peers needs about 25 open files, and macOS permits 256 in one process.
const HUBS_AT_ONE_TIME: usize = 6;
static FREE_PLACES: (Mutex<usize>, Condvar) = (Mutex::new(HUBS_AT_ONE_TIME), Condvar::new());

/// The permission to run one hub. It must be the last field, because fields drop in order.
struct Place;

impl Place {
    fn wait() -> Self {
        let (free, changed) = &FREE_PLACES;
        let free = free.lock().unwrap_or_else(PoisonError::into_inner);
        let mut free = changed
            .wait_while(free, |free| *free == 0)
            .unwrap_or_else(PoisonError::into_inner);
        *free -= 1;
        Self
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let (free, changed) = &FREE_PLACES;
        *free.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        changed.notify_one();
    }
}

pub(super) struct BusyLink {
    pub(super) hub: HubHandle,
    pub(super) proxy: FaultProxy,
    pub(super) node: WebSocket<TcpStream>,
    pub(super) viewer: WebSocket<TcpStream>,
    lines: Vec<String>,
    pings: u64,
    /// Taken before the write, so that the hub cannot count the ping at an earlier time.
    before_last_ping: Instant,
    _tmp: TempDir,
    _place: Place,
}

impl BusyLink {
    pub(super) fn start(silence: Duration) -> Self {
        Self::start_with(|cfg| cfg.silence_timeout = silence)
    }

    fn start_with(configure: impl FnOnce(&mut HubConfig)) -> Self {
        let place = Place::wait();
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = fast_hub_config(tmp.path().join("hub.sqlite"));
        configure(&mut cfg);
        cfg.retention = RetentionPolicy::new(PAGE_LINES as usize, 1024 * 1024);
        let hub = start_hub(&cfg).expect("start hub");
        let proxy = FaultProxy::start(hub.local_addr());
        let (tok_a, _, tok_v) = issue_trio(&hub);

        let (mut node, _) = connect_peer(hub.local_addr(), &tok_a, "dev-a", DeviceRole::Full, "node-a");
        send_payload(
            &mut node,
            EnvelopePayload::NodePublish(sample_publish("node-a", "ws-a", &["pa-1"], 1)),
        );
        let lines = page_lines();
        send_payload(&mut node, line_log(&lines));
        assert!(
            lines_are_stored(&mut node, Duration::from_secs(5)),
            "the hub must store the lines"
        );

        let (viewer, _) = connect_peer(proxy.listen_addr, &tok_v, "dev-v", DeviceRole::Full, "");
        // Shorter than the delay of a slow link: a read must not wait for a complete page,
        // because the viewer sends no ping while it waits.
        viewer
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(10)))
            .expect("read timeout");
        Self {
            hub,
            proxy,
            node,
            viewer,
            lines,
            pings: 0,
            before_last_ping: Instant::now(),
            _tmp: tmp,
            _place: place,
        }
    }

    fn request_pages(&mut self) {
        for request_id in 1..=PAGES {
            let request = ScrollbackPageRequest {
                node_id: "node-a".into(),
                panel_id: "pa-1".into(),
                epoch: 1,
                end_line_no_exclusive: u64::MAX,
                limit: PAGE_LINES,
                request_id,
            };
            send_payload(&mut self.viewer, EnvelopePayload::ScrollbackPageRequest(request));
        }
    }

    /// Stops the way to the viewer and returns when the hub can write no more.
    /// The result is a time before the last byte arrived at the proxy.
    pub(super) fn stall_until_full(&mut self) -> Instant {
        self.proxy.ctrl.stall_downstream.store(true, Ordering::Release);
        self.request_pages();
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut unread, mut changed_at) = (0, Instant::now());
        let (mut looked_at, mut before_last_byte) = (changed_at, changed_at);
        while unread == 0 || changed_at.elapsed() < LINK_FULL_AFTER {
            assert!(Instant::now() < deadline, "the link must fill");
            let looks_at = Instant::now();
            let current = self.unread_from_hub();
            if current != unread {
                (unread, changed_at, before_last_byte) = (current, Instant::now(), looked_at);
            }
            looked_at = looks_at;
            self.ping();
            std::thread::sleep(Duration::from_millis(20));
        }
        before_last_byte
    }

    fn unread_from_hub(&self) -> usize {
        let held = self.proxy.ctrl.held_sockets.lock().expect("held sockets");
        let hub_side = held.last().expect("a proxied connection");
        let mut buf = vec![0u8; 4 * PROXY_RECEIVE_BUFFER];
        hub_side.peek(&mut buf).unwrap_or(0)
    }

    /// A closed session refuses the write; the tests look at `hub_closed` for that.
    fn ping(&mut self) {
        self.pings += 1;
        let ping = EnvelopePayload::Ping(Ping {
            seq: self.pings,
            sent_at_ms: unix_now_ms(),
            node_health: None,
        });
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(ping) }).expect("encode");
        self.before_last_ping = Instant::now();
        let _ = self.viewer.send(Message::Binary(bytes.into()));
    }

    /// Sends pings until the hub closes the socket. `None` means that it did not in `limit`.
    fn closed_within(&mut self, limit: Duration) -> Option<Duration> {
        let started = Instant::now();
        while started.elapsed() < limit {
            if self.proxy.ctrl.hub_closed.load(Ordering::Acquire) {
                return Some(started.elapsed());
            }
            self.ping();
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    /// Adds the ids of the pages that arrive in `limit`, and checks that each page is complete.
    fn read_pages(&mut self, ids: &mut Vec<u64>, limit: Duration) {
        let lines = &self.lines;
        recv_until(&mut self.viewer, limit, |p| {
            match p {
                EnvelopePayload::ScrollbackPageResponse(page) => {
                    assert!(page.lines == *lines, "page {} must be complete", page.request_id);
                    ids.push(page.request_id);
                }
                EnvelopePayload::Welcome(_) => panic!("the session must be the same"),
                _ => {}
            }
            ids.len() as u64 == PAGES
        });
    }

    fn assert_only_a_prefix_arrives(&mut self) {
        self.proxy.set_half_open(false);
        let mut ids = Vec::new();
        self.read_pages(&mut ids, Duration::from_secs(10));
        assert!((ids.len() as u64) < PAGES, "no page may follow after the end");
        assert_eq!(ids, page_ids(ids.len() as u64));
    }
}

fn page_ids(count: u64) -> Vec<u64> {
    (1..=count).collect()
}

fn page_lines() -> Vec<String> {
    (0..PAGE_LINES)
        .map(|i| format!("{i:08}{}", "x".repeat(LINE_BYTES - 8)))
        .collect()
}

/// One frame of 250 KiB.
fn line_log(lines: &[String]) -> EnvelopePayload {
    EnvelopePayload::LineLogBatch(LineLogBatch {
        node_id: "node-a".into(),
        panel_id: "pa-1".into(),
        epoch: 1,
        base_line_no: 0,
        start_line_no: 0,
        lines: lines.to_vec(),
    })
}

/// The hub confirms the last line only after the complete frame.
fn lines_are_stored(node: &mut WebSocket<TcpStream>, limit: Duration) -> bool {
    let stored = recv_until(node, limit, |p| {
        matches!(p, EnvelopePayload::PanelSyncRequest(r)
            if r.cursors.iter().any(|c| c.acked_line_no == u64::from(PAGE_LINES)))
    });
    stored.is_some()
}

/// Checks that the session of a silent device ends at the silence limit, not before and not long after.
/// The test can stand still between the last byte and this call. Thus the limit counts from a time
/// before the last byte, and the time in which the session must end counts from this call.
fn assert_ends_by_silence(hub: &HubHandle, device_id: &str, before_last_byte: Instant, silence: Duration) {
    let called_at = Instant::now();
    let online = || {
        let devices = hub.devices().expect("devices");
        devices.iter().any(|d| d.device_id == device_id && d.online)
    };
    assert!(online(), "the session must be there at the start");
    let latest = silence + Duration::from_secs(2);
    while online() {
        assert!(called_at.elapsed() < latest, "the session must end after {silence:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    let after = before_last_byte.elapsed();
    assert!(after >= silence, "the session ended after {after:?}, before the limit");
}

const PIECE_BYTES: usize = 8 * 1024;
const PIECE_EVERY: Duration = Duration::from_millis(150);

/// A node that sends one frame of 250 KiB in pieces. The complete frame takes more than 4 seconds.
struct SlowUpload {
    hub: HubHandle,
    node: WebSocket<TcpStream>,
    frame: Vec<u8>,
    _tmp: TempDir,
    _place: Place,
}

impl SlowUpload {
    fn start(silence: Duration) -> Self {
        let place = Place::wait();
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = fast_hub_config(tmp.path().join("hub.sqlite"));
        cfg.silence_timeout = silence;
        cfg.retention = RetentionPolicy::new(PAGE_LINES as usize, 1024 * 1024);
        let hub = start_hub(&cfg).expect("start hub");
        let (tok_a, _, _) = issue_trio(&hub);
        let (mut node, _) = connect_peer(hub.local_addr(), &tok_a, "dev-a", DeviceRole::Full, "node-a");
        send_payload(
            &mut node,
            EnvelopePayload::NodePublish(sample_publish("node-a", "ws-a", &["pa-1"], 1)),
        );
        Self {
            hub,
            node,
            frame: client_frame(line_log(&page_lines())),
            _tmp: tmp,
            _place: place,
        }
    }

    /// The result is a time before the last of these pieces left.
    fn send_pieces(&self, count: usize) -> Instant {
        let mut before_last_piece = Instant::now();
        for piece in self.frame.chunks(PIECE_BYTES).take(count) {
            std::thread::sleep(PIECE_EVERY);
            before_last_piece = Instant::now();
            self.node.get_ref().write_all(piece).expect("send a piece");
        }
        before_last_piece
    }
}

/// A binary WebSocket message of a client, with a 64-bit length and a mask of zeros.
fn client_frame(payload: EnvelopePayload) -> Vec<u8> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    let mut frame = vec![0x82, 0xff];
    frame.extend((bytes.len() as u64).to_be_bytes());
    frame.extend([0; 4]);
    frame.extend(bytes);
    frame
}

#[test]
fn a_stalled_link_keeps_the_session_and_each_frame() {
    let mut link = BusyLink::start(Duration::from_secs(8));
    link.stall_until_full();
    link.proxy.set_half_open(true);
    std::thread::sleep(Duration::from_secs(5));
    link.proxy.set_half_open(false);

    let mut ids = Vec::new();
    link.read_pages(&mut ids, Duration::from_secs(15));
    assert_eq!(ids, page_ids(PAGES), "each page must arrive one time and in order");
}

#[test]
fn the_hub_reads_input_and_pings_while_its_write_waits() {
    let mut link = BusyLink::start(Duration::from_secs(5));
    link.stall_until_full();

    let input = ClientInput {
        device_id: "dev-v".into(),
        input_seq: 1,
        target_node_id: "node-a".into(),
        target_panel_id: "pa-1".into(),
        created_at_ms: unix_now_ms(),
        ttl_ms: 5_000,
        payload: Some(ClientInputPayload::RawBytes(b"ls\n".to_vec())),
        ..ClientInput::default()
    };
    send_payload(&mut link.viewer, EnvelopePayload::ClientInput(input));
    let forwarded = recv_until(
        &mut link.node,
        HANDLED_WITHIN,
        |p| matches!(p, EnvelopePayload::ClientInput(i) if i.input_seq == 1),
    );
    assert!(forwarded.is_some(), "the node must get the input in {HANDLED_WITHIN:?}");

    let sent_at_ms = unix_now_ms();
    link.ping();
    let deadline = Instant::now() + HANDLED_WITHIN;
    let mut seen = false;
    while !seen && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        let devices = link.hub.devices().expect("devices");
        seen = devices
            .iter()
            .any(|d| d.device_id == "dev-v" && d.online && d.last_seen_ms >= sent_at_ms);
    }
    assert!(seen, "the hub must handle the ping in {HANDLED_WITHIN:?}");
}

#[test]
fn a_full_receive_queue_does_not_end_a_session_whose_peer_sends() {
    let silence = Duration::from_secs(2);
    let mut link = BusyLink::start(silence);
    link.stall_until_full();
    let closed = link.closed_within(2 * silence);
    assert_eq!(closed, None, "the silence limit is for a peer that sends nothing");

    link.proxy.ctrl.stall_downstream.store(false, Ordering::Release);
    let mut ids = Vec::new();
    link.read_pages(&mut ids, Duration::from_secs(15));
    assert_eq!(ids, page_ids(PAGES), "each page must arrive one time and in order");
}

#[test]
fn a_client_that_never_reads_ends_after_the_write_stall_limit() {
    let limit = Duration::from_secs(4);
    let mut link = BusyLink::start_with(|cfg| {
        cfg.silence_timeout = Duration::from_secs(2);
        cfg.write_stall_timeout = limit;
    });
    let before_last_byte = link.stall_until_full();
    let closed = link.closed_within(limit + Duration::from_secs(3));
    let after = before_last_byte.elapsed();
    assert!(closed.is_some(), "a client that never reads must not keep its session");
    assert!(
        after >= limit.saturating_sub(Duration::from_millis(200)),
        "the session ended after {after:?}, before the limit"
    );
    assert!(
        after <= limit + Duration::from_secs(2),
        "the session ended after {after:?}, long after the limit"
    );
}

#[test]
fn revoke_ends_a_session_whose_write_waits() {
    let mut link = BusyLink::start(Duration::from_secs(5));
    link.stall_until_full();
    assert!(link.hub.revoke_device("dev-v").expect("revoke"));
    let closed = link.closed_within(HANDLED_WITHIN);
    assert!(closed.is_some(), "revoke must close the socket in {HANDLED_WITHIN:?}");
    link.assert_only_a_prefix_arrives();
}

#[test]
fn stop_ends_a_session_whose_write_waits() {
    let mut link = BusyLink::start(Duration::from_secs(5));
    link.stall_until_full();
    assert!(
        link.hub.stop_with_timeout(HANDLED_WITHIN),
        "the hub must stop in {HANDLED_WITHIN:?}"
    );
    link.assert_only_a_prefix_arrives();
}

#[test]
fn a_refused_frame_ends_a_session_whose_write_waits() {
    let mut link = BusyLink::start(Duration::from_secs(5));
    link.stall_until_full();
    link.viewer.send(Message::text("not binary")).expect("send text");
    let closed = link.closed_within(Duration::from_secs(1));
    assert!(closed.is_some(), "a policy error must not wait for the client to read");
    link.assert_only_a_prefix_arrives();
}

#[test]
fn a_slow_reader_keeps_its_session() {
    // 8 KiB for each 80 ms: one page takes longer than the silence limit, and the
    // socket of the hub can stand still for longer than that between two window updates.
    let mut link = BusyLink::start(Duration::from_secs(2));
    link.proxy.ctrl.delay_ms.store(80, Ordering::Relaxed);
    link.request_pages();
    let mut ids = Vec::new();
    let slow_until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < slow_until {
        link.ping();
        link.read_pages(&mut ids, Duration::from_millis(100));
    }
    assert!((ids.len() as u64) < PAGES, "the link must be slow");

    link.proxy.ctrl.delay_ms.store(0, Ordering::Relaxed);
    link.read_pages(&mut ids, Duration::from_secs(15));
    assert_eq!(ids, page_ids(PAGES), "each page must arrive one time and in order");
}

#[test]
fn a_long_history_has_no_message_above_the_silence_limit_of_a_slow_link() {
    let mut link = BusyLink::start(Duration::from_secs(60));
    let subscription = SetSubscription {
        visible_panels: vec![PanelRef {
            node_id: "node-a".into(),
            panel_id: "pa-1".into(),
        }],
        cursors: Vec::new(),
    };
    send_payload(&mut link.viewer, EnvelopePayload::SetSubscription(subscription));

    let (mut received, mut largest) = (Vec::new(), 0);
    let expected = link.lines.len();
    let complete = recv_until(&mut link.viewer, Duration::from_secs(20), |payload| {
        let message = SyncEnvelope {
            payload: Some(payload.clone()),
        };
        largest = largest.max(encode_envelope(&message).expect("encode").len());
        if let EnvelopePayload::LineLogBatch(batch) = payload {
            assert_eq!(batch.start_line_no, received.len() as u64, "no line may be missing");
            received.extend(batch.lines.iter().cloned());
        }
        received.len() >= expected
    });
    assert!(complete.is_some(), "{} of {expected} lines arrived", received.len());
    assert!(received == link.lines, "each line must arrive one time and in order");
    println!("the largest message: {largest} bytes, limit {SILENCE_LIMIT_BYTES}");
    // A quarter of the limit stays free for packet headers and lost packets.
    assert!(
        largest * 4 < SILENCE_LIMIT_BYTES * 3,
        "a message of {largest} bytes takes too long on a link of 24 kbit/s"
    );
}

#[test]
fn a_silent_client_ends_after_the_silence_limit_while_output_waits() {
    let silence = Duration::from_secs(2);
    let mut link = BusyLink::start(silence);
    link.stall_until_full();
    // The last ping of `stall_until_full` was the last byte of this client.
    assert_ends_by_silence(&link.hub, "dev-v", link.before_last_ping, silence);
}

#[test]
fn a_frame_that_arrives_slowly_keeps_the_session() {
    let silence = Duration::from_secs(2);
    let mut upload = SlowUpload::start(silence);
    let started = Instant::now();
    upload.send_pieces(usize::MAX);
    assert!(
        lines_are_stored(&mut upload.node, Duration::from_secs(20)),
        "the frame must arrive complete in the same session"
    );
    assert!(
        started.elapsed() > 2 * silence,
        "the frame must take longer than the limit"
    );
}

#[test]
fn a_client_that_stops_in_a_frame_ends_after_the_silence_limit() {
    let silence = Duration::from_secs(2);
    let upload = SlowUpload::start(silence);
    let before_last_piece = upload.send_pieces(10);
    assert_ends_by_silence(&upload.hub, "dev-a", before_last_piece, silence);
}
