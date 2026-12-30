//! The optional `approval_open` and `start_page` flags of `ConversationFallback`, in both peer directions.

use horizon_sync_protocol::{
    ConversationFallback, ConversationFallbackReason, EnvelopePayload, SyncEnvelope, decode_and_sanitize_envelope,
    encode_envelope,
};
use prost::Message as _;

/// `ConversationFallback` as a peer from before the flag knows it.
#[derive(Clone, PartialEq, prost::Message)]
struct LegacyConversationFallback {
    #[prost(string, tag = "1")]
    node_id: String,
    #[prost(string, tag = "2")]
    panel_id: String,
    #[prost(uint64, tag = "3")]
    subscriber_id: u64,
    #[prost(int32, tag = "4")]
    reason: i32,
    #[prost(uint64, tag = "5")]
    stream_epoch: u64,
}

fn fallback(reason: ConversationFallbackReason, approval_open: bool) -> ConversationFallback {
    ConversationFallback {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        subscriber_id: 7,
        reason: reason as i32,
        stream_epoch: 3,
        approval_open,
        start_page: false,
    }
}

fn sanitized(msg: ConversationFallback) -> Result<ConversationFallback, String> {
    let env = SyncEnvelope {
        payload: Some(EnvelopePayload::ConversationFallback(msg)),
    };
    let bytes = encode_envelope(&env).map_err(|err| err.to_string())?;
    match decode_and_sanitize_envelope(&bytes)
        .map_err(|err| err.to_string())?
        .payload
    {
        Some(EnvelopePayload::ConversationFallback(msg)) => Ok(msg),
        other => Err(format!("unexpected payload {other:?}")),
    }
}

#[test]
fn approval_flag_roundtrips_with_the_unavailable_reason() {
    let sent = fallback(ConversationFallbackReason::Unavailable, true);
    assert_eq!(sanitized(sent.clone()), Ok(sent));
}

#[test]
fn approval_flag_is_refused_with_another_reason() {
    for reason in [
        ConversationFallbackReason::AlternateScreen,
        ConversationFallbackReason::NoConversationForm,
        ConversationFallbackReason::NotAnAgent,
        ConversationFallbackReason::AgentExited,
        ConversationFallbackReason::PanelClosed,
    ] {
        let err = sanitized(fallback(reason, true)).expect_err("flag with another reason must fail");
        assert!(err.contains("conversation_fallback.approval_open"), "{reason:?}: {err}");
        assert!(
            sanitized(fallback(reason, false)).is_ok(),
            "{reason:?} without the flag stays valid"
        );
    }
}

#[test]
fn older_client_reads_the_fallback_of_a_new_home_as_unavailable() {
    let bytes = fallback(ConversationFallbackReason::Unavailable, true).encode_to_vec();
    let legacy = LegacyConversationFallback::decode(bytes.as_slice()).expect("legacy decode");
    assert_eq!(legacy.panel_id, "panel-1");
    assert_eq!(legacy.subscriber_id, 7);
    assert_eq!(legacy.reason, ConversationFallbackReason::Unavailable as i32);
    assert_eq!(legacy.stream_epoch, 3);
}

#[test]
fn new_client_reads_the_fallback_of_an_older_home_without_the_flag() {
    let legacy = LegacyConversationFallback {
        node_id: "node-home".into(),
        panel_id: "panel-1".into(),
        subscriber_id: 7,
        reason: ConversationFallbackReason::Unavailable as i32,
        stream_epoch: 3,
    };
    let decoded = ConversationFallback::decode(legacy.encode_to_vec().as_slice()).expect("decode");
    assert_eq!(decoded, fallback(ConversationFallbackReason::Unavailable, false));
    assert_eq!(sanitized(decoded.clone()), Ok(decoded));
}

fn start_page(reason: ConversationFallbackReason) -> ConversationFallback {
    ConversationFallback {
        start_page: true,
        ..fallback(reason, false)
    }
}

#[test]
fn start_page_flag_goes_only_with_the_reason_without_a_conversation_form() {
    let sent = start_page(ConversationFallbackReason::NoConversationForm);
    assert_eq!(sanitized(sent.clone()), Ok(sent));
    for reason in [
        ConversationFallbackReason::AlternateScreen,
        ConversationFallbackReason::NotAnAgent,
        ConversationFallbackReason::AgentExited,
        ConversationFallbackReason::PanelClosed,
        ConversationFallbackReason::Unavailable,
    ] {
        let err = sanitized(start_page(reason)).expect_err("flag with another reason must fail");
        assert!(err.contains("conversation_fallback.start_page"), "{reason:?}: {err}");
    }
}

#[test]
fn older_client_reads_a_start_page_as_a_screen_without_a_conversation() {
    let bytes = start_page(ConversationFallbackReason::NoConversationForm).encode_to_vec();
    let legacy = LegacyConversationFallback::decode(bytes.as_slice()).expect("legacy decode");
    assert_eq!(legacy.reason, ConversationFallbackReason::NoConversationForm as i32);
    let decoded = ConversationFallback::decode(legacy.encode_to_vec().as_slice()).expect("decode");
    assert!(!decoded.start_page);
}
