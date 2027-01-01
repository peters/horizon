//! The numbers of the removed `OpenCode` and Kilo Code panel kinds on the wire (`SYNC-254`).

use horizon_sync_protocol::{
    BoardAction, BoardActionKind, ClientInput, ClientInputPayload, CreatePanelAction, EnvelopePayload,
    MachineSessionSummary, MachineSummary, NodePublish, PanelKind, PanelSummary, SyncEnvelope, WorkspaceSummary,
    decode_and_sanitize_envelope, encode_envelope,
};

const REMOVED: [i32; 2] = [5, 7];

fn roundtrip(payload: EnvelopePayload) -> EnvelopePayload {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    let clean = decode_and_sanitize_envelope(&bytes).expect("an older device must not lose its connection");
    clean.payload.expect("payload")
}

#[test]
fn no_panel_kind_takes_the_number_or_the_name_of_a_removed_agent() {
    for raw in REMOVED {
        assert!(PanelKind::try_from(raw).is_err(), "number {raw}");
    }
    for name in ["PANEL_KIND_OPEN_CODE", "PANEL_KIND_KILO_CODE"] {
        assert_eq!(PanelKind::from_str_name(name), None);
    }
}

#[test]
fn a_catalog_of_an_older_home_keeps_all_its_panels_and_sessions() {
    let panel = |id: &str, kind: i32| PanelSummary {
        workspace_id: "ws-1".into(),
        panel_id: id.into(),
        name: id.into(),
        kind,
        ..Default::default()
    };
    let session = |name: &str, kind: i32| MachineSessionSummary {
        session: name.into(),
        agent_kind: kind,
        ..Default::default()
    };
    let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        workspaces: vec![WorkspaceSummary {
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            ..Default::default()
        }],
        panels: vec![
            panel("p-first", REMOVED[0]),
            panel("p-second", REMOVED[1]),
            panel("p-pi", PanelKind::Pi as i32),
        ],
        machines: vec![MachineSummary {
            name: "build-box".into(),
            sessions: vec![session("one", REMOVED[0]), session("two", REMOVED[1])],
            ..Default::default()
        }],
        ..Default::default()
    })) else {
        panic!("expected NodePublish");
    };

    let unknown = PanelKind::Unspecified as i32;
    let panels: Vec<_> = clean.panels.iter().map(|p| (p.name.as_str(), p.kind)).collect();
    assert_eq!(
        panels,
        [
            ("p-first", unknown),
            ("p-second", unknown),
            ("p-pi", PanelKind::Pi as i32)
        ]
    );
    let sessions: Vec<_> = clean.machines[0]
        .sessions
        .iter()
        .map(|s| (s.session.as_str(), s.agent_kind))
        .collect();
    assert_eq!(sessions, [("one", unknown), ("two", unknown)]);
}

#[test]
fn a_request_of_an_older_device_for_a_removed_agent_reaches_the_home_without_a_kind() {
    for raw in REMOVED {
        let EnvelopePayload::ClientInput(input) = roundtrip(EnvelopePayload::ClientInput(ClientInput {
            device_id: "away-1".into(),
            input_seq: 1,
            target_node_id: "home-node".into(),
            created_at_ms: 10_000,
            ttl_ms: 30_000,
            payload: Some(ClientInputPayload::BoardAction(BoardAction {
                action: Some(BoardActionKind::CreatePanel(CreatePanelAction {
                    workspace_id: "ws-1".into(),
                    kind: raw,
                    ..Default::default()
                })),
            })),
            ..Default::default()
        })) else {
            panic!("expected ClientInput");
        };
        let Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::CreatePanel(action)),
        })) = input.payload
        else {
            panic!("expected CreatePanel");
        };
        assert_eq!(action.kind, PanelKind::Unspecified as i32, "number {raw}");
    }
}
