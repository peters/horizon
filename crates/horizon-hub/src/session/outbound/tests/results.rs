use horizon_sync_protocol::{InputOutcome, InputStatus, Ping};

use super::*;
use crate::server::offer_status_to_device;
use crate::session::input_status::InputStatusDelivery;

const DEVICE: &str = "dev-away";

/// The result of one input. No other input has the same one.
fn result(input_seq: u64) -> InputStatus {
    let outcome = if input_seq.is_multiple_of(3) {
        InputOutcome::TargetMissing
    } else {
        InputOutcome::Delivered
    };
    InputStatus {
        device_id: DEVICE.into(),
        input_seq,
        outcome: outcome as i32,
        detail: format!("result {input_seq}"),
    }
}

impl Fixture {
    fn store_input(&self, status: &InputStatus, confirmed: bool) {
        self.state(|st| {
            st.store.conn.execute(
                "INSERT INTO input_queue VALUES (?1, ?2, ?3, 'p-1', 0, 0, X'', ?4, ?5, ?6)",
                rusqlite::params![
                    status.device_id,
                    i64::try_from(status.input_seq).expect("sequence"),
                    NODE,
                    status.outcome,
                    status.detail,
                    confirmed
                ],
            )
        })
        .expect("input");
    }

    /// A step that starts with a full control queue: its results, and the `Ping` that asks for their receipt.
    fn step_with_a_full_queue(&self) -> (Vec<InputStatus>, Option<Ping>) {
        self.slot(|slot| while slot.try_push_control(pong(0)) {});
        let mut results = Vec::new();
        let mut receipt = None;
        for payload in self.step() {
            match payload {
                EnvelopePayload::InputStatus(status) => results.push(status),
                EnvelopePayload::Ping(ping) => receipt = Some(ping),
                other => assert_eq!(name(&other), "control"),
            }
        }
        (results, receipt)
    }

    fn confirm(&self, receipt: Ping) {
        let pong = Pong {
            seq: receipt.seq,
            sent_at_ms: receipt.sent_at_ms,
            node_health: Vec::new(),
        };
        self.state(|st| {
            let slot = st.sessions.get_mut(&CLIENT).expect("client");
            slot.input_status.confirm(&mut st.store, DEVICE, &pong)
        })
        .expect("receipt");
    }
}

#[test]
fn sync_each_result_keeps_its_number_and_none_is_lost_behind_a_full_control_queue() {
    let client = fixture();
    for seq in 1..=102 {
        let status = if seq == 50 {
            // The home has not answered this input yet.
            InputStatus {
                outcome: 0,
                detail: String::new(),
                ..result(seq)
            }
        } else {
            result(seq)
        };
        client.store_input(&status, seq <= 100 && seq != 50);
    }
    client.slot(|slot| slot.input_status = InputStatusDelivery::for_connection(Some(100)));

    // One large message fills this step, and the queue has room for one message only.
    client.slot(|slot| slot.control_queue.push_front(env_of(page(1, 2 * LARGE))));
    assert_eq!(client.step_with_a_full_queue(), (Vec::new(), None));

    let mut got = Vec::new();
    let mut late = Some(result(50));
    while let (results, Some(ping)) = client.step_with_a_full_queue() {
        assert!(
            results.len() < MAX_CONTROL_PER_STEP,
            "{} results do not fit",
            results.len()
        );
        got.extend(results);
        if got.last() == Some(&result(7))
            && let Some(status) = late.take()
        {
            client.state(|st| {
                let recorded = st.store.record_input_status(NODE, &status).expect("store");
                offer_status_to_device(st, &recorded.expect("first result of this input"));
            });
        }
        client.confirm(ping);
    }

    // 50 goes as a new result and then once more in its place, because its number is below the last confirmed one.
    let expected: Vec<_> = [101, 102]
        .into_iter()
        .chain(1..=7)
        .chain([50])
        .chain(8..=100)
        .map(result)
        .collect();
    assert_eq!(got, expected);
}
