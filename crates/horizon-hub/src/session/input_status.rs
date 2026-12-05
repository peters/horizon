use std::time::{Duration, Instant};

use horizon_sync_protocol::{EnvelopePayload, MAX_PENDING_INPUTS_PER_DEVICE, Ping, Pong, SyncEnvelope};
use uuid::Uuid;

use super::env_of;
use crate::{HubStore, Result, unix_now_ms};

/// One ordered batch per connection. SQLite owns the results across disconnects.
#[derive(Default)]
pub(super) struct InputStatusDelivery {
    after: Option<u64>,
    receipt: Option<Receipt>,
}

struct Receipt {
    ping: Ping,
    sequences: Vec<u64>,
    sent: Instant,
}

impl InputStatusDelivery {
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
            if let Some(&first) = receipt.sequences.first() {
                self.offer(first);
            }
            self.receipt = None;
        }
        let Some(after) = self.after else { return Ok(()) };
        let limit = control_space.saturating_sub(1).min(MAX_PENDING_INPUTS_PER_DEVICE);
        if limit == 0 {
            return Ok(());
        }
        let statuses = store.retained_statuses(device_id, after, limit)?;
        self.after = statuses.last().filter(|_| statuses.len() == limit).map(|s| s.input_seq);
        if statuses.is_empty() {
            return Ok(());
        }
        let sequences = statuses.iter().map(|s| s.input_seq).collect();
        let ping = Ping {
            seq: Uuid::new_v4().as_u64_pair().0 | (1 << 63),
            sent_at_ms: unix_now_ms(),
        };
        out.extend(statuses.into_iter().map(|s| env_of(EnvelopePayload::InputStatus(s))));
        out.push(env_of(EnvelopePayload::Ping(ping)));
        self.receipt = Some(Receipt {
            ping,
            sequences,
            sent: Instant::now(),
        });
        Ok(())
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
            store
                .conn
                .execute(
                    "INSERT INTO input_queue VALUES ('away', ?1, 'home', 'shell', 0, 0, X'', ?2, '', 0)",
                    rusqlite::params![seq, if seq == 2 { 0 } else { InputOutcome::Delivered as i32 }],
                )
                .expect("fixture input");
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
            ..first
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
