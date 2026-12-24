//! A terminal starts a new epoch with a long history. The live screen goes out at once and the
//! lines at the next flush, so the time that a client needs for its answer decides what the hub
//! knows at the flush.

use std::collections::VecDeque;

use horizon_hub::DEFAULT_FLUSH_INTERVAL_MS;
use horizon_sync_protocol::{PanelSyncCursor, PanelSyncRequest, Ping};

use super::*;

/// The lines are more than the 256 KiB that the hub keeps, and more than ten times the window.
const LINES: u64 = 2_900;
const LINE_BYTES: usize = 100;
const LINES_IN_A_BATCH: usize = 290;
const WINDOW: u32 = 256;
/// Long, so that the answer of a near client is in the hub before the flush on a busy machine.
const LATE_FLUSH: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(600);

struct Client {
    ws: WebSocket<TcpStream>,
    mirror: PanelMirrorState,
    answer_after: Duration,
    asked: Option<(u64, u64)>,
    answers: VecDeque<(Instant, PanelSyncCursor)>,
}

impl Client {
    /// Reads until the client has the last line of the epoch and nothing came for `quiet`.
    /// The result has the number of each line of the epoch, in the order of arrival.
    fn read_epoch(&mut self, epoch: u64, tail: u64, quiet: Duration) -> Vec<u64> {
        let mut numbers = Vec::new();
        let (begin, mut last_message) = (Instant::now(), Instant::now());
        while (self.mirror.epoch(), self.mirror.tail_line_no()) != (epoch, tail) || last_message.elapsed() < quiet {
            assert!(begin.elapsed() < Duration::from_secs(15), "the lines did not come");
            self.send_due_answers();
            let message = recv_until(&mut self.ws, Duration::from_millis(5), |payload| {
                matches!(
                    payload,
                    EnvelopePayload::LineLogBatch(_) | EnvelopePayload::ScreenSnapshot(_)
                )
            });
            match message {
                Some(EnvelopePayload::LineLogBatch(batch)) => {
                    if batch.epoch == epoch {
                        numbers.extend((batch.start_line_no..).take(batch.lines.len()));
                    }
                    let _ = self.mirror.apply_line_log_batch(&batch);
                }
                Some(EnvelopePayload::ScreenSnapshot(screen)) => {
                    let _ = self.mirror.apply_screen_snapshot(&screen);
                }
                _ => continue,
            }
            last_message = Instant::now();
            self.plan_answer();
        }
        numbers
    }

    /// An away device asks one time from each position, and with its window when it has no line.
    fn plan_answer(&mut self) {
        let Some(mut cursor) = self.mirror.needs_catch_up() else {
            self.asked = None;
            return;
        };
        if cursor.acked_line_no == 0 {
            cursor.max_catchup_lines = WINDOW;
        }
        let position = (cursor.epoch, cursor.acked_line_no);
        if self.asked.replace(position) != Some(position) {
            self.answers.push_back((Instant::now() + self.answer_after, cursor));
        }
    }

    fn send_due_answers(&mut self) {
        while self.answers.front().is_some_and(|(due, _)| *due <= Instant::now()) {
            let cursors = self.answers.pop_front().map(|(_, cursor)| cursor).into_iter().collect();
            send_payload(
                &mut self.ws,
                EnvelopePayload::PanelSyncRequest(PanelSyncRequest { cursors }),
            );
        }
    }
}

/// The home sends the complete history of an epoch and then its screen.
fn send_epoch(node: &mut WebSocket<TcpStream>, epoch: u64, lines: u64) {
    for start in (0..lines).step_by(LINES_IN_A_BATCH) {
        let end = lines.min(start + LINES_IN_A_BATCH as u64);
        let batch = LineLogBatch {
            node_id: "node-a".into(),
            panel_id: "pa-1".into(),
            epoch,
            base_line_no: 0,
            start_line_no: start,
            lines: (start..end).map(|number| format!("{number:0LINE_BYTES$}")).collect(),
        };
        send_payload(node, EnvelopePayload::LineLogBatch(batch));
    }
    let screen = ScreenSnapshot {
        tail_line_no: lines,
        ..sample_screen("node-a", "pa-1", epoch, 1, "$")
    };
    send_payload(node, EnvelopePayload::ScreenSnapshot(screen));
}

/// The numbers of the lines that a client gets from a new epoch.
fn lines_of_a_new_epoch(flush: Duration, answer_after: Duration) -> Vec<u64> {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = fast_hub_config(tmp.path().join("hub.sqlite"));
    cfg.silence_timeout = Duration::from_secs(30);
    cfg.retention = RetentionPolicy::default();
    cfg.flush_interval = flush;
    let hub = start_hub(&cfg).expect("hub");
    let (tok_a, _, tok_v) = issue_trio(&hub);
    let (mut node, _) = connect_peer(hub.local_addr(), &tok_a, "dev-a", DeviceRole::Full, "node-a");
    send_payload(
        &mut node,
        EnvelopePayload::NodePublish(sample_publish("node-a", "ws-a", &["pa-1"], 1)),
    );
    let (mut ws, _) = connect_peer(hub.local_addr(), &tok_v, "dev-v", DeviceRole::Full, "");
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(5)))
        .expect("read timeout");
    let subscription = SetSubscription {
        visible_panels: vec![PanelRef {
            node_id: "node-a".into(),
            panel_id: "pa-1".into(),
        }],
        cursors: vec![PanelSyncCursor {
            node_id: "node-a".into(),
            panel_id: "pa-1".into(),
            max_catchup_lines: WINDOW,
            ..Default::default()
        }],
    };
    send_payload(&mut ws, EnvelopePayload::SetSubscription(subscription));
    let ping = Ping {
        seq: 7,
        ..Default::default()
    };
    send_payload(&mut ws, EnvelopePayload::Ping(ping));
    let is_pong = |payload: &EnvelopePayload| matches!(payload, EnvelopePayload::Pong(_));
    recv_until(&mut ws, Duration::from_secs(10), is_pong).expect("the hub has the subscription");

    let mut client = Client {
        ws,
        mirror: PanelMirrorState::with_retention("node-a", "pa-1", RetentionPolicy::default()),
        answer_after,
        asked: None,
        answers: VecDeque::new(),
    };
    // The lines come at a flush. The next flush is then one full interval away.
    send_epoch(&mut node, 1, 100);
    client.read_epoch(1, 100, Duration::ZERO);
    client.answers.clear();
    send_epoch(&mut node, 2, LINES);
    client.read_epoch(2, LINES, QUIET)
}

fn assert_only_the_window(numbers: &[u64]) {
    let window: Vec<u64> = (LINES - u64::from(WINDOW)..LINES).collect();
    assert!(
        numbers == window,
        "{} lines came, from {:?}",
        numbers.len(),
        numbers.first()
    );
}

#[test]
fn a_new_epoch_sends_only_the_window_to_a_client_that_answers_at_once() {
    assert_only_the_window(&lines_of_a_new_epoch(LATE_FLUSH, Duration::ZERO));
}

#[test]
fn a_new_epoch_sends_only_the_window_to_a_client_that_answers_after_50_ms() {
    assert_only_the_window(&lines_of_a_new_epoch(LATE_FLUSH, Duration::from_millis(50)));
}

/// This answer comes after the flush, when the lines are on their way.
#[test]
fn a_new_epoch_sends_no_line_twice_to_a_client_that_answers_after_200_ms() {
    let flush = Duration::from_millis(DEFAULT_FLUSH_INTERVAL_MS);
    let numbers = lines_of_a_new_epoch(flush, Duration::from_millis(200));
    println!("{} lines", numbers.len());
    assert!(
        numbers.is_sorted_by(|before, after| before < after),
        "a line came two times"
    );
}
