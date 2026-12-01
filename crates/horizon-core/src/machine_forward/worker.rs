//! Worker thread, loopback port allocator, TCP readiness probe, and bounded
//! `ssh` stderr classifier for [`super::MachinePortForwards`].

use std::collections::BTreeSet;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::num::NonZeroU16;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{JoinHandle, sleep};
use std::time::{Duration, Instant};

use super::{
    CONNECT_TIMEOUT, InnerState, MAX_FORWARD_ERR_BYTES, PortForwardId, PortForwardState, PortForwardTarget,
    PortForwardWake, STOP_TIMEOUT,
};

pub(super) struct WorkerJob {
    pub(super) id: PortForwardId,
    pub(super) target: PortForwardTarget,
    pub(super) program: String,
    pub(super) inner: Arc<Mutex<InnerState>>,
    pub(super) stopped: AtomicBool,
    pub(super) child: Mutex<Option<Child>>,
}

pub(super) struct WorkerHandle {
    pub(super) job: Arc<WorkerJob>,
    pub(super) stop_tx: Sender<()>,
    pub(super) join: JoinHandle<()>,
}

struct ErrPipe(Option<JoinHandle<()>>, Arc<Mutex<Vec<u8>>>);

enum Outcome {
    Stopped,
    PortBusy,
    Failed(String),
}

pub(super) fn fire_signals(signals: &[(Arc<WorkerJob>, Sender<()>)], wake: Option<PortForwardWake>) {
    for (job, tx) in signals {
        job.stopped.store(true, Ordering::Release);
        let _ = tx.send(());
    }
    if let Some(w) = wake {
        w();
    }
}

pub(super) fn join_handle_bounded(h: WorkerHandle) {
    h.job.stopped.store(true, Ordering::Release);
    let _ = h.stop_tx.send(());
    if !wait_join(&h.join, 150) {
        let deadline = Instant::now() + STOP_TIMEOUT;
        while !h.join.is_finished() && Instant::now() < deadline {
            if let Some(c) = h.job.child.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
                let _ = c.kill();
            }
            sleep(Duration::from_millis(10));
        }
    }
    if h.join.is_finished() {
        let _ = h.join.join();
    } else {
        tracing::warn!(machine = %h.job.target.machine, id = h.job.id.0, "port-forward worker exceeded stop timeout");
    }
}

fn wait_join(join: &JoinHandle<()>, ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline && !join.is_finished() {
        sleep(Duration::from_millis(10));
    }
    join.is_finished()
}

pub(super) fn run_forward_worker(job: &WorkerJob, stop_rx: &Receiver<()>) {
    let fail = |msg: String| update_entry(&job.inner, job.id, None, Some(PortForwardState::Failed(msg)));
    for attempt in 0..2_u8 {
        if job.stopped.load(Ordering::Acquire) {
            return;
        }
        let claimed = claimed_ports(&job.inner, job.id);
        let Ok(port) = pick_local_port(job.target.remote_port, &claimed, attempt == 0).map_err(&fail) else {
            return;
        };
        update_entry(&job.inner, job.id, Some(port.get()), None);
        match run_attempt(job, stop_rx, port) {
            Outcome::Stopped => return,
            Outcome::PortBusy if attempt == 0 => {}
            Outcome::PortBusy => return fail("Local port already in use".to_owned()),
            Outcome::Failed(msg) => return fail(msg),
        }
    }
}

fn run_attempt(job: &WorkerJob, stop_rx: &Receiver<()>, port: NonZeroU16) -> Outcome {
    let Ok(mut spawned) = Command::new(&job.program)
        .args(job.target.ssh_args(port))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return Outcome::Failed("Could not start ssh".to_owned());
    };
    let mut err = spawned
        .stderr
        .take()
        .map_or_else(|| ErrPipe(None, Arc::default()), spawn_stderr_drain);
    *job.child.lock().unwrap_or_else(PoisonError::into_inner) = Some(spawned);
    let out = monitor_tunnel(job, stop_rx, port, &mut err);
    finish_child(&job.child, err.0, true);
    out
}

fn monitor_tunnel(job: &WorkerJob, rx: &Receiver<()>, port: NonZeroU16, err: &mut ErrPipe) -> Outcome {
    if let Err(early) = wait_until_bound(job, rx, port, err) {
        return early;
    }
    update_entry(&job.inner, job.id, Some(port.get()), Some(PortForwardState::Ready));
    loop {
        if stopping(job, rx, 50) {
            return Outcome::Stopped;
        }
        if child_exited(&job.child) {
            let msg = reap_reason(&job.child, err);
            return if job.stopped.load(Ordering::Acquire) {
                Outcome::Stopped
            } else {
                Outcome::Failed(msg)
            };
        }
    }
}

fn wait_until_bound(job: &WorkerJob, rx: &Receiver<()>, port: NonZeroU16, err: &mut ErrPipe) -> Result<(), Outcome> {
    let early = |err: &mut ErrPipe| match reap_reason(&job.child, err) {
        m if m == "Local port already in use" => Outcome::PortBusy,
        m => Outcome::Failed(m),
    };
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port.get()));
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    while Instant::now() < deadline {
        if job.stopped.load(Ordering::Acquire) {
            return Err(Outcome::Stopped);
        }
        if child_exited(&job.child) {
            return Err(early(err));
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(75)).is_ok() {
            if stopping(job, rx, 25) {
                return Err(Outcome::Stopped);
            }
            return if child_exited(&job.child) {
                Err(early(err))
            } else {
                Ok(())
            };
        }
        if stopping(job, rx, 25) {
            return Err(Outcome::Stopped);
        }
    }
    Err(Outcome::Failed("Timed out waiting for SSH port forward".to_owned()))
}

fn stopping(job: &WorkerJob, rx: &Receiver<()>, ms: u64) -> bool {
    let recv = rx.recv_timeout(Duration::from_millis(ms));
    job.stopped.load(Ordering::Acquire) || matches!(recv, Ok(()) | Err(RecvTimeoutError::Disconnected))
}

fn reap_reason(slot: &Mutex<Option<Child>>, err: &mut ErrPipe) -> String {
    finish_child(slot, err.0.take(), false);
    classify_stderr(&sanitize_stderr_bytes(
        &err.1.lock().unwrap_or_else(PoisonError::into_inner),
    ))
}

fn child_exited(slot: &Mutex<Option<Child>>) -> bool {
    let mut g = slot.lock().unwrap_or_else(PoisonError::into_inner);
    g.as_mut().is_none_or(|c| !matches!(c.try_wait(), Ok(None)))
}

fn finish_child(slot: &Mutex<Option<Child>>, err_join: Option<JoinHandle<()>>, kill: bool) {
    if let Some(mut c) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
        if kill {
            let _ = c.kill();
        }
        let _ = c.wait();
    }
    if let Some(j) = err_join
        && wait_join(&j, 250)
    {
        let _ = j.join();
    }
}

fn claimed_ports(inner: &Mutex<InnerState>, exclude: PortForwardId) -> BTreeSet<u16> {
    let g = inner.lock().unwrap_or_else(PoisonError::into_inner);
    g.snapshot
        .iter()
        .filter(|e| e.id != exclude && !e.state.is_failed())
        .map(|e| e.local_port)
        .collect()
}

fn pick_local_port(pref: NonZeroU16, claimed: &BTreeSet<u16>, use_pref: bool) -> Result<NonZeroU16, String> {
    if use_pref && !claimed.contains(&pref.get()) {
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pref.get()));
        if TcpStream::connect_timeout(&addr, Duration::from_millis(40)).is_err()
            && TcpListener::bind((Ipv4Addr::LOCALHOST, pref.get())).is_ok()
        {
            return Ok(pref);
        }
    }
    for _ in 0..8_u8 {
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| "Could not bind loopback port".to_owned())?;
        if let Some(p) = l.local_addr().ok().and_then(|a| NonZeroU16::new(a.port()))
            && !claimed.contains(&p.get())
        {
            return Ok(p);
        }
    }
    Err("Could not allocate an unclaimed loopback port".to_owned())
}

fn update_entry(inner: &Mutex<InnerState>, id: PortForwardId, port: Option<u16>, state: Option<PortForwardState>) {
    let wake = {
        let mut g = inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut dirty = false;
        if let Some(idx) = g.snapshot.iter().position(|e| e.id == id) {
            let list = Arc::make_mut(&mut g.snapshot);
            dirty |= port.is_some_and(|p| std::mem::replace(&mut list[idx].local_port, p) != p);
            dirty |= state.is_some_and(|s| std::mem::replace(&mut list[idx].state, s.clone()) != s);
        }
        dirty.then(|| g.on_change.clone()).flatten()
    };
    if let Some(wake) = wake {
        wake();
    }
}

fn spawn_stderr_drain(mut pipe: ChildStderr) -> ErrPipe {
    let tail = Arc::new(Mutex::new(Vec::with_capacity(MAX_FORWARD_ERR_BYTES)));
    let sink = Arc::clone(&tail);
    let join = std::thread::spawn(move || {
        let mut chunk = [0u8; 256];
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            let mut g = sink.lock().unwrap_or_else(PoisonError::into_inner);
            let s = &chunk[n.saturating_sub(MAX_FORWARD_ERR_BYTES)..n];
            let drop_n = (g.len() + s.len()).saturating_sub(MAX_FORWARD_ERR_BYTES);
            g.drain(..drop_n);
            g.extend_from_slice(s);
        }
    });
    ErrPipe(Some(join), tail)
}

pub(super) fn sanitize_stderr_bytes(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(MAX_FORWARD_ERR_BYTES)..])
        .chars()
        .map(|ch| {
            let bidi =
                matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
            if ch.is_control() || bidi { ' ' } else { ch }
        })
        .collect()
}

pub(super) fn classify_stderr(sanitized: &str) -> String {
    if sanitized.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return "Host key changed".to_owned();
    }
    let low = sanitized.to_ascii_lowercase();
    let rules = [
        ("offending ", "Host key changed"),
        ("host key verification failed", "Host key not trusted"),
        ("permission denied", "SSH authentication failed"),
        ("address already in use", "Local port already in use"),
        ("cannot listen to port", "Local port already in use"),
        ("administratively prohibited", "Port forwarding disabled on remote host"),
        ("forwarding disabled", "Port forwarding disabled on remote host"),
        ("connection timed out", "SSH connection timed out"),
        ("operation timed out", "SSH connection timed out"),
        ("connection refused", "SSH connection refused"),
        ("could not resolve hostname", "Could not resolve SSH host"),
        ("name or service not known", "Could not resolve SSH host"),
    ];
    rules
        .iter()
        .find_map(|(pat, msg)| low.contains(pat).then_some(*msg))
        .unwrap_or("SSH tunnel exited")
        .to_owned()
}
