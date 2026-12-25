use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use horizon_sync_protocol::{
    ClientInput, ClientInputPayload, InputOutcome, MAX_PENDING_INPUTS_PER_DEVICE, is_input_expired,
};

use super::{
    InputKind, PubResult, SharedSub, StagedInput, SubscriberMem, SyncError, SyncInputRecord, SyncSubscriber,
    expire_records, now_ms, prepare_input, record_from_input,
};

/// Local result of one classified write. Only the subscriber can confirm delivery.
pub enum SyncInputDispatch {
    /// Local terminal or an input sink without delivery tracking.
    Untracked,
    /// The mirror did not queue any part of the write.
    Refused,
    /// All chunks entered the same outbox in one operation.
    Tracked(SyncInputReceipt),
}

/// A handle to one batch. It contains neither the input bytes nor a reference to the subscriber.
/// The default handle belongs to no batch, so its result is unknown.
#[derive(Clone, Default)]
pub struct SyncInputReceipt {
    pub(super) generation: Arc<()>,
    pub(super) sequences: Range<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncInputDelivery {
    Pending,
    Delivered,
    /// At least one chunk failed. Other chunks may have reached the terminal.
    Failed,
    /// The original outbox or a matching result is unavailable.
    Unknown,
}

pub(super) fn enqueue_mem_raw_chunks(
    sh: &SharedSub,
    dst: (&str, &str),
    bytes: &[u8],
    ttl: u32,
    kind: InputKind,
) -> PubResult<SyncInputDispatch> {
    enqueue_marked_chunks(sh, dst, bytes, ttl, |input| {
        input.direct_terminal_input = kind == InputKind::DirectTerminal;
    })
}

/// `mark` sets what each of these inputs says beside its bytes.
pub(super) fn enqueue_marked_chunks(
    sh: &SharedSub,
    dst: (&str, &str),
    bytes: &[u8],
    ttl: u32,
    mark: impl Fn(&mut ClientInput),
) -> PubResult<SyncInputDispatch> {
    if bytes.is_empty() {
        return Ok(SyncInputDispatch::Untracked);
    }
    let chunks = bytes.chunks(horizon_sync_protocol::MAX_RAW_INPUT_BYTES);
    let now = now_ms();
    let mut m = sh.lock();
    expire_records(&mut m.outbox.2, now);
    let pending = m.outbox.2.iter().filter(|r| r.outcome.is_none()).count();
    if pending.saturating_add(chunks.len()) > MAX_PENDING_INPUTS_PER_DEVICE {
        m.outbox.3 = Some(SyncError::OutboxFull.to_string());
        return Err(SyncError::OutboxFull);
    }
    let base_seq = m.outbox.0.max(1);
    let eff_role = m.granted_role.unwrap_or(sh.0.1);
    let mut prepared = Vec::with_capacity(chunks.len());
    for (idx, chunk) in chunks.enumerate() {
        let seq = base_seq.saturating_add(idx as u64);
        let payload = ClientInputPayload::RawBytes(chunk.to_vec());
        let mut clean = prepare_input((&sh.0.0, eff_role, seq, ttl, now), dst, payload)
            .inspect_err(|e| m.outbox.3 = Some(e.to_string()))?;
        mark(&mut clean);
        prepared.push(clean);
    }
    let next_seq = base_seq.saturating_add(prepared.len() as u64);
    (m.outbox.0, m.outbox.3, m.dirty.1) = (next_seq, None, true);
    let queued_ttl = prepared[0].ttl_ms;
    m.input_latency
        .record_typing_queued((dst.0.into(), dst.1.into()), base_seq, queued_ttl, Instant::now());
    for clean in prepared {
        m.outbox.2.push(record_from_input(&clean));
        m.outbox.1.push_back(StagedInput::new(clean, None));
    }
    let receipt = SyncInputReceipt {
        generation: Arc::clone(&m.input_generation),
        sequences: base_seq..next_seq,
    };
    sh.mark_input_pending();
    sh.wake(m);
    Ok(SyncInputDispatch::Tracked(receipt))
}

impl SyncInputReceipt {
    /// The records of this write, in the order of its chunks. `None` when a record is gone or belongs to another
    /// write.
    pub(super) fn records<'a>(
        &self,
        mem: &'a SubscriberMem,
        device: &str,
        dst: (&str, &str),
    ) -> Option<&'a [SyncInputRecord]> {
        if !Arc::ptr_eq(&self.generation, &mem.input_generation) || self.sequences.is_empty() {
            return None;
        }
        let records = &mem.outbox.2;
        let first = records.partition_point(|record| record.input_seq < self.sequences.start);
        let count = usize::try_from(self.sequences.end - self.sequences.start).ok()?;
        let records = records.get(first..first.checked_add(count)?)?;
        let own = records.iter().zip(self.sequences.clone()).all(|(record, seq)| {
            record.input_seq == seq
                && record.device_id == device
                && (record.target_node_id.as_str(), record.target_panel_id.as_str()) == dst
        });
        own.then_some(records)
    }
}

impl SyncSubscriber {
    /// Check only the original records. An acknowledgement from the hub is insufficient
    /// and a timeout cannot tell the caller whether a delayed key was applied.
    #[must_use]
    pub fn input_delivery(&self, receipt: &SyncInputReceipt, node: &str, panel: &str) -> SyncInputDelivery {
        use SyncInputDelivery::{Delivered, Failed, Pending, Unknown};

        let mem = self.0.lock();
        let Some(records) = receipt.records(&mem, &self.0.0.0, (node, panel)) else {
            return Unknown;
        };
        let now = now_ms();
        let mut status = Delivered;
        for record in records {
            match record.outcome {
                Some(InputOutcome::Delivered) => {}
                Some(InputOutcome::Unspecified) => return Unknown,
                Some(_) => return Failed,
                None if is_input_expired(record.created_at_ms, record.ttl_ms, now) => return Unknown,
                None => status = Pending,
            }
        }
        status
    }

    /// True while an input for this panel has no result and can still reach its terminal.
    #[must_use]
    pub fn input_on_its_way(&self, node: &str, panel: &str) -> bool {
        let now = now_ms();
        self.0.lock().outbox.2.iter().any(|record| {
            record.outcome.is_none()
                && record.target_node_id == node
                && record.target_panel_id == panel
                && !is_input_expired(record.created_at_ms, record.ttl_ms, now)
        })
    }

    /// The reason of the home when it refused every chunk of this write. A refused chunk never reaches the
    /// terminal, so the caller can give the text back. A partial or unknown result gives `None`.
    #[must_use]
    pub fn input_refusal(&self, receipt: &SyncInputReceipt, node: &str, panel: &str) -> Option<String> {
        let mem = self.0.lock();
        let records = receipt.records(&mem, &self.0.0.0, (node, panel))?;
        let refused = records
            .iter()
            .all(|record| record.outcome == Some(InputOutcome::Refused));
        refused.then(|| records[0].detail.clone())
    }
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{DeviceRole, MAX_PENDING_INPUTS_PER_DEVICE, MAX_RAW_INPUT_BYTES, RetentionPolicy};

    use super::super::{SharedSub, SubscriberMem};
    use super::SyncInputDelivery::{Delivered, Failed, Pending, Unknown};
    use super::{Arc, InputOutcome, SyncInputDispatch, SyncInputReceipt, SyncSubscriber};
    use crate::Terminal;

    fn attached() -> (SyncSubscriber, Terminal) {
        let policy = ("away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let subscriber = SyncSubscriber(Arc::new(SharedSub::new(policy, SubscriberMem::default())), None);
        let (terminal, handle) = Terminal::spawn_synced_mirror(6, 40, 100);
        subscriber.attach_mirror("home", "panel", &handle);
        (subscriber, terminal)
    }

    fn send(terminal: &Terminal, bytes: &[u8]) -> SyncInputReceipt {
        let SyncInputDispatch::Tracked(receipt) = terminal.write_input_with_receipt(bytes) else {
            panic!("attached mirror must queue the classified input");
        };
        receipt
    }

    #[test]
    fn wait_for_every_chunk_and_keep_enter_and_direct_input_separate() {
        let (sub, terminal) = attached();
        let text = send(&terminal, &vec![b'a'; MAX_RAW_INPUT_BYTES + 1]);
        terminal.write_terminal_input(b"x");
        let enter = send(&terminal, b"\r");
        assert_eq!(text.sequences, 1..3);
        assert_eq!(enter.sequences, 4..5);
        let status = |r| sub.input_delivery(r, "home", "panel");
        assert_eq!(status(&text), Pending);
        {
            let mut mem = sub.0.lock();
            let direct: Vec<_> = mem.outbox.1.iter().map(|s| s.input.direct_terminal_input).collect();
            assert_eq!(direct, [false, false, true, false]);
            for record in &mut mem.outbox.2 {
                record.acked = true;
            }
            mem.outbox.2[1].outcome = Some(InputOutcome::Delivered);
        }
        assert_eq!(status(&text), Pending);
        assert_eq!(status(&enter), Pending);
        sub.0.lock().outbox.2[0].outcome = Some(InputOutcome::Delivered);
        assert_eq!(status(&text), Delivered);
        assert_eq!(status(&enter), Pending);
        sub.0.lock().outbox.2[3].outcome = Some(InputOutcome::Delivered);
        assert_eq!(status(&enter), Delivered);
        assert_eq!(sub.0.lock().outbox.1.len(), 4);
    }

    #[test]
    fn equal_writes_and_failures_are_independent_even_when_a_record_is_pruned() {
        let (sub, terminal) = attached();
        let bytes = vec![b'q'; MAX_RAW_INPUT_BYTES + 1];
        let first = send(&terminal, &bytes);
        let second = send(&terminal, &bytes);
        let status = |r| sub.input_delivery(r, "home", "panel");
        {
            let mut mem = sub.0.lock();
            for record in &mut mem.outbox.2 {
                record.outcome = Some(InputOutcome::Delivered);
            }
            mem.outbox.2[1].outcome = Some(InputOutcome::Refused);
        }
        assert_eq!(status(&first), Failed);
        assert_eq!(status(&second), Delivered);
        sub.0.lock().outbox.2.remove(1);
        assert_eq!(status(&first), Unknown);
        assert_eq!(status(&second), Delivered);
        sub.0.lock().outbox.2.pop();
        assert_eq!(status(&second), Unknown);
    }

    #[test]
    fn a_new_store_or_subscriber_cannot_confirm_an_old_sequence() {
        let (sub, terminal) = attached();
        let (other, second) = attached();
        let receipt = send(&terminal, b"one");
        let second_receipt = send(&second, b"two");
        assert_eq!(receipt.sequences, second_receipt.sequences);
        for subscriber in [&sub, &other] {
            subscriber.0.lock().outbox.2[0].outcome = Some(InputOutcome::Delivered);
        }
        assert_eq!(sub.input_delivery(&receipt, "home", "panel"), Delivered);
        assert_eq!(sub.input_delivery(&receipt, "other", "panel"), Unknown);
        assert_eq!(sub.input_delivery(&receipt, "home", "second"), Unknown);
        assert_eq!(other.input_delivery(&receipt, "home", "panel"), Unknown);
        sub.0.lock().input_generation = Arc::default();
        assert_eq!(sub.input_delivery(&receipt, "home", "panel"), Unknown);
    }

    #[test]
    fn refusal_reason_needs_every_chunk_of_the_same_write() {
        let (sub, terminal) = attached();
        let receipt = send(&terminal, &vec![b'q'; MAX_RAW_INPUT_BYTES + 1]);
        let reason = || sub.input_refusal(&receipt, "home", "panel");
        let refuse = |at: usize| {
            let mut mem = sub.0.lock();
            mem.outbox.2[at].outcome = Some(InputOutcome::Refused);
            mem.outbox.2[at].detail = format!("reason {at}");
        };
        assert_eq!(reason(), None, "no result yet");
        refuse(0);
        assert_eq!(reason(), None, "one part has no result");
        sub.0.lock().outbox.2[1].outcome = Some(InputOutcome::Delivered);
        assert_eq!(reason(), None, "one part is in the terminal");
        refuse(1);
        assert_eq!(reason().as_deref(), Some("reason 0"));
        assert_eq!(sub.input_refusal(&receipt, "other", "panel"), None);
        assert_eq!(sub.input_refusal(&receipt, "home", "second"), None);
        assert_eq!(sub.0.lock().outbox.1.len(), 2, "a refusal sends nothing again");
        let pruned = sub.0.lock().outbox.2.remove(0);
        assert_eq!(reason(), None, "a pruned part is unknown");
        sub.0.lock().outbox.2.insert(0, pruned);
        sub.0.lock().input_generation = Arc::default();
        assert_eq!(reason(), None, "an old outbox proves nothing");
    }

    #[test]
    fn timeout_or_unrecognized_outcome_does_not_confirm_or_repeat_input() {
        let (sub, terminal) = attached();
        let receipt = send(&terminal, b"q");
        let status = || sub.input_delivery(&receipt, "home", "panel");
        {
            let mut mem = sub.0.lock();
            let record = &mut mem.outbox.2[0];
            record.acked = true;
            record.created_at_ms = 1;
        }
        assert_eq!(status(), Unknown);
        sub.0.lock().outbox.2[0].outcome = Some(InputOutcome::Unspecified);
        assert_eq!(status(), Unknown);
        sub.0.lock().outbox.2[0].outcome = Some(InputOutcome::Delivered);
        assert_eq!(status(), Delivered);
        assert_eq!(sub.0.lock().outbox.1.len(), 1);
    }

    #[test]
    fn refusal_does_not_queue_a_prefix_or_allocate_a_sequence() {
        let (sub, terminal) = attached();
        let oversized = vec![b'o'; MAX_RAW_INPUT_BYTES * MAX_PENDING_INPUTS_PER_DEVICE + 1];
        assert!(matches!(
            terminal.write_input_with_receipt(&oversized),
            SyncInputDispatch::Refused
        ));
        {
            let mem = sub.0.lock();
            assert_eq!((mem.outbox.1.len(), mem.outbox.2.len()), (0, 0));
        }
        assert_eq!(send(&terminal, b"ok").sequences, 1..2);
        let (unattached, _) = Terminal::spawn_synced_mirror(6, 40, 100);
        assert!(matches!(
            unattached.write_input_with_receipt(b"x"),
            SyncInputDispatch::Refused
        ));
    }
}
