//! The messages that wait on a home, over the wire (`SYNC-250`).

use horizon_sync_protocol::{
    BoardAction, BoardActionKind, ClientInput, ClientInputPayload, DeviceRole, EnvelopePayload,
    MAX_PANEL_QUEUED_MESSAGES, MAX_PANEL_QUEUED_TEXT_BYTES, MessageQueueAction, MessageQueueOperation, NodePublish,
    PanelMessageQueue, PanelSummary, QueuedPanelMessage, SyncEnvelope, WireCodecError, WorkspaceSummary,
    authorize_input_for_role, decode_and_sanitize_envelope, encode_envelope, limit_queued_text,
};

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    let clean = decode_and_sanitize_envelope(&bytes)?;
    Ok(clean.payload.expect("payload"))
}

fn message(message_id: u64, text: impl Into<String>) -> QueuedPanelMessage {
    QueuedPanelMessage {
        message_id,
        text: text.into(),
        ..QueuedPanelMessage::default()
    }
}

fn published(messages: Vec<QueuedPanelMessage>) -> Option<PanelMessageQueue> {
    let publish = NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        workspaces: vec![WorkspaceSummary {
            workspace_id: "w1".into(),
            name: "Work".into(),
            ..WorkspaceSummary::default()
        }],
        panels: vec![PanelSummary {
            panel_id: "p1".into(),
            workspace_id: "w1".into(),
            message_queue: Some(PanelMessageQueue {
                messages,
                between_steps: true,
            }),
            ..PanelSummary::default()
        }],
        ..NodePublish::default()
    };
    let EnvelopePayload::NodePublish(mut clean) =
        roundtrip(EnvelopePayload::NodePublish(publish)).expect("valid publish")
    else {
        panic!("node publish");
    };
    clean.panels.remove(0).message_queue
}

#[test]
fn a_waiting_message_keeps_its_lines_and_loses_control_characters() {
    let mut kept = message(8, "Only the locks");
    (kept.kept, kept.file_count) = (true, 2);
    let queue = published(vec![
        message(7, "Use blue\n\tfor\x1b[31m the gates\u{9b}"),
        kept.clone(),
    ]);
    let messages = queue.expect("two messages").messages;
    assert_eq!(messages[0].text, "Use blue\n\tfor[31m the gates");
    assert_eq!(messages[1], kept);
    assert_eq!(published(Vec::new()), None, "an empty queue is no queue");
}

#[test]
fn a_queue_over_its_limits_keeps_the_start_of_the_long_messages() {
    let whole = "å".repeat(MAX_PANEL_QUEUED_TEXT_BYTES / 2);
    let queue = published(vec![message(1, whole.as_str()), message(2, "Use blue")]);
    let messages = queue.expect("two messages").messages;
    assert_eq!(
        (messages[0].text.as_str(), messages[0].text_cut),
        (whole.as_str(), false)
    );
    assert_eq!((messages[1].text.as_str(), messages[1].text_cut), ("", true));

    let messages = published(vec![message(1, format!("{whole}x")), message(2, "Use blue")]);
    let messages = messages.expect("two messages").messages;
    assert!(messages[0].text_cut && whole.starts_with(&messages[0].text) && !messages[0].text.is_empty());
    assert_eq!((messages[1].text.as_str(), messages[1].text_cut), ("Use blue", false));

    // A message without an ID or with the ID of another one cannot be named in an action.
    let mut many = vec![message(0, "no ID"), message(1, "a"), message(1, "b")];
    many.extend((2..40).map(|id| message(id, "c")));
    let messages = published(many).expect("messages").messages;
    assert_eq!(messages.len(), MAX_PANEL_QUEUED_MESSAGES);
    assert_eq!((messages[0].message_id, messages[1].message_id), (1, 2));
}

#[test]
fn the_panels_of_a_home_share_one_limit_of_text() {
    let mut budget = 10;
    let mut first = PanelMessageQueue {
        messages: vec![message(1, "12345678")],
        between_steps: false,
    };
    limit_queued_text(&mut first, &mut budget);
    assert_eq!((first.messages[0].text_cut, budget), (false, 2));
    let mut second = PanelMessageQueue {
        messages: vec![message(2, "abcd")],
        between_steps: false,
    };
    limit_queued_text(&mut second, &mut budget);
    assert_eq!(
        (second.messages[0].text.as_str(), second.messages[0].text_cut, budget),
        ("ab", true, 0)
    );
}

fn change(operation: i32, panel_id: &str, message_id: u64) -> ClientInput {
    let action = BoardActionKind::MessageQueue(MessageQueueAction {
        panel_id: panel_id.into(),
        operation,
        message_id,
    });
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 1,
        target_node_id: "home-node".into(),
        created_at_ms: 10_000,
        ttl_ms: 30_000,
        payload: Some(ClientInputPayload::BoardAction(BoardAction { action: Some(action) })),
        ..ClientInput::default()
    }
}

#[test]
fn a_change_names_its_panel_its_message_and_a_known_operation() {
    for operation in [MessageQueueOperation::Delete, MessageQueueOperation::SendNow] {
        let input = change(operation as i32, "p1", 7);
        let clean = roundtrip(EnvelopePayload::ClientInput(input.clone())).expect("valid change");
        assert_eq!(clean, EnvelopePayload::ClientInput(input.clone()));
        assert!(authorize_input_for_role(DeviceRole::Full, &input).is_ok());
        assert!(authorize_input_for_role(DeviceRole::ViewAndApprove, &input).is_err());
    }
    let delete = MessageQueueOperation::Delete as i32;
    for refused in [
        change(0, "p1", 7),
        change(9, "p1", 7),
        change(delete, "", 7),
        change(delete, "p1", 0),
    ] {
        assert!(roundtrip(EnvelopePayload::ClientInput(refused)).is_err());
    }
}
