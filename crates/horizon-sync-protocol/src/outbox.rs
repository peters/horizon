use std::collections::VecDeque;

use crate::agent_why::is_valid_question_id;
use crate::sanitize::ensure;
use crate::{
    BROWSER_ACTION_MAX_TTL_MS, ClientInput, ClientInputPayload, DEFAULT_DEVICE_ACTION_TTL_MS, DEFAULT_INPUT_TTL_MS,
    DeviceRole, InputAck, InputOutcome, InputStatus, MAX_DEVICE_ACTION_TTL_MS, MAX_INPUT_TTL_MS,
    MAX_PENDING_INPUTS_PER_DEVICE, PromptDecision, ProtocolValidationError, Welcome,
};

#[must_use]
pub fn effective_input_ttl_ms(ttl_ms: u32) -> u32 {
    if ttl_ms == 0 {
        return DEFAULT_INPUT_TTL_MS;
    }
    ttl_ms.min(MAX_INPUT_TTL_MS)
}

#[must_use]
pub fn effective_client_input_ttl_ms(input: &ClientInput) -> u32 {
    if matches!(input.payload, Some(ClientInputPayload::BrowserAction(_))) {
        return if input.ttl_ms == 0 {
            BROWSER_ACTION_MAX_TTL_MS
        } else {
            input.ttl_ms.min(BROWSER_ACTION_MAX_TTL_MS)
        };
    }
    if matches!(input.payload, Some(ClientInputPayload::DeviceAction(_))) {
        return if input.ttl_ms == 0 {
            DEFAULT_DEVICE_ACTION_TTL_MS
        } else {
            input.ttl_ms.min(MAX_DEVICE_ACTION_TTL_MS)
        };
    }
    effective_input_ttl_ms(input.ttl_ms)
}

#[must_use]
pub fn is_input_expired(created_at_ms: u64, ttl_ms: u32, now_ms: u64) -> bool {
    now_ms > created_at_ms.saturating_add(u64::from(effective_input_ttl_ms(ttl_ms)))
}

#[must_use]
pub fn is_client_input_expired(input: &ClientInput, now_ms: u64) -> bool {
    now_ms
        > input
            .created_at_ms
            .saturating_add(u64::from(effective_client_input_ttl_ms(input)))
}

/// # Errors
/// Returns [`ProtocolValidationError::RoleDenied`] when `role` cannot send `input`.
pub fn authorize_input_for_role(role: DeviceRole, input: &ClientInput) -> Result<(), ProtocolValidationError> {
    let ok = matches!(
        (role, &input.payload),
        (DeviceRole::Full, Some(_)) | (DeviceRole::ViewAndApprove, Some(ClientInputPayload::PromptAction(_)))
    );
    ensure(ok, ProtocolValidationError::RoleDenied)
}

/// Device-side sequenced input outbox handling hub acks, store-epoch resets, and TTL pruning.
#[derive(Clone, Debug, Default)]
pub struct InputOutbox {
    device_id: String,
    store_id: Option<String>,
    next_input_seq: u64,
    acked_input_seq: u64,
    pending: VecDeque<ClientInput>,
}

impl InputOutbox {
    #[must_use]
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            next_input_seq: 1,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn acked_input_seq(&self) -> u64 {
        self.acked_input_seq
    }

    pub fn observe_welcome(&mut self, w: &Welcome) -> bool {
        let changed = self.store_id.as_deref().is_some_and(|prev| prev != w.store_id);
        if changed {
            self.pending.clear();
            (self.acked_input_seq, self.next_input_seq) = (0, 1);
        }
        self.acked_input_seq = self.acked_input_seq.max(w.acked_input_seq);
        self.next_input_seq = self.next_input_seq.max(self.acked_input_seq.saturating_add(1));
        self.store_id = Some(w.store_id.clone());
        changed
    }

    pub fn enqueue(&mut self, mut input: ClientInput) -> Option<ClientInput> {
        let cap_ok = self.pending.len() < MAX_PENDING_INPUTS_PER_DEVICE;
        let next = cap_ok.then(|| self.next_input_seq.checked_add(1)).flatten()?;
        input.device_id.clone_from(&self.device_id);
        let ttl_ms = effective_client_input_ttl_ms(&input);
        (input.input_seq, input.ttl_ms) = (self.next_input_seq, ttl_ms);
        self.next_input_seq = next;
        self.pending.push_back(input.clone());
        Some(input)
    }

    pub fn apply_ack(&mut self, ack: &InputAck) {
        if ack.device_id == self.device_id {
            self.acked_input_seq = self.acked_input_seq.max(ack.acked_input_seq);
        }
    }

    pub fn apply_status(&mut self, status: &InputStatus) -> Option<InputOutcome> {
        (status.device_id == self.device_id).then(|| {
            self.pending.retain(|item| item.input_seq != status.input_seq);
            InputOutcome::try_from(status.outcome).unwrap_or(InputOutcome::Unspecified)
        })
    }

    pub fn prune_and_collect_replay(&mut self, now_ms: u64) -> (Vec<u64>, Vec<ClientInput>) {
        let mut expired = Vec::new();
        self.pending.retain(|item| {
            let exp = is_client_input_expired(item, now_ms);
            if exp {
                expired.push(item.input_seq);
            }
            !exp
        });
        let unacked = self.pending.iter().filter(|i| i.input_seq > self.acked_input_seq);
        (expired, unacked.cloned().collect())
    }
}

#[must_use]
pub fn evaluate_node_input(
    role: DeviceRole,
    input: &ClientInput,
    now_ms: u64,
    live: bool,
    prompt: Option<&str>,
) -> InputOutcome {
    if authorize_input_for_role(role, input).is_err() {
        return InputOutcome::RoleDenied;
    }
    if is_client_input_expired(input, now_ms) {
        return InputOutcome::Expired;
    }
    if !live {
        return InputOutcome::TargetMissing;
    }
    match &input.payload {
        Some(ClientInputPayload::RawBytes(bytes)) if !bytes.is_empty() => InputOutcome::Delivered,
        Some(ClientInputPayload::PromptAction(a))
            if PromptDecision::try_from(a.decision).is_ok_and(|d| d != PromptDecision::Unspecified) =>
        {
            if prompt == Some(a.prompt_id.as_str()) {
                InputOutcome::Delivered
            } else {
                InputOutcome::PromptStale
            }
        }
        Some(ClientInputPayload::BrowserAction(a)) if a.action.is_some() => InputOutcome::Delivered,
        Some(ClientInputPayload::BoardAction(a)) if a.action.is_some() => InputOutcome::Delivered,
        Some(ClientInputPayload::DeviceAction(a)) if a.action.is_some() => InputOutcome::Delivered,
        Some(ClientInputPayload::OpenWaitingQuestions(open)) if open.count != 0 => InputOutcome::Delivered,
        Some(ClientInputPayload::QuestionReply(reply))
            if is_valid_question_id(&reply.question_id) && !reply.text.trim().is_empty() =>
        {
            InputOutcome::Delivered
        }
        _ => InputOutcome::Unspecified,
    }
}
