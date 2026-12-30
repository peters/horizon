use std::collections::HashMap;

use horizon_sync_protocol::{
    ConversationBlock, ConversationBlockKind, ConversationDelta, ConversationFallback, ConversationFallbackReason,
    ConversationFull, ConversationInline, ConversationNode, ConversationNodeKind, EnvelopePayload,
};

use super::*;

fn mk_key(panel: &str) -> PanelKey {
    ("node-1".into(), panel.into())
}

fn mk_full(panel: &str, rev: u64, text: &str) -> ConversationFull {
    ConversationFull {
        node_id: "node-1".into(),
        panel_id: panel.into(),
        subscriber_id: 0,
        revision: rev,
        chunk_index: 0,
        chunk_count: 1,
        has_conversation_form: true,
        blocks: vec![ConversationBlock {
            id: 1,
            kind: ConversationBlockKind::Agent as i32,
            nodes: vec![ConversationNode {
                kind: ConversationNodeKind::Paragraph as i32,
                inlines: vec![ConversationInline {
                    text: text.into(),
                    style_bits: 0,
                    link: None,
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
        status: None,
        stream_epoch: 1,
        agent_sent_files: Vec::new(),
        ..Default::default()
    }
}

fn mk_delta(panel: &str, base: u64, rev: u64) -> ConversationDelta {
    ConversationDelta {
        node_id: "node-1".into(),
        panel_id: panel.into(),
        subscriber_id: 0,
        base_revision: base,
        revision: rev,
        removed_block_ids: Vec::new(),
        upsert_blocks: Vec::new(),
        status: None,
        stream_epoch: 1,
        agent_sent_files: None,
        ..Default::default()
    }
}

/// A delta that stores one block. The size of the text is the size of the delta, nearly.
fn mk_block_delta(panel: &str, base: u64, rev: u64, block: u64, text: &str) -> ConversationDelta {
    let mut upsert_blocks = mk_full(panel, rev, text).blocks;
    upsert_blocks[0].id = block;
    ConversationDelta {
        upsert_blocks,
        ..mk_delta(panel, base, rev)
    }
}

fn mk_fallback(panel: &str, reason: ConversationFallbackReason) -> ConversationFallback {
    ConversationFallback {
        node_id: "node-1".into(),
        panel_id: panel.into(),
        subscriber_id: 0,
        reason: reason as i32,
        stream_epoch: 0,
        approval_open: false,
        start_page: false,
    }
}

#[test]
fn noisy_panel_overflow_preserves_idle_panel_delta_and_panel_closed() {
    let mut q = ConversationOutboundQueue::default();
    let key_a = mk_key("panel-a");
    let key_b = mk_key("panel-b");
    let key_c = mk_key("panel-c");

    q.enqueue_fallback(
        key_a.clone(),
        mk_fallback("panel-a", ConversationFallbackReason::PanelClosed),
        true,
    );
    assert!(!q.enqueue_delta(&key_c, mk_delta("panel-c", 1, 2)));

    for rev in 1..=60u64 {
        assert!(!q.enqueue_delta(&key_b, mk_delta("panel-b", rev, rev + 1)));
    }
    assert_eq!(q.total_frames(), 1 + MAX_CONVERSATION_DELTAS_PER_PANEL);
    // Changes 62 to 70 are lost, so the next ones do not follow.
    let mut resync_triggers = 0usize;
    for rev in 70..=130u64 {
        if q.enqueue_delta(&key_b, mk_delta("panel-b", rev, rev + 1)) {
            resync_triggers += 1;
            q.mark_resync_sent(&key_b);
        }
    }
    assert_eq!(resync_triggers, 1, "noisy panel must trigger exactly one resync");
    assert!(q.is_needs_resync(&key_b));
    assert!(q.total_frames() <= MAX_CONVERSATION_OUTBOUND_FRAMES_PER_SESSION);
    assert!(q.total_bytes() <= MAX_CONVERSATION_OUTBOUND_BYTES_PER_SESSION);

    let mut out = Vec::new();
    q.drain_outbound(64, &mut out);
    assert!(out.iter().any(|e| matches!(
        &e.payload,
        Some(EnvelopePayload::ConversationFallback(f))
            if f.panel_id == "panel-a" && f.reason == ConversationFallbackReason::PanelClosed as i32
    )));
    assert!(out.iter().any(|e| matches!(
        &e.payload,
        Some(EnvelopePayload::ConversationDelta(d))
            if d.panel_id == "panel-c" && d.base_revision == 1 && d.revision == 2
    )));
}

#[test]
fn full_replaces_older_full_and_deltas_and_fallback_replaces_everything() {
    let mut q = ConversationOutboundQueue::default();
    let key = mk_key("panel-1");

    assert!(!q.enqueue_full(&key, mk_full("panel-1", 1, "first")));
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 1, 2)));
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 2, 3)));
    assert_eq!(q.total_frames(), 3);

    // Newer full replaces older full + deltas.
    assert!(!q.enqueue_full(&key, mk_full("panel-1", 10, "tenth")));
    assert_eq!(q.total_frames(), 1);

    // Fallback replaces the full and frees its frames/bytes.
    q.enqueue_fallback(
        key.clone(),
        mk_fallback("panel-1", ConversationFallbackReason::AlternateScreen),
        true,
    );
    assert_eq!(q.total_frames(), 0);
    assert_eq!(q.total_bytes(), 0);

    let mut out = Vec::new();
    q.drain_outbound(8, &mut out);
    assert_eq!(out.len(), 1);
    assert!(matches!(
        &out[0].payload,
        Some(EnvelopePayload::ConversationFallback(f))
            if f.reason == ConversationFallbackReason::AlternateScreen as i32
    ));
}

#[test]
fn outbound_never_compares_revisions_across_stream_epochs() {
    let mut q = ConversationOutboundQueue::default();
    let key = mk_key("panel-1");

    let mut full_e1 = mk_full("panel-1", 5, "epoch 1");
    full_e1.stream_epoch = 100;
    assert!(!q.enqueue_full(&key, full_e1));

    // Delta with matching base_revision (5) but DIFFERENT stream_epoch (200) must trigger NeedsResync.
    let mut cross_epoch_delta = mk_delta("panel-1", 5, 6);
    cross_epoch_delta.stream_epoch = 200;
    assert!(q.enqueue_delta(&key, cross_epoch_delta));
    assert!(q.is_needs_resync(&key));

    // Fresh full of epoch 200 clears NeedsResync and starts a new chain.
    let mut full_e2 = mk_full("panel-1", 1, "epoch 2");
    full_e2.stream_epoch = 200;
    assert!(!q.enqueue_full(&key, full_e2));
    assert!(!q.is_needs_resync(&key));

    // Multi-chunk continuation with mismatched stream_epoch must also trigger NeedsResync.
    let mut c0 = mk_full("panel-1", 2, "chunk 0");
    c0.stream_epoch = 300;
    c0.chunk_count = 2;
    c0.chunk_index = 0;
    assert!(!q.enqueue_full(&key, c0));

    let mut c1_wrong_epoch = mk_full("panel-1", 2, "chunk 1");
    c1_wrong_epoch.stream_epoch = 301;
    c1_wrong_epoch.chunk_count = 2;
    c1_wrong_epoch.chunk_index = 1;
    assert!(q.enqueue_full(&key, c1_wrong_epoch));
    assert!(q.is_needs_resync(&key));
}

/// Deterministic PRNG (xorshift64*) for reproducible property tests.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn gen_range(&mut self, upper: usize) -> usize {
        usize::try_from(self.next_u64() % (upper as u64)).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelModel {
    Doc(u64),
    Fallback(i32),
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReceiverModel {
    Empty,
    Doc(u64),
    Fallback(i32),
    Closed,
    GapDetected,
}

/// Returns how many of the frames were joined from two deltas or more.
fn apply_drained_frames(out: Vec<SyncEnvelope>, receiver: &mut HashMap<PanelKey, ReceiverModel>) -> usize {
    let mut joined = 0;
    for env in out {
        match env.payload {
            Some(EnvelopePayload::ConversationFull(f)) => {
                receiver.insert((f.node_id, f.panel_id), ReceiverModel::Doc(f.revision));
            }
            Some(EnvelopePayload::ConversationDelta(d)) => {
                joined += usize::from(d.revision > d.base_revision + 1);
                let k = (d.node_id, d.panel_id);
                let next = match receiver.get(&k).copied() {
                    Some(ReceiverModel::Doc(r)) if r == d.base_revision => ReceiverModel::Doc(d.revision),
                    _ => ReceiverModel::GapDetected,
                };
                receiver.insert(k, next);
            }
            Some(EnvelopePayload::ConversationFallback(fb)) => {
                let k = (fb.node_id, fb.panel_id);
                let next = if fb.reason == ConversationFallbackReason::PanelClosed as i32 {
                    ReceiverModel::Closed
                } else {
                    ReceiverModel::Fallback(fb.reason)
                };
                receiver.insert(k, next);
            }
            _ => {}
        }
    }
    joined
}

/// The totals of the session are the sum of what each panel holds.
fn assert_totals(q: &ConversationOutboundQueue) {
    let (frames, bytes) = q
        .panels
        .values()
        .map(PanelOutbound::usage)
        .fold((0, 0), |sum, panel| (sum.0 + panel.0, sum.1 + panel.1));
    assert_eq!((q.total_frames(), q.total_bytes()), (frames, bytes));
}

fn flush_resyncs_to_home(
    q: &mut ConversationOutboundQueue,
    subscribed: &HashSet<PanelKey>,
    pending: &mut Vec<PanelKey>,
) {
    if !q.has_resync_headroom() {
        return;
    }
    for k in q.pending_resync_keys() {
        if subscribed.contains(&k) {
            q.mark_resync_sent(&k);
            pending.push(k);
        }
    }
}

fn answer_home_resync(
    q: &mut ConversationOutboundQueue,
    home: &HashMap<PanelKey, PanelModel>,
    subscribed: &HashSet<PanelKey>,
    rk: &PanelKey,
) {
    if !subscribed.contains(rk) {
        return;
    }
    match home.get(rk).copied() {
        Some(PanelModel::Doc(revision)) => {
            let _ = q.enqueue_full(rk, mk_full(&rk.1, revision, "resync"));
        }
        Some(PanelModel::Fallback(reason)) => {
            let r = ConversationFallbackReason::try_from(reason).unwrap_or(ConversationFallbackReason::Unavailable);
            q.enqueue_fallback(rk.clone(), mk_fallback(&rk.1, r), true);
        }
        _ => {}
    }
}

fn assert_final_invariant(
    seed: u64,
    q: &ConversationOutboundQueue,
    panel_names: &[String],
    home: &HashMap<PanelKey, PanelModel>,
    receiver: &HashMap<PanelKey, ReceiverModel>,
) {
    for name in panel_names {
        let k = mk_key(name);
        let h = home.get(&k).copied().expect("home state");
        let r = receiver.get(&k).copied().expect("receiver state");
        assert_ne!(r, ReceiverModel::GapDetected, "seed {seed}, panel {name}: silent gap");
        let matches = match (h, r) {
            (PanelModel::Doc(hr), ReceiverModel::Doc(rr)) => hr == rr,
            (PanelModel::Fallback(hf), ReceiverModel::Fallback(rf)) => hf == rf,
            (PanelModel::Closed, ReceiverModel::Closed) => true,
            _ => q.is_needs_resync(&k),
        };
        assert!(
            matches,
            "seed {seed}, panel {name}: home={h:?}, recv={r:?}, needs_resync={}",
            q.is_needs_resync(&k)
        );
    }
}

fn run_property_seed(seed: u64) -> usize {
    const MAX_DELTAS: usize = 4;
    const MAX_FRAMES: usize = 10;
    const MAX_BYTES: usize = 2_048;
    const MAX_PANELS: usize = 16;

    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut q = ConversationOutboundQueue::with_limits(MAX_DELTAS, MAX_FRAMES, MAX_BYTES, MAX_PANELS);
    let panel_names: Vec<String> = (0..6).map(|i| format!("panel-{i}")).collect();

    let mut home: HashMap<PanelKey, PanelModel> = HashMap::new();
    let mut receiver: HashMap<PanelKey, ReceiverModel> = HashMap::new();
    let mut subscribed: HashSet<PanelKey> = HashSet::new();
    let mut home_pending_resyncs: Vec<PanelKey> = Vec::new();
    let mut next_rev: HashMap<PanelKey, u64> = HashMap::new();
    let mut joined = 0;

    for name in &panel_names {
        let k = mk_key(name);
        subscribed.insert(k.clone());
        next_rev.insert(k.clone(), 1);
        home.insert(k.clone(), PanelModel::Doc(1));
        let _ = q.enqueue_full(&k, mk_full(name, 1, "init"));
        receiver.insert(k, ReceiverModel::Empty);
    }

    for _step in 0..200 {
        assert_totals(&q);
        assert!(q.total_frames() <= MAX_FRAMES, "seed {seed}: frame bound exceeded");
        assert!(q.total_bytes() <= MAX_BYTES, "seed {seed}: byte bound exceeded");
        assert!(q.panel_count() <= MAX_PANELS, "seed {seed}: panel bound exceeded");

        let action = rng.gen_range(10);
        let name = &panel_names[rng.gen_range(panel_names.len())];
        let k = mk_key(name);
        match action {
            0..=4 if subscribed.contains(&k) => {
                if let Some(PanelModel::Doc(cur)) = home.get(&k).copied() {
                    let next = cur + 1;
                    home.insert(k.clone(), PanelModel::Doc(next));
                    next_rev.insert(k.clone(), next);
                    if q.enqueue_delta(&k, mk_delta(name, cur, next)) {
                        flush_resyncs_to_home(&mut q, &subscribed, &mut home_pending_resyncs);
                    }
                }
            }
            5 if subscribed.contains(&k) => {
                let revision = next_rev.get(&k).copied().unwrap_or(0) + 1;
                next_rev.insert(k.clone(), revision);
                home.insert(k.clone(), PanelModel::Doc(revision));
                let _ = q.enqueue_full(&k, mk_full(name, revision, "full"));
            }
            6 if subscribed.contains(&k) => {
                let reason = ConversationFallbackReason::AlternateScreen;
                home.insert(k.clone(), PanelModel::Fallback(reason as i32));
                q.enqueue_fallback(k.clone(), mk_fallback(name, reason), true);
            }
            7 if subscribed.contains(&k) => {
                subscribed.remove(&k);
                home.insert(k.clone(), PanelModel::Closed);
                q.enqueue_fallback(
                    k.clone(),
                    mk_fallback(name, ConversationFallbackReason::PanelClosed),
                    true,
                );
            }
            8 => {
                let mut out = Vec::new();
                q.drain_outbound(1 + rng.gen_range(4), &mut out);
                joined += apply_drained_frames(out, &mut receiver);
                flush_resyncs_to_home(&mut q, &subscribed, &mut home_pending_resyncs);
            }
            _ => {
                if let Some(rk) = home_pending_resyncs.pop() {
                    answer_home_resync(&mut q, &home, &subscribed, &rk);
                }
            }
        }
    }

    for _round in 0..32 {
        let mut out = Vec::new();
        q.drain_outbound(64, &mut out);
        joined += apply_drained_frames(out, &mut receiver);
        flush_resyncs_to_home(&mut q, &subscribed, &mut home_pending_resyncs);
        let to_answer = std::mem::take(&mut home_pending_resyncs);
        if to_answer.is_empty() && !q.has_outbound() {
            break;
        }
        for rk in to_answer {
            answer_home_resync(&mut q, &home, &subscribed, &rk);
        }
    }

    assert!(q.total_frames() <= MAX_FRAMES);
    assert!(q.total_bytes() <= MAX_BYTES);
    assert!(q.panel_count() <= MAX_PANELS);
    assert_final_invariant(seed, &q, &panel_names, &home, &receiver);
    joined
}

#[test]
fn property_random_interleavings_never_lose_state_silently_and_respect_bounds() {
    let joined: usize = (1..=24).map(run_property_seed).sum();
    assert!(joined > 0, "the receivers must get joined deltas");
}

fn mk_chunk(panel: &str, epoch: u64, rev: u64, idx: u32, count: u32, text: &str) -> ConversationFull {
    let mut msg = mk_full(panel, rev, text);
    msg.stream_epoch = epoch;
    msg.chunk_index = idx;
    msg.chunk_count = count;
    msg
}

#[test]
fn full_restart_never_delivers_old_assembly_chunk_after_new_chunk_zero() {
    let key = mk_key("panel-1");

    // 1. Queued old chunks (c0, c1) are dropped when chunk 0 of a new assembly arrives
    //    (same (epoch, rev), lower rev, higher rev, or new epoch).
    for &(new_ep, new_rev, label) in &[
        (100u64, 4u64, "same"),
        (100, 3, "lower"),
        (100, 5, "higher"),
        (200, 1, "new-epoch"),
    ] {
        let mut q = ConversationOutboundQueue::default();
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 0, 3, "old-c0")));
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 1, 3, "old-c1")));
        assert_eq!(q.total_frames(), 2);

        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", new_ep, new_rev, 0, 3, label)));
        assert_eq!(q.total_frames(), 1, "{label}: old queued chunks must be dropped");

        let mut out = Vec::new();
        q.drain_outbound(8, &mut out);
        assert_eq!(out.len(), 1, "{label}: only new chunk 0 may be delivered");
        assert!(matches!(
            &out[0].payload,
            Some(EnvelopePayload::ConversationFull(f))
                if f.stream_epoch == new_ep && f.revision == new_rev && f.chunk_index == 0
        ));
    }

    // 2. Old chunk 0 already drained, new chunk 0 arrives, then late old chunk 1 arrives:
    //    hub must never deliver old chunk 1 after new chunk 0.
    let mut q = ConversationOutboundQueue::default();
    assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 0, 3, "old-c0")));
    let mut out = Vec::new();
    q.drain_outbound(1, &mut out);
    assert_eq!(out.len(), 1);

    assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 5, 0, 3, "new-c0")));
    assert!(
        q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 1, 3, "late-old-c1")),
        "late old chunk 1 must trigger NeedsResync instead of being queued after new chunk 0"
    );
    assert!(q.is_needs_resync(&key));
    out.clear();
    q.drain_outbound(8, &mut out);
    assert!(out.is_empty(), "old chunk 1 must never be delivered after new chunk 0");

    // 3. Old chunk 0 drained, single-chunk new full drained, then late old chunk 1 arrives.
    let mut q = ConversationOutboundQueue::default();
    assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 0, 3, "old-c0")));
    out.clear();
    q.drain_outbound(1, &mut out);
    assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 100, 5, 0, 1, "new-single")));
    out.clear();
    q.drain_outbound(1, &mut out);
    assert_eq!(out.len(), 1);
    assert!(q.enqueue_full(&key, mk_chunk("panel-1", 100, 4, 1, 3, "late-old-c1")));
    assert!(q.is_needs_resync(&key));
    out.clear();
    q.drain_outbound(8, &mut out);
    assert!(out.is_empty());
}

/// What a client gets: the document, then its deltas. Each frame must follow the one before it.
fn drain_in_client_order(q: &mut ConversationOutboundQueue, chunk_count: u32) -> Vec<String> {
    let (mut next_chunk, mut frames) = (None, Vec::new());
    loop {
        let mut out = Vec::new();
        q.drain_outbound(1, &mut out);
        let Some(envelope) = out.pop() else {
            return frames;
        };
        match envelope.payload {
            Some(EnvelopePayload::ConversationFull(chunk)) => {
                assert_eq!(chunk.chunk_index, *next_chunk.get_or_insert(chunk.chunk_index));
                next_chunk = Some(chunk.chunk_index + 1);
                frames.push(format!("chunk {}", chunk.chunk_index));
            }
            Some(EnvelopePayload::ConversationDelta(delta)) => {
                assert!(
                    next_chunk.is_none_or(|next| next == chunk_count),
                    "a delta passed its document"
                );
                frames.push(format!("delta {}", delta.revision));
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

#[test]
fn a_delta_goes_after_the_last_chunk_when_it_comes_between_two_chunks() {
    let key = mk_key("panel-1");
    let mut q = ConversationOutboundQueue::default();
    for index in 0..3 {
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 1, 4, index, 3, "text")));
    }
    let mut out = Vec::new();
    q.drain_outbound(1, &mut out);
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 4, 5)));
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 5, 6)));
    assert_eq!(
        drain_in_client_order(&mut q, 3),
        ["chunk 1", "chunk 2", "delta 5", "delta 6"]
    );
}

#[test]
fn a_delta_without_room_is_joined_with_the_last_waiting_one() {
    let key = mk_key("panel-1");
    let mut q = ConversationOutboundQueue::default();
    for revision in 5..=64 {
        let delta = mk_block_delta(
            "panel-1",
            revision - 1,
            revision,
            revision % 20,
            &format!("text {revision}"),
        );
        assert!(!q.enqueue_delta(&key, delta));
        assert_totals(&q);
    }
    assert_eq!(q.total_frames(), MAX_CONVERSATION_DELTAS_PER_PANEL);

    let mut out = Vec::new();
    q.drain_outbound(64, &mut out);
    let (mut revision, mut blocks) = (4, HashMap::new());
    for envelope in out {
        let Some(EnvelopePayload::ConversationDelta(delta)) = envelope.payload else {
            panic!("only deltas wait");
        };
        assert_eq!(delta.base_revision, revision, "the receiver has the base of each delta");
        revision = delta.revision;
        blocks.extend(delta.upsert_blocks.into_iter().map(|block| (block.id, block)));
    }
    assert_eq!(revision, 64);
    assert_eq!(blocks.len(), 20);
    for last in 45..=64 {
        let expected = mk_block_delta("panel-1", last - 1, last, last % 20, &format!("text {last}"));
        assert_eq!(blocks[&(last % 20)], expected.upsert_blocks[0]);
    }
    assert_eq!((q.total_frames(), q.total_bytes()), (0, 0));
}

#[test]
fn a_full_session_joins_the_delta_of_a_panel_that_waits() {
    let (waits, new) = (mk_key("panel-1"), mk_key("panel-2"));
    let mut q = ConversationOutboundQueue::with_limits(8, 2, usize::MAX, 16);
    for revision in 5..=9 {
        assert!(!q.enqueue_delta(&waits, mk_delta("panel-1", revision - 1, revision)));
    }
    assert_eq!(q.total_frames(), 2);
    assert!(q.enqueue_delta(&new, mk_delta("panel-2", 4, 5)), "no frame is left");
    assert_eq!(drain_in_client_order(&mut q, 0), ["delta 5", "delta 9"]);

    // The same for the bytes. A block that grows takes the room of its earlier text.
    let text = "x".repeat(400);
    let mut q = ConversationOutboundQueue::with_limits(8, 64, 1_024, 16);
    for revision in 5..=9 {
        assert!(!q.enqueue_delta(&waits, mk_block_delta("panel-1", revision - 1, revision, 1, &text)));
        assert_totals(&q);
    }
    assert_eq!(q.total_frames(), 2);
    let two_blocks = mk_block_delta("panel-1", 9, 10, 2, &text);
    assert!(q.enqueue_delta(&waits, two_blocks), "no room for another block");
    assert!(q.is_needs_resync(&waits));
    assert_eq!((q.total_frames(), q.total_bytes()), (0, 0));
}

#[test]
fn a_joined_delta_that_is_too_large_for_a_message_asks_for_a_document() {
    let key = mk_key("panel-1");
    let mut q = ConversationOutboundQueue::default();
    for revision in 5..=11 {
        assert!(!q.enqueue_delta(&key, mk_delta("panel-1", revision - 1, revision)));
    }
    let text = "x".repeat(200 * 1_024);
    assert!(!q.enqueue_delta(&key, mk_block_delta("panel-1", 11, 12, 1, &text)));
    assert!(!q.enqueue_delta(&key, mk_block_delta("panel-1", 12, 13, 2, &text)));
    assert!(!q.is_needs_resync(&key));
    assert!(q.enqueue_delta(&key, mk_block_delta("panel-1", 13, 14, 3, &text)));
    assert!(q.is_needs_resync(&key));
    assert_eq!((q.total_frames(), q.total_bytes()), (0, 0));
}

#[test]
fn a_document_that_began_is_complete_before_the_panel_asks_for_a_new_one() {
    let key = mk_key("panel-1");
    let mut q = ConversationOutboundQueue::default();
    for index in 0..16 {
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 1, 4, index, 16, "text")));
    }
    let mut out = Vec::new();
    q.drain_outbound(2, &mut out);
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 4, 5)));
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 6, 7)), "revision 6 is lost");
    assert!(!q.is_needs_resync(&key), "the client still waits for chunks");
    assert_eq!(q.total_frames(), 14, "the dropped deltas leave the queue");
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 7, 8)));

    let rest: Vec<_> = (2..16).map(|index| format!("chunk {index}")).collect();
    assert_eq!(drain_in_client_order(&mut q, 16), rest);
    assert!(q.is_needs_resync(&key));
    assert_eq!(q.pending_resync_keys(), std::slice::from_ref(&key));
    assert_eq!((q.total_frames(), q.total_bytes()), (0, 0));
    q.mark_resync_sent(&key);
    assert!(q.pending_resync_keys().is_empty(), "one request is sufficient");
}

#[test]
fn each_change_goes_out_after_a_document_that_takes_a_long_time() {
    let key = mk_key("panel-1");
    let mut q = ConversationOutboundQueue::default();
    for index in 0..16 {
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 1, 4, index, 16, "text")));
    }
    let mut out = Vec::new();
    q.drain_outbound(2, &mut out);
    for revision in 5..=16 {
        assert!(!q.enqueue_delta(&key, mk_delta("panel-1", revision - 1, revision)));
        assert_totals(&q);
    }
    let mut expected: Vec<_> = (2..16).map(|index| format!("chunk {index}")).collect();
    expected.extend((5..=11).chain([16]).map(|revision| format!("delta {revision}")));
    assert_eq!(drain_in_client_order(&mut q, 16), expected);
    assert!(!q.is_needs_resync(&key));
}

#[test]
fn a_document_that_did_not_begin_gives_way_to_a_new_one_at_once() {
    let key = mk_key("panel-1");
    let mut q = ConversationOutboundQueue::default();
    for index in 0..16 {
        assert!(!q.enqueue_full(&key, mk_chunk("panel-1", 1, 4, index, 16, "text")));
    }
    assert!(!q.enqueue_delta(&key, mk_delta("panel-1", 4, 5)));
    assert!(q.enqueue_delta(&key, mk_delta("panel-1", 6, 7)), "revision 6 is lost");
    assert_eq!(drain_in_client_order(&mut q, 16), [""; 0]);
}
