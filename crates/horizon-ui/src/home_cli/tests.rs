mod e2e;
mod join;
mod publish;
mod restart;

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use horizon_core::HorizonHome;
use horizon_core::restart_drain::RestartDrain;
use horizon_core::sync::{
    DEFAULT_HUB_PORT, HomePairedDevice, HomePairingCode, HomeTailscaleStatus, PairingQrMatrix, SyncDeviceRole,
    SyncHomeConfig, SyncHomeService,
};
use zeroize::Zeroizing;

use super::format::{
    HomeStatusView, RevokeResolveError, format_code_output, format_code_output_with_style, format_devices_output,
    format_home_summary, format_status_output, resolve_revoke_target,
};
use super::ipc::{
    CONTROL_SOCKET_NAME, CONTROL_SUBDIR, ControlIpcError, ControlRequest, ControlResponse, ControlServer,
    MAX_IPC_FRAME_BYTES, send_control_request,
};
use super::join::{JoinArgs, JoinInput};
use super::service::{
    ServiceSpec, launch_agent_plist_path, remove_service_unit_file, render_launch_agent_plist, render_systemd_unit,
    systemd_unit_path, write_private_service_file,
};
use super::{HomeCommand, parse_home_args};
use crate::app::headless::HeadlessStopHandle;

fn parse_home(raw: &[&str]) -> Result<(HomeCommand, Option<PathBuf>), String> {
    let mut cfg = None;
    let mut iter = raw.iter().map(|s| (*s).to_owned()).peekable();
    let cmd = parse_home_args(&mut iter, &mut cfg)?;
    Ok((cmd, cfg))
}

#[test]
fn parse_home_args_accepts_subcommands_and_rejects_malformed_inputs() {
    assert_eq!(
        parse_home(&[]),
        Ok((
            HomeCommand::Start {
                no_service: false,
                port: None
            },
            None
        ))
    );
    assert_eq!(
        parse_home(&["--no-service", "--port", "9443", "--config", "custom.yaml"]),
        Ok((
            HomeCommand::Start {
                no_service: true,
                port: Some(9443)
            },
            Some(PathBuf::from("custom.yaml"))
        ))
    );
    assert_eq!(
        parse_home(&["code"]),
        Ok((
            HomeCommand::Code {
                view_and_approve: false
            },
            None
        ))
    );
    assert_eq!(
        parse_home(&["code", "--view-and-approve"]),
        Ok((HomeCommand::Code { view_and_approve: true }, None))
    );
    assert_eq!(parse_home(&["status"]), Ok((HomeCommand::Status, None)));
    assert_eq!(parse_home(&["devices"]), Ok((HomeCommand::Devices, None)));
    assert_eq!(
        parse_home(&["revoke", "Work Laptop"]),
        Ok((
            HomeCommand::Revoke {
                target: "Work Laptop".into()
            },
            None
        ))
    );
    assert_eq!(parse_home(&["stop"]), Ok((HomeCommand::Stop, None)));
    assert_eq!(parse_home(&["--help"]), Ok((HomeCommand::Help, None)));
    assert_eq!(
        parse_home(&[
            "run",
            "--port",
            "0",
            "--tailnet-ip",
            "100.64.0.10",
            "--device-name",
            "cloud-node",
            "--dns-name",
            "cloud-node.example.ts.net"
        ]),
        Ok((
            HomeCommand::Run {
                port: 0,
                tailnet_ips: Some(vec!["100.64.0.10".parse::<IpAddr>().expect("ip")]),
                device_name: Some("cloud-node".into()),
                dns_name: Some("cloud-node.example.ts.net".into()),
                share_desktop: None,
            },
            None
        ))
    );

    for bad in [
        &["unknown"][..],
        &["code", "--bogus"],
        &["status", "extra"],
        &["status", "--view-and-approve"],
        &["devices", "extra"],
        &["revoke"],
        &["revoke", "   "],
        &["revoke", "--flag"],
        &["--port"],
        &["--port", "70000"],
        &["stop", "--view-and-approve"],
    ] {
        assert!(parse_home(bad).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn parse_home_args_reads_join_link_or_home_and_code() {
    let Ok((HomeCommand::Join(join), None)) = parse_home(&[
        "join",
        "--home",
        "studio:7443",
        "--code",
        "ABCD-EFGH",
        "--name",
        "laptop",
        "--replace",
    ]) else {
        panic!("expected join with --home and --code");
    };
    assert_eq!(join.device_name.as_deref(), Some("laptop"));
    assert!(join.replace);
    assert!(matches!(join.input, JoinInput::Address { ref home, .. } if home == "studio:7443"));
    assert!(!format!("{join:?}").contains("ABCD"), "Debug output must hide the code");
    assert!(matches!(
        parse_home(&["join", "horizon://pair?home=studio&code=ABCD-EFGH"]),
        Ok((
            HomeCommand::Join(JoinArgs {
                input: JoinInput::Link(_),
                replace: false,
                ..
            }),
            None
        ))
    ));

    for bad in [
        &["join"][..],
        &["join", "--home", "studio"],
        &["join", "--code", "ABCD-EFGH"],
        &[
            "join",
            "horizon://pair?home=studio&code=ABCD-EFGH",
            "--home",
            "studio",
            "--code",
            "ABCD-EFGH",
        ],
        &["join", "--name"],
        &["join", "--home", "studio", "--code", "ABCD-EFGH", "extra"],
    ] {
        assert!(parse_home(bad).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn h4_summary_code_devices_and_revoke_matching_follow_spec() {
    let status = HomeStatusView {
        home_name: "cloud-node".into(),
        node_id: "cloud-node".into(),
        listen_port: DEFAULT_HUB_PORT,
        listen_addrs: Vec::new(),
        tailscale_online: true,
        tailscale_status: HomeTailscaleStatus::Ready,
        tailnet_reachable: true,
        dns_name: Some("cloud-node.example.ts.net".into()),
        tailnet_ips: vec!["100.64.0.42".parse().expect("ip")],
        devices: Vec::new(),
        pending_restart: None,
        health: None,
        now_ms: 1_000_000,
    };
    let code = HomePairingCode {
        code_id: "pair-1".into(),
        pairing_code: Zeroizing::new("K7QF-29MX".into()),
        role: SyncDeviceRole::Full,
        expires_at_ms: 1_600_000,
    };

    let summary = format_home_summary(&status, &code, None).expect("format summary");
    let expected = "\
Horizon home is running on cloud-node.

  Address  cloud-node.example.ts.net
  Code     K7QF-29MX   Full access · single use · 10 min
  Link     horizon://pair?home=cloud-node.example.ts.net&code=K7QF-29MX

  Devices  none yet

  New code  horizon home code [--view-and-approve]
  Devices   horizon home devices
  Remove    horizon home revoke <device>
  Stop      horizon home stop
";
    assert_eq!(summary, expected);

    let mut offline_ts = status.clone();
    offline_ts.tailscale_online = false;
    offline_ts.listen_port = 9443;
    let va_code = HomePairingCode {
        code_id: "pair-2".into(),
        pairing_code: Zeroizing::new("ABCD-2345".into()),
        role: SyncDeviceRole::ViewAndApprove,
        expires_at_ms: 1_600_000,
    };
    let code_text = format_code_output(&offline_ts, &va_code).expect("code output");
    assert!(code_text.contains("Tailscale is not on."));
    assert!(code_text.contains("ABCD-2345   View & approve · single use · 10 min"));
    assert!(code_text.contains("horizon://pair?home=127.0.0.1:9443&code=ABCD-2345"));

    let devices = vec![
        HomePairedDevice {
            device_id: "dev-alpha".into(),
            display_name: "Laptop".into(),
            role: SyncDeviceRole::Full,
            online: true,
            created_at_ms: 100_000,
            last_seen_ms: 1_000_000,
        },
        HomePairedDevice {
            device_id: "dev-beta".into(),
            display_name: "Phone".into(),
            role: SyncDeviceRole::ViewAndApprove,
            online: false,
            created_at_ms: 100_000,
            last_seen_ms: 700_000,
        },
        HomePairedDevice {
            device_id: "dev-gamma".into(),
            display_name: "Laptop".into(),
            role: SyncDeviceRole::Full,
            online: false,
            created_at_ms: 100_000,
            last_seen_ms: 0,
        },
    ];
    let dev_table = format_devices_output("cloud-node", &devices, 1_000_000);
    assert!(dev_table.contains("Laptop"));
    assert!(dev_table.contains("dev-alpha"));
    assert!(dev_table.contains("Online"));
    assert!(dev_table.contains("Last seen 5m ago"));
    assert!(format_devices_output("cloud-node", &[], 1_000_000).contains("none yet"));

    assert_eq!(
        resolve_revoke_target(&devices, "dev-alpha").map(|d| d.device_id.as_str()),
        Ok("dev-alpha")
    );
    assert_eq!(
        resolve_revoke_target(&devices, "phone").map(|d| d.device_id.as_str()),
        Ok("dev-beta")
    );
    assert!(matches!(
        resolve_revoke_target(&devices, "Laptop"),
        Err(RevokeResolveError::Ambiguous { .. })
    ));
    assert!(matches!(
        resolve_revoke_target(&devices, "missing"),
        Err(RevokeResolveError::NotFound(_))
    ));
}

#[test]
fn h4_code_output_appends_plain_and_ansi_qr_blocks_after_link() {
    let status = HomeStatusView {
        home_name: "home.example".into(),
        node_id: "home-example".into(),
        listen_port: 9443,
        listen_addrs: Vec::new(),
        tailscale_online: false,
        tailscale_status: HomeTailscaleStatus::Stopped,
        tailnet_reachable: false,
        dns_name: Some("home.example".into()),
        tailnet_ips: Vec::new(),
        devices: Vec::new(),
        pending_restart: None,
        health: None,
        now_ms: 1_000_000,
    };
    let va_code = HomePairingCode {
        code_id: "pair-qr".into(),
        pairing_code: Zeroizing::new("ABCD-2345".into()),
        role: SyncDeviceRole::ViewAndApprove,
        expires_at_ms: 1_600_000,
    };
    let expected_link = "horizon://pair?home=127.0.0.1:9443&code=ABCD-2345";
    let code_text = format_code_output(&status, &va_code).expect("code output");
    let expected_qr = PairingQrMatrix::encode(expected_link)
        .expect("encode expected qr")
        .to_terminal_blocks("  ");
    assert!(code_text.ends_with(&expected_qr));
    let link_pos = code_text.find(expected_link).expect("link pos");
    let qr_pos = code_text.find(&expected_qr).expect("qr pos");
    assert!(qr_pos > link_pos, "QR blocks must follow the pairing link");

    let ansi_code_text = format_code_output_with_style(&status, &va_code, true).expect("ansi code output");
    let expected_ansi_qr = PairingQrMatrix::encode(expected_link)
        .expect("encode expected ansi qr")
        .to_ansi_terminal_blocks("  ");
    assert!(ansi_code_text.ends_with(&expected_ansi_qr));
}

#[test]
fn systemd_and_launchd_service_generators_escape_paths_and_reject_injection() {
    let default_spec = ServiceSpec {
        executable: PathBuf::from("/usr/local/bin/horizon"),
        home_root: PathBuf::from("/home/alice/.horizon"),
        default_home_root: Some(PathBuf::from("/home/alice/.horizon")),
        config_path: PathBuf::from("/home/alice/.horizon/config.yaml"),
        horizon_home_override: None,
        path_env: Some("/usr/local/bin:/usr/bin".into()),
        log_file: PathBuf::from("/home/alice/.horizon/logs/home.log"),
        port: None,
    };
    assert_eq!(default_spec.systemd_unit_name(), "horizon-home.service");
    assert_eq!(default_spec.launchd_label(), "io.horizon.home");
    assert_eq!(
        systemd_unit_path(&default_spec, None, Path::new("/home/alice")),
        PathBuf::from("/home/alice/.config/systemd/user/horizon-home.service")
    );
    assert_eq!(
        systemd_unit_path(&default_spec, Some(Path::new("/custom/xdg")), Path::new("/home/alice")),
        PathBuf::from("/custom/xdg/systemd/user/horizon-home.service")
    );
    assert_eq!(
        launch_agent_plist_path(&default_spec, Path::new("/Users/alice")),
        PathBuf::from("/Users/alice/Library/LaunchAgents/io.horizon.home.plist")
    );
    let default_plist = render_launch_agent_plist(&default_spec).expect("render default launchd plist");
    assert!(default_plist.contains("<string>io.horizon.home</string>"));

    let spec = ServiceSpec {
        executable: PathBuf::from("/opt/Horizon 100%/bin/horizon$1"),
        home_root: PathBuf::from("/home/alice/.horizon&custom"),
        default_home_root: Some(PathBuf::from("/home/alice/.horizon")),
        config_path: PathBuf::from("/home/alice/.horizon/config \"main\".yaml"),
        horizon_home_override: Some(PathBuf::from("/home/alice/.horizon&custom")),
        path_env: Some("/usr/local/bin:/usr/bin".into()),
        log_file: PathBuf::from("/home/alice/.horizon&custom/logs/home<1>.log"),
        port: Some(9443),
    };

    let unit = render_systemd_unit(&spec).expect("render systemd unit");
    assert!(unit.contains(
        "ExecStart=\"/opt/Horizon 100%%/bin/horizon$$1\" \"--config\" \"/home/alice/.horizon/config \\\"main\\\".yaml\" \"home\" \"run\" \"--port\" \"9443\""
    ));
    assert!(unit.contains("Environment=\"HORIZON_HOME=/home/alice/.horizon&custom\""));
    assert!(unit.contains("Restart=on-failure"));
    assert!(unit.contains("RestartSec=3"));
    assert!(unit.contains("WantedBy=default.target"));

    let plist = render_launch_agent_plist(&spec).expect("render launchd plist");
    let expected_label_tag = format!("<string>{}</string>", spec.launchd_label());
    assert!(plist.contains(&expected_label_tag), "{plist}");
    assert!(plist.contains("<string>/opt/Horizon 100%/bin/horizon$1</string>"));
    assert!(plist.contains("<string>/home/alice/.horizon/config &quot;main&quot;.yaml</string>"));
    assert!(plist.contains("<string>/home/alice/.horizon&amp;custom</string>"));
    assert!(plist.contains("<string>/home/alice/.horizon&amp;custom/logs/home&lt;1&gt;.log</string>"));
    assert!(plist.contains("<key>RunAtLoad</key>\n  <true/>"));
    assert!(plist.contains("<key>SuccessfulExit</key>\n    <false/>"));

    let bad_newline = ServiceSpec {
        config_path: PathBuf::from("/tmp/evil\nExecStart=/bin/sh"),
        ..spec.clone()
    };
    assert!(render_systemd_unit(&bad_newline).is_err());
    assert!(render_launch_agent_plist(&bad_newline).is_err());

    let bad_relative = ServiceSpec {
        executable: PathBuf::from("relative/horizon"),
        ..spec
    };
    assert!(render_systemd_unit(&bad_relative).is_err());
    assert!(render_launch_agent_plist(&bad_relative).is_err());
}

#[test]
fn service_names_preserve_default_and_isolate_custom_homes_and_configs() {
    let make_spec = |home_root: &str, cfg: &str| ServiceSpec {
        executable: PathBuf::from("/usr/local/bin/horizon"),
        home_root: PathBuf::from(home_root),
        default_home_root: Some(PathBuf::from("/home/alice/.horizon")),
        config_path: PathBuf::from(cfg),
        horizon_home_override: Some(PathBuf::from(home_root)),
        path_env: Some("/usr/bin:/bin".into()),
        log_file: PathBuf::from(home_root).join("logs/home.log"),
        port: None,
    };

    let default_spec = make_spec("/home/alice/.horizon", "/home/alice/.horizon/config.yaml");
    assert_eq!(default_spec.instance_suffix(), None);
    assert_eq!(default_spec.systemd_unit_name(), "horizon-home.service");
    assert_eq!(default_spec.launchd_label(), "io.horizon.home");
    assert_eq!(default_spec.launchd_plist_name(), "io.horizon.home.plist");

    let custom_home_a = make_spec("/srv/home-a", "/srv/home-a/config.yaml");
    let custom_home_a_lexical = make_spec("/srv/home-a/./sub/..", "/srv/home-a/./config.yaml");
    let custom_home_b = make_spec("/srv/home-b", "/srv/home-b/config.yaml");
    let custom_cfg = make_spec("/home/alice/.horizon", "/home/alice/.horizon/alt-settings.sqlite");

    let suffix_a = custom_home_a.instance_suffix().expect("custom home suffix");
    assert_eq!(suffix_a.len(), 12);
    assert!(
        suffix_a
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
    );
    assert_eq!(
        custom_home_a.systemd_unit_name(),
        format!("horizon-home-{suffix_a}.service")
    );
    assert_eq!(custom_home_a.launchd_label(), format!("io.horizon.home.{suffix_a}"));
    assert_eq!(
        custom_home_a.launchd_plist_name(),
        format!("io.horizon.home.{suffix_a}.plist")
    );
    assert_eq!(
        custom_home_a.systemd_unit_name(),
        custom_home_a_lexical.systemd_unit_name()
    );
    assert_eq!(custom_home_a.launchd_label(), custom_home_a_lexical.launchd_label());

    assert_ne!(custom_home_a.systemd_unit_name(), custom_home_b.systemd_unit_name());
    assert_ne!(custom_home_a.launchd_label(), custom_home_b.launchd_label());
    assert_ne!(custom_cfg.systemd_unit_name(), default_spec.systemd_unit_name());
    assert_ne!(custom_cfg.systemd_unit_name(), custom_home_a.systemd_unit_name());
    assert_ne!(custom_cfg.launchd_label(), default_spec.launchd_label());

    // Write default, home-a, and home-b unit + plist files into a single user home and verify
    // removing home-a leaves both default and home-b intact.
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("alice");
    for spec in [&default_spec, &custom_home_a, &custom_home_b] {
        let unit_path = systemd_unit_path(spec, None, &user_home);
        let plist_path = launch_agent_plist_path(spec, &user_home);
        write_private_service_file(&unit_path, render_systemd_unit(spec).expect("unit").as_bytes())
            .expect("write unit");
        write_private_service_file(&plist_path, render_launch_agent_plist(spec).expect("plist").as_bytes())
            .expect("write plist");
    }

    let unit_a = systemd_unit_path(&custom_home_a, None, &user_home);
    let plist_a = launch_agent_plist_path(&custom_home_a, &user_home);
    assert!(remove_service_unit_file(&unit_a).expect("remove unit a"));
    assert!(remove_service_unit_file(&plist_a).expect("remove plist a"));
    assert!(!unit_a.exists());
    assert!(!plist_a.exists());

    let default_unit =
        std::fs::read_to_string(systemd_unit_path(&default_spec, None, &user_home)).expect("default unit still exists");
    let unit_b =
        std::fs::read_to_string(systemd_unit_path(&custom_home_b, None, &user_home)).expect("home-b unit still exists");
    let plist_b = std::fs::read_to_string(launch_agent_plist_path(&custom_home_b, &user_home))
        .expect("home-b plist still exists");
    assert!(default_unit.contains("/home/alice/.horizon/config.yaml"));
    assert!(unit_b.contains("/srv/home-b/config.yaml"));
    assert!(plist_b.contains(&format!("<string>{}</string>", custom_home_b.launchd_label())));
}

#[test]
fn service_spec_from_environment_absolutizes_relative_config_path() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = private_home(&temp);
    let relative_cfg = Path::new("nested/my-settings.sqlite");

    let spec = ServiceSpec::from_environment(&home, relative_cfg, Some(9443)).expect("from_environment");
    assert!(spec.config_path.is_absolute(), "config_path: {:?}", spec.config_path);
    assert!(spec.config_path.ends_with(relative_cfg));
    assert!(spec.log_file.is_absolute(), "log_file: {:?}", spec.log_file);

    let cfg_str = spec.config_path.to_str().expect("utf8 config_path");
    let unit = render_systemd_unit(&spec).expect("systemd unit with relative input");
    assert!(unit.contains(cfg_str), "{unit}");

    let plist = render_launch_agent_plist(&spec).expect("launchd plist with relative input");
    assert!(plist.contains(cfg_str), "{plist}");
}

fn private_home(temp: &tempfile::TempDir) -> HorizonHome {
    let root = temp.path().join(".horizon");
    std::fs::create_dir_all(&root).expect("create root");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
    HorizonHome::from_root(root)
}

fn start_test_home_service(home: &HorizonHome) -> Arc<Mutex<SyncHomeService>> {
    let cfg = SyncHomeConfig::new(home.root().to_path_buf(), "cloud-node", "cloud-node")
        .with_port(0)
        .with_tailnet_ips(Vec::new());
    Arc::new(Mutex::new(SyncHomeService::start(cfg).expect("start home service")))
}

#[test]
fn ipc_recovers_stale_socket_rejects_symlinks_and_bounds_malformed_frames() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = private_home(&temp);

    assert!(matches!(
        send_control_request(&home, &ControlRequest::Status),
        Err(ControlIpcError::NotRunning)
    ));

    // Create a stale dead socket and verify ControlServer::bind recovers cleanly.
    let ctl_dir = home.prepare_private_subdir(CONTROL_SUBDIR).expect("ctl dir");
    let sock_path = ctl_dir.join(CONTROL_SOCKET_NAME);
    {
        let stale = UnixListener::bind(&sock_path).expect("bind stale");
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).expect("chmod 0600");
        drop(stale);
    }
    assert!(std::fs::symlink_metadata(&sock_path).is_ok());

    let svc = start_test_home_service(&home);
    let stop = HeadlessStopHandle::new();
    let mut server =
        ControlServer::bind(&home, Arc::clone(&svc), stop.clone(), RestartDrain::new()).expect("recover stale socket");

    // Second bind while running must fail with AlreadyRunning.
    assert!(matches!(
        ControlServer::bind(&home, Arc::clone(&svc), stop.clone(), RestartDrain::new()),
        Err(ControlIpcError::AlreadyRunning)
    ));

    // Malformed & oversized payloads return structured JSON error without crashing server.
    for payload in [
        "not-json\n".to_owned(),
        format!(
            "{{\"v\":1,\"op\":\"revoke\",\"target\":\"{}\"}}\n",
            "x".repeat(MAX_IPC_FRAME_BYTES)
        ),
    ] {
        let mut raw = UnixStream::connect(&sock_path).expect("connect raw");
        raw.set_read_timeout(Some(Duration::from_secs(2))).expect("timeout");
        if let Err(err) = raw.write_all(payload.as_bytes()) {
            assert!(
                matches!(
                    err.kind(),
                    std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                ),
                "unexpected write error: {err}"
            );
        }
        let mut reply = String::new();
        BufReader::new(&mut raw)
            .read_line(&mut reply)
            .expect("read error reply");
        assert!(reply.contains("\"ok\":false"), "reply: {reply}");
    }

    // Server still answers valid Status requests right after malformed frames.
    assert!(matches!(
        send_control_request(&home, &ControlRequest::Status),
        Ok(ControlResponse::Status(_))
    ));

    // Delayed client write: on BSD/macOS, accepted sockets inherit O_NONBLOCK from the
    // non-blocking listener unless explicitly cleared. Connect first, sleep so `accept_loop`
    // enters `read_bounded_line` before any request bytes arrive, then send a valid request.
    {
        let mut delayed = UnixStream::connect(&sock_path).expect("connect delayed client");
        delayed
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set delayed read timeout");
        std::thread::sleep(Duration::from_millis(60));
        delayed
            .write_all(b"{\"v\":1,\"op\":\"status\"}\n")
            .and_then(|()| delayed.flush())
            .expect("write delayed request");
        let mut reply = String::new();
        BufReader::new(&mut delayed)
            .read_line(&mut reply)
            .expect("read delayed status reply");
        assert!(reply.contains("\"ok\":true"), "delayed reply: {reply}");
        assert!(reply.contains("\"home_name\":\"cloud-node\""), "delayed reply: {reply}");
    }

    server.shutdown();
    svc.lock().expect("lock").stop(Duration::from_secs(1));
    assert!(!sock_path.exists(), "shutdown removes socket");

    // Symlink at socket path must be rejected and target preserved.
    let victim = temp.path().join("victim-file");
    std::fs::write(&victim, b"keep").expect("victim");
    std::os::unix::fs::symlink(&victim, &sock_path).expect("symlink sock");
    let svc2 = start_test_home_service(&home);
    assert!(matches!(
        ControlServer::bind(&home, Arc::clone(&svc2), HeadlessStopHandle::new(), RestartDrain::new()),
        Err(ControlIpcError::UnsafePath(_))
    ));
    assert!(matches!(
        send_control_request(&home, &ControlRequest::Status),
        Err(ControlIpcError::UnsafePath(_))
    ));
    assert!(victim.is_file(), "symlink target must never be unlinked");
    svc2.lock().expect("lock").stop(Duration::from_secs(1));
}

#[test]
fn a_stopped_home_ends_the_agent_programs_that_it_kept() {
    // A short path: the socket of a holder has a bound of 100 bytes.
    let temp = tempfile::Builder::new()
        .prefix("hz-stop-kept")
        .tempdir_in("/tmp")
        .expect("short tempdir for holder socket");
    let home = private_home(&temp);
    let local_id = "kept-agent-of-a-stopped-home";
    horizon_core::panel_holder::serve_on_a_thread(
        &home,
        &horizon_core::panel_holder::Launch {
            local_id: local_id.to_owned(),
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "exec cat".to_owned()],
            cwd: None,
            env: std::collections::HashMap::new(),
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 17,
        },
    )
    .expect("the holder of a kept agent answers its hello");

    super::report_stopped(&home);

    assert!(
        matches!(horizon_core::panel_holder::probe(&home, local_id), Ok(None)),
        "the stop ended the holder and its program"
    );
}

#[test]
fn home_status_formats_health_and_omits_optional_fields_when_absent() {
    use horizon_core::restart_drain::RestartNotice;
    use horizon_core::sync::{GIB_BYTES, HomeHealth};

    let notice = RestartNotice::new(1_000_000, Duration::from_secs(180), Some("deploy")).expect("notice");
    let status = HomeStatusView {
        home_name: "cloud-node".into(),
        node_id: "cloud-node".into(),
        listen_port: DEFAULT_HUB_PORT,
        listen_addrs: vec![
            "127.0.0.1:8787".parse().expect("loopback"),
            "100.64.0.42:8787".parse().expect("tailnet"),
        ],
        tailscale_online: true,
        tailscale_status: HomeTailscaleStatus::Ready,
        tailnet_reachable: true,
        dns_name: Some("cloud-node.example.ts.net.".into()),
        tailnet_ips: vec!["100.64.0.42".parse().expect("ip")],
        devices: vec![HomePairedDevice {
            device_id: "dev-1".into(),
            display_name: "Laptop".into(),
            role: SyncDeviceRole::Full,
            online: true,
            created_at_ms: 100,
            last_seen_ms: 1_000_000,
        }],
        pending_restart: Some(notice),
        health: Some(HomeHealth {
            cpu_percent: 24,
            cpu_cores: 16,
            load_avg_1m_x100: 185,
            memory_used_bytes: 18 * GIB_BYTES + 410 * 1_024 * 1_024,
            memory_total_bytes: 64 * GIB_BYTES,
            disk_avail_bytes: 721 * GIB_BYTES,
            disk_total_bytes: 3 * 1_024 * GIB_BYTES,
            uptime_secs: 14 * 86_400 + 6 * 3_600,
            sampled_at_ms: 1_000_000,
        }),
        now_ms: 1_000_000,
    };

    let rendered = format_status_output(&status);
    for expected in [
        "Horizon home is running on cloud-node.",
        "  Listen: 127.0.0.1:8787, 100.64.0.42:8787",
        "  Tailscale: online (cloud-node.example.ts.net)",
        "  Devices: 1 paired · 1 online",
        "  Restart: in 3 min (deploy)",
        "  Health: Healthy (up 14d 6h)",
        "  CPU: 24% (load 1.85, 16 cores)",
        "  Memory: 18.4 GiB / 64 GiB (29%)",
        "  Disk: 721 GiB free of 3 TiB (77% used)",
    ] {
        assert!(rendered.contains(expected), "missing {expected:?} in:\n{rendered}");
    }

    let mut without_health = status;
    without_health.health = None;
    without_health.pending_restart = None;
    let rendered_none = format_status_output(&without_health);
    assert!(rendered_none.contains("  Health: unavailable"), "{rendered_none}");
    assert!(!rendered_none.contains("Restart:"), "{rendered_none}");
}

#[test]
fn home_status_read_only_ipc_reports_health_and_preserves_active_pairing_code() {
    use horizon_core::sync::{SyncSubscriber, SyncSubscriberAuth, SyncSubscriberConfig};

    let temp = tempfile::tempdir().expect("tempdir");
    let home = private_home(&temp);
    let svc = start_test_home_service(&home);
    let stop = HeadlessStopHandle::new();
    let drain = RestartDrain::new();
    let mut server = ControlServer::bind(&home, Arc::clone(&svc), stop, drain).expect("bind server");

    let issued = match send_control_request(
        &home,
        &ControlRequest::CreateCode {
            role: SyncDeviceRole::Full,
        },
    ) {
        Ok(ControlResponse::CodeCreated { code, .. }) => code,
        other => panic!("expected CodeCreated, got {other:?}"),
    };

    // Wait briefly for the publisher thread's initial HomeHealth sample, then call Status multiple times.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let live_status = loop {
        match send_control_request(&home, &ControlRequest::Status).expect("status ipc") {
            ControlResponse::Status(s) if s.health.is_some() => break s,
            ControlResponse::Status(_) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            ControlResponse::Status(s) => break s,
            other => panic!("expected Status, got {other:?}"),
        }
    };
    assert!(live_status.health.is_some(), "expected live HomeHealth from Status IPC");
    assert!(matches!(
        send_control_request(&home, &ControlRequest::Status),
        Ok(ControlResponse::Status(_))
    ));

    // Redeem the previously issued pairing code: it MUST still succeed!
    let ws_url = svc.lock().expect("lock").loopback_ws_url();
    let mut sub_cfg = SyncSubscriberConfig::new(
        &ws_url,
        SyncSubscriberAuth::pairing_code(issued.code()),
        temp.path().join("away-after-status.sqlite"),
        "dev-after-status",
        "Laptop",
        SyncDeviceRole::Full,
    );
    sub_cfg.poll_interval = Duration::from_millis(15);
    sub_cfg.reconnect_min = Duration::from_millis(40);
    sub_cfg.reconnect_max = Duration::from_millis(120);
    let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");
    let pair_deadline = std::time::Instant::now() + Duration::from_secs(4);
    while !sub.is_online() && std::time::Instant::now() < pair_deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        sub.is_online(),
        "active pairing code must remain redeemable after `horizon home status`: {:?}",
        sub.last_error()
    );
    assert!(sub.shutdown(Duration::from_secs(1)));

    server.shutdown();
    svc.lock().expect("lock").stop(Duration::from_secs(1));
}
