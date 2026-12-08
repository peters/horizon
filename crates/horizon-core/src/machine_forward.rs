//! Validated off-UI-thread SSH local port forwarder (`ssh -N -L`) for registered machines.
//! Binds strictly on `127.0.0.1:<local_port>` (never `0.0.0.0`); see `machine-port-forwarding.md`.

mod worker;

use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::error::{Error, Result};
use crate::machines_file::{validate_local_ssh_path, validate_machine_name, validate_ssh_host, validate_ssh_user};
use crate::remote_hosts::RemoteHost;
use crate::ssh::SshConnection;

use self::worker::{WorkerHandle, WorkerJob, fire_signals, join_handle_bounded, run_forward_worker};

pub const MAX_PORT_FORWARDS: usize = 16;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const STOP_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_FORWARD_ERR_BYTES: usize = 512;

pub type PortForwardWake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortForwardId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortForwardState {
    Starting,
    Ready,
    Failed(String),
}
impl PortForwardState {
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
    #[must_use]
    pub const fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivePortForward {
    pub id: PortForwardId,
    pub machine: String,
    pub remote_port: u16,
    pub local_port: u16,
    pub state: PortForwardState,
}
impl ActivePortForward {
    fn starting(id: PortForwardId, machine: String, port: u16) -> Self {
        Self {
            id,
            machine,
            remote_port: port,
            local_port: port,
            state: PortForwardState::Starting,
        }
    }
    #[must_use]
    pub fn local_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_port)
    }
    #[must_use]
    pub fn port_label(&self) -> String {
        let (rp, lp) = (self.remote_port, self.local_port);
        if lp == rp {
            format!(":{rp}")
        } else {
            format!(":{rp} \u{2192} :{lp}")
        }
    }
}

/// # Errors
/// Returns `Error::State` when `input` is empty, `0`, non-numeric, or `> 65535`.
pub fn parse_forward_port(input: &str) -> Result<NonZeroU16> {
    let port: u16 = input.trim().parse().map_err(|_| Error::State("invalid port".into()))?;
    NonZeroU16::new(port).ok_or_else(|| Error::State("port 0 is invalid".into()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortForwardTarget {
    pub machine: String,
    pub remote_port: NonZeroU16,
    tail_args: Vec<String>,
}

impl PortForwardTarget {
    /// # Errors
    /// Returns an error if `remote_port` is `0` or the host label/SSH route fails validation.
    pub fn from_remote_host(host: &RemoteHost, remote_port: u16) -> Result<Self> {
        Self::from_ssh_connection(&host.label, &host.ssh_connection, remote_port)
    }

    /// # Errors
    /// Returns an error if `remote_port` is `0` or any SSH field or option is invalid.
    pub fn from_ssh_connection(machine: &str, conn: &SshConnection, remote_port: u16) -> Result<Self> {
        let rp = NonZeroU16::new(remote_port).ok_or_else(|| Error::State("port 0 invalid".to_owned()))?;
        Ok(Self {
            machine: validate_machine_name(machine)?,
            remote_port: rp,
            tail_args: build_tail_args(conn)?,
        })
    }

    #[must_use]
    pub fn ssh_args(&self, local_port: NonZeroU16) -> Vec<String> {
        let spec = format!("127.0.0.1:{}:127.0.0.1:{}", local_port.get(), self.remote_port.get());
        let mut args = vec!["-N".into(), "-L".into(), spec];
        args.extend(self.tail_args.iter().cloned());
        args
    }
}

#[derive(Default)]
pub(super) struct InnerState {
    pub(super) snapshot: Arc<Vec<ActivePortForward>>,
    workers: BTreeMap<PortForwardId, WorkerHandle>,
    stopping: Vec<WorkerHandle>,
    pub(super) on_change: Option<PortForwardWake>,
}

impl InnerState {
    fn prune_finished(&mut self) {
        for h in std::mem::take(&mut self.stopping) {
            if h.join.is_finished() {
                let _ = h.join.join();
            } else {
                self.stopping.push(h);
            }
        }
    }
}

#[derive(Default)]
pub struct MachinePortForwards {
    program: Option<String>,
    next_id: AtomicU64,
    inner: Arc<Mutex<InnerState>>,
}

impl Drop for MachinePortForwards {
    fn drop(&mut self) {
        self.stop_all();
    }
}

impl MachinePortForwards {
    #[must_use]
    pub fn with_program(program: impl Into<String>) -> Self {
        Self {
            program: Some(program.into()),
            next_id: AtomicU64::new(0),
            inner: Arc::default(),
        }
    }

    pub fn set_on_change(&self, wake: PortForwardWake) {
        self.lock_inner().on_change = Some(wake);
    }

    #[must_use]
    pub fn snapshot(&self) -> Arc<Vec<ActivePortForward>> {
        Arc::clone(&self.lock_inner().snapshot)
    }

    #[must_use]
    pub fn active_worker_count(&self) -> usize {
        let mut inner = self.lock_inner();
        inner.prune_finished();
        inner.workers.len() + inner.stopping.len()
    }

    /// # Errors
    /// Returns an error if [`MAX_PORT_FORWARDS`] active forwards run or thread spawn fails.
    pub fn start(&self, target: PortForwardTarget) -> Result<PortForwardId> {
        let mut signals = Vec::new();
        let (id, wake) = {
            let mut inner = self.lock_inner();
            inner.prune_finished();
            let port = target.remote_port.get();
            let same = |e: &ActivePortForward| e.machine.eq_ignore_ascii_case(&target.machine) && e.remote_port == port;
            if let Some(existing) = inner.snapshot.iter().find(|e| {
                !e.state.is_failed()
                    && same(e)
                    && inner
                        .workers
                        .get(&e.id)
                        .is_some_and(|w| w.job.target.tail_args == target.tail_args)
            }) {
                return Ok(existing.id);
            }
            remove_matching(&mut inner, &mut signals, |e, _| same(e));
            if inner.snapshot.iter().filter(|e| !e.state.is_failed()).count() >= MAX_PORT_FORWARDS {
                return Err(Error::State("Maximum active port forwards reached".to_owned()));
            }
            if inner.snapshot.len() >= MAX_PORT_FORWARDS
                && let Some(stale) = inner.snapshot.iter().find(|e| e.state.is_failed()).map(|e| e.id)
            {
                remove_matching(&mut inner, &mut signals, |e, _| e.id == stale);
            }

            let id = PortForwardId(self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
            let (stop_tx, stop_rx) = mpsc::channel();
            let machine = target.machine.clone();
            let prog = self.program.clone().unwrap_or_else(|| "ssh".to_owned());
            let job = Arc::new(WorkerJob {
                id,
                target,
                program: prog,
                inner: Arc::clone(&self.inner),
                stopped: AtomicBool::new(false),
                child: Mutex::new(None),
            });
            let job_w = Arc::clone(&job);
            let join = std::thread::Builder::new()
                .name(format!("machine-fwd-{machine}-{port}"))
                .spawn(move || run_forward_worker(&job_w, &stop_rx))
                .map_err(|e| Error::State(format!("could not spawn port-forward worker: {e}")))?;

            Arc::make_mut(&mut inner.snapshot).push(ActivePortForward::starting(id, machine, port));
            inner.workers.insert(id, WorkerHandle { job, stop_tx, join });
            (id, inner.on_change.clone())
        };
        fire_signals(&signals, wake);
        Ok(id)
    }

    pub fn stop(&self, id: PortForwardId) -> bool {
        self.stop_where(|e| e.id == id) > 0
    }

    pub fn retain_hosts<'a>(&self, hosts: impl IntoIterator<Item = &'a RemoteHost>) -> usize {
        let routes: BTreeMap<String, Vec<String>> = hosts
            .into_iter()
            .filter_map(|h| Some((h.label.to_ascii_lowercase(), build_tail_args(&h.ssh_connection).ok()?)))
            .collect();
        self.stop_matching(|e, t| t.is_none_or(|t| routes.get(&e.machine.to_ascii_lowercase()) != Some(&t.tail_args)))
    }

    pub fn stop_all(&self) {
        let _ = self.stop_where(|_| true);
        for handle in std::mem::take(&mut self.lock_inner().stopping) {
            join_handle_bounded(handle);
        }
    }

    pub fn stop_where(&self, pred: impl Fn(&ActivePortForward) -> bool) -> usize {
        self.stop_matching(|e, _| pred(e))
    }

    fn stop_matching(&self, pred: impl Fn(&ActivePortForward, Option<&PortForwardTarget>) -> bool) -> usize {
        let mut signals = Vec::new();
        let (removed, wake) = {
            let mut inner = self.lock_inner();
            inner.prune_finished();
            let n = remove_matching(&mut inner, &mut signals, pred);
            (n, (n > 0).then(|| inner.on_change.clone()).flatten())
        };
        fire_signals(&signals, wake);
        removed
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, InnerState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn remove_matching(
    inner: &mut InnerState,
    signals: &mut Vec<(Arc<WorkerJob>, Sender<()>)>,
    pred: impl Fn(&ActivePortForward, Option<&PortForwardTarget>) -> bool,
) -> usize {
    let ids: Vec<PortForwardId> = inner
        .snapshot
        .iter()
        .filter(|e| pred(e, inner.workers.get(&e.id).map(|w| &w.job.target)))
        .map(|e| e.id)
        .collect();
    if !ids.is_empty() {
        Arc::make_mut(&mut inner.snapshot).retain(|e| !ids.contains(&e.id));
    }
    for id in &ids {
        if let Some(h) = inner.workers.remove(id) {
            signals.push((Arc::clone(&h.job), h.stop_tx.clone()));
            inner.stopping.push(h);
        }
    }
    ids.len()
}

fn build_tail_args(conn: &SshConnection) -> Result<Vec<String>> {
    let host = validate_ssh_host(&conn.host)?;
    let user = conn.user.as_deref().map(validate_ssh_user).transpose()?;
    if conn.port == Some(0) {
        return Err(Error::State("SSH port 0 is invalid".to_owned()));
    }
    let id_file = conn
        .identity_file
        .as_deref()
        .map(|p| check_ssh_path(p, "identity_file"))
        .transpose()?;
    let jump = validate_proxy_jump(conn.proxy_jump.as_deref())?;

    let mut args = vec!["-o".into(), "ExitOnForwardFailure=yes".into()];
    if let Some(p) = conn.port {
        args.extend(["-p".to_owned(), p.to_string()]);
    }
    if let Some(id_path) = &id_file {
        args.extend(["-i".to_owned(), id_path.clone()]);
    }
    if let Some(j) = jump {
        args.extend(["-J".to_owned(), j]);
    }
    let fixed =
        "BatchMode=yes StrictHostKeyChecking=yes ConnectTimeout=10 ServerAliveInterval=15 ServerAliveCountMax=3";
    for opt in fixed.split_whitespace() {
        args.extend(["-o".to_owned(), opt.to_owned()]);
    }
    let pinned = "BatchMode= ConnectTimeout= ServerAliveInterval= ServerAliveCountMax= ExitOnForwardFailure=";
    let mut iter = conn.extra_args.iter();
    while let Some(arg) = iter.next() {
        if arg == "-t" {
            continue;
        }
        if arg != "-o" {
            return Err(Error::State("Unsupported SSH forward argument".to_owned()));
        }
        let opt = iter.next().ok_or_else(|| Error::State("Dangling '-o'".to_owned()))?;
        if pinned.split_whitespace().any(|p| opt.starts_with(p)) || opt == "StrictHostKeyChecking=yes" {
            continue;
        }
        let allowed = [
            "IdentitiesOnly=yes",
            "IdentityAgent=none",
            "GlobalKnownHostsFile=/dev/null",
        ];
        if allowed.contains(&opt.as_str()) {
            args.extend(["-o".to_owned(), opt.clone()]);
        } else if let Some(raw) = opt.strip_prefix("UserKnownHostsFile=") {
            let kh = check_ssh_path(raw, "known_hosts_file")?;
            args.extend(["-o".to_owned(), format!("UserKnownHostsFile={kh}")]);
        } else {
            return Err(Error::State("Unsupported SSH forward option".to_owned()));
        }
    }
    let has_opt = |args: &[String], needle: &str| args.windows(2).any(|w| w[0] == "-o" && w[1] == needle);
    if id_file.is_some() {
        for opt in ["IdentitiesOnly=yes", "IdentityAgent=none"] {
            if !has_opt(&args, opt) {
                args.extend(["-o".to_owned(), opt.to_owned()]);
            }
        }
    }
    if args.iter().any(|a| a.starts_with("UserKnownHostsFile=")) && !has_opt(&args, "GlobalKnownHostsFile=/dev/null") {
        args.extend(["-o".to_owned(), "GlobalKnownHostsFile=/dev/null".to_owned()]);
    }
    args.push(user.map_or_else(|| host.clone(), |u| format!("{u}@{host}")));
    Ok(args)
}

fn check_ssh_path(raw: &str, field: &str) -> Result<String> {
    let raw = validate_local_ssh_path(raw, field)?;
    let expanded = match raw.strip_prefix("~/").zip(std::env::var_os("HOME")) {
        Some((rest, home)) => std::path::PathBuf::from(home).join(rest).display().to_string(),
        None => raw,
    };
    validate_local_ssh_path(&expanded, field)
}

fn validate_proxy_jump(value: Option<&str>) -> Result<Option<String>> {
    let Some(jump) = value.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    let ok = jump
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'@' | b',' | b'[' | b']'));
    if jump.starts_with('-') || jump.len() > 253 || jump.chars().any(|c| c.is_control() || c.is_whitespace()) || !ok {
        return Err(Error::State("Invalid SSH proxy_jump".to_owned()));
    }
    Ok(Some(jump.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::num::NonZeroU16;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::worker::{classify_stderr, sanitize_stderr_bytes};
    use super::*;
    use crate::machines_file::RegisteredMachine;

    fn wait_until(desc: &str, secs: u64, mut pred: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if pred() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {desc}");
    }

    fn reg_target(
        name: &str,
        user: &str,
        ssh_port: u16,
        key: &Path,
        kh: &Path,
        rport: u16,
    ) -> Result<PortForwardTarget> {
        let j = serde_json::json!({"name": name, "host": "127.0.0.1", "user": user, "port": ssh_port, "identity_file": key, "known_hosts_file": kh});
        let m: RegisteredMachine = serde_json::from_value(j).expect("machine");
        PortForwardTarget::from_ssh_connection(&m.name, &m.to_ssh_connection(None), rport)
    }

    fn get_entry(f: &MachinePortForwards, id: PortForwardId) -> ActivePortForward {
        f.snapshot().iter().find(|e| e.id == id).cloned().expect("entry")
    }

    fn free_port() -> u16 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("b");
        l.local_addr().expect("a").port()
    }

    fn write_mode(p: &Path, text: &str, mode: u32) -> Option<()> {
        std::fs::write(p, text).ok()?;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).ok()
    }

    fn local_conn(port: Option<u16>) -> SshConnection {
        SshConnection {
            host: "127.0.0.1".into(),
            port,
            ..SshConnection::default()
        }
    }

    #[test]
    fn validates_ports_routes_paths_stderr_and_pins_loopback_ssh_arguments() {
        assert_eq!(parse_forward_port(" 3000 ").ok().map(NonZeroU16::get), Some(3000));
        let bad = ["", "0", "65536", "-80", "http", "3000:3000"];
        assert!(bad.iter().all(|b| parse_forward_port(b).is_err()));
        let (id_p, kh_p) = (Path::new("/tmp/hz_id"), Path::new("/tmp/hz_kh"));
        assert!(reg_target("dev-box", "dev", 2222, id_p, kh_p, 0).is_err());
        let tgt = reg_target("dev-box", "dev", 2222, id_p, kh_p, 5173).expect("ok");
        let args = tgt.ssh_args(NonZeroU16::new(49152).expect("nz"));
        assert_eq!(&args[..3], ["-N", "-L", "127.0.0.1:49152:127.0.0.1:5173"]);
        assert!(
            !args.iter().any(|a| a.contains("0.0.0.0")) && args.last().map(String::as_str) == Some("dev@127.0.0.1")
        );
        let req = "ExitOnForwardFailure=yes BatchMode=yes StrictHostKeyChecking=yes IdentitiesOnly=yes IdentityAgent=none UserKnownHostsFile=/tmp/hz_kh GlobalKnownHostsFile=/dev/null";
        for o in req.split_whitespace() {
            assert!(args.windows(2).any(|w| w == ["-o", o]), "missing {o}");
        }
        assert!(PortForwardTarget::from_ssh_connection("-bad", &SshConnection::default(), 3000).is_err());
        let check_bad = |edit: fn(&mut SshConnection)| {
            let mut c = local_conn(None);
            edit(&mut c);
            assert!(PortForwardTarget::from_ssh_connection("dev-box", &c, 3000).is_err());
        };
        check_bad(|c| c.host = "-oProxyCommand=sh".into());
        check_bad(|c| c.port = Some(0));
        check_bad(|c| c.user = Some("-oFoo=bar".into()));
        check_bad(|c| c.identity_file = Some("/tmp/../etc/passwd".into()));
        check_bad(|c| c.proxy_jump = Some("-oProxyCommand=id".into()));
        check_bad(|c| c.extra_args = vec!["-o".into(), "StrictHostKeyChecking=no".into()]);
        check_bad(|c| c.extra_args = vec!["-o".into(), "ProxyCommand=sh".into()]);
        check_bad(|c| c.extra_args = vec!["-R".into(), "8080:127.0.0.1:80".into()]);

        let mut noisy = vec![b'X'; MAX_FORWARD_ERR_BYTES * 3];
        noisy.extend_from_slice("\x1b[31m\u{202e}SECRET_BANNER\r\nPermission denied (publickey).\0".as_bytes());
        let s = sanitize_stderr_bytes(&noisy);
        assert!(s.len() <= MAX_FORWARD_ERR_BYTES + 8 && !s.chars().any(char::is_control) && !s.contains('\u{202e}'));
        assert_eq!(classify_stderr(&s), "SSH authentication failed");
    }

    #[test]
    fn supervisor_enforces_cap_route_reconcile_and_reaps_children() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (pids, standin) = (temp.path().join("pids"), temp.path().join("standin.sh"));
        std::fs::create_dir_all(&pids).expect("pids");
        let sh = format!("#!/bin/sh\n: > \"{}/$$\"\nexec sleep 60\n", pids.display());
        write_mode(&standin, &sh, 0o755).expect("sh");
        let forwards = MachinePortForwards::with_program(standin.display().to_string());
        let (c1, c2) = (local_conn(None), local_conn(Some(2222)));
        let tgt = |m: &str, c: &SshConnection, p: u16| PortForwardTarget::from_ssh_connection(m, c, p).expect("t");
        let id0 = forwards.start(tgt("dev-box", &c1, 40_000)).expect("s");
        assert_eq!(forwards.start(tgt("dev-box", &c1, 40_000)).expect("dedup"), id0);
        let id1 = forwards.start(tgt("dev-box", &c2, 40_000)).expect("route-replace");
        assert!(id1 != id0 && forwards.snapshot().len() == 1);
        for i in 1..16_u16 {
            forwards.start(tgt("other-box", &c1, 40_000 + i)).expect("cap");
        }
        assert!(forwards.start(tgt("other-box", &c1, 42_000)).is_err());
        wait_until("spawned", 3, || std::fs::read_dir(&pids).expect("d").count() >= 16);
        let host = |port: u16| {
            let mut cat = crate::remote_hosts::RemoteHostCatalog::default();
            let j = serde_json::json!({"name": "dev-box", "host": "127.0.0.1", "port": port});
            cat.replace_registered_machines(vec![serde_json::from_value(j).expect("r")], None);
            cat.hosts.remove(0)
        };
        assert_eq!(forwards.retain_hosts([&host(2222)]), 15);
        assert_eq!(forwards.snapshot().iter().map(|e| e.id).collect::<Vec<_>>(), vec![id1]);
        assert_eq!(forwards.retain_hosts([&host(2223)]), 1);
        assert!(forwards.snapshot().is_empty());
        let t0 = Instant::now();
        forwards.stop_all();
        assert!(t0.elapsed() < STOP_TIMEOUT && forwards.active_worker_count() == 0);
        let dead = |p: &std::ffi::OsStr| {
            !Command::new("kill")
                .args(["-0", &p.to_string_lossy()])
                .status()
                .is_ok_and(|s| s.success())
        };
        wait_until("reaped", 2, || {
            std::fs::read_dir(&pids)
                .expect("d")
                .flatten()
                .all(|e| dead(&e.file_name()))
        });
    }

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = (self.0.kill(), self.0.wait());
        }
    }

    fn start_sshd(dir: &Path) -> Option<(ChildGuard, u16, String, [PathBuf; 5])> {
        let sshd = ["/usr/sbin/sshd", "/sbin/sshd"]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())?;
        let _ = std::fs::create_dir_all("/run/sshd");
        let [hk, ck, wck] = ["hk", "ck", "wck"].map(|n| dir.join(n));
        for k in [&hk, &ck, &wck] {
            let args = ["-q", "-t", "ed25519", "-N", "", "-f"];
            if !Command::new("ssh-keygen").args(args).arg(k).status().ok()?.success() {
                return None;
            }
            std::fs::set_permissions(k, std::fs::Permissions::from_mode(0o600)).ok()?;
        }
        let user = String::from_utf8_lossy(&Command::new("id").arg("-un").output().ok()?.stdout)
            .trim()
            .to_owned();
        let [auth, kh, ekh, wkh] = ["auth", "kh", "ekh", "wkh"].map(|n| dir.join(n));
        let ck_pub = std::fs::read_to_string(ck.with_extension("pub")).ok()?;
        let hk_pub = std::fs::read_to_string(hk.with_extension("pub")).ok()?;
        let fake = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XFSqti other\n";
        write_mode(&auth, &ck_pub, 0o600)?;
        write_mode(&ekh, "", 0o600)?;
        let cfg = dir.join("sshd_config");
        let opts = "PasswordAuthentication no\nPubkeyAuthentication yes\nAllowTcpForwarding yes\nStrictModes no\nUsePAM no\nLogLevel ERROR";
        for _ in 0..4_u8 {
            let port = free_port();
            write_mode(&kh, &format!("[127.0.0.1]:{port} {hk_pub}"), 0o600)?;
            write_mode(&wkh, &format!("[127.0.0.1]:{port} {fake}"), 0o600)?;
            let txt = format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nPidFile {}\nAuthorizedKeysFile {}\n{opts}\n",
                hk.display(),
                dir.join("pid").display(),
                auth.display()
            );
            std::fs::write(&cfg, txt).ok()?;
            let mut cmd = Command::new(&sshd);
            cmd.args(["-D", "-e", "-f"]).arg(&cfg).stderr(Stdio::null());
            let mut child = cmd.spawn().ok()?;
            for _ in 0..200 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }
                if let Ok(mut s) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut banner = [0u8; 4];
                    if s.read_exact(&mut banner).is_ok() && &banner == b"SSH-" {
                        return Some((ChildGuard(child), port, user, [ck, wck, kh, ekh, wkh]));
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = (child.kill(), child.wait());
        }
        None
    }

    #[test]
    fn real_loopback_sshd_prefers_same_port_remaps_busy_tunnels_http_and_classifies_refusals() {
        let temp = tempfile::tempdir().expect("tempdir");
        let Some((_g, ssh_port, user, [ck, wck, kh, ekh, wkh])) = start_sshd(temp.path()) else {
            return;
        };
        let http = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("http");
        let (http_port, stop) = (http.local_addr().expect("a").port(), Arc::new(AtomicBool::new(false)));
        let stop2 = Arc::clone(&stop);
        let srv = std::thread::spawn(move || {
            for mut s in http.incoming().flatten() {
                if stop2.load(Ordering::Acquire) {
                    break;
                }
                let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
                let _ = s.read(&mut [0u8; 512]);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\nhorizon-tunneled-ok\n",
                );
            }
        });
        let mk = |n: &str, k: &Path, h: &Path, p: u16| reg_target(n, &user, ssh_port, k, h, p).expect("t");
        let forwards = MachinePortForwards::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wc = Arc::clone(&wakes);
        forwards.set_on_change(Arc::new(move || {
            wc.fetch_add(1, Ordering::Relaxed);
        }));
        let p_free = free_port();
        let same_id = forwards.start(mk("dev-box", &ck, &kh, p_free)).expect("s");
        wait_until("same-port Ready", 30, || {
            let state = &get_entry(&forwards, same_id).state;
            assert!(!state.is_failed(), "same-port forward failed: {state:?}");
            state.is_ready()
        });
        assert_eq!(get_entry(&forwards, same_id).port_label(), format!(":{p_free}"));

        let fwd_id = forwards.start(mk("dev-box", &ck, &kh, http_port)).expect("s");
        wait_until("remapped Ready", 30, || {
            let state = &get_entry(&forwards, fwd_id).state;
            assert!(!state.is_failed(), "remapped forward failed: {state:?}");
            state.is_ready()
        });
        let lport = get_entry(&forwards, fwd_id).local_port;
        assert!(lport != http_port && wakes.load(Ordering::Relaxed) >= 3);

        let mut reply = String::new();
        let mut cli = TcpStream::connect((Ipv4Addr::LOCALHOST, lport)).expect("c");
        cli.set_read_timeout(Some(Duration::from_secs(5))).expect("t");
        cli.write_all(b"GET / HTTP/1.0\r\n\r\n").expect("w");
        cli.read_to_string(&mut reply).expect("r");
        drop(cli);
        assert!(reply.contains("horizon-tunneled-ok"), "{reply}");

        for (n, k, h, exp) in [
            ("untrusted-box", &ck, &ekh, "Host key not trusted"),
            ("changed-box", &ck, &wkh, "Host key changed"),
            ("badauth-box", &wck, &kh, "SSH authentication failed"),
        ] {
            let id = forwards.start(mk(n, k, h, http_port)).expect("s");
            wait_until(n, 30, || get_entry(&forwards, id).state.is_failed());
            assert_eq!(get_entry(&forwards, id).state, PortForwardState::Failed(exp.into()));
        }
        assert!(forwards.stop(fwd_id));
        wait_until("closed", 10, || TcpStream::connect(("127.0.0.1", lport)).is_err());
        forwards.stop_all();
        assert_eq!(forwards.active_worker_count(), 0);
        stop.store(true, Ordering::Release);
        let _ = (TcpStream::connect((Ipv4Addr::LOCALHOST, http_port)), srv.join());
    }
}
