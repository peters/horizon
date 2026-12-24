use horizon_sync_protocol::{
    AgentEffortOption, AgentModelCatalog, AgentModelOption, BoardSummary, EnvelopePayload, MAX_AGENT_BADGE_CHARS,
    MAX_AGENT_MODELS, MAX_AGENT_NOTICE_CHARS, NodePublish, PanelKind, PanelSummary, ProtocolValidationError,
    SyncEnvelope, WireCodecError, decode_and_sanitize_envelope, encode_envelope, is_valid_agent_effort,
    is_valid_agent_model_id,
};

fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, WireCodecError> {
    let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
    let clean = decode_and_sanitize_envelope(&bytes)?;
    Ok(clean.payload.expect("payload"))
}

fn model(id: &str, efforts: &[&str], default_effort: &str) -> AgentModelOption {
    AgentModelOption {
        id: id.into(),
        label: format!("{id} label"),
        description: "Fast model".into(),
        efforts: efforts.iter().map(|e| (*e).to_string()).collect(),
        default_effort: default_effort.into(),
        ..AgentModelOption::default()
    }
}

fn publish(catalogs: Vec<AgentModelCatalog>) -> Result<EnvelopePayload, WireCodecError> {
    roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        agent_models: catalogs,
        ..NodePublish::default()
    }))
}

fn catalog(kind: PanelKind, models: Vec<AgentModelOption>) -> AgentModelCatalog {
    AgentModelCatalog {
        node_id: String::new(),
        kind: kind as i32,
        models,
        fetched_at_ms: 42,
    }
}

fn validation(err: WireCodecError) -> ProtocolValidationError {
    match err {
        WireCodecError::Validation(inner) => inner,
        other => panic!("expected validation error, got {other:?}"),
    }
}

#[test]
fn agent_model_catalog_roundtrips_in_publish_and_summary_with_owner_and_label_fill() {
    let mut unlabeled = model("gpt-6.2-sol", &["low", "high"], "high");
    unlabeled.label = " \u{7}".into();
    let EnvelopePayload::NodePublish(clean) = publish(vec![
        catalog(PanelKind::Codex, vec![unlabeled, model("gpt-6-luna", &[], "")]),
        catalog(PanelKind::Claude, vec![model("opus", &["low", "max"], "max")]),
    ])
    .expect("valid publish") else {
        panic!("node publish");
    };
    assert_eq!(clean.agent_models.len(), 2);
    assert!(clean.agent_models.iter().all(|c| c.node_id == "home-node"));
    let codex = &clean.agent_models[0];
    assert_eq!(codex.models[0].label, "gpt-6.2-sol");
    assert_eq!(codex.models[0].default_effort, "high");
    assert_eq!(codex.models[1].efforts, Vec::<String>::new());

    let summary = BoardSummary {
        store_id: "store-1".into(),
        agent_models: clean.agent_models.clone(),
        ..BoardSummary::default()
    };
    let EnvelopePayload::BoardSummary(back) = roundtrip(EnvelopePayload::BoardSummary(summary)).expect("summary")
    else {
        panic!("board summary");
    };
    assert_eq!(back.agent_models, clean.agent_models);

    let legacy = BoardSummary {
        store_id: "store-1".into(),
        ..BoardSummary::default()
    };
    let EnvelopePayload::BoardSummary(old) = roundtrip(EnvelopePayload::BoardSummary(legacy)).expect("legacy") else {
        panic!("board summary");
    };
    assert_eq!(old.agent_models, Vec::new());
}

#[test]
fn agent_model_catalog_clears_a_default_effort_that_is_not_offered() {
    let EnvelopePayload::NodePublish(clean) = publish(vec![catalog(
        PanelKind::Agy,
        vec![model("gemini-4-neon", &["low"], "ultra")],
    )])
    .expect("publish") else {
        panic!("node publish");
    };
    assert_eq!(clean.agent_models[0].models[0].default_effort, "");
}

#[test]
fn agent_model_catalog_rejects_unsafe_ids_duplicates_foreign_owner_and_non_agent_kinds() {
    let long = "a".repeat(97);
    for bad in ["", "-m", "gpt--x", "gpt 6", "gpt;rm", "ünïcode", long.as_str()] {
        assert!(!is_valid_agent_model_id(bad), "{bad:?} must be refused");
        let err = publish(vec![catalog(PanelKind::Codex, vec![model(bad, &[], "")])]).expect_err("bad id");
        assert_eq!(
            validation(err),
            ProtocolValidationError::InvalidId("agent_models.model.id")
        );
    }
    for good in ["opus", "gpt-6.2-sol", "claude-opus-5-5", "provider/model:tag"] {
        assert!(is_valid_agent_model_id(good), "{good:?} must be accepted");
    }
    for bad in ["", "-x", "High", "x y", "--reasoning"] {
        assert!(!is_valid_agent_effort(bad), "{bad:?} must be refused");
    }
    let err = publish(vec![catalog(PanelKind::Codex, vec![model("gpt", &["Low"], "")])]).expect_err("bad effort");
    assert_eq!(
        validation(err),
        ProtocolValidationError::InvalidId("agent_models.effort")
    );

    let err = publish(vec![catalog(
        PanelKind::Codex,
        vec![model("gpt", &[], ""), model("gpt", &[], "")],
    )])
    .expect_err("duplicate model");
    assert_eq!(
        validation(err),
        ProtocolValidationError::IdentityConflict("agent_models.models")
    );

    let err = publish(vec![
        catalog(PanelKind::Codex, Vec::new()),
        catalog(PanelKind::Codex, Vec::new()),
    ])
    .expect_err("duplicate kind");
    assert_eq!(
        validation(err),
        ProtocolValidationError::IdentityConflict("agent_models")
    );

    let mut foreign = catalog(PanelKind::Codex, Vec::new());
    foreign.node_id = "other-node".into();
    let err = publish(vec![foreign]).expect_err("foreign owner");
    assert_eq!(
        validation(err),
        ProtocolValidationError::IdentityConflict("agent_models.node_id")
    );

    for kind in [PanelKind::Shell, PanelKind::Browser, PanelKind::Unspecified] {
        let err = publish(vec![catalog(kind, Vec::new())]).expect_err("not an agent");
        assert_eq!(
            validation(err),
            ProtocolValidationError::InvalidPayload("agent_models.kind")
        );
    }
    let mut unknown = catalog(PanelKind::Codex, Vec::new());
    unknown.kind = 999;
    let err = publish(vec![unknown]).expect_err("unknown kind");
    assert_eq!(
        validation(err),
        ProtocolValidationError::InvalidPayload("agent_models.kind")
    );

    let many = (0..=MAX_AGENT_MODELS)
        .map(|i| model(&format!("m{i}"), &[], ""))
        .collect();
    let err = publish(vec![catalog(PanelKind::Codex, many)]).expect_err("too many models");
    assert!(matches!(
        validation(err),
        ProtocolValidationError::CountExceeded("agent_models.models", _, MAX_AGENT_MODELS)
    ));
}

fn set_model_input(panel_id: &str, model_id: &str, effort: &str) -> horizon_sync_protocol::ClientInput {
    use horizon_sync_protocol::{BoardAction, BoardActionKind, ClientInput, ClientInputPayload, SetAgentModelAction};
    ClientInput {
        device_id: "away-1".into(),
        input_seq: 1,
        target_node_id: "home-node".into(),
        target_panel_id: String::new(),
        created_at_ms: 10_000,
        ttl_ms: 30_000,
        payload: Some(ClientInputPayload::BoardAction(BoardAction {
            action: Some(BoardActionKind::SetAgentModel(SetAgentModelAction {
                panel_id: panel_id.into(),
                model_id: model_id.into(),
                effort: effort.into(),
                ..Default::default()
            })),
        })),
        ..ClientInput::default()
    }
}

#[test]
fn set_agent_model_action_accepts_catalog_values_and_refuses_option_like_or_spaced_text() {
    for (model, effort) in [("opus", "max"), ("gpt-6.2-sol", ""), ("gemini-4-neon", "xhigh")] {
        roundtrip(EnvelopePayload::ClientInput(set_model_input("p-1", model, effort))).expect("valid action");
    }
    for (panel, model, effort, field) in [
        ("p-1", "-m", "high", "board_action.set_agent_model.model_id"),
        ("p-1", "opus hello", "", "board_action.set_agent_model.model_id"),
        ("p-1", "", "", "board_action.set_agent_model.model_id"),
        ("p-1", "opus", "--reasoning=max", "board_action.set_agent_model.effort"),
        ("p-1", "opus", "high now", "board_action.set_agent_model.effort"),
        ("", "opus", "high", "board_action.set_agent_model.panel_id"),
    ] {
        let err = roundtrip(EnvelopePayload::ClientInput(set_model_input(panel, model, effort))).expect_err("refused");
        assert_eq!(
            validation(err),
            ProtocolValidationError::InvalidId(field),
            "{model:?} {effort:?}"
        );
    }
}

#[test]
fn agent_model_picker_fields_are_capped_and_levels_follow_the_listed_efforts() {
    let effort = |id: &str, label: &str, badge: &str, warning: bool| AgentEffortOption {
        id: id.into(),
        label: label.into(),
        badge: badge.into(),
        badge_warning: warning,
    };
    let mut option = model("claude-opus-9-1", &["low", "max"], "low");
    option.more = true;
    option.badge = format!("Until March 3\u{7}{}", "x".repeat(200));
    option.notice = "n".repeat(1_000);
    option.effort_description = " Higher effort takes longer. ".into();
    option.effort_options = vec![
        effort("max", "Max", "3x usage", true),
        effort("ultra", "Ultra", "", false),
        effort("low", "", "", true),
    ];
    let EnvelopePayload::NodePublish(clean) =
        publish(vec![catalog(PanelKind::Claude, vec![option])]).expect("valid publish")
    else {
        panic!("node publish");
    };
    let clean = &clean.agent_models[0].models[0];
    assert!(clean.more);
    assert!(clean.badge.starts_with("Until March 3x"));
    assert_eq!(clean.badge.chars().count(), MAX_AGENT_BADGE_CHARS);
    assert_eq!(clean.notice.chars().count(), MAX_AGENT_NOTICE_CHARS);
    assert_eq!(clean.effort_description, "Higher effort takes longer.");
    assert_eq!(
        clean.effort_options,
        [effort("low", "low", "", false), effort("max", "Max", "3x usage", true)],
        "levels follow `efforts`, an unlisted level goes, an empty label takes the ID and a warning needs a tag"
    );
}

#[test]
fn panel_summary_keeps_a_real_context_use_and_clears_an_impossible_one() {
    let now_ms = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("time");
    let warm_end = now_ms + 240_000;
    let impossible_end = now_ms + 2 * 86_400_000;
    let panel = |id: &str, tokens: u64, end: u64| PanelSummary {
        node_id: "home-node".into(),
        panel_id: id.into(),
        workspace_id: "ws-1".into(),
        name: "Agent".into(),
        kind: PanelKind::Claude as i32,
        agent_context_tokens: tokens,
        agent_cache_expires_at_ms: end,
        ..PanelSummary::default()
    };
    let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        panels: vec![
            panel("p1", 230_677, warm_end),
            panel("p2", 230_677, 1_000),
            panel("p3", 230_677, impossible_end),
            panel("p4", horizon_sync_protocol::MAX_AGENT_CONTEXT_TOKENS + 1, warm_end),
            panel("p5", 0, warm_end),
        ],
        ..NodePublish::default()
    }))
    .expect("publish") else {
        panic!("expected NodePublish");
    };
    let shown: Vec<(u64, u64)> = clean
        .panels
        .iter()
        .map(|p| (p.agent_context_tokens, p.agent_cache_expires_at_ms))
        .collect();
    assert_eq!(
        shown,
        [(230_677, warm_end), (230_677, 1_000), (230_677, 0), (0, 0), (0, 0)]
    );
}

#[test]
fn panel_summary_keeps_a_valid_model_in_use_and_clears_an_unsafe_one() {
    let panel = |id: &str, model: &str, effort: &str| PanelSummary {
        node_id: "home-node".into(),
        panel_id: id.into(),
        workspace_id: "ws-1".into(),
        name: "Agent".into(),
        kind: PanelKind::Claude as i32,
        agent_model: model.into(),
        agent_effort: effort.into(),
        ..PanelSummary::default()
    };
    let EnvelopePayload::NodePublish(clean) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
        node_id: "home-node".into(),
        catalog_rev: 1,
        panels: vec![
            panel("p1", "claude-opus-5-5", "high"),
            panel("p2", "--model x", "high"),
            panel("p3", "gpt-6.2-astra", "Very High"),
            panel("p4", "", "max"),
        ],
        ..NodePublish::default()
    }))
    .expect("publish") else {
        panic!("expected NodePublish");
    };
    let shown: Vec<(&str, &str)> = clean
        .panels
        .iter()
        .map(|p| (p.agent_model.as_str(), p.agent_effort.as_str()))
        .collect();
    assert_eq!(
        shown,
        [("claude-opus-5-5", "high"), ("", ""), ("gpt-6.2-astra", ""), ("", "")]
    );
}

#[test]
fn set_agent_model_action_can_wait_for_the_agent_or_keep_the_model_in_use() {
    use horizon_sync_protocol::{BoardActionKind, ClientInputPayload, SetAgentModelAction, SetAgentModelWait};
    let sent = |model: &str, effort: &str, wait: i32| {
        let mut input = set_model_input("p-1", model, effort);
        let Some(ClientInputPayload::BoardAction(board)) = &mut input.payload else {
            panic!("expected a board action");
        };
        board.action = Some(BoardActionKind::SetAgentModel(SetAgentModelAction {
            panel_id: "p-1".into(),
            model_id: model.into(),
            effort: effort.into(),
            wait,
        }));
        input
    };
    for (model, effort, wait) in [
        ("sonnet", "medium", SetAgentModelWait::Now),
        ("sonnet", "medium", SetAgentModelWait::WhenDone),
        ("", "", SetAgentModelWait::KeepCurrent),
    ] {
        let input = sent(model, effort, wait as i32);
        let clean = roundtrip(EnvelopePayload::ClientInput(input.clone())).expect("valid action");
        assert_eq!(clean, EnvelopePayload::ClientInput(input), "{wait:?}");
    }
    assert_eq!(horizon_sync_protocol::InputOutcome::Waiting as i32, 10);
    let wait = ProtocolValidationError::InvalidPayload("board_action.set_agent_model.wait");
    let model = ProtocolValidationError::InvalidId("board_action.set_agent_model.model_id");
    for (input, expected) in [
        (sent("sonnet", "", SetAgentModelWait::KeepCurrent as i32), &wait),
        (sent("", "high", SetAgentModelWait::KeepCurrent as i32), &wait),
        (sent("sonnet", "", 3), &wait),
        (sent("", "", SetAgentModelWait::WhenDone as i32), &model),
    ] {
        let err = roundtrip(EnvelopePayload::ClientInput(input)).expect_err("refused");
        assert_eq!(&validation(err), expected);
    }
}

#[test]
fn panel_summary_keeps_a_model_change_that_a_device_can_show() {
    use horizon_sync_protocol::{AgentModelWait, AgentModelWaitState, MAX_AGENT_NOTICE_CHARS};
    let shown = |wait: AgentModelWait| {
        let EnvelopePayload::NodePublish(mut clean) = roundtrip(EnvelopePayload::NodePublish(NodePublish {
            node_id: "home-node".into(),
            catalog_rev: 1,
            panels: vec![PanelSummary {
                node_id: "home-node".into(),
                panel_id: "p-1".into(),
                workspace_id: "ws-1".into(),
                name: "Agent".into(),
                kind: PanelKind::Claude as i32,
                agent_model_wait: Some(wait),
                ..PanelSummary::default()
            }],
            ..NodePublish::default()
        }))
        .expect("publish") else {
            panic!("expected NodePublish");
        };
        clean.panels.remove(0).agent_model_wait
    };
    let wait = |model: &str, effort: &str, state: i32, detail: &str| AgentModelWait {
        model_id: model.into(),
        effort: effort.into(),
        state,
        detail: detail.into(),
        change_id: 1_766_000_000_000,
    };
    let (waiting, failed) = (AgentModelWaitState::Waiting as i32, AgentModelWaitState::Failed as i32);

    let valid = wait("sonnet", "medium", waiting, "");
    assert_eq!(shown(valid.clone()), Some(valid));
    let with_reason = wait("sonnet", "", failed, "The agent ended.");
    assert_eq!(shown(with_reason.clone()), Some(with_reason));

    assert_eq!(
        shown(wait("sonnet", "Very High", waiting, "not a failure")),
        Some(wait("sonnet", "", waiting, "")),
        "an unsafe level and a reason without a failure go away"
    );
    let long = shown(wait("sonnet", "", failed, &"x\u{1b}".repeat(1_000))).expect("failure");
    assert!(long.detail.chars().count() <= MAX_AGENT_NOTICE_CHARS && !long.detail.contains('\u{1b}'));

    assert_eq!(shown(wait("--model x", "", waiting, "")), None);
    assert_eq!(
        shown(wait("sonnet", "", AgentModelWaitState::Unspecified as i32, "")),
        None
    );
    assert_eq!(shown(wait("sonnet", "", 6, "")), None, "a state from a newer home");
}
