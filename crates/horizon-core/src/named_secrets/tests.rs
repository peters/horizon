use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

use super::store::SecretStore;
use super::{
    MAX_NAME_CHARS, MAX_NAMED_SECRETS, MAX_VALUE_BYTES, NamedSecretError, NamedSecretState, NamedSecretVault,
    NamedSecretWorkbench, SecretName, SecretsConfig, apply, check_value, exclusive_published, expect_a_publish,
    publish, published_names, secrets_dir, secrets_path, wait_until_published,
};
use crate::panel::agent_env_for_panel;
use crate::{
    Board, CanvasViewState, Config, HorizonHome, NAMED_SECRETS_LATE_LINE, PanelId, PanelKind, PanelOptions, PanelState,
    PlaceWorkspace, RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus, RuntimeState, SessionKill,
    SshConnection, WindowConfig, WorkspacePlace, place_command, receives_named_secrets,
};

const SYNTHETIC_MARKER: &str = "DEMO_TOKEN_EXAMPLE_4f8a";

fn parse_name(text: &str) -> SecretName {
    SecretName::parse(text).expect("valid secret name")
}

fn memory_vault() -> (NamedSecretVault, Arc<SecretStore>) {
    let store = SecretStore::in_memory().expect("in-memory secret store");
    let vault = NamedSecretVault::from_memory(Arc::clone(&store));
    (vault, store)
}

fn screen_with(board: &mut Board, panel: PanelId, wanted: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        board.process_output();
        let text = board
            .panel(panel)
            .and_then(crate::Panel::terminal)
            .map_or_else(String::new, |terminal| terminal.last_lines_text(24));
        if text.contains(wanted) || Instant::now() >= deadline {
            return text;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn secret_name_accepts_upper_case_env_identifiers_and_rejects_malformed_names() {
    for valid in [
        "A",
        "EXAMPLE_AGENT_TOKEN",
        "DEMO_TOKEN_2",
        "BROWSERSTACK_USERNAME",
        "BROWSERSTACK_ACCESS_KEY",
        "HOMES",
        "TERMINAL_KEY",
        "LANGUAGE_KEY",
    ] {
        assert_eq!(parse_name(valid).as_str(), valid);
    }

    for invalid in [
        "",
        "a",
        "_LEADING",
        "1LEADING",
        "WITH-DASH",
        "WITH SPACE",
        "lower_CASE",
        "A.B",
        "ghp_ accidental_token_paste_in_name_field",
    ] {
        let err = SecretName::parse(invalid).expect_err("invalid identifier");
        assert_eq!(err, NamedSecretError::InvalidName, "{invalid:?}");
        if !invalid.is_empty() && invalid.len() > 2 {
            assert!(
                !err.to_string().contains(invalid),
                "InvalidName must never echo untrusted text: {err}"
            );
        }
    }

    let max_len = "A".repeat(MAX_NAME_CHARS);
    assert!(SecretName::parse(&max_len).is_ok());
    assert_eq!(
        SecretName::parse(&format!("{max_len}A")),
        Err(NamedSecretError::InvalidName)
    );
}

#[test]
fn secret_name_refuses_every_dangerous_system_toolchain_and_horizon_variable() {
    for reserved in [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "TERM",
        "LANG",
        "IFS",
        "ENV",
        "BASH_ENV",
        "ZDOTDIR",
        "CDPATH",
        "PROMPT_COMMAND",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "TMPDIR",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "DYLD_INSERT_LIBRARIES",
        "SSH_AUTH_SOCK",
        "SSH_ASKPASS",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTFLAGS",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "NODE_OPTIONS",
        "PYTHONSTARTUP",
        "PYTHONPATH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "SUDO_ASKPASS",
        "BASH_FUNC_WHICH",
        "HORIZON",
        "HORIZON_HOME",
        "HORIZON_BROWSER_ACTOR",
        "CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN",
        "CODEX_HOME",
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        assert!(
            matches!(SecretName::parse(reserved), Err(NamedSecretError::ReservedName { .. })),
            "{reserved} must be refused by the reserved denylist"
        );
    }
}

#[test]
fn value_validation_and_debug_never_leak_secret_bytes() {
    let name = parse_name("EXAMPLE_AGENT_TOKEN");
    assert!(check_value(&name, b"x").is_ok());
    assert!(check_value(&name, SYNTHETIC_MARKER.as_bytes()).is_ok());
    assert!(check_value(&name, &vec![b'k'; MAX_VALUE_BYTES]).is_ok());

    assert_eq!(
        check_value(&name, b""),
        Err(NamedSecretError::InvalidValue {
            name: "EXAMPLE_AGENT_TOKEN".to_owned(),
        })
    );
    assert_eq!(
        check_value(&name, &vec![b'k'; MAX_VALUE_BYTES + 1]),
        Err(NamedSecretError::InvalidValue {
            name: "EXAMPLE_AGENT_TOKEN".to_owned(),
        })
    );

    for bad in [
        &b"line1\nDEMO_TOKEN_EXAMPLE"[..],
        b"line1\rDEMO_TOKEN_EXAMPLE",
        b"nul\0DEMO_TOKEN_EXAMPLE",
        b"\xff\xfeDEMO_TOKEN_EXAMPLE",
    ] {
        let error = check_value(&name, bad).expect_err("non-line UTF-8 text must fail");
        assert_eq!(
            error,
            NamedSecretError::ValueNotText {
                name: "EXAMPLE_AGENT_TOKEN".to_owned(),
            }
        );
        assert!(
            !error.to_string().contains("DEMO_TOKEN_EXAMPLE"),
            "error text leaked value: {error}"
        );
    }

    let _guard = exclusive_published();
    let (vault, store) = memory_vault();
    vault.put(&name, SYNTHETIC_MARKER.as_bytes()).expect("store marker");
    let bench = NamedSecretWorkbench::spawn(Arc::new(vault), std::slice::from_ref(&name), None);
    for formatted in [
        format!("{store:?}"),
        format!("{:?}", bench.vault()),
        format!("{bench:?}"),
    ] {
        assert!(
            !formatted.contains(SYNTHETIC_MARKER),
            "Debug output leaked secret value: {formatted}"
        );
    }
}

#[test]
fn config_store_and_export_persist_only_names_and_reject_value_fields() {
    let _guard = exclusive_published();
    let default_yaml = Config::default().to_yaml().expect("default yaml");
    assert!(
        !default_yaml.contains("secrets:"),
        "empty secrets section stays omitted from YAML: {default_yaml}"
    );

    let temp = tempfile::tempdir().expect("tempdir");
    let home = HorizonHome::from_root(temp.path().join(".horizon"));
    let config_path = home.config_path();
    let export_path = temp.path().join("exported.yaml");

    let vault = NamedSecretVault::from_home(&home);
    let secret_name = parse_name("EXAMPLE_AGENT_TOKEN");
    vault
        .put(&secret_name, SYNTHETIC_MARKER.as_bytes())
        .expect("persist secret value");

    let config = Config {
        secrets: SecretsConfig {
            names: vec!["EXAMPLE_AGENT_TOKEN".to_owned()],
        },
        ..Config::default()
    };
    Config::save(&config_path, &config).expect("save config to settings.sqlite");

    let loaded = Config::load(Some(&config_path)).expect("load config from settings.sqlite");
    assert_eq!(loaded.secrets.names, vec!["EXAMPLE_AGENT_TOKEN".to_owned()]);

    Config::export(&config_path, &export_path).expect("export config");
    let exported = std::fs::read_to_string(&export_path).expect("read exported yaml");
    assert!(exported.contains("EXAMPLE_AGENT_TOKEN"), "{exported}");
    assert!(
        !exported.contains(SYNTHETIC_MARKER),
        "--export-config must never export secret values: {exported}"
    );

    let settings_bytes = std::fs::read(temp.path().join(".horizon").join("settings.sqlite")).expect("settings.sqlite");
    assert!(
        !settings_bytes
            .windows(SYNTHETIC_MARKER.len())
            .any(|window| window == SYNTHETIC_MARKER.as_bytes()),
        "settings.sqlite must never hold secret values"
    );

    let value_bearing_yaml = "version: 11\nsecrets:\n  names:\n    - EXAMPLE_AGENT_TOKEN\n  values:\n    EXAMPLE_AGENT_TOKEN: DEMO_TOKEN_EXAMPLE\n";
    assert!(
        Config::from_yaml(value_bearing_yaml).is_err(),
        "unknown fields under secrets must be rejected"
    );
    assert!(
        Config::from_yaml("version: 11\nsecrets:\n  names:\n    - LD_PRELOAD\n").is_err(),
        "reserved names in config must fail validation"
    );
}

#[cfg(unix)]
#[test]
fn unix_secret_store_enforces_modes_single_connection_and_rejects_symlinks_and_open_modes() {
    use std::os::unix::fs::PermissionsExt as _;

    let _guard = exclusive_published();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = HorizonHome::from_root(temp.path().join("home"));
    let dir = secrets_dir(&home);
    let db_path = secrets_path(&home);

    // Refresh with no secrets stored creates neither the directory nor the file.
    let vault = NamedSecretVault::from_home(&home);
    vault.set_names(["EXAMPLE_AGENT_TOKEN".to_owned()]);
    assert!(vault.refresh().expect("missing store is empty").is_empty());
    assert!(!dir.exists(), "refresh must not create empty secrets dir");
    assert!(!db_path.exists(), "refresh must not create empty secrets.sqlite");

    // Storing a value creates 0700 dir and 0600 regular file with DELETE journal (no -wal/-shm).
    let token = parse_name("EXAMPLE_AGENT_TOKEN");
    vault.put(&token, SYNTHETIC_MARKER.as_bytes()).expect("store value");
    let mode_of = |p: &Path| std::fs::symlink_metadata(p).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode_of(&dir), 0o700);
    assert_eq!(mode_of(&db_path), 0o600);
    for sidecar in ["secrets.sqlite-wal", "secrets.sqlite-shm"] {
        assert!(!dir.join(sidecar).exists(), "{sidecar} must not remain beside database");
    }

    // Reopening the same path reuses the single in-process SQLite connection.
    let second = SecretStore::open_or_create(db_path.clone()).expect("second handle");
    assert_eq!(SecretStore::open_count(&db_path), 1);
    assert_eq!(
        second
            .read("named/EXAMPLE_AGENT_TOKEN")
            .expect("read")
            .as_deref()
            .map(Vec::as_slice),
        Some(SYNTHETIC_MARKER.as_bytes())
    );
    drop(second);

    // Widening file permissions (0644) is rejected even while cached in memory, and clears published values.
    std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o644)).expect("widen file mode");
    assert!(matches!(vault.refresh(), Err(NamedSecretError::Unavailable { .. })));
    assert!(published_names().is_empty(), "unreadable store clears published values");
    std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600)).expect("restore 0600");
    assert_eq!(vault.refresh().expect("restored file"), vec![token.clone()]);

    // Widening directory permissions (0755) is rejected.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("widen dir mode");
    assert!(matches!(vault.value(&token), Err(NamedSecretError::Unavailable { .. })));
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("restore 0700");
    assert!(vault.contains(&token).expect("restored dir"));

    // Symlinked secrets.sqlite is rejected.
    let target_file = temp.path().join("outside.sqlite");
    std::fs::copy(&db_path, &target_file).expect("copy db");
    std::fs::set_permissions(&target_file, std::fs::Permissions::from_mode(0o600)).expect("chmod outside");
    std::fs::remove_file(&db_path).expect("unlink real db");
    std::os::unix::fs::symlink(&target_file, &db_path).expect("symlink db");
    assert!(matches!(vault.value(&token), Err(NamedSecretError::Unavailable { .. })));
    assert!(matches!(
        vault.put(&token, b"replacement"),
        Err(NamedSecretError::Unavailable { .. })
    ));

    // Unlinked secrets.sqlite reports NoValue rather than stale cached data.
    std::fs::remove_file(&db_path).expect("remove symlink");
    assert_eq!(vault.state(&token), Ok(NamedSecretState::NoValue));

    // Symlinked secrets directory is rejected.
    std::fs::remove_dir_all(&dir).expect("remove secrets dir");
    let target_dir = temp.path().join("outside-dir");
    std::fs::create_dir(&target_dir).expect("create outside dir");
    std::fs::set_permissions(&target_dir, std::fs::Permissions::from_mode(0o700)).expect("chmod outside dir");
    std::os::unix::fs::symlink(&target_dir, &dir).expect("symlink dir");
    assert!(matches!(
        vault.put(&token, b"replacement"),
        Err(NamedSecretError::Unavailable { .. })
    ));
}

#[test]
fn only_local_agent_panels_receive_named_secrets_never_shells_ssh_or_remote_machines() {
    let _guard = exclusive_published();
    let token = parse_name("EXAMPLE_AGENT_TOKEN");
    publish(BTreeMap::from([(token, Zeroizing::new(SYNTHETIC_MARKER.to_owned()))]));

    for agent_kind in [
        PanelKind::Codex,
        PanelKind::Claude,
        PanelKind::OpenCode,
        PanelKind::Agy,
        PanelKind::KiloCode,
        PanelKind::Pi,
        PanelKind::Grok,
    ] {
        assert!(receives_named_secrets(agent_kind, None, None));
        let local_env = agent_env_for_panel(agent_kind, "agent-panel", true, None, None);
        assert_eq!(
            local_env.get("EXAMPLE_AGENT_TOKEN").map(String::as_str),
            Some(SYNTHETIC_MARKER),
            "local {agent_kind:?} must receive named secrets"
        );

        let ssh_conn = SshConnection {
            host: "127.0.0.1".to_owned(),
            ..SshConnection::default()
        };
        assert!(!receives_named_secrets(agent_kind, Some(&ssh_conn), None));
        assert!(!receives_named_secrets(agent_kind, None, Some("gpu-box")));
        let ssh_env = agent_env_for_panel(agent_kind, "agent-panel", true, Some(&ssh_conn), None);
        let machine_env = agent_env_for_panel(agent_kind, "agent-panel", true, None, Some("gpu-box"));
        assert!(!ssh_env.contains_key("EXAMPLE_AGENT_TOKEN"));
        assert!(!machine_env.contains_key("EXAMPLE_AGENT_TOKEN"));
    }

    for non_agent in [
        PanelKind::Shell,
        PanelKind::Command,
        PanelKind::Ssh,
        PanelKind::Browser,
        PanelKind::Device,
    ] {
        assert!(!receives_named_secrets(non_agent, None, None));
        let env = agent_env_for_panel(non_agent, "other-panel", true, None, None);
        assert!(!env.contains_key("EXAMPLE_AGENT_TOKEN"));
        assert!(!env.values().any(|val| val.contains(SYNTHETIC_MARKER)));
    }

    // Remote machine placement transforms an agent panel into SSH without leaking secret names or values.
    let catalog = RemoteHostCatalog {
        hosts: vec![RemoteHost {
            label: "gpu-box".to_owned(),
            ssh_connection: SshConnection {
                host: "127.0.0.1".to_owned(),
                port: Some(2222),
                user: Some("deploy".to_owned()),
                ..SshConnection::default()
            },
            sources: RemoteHostSources {
                machines_file: true,
                ssh_config: false,
                tailscale: false,
            },
            status: RemoteHostStatus::Online,
            last_seen_secs: None,
            os: None,
            hostname: None,
            tags: Vec::new(),
            ips: Vec::new(),
            default_folder: Some("/workspace".to_owned()),
            machine_facts: None,
        }],
        refreshed_at: None,
    };
    let mut placed = PanelOptions {
        kind: PanelKind::Claude,
        name: Some("Claude".to_owned()),
        ..PanelOptions::default()
    };
    place_command(
        &mut placed,
        &WorkspacePlace::Machine("gpu-box".to_owned()),
        &catalog,
        &PlaceWorkspace {
            local_id: "1a2b3c4d-0000",
            sessions: &[],
        },
    )
    .expect("place remote agent");
    assert_eq!(placed.kind, PanelKind::Ssh);
    let conn = placed.ssh_connection.as_ref().expect("ssh connection");
    let kill = SessionKill::over(conn, "hz-1a2b3c4d-1").expect("session kill");
    for arg in conn.to_command_args().into_iter().chain(kill.args) {
        assert!(!arg.contains(SYNTHETIC_MARKER));
        assert!(!arg.contains("EXAMPLE_AGENT_TOKEN"));
    }
}

#[test]
fn live_agent_pty_reads_secret_plain_shell_gets_none_and_saved_session_omits_value() {
    let _guard = exclusive_published();
    let token = parse_name("EXAMPLE_AGENT_TOKEN");
    publish(BTreeMap::from([(token, Zeroizing::new(SYNTHETIC_MARKER.to_owned()))]));

    let mut board = Board::new();
    let workspace = board.create_workspace("secrets");
    let agent = board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Pi,
                name: Some("Secrets agent".to_owned()),
                command: Some("/bin/sh".to_owned()),
                args: vec![
                    "-c".to_owned(),
                    "printf 'agent-token:%s:end\\n' \"$EXAMPLE_AGENT_TOKEN\"".to_owned(),
                ],
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("spawn local agent panel");
    let agent_screen = screen_with(&mut board, agent, &format!("agent-token:{SYNTHETIC_MARKER}:end"));
    assert!(
        agent_screen.contains(&format!("agent-token:{SYNTHETIC_MARKER}:end")),
        "local agent PTY must read named secret: {agent_screen}"
    );

    let shell = board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Shell,
                command: Some("/bin/sh".to_owned()),
                args: vec![
                    "-c".to_owned(),
                    "printf 'shell-token:%s:end\\n' \"$EXAMPLE_AGENT_TOKEN\"".to_owned(),
                ],
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("spawn shell panel");
    let shell_screen = screen_with(&mut board, shell, "shell-token::end");
    assert!(
        shell_screen.contains("shell-token::end") && !shell_screen.contains(SYNTHETIC_MARKER),
        "plain shell panel must never receive named secret: {shell_screen}"
    );

    // Persisted session state contains no secret value, and a restored agent panel gets the secret again.
    let state = RuntimeState::from_board(&board, WindowConfig::default(), CanvasViewState::default());
    let yaml = state.to_yaml().expect("runtime yaml");
    assert!(
        !yaml.contains(SYNTHETIC_MARKER),
        "runtime.yaml must hold no secret value"
    );

    let saved = RuntimeState::from_yaml(&yaml).expect("parse runtime yaml");
    let saved_panel: PanelState = saved.workspaces[0]
        .panels
        .iter()
        .find(|p| p.name == "Secrets agent")
        .cloned()
        .expect("saved agent panel");
    assert!(
        !serde_json::to_string(&saved_panel)
            .expect("json")
            .contains(SYNTHETIC_MARKER)
    );

    let mut restored = Board::new();
    let restored_ws = restored.create_workspace("restored");
    let restored_agent = restored
        .create_panel(saved_panel.to_panel_options(&Config::default().browser), restored_ws)
        .expect("restore agent panel");
    let restored_screen = screen_with(
        &mut restored,
        restored_agent,
        &format!("agent-token:{SYNTHETIC_MARKER}:end"),
    );
    assert!(restored_screen.contains(&format!("agent-token:{SYNTHETIC_MARKER}:end")));

    board.shutdown_terminal_panels();
    restored.shutdown_terminal_panels();
}

#[test]
fn startup_publish_wait_and_workbench_nonblocking_submission_behave_deterministically() {
    let _guard = exclusive_published();
    let token = parse_name("EXAMPLE_AGENT_TOKEN");

    // Late publish within bound succeeds.
    expect_a_publish();
    let publisher = thread::spawn({
        let token = token.clone();
        move || {
            thread::sleep(Duration::from_millis(60));
            publish(BTreeMap::from([(token, Zeroizing::new(SYNTHETIC_MARKER.to_owned()))]));
        }
    });
    assert!(wait_until_published(Duration::from_secs(2)));
    publisher.join().expect("publisher thread");
    let mut env = HashMap::new();
    apply(&mut env);
    assert_eq!(
        env.get("EXAMPLE_AGENT_TOKEN").map(String::as_str),
        Some(SYNTHETIC_MARKER)
    );

    // Timed-out publish replays NAMED_SECRETS_LATE_LINE into a restored local agent panel.
    expect_a_publish();
    assert!(!wait_until_published(Duration::from_millis(30)));
    let mut board = Board::new();
    let ws = board.create_workspace("late");
    let panel = board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Pi,
                cols: 120,
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), "printf 'done\\n'".to_owned()],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("late agent panel");
    let screen = screen_with(&mut board, panel, "done");
    assert!(
        screen.contains("The named secrets of this computer were not read in time"),
        "timed-out startup wait must replay notice: {screen} (expected {NAMED_SECRETS_LATE_LINE:?})"
    );
    board.shutdown_terminal_panels();

    // Paused worker never stalls workbench.store / delete / poll on the caller thread.
    let (vault, _) = memory_vault();
    let mut bench = NamedSecretWorkbench::spawn(Arc::new(vault), &[], None);
    let (entered, release) = bench.pause_for_test();
    entered.wait();

    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        let _ = release.send(());
    });
    let start = Instant::now();
    bench.store(token.clone(), Zeroizing::new(SYNTHETIC_MARKER.as_bytes().to_vec()));
    bench.poll();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(50),
        "workbench.store blocked caller for {elapsed:?}"
    );
    assert!(bench.is_busy());
    assert_eq!(bench.state(&token), NamedSecretState::Checking);

    releaser.join().expect("release paused worker");
    let deadline = Instant::now() + Duration::from_secs(5);
    while bench.is_busy() && Instant::now() < deadline {
        bench.poll();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(bench.state(&token), NamedSecretState::Present);
    assert_eq!(MAX_NAMED_SECRETS, 64);
}

fn spawn_restart_probe(
    board: &mut Board,
    ws: crate::WorkspaceId,
    tag: &str,
    machine: Option<&str>,
    ssh_connection: Option<SshConnection>,
) -> PanelId {
    board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Pi,
                cols: 120,
                machine: machine.map(str::to_owned),
                ssh_connection,
                command: Some("/bin/sh".to_owned()),
                args: vec![
                    "-c".to_owned(),
                    format!("printf '{tag}:%s:end\\n' \"$EXAMPLE_AGENT_TOKEN\""),
                ],
                ..PanelOptions::default()
            },
            ws,
        )
        .expect("spawn restart probe")
}

#[test]
fn restart_enforces_local_agent_isolation_and_replays_late_publish_notice() {
    let _guard = exclusive_published();
    let token = parse_name("EXAMPLE_AGENT_TOKEN");
    let ssh_target = SshConnection {
        host: "devbox.example.invalid".to_owned(),
        ..SshConnection::default()
    };

    let mut board = Board::new();
    let ws = board.create_workspace("restart-isolation");

    let local_agent = spawn_restart_probe(&mut board, ws, "local-restart", None, None);
    let machine_agent = spawn_restart_probe(&mut board, ws, "machine-restart", Some("gpu-box"), None);
    let ssh_agent = spawn_restart_probe(&mut board, ws, "ssh-restart", None, Some(ssh_target));

    assert!(screen_with(&mut board, local_agent, "local-restart::end").contains("local-restart::end"));
    assert!(screen_with(&mut board, machine_agent, "machine-restart::end").contains("machine-restart::end"));
    assert!(screen_with(&mut board, ssh_agent, "ssh-restart::end").contains("ssh-restart::end"));

    publish(BTreeMap::from([(token, Zeroizing::new(SYNTHETIC_MARKER.to_owned()))]));

    for id in [local_agent, machine_agent, ssh_agent] {
        board.panel_mut(id).expect("agent panel").restart().expect("restart");
    }

    let local_screen = screen_with(
        &mut board,
        local_agent,
        &format!("local-restart:{SYNTHETIC_MARKER}:end"),
    );
    assert!(
        local_screen.contains(&format!("local-restart:{SYNTHETIC_MARKER}:end")),
        "restarted local agent must receive published secret: {local_screen}"
    );

    let machine_screen = screen_with(&mut board, machine_agent, "machine-restart::end");
    assert!(
        machine_screen.contains("machine-restart::end") && !machine_screen.contains(SYNTHETIC_MARKER),
        "restarted remote-machine agent must never receive named secret: {machine_screen}"
    );

    let ssh_screen = screen_with(&mut board, ssh_agent, "ssh-restart::end");
    assert!(
        ssh_screen.contains("ssh-restart::end") && !ssh_screen.contains(SYNTHETIC_MARKER),
        "restarted SSH agent must never receive named secret: {ssh_screen}"
    );

    super::clear_published();
    expect_a_publish();
    assert!(!wait_until_published(Duration::from_millis(20)));
    for id in [local_agent, machine_agent] {
        board
            .panel_mut(id)
            .expect("agent panel")
            .restart()
            .expect("restart after timeout");
    }

    let late_local = screen_with(&mut board, local_agent, "local-restart::end");
    assert!(
        late_local.contains("The named secrets of this computer were not read in time"),
        "restarted local agent after publish timeout must replay late notice: {late_local}"
    );
    let late_machine = screen_with(&mut board, machine_agent, "machine-restart::end");
    assert!(
        !late_machine.contains("The named secrets of this computer were not read in time"),
        "restarted remote-machine agent must not replay local late notice: {late_machine}"
    );

    board.shutdown_terminal_panels();
}
