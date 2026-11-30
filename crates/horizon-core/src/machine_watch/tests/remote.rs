use std::path::Path;

use crate::machine_watch::{
    MAX_PANES, MAX_SESSIONS, REMOTE_PROGRAM, REMOTE_TEXT, SLOW_INTERVAL_SECS, WATCH_FORMAT_VERSION,
    WATCH_INTERVAL_SECS, WatchTarget, attach_session_options, extract_attached_tmux_session,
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
