use horizon_sync_protocol::{
    Attention, BoardAction, BoardActionKind, BoardSummary, ClientInput, ClientInputPayload, ClosePanelAction,
    CloseWorkspaceAction, CreatePanelAction, CreateWorkspaceAction, DeviceRole, EnvelopePayload, FitPanelAction,
    InputOutcome, MAX_BOARD_ACTION_COMMAND_BYTES, MAX_COORDINATE_MAGNITUDE, MAX_SYNC_MACHINE_SESSIONS,
    MAX_SYNC_MACHINES, MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, MachineSessionSummary, MachineSummary, MovePanelAction,
    MoveWorkspaceAction, NodePublish, OpenMachinePanelAction, PanelKind, ProtocolValidationError, RenamePanelAction,
    RenameWorkspaceAction, SyncEnvelope, WireCodecError, authorize_input_for_role, decode_and_sanitize_envelope,
    encode_envelope, evaluate_node_input,
};
use prost::Message as _;

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    let clean = decode_and_sanitize_envelope(&bytes)?;
    Ok(clean.payload.expect("payload"))
}

fn board_action_input(action: BoardActionKind) -> ClientInput {
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 1,
        target_node_id: "home-node".into(),
        target_panel_id: String::new(),
        created_at_ms: 10_000,
        ttl_ms: 30_000,
        payload: Some(ClientInputPayload::BoardAction(BoardAction { action: Some(action) })),
    }
}

#[test]
fn machine_summary_has_no_ssh_secret_fields_and_roundtrips_with_sanitization() {
    let publish = NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 3,
        workspaces: Vec::new(),
        panels: Vec::new(),
        machines: vec![MachineSummary {
            node_id: String::new(),
            name: "gpu-box".into(),
            provider: "RunPod\x1b[31m\n".into(),
            size: "NVIDIA A40".into(),
            place: "EU-SE-1".into(),
            price_per_hour: "$0.59/h".into(),
            folder: "/workspace/app\x07".into(),
            status: "connected".into(),
            sessions: vec![MachineSessionSummary {
                session: "build_1".into(),
                attention: Attention::NeedsYou as i32,
                agent_kind: PanelKind::Codex as i32,
            }],
        }],
    };
    let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(publish)).expect("publish") else {
        panic!("expected NodePublish");
    };
    assert_eq!(clean.machines.len(), 1);
    let m = &clean.machines[0];
    assert_eq!(m.node_id, "home-node");
    assert_eq!(m.name, "gpu-box");
    assert_eq!(m.provider, "RunPod[31m");
    assert_eq!(m.folder, "/workspace/app");
    assert_eq!(m.sessions.len(), 1);
    assert_eq!(m.sessions[0].session, "build_1");
    assert_eq!(m.sessions[0].attention, Attention::NeedsYou as i32);
    assert_eq!(m.sessions[0].agent_kind, PanelKind::Codex as i32);

    // Verify proto schema itself contains no SSH secret/target fields in MachineSummary.
    let proto_src = include_str!("../proto/horizon_sync_v2.proto");
    let block = proto_src
        .split("message MachineSummary {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .expect("MachineSummary definition");
    for forbidden in [
        "host",
        "port",
        "user",
        "identity_file",
        "known_hosts_file",
        "proxy_jump",
    ] {
        assert!(
            !block.contains(forbidden),
            "MachineSummary must NEVER carry SSH credential or network target field '{forbidden}'"
        );
    }

    // Legacy BoardSummary without machines field still decodes cleanly.
    let legacy = BoardSummary {
        store_id: "store-1".into(),
        board_rev: 1,
        ..Default::default()
    };
    let decoded = BoardSummary::decode(legacy.encode_to_vec().as_slice()).expect("decode legacy");
    assert!(decoded.machines.is_empty());
}

#[test]
fn machine_summary_rejects_oversized_duplicate_and_malformed_entries() {
    // Exceeding MAX_SYNC_MACHINES fails.
    let too_many = (0..=MAX_SYNC_MACHINES)
        .map(|i| MachineSummary {
            node_id: "home-node".into(),
            name: format!("box-{i}"),
            ..Default::default()
        })
        .collect();
    let err = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        workspaces: Vec::new(),
        panels: Vec::new(),
        machines: too_many,
    }))
    .expect_err("too many machines");
    assert!(matches!(
        err,
        WireCodecError::Validation(ProtocolValidationError::CountExceeded("machines", _, _))
    ));

    // Duplicate case-insensitive machine name fails.
    let dup_err = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        workspaces: Vec::new(),
        panels: Vec::new(),
        machines: vec![
            MachineSummary {
                node_id: "home-node".into(),
                name: "gpu-box".into(),
                ..Default::default()
            },
            MachineSummary {
                node_id: "home-node".into(),
                name: "GPU-BOX".into(),
                ..Default::default()
            },
        ],
    }))
    .expect_err("duplicate machine");
    assert!(matches!(
        dup_err,
        WireCodecError::Validation(ProtocolValidationError::IdentityConflict("machines"))
    ));

    // Leading '-' machine name rejected (SSH option injection defense).
    assert!(
        roundtrip(EnvelopePayload::NodePublish(NodePublish {
            node_id: "home-node".into(),
            catalog_rev: 1,
            workspaces: Vec::new(),
            panels: Vec::new(),
            machines: vec![MachineSummary {
                node_id: "home-node".into(),
                name: "-oProxyCommand=id".into(),
                ..Default::default()
            }],
        }))
        .is_err()
    );

    // Exceeding MAX_SYNC_MACHINE_SESSIONS fails.
    let too_many_sessions = (0..=MAX_SYNC_MACHINE_SESSIONS)
        .map(|i| MachineSessionSummary {
            session: format!("sess-{i}"),
            attention: Attention::Idle as i32,
            agent_kind: PanelKind::Unspecified as i32,
        })
        .collect();
    assert!(
        roundtrip(EnvelopePayload::NodePublish(NodePublish {
            node_id: "home-node".into(),
            catalog_rev: 1,
            workspaces: Vec::new(),
            panels: Vec::new(),
            machines: vec![MachineSummary {
                node_id: "home-node".into(),
                name: "gpu-box".into(),
                sessions: too_many_sessions,
                ..Default::default()
            }],
        }))
        .is_err()
    );
}

#[test]
fn all_board_actions_roundtrip_with_empty_target_panel_id_and_require_full_role() {
    let actions = vec![
        BoardActionKind::CreatePanel(CreatePanelAction {
            workspace_id: "ws-1".into(),
            kind: PanelKind::Shell as i32,
            name: "Shell".into(),
            cwd: "/workspace".into(),
            command: "bash".into(),
        }),
        BoardActionKind::CreateWorkspace(CreateWorkspaceAction {
            name: "API".into(),
            cwd: "/srv/api".into(),
            color_idx: 2,
        }),
        BoardActionKind::ClosePanel(ClosePanelAction { panel_id: "p-1".into() }),
        BoardActionKind::RenamePanel(RenamePanelAction {
            panel_id: "p-1".into(),
            name: "Renamed".into(),
        }),
        BoardActionKind::MovePanel(MovePanelAction {
            panel_id: "p-1".into(),
            target_workspace_id: "ws-2".into(),
            position_x: 120.0,
            position_y: 80.0,
            width: 640.0,
            height: 400.0,
        }),
        BoardActionKind::CloseWorkspace(CloseWorkspaceAction {
            workspace_id: "ws-1".into(),
        }),
        BoardActionKind::RenameWorkspace(RenameWorkspaceAction {
            workspace_id: "ws-1".into(),
            name: "Backend".into(),
        }),
        BoardActionKind::MoveWorkspace(MoveWorkspaceAction {
            workspace_id: "ws-1".into(),
            position_x: 500.0,
            position_y: -100.0,
        }),
        BoardActionKind::OpenMachinePanel(OpenMachinePanelAction {
            machine_name: "gpu-box".into(),
            session: "train_1".into(),
            preset: "claude".into(),
            folder: "/workspace/ml".into(),
            workspace_id: "ws-1".into(),
        }),
        BoardActionKind::FitPanel(FitPanelAction {
            panel_id: "p-1".into(),
            rows: 40,
            cols: 120,
            release: false,
        }),
        BoardActionKind::FitPanel(FitPanelAction {
            panel_id: "p-1".into(),
            rows: 0,
            cols: 0,
            release: true,
        }),
    ];

    for action in actions {
        let inp = board_action_input(action);
        let EnvelopePayload::ClientInput(clean) =
            roundtrip(EnvelopePayload::ClientInput(inp)).expect("valid board action")
        else {
            panic!("expected ClientInput");
        };
        assert!(clean.target_panel_id.is_empty());
        assert_eq!(authorize_input_for_role(DeviceRole::Full, &clean), Ok(()));
        assert_eq!(
            authorize_input_for_role(DeviceRole::ViewAndApprove, &clean),
            Err(ProtocolValidationError::RoleDenied)
        );
        assert_eq!(
            evaluate_node_input(DeviceRole::ViewAndApprove, &clean, 10_500, true, None),
            InputOutcome::RoleDenied
        );
        assert_eq!(
            evaluate_node_input(DeviceRole::Full, &clean, 10_500, true, None),
            InputOutcome::Delivered
        );
        assert_eq!(
            evaluate_node_input(DeviceRole::Full, &clean, 50_000, true, None),
            InputOutcome::Expired
        );
    }

    // RawBytes still strictly requires non-empty target_panel_id.
    let raw_empty_panel = ClientInput {
        device_id: "away-1".into(),
        input_seq: 2,
        target_node_id: "home-node".into(),
        target_panel_id: String::new(),
        created_at_ms: 10_000,
        ttl_ms: 30_000,
        payload: Some(ClientInputPayload::RawBytes(b"ls\n".to_vec())),
    };
    assert!(roundtrip(EnvelopePayload::ClientInput(raw_empty_panel)).is_err());
}

#[test]
fn board_action_validation_rejects_malformed_bounds_and_geometry() {
    // Empty BoardAction oneof rejected.
    let empty = ClientInput {
        device_id: "away-1".into(),
        input_seq: 1,
        target_node_id: "home-node".into(),
        target_panel_id: String::new(),
        created_at_ms: 10_000,
        ttl_ms: 30_000,
        payload: Some(ClientInputPayload::BoardAction(BoardAction { action: None })),
    };
    assert!(roundtrip(EnvelopePayload::ClientInput(empty)).is_err());

    // FitPanel bounds: rows=0, cols=1, rows > MAX_TERMINAL_ROWS, cols > MAX_TERMINAL_COLS rejected.
    for (rows, cols) in [
        (0, 80),
        (24, 1),
        (MAX_TERMINAL_ROWS + 1, 80),
        (24, MAX_TERMINAL_COLS + 1),
    ] {
        let bad = board_action_input(BoardActionKind::FitPanel(FitPanelAction {
            panel_id: "p-1".into(),
            rows,
            cols,
            release: false,
        }));
        assert!(roundtrip(EnvelopePayload::ClientInput(bad)).is_err());
    }

    // MovePanel NaN or negative size rejected; large finite coords clamped.
    let nan_move = board_action_input(BoardActionKind::MovePanel(MovePanelAction {
        panel_id: "p-1".into(),
        target_workspace_id: String::new(),
        position_x: f32::NAN,
        position_y: 0.0,
        width: 500.0,
        height: 300.0,
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(nan_move)).is_err());

    let neg_size = board_action_input(BoardActionKind::MovePanel(MovePanelAction {
        panel_id: "p-1".into(),
        target_workspace_id: String::new(),
        position_x: 10.0,
        position_y: 10.0,
        width: -5.0,
        height: 300.0,
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(neg_size)).is_err());

    let huge_move = board_action_input(BoardActionKind::MoveWorkspace(MoveWorkspaceAction {
        workspace_id: "ws-1".into(),
        position_x: MAX_COORDINATE_MAGNITUDE * 5.0,
        position_y: -MAX_COORDINATE_MAGNITUDE * 5.0,
    }));
    let EnvelopePayload::ClientInput(clamped) = roundtrip(EnvelopePayload::ClientInput(huge_move)).expect("clamped")
    else {
        panic!("expected ClientInput");
    };
    let Some(ClientInputPayload::BoardAction(BoardAction {
        action: Some(BoardActionKind::MoveWorkspace(mw)),
    })) = clamped.payload
    else {
        panic!("expected MoveWorkspace");
    };
    assert!((mw.position_x - MAX_COORDINATE_MAGNITUDE).abs() <= f32::EPSILON);
    assert!((mw.position_y + MAX_COORDINATE_MAGNITUDE).abs() <= f32::EPSILON);
}

#[test]
fn board_action_validation_rejects_control_chars_and_invalid_machine_fields() {
    // Control characters in CreatePanel command or OpenMachinePanel fields rejected.
    let bad_cmd = board_action_input(BoardActionKind::CreatePanel(CreatePanelAction {
        workspace_id: "ws-1".into(),
        kind: PanelKind::Command as i32,
        name: "Bad".into(),
        cwd: String::new(),
        command: "ls\x1b]52;c;abc\x07".into(),
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(bad_cmd)).is_err());

    let long_cmd = board_action_input(BoardActionKind::CreatePanel(CreatePanelAction {
        workspace_id: "ws-1".into(),
        kind: PanelKind::Command as i32,
        name: "Long".into(),
        cwd: String::new(),
        command: "a".repeat(MAX_BOARD_ACTION_COMMAND_BYTES + 1),
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(long_cmd)).is_err());

    let bad_machine = board_action_input(BoardActionKind::OpenMachinePanel(OpenMachinePanelAction {
        machine_name: "-bad".into(),
        session: String::new(),
        preset: String::new(),
        folder: String::new(),
        workspace_id: String::new(),
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(bad_machine)).is_err());

    let bad_session = board_action_input(BoardActionKind::OpenMachinePanel(OpenMachinePanelAction {
        machine_name: "gpu-box".into(),
        session: "bad session\n".into(),
        preset: String::new(),
        folder: String::new(),
        workspace_id: String::new(),
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(bad_session)).is_err());

    let bad_folder = board_action_input(BoardActionKind::OpenMachinePanel(OpenMachinePanelAction {
        machine_name: "gpu-box".into(),
        session: String::new(),
        preset: "shell".into(),
        folder: "/tmp/\x00evil".into(),
        workspace_id: String::new(),
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(bad_folder)).is_err());

    // Empty rename name rejected.
    let empty_rename = board_action_input(BoardActionKind::RenamePanel(RenamePanelAction {
        panel_id: "p-1".into(),
        name: "   \x07  ".into(),
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(empty_rename)).is_err());
}
