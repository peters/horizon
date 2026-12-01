use std::path::Path;

use crate::machine_watch::{
    MAX_PANES, MAX_SESSIONS, REMOTE_CLAUDE_SETTINGS_JSON, REMOTE_PROGRAM, REMOTE_TEXT, SLOW_INTERVAL_SECS,
    WATCH_FORMAT_VERSION, WATCH_INTERVAL_SECS, WatchTarget, args_pass_claude_settings, attach_session_options,
    extract_attached_tmux_session,
};
use crate::machines_file::RegisteredMachine;
use crate::place::attaches_a_tmux_session;
use crate::remote_hosts::{RemoteHost, RemoteHostSources, RemoteHostStatus};
use crate::ssh::SshConnection;

fn sample_registered_machine() -> RegisteredMachine {
    RegisteredMachine {
        name: "gpu-box".to_owned(),
        host: "203.0.113.42".to_owned(),
        user: Some("root".to_owned()),
        port: Some(22022),
        identity_file: Some("~/.ssh/horizon-gpu".to_owned()),
        known_hosts_file: Some("~/.ssh/horizon-gpu.known_hosts".to_owned()),
        folder: Some("/workspace/repo".to_owned()),
        provider: Some("RunPod".to_owned()),
        size: Some("NVIDIA A40".to_owned()),
        place: Some("EU-SE-1".to_owned()),
        price_per_hour: Some("0.40 USD".to_owned()),
        task: None,
        started_at_millis: None,
    }
}

#[test]
fn remote_text_constants_match_rust_bounds() {
    assert!(REMOTE_TEXT.starts_with(&format!("V={WATCH_FORMAT_VERSION}\n")));
    assert!(REMOTE_TEXT.contains(&format!("FAST={WATCH_INTERVAL_SECS}\n")));
    assert!(REMOTE_TEXT.contains(&format!("SLOW={SLOW_INTERVAL_SECS}\n")));
    assert!(REMOTE_TEXT.contains(&format!("[ \"$i\" -le {MAX_SESSIONS} ]")));
    assert!(REMOTE_TEXT.contains(&format!("[ \"$i\" -le {MAX_PANES} ]")));
    assert_eq!(REMOTE_PROGRAM, "sh");
}

#[test]
fn watch_target_uses_registered_machine_ssh_options_and_ends_with_sh() {
    let machine = sample_registered_machine();
    let target = WatchTarget::from_registered_machine(&machine, Some(Path::new("/tmp/home"))).expect("valid target");

    assert_eq!(target.machine, "gpu-box");
    assert_eq!(
        target.args,
        vec![
            "-p",
            "22022",
            "-i",
            "/tmp/home/.ssh/horizon-gpu",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "IdentityAgent=none",
            "-o",
            "UserKnownHostsFile=/tmp/home/.ssh/horizon-gpu.known_hosts",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "root@203.0.113.42",
            "sh",
        ]
    );
    assert!(!target.args.iter().any(|arg| arg == "-t"));
}

#[test]
fn watch_target_rejects_unsafe_options_and_invalid_tokens() {
    let bad_opt = SshConnection {
        host: "127.0.0.1".to_owned(),
        extra_args: vec!["-o".to_owned(), "ProxyCommand=sh".to_owned()],
        ..SshConnection::default()
    };
    assert!(WatchTarget::from_ssh_connection("box-1", &bad_opt).is_err());

    let no_verify = SshConnection {
        host: "127.0.0.1".to_owned(),
        extra_args: vec!["-o".to_owned(), "StrictHostKeyChecking=no".to_owned()],
        ..SshConnection::default()
    };
    assert!(WatchTarget::from_ssh_connection("box-1", &no_verify).is_err());

    let accept_new = SshConnection {
        host: "127.0.0.1".to_owned(),
        extra_args: vec!["-o".to_owned(), "StrictHostKeyChecking=accept-new".to_owned()],
        ..SshConnection::default()
    };
    assert!(WatchTarget::from_ssh_connection("box-1", &accept_new).is_err());

    let bad_global_kh = SshConnection {
        host: "127.0.0.1".to_owned(),
        extra_args: vec![
            "-o".to_owned(),
            "GlobalKnownHostsFile=/etc/ssh/ssh_known_hosts".to_owned(),
        ],
        ..SshConnection::default()
    };
    assert!(WatchTarget::from_ssh_connection("box-1", &bad_global_kh).is_err());

    let bad_host = SshConnection {
        host: "-oEvil=1".to_owned(),
        ..SshConnection::default()
    };
    assert!(WatchTarget::from_ssh_connection("box-1", &bad_host).is_err());

    let bad_port = SshConnection {
        host: "127.0.0.1".to_owned(),
        port: Some(0),
        ..SshConnection::default()
    };
    assert!(WatchTarget::from_ssh_connection("box-1", &bad_port).is_err());

    let bad_name = SshConnection {
        host: "127.0.0.1".to_owned(),
        ..SshConnection::default()
    };
    assert!(WatchTarget::from_ssh_connection("-bad", &bad_name).is_err());
}

#[test]
fn extracts_any_validated_attached_tmux_session_and_builds_non_destructive_attach_options() {
    assert_eq!(
        extract_attached_tmux_session(Some("tmux -u new-session -A -s build \\; set-option status off")),
        Some("build".to_owned())
    );
    assert_eq!(
        extract_attached_tmux_session(Some("tmux -u new-session -A -s hz-a1b2c3d4-1 -c '/app'")),
        Some("hz-a1b2c3d4-1".to_owned())
    );
    assert_eq!(
        extract_attached_tmux_session(Some("tmux attach -t train")),
        Some("train".to_owned())
    );
    assert_eq!(extract_attached_tmux_session(Some("tmux new-session -s build")), None);
    assert_eq!(extract_attached_tmux_session(Some("tmux attach -t BadName")), None);

    let machine = sample_registered_machine();
    let host = RemoteHost {
        label: machine.name.clone(),
        ssh_connection: machine.to_ssh_connection(Some(Path::new("/tmp/home"))),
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
        default_folder: machine.folder,
        machine_facts: None,
    };

    let opts = attach_session_options(&host, "build").expect("attach options");
    assert_eq!(opts.kind, crate::PanelKind::Ssh);
    assert_eq!(opts.machine.as_deref(), Some("gpu-box"));
    assert_eq!(
        opts.machine_session, None,
        "attaching to a watched session must not arm session_kill on panel close"
    );
    let conn = opts.ssh_connection.as_ref().expect("ssh connection");
    assert_eq!(
        conn.remote_command.as_deref(),
        Some("tmux -u new-session -A -s build \\; set-option status off")
    );
    assert!(attaches_a_tmux_session(conn.remote_command.as_deref()));
    assert!(attach_session_options(&host, "Bad Name").is_err());
}

#[cfg(unix)]
fn write_mock_overlong_tools(bin_dir: &Path, long_classpath: &str, long_utf8_row: &str) {
    use std::os::unix::fs::PermissionsExt as _;

    let ps_path = bin_dir.join("ps");
    std::fs::write(
        &ps_path,
        format!(
            "#!/bin/sh\nprintf 'java -cp /opt/{long_classpath} AppMain\\n'\n\
             printf 'node /usr/local/bin/codex\\n'\n"
        ),
    )
    .expect("write mock ps");
    std::fs::set_permissions(&ps_path, std::fs::Permissions::from_mode(0o755)).expect("chmod ps");

    let tmux_path = bin_dir.join("tmux");
    std::fs::write(
        &tmux_path,
        format!(
            r#"#!/bin/sh
if [ "$1" = "-u" ]; then shift; fi
case "$1" in
  list-panes) printf '%%0\n%%1\n' ;;
  list-sessions) printf 'jvm-app\nbuild\n' ;;
  display-message)
    pane=$3; fmt=$4
    case "$pane:$fmt" in
      '%0:#{{session_name}}') printf 'jvm-app\n' ;;
      '%0:#{{pane_current_command}}') printf 'java\n' ;;
      '%0:#{{pane_current_path}}') printf '/workspace/jvm\n' ;;
      '%0:#{{pane_title}}') printf 'jvm\n' ;;
      '%0:#{{@horizon_state}}') printf '\n' ;;
      '%0:#{{pane_tty}}') printf '/dev/pts/1\n' ;;
      '%1:#{{session_name}}') printf 'build\n' ;;
      '%1:#{{pane_current_command}}') printf 'sh\n' ;;
      '%1:#{{pane_current_path}}') printf '/workspace/build\n' ;;
      '%1:#{{pane_title}}') printf 'build\n' ;;
      '%1:#{{@horizon_state}}') printf '\n' ;;
      '%1:#{{pane_tty}}') printf '/dev/pts/2\n' ;;
    esac
    ;;
  capture-pane) printf '%s\n' '{long_utf8_row}' ;;
esac
"#
        ),
    )
    .expect("write mock tmux");
    std::fs::set_permissions(&tmux_path, std::fs::Permissions::from_mode(0o755)).expect("chmod tmux");
}

#[cfg(unix)]
#[test]
fn remote_text_caps_overlong_command_lines_and_utf8_rows_without_dropping_report() {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::process::{Command, Stdio};

    use crate::machine_watch::{AgentPrograms, MAX_LINE_BYTES, MachineModel, parse_report};

    let temp = tempfile::tempdir().expect("tempdir");
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    write_mock_overlong_tools(&bin_dir, &"a".repeat(MAX_LINE_BYTES + 4096), &"\u{2500}".repeat(200));

    let path_env = format!("{}:{}", bin_dir.display(), std::env::var("PATH").unwrap_or_default());
    let mut child = Command::new("sh")
        .env("PATH", path_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sh");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(REMOTE_TEXT.as_bytes())
        .expect("write REMOTE_TEXT");

    let mut reader = BufReader::new(child.stdout.take().expect("stdout"));
    let mut report_lines: Vec<Vec<u8>> = Vec::new();
    loop {
        let mut buf = Vec::new();
        let n = reader.read_until(b'\n', &mut buf).expect("read report line");
        assert!(n > 0, "unexpected EOF before Z terminator");
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        assert!(
            buf.len() <= MAX_LINE_BYTES,
            "REMOTE_TEXT emitted overlong line ({} bytes > {MAX_LINE_BYTES})",
            buf.len()
        );
        let done = buf.as_slice() == b"Z";
        report_lines.push(buf);
        if done {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();

    let parsed = parse_report(&report_lines).expect("capped REMOTE_TEXT report must parse cleanly");
    assert_eq!(parsed.sessions, vec!["jvm-app", "build"]);
    let mut model = MachineModel::new("gpu-box");
    model.observe_report(&parsed, &AgentPrograms::builtin());
    let sessions = model.sessions();
    let names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["build", "jvm-app"]);
}

#[test]
fn remote_claude_settings_json_is_constant_valid_and_detects_explicit_settings_args() {
    assert!(!REMOTE_CLAUDE_SETTINGS_JSON.contains('\''));
    assert!(!args_pass_claude_settings(&[]));
    assert!(!args_pass_claude_settings(&[
        "--permission-mode".to_owned(),
        "auto".to_owned()
    ]));
    assert!(args_pass_claude_settings(&["--settings".to_owned(), "{}".to_owned()]));
    assert!(args_pass_claude_settings(&["--settings={}".to_owned()]));

    let parsed: serde_json::Value =
        serde_json::from_str(REMOTE_CLAUDE_SETTINGS_JSON).expect("valid inline Claude settings JSON");
    let hooks = parsed["hooks"].as_object().expect("hooks map");

    for (event, idx, expected_state) in [
        ("SessionStart", 0usize, "idle"),
        ("UserPromptSubmit", 0, "working"),
        ("PreToolUse", 0, "blocked"),
        ("PreToolUse", 1, "working"),
        ("PostToolUse", 0, "working"),
        ("PermissionRequest", 0, "blocked"),
        ("Elicitation", 0, "blocked"),
        ("ElicitationResult", 0, "working"),
        ("Notification", 0, "blocked"),
        ("Stop", 0, "done"),
        ("StopFailure", 0, "blocked"),
        ("SessionEnd", 0, "idle"),
    ] {
        let entry = &hooks[event][idx];
        let hook = &entry["hooks"][0];
        assert_eq!(hook["type"], "command");
        assert_eq!(hook["timeout"], 3);
        let cmd = hook["command"].as_str().expect("hook command string");
        assert!(
            cmd.contains(&format!("@horizon_state {expected_state} ")),
            "event {event}[{idx}] must set @horizon_state {expected_state}, got: {cmd}"
        );
        assert!(crate::machine_watch::WatchedAgentState::from_claim(expected_state).is_some());
    }
    assert_eq!(hooks["SessionStart"][0]["matcher"].as_str(), Some("startup|clear"));
    assert_eq!(
        hooks["Notification"][0]["matcher"].as_str(),
        Some("permission_prompt|elicitation_dialog")
    );
    assert_eq!(
        hooks["PreToolUse"][0]["matcher"].as_str(),
        Some("AskUserQuestion|request_user_input")
    );
}

#[cfg(unix)]
#[test]
fn remote_claude_settings_hooks_update_tmux_pane_horizon_state_and_noop_outside_tmux() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    let temp = tempfile::tempdir().expect("tempdir");
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("bin dir");
    let log_path = temp.path().join("tmux-calls.log");
    let tmux_path = bin_dir.join("tmux");
    std::fs::write(
        &tmux_path,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log_path.display()),
    )
    .expect("write mock tmux");
    std::fs::set_permissions(&tmux_path, std::fs::Permissions::from_mode(0o755)).expect("chmod mock tmux");

    let parsed: serde_json::Value = serde_json::from_str(REMOTE_CLAUDE_SETTINGS_JSON).expect("json");
    let path_env = format!("{}:{}", bin_dir.display(), std::env::var("PATH").unwrap_or_default());

    for (event, expected_state) in [
        ("UserPromptSubmit", "working"),
        ("PermissionRequest", "blocked"),
        ("Stop", "done"),
        ("SessionEnd", "idle"),
    ] {
        let cmd = parsed["hooks"][event][0]["hooks"][0]["command"].as_str().expect("cmd");

        // Outside tmux ($TMUX_PANE unset): succeeds with exit 0 and invokes nothing.
        let status_outside = Command::new("sh")
            .args(["-c", cmd])
            .env("PATH", &path_env)
            .env_remove("TMUX_PANE")
            .status()
            .expect("sh outside tmux");
        assert!(status_outside.success());

        // Inside tmux ($TMUX_PANE=%7): updates @horizon_state on %7.
        let status_inside = Command::new("sh")
            .args(["-c", cmd])
            .env("PATH", &path_env)
            .env("TMUX_PANE", "%7")
            .status()
            .expect("sh inside tmux");
        assert!(status_inside.success());
        let logged = std::fs::read_to_string(&log_path).expect("read log");
        let last = logged.lines().last().expect("last tmux call");
        assert_eq!(last, format!("-u set-option -p -t %7 @horizon_state {expected_state}"));
    }
}
