use super::{ProcessTimes, environment_value, first_argument, process_name, process_times};

#[test]
fn the_process_name_keeps_fifteen_bytes() {
    assert_eq!(process_name("claude"), "claude");
    assert_eq!(process_name("a-very-long-agent-name"), "a-very-long-age");
}

#[test]
fn the_first_argument_ends_at_the_first_nul() {
    assert_eq!(first_argument(b"claude\0--resume\0id\0"), Some("claude"));
    assert_eq!(first_argument(b"/opt/agy\0"), Some("/opt/agy"));
    assert_eq!(first_argument(b"\0x\0"), None);
    assert_eq!(first_argument(b""), None);
}

#[test]
fn the_environment_value_matches_the_whole_name() {
    let environ = b"PATHX=/no\0HOME=/home/a\0PATH=/bin:/usr/bin\0";
    assert_eq!(environment_value(environ, "PATH"), Some("/bin:/usr/bin"));
    assert_eq!(environment_value(environ, "HOME"), Some("/home/a"));
    assert_eq!(environment_value(environ, "SHELL"), None);
}

#[test]
fn the_process_times_count_from_the_last_parenthesis() {
    let stat = "42 (a (b) c) S 1 42 42 0 -1 4194304 10 0 0 0 7 5 0 0 20 0 3 0 9001 1000 50";
    assert_eq!(
        process_times(stat),
        Some(ProcessTimes {
            cpu_ticks: 12,
            start_time: 9001,
        })
    );
    assert_eq!(process_times("42 (claude) S 1 2"), None, "too few fields");
    assert_eq!(process_times("no parenthesis"), None);
}

#[cfg(target_os = "linux")]
mod processes {
    use std::fs;
    use std::io::Read;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::super::AgentUpdateProbe;
    use super::super::linux::probe_for;

    /// A running stand-in agent: a copy of the system shell under the agent's
    /// name that waits, so its process name is that name.
    struct Agent(Child);

    impl Drop for Agent {
        fn drop(&mut self) {
            let _ = self.0.stdin.take();
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn shell() -> PathBuf {
        fs::canonicalize("/bin/sh").expect("system shell")
    }

    fn install(path: &Path) {
        fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        fs::copy(shell(), path).expect("copy shell");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
    }

    /// Starts `program` with launch name `name` and `PATH`, and waits until
    /// the child has finished `exec` and printed its readiness marker so
    /// `/proc/<pid>/{comm,exe,cmdline,environ}` are all populated. A test
    /// thread that forks while another test writes a program file can make
    /// `exec` fail with "text file busy", so the start is tried again.
    fn start(program: &Path, name: &str, path: &Path) -> Agent {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut child = loop {
            match Command::new(program)
                .arg0(name)
                .args(["-c", "printf R; read _"])
                .env("PATH", search_path(path))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => break child,
                Err(error) if error.raw_os_error() == Some(26) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("start stand-in agent: {error}"),
            }
        };
        let mut ready = [0_u8; 1];
        child
            .stdout
            .take()
            .expect("stand-in stdout")
            .read_exact(&mut ready)
            .expect("the stand-in agent never started");
        assert_eq!(&ready, b"R", "unexpected readiness marker");
        Agent(child)
    }

    /// `folder` first, then the system folders, so the stand-in finds `sleep`
    /// and stays alive.
    fn search_path(folder: &Path) -> String {
        format!("{}:/usr/bin:/bin", folder.display())
    }

    #[test]
    fn a_new_version_folder_makes_the_running_program_outdated() {
        let temp = TempDir::new().expect("temp dir");
        let (v1, v2, bin) = (
            temp.path().join("v1/agent"),
            temp.path().join("v2/agent"),
            temp.path().join("bin"),
        );
        install(&v1);
        install(&v2);
        fs::create_dir_all(&bin).expect("bin");
        symlink(&v1, bin.join("agent")).expect("link v1");
        let agent = start(&v1, "agent", &bin);
        let probe = probe_for(agent.0.id(), "agent");
        assert_eq!(probe.outdated_program(), None, "the program is the current file");

        fs::remove_file(bin.join("agent")).expect("unlink");
        symlink(&v2, bin.join("agent")).expect("link v2");
        let outdated = probe.outdated_program().expect("outdated after the update");
        assert_eq!(outdated.pid, agent.0.id());
        assert_eq!(outdated.executable, fs::canonicalize(&v1).expect("v1"));
    }

    #[test]
    fn a_program_replaced_in_place_is_outdated() {
        let temp = TempDir::new().expect("temp dir");
        let bin = temp.path().join("bin");
        let program = bin.join("agent");
        install(&program);
        let agent = start(&program, "agent", &bin);
        let probe = probe_for(agent.0.id(), "agent");
        assert_eq!(probe.outdated_program(), None);

        fs::remove_file(&program).expect("remove");
        install(&program);
        let outdated = probe.outdated_program().expect("outdated after the update");
        assert!(outdated.executable.to_string_lossy().ends_with(" (deleted)"));
    }

    #[test]
    fn a_launch_name_that_resolves_to_a_script_is_not_outdated() {
        let temp = TempDir::new().expect("temp dir");
        let (runtime, bin) = (temp.path().join("runtime/agent"), temp.path().join("bin"));
        install(&runtime);
        fs::create_dir_all(&bin).expect("bin");
        fs::write(bin.join("agent"), "#!/bin/sh\nexit 0\n").expect("script");
        fs::set_permissions(bin.join("agent"), fs::Permissions::from_mode(0o755)).expect("mode");
        let agent = start(&runtime, "agent", &bin);
        assert_eq!(probe_for(agent.0.id(), "agent").outdated_program(), None);
    }

    #[test]
    fn a_process_with_another_name_or_a_reused_pid_is_not_judged() {
        let temp = TempDir::new().expect("temp dir");
        let bin = temp.path().join("bin");
        let program = bin.join("agent");
        install(&program);
        let agent = start(&program, "agent", &bin);
        fs::remove_file(&program).expect("remove");
        install(&program);
        assert_eq!(probe_for(agent.0.id(), "claude").outdated_program(), None);

        let reused = AgentUpdateProbe {
            root_start_time: Some(1),
            ..probe_for(agent.0.id(), "agent")
        };
        assert_eq!(reused.outdated_program(), None);
        assert_eq!(reused.activity(), None, "a reused pid has no sample");
    }

    #[test]
    fn the_activity_samples_the_agent_process() {
        let temp = TempDir::new().expect("temp dir");
        let bin = temp.path().join("bin");
        let program = bin.join("agent");
        install(&program);
        let agent = start(&program, "agent", &bin);
        let probe = probe_for(agent.0.id(), "agent");

        let activity = probe.activity().expect("a sample of the stand-in");
        assert_eq!(activity.pid, agent.0.id());
        assert!(activity.start_time > 0);
        assert!(!activity.child_work, "the stand-in runs no child");
        assert_eq!(probe_for(agent.0.id(), "claude").activity(), None, "another name");
    }
}
