use super::*;

#[test]
fn collect_dynamic_binding_updates_scopes_reserved_ids_by_provider() {
    let panels = vec![DynamicPanelBindingState {
        panel_id: PanelId(7),
        kind: PanelKind::Codex,
        cwd: "/repo".to_string(),
        launched_at_millis: 10,
        session_binding: None,
        recent_output: false,
    }];
    let reserved = HashSet::from([horizon_core::AgentSessionKey::new(PanelKind::Claude, "shared-session")]);
    let updates = collect_dynamic_binding_updates(&panels, &reserved, |_, _| {
        vec![horizon_core::AgentSessionRecord {
            kind: PanelKind::Codex,
            session_id: "shared-session".to_string(),
            cwd: Some("/repo".to_string()),
            label: None,
            updated_at: 12,
            interactive: true,
        }]
    });

    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].1.session_id, "shared-session");
}

#[test]
fn rebind_allows_equal_session_ids_from_different_providers() {
    let (_temp, mut app) = test_app();
    let workspace_id = app.board.create_workspace("test");
    let (command, args) = exiting_command();
    let shared_id = "shared-session";
    app.board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Claude,
                command: Some(command.clone()),
                args: args.clone(),
                resume: PanelResume::Last,
                session_binding: Some(AgentSessionBinding::new(
                    PanelKind::Claude,
                    shared_id.to_string(),
                    Some("/repo".to_string()),
                    None,
                    Some(42),
                )),
                ..PanelOptions::default()
            },
            workspace_id,
        )
        .expect("create Claude panel");
    let target_id = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Codex,
                command: Some(command),
                args,
                ..PanelOptions::default()
            },
            workspace_id,
        )
        .expect("create Codex panel");
    let binding = AgentSessionBinding::new(
        PanelKind::Codex,
        shared_id.to_string(),
        Some("/repo".to_string()),
        None,
        Some(43),
    );

    assert!(app.rebind_and_restart_panel_session(target_id, binding));
    assert_eq!(app.panels_to_restart, vec![target_id]);
}

#[test]
fn claude_fresh_and_last_panels_never_trigger_background_catalog_refreshes() {
    let ctx = Context::default();
    let (_temp, mut app) = test_app();
    let workspace_id = app.board.create_workspace("test");
    let (command, args) = exiting_command();
    for resume in [PanelResume::Fresh, PanelResume::Last] {
        let panel_id = app
            .board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some(command.clone()),
                    args: args.clone(),
                    resume,
                    ..PanelOptions::default()
                },
                workspace_id,
            )
            .expect("create Claude panel");
        app.board
            .panel_mut(panel_id)
            .expect("Claude panel")
            .set_agent_status(horizon_core::AgentStatus::Working);
    }

    app.maybe_refresh_session_catalog(&ctx);

    assert!(app.session_catalog_refresh.receiver.is_none());
    assert!(app.session_catalog_refresh.providers.is_empty());
}

#[test]
fn unbound_dynamic_panel_refreshes_only_its_provider_and_stops_when_idle_after_launch_window() {
    let ctx = Context::default();
    let (_temp, mut app) = test_app();
    let workspace_id = app.board.create_workspace("test");
    let (command, args) = exiting_command();
    let panel_id = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Codex,
                command: Some(command),
                args,
                resume: PanelResume::Fresh,
                ..PanelOptions::default()
            },
            workspace_id,
        )
        .expect("create Codex panel");

    app.maybe_refresh_session_catalog(&ctx);
    assert!(
        app.session_catalog_refresh.receiver.is_none(),
        "dynamic refresh must not launch a full all-provider catalog scan"
    );
    assert_eq!(app.session_catalog_refresh.providers.len(), 1);
    assert!(app.session_catalog_refresh.providers.contains_key(&PanelKind::Codex));

    app.session_catalog_refresh.providers.clear();
    app.session_catalog_refresh.picker_times.clear();
    app.board.panel_mut(panel_id).expect("Codex panel").launched_at_millis =
        horizon_core::current_unix_millis() - 31_000;

    app.maybe_refresh_session_catalog(&ctx);
    assert!(
        app.session_catalog_refresh.providers.is_empty(),
        "an idle unbound panel past the 30s launch window must stop polling"
    );

    app.board
        .panel_mut(panel_id)
        .expect("Codex panel")
        .set_agent_status(horizon_core::AgentStatus::Working);
    app.maybe_refresh_session_catalog(&ctx);
    assert!(
        app.session_catalog_refresh.providers.contains_key(&PanelKind::Codex),
        "new output on an unbound panel must resume provider-scoped discovery"
    );
}
