//! The messages that a home keeps for a working agent, as its devices read and change them (`SYNC-250`).

use std::collections::HashSet;

use crate::{
    MessageQueueAction, MessageQueueOperation, PanelMessageQueue, ProtocolValidationError as VErr, QueuedPanelMessage,
    validate_sync_id,
};

/// The most messages that a home keeps for one agent.
pub const MAX_PANEL_QUEUED_MESSAGES: usize = 16;
/// The most text of all messages of one agent. The longest message of a device fits, so its person can edit it.
pub const MAX_PANEL_QUEUED_TEXT_BYTES: usize = crate::MAX_RAW_INPUT_BYTES;
/// The most text of all messages of one home. Its panels go to a device in one frame.
pub const MAX_NODE_QUEUED_TEXT_BYTES: usize = 8 * MAX_PANEL_QUEUED_TEXT_BYTES;
/// What a device gets of a message that does not fit.
const CUT_TEXT_BYTES: usize = 256;

/// Limit the text of a queue to `budget` bytes, oldest message first, and take it from `budget`. A message that does
/// not fit keeps its start.
pub fn limit_queued_text(queue: &mut PanelMessageQueue, budget: &mut usize) {
    let mut panel_budget = MAX_PANEL_QUEUED_TEXT_BYTES.min(*budget);
    for message in &mut queue.messages {
        if message.text.len() > panel_budget {
            let end = message.text.floor_char_boundary(CUT_TEXT_BYTES.min(panel_budget));
            message.text.truncate(end);
            message.text_cut = true;
        }
        panel_budget -= message.text.len();
        *budget -= message.text.len();
    }
}

/// The queue that a panel reports, or `None` when no message stands in it. Line breaks and tabs stay in the text.
#[must_use]
pub fn sanitize_message_queue(queue: Option<PanelMessageQueue>) -> Option<PanelMessageQueue> {
    let mut queue = queue?;
    let mut seen = HashSet::new();
    queue
        .messages
        .retain(|message| message.message_id != 0 && seen.insert(message.message_id));
    queue.messages.truncate(MAX_PANEL_QUEUED_MESSAGES);
    for message in &mut queue.messages {
        sanitize_text(message);
    }
    let mut budget = MAX_PANEL_QUEUED_TEXT_BYTES;
    limit_queued_text(&mut queue, &mut budget);
    (!queue.messages.is_empty()).then_some(queue)
}

fn sanitize_text(message: &mut QueuedPanelMessage) {
    if message
        .text
        .contains(|ch: char| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        message.text.retain(|ch| matches!(ch, '\n' | '\t') || !ch.is_control());
    }
}

pub(crate) fn validate_message_queue_action(a: MessageQueueAction) -> Result<MessageQueueAction, VErr> {
    validate_sync_id(&a.panel_id, "board_action.message_queue.panel_id")?;
    let known = matches!(
        MessageQueueOperation::try_from(a.operation),
        Ok(MessageQueueOperation::Delete | MessageQueueOperation::SendNow)
    );
    if !known {
        return Err(VErr::InvalidPayload("board_action.message_queue.operation"));
    }
    if a.message_id == 0 {
        return Err(VErr::InvalidPayload("board_action.message_queue.message_id"));
    }
    Ok(a)
}
