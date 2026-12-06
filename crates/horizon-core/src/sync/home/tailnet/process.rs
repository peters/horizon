use std::io::{ErrorKind, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const STREAM_CHUNK_BYTES: usize = 4_096;

pub(super) enum CandidateRun {
    NotFound,
    Failed,
    Output {
        success: bool,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        timed_out: bool,
    },
}

struct BoundedStreamCapture {
    bytes: Arc<Mutex<Vec<u8>>>,
    overflowed: Arc<AtomicBool>,
    done_rx: Receiver<()>,
}

impl BoundedStreamCapture {
    fn spawn<R: Read + Send + 'static>(mut stream: R, max_bytes: usize, thread_name: &str) -> Option<Self> {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let overflowed = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = sync_channel(1);
        let bytes_ref = Arc::clone(&bytes);
        let overflow_ref = Arc::clone(&overflowed);
        std::thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                let mut chunk = [0u8; STREAM_CHUNK_BYTES];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read_len) => {
                            let mut buf = bytes_ref.lock().unwrap_or_else(PoisonError::into_inner);
                            if buf.len().saturating_add(read_len) > max_bytes {
                                let room = max_bytes.saturating_sub(buf.len());
                                buf.extend_from_slice(&chunk[..room]);
                                overflow_ref.store(true, Ordering::Release);
                                break;
                            }
                            buf.extend_from_slice(&chunk[..read_len]);
                        }
                    }
                }
                let _ = done_tx.send(());
            })
            .ok()?;
        Some(Self {
            bytes,
            overflowed,
            done_rx,
        })
    }

    fn is_overflowed(&self) -> bool {
        self.overflowed.load(Ordering::Acquire)
    }

    fn finish(self, wait_limit: Duration) -> (Vec<u8>, bool) {
        let _ = self.done_rx.recv_timeout(wait_limit);
        let data = self.bytes.lock().unwrap_or_else(PoisonError::into_inner).clone();
        (data, self.is_overflowed())
    }
}

pub(super) fn run_bounded_candidates(
    candidates: &[&str],
    args: &[&str],
    max_bytes: usize,
    timeout: Duration,
    capture_stderr: bool,
) -> CandidateRun {
    for &program in candidates {
        let stderr_cfg = if capture_stderr { Stdio::piped() } else { Stdio::null() };
        match Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr_cfg)
            .spawn()
        {
            Ok(child) => return collect_bounded_child(child, max_bytes, timeout, capture_stderr),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                tracing::debug!("{program} spawn failed: {err}");
                return CandidateRun::Failed;
            }
        }
    }
    CandidateRun::NotFound
}

fn collect_bounded_child(mut child: Child, max_bytes: usize, timeout: Duration, capture_stderr: bool) -> CandidateRun {
    let Some(stdout_cap) = child
        .stdout
        .take()
        .and_then(|s| BoundedStreamCapture::spawn(s, max_bytes, "tailscale-stdout"))
    else {
        let _ = (child.kill(), child.wait());
        return CandidateRun::Failed;
    };
    let stderr_cap = if capture_stderr {
        let Some(cap) = child
            .stderr
            .take()
            .and_then(|s| BoundedStreamCapture::spawn(s, max_bytes, "tailscale-stderr"))
        else {
            let _ = (child.kill(), child.wait());
            return CandidateRun::Failed;
        };
        Some(cap)
    } else {
        None
    };

    let deadline = Instant::now() + timeout;
    let (status, timed_out) = loop {
        if !capture_stderr && stdout_cap.is_overflowed() {
            let _ = (child.kill(), child.wait());
            return CandidateRun::Failed;
        }
        match child.try_wait() {
            Ok(Some(st)) => break (Some(st), false),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = (child.kill(), child.wait());
                break (None, true);
            }
            Err(_) => {
                let _ = (child.kill(), child.wait());
                return CandidateRun::Failed;
            }
        }
    };

    let rem = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(50));
    let (stdout, stdout_overflowed) = stdout_cap.finish(rem);
    if !capture_stderr {
        if timed_out {
            return CandidateRun::Output {
                success: false,
                stdout: Vec::new(),
                stderr: Vec::new(),
                timed_out: true,
            };
        }
        if stdout_overflowed {
            return CandidateRun::Failed;
        }
        return CandidateRun::Output {
            success: status.is_some_and(|st| st.success()),
            stdout,
            stderr: Vec::new(),
            timed_out: false,
        };
    }

    let stderr = stderr_cap.map_or_else(Vec::new, |cap| cap.finish(rem).0);
    CandidateRun::Output {
        success: status.is_some_and(|st| st.success()),
        stdout,
        stderr,
        timed_out,
    }
}
