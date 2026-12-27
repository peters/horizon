use std::time::{Duration, Instant};

use horizon_sync_protocol::{EnvelopePayload, InputStatus, MAX_PENDING_INPUTS_PER_DEVICE, Ping, Pong, SyncEnvelope};
use uuid::Uuid;

use super::env_of;
use crate::{HubStore, Result, unix_now_ms};

/// One ordered batch per connection. SQLite owns the results across disconnects.
///
/// A result without a receipt goes first. The results that had their receipt before this connection go again, because
/// the device can have lost its copy. They go once, and only while no other result waits.
#[derive(Default)]
pub(super) struct InputStatusDelivery {
    /// The results without a receipt after this sequence wait.
    after: Option<u64>,
    again: Option<Again>,
    receipt: Option<Receipt>,
}

/// The confirmed results after `after`, up to and with `last`.
#[derive(Clone, Copy)]
struct Again {
    after: u64,
    last: u64,
}

struct Receipt {
    ping: Ping,
    sequences: Vec<u64>,
    /// Where a batch of confirmed results began.
    again: Option<Again>,
    sent: Instant,
}

impl InputStatusDelivery {
    /// `last_confirmed` is the newest result that had its receipt before this connection.
    pub(super) fn for_connection(last_confirmed: Option<u64>) -> Self {
        Self {
            after: Some(0),
            again: last_confirmed.map(|last| Again { after: 0, last }),
            receipt: None,
        }
    }

    pub(super) fn offer(&mut self, seq: u64) {
        let after = seq.saturating_sub(1);
        self.after = Some(self.after.map_or(after, |cursor| cursor.min(after)));
    }

    pub(super) fn collect(
        &mut self,
        store: &HubStore,
        device_id: &str,
        control_space: usize,
        timeout: Duration,
        out: &mut Vec<SyncEnvelope>,
    ) -> Result {
        if let Some(receipt) = &self.receipt {
            if receipt.sent.elapsed() < timeout {
                return Ok(());
            }
            if receipt.again.is_some() {
                self.again = receipt.again;
            } else if let Some(&first) = receipt.sequences.first() {
                self.offer(first);
            }
            self.receipt = None;
        }
        let limit = control_space.saturating_sub(1).min(MAX_PENDING_INPUTS_PER_DEVICE);
        if limit == 0 {
            return Ok(());
        }
        let (statuses, again) = self.next_batch(store, device_id, limit)?;
        if statuses.is_empty() {
            return Ok(());
        }
        let sequences = statuses.iter().map(|s| s.input_seq).collect();
        let ping = Ping {
            seq: Uuid::new_v4().as_u64_pair().0 | (1 << 63),
            sent_at_ms: unix_now_ms(),
            node_health: None,
        };
        out.extend(statuses.into_iter().map(|s| env_of(EnvelopePayload::InputStatus(s))));
        out.push(env_of(EnvelopePayload::Ping(ping)));
        self.receipt = Some(Receipt {
            ping,
            sequences,
            again,
            sent: Instant::now(),
        });
        Ok(())
    }

    /// The next results, and where the batch began if they go again.
    fn next_batch(
        &mut self,
        store: &HubStore,
        device_id: &str,
        limit: usize,
    ) -> Result<(Vec<InputStatus>, Option<Again>)> {
        // A batch that is not full holds the last result that waits.
        let more = |batch: &[InputStatus]| batch.last().filter(|_| batch.len() == limit).map(|s| s.input_seq);
        if let Some(after) = self.after {
            let batch = store.unconfirmed_statuses(device_id, after, limit)?;
            self.after = more(&batch);
            if !batch.is_empty() {
                return Ok((batch, None));
            }
        }
        let Some(again) = self.again else {
            return Ok((Vec::new(), None));
        };
        let batch = store.confirmed_statuses(device_id, again.after, again.last, limit)?;
        self.again = more(&batch).map(|after| Again { after, ..again });
        Ok((batch, Some(again)))
    }

    pub(super) fn confirm(&mut self, store: &mut HubStore, device_id: &str, pong: &Pong) -> Result {
        if let Some(receipt) = &self.receipt
            && (pong.seq, pong.sent_at_ms) == (receipt.ping.seq, receipt.ping.sent_at_ms)
        {
            store.confirm_input_statuses(device_id, &receipt.sequences)?;
            self.receipt = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_sync_protocol::InputOutcome;

    fn collect(delivery: &mut InputStatusDelivery, store: &HubStore, space: usize) -> Vec<SyncEnvelope> {
        let mut frames = Vec::new();
        delivery
            .collect(store, "away", space, Duration::from_secs(10), &mut frames)
            .expect("collect statuses");
        frames
    }

    fn insert(store: &HubStore, seq: i64, outcome: InputOutcome, confirmed: bool) {
        store
            .conn
            .execute(
                "INSERT INTO input_queue VALUES ('away', ?1, 'home', 'shell', 0, 0, X'', ?2, '', ?3)",
                rusqlite::params![seq, outcome as i32, confirmed],
            )
            .expect("fixture input");
    }

    fn receipt(frames: &[SyncEnvelope], seqs: &[u64]) -> Pong {
        let (last, statuses) = frames.split_last().expect("batch");
        let Some(EnvelopePayload::Ping(ping)) = last.payload.as_ref() else {
            panic!("missing receipt ping")
        };
        assert_eq!(statuses.len(), seqs.len());
        for (frame, seq) in statuses.iter().zip(seqs) {
            assert!(matches!(frame.payload.as_ref(), Some(EnvelopePayload::InputStatus(s)) if s.input_seq == *seq));
        }
        Pong {
            seq: ping.seq,
            sent_at_ms: ping.sent_at_ms,
            node_health: Vec::new(),
        }
    }

    fn confirmed(store: &HubStore) -> Vec<i64> {
        let mut rows = store
            .conn
            .prepare("SELECT input_seq FROM input_queue WHERE status_delivered=1 ORDER BY input_seq")
            .expect("select flags");
        rows.query_map([], |r| r.get(0))
            .expect("query flags")
            .collect::<rusqlite::Result<_>>()
            .expect("flags")
    }

    #[test]
    fn sync_status_retries_after_control_space_opens_and_confirms_only_its_batch() {
        let dir = tempfile::tempdir().expect("directory");
        let mut store = HubStore::open(&dir.path().join("hub.sqlite")).expect("store");
        for seq in 1..=4 {
            let outcome = if seq == 2 {
                InputOutcome::Unspecified
            } else {
                InputOutcome::Delivered
            };
            insert(&store, seq, outcome, false);
        }
        let mut delivery = InputStatusDelivery::default();
        delivery.offer(1);
        assert!(collect(&mut delivery, &store, 0).is_empty());
        assert!(collect(&mut delivery, &store, 1).is_empty());
        let first = receipt(&collect(&mut delivery, &store, 3), &[1, 3]);
        let mut other_connection = InputStatusDelivery::default();
        other_connection
            .confirm(&mut store, "away", &first)
            .expect("other connection");
        let wrong_time = Pong {
            sent_at_ms: first.sent_at_ms + 1,
            ..first.clone()
        };
        delivery
            .confirm(&mut store, "away", &wrong_time)
            .expect("unrelated pong");
        assert!(confirmed(&store).is_empty());
        assert!(collect(&mut delivery, &store, 64).is_empty());
        delivery.confirm(&mut store, "away", &first).expect("first receipt");
        assert_eq!(confirmed(&store), vec![1, 3]);
        let second = receipt(&collect(&mut delivery, &store, 64), &[4]);
        delivery.confirm(&mut store, "away", &first).expect("stale receipt");
        assert_eq!(confirmed(&store), vec![1, 3]);
        delivery.confirm(&mut store, "away", &second).expect("second receipt");
        assert_eq!(confirmed(&store), vec![1, 3, 4]);
    }

    #[test]
    fn sync_confirmed_results_go_again_after_a_lost_receipt_and_behind_a_new_result() {
        let dir = tempfile::tempdir().expect("directory");
        let mut store = HubStore::open(&dir.path().join("hub.sqlite")).expect("store");
        for seq in 1..=3 {
            insert(&store, seq, InputOutcome::Delivered, true);
        }
        let last = store.last_confirmed_status("away").expect("last confirmed");
        assert_eq!(last, Some(3));
        assert_eq!(store.last_confirmed_status("other").expect("no result"), None);

        let mut delivery = InputStatusDelivery::for_connection(last);
        receipt(&collect(&mut delivery, &store, 3), &[1, 2]);
        assert_eq!(collect(&mut delivery, &store, 3), Vec::new());
        insert(&store, 4, InputOutcome::Delivered, false);
        delivery.offer(4);
        let no_wait = |delivery: &mut InputStatusDelivery, store: &HubStore| {
            let mut frames = Vec::new();
            delivery
                .collect(store, "away", 3, Duration::ZERO, &mut frames)
                .expect("collect after the timeout");
            frames
        };
        let new = receipt(&no_wait(&mut delivery, &store), &[4]);
        delivery.confirm(&mut store, "away", &new).expect("new result");
        receipt(&no_wait(&mut delivery, &store), &[1, 2]);
        let first = receipt(&no_wait(&mut delivery, &store), &[1, 2]);
        delivery.confirm(&mut store, "away", &first).expect("first batch");
        let second = receipt(&collect(&mut delivery, &store, 3), &[3]);
        delivery.confirm(&mut store, "away", &second).expect("second batch");
        assert_eq!(collect(&mut delivery, &store, 3), Vec::new());
    }

    #[test]
    fn sync_legacy_delivery_flags_reset_once() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("hub.sqlite");
        let store = HubStore::open(&path).expect("store");
        store
            .conn
            .execute_batch(
                "DELETE FROM hub_meta WHERE key='input_status_receipts';
             INSERT INTO input_queue VALUES ('away', 1, 'home', 'shell', 0, 0, X'', 1, '', 1);",
            )
            .expect("legacy delivery flag");
        drop(store);
        let mut upgraded = HubStore::open(&path).expect("upgrade");
        assert!(confirmed(&upgraded).is_empty());
        upgraded.confirm_input_statuses("away", &[1]).expect("new receipt");
        drop(upgraded);
        assert_eq!(confirmed(&HubStore::open(&path).expect("reopen")), vec![1]);
    }
}
