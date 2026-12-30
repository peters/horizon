use super::*;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

const PROFILE: &str = "horizon-managed-v1\nhost desktop.example\nport 2222\nuser support\naccess control\n\
    acknowledge all-paired-devices-can-view-and-full-can-control\n";

fn alias() -> ManagedTargetId {
    ManagedTargetId::parse("lab-42").unwrap()
}

fn pin() -> String {
    let mut blob = b"\0\0\0\x0bssh-ed25519\0\0\0\x20".to_vec();
    blob.extend([7; 32]);
    format!("horizon-managed-lab-42 ssh-ed25519 {}\n", STANDARD.encode(blob))
}

fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

struct Fixture {
    _temp: tempfile::TempDir,
    home: HorizonHome,
    dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        mode(temp.path(), 0o700);
        let home = HorizonHome::from_root(temp.path().canonicalize().unwrap().join("Home %h"));
        let base = home.root().join(TARGETS);
        let dir = base.join(alias().as_str());
        fs::create_dir_all(&dir).unwrap();
        mode(home.root(), 0o755);
        mode(&base, 0o700);
        mode(&dir, 0o700);
        for (name, value) in [
            ("target", PROFILE),
            ("identity", "placeholder"),
            ("known_hosts", &pin()),
        ] {
            let path = dir.join(name);
            fs::write(&path, value).unwrap();
            mode(&path, 0o600);
        }
        Self { _temp: temp, home, dir }
    }

    fn command(&self, control: bool) -> io::Result<Command> {
        command_for(&self.home, &alias(), control).map(|(command, _)| command)
    }
}

#[test]
fn managed_target_ids_are_single_lowercase_names() {
    for name in ["a", "1", "lab-1_zone", &"z".repeat(48)] {
        assert_eq!(ManagedTargetId::parse(name).unwrap().as_str(), name);
    }
    for bad in [
        "",
        "-a",
        "_a",
        "Lab",
        ".",
        "..",
        "a.b",
        "a/b",
        "/key",
        "å",
        "a\n",
        "%h",
        "x ",
        &"z".repeat(49),
    ] {
        assert!(ManagedTargetId::parse(bad).is_err());
    }
}

#[test]
fn managed_ssh_uses_only_the_named_private_key_pin_and_exact_access() {
    let fixture = Fixture::new();
    for (control, request) in [
        (false, "horizon-desktop managed-v1 view"),
        (true, "horizon-desktop managed-v1 control"),
    ] {
        let command = fixture.command(control).unwrap();
        assert_eq!(command.get_program(), "/usr/bin/ssh");
        assert_eq!(command.get_current_dir(), Some(fixture.dir.as_path()));
        let args: Vec<_> = command.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert!(args.starts_with(&["-F", "none", "-T"]));
        assert!(args.ends_with(&["-p", "2222", "-l", "support", "desktop.example", request]));
        for required in [
            "BatchMode=yes",
            "ForwardAgent=no",
            "IdentityAgent=none",
            "ClearAllForwardings=yes",
            "IdentityFile=./identity",
            "IdentitiesOnly=yes",
            "CertificateFile=none",
            "PreferredAuthentications=publickey",
            "PubkeyAcceptedAlgorithms=ssh-ed25519",
            "StrictHostKeyChecking=yes",
            "HostKeyAlgorithms=ssh-ed25519",
            "UpdateHostKeys=no",
            "GlobalKnownHostsFile=/dev/null",
            "UserKnownHostsFile=./known_hosts",
            "HostKeyAlias=horizon-managed-lab-42",
        ] {
            assert!(args.contains(&required), "missing {required}");
        }
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("placeholder") || arg.contains("stdio"))
        );
    }
    let missing = ManagedTargetId::parse("missing").unwrap();
    assert!(command_for(&fixture.home, &missing, false).is_err());
    assert!(!fixture.dir.with_file_name("missing").exists());
    let view = PROFILE.replace("access control", "access view");
    fs::write(fixture.dir.join("target"), view).unwrap();
    assert!(fixture.command(false).is_ok());
    assert!(fixture.command(true).is_err());
}

#[test]
fn unattended_route_is_explicit_control_only_and_can_use_network_authentication() {
    let fixture = Fixture::new();
    let profile = PROFILE.replace("horizon-managed-v1", "horizon-unattended-v1");
    let target = fixture.dir.join("target");
    fs::write(&target, &profile).unwrap();
    for identity in ["IdentityFile=./identity", "IdentityFile=none"] {
        let (command, access) = command_for(&fixture.home, &alias(), true).unwrap();
        assert_eq!(access, Profile::Unattended);
        let args: Vec<_> = command.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert!(args.contains(&identity) && args.contains(&"StrictHostKeyChecking=yes"));
        assert!(args.ends_with(&["-l", "support", "desktop.example"]));
        assert!(fixture.command(false).is_err());
        let _ = fs::remove_file(fixture.dir.join("identity"));
    }
    symlink("missing", fixture.dir.join("identity")).unwrap();
    assert!(fixture.command(true).is_err());
    fs::remove_file(fixture.dir.join("identity")).unwrap();
    fs::write(&target, PROFILE).unwrap();
    assert!(fixture.command(true).is_err());
    for control in [true, false] {
        assert!(Destination::parse(&profile.replace("access control", "access view"), control).is_none());
    }
}

#[test]
fn managed_profile_requires_the_acknowledgement_and_a_single_strict_destination() {
    assert!(Destination::parse(&PROFILE.replace("desktop.example", "127.0.0.1"), true).is_some());
    for (field, invalid) in [
        (
            "desktop.example",
            &[
                "",
                "-oProxyCommand=x",
                "%h",
                "user@host",
                "bad..lab",
                "lab.",
                "host:22",
                "127.0.0.999",
            ][..],
        ),
        ("2222", &["0", "012", "+22", "22 ", "65536", ""][..]),
        ("support", &["", "root", "-l", "hello world", "a@b", "abc;exit"][..]),
        ("access control", &["", "access all", "access view\naccess control"][..]),
        (ACKNOWLEDGEMENT, &["", "acknowledge yes"][..]),
        ("\n", &["\r\n"][..]),
    ] {
        for value in invalid {
            assert!(Destination::parse(&PROFILE.replace(field, value), false).is_none());
        }
    }
    assert!(Destination::parse(PROFILE.trim_end(), false).is_none());
    assert!(Destination::parse(&format!("{PROFILE}identity /other\n"), false).is_none());
}

#[test]
fn managed_pin_must_be_one_ed25519_host_key_for_this_alias() {
    let key = pin();
    let host = "horizon-managed-lab-42";
    for bad in [
        key.replace(host, "*"),
        key.replace(host, "horizon-managed-other"),
        key.replace("ssh-ed25519", "ssh-rsa"),
        format!("{key}{key}"),
        format!("{host} ssh-ed25519 {}\n", STANDARD.encode([1; 51])),
        format!("{host} ssh-ed25519 invalid\n"),
    ] {
        assert!(!single_pin(&bad, host));
    }
}

#[test]
fn managed_target_rejects_linked_public_or_oversized_files() {
    let fixture = Fixture::new();
    for name in ["target", "identity", "known_hosts"] {
        let path = fixture.dir.join(name);
        let other = fixture.dir.join("other");
        mode(&path, 0o644);
        assert!(fixture.command(false).is_err());
        mode(&path, 0o600);
        fs::hard_link(&path, &other).unwrap();
        assert!(fixture.command(false).is_err());
        fs::remove_file(&path).unwrap();
        symlink(&other, &path).unwrap();
        assert!(fixture.command(false).is_err());
        fs::remove_file(&path).unwrap();
        fs::rename(&other, &path).unwrap();
        assert!(fixture.command(false).is_ok());
    }
    for name in ["identity.pub", "identity-cert.pub"] {
        let sidecar = fixture.dir.join(name);
        symlink("missing", &sidecar).unwrap();
        assert!(fixture.command(false).is_err());
        fs::remove_file(sidecar).unwrap();
    }
    fs::write(fixture.dir.join("identity"), vec![1; 17 * 1024]).unwrap();
    assert!(fixture.command(false).is_err());
}

#[test]
fn managed_target_rejects_untrusted_directories() {
    let fixture = Fixture::new();
    for path in [fixture.home.root(), fixture.dir.parent().unwrap(), &fixture.dir] {
        mode(path, 0o775);
        assert!(fixture.command(false).is_err());
        mode(path, 0o700);
        let other = path.with_file_name("other");
        fs::rename(path, &other).unwrap();
        symlink(&other, path).unwrap();
        assert!(fixture.command(false).is_err());
        fs::remove_file(path).unwrap();
        fs::rename(&other, path).unwrap();
        assert!(fixture.command(false).is_ok());
    }
}

#[test]
fn the_list_of_allowed_targets_has_only_those_that_a_control_request_can_open() {
    let fixture = Fixture::new();
    let names = || -> Vec<_> {
        allowed_targets(&fixture.home)
            .into_iter()
            .map(|target| (target.id.as_str().to_owned(), target.host))
            .collect()
    };
    let listed = vec![("lab-42".to_owned(), "desktop.example".to_owned())];
    assert_eq!(names(), listed);

    let base = fixture.home.root().join(TARGETS);
    fs::create_dir(base.join("empty")).unwrap();
    fs::create_dir(base.join("Not a name")).unwrap();
    fs::write(base.join("a-file"), PROFILE).unwrap();
    symlink(&fixture.dir, base.join("linked")).unwrap();
    assert_eq!(names(), listed);

    let profile = fixture.dir.join("target");
    fs::write(&profile, PROFILE.replace("access control", "access view")).unwrap();
    assert!(names().is_empty(), "a view target cannot be controlled from a list");
    fs::write(&profile, PROFILE).unwrap();
    mode(&profile, 0o644);
    assert!(names().is_empty(), "another account can read the profile");
    assert!(allowed_targets(&HorizonHome::from_root(base.join("missing"))).is_empty());
}
