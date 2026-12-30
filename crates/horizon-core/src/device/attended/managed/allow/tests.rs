use std::os::unix::fs::PermissionsExt as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::*;
use crate::SshConnection;

struct Fixture {
    _temp: tempfile::TempDir,
    home: HorizonHome,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let home = HorizonHome::from_root(temp.path().canonicalize().unwrap().join("home"));
        fs::create_dir(home.root()).unwrap();
        fs::set_permissions(home.root(), fs::Permissions::from_mode(0o755)).unwrap();
        Self { _temp: temp, home }
    }

    fn folders(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.home.root().join(TARGETS)) else {
            return Vec::new();
        };
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    fn allow(&self, host: &RemoteHost, user: &str) -> Result<ManagedTargetId, AllowDesktopError> {
        allow(&self.home, host, user, &[node()], |_, _| Ok(()))
    }
}

fn key() -> String {
    let mut blob = b"\0\0\0\x0bssh-ed25519\0\0\0\x20".to_vec();
    blob.extend([7; 32]);
    format!("ssh-ed25519 {}", STANDARD.encode(blob))
}

fn node() -> TailscaleNode {
    TailscaleNode {
        label: "Workshop".into(),
        target_host: "workshop.example.test".into(),
        ips: vec!["192.0.2.7".into()],
        ssh_host_keys: vec!["ecdsa-sha2-nistp256 AAAA".into(), key()],
        ..TailscaleNode::default()
    }
}

fn host(label: &str, address: &str) -> RemoteHost {
    RemoteHost {
        label: label.into(),
        ssh_connection: SshConnection {
            host: address.into(),
            ..SshConnection::default()
        },
        sources: crate::RemoteHostSources::default(),
        status: crate::RemoteHostStatus::Online,
        last_seen_secs: None,
        os: None,
        hostname: None,
        tags: Vec::new(),
        ips: Vec::new(),
        default_folder: None,
        machine_facts: None,
    }
}

#[test]
fn an_allowed_computer_opens_until_the_permission_ends() {
    let fixture = Fixture::new();
    for address in ["Workshop.example.test", "192.0.2.7"] {
        let id = fixture.allow(&host("Workshop", address), "support").unwrap();
        assert_eq!(id.as_str(), "workshop");
        assert!(is_allowed(&fixture.home, &id));
        assert_eq!(fixture.folders(), ["workshop"], "no draft stays");

        disallow_desktop(&fixture.home, &id).unwrap();
        assert!(!is_allowed(&fixture.home, &id));
        assert!(fixture.folders().is_empty());
        assert_eq!(disallow_desktop(&fixture.home, &id), Err(AllowDesktopError::NotAllowed));
    }
}

#[test]
fn a_name_without_a_target_is_not_a_storage_failure() {
    let fixture = Fixture::new();
    let id = ManagedTargetId::parse("office").unwrap();
    assert_eq!(disallow_desktop(&fixture.home, &id), Err(AllowDesktopError::NotAllowed));
}

#[test]
fn a_second_removal_ends_one_that_stopped_halfway() {
    let fixture = Fixture::new();
    let dir = fixture.home.root().join(TARGETS).join("workshop");
    DirBuilder::new().recursive(true).mode(0o700).create(&dir).unwrap();
    fs::write(dir.join("known_hosts"), "").unwrap();
    disallow_desktop(&fixture.home, &ManagedTargetId::parse("workshop").unwrap()).unwrap();
    assert!(!dir.exists());
}

#[test]
fn the_sign_in_uses_the_confirmed_key_and_no_private_key() {
    let fixture = Fixture::new();
    let mut arguments = Vec::new();
    allow(
        &fixture.home,
        &host("Workshop", "workshop.example.test"),
        "support",
        &[node()],
        |command, address| {
            assert_eq!(address, Ipv4Addr::new(192, 0, 2, 7));
            arguments = command
                .get_args()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
            Ok(())
        },
    )
    .unwrap();
    for part in ["StrictHostKeyChecking=yes", "IdentityFile=none", "BatchMode=yes"] {
        assert!(
            arguments.iter().any(|argument| argument.contains(part)),
            "{part}: {arguments:?}"
        );
    }
    let hosts = fs::read_to_string(fixture.home.root().join(TARGETS).join("workshop/known_hosts")).unwrap();
    assert_eq!(hosts, format!("horizon-managed-workshop {}\n", key()));
}

#[test]
fn a_computer_that_fails_the_check_leaves_nothing() {
    let fixture = Fixture::new();
    let workshop = host("Workshop", "workshop.example.test");
    for reason in [
        AllowDesktopError::SignIn,
        AllowDesktopError::OtherSystem,
        AllowDesktopError::NoDesktop,
        AllowDesktopError::PortBlocked,
    ] {
        let result = allow(&fixture.home, &workshop, "support", &[node()], |_, _| Err(reason));
        assert_eq!(result, Err(reason));
        assert!(fixture.folders().is_empty());
    }
}

#[test]
fn the_network_must_know_the_computer_and_its_key() {
    let fixture = Fixture::new();
    let other = host("Other", "other.example.test");
    assert_eq!(fixture.allow(&other, "support"), Err(AllowDesktopError::NotOnNetwork));

    let no_key = TailscaleNode {
        ssh_host_keys: Vec::new(),
        ..node()
    };
    let workshop = host("Workshop", "workshop.example.test");
    let result = allow(&fixture.home, &workshop, "support", &[no_key], |_, _| Ok(()));
    assert_eq!(result, Err(AllowDesktopError::NoHostKey));
    assert!(fixture.folders().is_empty());
}

#[test]
fn a_route_with_other_text_is_refused() {
    let fixture = Fixture::new();
    for (label, address, user) in [
        ("Workshop", "workshop.example.test", ""),
        ("Workshop", "workshop.example.test", "support\naccess view"),
        ("Workshop", "-oProxyCommand=x", "support"),
        ("---", "workshop.example.test", "support"),
    ] {
        let result = fixture.allow(&host(label, address), user);
        assert_eq!(result, Err(AllowDesktopError::Route), "{label:?} {address:?} {user:?}");
    }
    assert!(fixture.folders().is_empty());
}

#[test]
fn a_name_in_use_and_a_target_with_its_own_key_stay() {
    let fixture = Fixture::new();
    let id = fixture
        .allow(&host("Workshop", "workshop.example.test"), "support")
        .unwrap();
    let again = fixture.allow(&host("workshop", "192.0.2.7"), "other");
    assert_eq!(again, Err(AllowDesktopError::NameInUse));

    let identity = fixture.home.root().join(TARGETS).join("workshop/identity");
    fs::write(&identity, "placeholder").unwrap();
    assert_eq!(disallow_desktop(&fixture.home, &id), Err(AllowDesktopError::OwnKey));
    assert!(identity.exists());
    assert_eq!(fixture.folders(), ["workshop"]);
}

#[test]
fn a_check_ends_with_the_reason_of_the_computer() {
    let run = |script: &str| {
        let mut command = Command::new("sh");
        // The check adds its own script as one more argument, which this shell ignores.
        command.args(["-c", script]);
        check(command)
    };
    assert_eq!(run("exit 0"), Ok(()));
    assert_eq!(run("exit 3"), Err(AllowDesktopError::OtherSystem));
    assert_eq!(run("exit 4"), Err(AllowDesktopError::NoDesktop));
    assert_eq!(run("exit 255"), Err(AllowDesktopError::SignIn));
}

#[test]
fn a_computer_that_refuses_the_desktop_port_is_in_reach_and_silence_is_a_block() {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    assert_eq!(check_port(address, REACH_LIMIT), Ok(()), "a session is live");
    drop(listener);
    assert_eq!(check_port(address, REACH_LIMIT), Ok(()), "no session is live");

    // No computer has an address of this documentation range, so nothing replies.
    let silent = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), port);
    assert_eq!(
        check_port(silent, Duration::from_millis(200)),
        Err(AllowDesktopError::PortBlocked)
    );
}
