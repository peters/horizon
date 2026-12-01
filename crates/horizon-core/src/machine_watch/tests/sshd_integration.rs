//! End-to-end integration test against a real private loopback `sshd` and a
//! real private `tmux` server using the real system `ssh` client.

use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::PanelKind;
use crate::machine_watch::{
    MachineWatch, MachineWatchLink, STOP_TIMEOUT, WatchRefusal, WatchTarget, WatchedAgentState,
};
use crate::machines_file::RegisteredMachine;

static NEXT_SOCKET: AtomicU32 = AtomicU32::new(1);

fn integration_delay(attempt: u32) -> Duration {
    match attempt {
        0 | 1 => Duration::from_millis(500),
        2 => Duration::from_secs(1),
        _ => Duration::from_secs(5),
    }
}

fn find_sshd() -> Option<PathBuf> {
    for candidate in ["/usr/sbin/sshd", "/sbin/sshd", "sshd"] {
        let path = PathBuf::from(candidate);
        if path.is_absolute() {
            if path.is_file() {
                return Some(path);
            }
        } else if Command::new(candidate)
            .arg("-V")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
        {
            return Some(path);
        }
    }
    None
}

fn has_program(program: &str) -> bool {
    Command::new(program)
        .arg("-V")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

fn current_username() -> String {
    if let Ok(output) = Command::new("id").arg("-un").output()
        && output.status.success()
    {
        let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !name.is_empty() {
            return name;
        }
    }
    std::env::var("USER").unwrap_or_else(|_| "root".to_owned())
}

fn pick_free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

struct PrivateTmux {
    socket: String,
}

impl PrivateTmux {
    fn start() -> Self {
        let id = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
        let socket = format!("hz-mw-sshd-{}-{id}", std::process::id());
        let server = Self { socket };
        server.run(&["new-session", "-d", "-s", "build", "-x", "100", "-y", "20", "sleep 120"]);
        server
    }

    fn tmux(&self, args: &[&str]) -> std::process::Output {
        Command::new("tmux")
            .args(["-u", "-L", &self.socket, "-f", "/dev/null"])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run tmux")
    }

    fn run(&self, args: &[&str]) {
        let output = self.tmux(args);
        assert!(
            output.status.success(),
            "tmux {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn set_horizon_state(&self, session: &str, value: &str) {
        let pane_out = self.tmux(&["display-message", "-p", "-t", session, "#{pane_id}"]);
        let pane_id = String::from_utf8_lossy(&pane_out.stdout).trim().to_owned();
        self.run(&["set-option", "-p", "-t", &pane_id, "@horizon_state", value]);
    }
}

impl Drop for PrivateTmux {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .args(["-u", "-L", &self.socket, "-f", "/dev/null", "kill-server"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

struct LoopbackSshd {
    child: Child,
    stderr_tail: Arc<Mutex<String>>,
    port: u16,
    user: String,
    client_key: PathBuf,
    wrong_client_key: PathBuf,
    known_hosts: PathBuf,
    empty_known_hosts: PathBuf,
    wrong_known_hosts: PathBuf,
}

fn drain_sshd_stderr(mut pipe: ChildStderr) -> Arc<Mutex<String>> {
    let tail = Arc::new(Mutex::new(String::new()));
    let sink = Arc::clone(&tail);
    std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]);
                    let mut held = sink.lock().unwrap_or_else(PoisonError::into_inner);
                    held.push_str(&text);
                    if held.len() > 2048 {
                        let start = held.len() - 2048;
                        let cut = held.ceil_char_boundary(start);
                        held.drain(..cut);
                    }
                }
            }
        }
    });
    tail
}

impl LoopbackSshd {
    fn start(dir: &Path, tmux_socket: &str) -> Option<Self> {
        let sshd_path = find_sshd()?;
        if !has_program("ssh") || !has_program("ssh-keygen") || !has_program("tmux") {
            return None;
        }
        // Privilege separation dir required when sshd runs as root on Debian/Ubuntu.
        let _ = std::fs::create_dir_all("/run/sshd");

        let host_key = dir.join("host_ed25519");
        let other_host_key = dir.join("other_host_ed25519");
        let client_key = dir.join("client_ed25519");
        let wrong_client_key = dir.join("wrong_client_ed25519");

        for key in [&host_key, &other_host_key, &client_key, &wrong_client_key] {
            let status = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(key)
                .status()
                .expect("ssh-keygen");
            assert!(status.success(), "ssh-keygen failed for {}", key.display());
            std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600)).expect("chmod 600 key");
        }

        let port = pick_free_port();
        let user = current_username();

        let client_pub = std::fs::read_to_string(client_key.with_extension("pub")).expect("client pub");
        let authorized_keys = dir.join("authorized_keys");
        let auth_line = format!("environment=\"HORIZON_MACHINE_WATCH_TMUX_SOCKET={tmux_socket}\" {client_pub}");
        std::fs::write(&authorized_keys, auth_line).expect("write authorized_keys");
        std::fs::set_permissions(&authorized_keys, std::fs::Permissions::from_mode(0o600)).expect("chmod auth");

        let host_pub = std::fs::read_to_string(host_key.with_extension("pub")).expect("host pub");
        let other_host_pub = std::fs::read_to_string(other_host_key.with_extension("pub")).expect("other host pub");
        let known_hosts = dir.join("known_hosts");
        let empty_known_hosts = dir.join("empty_known_hosts");
        let wrong_known_hosts = dir.join("wrong_known_hosts");
        std::fs::write(&known_hosts, format!("[127.0.0.1]:{port} {host_pub}")).expect("known_hosts");
        std::fs::write(&empty_known_hosts, "").expect("empty_known_hosts");
        std::fs::write(&wrong_known_hosts, format!("[127.0.0.1]:{port} {other_host_pub}")).expect("wrong_known_hosts");
        for file in [&known_hosts, &empty_known_hosts, &wrong_known_hosts] {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).expect("chmod kh");
        }

        let pid_file = dir.join("sshd.pid");
        let config_path = dir.join("sshd_config");
        let config = format!(
            "\
Port {port}
ListenAddress 127.0.0.1
HostKey {}
PidFile {}
AuthorizedKeysFile {}
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
PermitRootLogin prohibit-password
PermitUserEnvironment yes
MaxStartups 64:30:100
StrictModes no
UsePAM no
LogLevel ERROR
",
            host_key.display(),
            pid_file.display(),
            authorized_keys.display(),
        );
        std::fs::write(&config_path, config).expect("write sshd_config");

        let mut child = Command::new(&sshd_path)
            .args(["-D", "-e", "-f"])
            .arg(&config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let stderr_tail = child
            .stderr
            .take()
            .map_or_else(|| Arc::new(Mutex::new(String::new())), drain_sshd_stderr);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return None;
            }
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Some(Self {
                    child,
                    stderr_tail,
                    port,
                    user,
                    client_key,
                    wrong_client_key,
                    known_hosts,
                    empty_known_hosts,
                    wrong_known_hosts,
                });
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let _ = child.kill();
        let _ = child.wait();
        None
    }

    fn stderr_snapshot(&self) -> String {
        self.stderr_tail.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn machine(&self, name: &str, key: &Path, known_hosts: &Path) -> RegisteredMachine {
        RegisteredMachine {
            name: name.to_owned(),
            host: "127.0.0.1".to_owned(),
            user: Some(self.user.clone()),
            port: Some(self.port),
            identity_file: Some(key.display().to_string()),
            known_hosts_file: Some(known_hosts.display().to_string()),
            folder: None,
            provider: None,
            size: None,
            place: None,
            price_per_hour: None,
            task: None,
            started_at_millis: None,
        }
    }
}

impl Drop for LoopbackSshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_until(what: &str, limit: Duration, watch: &MachineWatch, sshd: &LoopbackSshd, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let snap = watch.snapshot();
    let observed: Vec<(&str, MachineWatchLink)> = snap.machines.iter().map(|m| (m.machine.as_str(), m.link)).collect();
    panic!(
        "timed out after {limit:?} waiting for {what}; observed={observed:?}; sshd_stderr={:?}",
        sshd.stderr_snapshot()
    );
}

fn seed_tmux_sessions(tmux: &PrivateTmux, dir: &Path) {
    tmux.run(&[
        "new-session",
        "-d",
        "-s",
        "BadUpper",
        "-x",
        "100",
        "-y",
        "20",
        "sleep 120",
    ]);
    tmux.run(&[
        "new-session",
        "-d",
        "-s",
        "job-run",
        "-x",
        "100",
        "-y",
        "20",
        "sleep 120",
    ]);
    tmux.set_horizon_state("job-run", "working");

    // Stand-in named `codex` executed via sh so interpreter detection sees `codex`
    // and pane title sets Codex's `[ ! ] Action Required` prompt wait state.
    let codex_script = dir.join("codex");
    std::fs::write(
        &codex_script,
        "#!/bin/sh\nprintf '\\033]2;[ ! ] Action Required | Approve | repo\\007'\nsleep 120\n",
    )
    .expect("write codex stand-in");
    std::fs::set_permissions(&codex_script, std::fs::Permissions::from_mode(0o755)).expect("chmod codex");
    tmux.run(&[
        "new-session",
        "-d",
        "-s",
        "codex-dev",
        "-x",
        "100",
        "-y",
        "20",
        &codex_script.display().to_string(),
    ]);
}

#[test]
fn real_loopback_sshd_and_tmux_discovers_sessions_agent_states_refusals_and_stops_cleanly() {
    if !has_program("tmux") || !has_program("ssh") || !has_program("ssh-keygen") || find_sshd().is_none() {
        eprintln!("skipping loopback sshd+tmux integration test: sshd/ssh/tmux unavailable");
        return;
    }
    let temp = tempfile::tempdir().expect("tempdir");
    let tmux = PrivateTmux::start();
    let Some(sshd) = LoopbackSshd::start(temp.path(), &tmux.socket) else {
        eprintln!("skipping loopback sshd+tmux integration test: sshd/ssh/tmux unavailable");
        return;
    };

    seed_tmux_sessions(&tmux, temp.path());

    let trusted = sshd.machine("loopback-ok", &sshd.client_key, &sshd.known_hosts);
    let untrusted = sshd.machine("loopback-untrusted", &sshd.client_key, &sshd.empty_known_hosts);
    let changed = sshd.machine("loopback-changed", &sshd.client_key, &sshd.wrong_known_hosts);
    let bad_auth = sshd.machine("loopback-auth", &sshd.wrong_client_key, &sshd.known_hosts);

    let targets: Vec<WatchTarget> = [&trusted, &untrusted, &changed, &bad_auth]
        .iter()
        .map(|machine| WatchTarget::from_registered_machine(machine, None).expect("valid target"))
        .collect();

    let watch = MachineWatch::with_program_and_delay("ssh", integration_delay);
    watch.reconcile_targets(&targets, true);

    // Wait for live session discovery over real sshd + real tmux!
    wait_until(
        "real loopback tmux sessions and states",
        Duration::from_secs(15),
        &watch,
        &sshd,
        || {
            let snap = watch.snapshot();
            let Some(ok) = snap.machine("loopback-ok") else {
                return false;
            };
            if ok.link != MachineWatchLink::Connected {
                return false;
            }
            let has_build = ok.sessions.iter().any(|s| s.name == "build" && s.agent.is_none());
            let has_job = ok.sessions.iter().any(|s| {
                s.name == "job-run" && s.agent.as_ref().is_some_and(|a| a.state == WatchedAgentState::Working)
            });
            let has_codex = ok.sessions.iter().any(|s| {
                s.name == "codex-dev"
                    && s.agent
                        .as_ref()
                        .is_some_and(|a| a.kind == PanelKind::Codex && a.state == WatchedAgentState::NeedsYou)
            });
            let dropped_malformed = ok.sessions.iter().all(|s| s.name != "BadUpper");
            has_build && has_job && has_codex && dropped_malformed
        },
    );

    // Transition job-run @horizon_state from working -> done and verify Done arrives live!
    tmux.set_horizon_state("job-run", "done");
    wait_until(
        "job-run transitions to Done over real sshd",
        Duration::from_secs(10),
        &watch,
        &sshd,
        || {
            watch
                .snapshot()
                .sessions("loopback-ok")
                .iter()
                .find(|s| s.name == "job-run")
                .and_then(|s| s.agent.as_ref())
                .is_some_and(|a| a.state == WatchedAgentState::Done)
        },
    );

    // Verify all three real OpenSSH refusal classifications!
    wait_until(
        "all three SSH refusals classified",
        Duration::from_secs(10),
        &watch,
        &sshd,
        || {
            let snap = watch.snapshot();
            snap.machine("loopback-untrusted").map(|m| m.link)
                == Some(MachineWatchLink::Refused(WatchRefusal::HostNotTrusted))
                && snap.machine("loopback-changed").map(|m| m.link)
                    == Some(MachineWatchLink::Refused(WatchRefusal::HostKeyChanged))
                && snap.machine("loopback-auth").map(|m| m.link)
                    == Some(MachineWatchLink::Refused(WatchRefusal::AuthFailed))
        },
    );

    // Clean stop terminates all real ssh children well inside STOP_TIMEOUT.
    let stop_started = Instant::now();
    watch.stop_all();
    assert!(
        stop_started.elapsed() < STOP_TIMEOUT,
        "stop_all took {:?}",
        stop_started.elapsed()
    );
    assert_eq!(watch.active_reader_count(), 0);
}
