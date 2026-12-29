use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

struct Computer {
    temp: tempfile::TempDir,
}

impl Computer {
    fn new() -> Self {
        Self {
            temp: tempfile::tempdir().unwrap(),
        }
    }

    fn helper(&self, text: &str) -> Helper {
        let path = self.temp.path().join("source");
        fs::write(&path, text).unwrap();
        Helper::open(&path).unwrap()
    }

    fn folder(&self) -> PathBuf {
        self.temp.path().join("home dir/.local/lib/horizon/unattended")
    }

    fn files(&self) -> Vec<String> {
        fs::read_dir(self.folder())
            .map(|dir| dir.map(|e| e.unwrap().file_name().into_string().unwrap()).collect())
            .unwrap_or_default()
    }

    /// A shell stands in for SSH. The remote account shell gets the command the same way.
    fn shell(&self) -> Command {
        let home = self.temp.path().join("home dir");
        fs::create_dir_all(&home).unwrap();
        let mut command = Command::new("/bin/sh");
        command.env("HOME", home).arg("-c");
        command
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "installs only on a Linux computer")]
fn installs_one_private_verified_copy_and_starts_only_that_version() {
    let computer = Computer::new();
    for text in ["#!/bin/sh\necho one \"$@\"\n", "#!/bin/sh\necho two \"$@\"\n"] {
        let helper = computer.helper(text);
        for _ in 0..2 {
            helper.install(computer.shell(), || false).unwrap();
            assert_eq!(computer.files(), std::slice::from_ref(&helper.digest));
        }
        let installed = computer.folder().join(&helper.digest);
        assert_eq!(fs::read_to_string(&installed).unwrap(), text);
        assert_eq!(installed.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        let output = computer.shell().arg(helper.start()).output().unwrap();
        let word = text.split(' ').nth(1).unwrap();
        assert_eq!(output.stdout, format!("{word} --unattended-direct\n").as_bytes());
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "installs only on a Linux computer")]
fn damaged_copy_is_never_installed() {
    let computer = Computer::new();
    let mut helper = computer.helper("one");
    helper.digest = "0".repeat(64);
    assert!(matches!(
        helper.install(computer.shell(), || false),
        Err(Failure::Install)
    ));
    assert!(computer.files().is_empty());
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "installs only on a Linux computer")]
fn another_processor_gets_no_copy() {
    let computer = Computer::new();
    let tools = computer.temp.path().join("tools");
    fs::create_dir(&tools).unwrap();
    let uname = tools.join("uname");
    fs::write(&uname, "#!/bin/sh\necho Linux other\n").unwrap();
    fs::set_permissions(&uname, fs::Permissions::from_mode(0o700)).unwrap();
    let mut shell = computer.shell();
    shell.env("PATH", format!("{}:/usr/bin:/bin", tools.display()));
    let helper = computer.helper("one");
    assert!(matches!(helper.install(shell, || false), Err(Failure::Install)));
    assert!(computer.files().is_empty());
}

// Runs on both platforms. The test program has no helper beside it on Linux.
#[test]
fn home_without_a_linux_helper_refuses_before_a_connection() {
    assert!(matches!(Helper::beside_horizon(), Err(Failure::Helper)));
}

#[test]
fn cancelled_install_ends_the_connection() {
    let computer = Computer::new();
    let helper = computer.helper("one");
    let mut slow = Command::new("/bin/sh");
    slow.args(["-c", "exec sleep 30"]);
    let start = Instant::now();
    assert!(matches!(helper.install(slow, || true), Err(Failure::Closed)));
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(Helper::open(&computer.temp.path().join("absent")).is_err());
}
