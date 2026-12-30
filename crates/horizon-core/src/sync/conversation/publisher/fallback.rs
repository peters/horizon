//! Fallback messages of the conversation publisher.

use horizon_conversation::ConversationDocument;
use horizon_sync_protocol::{ConversationFallback, ConversationFallbackReason, EnvelopePayload};

/// All fields count when the publisher suppresses a repeated fallback.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SentFallback {
    reason: ConversationFallbackReason,
    approval_open: bool,
    start_page: bool,
}

impl SentFallback {
    /// `start_page`: the same read proved that the agent is ready for its first message.
    pub(super) fn for_document(doc: &ConversationDocument, start_page: bool) -> Option<Self> {
        if !doc.has_conversation_form {
            return Some(Self {
                start_page,
                ..ConversationFallbackReason::NoConversationForm.into()
            });
        }
        // The conversation stream cannot carry a prompt. Older peers know Unavailable
        // and can still show the prompt in the terminal mirror.
        doc.permission_prompt.as_ref().map(|prompt| Self {
            reason: ConversationFallbackReason::Unavailable,
            approval_open: !prompt.is_terminal_question(),
            start_page: false,
        })
    }
}

impl From<ConversationFallbackReason> for SentFallback {
    fn from(reason: ConversationFallbackReason) -> Self {
        Self {
            reason,
            approval_open: false,
            start_page: false,
        }
    }
}

pub(super) fn fallback_payload(
    node_id: &str,
    panel_id: &str,
    subscriber_id: u64,
    stream_epoch: u64,
    fallback: impl Into<SentFallback>,
) -> EnvelopePayload {
    let SentFallback {
        reason,
        approval_open,
        start_page,
    } = fallback.into();
    EnvelopePayload::ConversationFallback(ConversationFallback {
        node_id: node_id.to_owned(),
        panel_id: panel_id.to_owned(),
        subscriber_id,
        reason: reason as i32,
        stream_epoch,
        approval_open,
        start_page,
    })
}
