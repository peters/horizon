use horizon_sync_protocol::{
    BoardAction, BoardActionKind, BoardSummary, ClientInput, ClientInputPayload, DesktopReach, DesktopTarget,
    EnvelopePayload, MAX_DESKTOP_TARGETS, NodePublish, NodeSummary, OpenDesktopAction, SyncEnvelope, WireCodecError,
    decode_and_sanitize_envelope, encode_envelope,
};

const PANEL: &str = "desktop-direct-0f0e0d0c-0b0a-4988-8776-655443322110";

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let wire = encode_envelope(&SyncEnvelope { payload: Some(payload) }).expect("encode");
    decode_and_sanitize_envelope(&wire).map(|envelope| envelope.payload.expect("payload"))
}

fn target(id: &str) -> DesktopTarget {
    DesktopTarget {
        target_id: id.into(),
        reach: DesktopReach::Online as i32,
        ..Default::default()
    }
}

fn publish(desktops: Vec<DesktopTarget>) -> Result<Vec<DesktopTarget>, WireCodecError> {
    roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home".into(),
        desktops,
        ..Default::default()
    }))
    .map(|payload| match payload {
        EnvelopePayload::NodePublish(publish) => publish.desktops,
        other => panic!("unexpected payload {other:?}"),
    })
}

#[test]
fn desktop_list_keeps_names_and_refuses_unbounded_or_ambiguous_entries() {
    let open = DesktopTarget {
        panel_id: PANEL.into(),
        ..target("workshop")
    };
    let odd = DesktopTarget {
        reach: 99,
        last_seen_ms: u64::MAX,
        ..target("office_2")
    };
    let clean = publish(vec![open.clone(), odd]).expect("valid list");
    assert_eq!(clean[0], open);
    assert_eq!((clean[1].reach, clean[1].last_seen_ms), (0, 0));

    let many = |count: usize| (0..count).map(|n| target(&format!("pc-{n}"))).collect();
    assert!(publish(many(MAX_DESKTOP_TARGETS)).is_ok());
    assert!(publish(many(MAX_DESKTOP_TARGETS + 1)).is_err());
    assert!(publish(vec![target("workshop"), target("workshop")]).is_err());
    for id in ["", "Workshop", "../workshop", "work shop", "-workshop", &"a".repeat(49)] {
        assert!(publish(vec![target(id)]).is_err(), "{id:?}");
    }
    let foreign_panel = DesktopTarget {
        panel_id: "terminal-1".into(),
        ..target("workshop")
    };
    assert!(publish(vec![foreign_panel]).is_err());
}

#[test]
fn an_offline_home_has_no_desktops_to_open() {
    let node = |online| NodeSummary {
        node_id: if online { "on" } else { "off" }.into(),
        online,
        desktops: vec![target("workshop")],
        ..Default::default()
    };
    let payload = roundtrip(EnvelopePayload::BoardSummary(BoardSummary {
        store_id: "store".into(),
        nodes: vec![node(true), node(false)],
        ..Default::default()
    }))
    .expect("valid summary");
    let EnvelopePayload::BoardSummary(board) = payload else {
        panic!("unexpected payload");
    };
    assert_eq!(board.nodes[0].desktops.len(), 1);
    assert!(board.nodes[1].desktops.is_empty());
}

#[test]
fn open_desktop_takes_only_a_local_name_and_a_direct_desktop_id() {
    let send = |target_id: &str, panel_id: &str| {
        roundtrip(EnvelopePayload::ClientInput(ClientInput {
            device_id: "phone".into(),
            input_seq: 1,
            target_node_id: "home".into(),
            created_at_ms: 1,
            ttl_ms: 5_000,
            payload: Some(ClientInputPayload::BoardAction(BoardAction {
                action: Some(BoardActionKind::OpenDesktop(OpenDesktopAction {
                    target_id: target_id.into(),
                    panel_id: panel_id.into(),
                })),
            })),
            ..Default::default()
        }))
    };
    assert!(send("workshop", PANEL).is_ok());
    for (target_id, panel_id) in [
        ("", PANEL),
        ("user@workshop", PANEL),
        ("workshop", ""),
        ("workshop", "terminal-1"),
        ("workshop", "desktop-direct-1"),
    ] {
        assert!(send(target_id, panel_id).is_err(), "{target_id:?} {panel_id:?}");
    }
}
