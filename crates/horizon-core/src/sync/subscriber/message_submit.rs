//! A message and its Enter in one input, on the device that sends it (SYNC-204).
//!
//! The home types the text, looks at its input field and writes the Enter itself (SYNC-183), so a lost link cannot
//! leave the text without its Enter. Not each home and not each message can take this way. `None` from
//! [`SyncSubscriber::submit_message`] and [`SyncSubmitResult::TwoInputs`] tell the caller to send the text and the Enter
//! as two inputs.

use std::collections::HashSet;
use std::time::Duration;

use horizon_conversation::{BRACKETED_PASTE_END, BRACKETED_PASTE_START};
use horizon_sync_protocol::{
    CAPABILITY_HOME_MESSAGE_QUEUE_V1, CAPABILITY_INPUT_SUBMIT_V1, DEFAULT_INPUT_TTL_MS, InputOutcome, InputStatus,
    MAX_RAW_INPUT_BYTES, is_input_expired,
};

use super::input_receipt::{SyncInputDispatch, SyncInputReceipt, enqueue_marked_chunks};
use super::{PanelKey, SharedSub, SyncSubscriber, now_ms};

/// What the hub of this connection takes. Another connection can lead to another version of the home.
#[derive(Default)]
pub(super) struct MessageSubmitState {
    pub(super) hub_takes_enter: bool,
    pub(super) home_message_queue: bool,
    /// The home cannot read the input field of the program in these panels.
    unsupported: HashSet<PanelKey>,
}

impl MessageSubmitState {
    pub(super) fn connected(&mut self, capabilities: &[String]) {
        *self = Self {
            hub_takes_enter: capabilities.iter().any(|name| name == CAPABILITY_INPUT_SUBMIT_V1),
            home_message_queue: capabilities.iter().any(|name| name == CAPABILITY_HOME_MESSAGE_QUEUE_V1),
            unsupported: HashSet::new(),
        };
    }
}

/// The result of one message that went with its Enter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SyncSubmitResult {
    Pending,
    /// The home wrote the text and the Enter.
    Delivered,
    /// Nothing of the message stands in the field, for this reason. The person can send it again.
    NotTyped(String),
    /// Nothing was typed. The same message goes as two inputs, one time.
    TwoInputs,
    /// The text can stand in the input field without its Enter, for this reason. Never send it again.
    NotSubmitted(String),
    /// No proof in one of the two directions. Never send it again.
    Unknown,
}

impl SyncSubscriber {
    /// A message without a result is unknown after this time.
    #[must_use]
    pub fn submit_life() -> Duration {
        Duration::from_millis(u64::from(DEFAULT_INPUT_TTL_MS))
    }

    /// Whether the connected home holds ordinary messages sent while any of the seven agent kinds works.
    #[must_use]
    pub fn home_queues_working_messages(&self) -> bool {
        self.0.lock().message_submit.home_message_queue
    }

    /// Act as if the home of this connection cannot submit a message itself.
    #[doc(hidden)]
    pub fn use_two_inputs_for_tests(&self) {
        self.0.lock().message_submit.hub_takes_enter = false;
    }

    /// Queue `paste` as one message that the home submits. `None`: nothing was queued, and this message goes as two
    /// inputs.
    #[must_use]
    pub fn submit_message(&self, node: &str, panel: &str, paste: &[u8]) -> Option<SyncInputDispatch> {
        self.submit_message_inner(node, panel, paste, false)
    }

    /// Queue `paste` as one message to a working agent on a home that supports [`CAPABILITY_HOME_MESSAGE_QUEUE_V1`],
    /// bypassing idle field-readback exclusions so all seven agent kinds enqueue in one input.
    #[must_use]
    pub fn submit_message_while_working(&self, node: &str, panel: &str, paste: &[u8]) -> Option<SyncInputDispatch> {
        self.submit_message_inner(node, panel, paste, true)
    }

    fn submit_message_inner(
        &self,
        node: &str,
        panel: &str,
        paste: &[u8],
        for_working_queue: bool,
    ) -> Option<SyncInputDispatch> {
        if !is_one_message(paste) {
            return None;
        }
        {
            let mem = self.0.lock();
            let key = (node.to_owned(), panel.to_owned());
            let blocked_by_unsupported = !(for_working_queue && mem.message_submit.home_message_queue)
                && mem.message_submit.unsupported.contains(&key);
            if !mem.message_submit.hub_takes_enter || blocked_by_unsupported {
                return None;
            }
        }
        let queued = enqueue_marked_chunks(&self.0, (node, panel), paste, DEFAULT_INPUT_TTL_MS, |input| {
            input.submit = true;
        });
        Some(queued.unwrap_or(SyncInputDispatch::Refused))
    }

    /// What happened to the message of `receipt`. An expired input is not a proof that nothing was typed, because the
    /// result itself can be lost.
    #[must_use]
    pub fn submit_result(&self, receipt: &SyncInputReceipt, node: &str, panel: &str) -> SyncSubmitResult {
        let mem = self.0.lock();
        let records = &mem.outbox.2;
        let at = records.partition_point(|record| record.input_seq < receipt.sequences.start);
        let Some(record) = records.get(at).filter(|record| {
            std::sync::Arc::ptr_eq(&receipt.generation, &mem.input_generation)
                && record.input_seq == receipt.sequences.start
                && record.device_id == self.0.0.0
                && record.target_node_id == node
                && record.target_panel_id == panel
        }) else {
            return SyncSubmitResult::Unknown;
        };
        let detail = || record.detail.trim().to_owned();
        match record.outcome {
            None if is_input_expired(record.created_at_ms, record.ttl_ms, now_ms()) => SyncSubmitResult::Unknown,
            None => SyncSubmitResult::Pending,
            Some(InputOutcome::Delivered) => SyncSubmitResult::Delivered,
            Some(InputOutcome::Refused) => SyncSubmitResult::NotTyped(detail()),
            Some(InputOutcome::TargetMissing) => {
                SyncSubmitResult::NotTyped("The panel is closed on the other device.".to_owned())
            }
            // The hub gives this result in place of a relay, so the home never got the input.
            Some(InputOutcome::RoleDenied) => {
                SyncSubmitResult::NotTyped("This device can view and approve only.".to_owned())
            }
            Some(InputOutcome::SubmitUnavailable | InputOutcome::SubmitUnsupported) => SyncSubmitResult::TwoInputs,
            Some(InputOutcome::NotSubmitted) => SyncSubmitResult::NotSubmitted(detail()),
            // `Waiting` answers a model change, never a message.
            Some(
                InputOutcome::Expired | InputOutcome::PromptStale | InputOutcome::Unspecified | InputOutcome::Waiting,
            ) => SyncSubmitResult::Unknown,
        }
    }

    /// Whether this device sent another input to the panel after the one of `receipt`. The message would then come
    /// after a text or a key that the person wrote later.
    #[must_use]
    pub fn input_sent_after(&self, receipt: &SyncInputReceipt, node: &str, panel: &str) -> bool {
        self.0.lock().outbox.2.iter().any(|record| {
            record.input_seq >= receipt.sequences.end
                && record.target_node_id == node
                && record.target_panel_id == panel
        })
    }
}

/// Keep the panel of a message that the home can never submit, until the next connection.
pub(super) fn note_status(shared: &SharedSub, status: &InputStatus) {
    if status.outcome != InputOutcome::SubmitUnsupported as i32 {
        return;
    }
    let mut mem = shared.lock();
    let panel = mem
        .outbox
        .2
        .iter()
        .find(|record| record.input_seq == status.input_seq)
        .map(|record| (record.target_node_id.clone(), record.target_panel_id.clone()));
    mem.message_submit.unsupported.extend(panel);
}

/// The home takes one input that is one complete paste, and refuses each other one.
fn is_one_message(paste: &[u8]) -> bool {
    paste.len() <= MAX_RAW_INPUT_BYTES
        && paste
            .strip_prefix(BRACKETED_PASTE_START)
            .and_then(|rest| rest.strip_suffix(BRACKETED_PASTE_END))
            .and_then(|text| std::str::from_utf8(text).ok())
            .is_some_and(|text| !text.trim().is_empty() && !text.contains('\x1b'))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use horizon_sync_protocol::{DeviceRole, RetentionPolicy};

    use super::super::{SubscriberMem, SyncSubscriberCache};
    use super::*;

    const PASTE: &[u8] = b"\x1b[200~tide table\x1b[201~";

    /// A device that is connected to a hub with these capabilities.
    fn device(capabilities: &[&str]) -> SyncSubscriber {
        let policy = ("desk".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let sub = SyncSubscriber(Arc::new(SharedSub::new(policy, SubscriberMem::default())), None);
        let capabilities: Vec<String> = capabilities.iter().map(ToString::to_string).collect();
        sub.0.lock().message_submit.connected(&capabilities);
        sub
    }

    fn send(sub: &SyncSubscriber) -> SyncInputReceipt {
        match sub.submit_message("home", "panel", PASTE) {
            Some(SyncInputDispatch::Tracked(receipt)) => receipt,
            _ => panic!("the message must go as one input"),
        }
    }

    fn end(sub: &SyncSubscriber, receipt: &SyncInputReceipt, outcome: InputOutcome, detail: &str) {
        let mut mem = sub.0.lock();
        let seq = receipt.sequences.start;
        let record = mem.outbox.2.iter_mut().find(|record| record.input_seq == seq);
        let record = record.expect("a record");
        (record.outcome, record.detail) = (Some(outcome), detail.to_owned());
    }

    #[test]
    fn sync_message_and_its_enter_are_one_marked_input() {
        let sub = device(&[CAPABILITY_INPUT_SUBMIT_V1]);
        let receipt = send(&sub);
        assert_eq!(receipt.sequences, 1..2);
        let staged: Vec<_> = sub.0.lock().outbox.1.drain(..).collect();
        assert_eq!(staged.len(), 1);
        let input = &staged[0].input;
        assert!(input.submit && !input.direct_terminal_input && input.question_answer.is_none());
        assert_eq!(
            input.payload,
            Some(horizon_sync_protocol::ClientInputPayload::RawBytes(PASTE.to_vec()))
        );
        assert_eq!(sub.submit_result(&receipt, "home", "panel"), SyncSubmitResult::Pending);

        // The mark stays when the same input is sent again after a lost link.
        let dir = tempfile::tempdir().expect("cache directory");
        let mut cache = SyncSubscriberCache::open(&dir.path().join("away.sqlite"), "desk", RetentionPolicy::default())
            .expect("cache");
        cache
            .persist_inputs(&staged, input.created_at_ms)
            .expect("store the message");
        let again = cache
            .collect_unacked_replay(input.created_at_ms, &[])
            .expect("read the message");
        assert_eq!(again, std::slice::from_ref(input));
    }

    #[test]
    fn sync_message_goes_as_two_inputs_when_the_home_cannot_take_it_as_one() {
        for capabilities in [&[] as &[&str], &["input-submit-v2"]] {
            assert!(device(capabilities).submit_message("home", "panel", PASTE).is_none());
        }
        let sub = device(&[CAPABILITY_INPUT_SUBMIT_V1]);
        let mut long = PASTE[..6].to_vec();
        long.resize(MAX_RAW_INPUT_BYTES - 5, b'a');
        long.extend_from_slice(BRACKETED_PASTE_END);
        for bytes in [
            b"tide table" as &[u8],
            b"\x1b[200~tide table",
            b"tide table\x1b[201~",
            b"\x1b[200~ \n\x1b[201~",
            b"\x1b[200~a\x1b[201~\x1b[200~b\x1b[201~",
            b"\x1b[200~\xff\x1b[201~",
            b"",
            &long,
        ] {
            assert!(sub.submit_message("home", "panel", bytes).is_none(), "{bytes:?}");
        }
        assert_eq!(sub.input_records(), []);
        long.remove(6);
        assert_eq!(long.len(), MAX_RAW_INPUT_BYTES);
        assert!(sub.submit_message("home", "panel", &long).is_some());
    }

    #[test]
    fn sync_message_that_cannot_be_queued_is_refused_and_not_sent_as_two_inputs() {
        let sub = device(&[CAPABILITY_INPUT_SUBMIT_V1]);
        sub.0.lock().granted_role = Some(DeviceRole::ViewAndApprove);
        let result = sub.submit_message("home", "panel", PASTE);
        assert!(matches!(result, Some(SyncInputDispatch::Refused)));
        assert_eq!(sub.input_records(), []);
    }

    #[test]
    fn sync_each_result_of_a_message_says_what_the_sender_can_do() {
        use SyncSubmitResult::{Delivered, NotSubmitted, NotTyped, TwoInputs, Unknown};

        let sub = device(&[CAPABILITY_INPUT_SUBMIT_V1]);
        let receipt = send(&sub);
        for (outcome, detail, expected) in [
            (InputOutcome::Delivered, "", Delivered),
            (InputOutcome::Refused, " busy ", NotTyped("busy".into())),
            (
                InputOutcome::TargetMissing,
                "",
                NotTyped("The panel is closed on the other device.".into()),
            ),
            (
                InputOutcome::RoleDenied,
                "",
                NotTyped("This device can view and approve only.".into()),
            ),
            (InputOutcome::NotSubmitted, "typed", NotSubmitted("typed".into())),
            (InputOutcome::SubmitUnavailable, "nothing", TwoInputs),
            (InputOutcome::SubmitUnsupported, "nothing", TwoInputs),
            (InputOutcome::Expired, "", Unknown),
            (InputOutcome::PromptStale, "", Unknown),
            (InputOutcome::Unspecified, "", Unknown),
            (InputOutcome::Waiting, "", Unknown),
        ] {
            end(&sub, &receipt, outcome, detail);
            assert_eq!(sub.submit_result(&receipt, "home", "panel"), expected, "{outcome:?}");
        }
        assert_eq!(sub.submit_result(&receipt, "home", "other"), Unknown);
        assert_eq!(sub.submit_result(&receipt, "other", "panel"), Unknown);
        assert_eq!(sub.0.lock().outbox.1.len(), 1, "no result sends a message again");
    }

    #[test]
    fn sync_message_without_a_result_in_its_life_or_in_another_store_is_unknown() {
        let sub = device(&[CAPABILITY_INPUT_SUBMIT_V1]);
        let receipt = send(&sub);
        sub.0.lock().outbox.2[0].created_at_ms = 1;
        assert_eq!(sub.submit_result(&receipt, "home", "panel"), SyncSubmitResult::Unknown);
        end(&sub, &receipt, InputOutcome::SubmitUnavailable, "");
        assert_eq!(
            sub.submit_result(&receipt, "home", "panel"),
            SyncSubmitResult::TwoInputs
        );
        sub.0.lock().input_generation = Arc::default();
        assert_eq!(sub.submit_result(&receipt, "home", "panel"), SyncSubmitResult::Unknown);
    }

    #[test]
    fn sync_panel_without_a_readable_field_is_not_asked_again_in_the_same_connection() {
        let sub = device(&[CAPABILITY_INPUT_SUBMIT_V1]);
        let receipt = send(&sub);
        let mut status = InputStatus {
            input_seq: receipt.sequences.start,
            outcome: InputOutcome::SubmitUnavailable as i32,
            ..InputStatus::default()
        };
        note_status(&sub.0, &status);
        assert!(sub.submit_message("home", "panel", PASTE).is_some());
        status.outcome = InputOutcome::SubmitUnsupported as i32;
        note_status(&sub.0, &status);
        assert!(sub.submit_message("home", "panel", PASTE).is_none());
        assert!(sub.submit_message("home", "other", PASTE).is_some());
        sub.0
            .lock()
            .message_submit
            .connected(&[CAPABILITY_INPUT_SUBMIT_V1.to_owned()]);
        assert!(sub.submit_message("home", "panel", PASTE).is_some());
    }

    #[test]
    fn sync_later_input_of_the_same_panel_is_seen() {
        let sub = device(&[CAPABILITY_INPUT_SUBMIT_V1]);
        let receipt = send(&sub);
        assert!(sub.submit_message("home", "other", PASTE).is_some());
        assert!(!sub.input_sent_after(&receipt, "home", "panel"));
        let later = send(&sub);
        assert!(sub.input_sent_after(&receipt, "home", "panel"));
        assert!(!sub.input_sent_after(&later, "home", "panel"));
    }
}
