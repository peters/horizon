use super::*;

#[test]
fn browser_routes_only_affect_new_workspace_templates() {
    let mut config = Config::from_yaml(
        "workspaces: [{name: lab, terminals: [{name: Web, kind: browser}]}]
browser_routes: [{name: office, proxy: 'http://proxy.test:8080'}]",
    )
    .expect("legacy settings");
    config.browser.profile_root = Some("profiles".into());
    let original = RuntimeState::from_config(&config);
    config.browser_routes.select_default("office").expect("default");
    let routed = RuntimeState::from_config(&config);
    config.browser_routes.0[0].proxy = "http://replacement.test:8080".into();
    config.browser_routes.select_default("direct").expect("direct");
    let restore = |state: &RuntimeState| {
        let options = state.workspaces[0].panels[0].to_panel_options(&config.browser);
        options.browser_config.expect("browser")
    };
    assert_eq!(restore(&original).egress_route, None);
    let restored = restore(&routed);
    assert_eq!(restored.profile_root, config.browser.profile_root);
    assert_eq!(restored.egress_route.as_deref(), Some("office"));
    assert_eq!(restored.egress.expect("proxy").proxy, "http://proxy.test:8080");
    assert_eq!(restore(&RuntimeState::from_config(&config)).egress, None);
}

#[test]
fn browser_routes_refuse_incompatible_template_panels() {
    use crate::browser::BackendKind;

    let mut config = Config::from_yaml(
        "workspaces:
  - name: lab
    terminals: [{name: Web, kind: browser}, {name: Shell}]
  - name: web
    terminals: [{name: Other, kind: browser}]
browser_routes: [{name: office, proxy: 'https://proxy.test:443', default: true}]",
    )
    .expect("workspace templates");
    for backend in [BackendKind::SafariWebDriver, BackendKind::FirefoxBidi] {
        config.browser.backend = backend;
        let state = RuntimeState::from_config(&config);
        assert_eq!(state.workspaces.len(), 2);
        assert_eq!(state.panel_count(), 1);
        assert_eq!(state.workspaces[0].panels[0].name, "Shell");
        assert!(state.workspaces[1].panels.is_empty());
    }
    config.browser_routes.0[0].proxy = "socks5://proxy.test:1080".into();
    config.browser.backend = BackendKind::SafariWebDriver;
    assert_eq!(RuntimeState::from_config(&config).panel_count(), 1);
    config.browser.backend = BackendKind::FirefoxBidi;
    let state = RuntimeState::from_config(&config);
    assert_eq!(state.panel_count(), 3);
    for workspace in &state.workspaces {
        let profile = workspace.panels[0].browser_profile.as_ref().expect("routed browser");
        assert_eq!(profile.backend, Some(BackendKind::FirefoxBidi));
        assert_eq!(profile.route.as_ref().expect("route").name, "office");
    }
    assert!(state.workspaces[0].panels[1].browser_profile.is_none());
}

#[test]
fn from_board_records_each_browser_launch_profile_root() {
    let temp = tempfile::tempdir().expect("temporary profile root");
    let launched_root = temp.path().join("launched-profiles");
    let mut board = Board::new();
    let workspace = board.create_workspace("browser");
    board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Browser,
                local_id: Some("saved-browser".to_string()),
                visible: false,
                browser_config: Some(crate::browser::BrowserConfig {
                    command: Some(temp.path().join("missing-chrome").display().to_string()),
                    profile_root: Some(launched_root.clone()),
                    ..crate::browser::BrowserConfig::default()
                }),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("Browser panel state should start");

    let state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    let saved = &state.workspaces[0].panels[0];

    assert_eq!(saved.name_is_custom, Some(false));
    assert_eq!(
        saved.browser_profile.as_ref().and_then(|profile| profile.root.as_ref()),
        Some(&launched_root)
    );
    assert!(saved.browser_profile.as_ref().is_some_and(|profile| profile.hidden));
    assert!(
        !saved
            .to_panel_options(&crate::browser::BrowserConfig::default())
            .visible
    );
    board.shutdown_terminal_panels();
}

#[test]
fn a_browser_hidden_only_for_its_clouds_disposal_is_saved_as_it_was() {
    let temp = tempfile::tempdir().expect("temporary profile root");
    let mut board = Board::new();
    let workspace = board.create_workspace("browser");
    let browser = board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Browser,
                local_id: Some("cloud-browser".to_string()),
                visible: true,
                browser_config: Some(crate::browser::BrowserConfig {
                    command: Some(temp.path().join("missing-chrome").display().to_string()),
                    profile_root: Some(temp.path().join("profiles")),
                    ..crate::browser::BrowserConfig::default()
                }),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("Browser panel state should start");
    let hidden = |board: &Board| {
        RuntimeState::from_board(board, WindowConfig::default(), CanvasViewState::default()).workspaces[0].panels[0]
            .browser_profile
            .as_ref()
            .is_some_and(|profile| profile.hidden)
    };
    assert!(!hidden(&board));

    assert!(board.hide_for_disposal(browser));
    assert!(
        !hidden(&board),
        "quitting during a disposal must not save a visible browser as hidden"
    );

    board.end_disposal_hiding(browser, false);
    assert!(
        hidden(&board),
        "once the hiding ends without showing it, it is simply hidden"
    );
    board.shutdown_terminal_panels();
}

#[test]
fn empty_committed_browser_url_overrides_the_requested_command() {
    let panel = PanelState {
        kind: PanelKind::Browser,
        command: Some("https://requested.example".to_string()),
        browser_url: Some(String::new()),
        ..PanelState::default()
    };

    let options = panel.to_panel_options(&crate::browser::BrowserConfig::default());

    assert_eq!(options.command.as_deref(), Some(""));
}

#[test]
fn generated_panel_name_metadata_survives_yaml_roundtrip() {
    let state = RuntimeState {
        workspaces: vec![WorkspaceState {
            panels: vec![PanelState {
                name: "127.0.0.1".to_string(),
                name_is_custom: Some(false),
                kind: PanelKind::Browser,
                ..PanelState::default()
            }],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };

    let yaml = state.to_yaml().expect("serialize runtime state");
    let restored: RuntimeState = serde_yaml::from_str(&yaml).expect("deserialize runtime state");
    let options = restored.workspaces[0].panels[0].to_panel_options(&crate::browser::BrowserConfig::default());

    assert_eq!(options.name.as_deref(), Some("127.0.0.1"));
    assert_eq!(options.name_is_custom, Some(false));
}

#[test]
fn legacy_panel_name_metadata_keeps_supplied_name_inference() {
    let panel: PanelState = serde_yaml::from_str("name: Pinned name\n").expect("deserialize legacy panel state");
    let options = panel.to_panel_options(&crate::browser::BrowserConfig::default());

    assert_eq!(options.name.as_deref(), Some("Pinned name"));
    assert_eq!(options.name_is_custom, None);
}

#[test]
fn persisted_browser_profile_root_survives_other_config_changes() {
    let panel = PanelState {
        kind: PanelKind::Browser,
        browser_profile: Some(BrowserProfileState {
            session_id: None,
            root: Some(PathBuf::from("/profiles/used-at-launch")),
            backend: None,
            hidden: false,
            remote_target: None,
            host: None,
            route: None,
        }),
        ..PanelState::default()
    };
    let current_config = crate::browser::BrowserConfig {
        quality: 73,
        profile_root: Some(PathBuf::from("/profiles/new-config")),
        ..crate::browser::BrowserConfig::default()
    };

    let restored = panel
        .to_panel_options(&current_config)
        .browser_config
        .expect("Browser restore config");

    assert_eq!(restored.profile_root, Some(PathBuf::from("/profiles/used-at-launch")));
    assert_eq!(restored.quality, 73);
}

#[test]
fn persisted_default_browser_profile_root_overrides_a_later_custom_root() {
    let panel = PanelState {
        kind: PanelKind::Browser,
        browser_profile: Some(BrowserProfileState::default()),
        ..PanelState::default()
    };
    let current_config = crate::browser::BrowserConfig {
        profile_root: Some(PathBuf::from("/profiles/new-config")),
        ..crate::browser::BrowserConfig::default()
    };

    let restored = panel
        .to_panel_options(&current_config)
        .browser_config
        .expect("Browser restore config");

    assert!(restored.profile_root.is_none());
}

#[test]
fn persisted_default_browser_profile_root_survives_yaml_roundtrip() {
    let state = RuntimeState {
        workspaces: vec![WorkspaceState {
            panels: vec![PanelState {
                kind: PanelKind::Browser,
                browser_profile: Some(BrowserProfileState::default()),
                ..PanelState::default()
            }],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };

    let yaml = state.to_yaml().expect("serialize runtime state");
    let restored: RuntimeState = serde_yaml::from_str(&yaml).expect("deserialize runtime state");

    assert!(restored.workspaces[0].panels[0].browser_profile.is_some());
    assert!(
        restored.workspaces[0].panels[0]
            .browser_profile
            .as_ref()
            .is_some_and(|profile| profile.root.is_none())
    );
}

#[test]
fn pi_panel_state_round_trips_through_runtime_yaml() {
    let state = RuntimeState {
        workspaces: vec![WorkspaceState {
            local_id: "workspace".to_string(),
            name: "alpha".to_string(),
            panels: vec![PanelState {
                local_id: "panel".to_string(),
                name: "Pi".to_string(),
                kind: PanelKind::Pi,
                resume: PanelResume::Session {
                    session_id: "pi-session-123".to_string(),
                },
                session_binding: Some(AgentSessionBinding::new(
                    PanelKind::Pi,
                    "pi-session-123".to_string(),
                    Some("/repo".to_string()),
                    Some("Fix the build".to_string()),
                    Some(42),
                )),
                ..PanelState::default()
            }],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };

    let yaml = state.to_yaml().expect("serialize runtime state");
    assert!(yaml.contains("kind: pi"));

    let reloaded: RuntimeState = serde_yaml::from_str(&yaml).expect("deserialize runtime state");
    let panel = &reloaded.workspaces[0].panels[0];
    assert_eq!(panel.kind, PanelKind::Pi);
    assert_eq!(
        panel
            .session_binding
            .as_ref()
            .map(|binding| binding.session_id.as_str()),
        Some("pi-session-123")
    );
}

#[test]
fn a_persisted_remote_target_restores_as_a_stopped_remote_panel() {
    let panel = PanelState {
        kind: PanelKind::Browser,
        browser_profile: Some(BrowserProfileState {
            session_id: None,
            root: None,
            backend: None,
            hidden: false,
            remote_target: Some("ios_phone".to_string()),
            host: None,
            route: None,
        }),
        ..PanelState::default()
    };
    let options = panel.to_panel_options(&crate::browser::BrowserConfig::default());
    assert_eq!(options.remote_target.as_deref(), Some("ios_phone"));
    assert!(
        options.remote_session.is_none(),
        "a restore never carries a session request: credentials are resolved per create"
    );
}

#[test]
fn shared_browser_identity_survives_save_restore_and_whole_session_copy_rekeys_it() {
    let panel = |id: &str| PanelState {
        local_id: id.into(),
        kind: PanelKind::Browser,
        browser_profile: Some(BrowserProfileState {
            session_id: Some("original".into()),
            ..BrowserProfileState::default()
        }),
        ..PanelState::default()
    };
    let state = RuntimeState {
        workspaces: vec![WorkspaceState {
            panels: vec![panel("original"), panel("duplicate")],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };
    let yaml = state.to_yaml().expect("serialize");
    let mut restored: RuntimeState = serde_yaml::from_str(&yaml).expect("restore");
    for panel in &restored.workspaces[0].panels {
        assert_eq!(
            panel
                .to_panel_options(&crate::browser::BrowserConfig::default())
                .browser_session_id
                .as_deref(),
            Some("original")
        );
    }
    restored.regenerate_browser_local_ids();
    let profiles: Vec<_> = restored.workspaces[0]
        .panels
        .iter()
        .map(|panel| panel.browser_profile.as_ref().expect("profile").session_id.as_deref())
        .collect();
    assert_eq!(profiles[0], profiles[1]);
    assert_eq!(profiles[0], Some(restored.workspaces[0].panels[0].local_id.as_str()));
    assert_ne!(profiles[0], Some("original"));
    assert_ne!(restored.workspaces[0].panels[0].local_id, "original");
}

#[test]
fn legacy_browser_profiles_restore_without_a_shared_identity() {
    let profile: BrowserProfileState = serde_yaml::from_str("root: /profiles\n").expect("legacy profile");
    assert!(profile.session_id.is_none());
}

#[test]
fn copying_a_standalone_browser_preserves_its_profile_owner_identity() {
    let mut state = RuntimeState {
        workspaces: vec![WorkspaceState {
            panels: vec![PanelState {
                local_id: "standalone".into(),
                kind: PanelKind::Browser,
                browser_profile: Some(BrowserProfileState {
                    session_id: Some("standalone".into()),
                    ..BrowserProfileState::default()
                }),
                ..PanelState::default()
            }],
            ..WorkspaceState::default()
        }],
        focused_panel_local_id: Some("standalone".into()),
        ..RuntimeState::default()
    };
    state.regenerate_browser_local_ids();
    let panel = &state.workspaces[0].panels[0];
    assert_ne!(panel.local_id, "standalone");
    assert_eq!(
        panel.browser_profile.as_ref().expect("profile").session_id.as_deref(),
        Some(panel.local_id.as_str())
    );
    assert_eq!(state.focused_panel_local_id.as_deref(), Some(panel.local_id.as_str()));
}

#[test]
fn copying_a_session_preserves_the_default_persistent_browser_profile_identity() {
    let mut state = RuntimeState {
        workspaces: vec![WorkspaceState {
            panels: vec![
                PanelState {
                    local_id: "default-panel".into(),
                    kind: PanelKind::Browser,
                    browser_profile: Some(BrowserProfileState {
                        session_id: Some(crate::browser::DEFAULT_BROWSER_PROFILE_ID.into()),
                        ..BrowserProfileState::default()
                    }),
                    ..PanelState::default()
                },
                PanelState {
                    local_id: "isolated-panel".into(),
                    kind: PanelKind::Browser,
                    browser_profile: Some(BrowserProfileState {
                        session_id: Some("isolated-panel".into()),
                        ..BrowserProfileState::default()
                    }),
                    ..PanelState::default()
                },
            ],
            ..WorkspaceState::default()
        }],
        ..RuntimeState::default()
    };

    state.regenerate_browser_local_ids();

    let default_panel = &state.workspaces[0].panels[0];
    let isolated_panel = &state.workspaces[0].panels[1];
    assert_ne!(default_panel.local_id, "default-panel");
    assert_eq!(
        default_panel
            .browser_profile
            .as_ref()
            .expect("default profile")
            .session_id
            .as_deref(),
        Some(crate::browser::DEFAULT_BROWSER_PROFILE_ID),
        "persistent default profile identity stays stable across session copies"
    );
    assert_ne!(isolated_panel.local_id, "isolated-panel");
    assert_eq!(
        isolated_panel
            .browser_profile
            .as_ref()
            .expect("isolated profile")
            .session_id
            .as_deref(),
        Some(isolated_panel.local_id.as_str())
    );
}

#[test]
fn work_continuation_is_opt_in_and_independent_of_conversation_restore() {
    let legacy: PanelState = serde_yaml::from_str("kind: claude\nresume: last\n").expect("legacy panel");
    assert!(!legacy.work_resume.enabled);
    assert_eq!(legacy.work_resume.max_downtime_seconds, 3 * 60 * 60);
    assert_eq!(legacy.resume, PanelResume::Last);
    let mut panel = legacy;
    panel.work_resume.enabled = true;
    panel.work_resume.max_downtime_seconds = 60;
    let yaml = serde_yaml::to_string(&panel).expect("serialize");
    let restored: PanelState = serde_yaml::from_str(&yaml).expect("restore");
    assert_eq!(restored.work_resume, panel.work_resume);
    assert_eq!(restored.resume, PanelResume::Last);
    let options = restored.to_panel_options(&crate::browser::BrowserConfig::default());
    assert_eq!(options.work_resume, restored.work_resume);
}

#[test]
fn board_snapshot_preserves_the_panel_work_policy() {
    let mut board = crate::Board::new();
    let workspace = board.create_workspace("work");
    let panel_id = board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Shell,
                command: Some("/bin/sh".into()),
                args: vec!["-c".into(), "exit".into()],
                work_resume: crate::agent_work::ResumePolicy {
                    enabled: true,
                    max_downtime_seconds: 60,
                },
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("panel");
    let panel = board.panel(panel_id).expect("panel exists");
    assert!(panel.work_resume.enabled);
    assert_eq!(panel.work_resume.max_downtime_seconds, 60);
    let state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    assert!(state.workspaces[0].panels[0].work_resume.enabled);
    board.shutdown_terminal_panels();
}

#[test]
fn a_transient_panel_is_not_saved() {
    let mut board = Board::new();
    let workspace = board.create_workspace("setup");
    let kept = board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".to_string()),
                local_id: Some("kept".to_string()),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("device panel");
    let hidden = board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Device,
                command: Some("127.0.0.1:5900".to_string()),
                local_id: Some("hidden-task".to_string()),
                visible: false,
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("device panel");
    board.panel_mut(hidden).expect("hidden panel").transient = true;

    let state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    let saved: Vec<_> = state.workspaces[0]
        .panels
        .iter()
        .map(|panel| panel.local_id.clone())
        .collect();
    assert_eq!(saved, [board.panel(kept).expect("kept panel").local_id.clone()]);
}

#[test]
fn a_saved_board_that_still_names_a_removed_panel_kind_keeps_its_other_panels() {
    let yaml = "\
version: 3
workspaces:
- name: Work
  panels:
  - name: Upkeep
    kind: upkeep
  - name: Shell
    kind: shell
";
    let state = RuntimeState::from_yaml(yaml).expect("a removed panel kind must not refuse the whole board");

    assert_eq!(state.workspaces.len(), 1, "the workspace stays");
    assert_eq!(
        state.workspaces[0]
            .panels
            .iter()
            .map(|panel| (panel.name.as_str(), panel.kind))
            .collect::<Vec<_>>(),
        vec![("Shell", PanelKind::Shell)],
        "the panel of the removed kind goes; the other panel stays"
    );
}

#[test]
fn a_saved_panel_of_a_removed_agent_comes_back_as_a_plain_shell_in_its_place() {
    for kind in ["open_code", "kilo_code"] {
        let yaml = format!(
            "\
version: 3
active_workspace_local_id: ws-1
focused_panel_local_id: agent
workspaces:
- local_id: ws-1
  name: Work
  panels:
  - local_id: before
    name: Before
    kind: shell
    command: null
    args: [--login]
  - local_id: agent
    name: Tide work
    name_is_custom: true
    kind: {kind}
    view: conversation
    command: /opt/agent
    args: [--model, sample]
    cwd: /work/tide
    rows: 30
    cols: 100
    resume: !session
      session_id: saved-session
    work_resume:
      enabled: true
    position: [10.0, 20.0]
    size: [640.0, 480.0]
    session_binding:
      kind: {kind}
      session_id: saved-session
      cwd: /work/tide
      label: null
      updated_at: 7
    template:
      workspace_index: 0
      workspace_name: Work
      panel_index: 1
      kind: {kind}
      command: /opt/agent
      args: [--model, sample]
      cwd: /work/tide
  - local_id: after
    name: After
    kind: pi
"
        );

        let state = RuntimeState::from_yaml(&yaml).unwrap_or_else(|error| panic!("{kind}: {error}"));

        assert_eq!(state.focused_panel_local_id.as_deref(), Some("agent"));
        let [before, panel, after] = state.workspaces[0].panels.as_slice() else {
            panic!("{kind}: each panel stays");
        };
        assert_eq!((before.kind, before.args.len()), (PanelKind::Shell, 1));
        assert_eq!((after.name.as_str(), after.kind), ("After", PanelKind::Pi));
        assert_eq!((panel.local_id.as_str(), panel.kind), ("agent", PanelKind::Shell));
        assert_eq!((panel.name.as_str(), panel.name_is_custom), ("Tide work", Some(true)));
        assert_eq!(panel.cwd.as_deref(), Some("/work/tide"));
        assert_eq!((panel.rows, panel.cols), (30, 100));
        assert_eq!((panel.position, panel.size), (Some([10.0, 20.0]), Some([640.0, 480.0])));
        assert_eq!(
            panel.template.as_ref().map(|template| template.kind),
            Some(PanelKind::Shell)
        );

        // Nothing of the old program stays, so the panel starts the default shell.
        assert_eq!((panel.command.as_ref(), panel.args.len()), (None, 0), "{kind}");
        assert_eq!((panel.stored_session_id(), panel.view), (None, None), "{kind}");
        assert_eq!(panel.work_resume, crate::agent_work::ResumePolicy::default(), "{kind}");
        let options = panel.to_panel_options(&crate::browser::BrowserConfig::default());
        assert_eq!((options.kind, options.command), (PanelKind::Shell, None));
        assert!(options.args.is_empty() && options.session_binding.is_none(), "{kind}");

        let written = state.to_yaml().expect("the board is written back");
        assert!(!written.contains(kind) && !written.contains("/opt/agent"), "{written}");
    }
}

#[test]
fn a_persisted_browser_host_restores_the_panel_on_that_host_and_profile() {
    let panel = PanelState {
        kind: PanelKind::Browser,
        browser_profile: Some(BrowserProfileState {
            session_id: None,
            root: None,
            backend: None,
            hidden: false,
            remote_target: None,
            host: Some(crate::runtime_state::BrowserHostState {
                ssh_target: "browser-vm".to_string(),
                profile: Some("signed-in".to_string()),
            }),
            route: None,
        }),
        ..PanelState::default()
    };
    let options = panel.to_panel_options(&crate::browser::BrowserConfig::default());
    let host = options.browser_host.expect("the saved host");
    assert_eq!(host.ssh_target, "browser-vm");
    assert_eq!(host.profile.as_deref(), Some("signed-in"));
    assert!(
        !options.follows_browser_host,
        "the settings of today do not decide a saved panel"
    );
}

#[test]
fn a_saved_panel_without_a_browser_host_restores_no_host() {
    let panel = PanelState {
        kind: PanelKind::Browser,
        ..PanelState::default()
    };
    let options = panel.to_panel_options(&crate::browser::BrowserConfig::default());
    assert!(options.browser_host.is_none());
}

#[test]
fn saved_panel_without_text_size_loads_as_auto() {
    let legacy_yaml = "\
version: 1
workspaces:
  - local_id: ws-legacy
    name: tide-pool
    panels:
      - local_id: panel-legacy
        name: Claude Code
        kind: claude
        view: conversation
        rows: 24
        cols: 80
";
    let restored: RuntimeState = serde_yaml::from_str(legacy_yaml).expect("legacy runtime state loads");
    let saved = &restored.workspaces[0].panels[0];
    assert_eq!(saved.text_size, None);
    let options = saved.to_panel_options(&crate::browser::BrowserConfig::default());
    assert_eq!(options.text_size, None);
}

#[test]
fn text_size_round_trips_through_yaml_and_snaps_arbitrary_values() {
    let mut board = Board::new();
    let ws = board.create_workspace("tide-pool");
    let agent = board
        .create_panel(
            PanelOptions {
                name: Some("Claude Code".to_string()),
                kind: PanelKind::Claude,
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "sleep 30".to_string()],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn claude panel");
    let auto_agent = board
        .create_panel(
            PanelOptions {
                name: Some("Codex".to_string()),
                kind: PanelKind::Codex,
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "sleep 30".to_string()],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn codex panel");

    assert!(
        board
            .panel_mut(agent)
            .expect("agent panel")
            .set_conversation_text_size(crate::ConversationTextSize::from_percent(150))
    );
    // Setting 100 % stores None (Auto) and is a no-op when already Auto.
    assert!(
        !board
            .panel_mut(auto_agent)
            .expect("auto agent")
            .set_conversation_text_size(crate::ConversationTextSize::AUTO)
    );

    let state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    assert_eq!(state.workspaces[0].panels[0].text_size, Some(150));
    assert_eq!(state.workspaces[0].panels[1].text_size, None);

    let yaml = state.to_yaml().expect("serialize runtime state");
    assert!(yaml.contains("text_size: 150"));
    assert_eq!(yaml.matches("text_size:").count(), 1);

    let restored: RuntimeState = serde_yaml::from_str(&yaml).expect("deserialize runtime state");
    let opts0 = restored.workspaces[0].panels[0].to_panel_options(&crate::browser::BrowserConfig::default());
    let opts1 = restored.workspaces[0].panels[1].to_panel_options(&crate::browser::BrowserConfig::default());
    assert_eq!(opts0.text_size, Some(crate::ConversationTextSize::from_percent(150)));
    assert_eq!(opts1.text_size, None);

    // Arbitrary values in YAML snap to the nearest stop (ties down); 100 becomes None.
    let snapped_yaml = yaml.replace("text_size: 150", "text_size: 137");
    let snapped: RuntimeState = serde_yaml::from_str(&snapped_yaml).expect("deserialize snapped yaml");
    let snapped_opts = snapped.workspaces[0].panels[0].to_panel_options(&crate::browser::BrowserConfig::default());
    assert_eq!(
        snapped_opts.text_size,
        Some(crate::ConversationTextSize::from_percent(125))
    );

    board.shutdown_terminal_panels();
}

#[test]
fn non_agent_panel_drops_text_size_on_spawn_and_setter() {
    let mut board = Board::new();
    let ws = board.create_workspace("tide-pool");
    let shell = board
        .create_panel(
            PanelOptions {
                name: Some("Shell".to_string()),
                kind: PanelKind::Shell,
                command: Some("/bin/sh".to_string()),
                args: vec!["-c".to_string(), "sleep 30".to_string()],
                text_size: Some(crate::ConversationTextSize::from_percent(150)),
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn shell panel");

    let panel = board.panel_mut(shell).expect("shell panel");
    assert_eq!(panel.conversation_text_size(), crate::ConversationTextSize::AUTO);
    assert_eq!(panel.conversation_text_size_override(), None);
    assert!(!panel.set_conversation_text_size(crate::ConversationTextSize::from_percent(125)));
    assert_eq!(panel.conversation_text_size(), crate::ConversationTextSize::AUTO);
    board.shutdown_terminal_panels();
}

#[test]
fn reading_position_round_trips_and_is_omitted_at_the_live_tail() {
    use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};

    let mut board = Board::new();
    let ws = board.create_workspace("tide-pool");
    let mut spawn = |name: &str| {
        board
            .create_panel(
                PanelOptions {
                    name: Some(name.to_string()),
                    kind: PanelKind::Claude,
                    command: Some("/bin/sh".to_string()),
                    args: vec!["-c".to_string(), "sleep 30".to_string()],
                    ..PanelOptions::default()
                },
                ws,
            )
            .expect("spawn claude panel")
    };
    let reading = spawn("Reading");
    let _at_tail = spawn("At the tail");

    let block = |id: u64, text: &str| Block {
        id: BlockId::new(id),
        body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
            text: text.to_owned(),
            style: InlineStyle::NONE,
            link: None,
        }])]),
    };
    let doc = ConversationDocument::from_parts(
        true,
        vec![block(0, "Tide table."), block(3, "Harbour gauge.")],
        None,
        1,
        Vec::new(),
    );
    board
        .panel_mut(reading)
        .expect("reading panel")
        .record_conversation_reading_position(&doc, Some((BlockId::new(3), 0.25)));
    let position = board
        .panel(reading)
        .and_then(crate::panel::Panel::conversation_reading_position)
        .expect("position off the tail");

    let state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    assert_eq!(state.workspaces[0].panels[0].reading_position, Some(position));
    assert_eq!(state.workspaces[0].panels[1].reading_position, None);

    let yaml = state.to_yaml().expect("serialize runtime state");
    assert_eq!(yaml.matches("reading_position:").count(), 1);
    assert!(!yaml.contains("Harbour gauge"), "runtime state holds message text");

    let restored: RuntimeState = serde_yaml::from_str(&yaml).expect("deserialize runtime state");
    assert_eq!(restored.workspaces[0].panels[0].reading_position, Some(position));
    assert_eq!(restored.workspaces[0].panels[1].reading_position, None);
    board.shutdown_terminal_panels();

    let mut reopened = Board::from_runtime_state(&restored).expect("restore board");
    let saved: Vec<_> = reopened
        .panels
        .iter()
        .map(crate::panel::Panel::conversation_reading_position)
        .collect();
    assert_eq!(
        saved,
        vec![Some(position), None],
        "a restored panel keeps its saved position"
    );
    reopened.shutdown_terminal_panels();
}
