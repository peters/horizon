use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use super::{Ordering, Terminal, TerminalSpawnOptions};

struct ChildRelease(PathBuf);

impl ChildRelease {
    fn release(&self) {
        std::fs::write(&self.0, b"release").expect("release owned fixture child");
    }
}

impl Drop for ChildRelease {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.0, b"release");
    }
}

fn wait_until(mut ready: impl FnMut() -> bool, message: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn dropping_a_finished_event_loop_does_not_wait_for_its_live_child() {
    let state = tempfile::tempdir().expect("owned PTY fixture state");
    let mut terminal = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            "trap '' HUP; printf ready > ready; while [ ! -e release ]; do sleep 0.01; done".into(),
        ],
        cwd: Some(state.path().to_path_buf()),
        rows: 16,
        cols: 60,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 256,
        window_id: 41,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: true,
    })
    .expect("spawn owned PTY fixture");
    // Release before Terminal during unwinding, including an old-code failure.
    let release = ChildRelease(state.path().join("release"));
    wait_until(
        || state.path().join("ready").exists(),
        "child did not install its SIGHUP trap",
    );
    terminal.request_shutdown();
    wait_until(
        || {
            terminal
                .event_loop_handle
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished)
        },
        "event loop did not finish before terminal drop",
    );
    assert!(
        !release.0.exists(),
        "the finished event loop still owns a live gated child"
    );
    let complete = Arc::clone(&terminal.shutdown_complete);
    let (dropped_tx, dropped_rx) = mpsc::channel();
    let caller = std::thread::spawn(move || {
        drop(terminal);
        dropped_tx.send(()).expect("drop observer remains available");
    });
    let dropped_before_release = dropped_rx.recv_timeout(Duration::from_secs(2)).is_ok();
    // Unblock the old implementation before joining or asserting its failure.
    release.release();
    if !dropped_before_release {
        dropped_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("drop caller finishes");
    }
    caller.join().expect("terminal drop caller did not panic");
    assert!(
        dropped_before_release,
        "terminal drop waited for its still-running PTY child"
    );
    wait_until(
        || complete.load(Ordering::Acquire),
        "background PTY cleanup did not complete",
    );
}

#[test]
fn holder_hello_rejects_ring_len_above_max_replay_bytes() {
    use std::os::unix::net::UnixStream;

    use horizon_pty_tap::frames::{self, Frame, Hello};

    let (mut client, mut peer) = UnixStream::pair().expect("socket pair");
    frames::write(
        &mut peer,
        &Frame::Hello(Hello {
            pid: 42,
            start_time: None,
            ring_len: u32::MAX,
        }),
    )
    .expect("write oversized hello");

    let error = super::holder_hello(&mut client).expect_err("oversized ring_len must be rejected");
    assert!(
        error.to_string().contains("above the bound"),
        "expected bound error, got: {error}"
    );
}

#[test]
fn holder_hello_rejects_empty_replay_frame() {
    use std::os::unix::net::UnixStream;

    use horizon_pty_tap::frames::{self, Frame, Hello};

    let (mut client, mut peer) = UnixStream::pair().expect("socket pair");
    frames::write(
        &mut peer,
        &Frame::Hello(Hello {
            pid: 42,
            start_time: None,
            ring_len: 10,
        }),
    )
    .expect("write hello");
    frames::write(&mut peer, &Frame::Replay(Vec::new())).expect("write empty replay");

    let error = super::holder_hello(&mut client).expect_err("empty replay frame must be rejected");
    assert!(
        error.to_string().contains("empty replay"),
        "expected empty replay error, got: {error}"
    );
}

#[test]
fn holder_hello_rejects_overshooting_replay_frame() {
    use std::os::unix::net::UnixStream;

    use horizon_pty_tap::frames::{self, Frame, Hello};

    let (mut client, mut peer) = UnixStream::pair().expect("socket pair");
    frames::write(
        &mut peer,
        &Frame::Hello(Hello {
            pid: 42,
            start_time: None,
            ring_len: 4,
        }),
    )
    .expect("write hello");
    frames::write(&mut peer, &Frame::Replay(b"12345".to_vec())).expect("write overshooting replay");

    let error = super::holder_hello(&mut client).expect_err("overshooting replay must be rejected");
    assert!(
        error.to_string().contains("exceeded the declared"),
        "expected overshoot error, got: {error}"
    );
}

#[test]
fn holder_hello_accepts_bounded_multi_chunk_replay() {
    use std::os::unix::net::UnixStream;

    use horizon_pty_tap::frames::{self, Frame, Hello};

    let (mut client, mut peer) = UnixStream::pair().expect("socket pair");
    frames::write(
        &mut peer,
        &Frame::Hello(Hello {
            pid: 42,
            start_time: Some("linux:99".to_owned()),
            ring_len: 10,
        }),
    )
    .expect("write hello");
    frames::write(&mut peer, &Frame::Replay(b"hello".to_vec())).expect("write first replay");
    frames::write(&mut peer, &Frame::Replay(b"world".to_vec())).expect("write second replay");

    let (hello, replay) = super::holder_hello(&mut client).expect("valid replay accepted");
    assert_eq!(hello.pid, 42);
    assert_eq!(replay, b"helloworld");
}

#[test]
fn holder_hello_reads_buffered_hello_and_replay_after_peer_closes() {
    use std::os::unix::net::UnixStream;

    use horizon_pty_tap::frames::{self, Frame, Hello};

    let (mut client, mut peer) = UnixStream::pair().expect("socket pair");
    frames::write(
        &mut peer,
        &Frame::Hello(Hello {
            pid: 42,
            start_time: None,
            ring_len: 9,
        }),
    )
    .expect("write hello");
    frames::write(&mut peer, &Frame::Replay(b"last text".to_vec())).expect("write replay");
    // Close the peer synchronously before `holder_hello` configures SO_RCVTIMEO.
    // On macOS/BSD, setsockopt(SO_RCVTIMEO) returns EINVAL on a peer-closed
    // AF_UNIX stream even while buffered Hello and Replay bytes remain readable.
    drop(peer);

    let (hello, replay) =
        super::holder_hello(&mut client).expect("buffered hello and replay must still be read after peer closes");
    assert_eq!(hello.pid, 42);
    assert_eq!(replay, b"last text");
}
