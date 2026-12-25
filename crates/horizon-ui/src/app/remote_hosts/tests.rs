use horizon_core::{Config, PanelKind, RuntimeState, SshConnection, StartupDecision, WorkspaceId};

use super::launch::RemoteLaunch;
use crate::app::test_support::{test_app_with_config_and_startup, test_app_with_startup};
use crate::remote_hosts_overlay::{RemoteConnectMode, WorkspaceChoice};

fn ephemeral() -> StartupDecision {
    StartupDecision::Ephemeral {
        runtime_state: Box::new(RuntimeState::default()),
    }
}

fn lab_connection() -> SshConnection {
    SshConnection {
        host: "lab".into(),
        user: Some("deploy".into()),
        ..SshConnection::default()
    }
}

fn launch(label: &str, connection: SshConnection, mode: RemoteConnectMode) -> RemoteLaunch {
    RemoteLaunch {
        label: label.into(),
        connection,
        mode,
        vnc_port: None,
    }
}

#[test]
fn vnc_opens_a_tunnelled_device_panel_in_the_default_workspace() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let connection = lab_connection();

    let panel_id = app
        .open_remote_host(
            &ctx,
            launch("lab", connection.clone(), RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");

    let workspace_id = app.board.panel_workspace_id(panel_id).expect("workspace");
    assert_eq!(app.board.workspace(workspace_id).unwrap().name, "Remote Sessions");
    let panel = app.board.panel(panel_id).unwrap();
    assert_eq!(panel.kind, PanelKind::Device);
    assert_eq!(panel.title, "lab");
    let device = panel.device().expect("device state");
    assert_eq!(device.ssh_tunnel.as_ref(), Some(&connection));
    assert_eq!(device.target.address().to_string(), "127.0.0.1:5900");
    assert!(device.connect_on_start);
}

#[test]
fn the_configured_vnc_port_and_workspace_name_are_used() {
    let mut config = Config::default();
    config.remote_hosts.default_workspace = "Ops".into();
    config.remote_hosts.vnc_port = 5901;
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(&config, ephemeral());

    let panel_id = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");

    let workspace_id = app.board.panel_workspace_id(panel_id).expect("workspace");
    assert_eq!(app.board.workspace(workspace_id).unwrap().name, "Ops");
    let device = app.board.panel(panel_id).unwrap().device().expect("device state");
    assert_eq!(device.target.address().to_string(), "127.0.0.1:5901");
}

#[test]
fn per_host_ports_and_a_typed_port_override_the_global_vnc_port() {
    let mut config = Config::default();
    config.remote_hosts.vnc_port = 5901;
    config.remote_hosts.vnc_ports.insert("lab".into(), 5902);
    config.remote_hosts.vnc_ports.insert("db.example".into(), 5903);
    let (_temp, ctx, mut app) = test_app_with_config_and_startup(&config, ephemeral());
    let target = |app: &crate::app::HorizonApp, panel_id| {
        let panel = app.board.panel(panel_id).unwrap();
        panel.device().expect("device state").target.address().to_string()
    };

    let by_label = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");
    assert_eq!(target(&app, by_label), "127.0.0.1:5902", "the label's entry wins");

    let db = SshConnection {
        host: "db.example".into(),
        ..SshConnection::default()
    };
    let by_host = app
        .open_remote_host(
            &ctx,
            launch("db", db.clone(), RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");
    assert_eq!(
        target(&app, by_host),
        "127.0.0.1:5903",
        "the SSH host name is the fallback key"
    );

    let mut typed = launch("lab", lab_connection(), RemoteConnectMode::Vnc);
    typed.vnc_port = Some(5999);
    let overridden = app
        .open_remote_host(&ctx, typed, &WorkspaceChoice::Default)
        .expect("panel");
    assert_eq!(
        target(&app, overridden),
        "127.0.0.1:5999",
        "a typed :port beats the map"
    );

    let unlisted = app
        .open_remote_host(
            &ctx,
            launch("web", db, RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");
    assert_eq!(target(&app, unlisted), "127.0.0.1:5903");
    let other = SshConnection {
        host: "web.example".into(),
        ..SshConnection::default()
    };
    let global = app
        .open_remote_host(
            &ctx,
            launch("web", other, RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");
    assert_eq!(
        target(&app, global),
        "127.0.0.1:5901",
        "no entry falls back to vnc_port"
    );
}

#[test]
fn ssh_opens_in_the_chosen_existing_workspace_and_reuses_the_default_one() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let ops = app.board.create_workspace("Ops");

    let first = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Ssh),
            &WorkspaceChoice::Existing(ops),
        )
        .expect("panel");
    assert_eq!(app.board.panel_workspace_id(first), Some(ops));
    let panel = app.board.panel(first).unwrap();
    assert_eq!(panel.kind, PanelKind::Ssh);
    assert_eq!(panel.ssh_connection.as_ref(), Some(&lab_connection()));

    let workspaces_before = app.board.workspaces.len();
    let second = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Ssh),
            &WorkspaceChoice::Default,
        )
        .expect("panel");
    let third = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Vnc),
            &WorkspaceChoice::Existing(WorkspaceId(999)),
        )
        .expect("panel");
    let default_id = app.board.panel_workspace_id(second).expect("workspace");
    assert_eq!(app.board.workspace(default_id).unwrap().name, "Remote Sessions");
    assert_eq!(
        app.board.panel_workspace_id(third),
        Some(default_id),
        "a closed workspace choice falls back to the default"
    );
    assert_eq!(app.board.workspaces.len(), workspaces_before + 1);
}

#[test]
fn setting_the_default_workspace_rewrites_the_config_and_applies_it() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());

    assert!(app.set_remote_hosts_default_workspace("  Ops  "));
    assert!(!app.set_remote_hosts_default_workspace("   "));
    app.wait_for_settings_io();

    let saved = Config::load(Some(&app.config_path)).expect("settings reload");
    assert_eq!(
        saved.remote_hosts.default_workspace_name(),
        "  Ops  ",
        "the store holds the default workspace"
    );
    assert!(!app.config_path.exists(), "no YAML copy is written next to the store");
    assert_eq!(
        app.template_config.remote_hosts.default_workspace_name(),
        "  Ops  ",
        "kept exact"
    );
    assert!(app.set_remote_hosts_default_workspace("Ops"));
    app.wait_for_settings_io();
    assert_eq!(
        Config::load(Some(&app.config_path))
            .unwrap()
            .remote_hosts
            .default_workspace_name(),
        "Ops"
    );

    let panel_id = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");
    let workspace_id = app.board.panel_workspace_id(panel_id).expect("workspace");
    assert_eq!(app.board.workspace(workspace_id).unwrap().name, "Ops");
}

#[test]
fn set_default_waits_for_unsaved_settings_edits_and_refreshes_a_clean_editor() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    Config::save(&app.config_path, &app.template_config).expect("write the store");
    app.toggle_settings();
    assert!(app.settings.is_some(), "settings editor open");

    // An unsaved edit in the editor blocks the write and stays intact.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer.push_str("\n# draft\n");
    }
    assert!(app.settings_has_unsaved_edits());
    assert!(!app.set_remote_hosts_default_workspace("Ops"));
    // A draft that already says the new name must not count as persisted.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer = editor
            .original
            .replace("default_workspace: Remote Sessions", "default_workspace: Ops");
    }
    assert!(app.settings_has_unsaved_edits());
    assert!(!app.set_remote_hosts_default_workspace("Ops"));
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer.push_str("\n# draft\n");
    }
    assert_eq!(
        app.template_config.remote_hosts.default_workspace_name(),
        "Remote Sessions"
    );
    assert!(app.settings.as_ref().unwrap().buffer.ends_with("# draft\n"));

    // A clean editor is moved onto the rewritten file so a later Save keeps the default.
    if let Some(editor) = app.settings.as_mut() {
        editor.buffer.clone_from(&editor.original);
    }
    assert!(app.set_remote_hosts_default_workspace("Ops"));
    app.wait_for_settings_io();
    let editor = app.settings.as_ref().unwrap();
    assert_eq!(editor.buffer, editor.original);
    assert!(editor.buffer.contains("default_workspace: Ops"), "{}", editor.buffer);
    assert_eq!(
        editor
            .editing_config()
            .map(|config| config.remote_hosts.default_workspace_name()),
        Some("Ops"),
        "the GUI tabs' snapshot follows the file"
    );
    assert_eq!(
        Config::load(Some(&app.config_path))
            .expect("reload")
            .remote_hosts
            .default_workspace_name(),
        editor
            .editing_config()
            .map(|config| config.remote_hosts.default_workspace_name())
            .unwrap_or_default(),
        "the editor and the store hold the same settings"
    );
}

#[test]
fn setting_the_default_workspace_leaves_an_exported_copy_alone() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    Config::save(&app.config_path, &app.template_config).expect("write the store");
    Config::export(&app.config_path, &app.config_path).expect("export a copy");
    let exported = std::fs::read_to_string(&app.config_path).expect("read the export");

    assert!(app.set_remote_hosts_default_workspace("Ops"));
    app.wait_for_settings_io();

    assert_eq!(
        std::fs::read_to_string(&app.config_path).expect("read the export again"),
        exported,
        "Horizon writes only the store, so the export keeps its bytes"
    );
    assert_eq!(
        Config::load(Some(&app.config_path))
            .expect("reload")
            .remote_hosts
            .default_workspace_name(),
        "Ops"
    );
}

#[test]
fn set_default_uses_the_settings_of_the_run_with_no_file_to_patch() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());

    // A store of another version refuses the change instead of overwriting it.
    Config::save(&app.config_path, &app.template_config).expect("write the store");
    let store = horizon_core::config_store::ConfigStore::resolve(&app.config_path);
    {
        let connection = rusqlite::Connection::open(store.path()).expect("store");
        connection
            .execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', '99') \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [],
            )
            .expect("write a newer schema version");
    }
    let before = std::fs::read(store.path()).expect("read the store");
    assert!(app.set_remote_hosts_default_workspace("Ops"));
    app.wait_for_settings_io();
    assert_eq!(
        std::fs::read(store.path()).expect("reread the store"),
        before,
        "a store of another version is never rewritten"
    );

    // A fresh run with no settings writes the default workspace to the store.
    let (_second_temp, _second_ctx, mut fresh) = test_app_with_startup(ephemeral());
    assert!(fresh.set_remote_hosts_default_workspace("Fresh"));
    fresh.wait_for_settings_io();
    assert_eq!(
        Config::load(Some(&fresh.config_path))
            .expect("reload")
            .remote_hosts
            .default_workspace_name(),
        "Fresh"
    );
}

#[test]
fn legacy_remote_workspaces_are_neither_listed_nor_used_as_destinations() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let legacy = app.board.create_workspace("Remote Sessions");
    app.board.workspace_mut(legacy).unwrap().remote_workspace = Some(
        horizon_core::RemoteWorkspaceReference::new(
            "8d8c366e-f07e-4dd1-9518-1e75b6eca205".into(),
            "remote-environment".into(),
        )
        .expect("reference"),
    );
    let ops = app.board.create_workspace("Ops");

    assert_eq!(
        app.destination_workspaces()
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        vec![ops],
        "the legacy workspace is not offered"
    );

    let picked = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Ssh),
            &WorkspaceChoice::Existing(legacy),
        )
        .expect("panel");
    let by_default = app
        .open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Vnc),
            &WorkspaceChoice::Default,
        )
        .expect("panel");
    for panel_id in [picked, by_default] {
        let workspace_id = app.board.panel_workspace_id(panel_id).expect("workspace");
        assert_ne!(workspace_id, legacy, "never the legacy workspace");
        let workspace = app.board.workspace(workspace_id).unwrap();
        assert_eq!(workspace.name, "Remote Sessions");
        assert!(
            workspace.remote_workspace.is_none(),
            "a fresh local default was created"
        );
        assert!(
            app.board.panel(panel_id).unwrap().device().is_some()
                || app.board.panel(panel_id).unwrap().kind == PanelKind::Ssh
        );
    }
}

#[test]
fn saving_shortcuts_stores_presets_the_palette_can_create_anywhere() {
    let mut config = Config::default();
    config.remote_hosts.vnc_port = 5901;
    let (_temp, _ctx, mut app) = test_app_with_config_and_startup(&config, ephemeral());
    let presets_before = app.template_config.presets.len();

    assert_eq!(
        app.save_remote_host_shortcut(launch("lab", lab_connection(), RemoteConnectMode::Vnc)),
        Some("VNC: lab".to_string())
    );
    assert_eq!(
        app.save_remote_host_shortcut(launch(" lab ", lab_connection(), RemoteConnectMode::Ssh)),
        Some("SSH: lab".to_string())
    );
    let blank = SshConnection {
        host: " ".into(),
        ..SshConnection::default()
    };
    assert_eq!(
        app.save_remote_host_shortcut(launch("lab", blank, RemoteConnectMode::Ssh)),
        None
    );

    app.wait_for_settings_io();
    let saved = Config::load(Some(&app.config_path)).expect("config reloads");
    assert_eq!(saved.presets.len(), presets_before + 2);
    let vnc = saved
        .presets
        .iter()
        .find(|preset| preset.name == "VNC: lab")
        .expect("vnc preset");
    assert_eq!(vnc.kind, PanelKind::Device);
    assert_eq!(vnc.command.as_deref(), Some("127.0.0.1:5901"));
    assert_eq!(vnc.ssh_connection.as_ref(), Some(&lab_connection()));

    let mut typed = launch("lab", lab_connection(), RemoteConnectMode::Vnc);
    typed.vnc_port = Some(5999);
    assert_eq!(app.save_remote_host_shortcut(typed), Some("VNC: lab".to_string()));
    app.wait_for_settings_io();
    let saved = Config::load(Some(&app.config_path)).expect("config reloads");
    let vnc = saved
        .presets
        .iter()
        .find(|preset| preset.name == "VNC: lab")
        .expect("vnc preset");
    assert_eq!(
        vnc.command.as_deref(),
        Some("127.0.0.1:5999"),
        "a typed :port is frozen into the re-saved shortcut"
    );
    assert_eq!(saved.presets.len(), presets_before + 2, "re-saving replaces the preset");
    let ssh = saved
        .presets
        .iter()
        .find(|preset| preset.name == "SSH: lab")
        .expect("ssh preset");
    assert_eq!(ssh.kind, PanelKind::Ssh);
    assert_eq!(ssh.command, None);
    assert!(
        app.presets.iter().any(|preset| preset.name == "VNC: lab"),
        "applied live"
    );

    // Re-saving with another user replaces the preset instead of duplicating it.
    let as_root = SshConnection {
        user: Some("root".into()),
        ..lab_connection()
    };
    assert_eq!(
        app.save_remote_host_shortcut(launch("lab", as_root.clone(), RemoteConnectMode::Vnc)),
        Some("VNC: lab".to_string())
    );
    app.wait_for_settings_io();
    let saved = Config::load(Some(&app.config_path)).expect("config reloads");
    assert_eq!(saved.presets.len(), presets_before + 2);
    let vnc = saved
        .presets
        .iter()
        .find(|preset| preset.name == "VNC: lab")
        .expect("vnc preset");
    assert_eq!(vnc.ssh_connection.as_ref(), Some(&as_root));
}

#[test]
fn saving_a_shortcut_keeps_the_settings_of_the_run() {
    let (_temp, _ctx, mut app) = test_app_with_startup(ephemeral());
    app.template_config.remote_hosts.vnc_port = 5999;

    assert_eq!(
        app.save_remote_host_shortcut(launch("lab", lab_connection(), RemoteConnectMode::Vnc)),
        Some("VNC: lab".to_string())
    );
    app.wait_for_settings_io();
    let saved = Config::load(Some(&app.config_path)).expect("settings reload");
    assert_eq!(saved.remote_hosts.vnc_port, 5999, "the earlier setting survives");
    let vnc = saved
        .presets
        .iter()
        .find(|preset| preset.name == "VNC: lab")
        .expect("vnc preset");
    assert_eq!(vnc.command.as_deref(), Some("127.0.0.1:5999"));
}

mod picker_in_full_app {
    use horizon_core::{RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus, SshConnection};

    use super::*;
    use crate::app::HorizonApp;
    use crate::app::test_support::{raw_input, run_app_frame_with_input};

    fn texts<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text) => out.push(text),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, out)),
            _ => {}
        }
    }

    fn label_center(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        let mut found = Vec::new();
        for shape in &output.shapes {
            texts(&shape.shape, &mut found);
        }
        found
            .iter()
            .find(|text| text.galley.text() == label)
            .map(|text| text.pos + text.galley.size() * 0.5)
    }

    fn frame(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut input = raw_input([1400.0, 900.0], None);
        input.events = events;
        run_app_frame_with_input(ctx, app, input)
    }

    fn click(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn destination_picker_opens_with_workspaces_and_panels_on_the_board() {
        let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let ops = app.board.create_workspace("Ops");
        app.open_remote_host(
            &ctx,
            launch("lab", lab_connection(), RemoteConnectMode::Ssh),
            &WorkspaceChoice::Existing(ops),
        )
        .expect("ssh panel");
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![RemoteHost {
                label: "lab".into(),
                ssh_connection: SshConnection {
                    host: "lab".into(),
                    ..SshConnection::default()
                },
                sources: RemoteHostSources::default(),
                status: RemoteHostStatus::Unknown,
                last_seen_secs: None,
                os: None,
                hostname: None,
                tags: Vec::new(),
                ips: Vec::new(),
                default_folder: None,
                machine_facts: None,
            }],
            refreshed_at: None,
        };
        // Keep discovery from replacing the fixture catalog mid-test.
        app.remote_hosts_refresh_in_flight = true;
        for _ in 0..3 {
            frame(&ctx, &mut app, Vec::new());
        }
        app.toggle_remote_hosts_overlay(&ctx);
        let mut output = frame(&ctx, &mut app, Vec::new());
        for _ in 0..3 {
            output = frame(&ctx, &mut app, Vec::new());
        }
        let picker = label_center(&output, "Remote Sessions (new)  \u{25be}").expect("picker button");
        frame(&ctx, &mut app, click(picker, true));
        frame(&ctx, &mut app, click(picker, false));
        let output = frame(&ctx, &mut app, Vec::new());
        assert!(
            label_center(&output, "Ops").is_some(),
            "picker popup did not open in the full app"
        );
        assert!(app.remote_hosts_overlay.is_some(), "overlay was dismissed by the click");
    }
}

#[test]
fn place_workspace_from_overlay_sets_machine_place_on_destination() {
    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let workspace_id = app.place_workspace_from_overlay(&ctx, "gpu-box".into(), &WorkspaceChoice::Default);
    assert_eq!(
        app.board.workspace(workspace_id).unwrap().place,
        horizon_core::WorkspacePlace::Machine("gpu-box".into())
    );
}

#[test]
fn open_remote_host_tmux_skips_session_numbers_held_by_moved_panels() {
    use crate::remote_hosts_overlay::RemoteTmuxPreset;
    use horizon_core::{RemoteHost, RemoteHostSources, RemoteHostStatus};

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let source_ws = app.board.create_workspace("Ops");
    let other_ws = app.board.create_workspace("Staging");
    let host = RemoteHost {
        label: "gpu-box".into(),
        ssh_connection: SshConnection {
            host: "127.0.0.1".into(),
            port: Some(1),
            user: Some("root".into()),
            extra_args: vec!["-o".into(), "BatchMode=yes".into()],
            ..SshConnection::default()
        },
        sources: RemoteHostSources {
            ssh_config: false,
            tailscale: false,
            machines_file: true,
        },
        status: RemoteHostStatus::Unknown,
        last_seen_secs: None,
        os: None,
        hostname: None,
        tags: Vec::new(),
        ips: Vec::new(),
        default_folder: None,
        machine_facts: None,
    };

    let first_id = app
        .open_remote_host_tmux(
            &ctx,
            &host,
            RemoteTmuxPreset::Shell,
            &WorkspaceChoice::Existing(source_ws),
        )
        .expect("first tmux panel");
    let first_session = app
        .board
        .panel(first_id)
        .unwrap()
        .machine_session()
        .unwrap()
        .to_string();
    assert!(first_session.ends_with("-1"), "{first_session}");

    app.board.assign_panel_to_workspace(first_id, other_ws);
    assert!(app.board.workspace(source_ws).unwrap().panels.is_empty());

    let second_id = app
        .open_remote_host_tmux(
            &ctx,
            &host,
            RemoteTmuxPreset::Shell,
            &WorkspaceChoice::Existing(source_ws),
        )
        .expect("second tmux panel");
    let second_session = app
        .board
        .panel(second_id)
        .unwrap()
        .machine_session()
        .unwrap()
        .to_string();
    assert_ne!(first_session, second_session);
    assert!(second_session.ends_with("-2"), "{second_session}");

    app.board.shutdown_terminal_panels();
}

#[test]
fn pinning_and_removing_tailscale_host_from_overlay_updates_machines_json_and_notice_off_ui_thread() {
    use horizon_core::{RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus};

    let (_temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let machines_path = app.session_store.home().machines_path();
    assert!(!machines_path.exists());

    let ts_host = RemoteHost {
        label: "ts-box".into(),
        ssh_connection: SshConnection {
            host: "100.64.0.12".into(),
            port: Some(2222),
            user: Some("ubuntu".into()),
            identity_file: Some("~/.ssh/ts_ed25519".into()),
            ..SshConnection::default()
        },
        sources: RemoteHostSources {
            ssh_config: false,
            tailscale: true,
            machines_file: false,
        },
        status: RemoteHostStatus::Online,
        last_seen_secs: None,
        os: None,
        hostname: None,
        tags: Vec::new(),
        ips: Vec::new(),
        default_folder: None,
        machine_facts: None,
    };
    app.remote_hosts_catalog = RemoteHostCatalog {
        hosts: vec![ts_host.clone()],
        refreshed_at: None,
    };
    app.remote_hosts_refresh_in_flight = true;
    app.toggle_remote_hosts_overlay(&ctx);

    // Invalid user override (-bad) is rejected synchronously without writing machines.json.
    let mut bad_conn = ts_host.ssh_connection.clone();
    bad_conn.user = Some("-bad".into());
    app.pin_registered_machine_async(&ctx, &ts_host, bad_conn);
    assert!(!machines_path.exists());

    // Valid pin writes machines.json off-thread, refreshes live catalog, and sets notice.
    let mut override_conn = ts_host.ssh_connection.clone();
    override_conn.user = Some("ops".into());
    app.pin_registered_machine_async(&ctx, &ts_host, override_conn);
    app.settle_browser_host_io();
    app.remote_hosts_overlay.as_mut().expect("open overlay").hold_notice();

    let stored = horizon_core::machines_file::load_registered_machines(&machines_path).expect("load machines.json");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "ts-box");
    assert_eq!(stored[0].host, "100.64.0.12");
    assert_eq!(stored[0].user.as_deref(), Some("ops"));
    assert_eq!(stored[0].port, Some(2222));
    assert_eq!(stored[0].identity_file.as_deref(), Some("~/.ssh/ts_ed25519"));
    let pinned_in_catalog = app.remote_hosts_catalog.find("ts-box").expect("pinned in catalog");
    assert!(pinned_in_catalog.sources.machines_file);
    let _ = crate::app::test_support::run_app_frame_with_input(
        &ctx,
        &mut app,
        crate::app::test_support::raw_input([1400.0, 900.0], None),
    );
    let pinned_out = crate::app::test_support::run_app_frame_with_input(
        &ctx,
        &mut app,
        crate::app::test_support::raw_input([1400.0, 900.0], None),
    );
    assert!(
        format!("{:?}", pinned_out.shapes).contains("Pinned \\\"ts-box\\\" to Machines")
            || format!("{:?}", pinned_out.shapes).contains("Pinned \"ts-box\" to Machines")
    );

    // Unpinning removes ts-box from machines.json off-thread and refreshes the catalog.
    app.remove_registered_machine_async(&ctx, "ts-box".into());
    app.settle_browser_host_io();
    app.remote_hosts_overlay.as_mut().expect("open overlay").hold_notice();
    let remaining = horizon_core::machines_file::load_registered_machines(&machines_path).expect("reload");
    assert_eq!(remaining.len(), 0);
    assert!(
        app.remote_hosts_catalog
            .find("ts-box")
            .is_none_or(|h| !h.sources.machines_file)
    );
    let removed_out = crate::app::test_support::run_app_frame_with_input(
        &ctx,
        &mut app,
        crate::app::test_support::raw_input([1400.0, 900.0], None),
    );
    assert!(
        format!("{:?}", removed_out.shapes).contains("Removed \\\"ts-box\\\" from Machines")
            || format!("{:?}", removed_out.shapes).contains("Removed \"ts-box\" from Machines")
    );
}

#[test]
fn pinning_ssh_config_proxy_jump_host_stores_alias_and_preserves_jump_route() {
    use horizon_core::{
        RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus, machine_watch::WatchTarget,
    };

    let (temp, ctx, mut app) = test_app_with_startup(ephemeral());
    let ssh_dir = temp.path().join(".ssh");
    std::fs::create_dir_all(&ssh_dir).expect("create .ssh");
    let ssh_config_path = ssh_dir.join("config");
    std::fs::write(
        &ssh_config_path,
        "Host bastion\n  HostName 198.51.100.10\n\nHost dev-box\n  HostName 10.0.0.5\n  User ubuntu\n  Port 2222\n  ProxyJump bastion\n  IdentityFile ~/.ssh/dev_ed25519\n  ForwardAgent yes\n",
    )
    .expect("write ssh config");

    let discovered = horizon_core::discover_ssh_hosts(Some(temp.path()))
        .expect("discover ssh hosts")
        .into_iter()
        .find(|entry| entry.alias == "dev-box")
        .expect("dev-box discovered");
    assert_eq!(discovered.connection.host, "10.0.0.5");
    assert_eq!(discovered.connection.proxy_jump.as_deref(), Some("bastion"));

    let ssh_host = RemoteHost {
        label: discovered.alias,
        ssh_connection: discovered.connection,
        sources: RemoteHostSources {
            ssh_config: true,
            tailscale: false,
            machines_file: false,
        },
        status: RemoteHostStatus::Unknown,
        last_seen_secs: None,
        os: None,
        hostname: None,
        tags: Vec::new(),
        ips: Vec::new(),
        default_folder: None,
        machine_facts: None,
    };
    app.remote_hosts_catalog = RemoteHostCatalog {
        hosts: vec![ssh_host.clone()],
        refreshed_at: None,
    };
    app.remote_hosts_refresh_in_flight = true;
    app.toggle_remote_hosts_overlay(&ctx);

    // Non-alias ProxyJump (overridden host) is refused synchronously rather than dropping ProxyJump.
    let mut overridden_host_conn = ssh_host.ssh_connection.clone();
    overridden_host_conn.host = "10.0.0.9".into();
    app.pin_registered_machine_async(&ctx, &ssh_host, overridden_host_conn);
    let machines_path = app.session_store.home().machines_path();
    assert!(!machines_path.exists());

    // Pinning the SSH config host stores its alias ("dev-box") and delegates config options to OpenSSH.
    let default_conn = ssh_host.ssh_connection.clone();
    app.pin_registered_machine_async(&ctx, &ssh_host, default_conn);
    app.settle_browser_host_io();

    let stored = horizon_core::machines_file::load_registered_machines(&machines_path).expect("load machines.json");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "dev-box");
    assert_eq!(stored[0].host, "dev-box");
    assert_eq!(stored[0].user, None);
    assert_eq!(stored[0].port, None);
    assert_eq!(stored[0].identity_file, None);

    let reloaded =
        horizon_core::discover_remote_hosts_for_home(Some(temp.path()), app.session_store.home()).expect("reload");
    let pinned = reloaded.find("dev-box").expect("pinned dev-box");
    assert!(pinned.sources.machines_file && pinned.sources.ssh_config);
    assert_eq!(pinned.ssh_connection.host, "dev-box");
    assert!(
        !pinned
            .ssh_connection
            .extra_args
            .iter()
            .any(|arg| arg.contains("IdentityAgent=none"))
    );
    let watch = WatchTarget::from_remote_host(pinned).expect("watch target");
    assert!(watch.args.iter().any(|arg| arg == "dev-box"));
    assert_openssh_resolves_proxy_jump(&ssh_config_path, &pinned.ssh_connection.ssh_transport_args());
    assert_openssh_resolves_proxy_jump(&ssh_config_path, &watch.args[..watch.args.len() - 1]);
}

fn assert_openssh_resolves_proxy_jump(ssh_config_path: &std::path::Path, transport_args: &[String]) {
    let Ok(version) = std::process::Command::new("ssh").arg("-V").output() else {
        return;
    };
    if !version.status.success() {
        return;
    }
    let output = std::process::Command::new("ssh")
        .arg("-F")
        .arg(ssh_config_path)
        .arg("-G")
        .args(transport_args)
        .output()
        .expect("run ssh -G");
    assert!(
        output.status.success(),
        "ssh -G failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let resolved = String::from_utf8_lossy(&output.stdout);
    assert!(resolved.lines().any(|line| line == "hostname 10.0.0.5"), "{resolved}");
    assert!(resolved.lines().any(|line| line == "user ubuntu"), "{resolved}");
    assert!(resolved.lines().any(|line| line == "port 2222"), "{resolved}");
    assert!(resolved.lines().any(|line| line == "proxyjump bastion"), "{resolved}");
    assert!(resolved.lines().any(|line| line == "forwardagent yes"), "{resolved}");
}
