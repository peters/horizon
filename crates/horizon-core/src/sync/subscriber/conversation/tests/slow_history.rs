//! An older page on a link that needs more time than one request timeout.

use std::time::{Duration, Instant};

use horizon_conversation::{Block, BlockBody, BlockId, Inline, InlineStyle, Node};
use horizon_sync_protocol::{
    ConversationHistoryPage, conversation_full_chunks_from_document, conversation_history_page_chunks_from_blocks,
};

use super::{ConversationSubState, conversation_caps, history_ready_state, history_requests, make_older_page};

const NODE: &str = "node-home";
const PANEL: &str = "pa-1";

/// One panel and the times in seconds since its first request.
struct Away {
    t0: Instant,
    st: ConversationSubState,
}

impl Away {
    fn new() -> Self {
        let t0 = Instant::now();
        Self {
            t0,
            st: history_ready_state(t0),
        }
    }

    fn at(&self, secs: u64) -> Instant {
        self.t0 + Duration::from_secs(secs)
    }

    fn ask(&mut self, secs: u64) -> bool {
        self.st.request_older_page(NODE, PANEL, self.at(secs))
    }

    /// The identifier of the request that goes out at `secs`, if any.
    fn sent(&mut self, secs: u64) -> Option<u64> {
        let now = self.at(secs);
        let mut requests = history_requests(&self.st.take_outbound(now));
        assert!(requests.len() <= 1, "one request at a time");
        requests.pop().map(|request| request.request_id)
    }

    fn receive(&mut self, part: ConversationHistoryPage, secs: u64) {
        let now = self.at(secs);
        self.st.apply_history_page(part, now);
    }

    fn receive_page(&mut self, request_id: u64, secs: u64) {
        self.receive(make_older_page(request_id, 10, 50_000, 49_000, true), secs);
    }

    fn page_is_loaded(&self) -> bool {
        self.st
            .snapshot(NODE, PANEL)
            .is_some_and(|snap| snap.history_document.is_some())
    }

    /// The seconds from now until the next request goes out.
    fn wait(&self, secs: u64) -> u64 {
        self.st.next_resync_wait(self.at(secs)).expect("a wait").as_secs()
    }
}

fn page_in_parts(request_id: u64) -> Vec<ConversationHistoryPage> {
    let blocks: Vec<Block> = (0..12_u64)
        .map(|idx| Block {
            id: BlockId::new(49_000 + idx),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: "older ".repeat(20_000),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        })
        .collect();
    let parts =
        conversation_history_page_chunks_from_blocks(NODE, PANEL, 0, request_id, 10, 50_000, &blocks, true, 500, 100)
            .expect("page parts");
    assert_eq!(parts.len(), 3);
    parts
}

#[test]
fn sync_page_whose_parts_still_arrive_is_not_requested_again() {
    let mut away = Away::new();
    assert!(away.ask(0));
    let request = away.sent(0).expect("page request");
    for (part, secs) in page_in_parts(request).into_iter().zip([14, 28, 42]) {
        assert_eq!(away.sent(secs), None, "no new request at {secs} s");
        assert!(!away.ask(secs));
        away.receive(part, secs);
    }
    assert!(away.page_is_loaded());
}

/// A new full document in the middle of the page does not start the page again.
#[test]
fn sync_new_document_does_not_repeat_a_page_whose_parts_arrive() {
    let mut away = Away::new();
    assert!(away.ask(0));
    let mut parts = page_in_parts(away.sent(0).expect("page request")).into_iter();
    away.receive(parts.next().expect("first part"), 14);
    let mut full = conversation_full_chunks_from_document(NODE, PANEL, 0, 10, &super::make_history_doc(2, 50_000))
        .expect("full")
        .pop()
        .expect("one part");
    (full.has_more_above, full.unloaded_older_rows) = (true, 40_000);
    let now = away.at(15);
    away.st.apply_full(full, now);
    assert_eq!(away.sent(15), None);
    for part in parts {
        away.receive(part, 16);
    }
    assert!(away.page_is_loaded());
}

/// The answer comes after the 15 seconds, but before the retry wait ends.
#[test]
fn sync_late_page_still_counts_until_the_next_request() {
    let mut away = Away::new();
    assert!(away.ask(0));
    let request = away.sent(0).expect("page request");
    assert_eq!(away.sent(15), None);
    assert!(!away.ask(15));
    away.receive_page(request, 15);
    assert!(away.page_is_loaded());
}

#[test]
fn sync_part_of_an_old_request_does_not_change_the_new_page() {
    let mut away = Away::new();
    assert!(away.ask(0));
    let old = away.sent(0).expect("first request");
    let mut old_parts = page_in_parts(old).into_iter();
    away.receive(old_parts.next().expect("first part"), 1);
    let new = away.sent(17).expect("second request");
    assert_ne!(new, old);
    let mut new_parts = page_in_parts(new).into_iter();
    away.receive(new_parts.next().expect("first part"), 18);
    let wait = away.wait(18);
    for part in old_parts {
        away.receive(part, 18);
    }
    assert_eq!(away.wait(18), wait, "an old part does not move the time limit");
    assert!(!away.page_is_loaded());
    for part in new_parts {
        away.receive(part, 19);
    }
    assert!(away.page_is_loaded());
}

/// The answer time is 15, 30 and then 60 seconds. The retry wait doubles from 1 to 30 seconds.
#[test]
fn sync_request_without_an_answer_ends_after_a_bounded_time() {
    let mut away = Away::new();
    assert!(away.ask(0));
    let mut now = 0;
    for expected in [15 + 1, 30 + 2, 60 + 4, 60 + 8, 60 + 16, 60 + 30, 60 + 30] {
        assert!(away.sent(now).is_some(), "a request at {now} s");
        assert_eq!(away.wait(now), expected);
        assert_eq!(away.sent(now + expected - 1), None);
        now += expected;
    }
    // An answer that stops after a part gets one more wait of the same length.
    let request = away.sent(now).expect("request");
    let part = page_in_parts(request).swap_remove(0);
    away.receive(part.clone(), now + 80);
    assert_eq!(away.wait(now + 80), 60 + 30);
    // The same part again is an error, so it cannot hold the request.
    away.receive(part, now + 81);
    assert_eq!(away.wait(now + 81), 30);
}

/// Each answer needs 25 seconds. The first page shows this, and the next ones need one request.
#[test]
fn sync_steady_slow_answer_loads_each_next_page_with_one_request() {
    let mut away = Away::new();
    let (mut now, mut before_line) = (0, 50_000);
    let mut requests_per_page = Vec::new();
    for _ in 0..4 {
        assert!(away.ask(now));
        let (mut requests, mut on_the_way) = (0, None);
        loop {
            if let Some(request) = away.sent(now) {
                requests += 1;
                on_the_way = Some((now + 25, request));
            }
            if let Some((_, request)) = on_the_way.filter(|(due, _)| *due == now) {
                away.receive(make_older_page(request, 10, before_line, before_line - 500, true), now);
                break;
            }
            now += 1;
            assert!(now < 600, "no page after {requests} requests");
        }
        before_line -= 500;
        requests_per_page.push(requests);
    }
    assert_eq!(requests_per_page, [2, 1, 1, 1]);

    // A new connection starts with the short time again.
    away.st.disconnected();
    let mut caps = conversation_caps();
    caps.push(horizon_sync_protocol::CAPABILITY_CONVERSATION_HISTORY_V1.to_owned());
    away.st.connected(true, &caps, false);
    let _ = away.sent(now);
    assert!(away.ask(now));
    assert!(away.sent(now).is_some());
    assert_eq!(away.wait(now), 15 + 1);
}
