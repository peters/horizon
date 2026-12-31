use std::time::{SystemTime, UNIX_EPOCH};

use horizon_sync_protocol::{
    ArrangeWorkspaceAction, Attention, BoardAction, BoardActionKind, BoardSummary, BrowserEngine,
    CAPABILITY_BROWSER_ENGINE_V1, ClientInput, ClientInputPayload, ClosePanelAction, CloseWorkspaceAction,
    CreatePanelAction, CreateWorkspaceAction, DeviceRole, EnvelopePayload, FitPanelAction, InputOutcome,
    MAX_BOARD_ACTION_COMMAND_BYTES, MAX_COORDINATE_MAGNITUDE, MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS,
    MAX_SYNC_MACHINE_SESSIONS, MAX_SYNC_MACHINES, MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS, MachineSessionSummary,
    MachineSummary, MovePanelAction, MoveWorkspaceAction, NodePublish, OpenMachinePanelAction, PanelKind,
    ProtocolValidationError, RenamePanelAction, RenameWorkspaceAction, RestartPanelAction, SetAgentModelAction,
    SetBrowserEngineAction, SyncEnvelope, WireCodecError, WorkspaceLayoutPreset, WorkspaceSummary,
    authorize_input_for_role, clamp_machine_timestamp_ms, decode_and_sanitize_envelope, encode_envelope,
    evaluate_node_input,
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
        ..ClientInput::default()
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
            started_at_ms: 1_700_000_000_000,
            last_agent_activity_ms: 1_700_000_060_000,
        }],
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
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
    assert_eq!(m.started_at_ms, 1_700_000_000_000);
    assert_eq!(m.last_agent_activity_ms, 1_700_000_060_000);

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
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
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
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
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
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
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
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
        }))
        .is_err()
    );
}

fn sample_board_actions() -> Vec<BoardActionKind> {
    vec![
        BoardActionKind::CreatePanel(CreatePanelAction {
            workspace_id: "ws-1".into(),
            kind: PanelKind::Shell as i32,
            name: "Shell".into(),
            cwd: "/workspace".into(),
            command: "bash".into(),
            browser_engine: 0,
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
        BoardActionKind::ArrangeWorkspace(ArrangeWorkspaceAction {
            workspace_id: "ws-1".into(),
            layout: WorkspaceLayoutPreset::Grid as i32,
        }),
        BoardActionKind::ArrangeWorkspace(ArrangeWorkspaceAction {
            workspace_id: "ws-1".into(),
            layout: WorkspaceLayoutPreset::Default as i32,
        }),
        BoardActionKind::SetAgentModel(SetAgentModelAction {
            panel_id: "p-1".into(),
            model_id: "gpt-6.2-sol".into(),
            effort: "high".into(),
            ..Default::default()
        }),
        BoardActionKind::SetBrowserEngine(SetBrowserEngineAction {
            panel_id: "br-1".into(),
            engine: BrowserEngine::Firefox as i32,
        }),
        BoardActionKind::RestartPanel(RestartPanelAction { panel_id: "p-1".into() }),
    ]
}

#[test]
fn restart_panel_action_keeps_its_panel_and_rejects_an_invalid_panel_id() {
    let inp = board_action_input(BoardActionKind::RestartPanel(RestartPanelAction {
        panel_id: "p-1".into(),
    }));
    let EnvelopePayload::ClientInput(clean) = roundtrip(EnvelopePayload::ClientInput(inp)).expect("valid restart")
    else {
        panic!("expected ClientInput");
    };
    let Some(ClientInputPayload::BoardAction(BoardAction {
        action: Some(BoardActionKind::RestartPanel(action)),
    })) = clean.payload
    else {
        panic!("expected RestartPanel");
    };
    assert_eq!(action.panel_id, "p-1");

    for bad_panel in ["", "-bad", "has space"] {
        let bad = board_action_input(BoardActionKind::RestartPanel(RestartPanelAction {
            panel_id: bad_panel.into(),
        }));
        let err = roundtrip(EnvelopePayload::ClientInput(bad)).expect_err("invalid panel id");
        assert!(matches!(
            err,
            WireCodecError::Validation(ProtocolValidationError::InvalidId(
                "board_action.restart_panel.panel_id"
            ))
        ));
    }
}

#[test]
fn all_board_actions_roundtrip_with_empty_target_panel_id_and_require_full_role() {
    for action in sample_board_actions() {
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
        ..ClientInput::default()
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
        ..ClientInput::default()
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
        browser_engine: 0,
    }));
    assert!(roundtrip(EnvelopePayload::ClientInput(bad_cmd)).is_err());

    let long_cmd = board_action_input(BoardActionKind::CreatePanel(CreatePanelAction {
        workspace_id: "ws-1".into(),
        kind: PanelKind::Command as i32,
        name: "Long".into(),
        cwd: String::new(),
        command: "a".repeat(MAX_BOARD_ACTION_COMMAND_BYTES + 1),
        browser_engine: 0,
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

#[test]
fn workspace_summary_layout_preset_golden_roundtrip_and_unknown_enum_sanitization() {
    for preset in [
        WorkspaceLayoutPreset::Unspecified,
        WorkspaceLayoutPreset::Default,
        WorkspaceLayoutPreset::Rows,
        WorkspaceLayoutPreset::Columns,
        WorkspaceLayoutPreset::Grid,
    ] {
        let ws = WorkspaceSummary {
            node_id: "home-node".into(),
            workspace_id: "ws-1".into(),
            name: "Main".into(),
            layout: preset as i32,
            ..Default::default()
        };
        let encoded = ws.encode_to_vec();
        if preset == WorkspaceLayoutPreset::Unspecified {
            // Proto3 omits default 0 field on the wire, matching older peers.
            assert!(!encoded.contains(&0x50));
        } else {
            // Field 10, wire type 0 (varint) => tag byte (10 << 3) | 0 = 0x50.
            assert!(
                encoded
                    .windows(2)
                    .any(|w| w == [0x50, u8::try_from(preset as i32).expect("preset byte")]),
                "expected golden field-10 tag 0x50 for {preset:?}"
            );
        }
        let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
            node_id: "home-node".into(),
            catalog_rev: 1,
            workspaces: vec![ws],
            panels: Vec::new(),
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
        }))
        .expect("publish with layout") else {
            panic!("expected NodePublish");
        };
        assert_eq!(clean.workspaces[0].layout, preset as i32);
    }

    // Unknown layout enum values sanitize to UNSPECIFIED (0) instead of failing the summary.
    for unknown in [99, -1] {
        let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
            node_id: "home-node".into(),
            catalog_rev: 2,
            workspaces: vec![WorkspaceSummary {
                node_id: "home-node".into(),
                workspace_id: "ws-1".into(),
                name: "Main".into(),
                layout: unknown,
                ..Default::default()
            }],
            panels: Vec::new(),
            machines: Vec::new(),
            agent_models: Vec::new(),
            pending_restart: None,
            health: None,
            desktops: Vec::new(),
            ..Default::default()
        }))
        .expect("unknown layout enum should sanitize") else {
            panic!("expected NodePublish");
        };
        assert_eq!(clean.workspaces[0].layout, WorkspaceLayoutPreset::Unspecified as i32);
    }

    // Old-peer compatibility: an extra unknown field on WorkspaceSummary is ignored cleanly.
    let mut bytes = WorkspaceSummary {
        node_id: "home-node".into(),
        workspace_id: "ws-1".into(),
        name: "Main".into(),
        layout: WorkspaceLayoutPreset::Rows as i32,
        ..Default::default()
    }
    .encode_to_vec();
    // Append unknown varint field 15 = 1 ((15 << 3) | 0 = 0x78).
    bytes.extend_from_slice(&[0x78, 0x01]);
    let decoded = WorkspaceSummary::decode(bytes.as_slice()).expect("decode with unknown field");
    assert_eq!(decoded.workspace_id, "ws-1");
    assert_eq!(decoded.layout, WorkspaceLayoutPreset::Rows as i32);
}

#[test]
fn arrange_workspace_action_golden_wire_validation_and_unknown_oneof_rejection() {
    let action = ArrangeWorkspaceAction {
        workspace_id: "ws-1".into(),
        layout: WorkspaceLayoutPreset::Columns as i32,
    };
    let ba = BoardAction {
        action: Some(BoardActionKind::ArrangeWorkspace(action.clone())),
    };
    let encoded = ba.encode_to_vec();
    // Field 11, wire type 2 (length-delimited) => tag byte (11 << 3) | 2 = 0x5A.
    assert_eq!(encoded.first().copied(), Some(0x5A));
    let decoded = BoardAction::decode(encoded.as_slice()).expect("decode golden arrange action");
    assert_eq!(decoded.action, Some(BoardActionKind::ArrangeWorkspace(action)));

    // Invalid workspace_id values rejected.
    for bad_ws in ["", "-leading-dash", "has space"] {
        let bad = board_action_input(BoardActionKind::ArrangeWorkspace(ArrangeWorkspaceAction {
            workspace_id: bad_ws.into(),
            layout: WorkspaceLayoutPreset::Rows as i32,
        }));
        let err = roundtrip(EnvelopePayload::ClientInput(bad)).expect_err("invalid workspace_id");
        assert!(matches!(
            err,
            WireCodecError::Validation(ProtocolValidationError::InvalidId(
                "board_action.arrange_workspace.workspace_id"
            ))
        ));
    }

    // UNSPECIFIED and unknown layout enum values rejected on ArrangeWorkspaceAction.
    for bad_layout in [WorkspaceLayoutPreset::Unspecified as i32, 99, -1] {
        let bad = board_action_input(BoardActionKind::ArrangeWorkspace(ArrangeWorkspaceAction {
            workspace_id: "ws-1".into(),
            layout: bad_layout,
        }));
        let err = roundtrip(EnvelopePayload::ClientInput(bad)).expect_err("invalid layout");
        assert!(matches!(
            err,
            WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
                "board_action.arrange_workspace.layout"
            ))
        ));
    }

    // Old-peer compatibility: an unknown BoardAction oneof field decodes to `action: None`
    // and is cleanly rejected by `decode_and_sanitize_envelope`.
    // Encode a ClientInput whose BoardAction (field 10) carries an unknown oneof field 31 (0xFA 0x01, len 2, "ok").
    let mut raw_client_input = ClientInput {
        device_id: "away-1".into(),
        input_seq: 9,
        target_node_id: "home-node".into(),
        target_panel_id: String::new(),
        created_at_ms: 10_000,
        ttl_ms: 30_000,
        payload: None,
        ..ClientInput::default()
    }
    .encode_to_vec();
    // ClientInput field 10 (board_action), length-delimited: tag = (10 << 3) | 2 = 0x52, len = 5, body = [0xFA, 0x01, 0x02, b'o', b'k'].
    raw_client_input.extend_from_slice(&[0x52, 0x05, 0xFA, 0x01, 0x02, b'o', b'k']);
    // Wrap inside SyncEnvelope field 20 (client_input): tag = (20 << 3) | 2 = 0xA2, 0x01.
    let mut raw_env = vec![0xA2, 0x01];
    prost::encoding::encode_varint(raw_client_input.len() as u64, &mut raw_env);
    raw_env.extend_from_slice(&raw_client_input);
    let err = decode_and_sanitize_envelope(&raw_env).expect_err("unknown BoardAction oneof must be rejected");
    assert!(matches!(
        err,
        WireCodecError::Validation(ProtocolValidationError::InvalidPayload("board_action"))
    ));
}

#[derive(Clone, PartialEq, prost::Message)]
struct LegacyMachineSummary {
    #[prost(string, tag = "1")]
    node_id: String,
    #[prost(string, tag = "2")]
    name: String,
    #[prost(string, tag = "3")]
    provider: String,
    #[prost(string, tag = "4")]
    size: String,
    #[prost(string, tag = "5")]
    place: String,
    #[prost(string, tag = "6")]
    price_per_hour: String,
    #[prost(string, tag = "7")]
    folder: String,
    #[prost(string, tag = "8")]
    status: String,
    #[prost(message, repeated, tag = "9")]
    sessions: Vec<MachineSessionSummary>,
}

#[test]
fn machine_summary_activity_timestamps_roundtrip_clamp_future_and_old_peer_compat() {
    let now_ms = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_millis(),
    )
    .expect("u64 ms");

    // Deterministic clamp boundary checks.
    assert_eq!(clamp_machine_timestamp_ms(0, now_ms), 0);
    assert_eq!(clamp_machine_timestamp_ms(now_ms, now_ms), now_ms);
    let max_allowed = now_ms.saturating_add(MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS);
    assert_eq!(clamp_machine_timestamp_ms(max_allowed, now_ms), max_allowed);
    assert_eq!(clamp_machine_timestamp_ms(max_allowed.saturating_add(1), now_ms), 0);
    assert_eq!(clamp_machine_timestamp_ms(u64::MAX, now_ms), 0);

    // Golden wire tags: field 10 varint = 0x50, field 11 varint = 0x58; omitted when 0.
    let zero_machine = MachineSummary {
        node_id: "home-node".into(),
        name: "gpu-zero".into(),
        ..Default::default()
    };
    let zero_bytes = zero_machine.encode_to_vec();
    assert!(!zero_bytes.contains(&0x50));
    assert!(!zero_bytes.contains(&0x58));

    let started = now_ms.saturating_sub(3_600_000);
    let active = now_ms.saturating_sub(60_000);
    let populated = MachineSummary {
        node_id: "home-node".into(),
        name: "gpu-live".into(),
        provider: "RunPod".into(),
        started_at_ms: started,
        last_agent_activity_ms: active,
        ..Default::default()
    };
    let populated_bytes = populated.encode_to_vec();
    assert!(populated_bytes.contains(&0x50), "expected field-10 tag 0x50");
    assert!(populated_bytes.contains(&0x58), "expected field-11 tag 0x58");

    // Old peer receiver ignores fields 10 and 11 cleanly.
    let legacy_decoded = LegacyMachineSummary::decode(populated_bytes.as_slice()).expect("old peer decode");
    assert_eq!(legacy_decoded.name, "gpu-live");
    assert_eq!(legacy_decoded.provider, "RunPod");

    // Old peer sender (without fields 10 and 11) decodes with 0 on new receiver.
    let legacy_bytes = legacy_decoded.encode_to_vec();
    let new_decoded = MachineSummary::decode(legacy_bytes.as_slice()).expect("new peer decode");
    assert_eq!(new_decoded.started_at_ms, 0);
    assert_eq!(new_decoded.last_agent_activity_ms, 0);

    // Receiver-side sanitize clamps future timestamps beyond skew to 0 on both NodePublish and BoardSummary.
    let future_ts = now_ms.saturating_add(MAX_MACHINE_TIMESTAMP_FUTURE_SKEW_MS + 60_000);
    let machines = vec![
        populated,
        MachineSummary {
            node_id: "home-node".into(),
            name: "gpu-future".into(),
            started_at_ms: future_ts,
            last_agent_activity_ms: u64::MAX,
            ..Default::default()
        },
        MachineSummary {
            node_id: "home-node".into(),
            name: "gpu-unknown".into(),
            started_at_ms: 0,
            last_agent_activity_ms: 0,
            ..Default::default()
        },
    ];
    let EnvelopePayload::NodePublish(clean_pub) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        workspaces: Vec::new(),
        panels: Vec::new(),
        machines: machines.clone(),
        agent_models: Vec::new(),
        pending_restart: None,
        health: None,
        desktops: Vec::new(),
        ..Default::default()
    }))
    .expect("node publish") else {
        panic!("expected NodePublish");
    };
    assert_eq!(clean_pub.machines[0].started_at_ms, started);
    assert_eq!(clean_pub.machines[0].last_agent_activity_ms, active);
    assert_eq!(clean_pub.machines[1].started_at_ms, 0);
    assert_eq!(clean_pub.machines[1].last_agent_activity_ms, 0);
    assert_eq!(clean_pub.machines[2].started_at_ms, 0);
    assert_eq!(clean_pub.machines[2].last_agent_activity_ms, 0);

    let EnvelopePayload::BoardSummary(clean_board) = roundtrip(EnvelopePayload::BoardSummary(BoardSummary {
        store_id: "store-1".into(),
        board_rev: 2,
        machines,
        ..Default::default()
    }))
    .expect("board summary") else {
        panic!("expected BoardSummary");
    };
    assert_eq!(clean_board.machines[0].started_at_ms, started);
    assert_eq!(clean_board.machines[0].last_agent_activity_ms, active);
    assert_eq!(clean_board.machines[1].started_at_ms, 0);
    assert_eq!(clean_board.machines[1].last_agent_activity_ms, 0);
}

#[test]
fn sync_browser_engine_board_actions_roundtrip_and_validate() {
    assert_eq!(CAPABILITY_BROWSER_ENGINE_V1, "browser-engine-v1");

    // CreatePanelAction preserves Chromium/Firefox/Unspecified and maps unknown engine to Unspecified.
    for (input_engine, expected_engine) in [
        (BrowserEngine::Unspecified as i32, BrowserEngine::Unspecified as i32),
        (BrowserEngine::Chromium as i32, BrowserEngine::Chromium as i32),
        (BrowserEngine::Firefox as i32, BrowserEngine::Firefox as i32),
        (99, BrowserEngine::Unspecified as i32),
        (-3, BrowserEngine::Unspecified as i32),
    ] {
        let inp = board_action_input(BoardActionKind::CreatePanel(CreatePanelAction {
            workspace_id: "ws-1".into(),
            kind: PanelKind::Browser as i32,
            name: "Browser".into(),
            cwd: String::new(),
            command: String::new(),
            browser_engine: input_engine,
        }));
        let EnvelopePayload::ClientInput(clean) =
            roundtrip(EnvelopePayload::ClientInput(inp)).expect("create browser panel")
        else {
            panic!("expected ClientInput");
        };
        let Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::CreatePanel(cp)),
        })) = clean.payload
        else {
            panic!("expected CreatePanel");
        };
        assert_eq!(cp.browser_engine, expected_engine);
    }

    // SetBrowserEngineAction accepts Chromium and Firefox and requires Full role.
    for engine in [BrowserEngine::Chromium, BrowserEngine::Firefox] {
        let inp = board_action_input(BoardActionKind::SetBrowserEngine(SetBrowserEngineAction {
            panel_id: "br-1".into(),
            engine: engine as i32,
        }));
        assert_eq!(
            authorize_input_for_role(DeviceRole::ViewAndApprove, &inp),
            Err(ProtocolValidationError::RoleDenied)
        );
        assert!(authorize_input_for_role(DeviceRole::Full, &inp).is_ok());
        let EnvelopePayload::ClientInput(clean) =
            roundtrip(EnvelopePayload::ClientInput(inp)).expect("valid set_browser_engine")
        else {
            panic!("expected ClientInput");
        };
        let Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::SetBrowserEngine(act)),
        })) = clean.payload
        else {
            panic!("expected SetBrowserEngine");
        };
        assert_eq!(act.panel_id, "br-1");
        assert_eq!(act.engine, engine as i32);
    }

    // Unspecified and unknown engine values are rejected on SetBrowserEngineAction.
    for bad_engine in [BrowserEngine::Unspecified as i32, 99, -1] {
        let bad = board_action_input(BoardActionKind::SetBrowserEngine(SetBrowserEngineAction {
            panel_id: "br-1".into(),
            engine: bad_engine,
        }));
        let err = roundtrip(EnvelopePayload::ClientInput(bad)).expect_err("invalid engine");
        assert!(matches!(
            err,
            WireCodecError::Validation(ProtocolValidationError::InvalidPayload(
                "board_action.set_browser_engine.engine"
            ))
        ));
    }

    // Invalid panel_id values are rejected on SetBrowserEngineAction.
    for bad_panel in ["", "-bad", "has space"] {
        let bad = board_action_input(BoardActionKind::SetBrowserEngine(SetBrowserEngineAction {
            panel_id: bad_panel.into(),
            engine: BrowserEngine::Chromium as i32,
        }));
        let err = roundtrip(EnvelopePayload::ClientInput(bad)).expect_err("invalid panel_id");
        assert!(matches!(
            err,
            WireCodecError::Validation(ProtocolValidationError::InvalidId(
                "board_action.set_browser_engine.panel_id"
            ))
        ));
    }
}
