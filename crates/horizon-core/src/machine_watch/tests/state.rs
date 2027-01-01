use crate::config::PresetConfig;
use crate::machine_watch::{
    AgentKind, AgentPrograms, MAX_NAME_CHARS, MachineModel, PaneReport, Report, WatchedAgentState,
};
use crate::{PanelKind, PanelResume};

fn pane(session: &str, id: &str, command: &str, cwd: &str) -> PaneReport {
    PaneReport {
        pane: id.to_owned(),
        session: session.to_owned(),
        command: command.to_owned(),
        cwd: cwd.to_owned(),
        title: String::new(),
        claim: None,
        command_lines: Vec::new(),
        rows: Vec::new(),
    }
}

#[test]
fn exposes_all_valid_tmux_sessions_and_drops_malformed_names() {
    let report = Report {
        note: None,
        sessions: vec![
            "build".to_owned(),
            "Bad Name".to_owned(),
            "UpperCase".to_owned(),
            "-leading-dash".to_owned(),
            "a;rm -rf /".to_owned(),
            "train".to_owned(),
        ],
        panes: vec![
            pane("build", "%0", "cargo", "/workspace/horizon"),
            pane("Bad Name", "%1", "codex", "/workspace/secret"),
            pane("train", "%2", "python3", "/workspace/models"),
        ],
    };

    let mut model = MachineModel::new("gpu-box");
    assert!(model.observe_report(&report, &AgentPrograms::builtin()));

    let sessions = model.sessions();
    let names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["build", "train"]);

    assert_eq!(sessions[0].agent, None);
    assert_eq!(sessions[0].folder.as_deref(), Some("horizon"));
    assert_eq!(sessions[0].command.as_deref(), Some("cargo"));

    assert_eq!(sessions[1].agent, None);
    assert_eq!(sessions[1].folder.as_deref(), Some("models"));
    assert_eq!(sessions[1].command.as_deref(), Some("python3"));
}

#[test]
fn recognizes_each_builtin_agent_including_agy_and_interpreter_args() {
    let programs = AgentPrograms::builtin();
    for (cmd, expected) in [
        ("codex", AgentKind::Codex),
        ("claude", AgentKind::Claude),
        ("agy", AgentKind::Agy),
        ("pi", AgentKind::Pi),
        ("grok", AgentKind::Grok),
    ] {
        assert_eq!(programs.kind_of(cmd), Some(expected), "direct command {cmd}");
    }
    assert_eq!(
        programs.kind_of("opencode"),
        None,
        "an agent that Horizon does not know"
    );

    let mut interpreter_pane = pane("agy-run", "%0", "node", "/workspace/my-app");
    interpreter_pane.command_lines = vec!["node /usr/local/bin/agy --resume abc".to_owned()];
    interpreter_pane.rows = vec!["\u{280b} Working... (esc to interrupt)".to_owned()];

    let mut model = MachineModel::new("gpu-box");
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["agy-run".to_owned()],
            panes: vec![interpreter_pane],
        },
        &programs,
    );

    let sessions = model.sessions();
    assert_eq!(sessions.len(), 1);
    let agent = sessions[0].agent.as_ref().expect("agy agent detected");
    assert_eq!(agent.kind, PanelKind::Agy);
    assert_eq!(agent.state, WatchedAgentState::Working);
    assert_eq!(agent.label, "my-app");
    // Raw screen lines are never stored anywhere in WatchedSession.
    assert_ne!(
        sessions[0].command.as_deref(),
        Some("node /usr/local/bin/agy --resume abc")
    );
    assert_eq!(sessions[0].command.as_deref(), Some("node"));

    // Custom preset binary name is picked up too.
    let custom = AgentPrograms::builtin().with_presets(&[PresetConfig {
        name: "My Agy".to_owned(),
        alias: None,
        kind: PanelKind::Agy,
        command: Some("/opt/bin/agy-nightly --fast".to_owned()),
        args: Vec::new(),
        resume: PanelResume::Fresh,
        ssh_connection: None,
    }]);
    assert_eq!(custom.kind_of("agy-nightly"), Some(PanelKind::Agy));
}

#[test]
fn tracks_codex_title_horizon_state_claims_unread_done_and_mark_seen() {
    let programs = AgentPrograms::builtin();
    let mut model = MachineModel::new("gpu-box");

    // First report: idle codex -> Idle.
    let mut codex = pane("cx-1", "%0", "codex", "/workspace/repo");
    codex.title = "repo".to_owned();
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["cx-1".to_owned()],
            panes: vec![codex.clone()],
        },
        &programs,
    );
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::Idle)
    );

    // Spinner title -> Working.
    codex.title = "\u{280b} repo".to_owned();
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["cx-1".to_owned()],
            panes: vec![codex.clone()],
        },
        &programs,
    );
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::Working)
    );

    // Action Required title -> NeedsYou; mark_session_seen does NOT clear NeedsYou.
    codex.title = "[ ! ] Action Required | Run tests | repo".to_owned();
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["cx-1".to_owned()],
            panes: vec![codex.clone()],
        },
        &programs,
    );
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::NeedsYou)
    );
    assert!(!model.mark_session_seen("cx-1"));
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::NeedsYou)
    );

    // Plain title after working -> Done (unread).
    codex.title = "repo".to_owned();
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["cx-1".to_owned()],
            panes: vec![codex.clone()],
        },
        &programs,
    );
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::Done)
    );

    // mark_session_seen clears Done -> Idle.
    assert!(model.mark_session_seen("cx-1"));
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::Idle)
    );
}

#[test]
fn tracks_horizon_state_claims_and_seen_deduplication() {
    let programs = AgentPrograms::builtin();
    let mut model = MachineModel::new("gpu-box");

    // Explicit @horizon_state claim overrides title and works on plain shell panes.
    let mut job = pane("job-1", "%1", "bash", "/workspace/jobs");
    job.claim = Some(WatchedAgentState::Working);
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["job-1".to_owned()],
            panes: vec![job.clone()],
        },
        &programs,
    );
    let sessions = model.sessions();
    let agent = sessions[0].agent.as_ref().expect("claimed plain pane");
    assert_eq!(agent.kind, PanelKind::Shell);
    assert_eq!(agent.state, WatchedAgentState::Working);

    job.claim = Some(WatchedAgentState::Done);
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["job-1".to_owned()],
            panes: vec![job.clone()],
        },
        &programs,
    );
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::Done)
    );
    assert!(model.mark_session_seen("job-1"));
    // Repeated claim=done after seen stays Idle.
    assert!(!model.observe_report(
        &Report {
            note: None,
            sessions: vec!["job-1".to_owned()],
            panes: vec![job],
        },
        &programs,
    ));
    assert_eq!(
        model.sessions()[0].agent.as_ref().map(|a| a.state),
        Some(WatchedAgentState::Idle)
    );
}

#[test]
fn selects_highest_priority_pane_per_session_and_bounds_display_lengths() {
    let programs = AgentPrograms::builtin();
    let long_dir = format!("/workspace/{}", "x".repeat(MAX_NAME_CHARS + 20));
    let mut working_pane = pane("dev", "%0", "claude", &long_dir);
    working_pane.claim = Some(WatchedAgentState::Working);
    let mut blocked_pane = pane("dev", "%1", "codex", "/workspace/api\x07\t\n");
    blocked_pane.claim = Some(WatchedAgentState::NeedsYou);

    let mut model = MachineModel::new("gpu-box");
    model.observe_report(
        &Report {
            note: None,
            sessions: vec!["dev".to_owned()],
            panes: vec![working_pane, blocked_pane],
        },
        &programs,
    );

    let sessions = model.sessions();
    assert_eq!(sessions.len(), 1);
    let agent = sessions[0].agent.as_ref().expect("agent");
    assert_eq!(agent.kind, PanelKind::Codex);
    assert_eq!(agent.state, WatchedAgentState::NeedsYou);
    assert_eq!(agent.label, "api");

    // Long folder names are bounded to MAX_NAME_CHARS.
    let mut long_model = MachineModel::new("gpu-box");
    long_model.observe_report(
        &Report {
            note: None,
            sessions: vec!["long".to_owned()],
            panes: vec![pane("long", "%0", "bash", &long_dir)],
        },
        &programs,
    );
    assert_eq!(
        long_model.sessions()[0].folder.as_deref().map(|s| s.chars().count()),
        Some(MAX_NAME_CHARS)
    );
}
