//! The holder of a panel, proven with a stand-in program and a plain client.

use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use super::{
    HOLDER_DIR, HolderError, Launch, MAX_SOCKET_PATH, PANEL_HOLDER_ARG, Paths, Placement, holder_command, socket_stem,
    start_with,
};
use crate::HorizonHome;
use horizon_pty_tap::frames::{self, Frame, Hello};

/// The longest time that a test waits for one condition of a holder.
const TEST_BOUND: Duration = Duration::from_secs(10);

/// A home in a folder of a short path. The path of a Unix socket is bounded, and
/// the temp folder of a system is long on a Mac.
fn temp_home() -> (tempfile::TempDir, HorizonHome) {
    let folder = tempfile::Builder::new()
        .prefix("hz-holder")
        .tempdir_in("/tmp")
        .expect("a folder for a home");
    let home = HorizonHome::from_root(folder.path().to_path_buf());
    (folder, home)
}

fn launch(local_id: &str, script: &str) -> Launch {
    Launch {
        local_id: local_id.to_owned(),
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        cwd: None,
        env: std::collections::HashMap::from([("TEST_MARK".to_owned(), "the environment of the holder".to_owned())]),
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
    }
}

/// Waits until `condition` holds, and fails the test when it does not.
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + TEST_BOUND;
    while !condition() {
        assert!(Instant::now() < deadline, "waited for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until no program listens on `socket`, which makes that socket stale.
///
/// A program that a test of this binary forks keeps a copy of a listener of
/// another test until its `exec` closes it, and a socket that answers is not a
/// socket that a killed holder left.
fn wait_until_no_listener(socket: &Path) {
    wait_until("a socket that no program listens on", || {
        matches!(
            UnixStream::connect(socket),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                )
        )
    });
}

/// What the thread of a holder of a test has answered so far, for a message of a
/// failing test.
fn holder_state(result: &Receiver<Result<(), HolderError>>) -> String {
    match result.try_recv() {
        Ok(Ok(())) => "the thread of the holder ended with Ok".to_owned(),
        Ok(Err(error)) => format!("the thread of the holder ended with the error {error:?}"),
        Err(mpsc::TryRecvError::Empty) => "the thread of the holder still runs".to_owned(),
        Err(mpsc::TryRecvError::Disconnected) => "the thread of the holder ended without an answer".to_owned(),
    }
}

/// A holder that serves on a thread of the test.
struct Serving {
    socket: PathBuf,
    result: Receiver<Result<(), HolderError>>,
    thread: thread::JoinHandle<()>,
}

/// The id of a real panel is 36 characters. Its socket path stays under the bound
/// of a socket path in the home of a person on both systems.
#[test]
fn the_socket_of_a_real_panel_id_fits_the_bound_of_a_socket_path() {
    const REAL_ID: &str = "9bc6f6c5-175a-4f16-a55a-1619bb1a93b1";
    let stem = socket_stem(REAL_ID);
    assert_eq!(stem.len(), 32, "{stem}");
    assert!(stem.bytes().all(|byte| byte.is_ascii_hexdigit()), "{stem}");
    assert_ne!(stem, socket_stem("9bc6f6c5-175a-4f16-a55a-1619bb1a93b2"));
    for home in ["/home/example/.horizon", "/Users/example-person/.horizon"] {
        let path = format!("{home}/{HOLDER_DIR}/{stem}.sock");
        assert!(path.len() <= MAX_SOCKET_PATH, "{} bytes: {path}", path.len());
    }
}

impl Serving {
    /// Starts a holder and waits until it answers a hello.
    fn start(home: &HorizonHome, launch: &Launch, ring_limit: usize) -> Self {
        Self::start_counted(home, launch, ring_limit, None)
    }

    /// Starts a holder whose loop counts its turns in `turns`.
    fn start_counted(home: &HorizonHome, launch: &Launch, ring_limit: usize, turns: Option<Arc<AtomicUsize>>) -> Self {
        let socket = Paths::of(home, &launch.local_id)
            .expect("the socket of the holder")
            .socket()
            .to_path_buf();
        let (send, result) = mpsc::channel();
        let (ready_send, ready) = mpsc::channel();
        let owned = home.clone();
        let served = launch.clone();
        let thread = thread::spawn(move || {
            let _ = send.send(super::serve::serve_watched(
                &owned,
                &served,
                ring_limit,
                turns.as_deref(),
                Some(ready_send),
            ));
        });
        let serving = Self { socket, result, thread };
        let deadline = Instant::now() + TEST_BOUND;
        // Wait until the holder's accept loop is running so probe() never
        // connects while open_pty() or start_identity() is still running.
        loop {
            match ready.recv_timeout(Duration::from_millis(5)) {
                Ok(()) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!(
                        "the holder exited before starting its accept loop: {}; socket {} exists: {}",
                        holder_state(&serving.result),
                        serving.socket.display(),
                        serving.socket.exists(),
                    );
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    assert!(
                        Instant::now() < deadline,
                        "the holder did not become ready within {TEST_BOUND:?}: {}; socket {} exists: {}",
                        holder_state(&serving.result),
                        serving.socket.display(),
                        serving.socket.exists(),
                    );
                }
            }
        }
        loop {
            let unanswered = match super::probe(home, &launch.local_id) {
                Ok(Some(_)) => return serving,
                Ok(None) => "the probe found no listener on the socket".to_owned(),
                Err(error) => format!("the probe answered the error {error:?}"),
            };
            assert!(
                Instant::now() < deadline,
                "the holder did not answer a hello within {TEST_BOUND:?}: {unanswered}; {}; socket {} exists: {}",
                holder_state(&serving.result),
                serving.socket.display(),
                serving.socket.exists(),
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for the holder to end, and fails the test when it ended with a problem.
    fn ended(self) {
        let result = self.result.recv_timeout(TEST_BOUND).expect("the holder ended");
        self.thread.join().expect("the thread of the holder");
        assert!(result.is_ok(), "the holder ended with {result:?}");
    }
}

/// A plain client of a holder.
struct Client {
    stream: UnixStream,
}

impl Client {
    fn attach(socket: &Path) -> Self {
        let stream = super::connect_with_read_timeout(socket, TEST_BOUND).expect("the socket of the holder");
        Self { stream }
    }

    fn next(&mut self) -> Frame {
        frames::read_one(&mut self.stream).expect("a frame of the holder")
    }

    /// The next frame, or nothing when the holder closed this link.
    fn next_if_any(&mut self) -> Option<Frame> {
        frames::read_one(&mut self.stream).ok()
    }

    fn send(&mut self, frame: &Frame) {
        frames::write(&mut self.stream, frame).expect("the write of a frame");
    }

    /// Reads output until it holds `wanted`, and answers everything it read.
    fn text_until(&mut self, wanted: &str) -> String {
        let mut seen = String::new();
        let deadline = Instant::now() + TEST_BOUND;
        while !seen.contains(wanted) {
            assert!(Instant::now() < deadline, "waited for {wanted:?}, read {seen:?}");
            match self.next() {
                Frame::Output(bytes) | Frame::Replay(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                other => panic!("the holder sent {other:?} while the test waited for {wanted:?}"),
            }
        }
        seen
    }
}

/// Attaches, and retries while the holder serves another client or closes a link
/// that arrived while its loop was behind.
fn attach_when_free(socket: &Path) -> (Client, Hello) {
    let deadline = Instant::now() + TEST_BOUND;
    loop {
        let mut client = Client::attach(socket);
        match client.next_if_any() {
            Some(Frame::Hello(hello)) => return (client, hello),
            Some(Frame::Refusal) | None => {}
            Some(other) => panic!("the holder answered {other:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "the holder frees its socket for the next client"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Reads the frames of a program until its exit frame, and answers its status.
///
/// A terminal gives its output in the chunks of the reads of it, so no test may
/// name the frame that holds the last bytes of a program.
fn exit_of_the_program(client: &mut Client) -> Option<i32> {
    let deadline = Instant::now() + TEST_BOUND;
    loop {
        assert!(Instant::now() < deadline, "waited for the exit frame of the program");
        match client.next() {
            Frame::Output(_) | Frame::Replay(_) => {}
            Frame::Exit(code) => return code,
            other => panic!("the holder sent {other:?} before the exit frame"),
        }
    }
}

/// Ends the holder of a test through its own `Close` frame.
fn close(client: &mut Client, serving: Serving) {
    client.send(&Frame::Close);
    serving.ended();
}

#[test]
fn the_hello_names_the_pid_of_a_live_program() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(&home, &launch("hello", "exec sleep 60"), 1024);
    let (mut client, hello) = attach_when_free(&serving.socket);

    assert_ne!(hello.pid, std::process::id(), "the program is no thread of the test");
    assert!(crate::process::is_alive(hello.pid), "the hello names a live program");
    assert!(
        hello.start_time.is_some(),
        "the hello names the start time of the program"
    );
    assert_eq!(hello.ring_len, 0, "a program that printed nothing holds no replay");

    close(&mut client, serving);
}

#[test]
fn the_output_of_the_program_reaches_the_client() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch("output", "printf 'hello from the program\\n'; exec cat"),
        1024,
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);

    let seen = client.text_until("hello from the program");
    assert!(seen.contains("hello from the program"), "{seen:?}");
    close(&mut client, serving);
}

#[test]
fn the_input_of_the_client_reaches_the_program() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch("input", "read line; printf 'read %s\\n' \"$line\""),
        1024,
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);

    client.send(&Frame::Input(b"ping\n".to_vec()));
    let seen = client.text_until("read ping");
    assert!(
        seen.contains("read ping"),
        "the program read the bytes of the client: {seen:?}"
    );
    assert_eq!(
        exit_of_the_program(&mut client),
        Some(0),
        "the program of the read ended"
    );
    drop(client);
    serving.ended();
}

#[test]
fn a_resize_reaches_the_program() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(&home, &launch("resize", "read line; stty size; exec cat"), 1024);
    let (mut client, _hello) = attach_when_free(&serving.socket);

    client.send(&Frame::Resize {
        rows: 40,
        cols: 100,
        cell_width: 9,
        cell_height: 18,
    });
    client.send(&Frame::Input(b"go\n".to_vec()));
    let seen = client.text_until("40 100");
    assert!(seen.contains("40 100"), "the program read the new size: {seen:?}");
    close(&mut client, serving);
}

#[test]
fn the_program_and_its_text_survive_a_detach() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch("detach", "printf 'first\\n'; sleep 1; printf 'second\\n'; exec cat"),
        1024,
    );
    let (mut client, hello) = attach_when_free(&serving.socket);
    client.text_until("first");
    drop(client);

    let (mut client, again) = attach_when_free(&serving.socket);
    assert_eq!(again.pid, hello.pid, "the detached client finds the same program");
    let seen = client.text_until("second");
    assert!(
        seen.contains("first"),
        "the replay holds the text from before the attach: {seen:?}"
    );
    assert!(
        seen.contains("second"),
        "the client reads the text of the detach: {seen:?}"
    );
    close(&mut client, serving);
}

#[test]
fn a_second_client_while_one_is_attached_gets_the_refusal() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch("refusal", "read line; printf 'read %s\\n' \"$line\""),
        1024,
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);

    let mut second = Client::attach(&serving.socket);
    assert_eq!(second.next(), Frame::Refusal, "one client at a time");

    client.send(&Frame::Input(b"still mine\n".to_vec()));
    let seen = client.text_until("read still mine");
    assert!(
        seen.contains("read still mine"),
        "the attached client keeps the program: {seen:?}"
    );
    assert_eq!(
        exit_of_the_program(&mut client),
        Some(0),
        "the program of the read ended"
    );
    drop(client);
    serving.ended();
}

#[test]
fn a_close_ends_the_program_and_removes_the_socket() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(&home, &launch("close", "exec sleep 120"), 1024);
    let (mut client, hello) = attach_when_free(&serving.socket);
    let socket = serving.socket.clone();

    close(&mut client, serving);
    wait_until("the end of the program", || !crate::process::is_alive(hello.pid));
    assert!(!socket.exists(), "the end of the holder removes its socket");
}

#[test]
fn the_status_of_a_program_that_ended_reaches_the_client() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(&home, &launch("status", "read line; exit 3"), 1024);
    let (mut client, hello) = attach_when_free(&serving.socket);

    client.send(&Frame::Input(b"end\n".to_vec()));
    assert_eq!(
        exit_of_the_program(&mut client),
        Some(3),
        "the client reads the status of the program"
    );
    assert!(!crate::process::is_alive(hello.pid), "the program ended");

    drop(client);
    let socket = serving.socket.clone();
    serving.ended();
    assert!(!socket.exists(), "the end of the holder removes its socket");
}

#[test]
fn a_program_whose_grandchild_keeps_the_terminal_open_still_sends_its_exit_frame() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch(
            "grandchild",
            "read line; sleep 30 & printf 'grandchild=%s\\n' \"$!\"; exit 0",
        ),
        1024,
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);
    let sent = Instant::now();
    client.send(&Frame::Input(b"go\n".to_vec()));

    let mut seen = String::new();
    let deadline = Instant::now() + TEST_BOUND;
    let status = loop {
        assert!(
            Instant::now() < deadline,
            "waited for exit frame while grandchild held PTY open; read {seen:?}"
        );
        match client.next() {
            Frame::Output(bytes) | Frame::Replay(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            Frame::Exit(code) => break code,
            other => panic!("the holder sent {other:?} before the exit frame"),
        }
    };
    assert_eq!(status, Some(0), "direct child exit status reaches the client");
    assert!(
        sent.elapsed() < Duration::from_secs(2),
        "exit frame arrived promptly instead of waiting for grandchild: {:?}",
        sent.elapsed()
    );
    let grandchild_pid: i32 = seen
        .lines()
        .find_map(|line| line.trim().strip_prefix("grandchild="))
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("expected grandchild pid in output: {seen:?}"));

    drop(client);
    serving.ended();

    if let Some(pid) = rustix::process::Pid::from_raw(grandchild_pid) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

#[test]
fn a_detached_program_whose_grandchild_keeps_the_terminal_open_keeps_its_exit_status() {
    let (_folder, home) = temp_home();
    let asked = launch(
        "grandchild-detached",
        "sleep 30 & printf 'grandchild=%s\\n' \"$!\"; exit 0",
    );
    let socket = Paths::of(&home, &asked.local_id)
        .expect("the socket of the holder")
        .socket()
        .to_path_buf();
    let (send, result) = mpsc::channel();
    let (ready_send, ready) = mpsc::channel();
    let owned = home.clone();
    let thread = thread::spawn(move || {
        let _ = send.send(super::serve::serve_watched(
            &owned,
            &asked,
            1024,
            None,
            Some(ready_send),
        ));
    });
    ready
        .recv_timeout(TEST_BOUND)
        .expect("the detached holder started its accept loop");
    let serving = Serving { socket, result, thread };

    // Wait past EXIT_DRAIN_BOUND (250 ms) with no client attached so the holder
    // records the direct child's exit and starts its 1-hour status timer while
    // the grandchild still holds the PTY slave open.
    thread::sleep(Duration::from_millis(400));

    let (mut client, _hello) = attach_when_free(&serving.socket);
    let attached = Instant::now();
    let mut seen = String::new();
    let deadline = Instant::now() + TEST_BOUND;
    let status = loop {
        assert!(
            Instant::now() < deadline,
            "waited for kept exit status after attach; read {seen:?}"
        );
        match client.next() {
            Frame::Output(bytes) | Frame::Replay(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            Frame::Exit(code) => break code,
            other => panic!("the holder sent {other:?} before the exit frame"),
        }
    };
    assert_eq!(status, Some(0), "detached holder kept direct child exit status");
    assert!(
        attached.elapsed() < Duration::from_secs(2),
        "kept exit status arrived promptly on attach: {:?}",
        attached.elapsed()
    );
    let grandchild_pid: i32 = seen
        .lines()
        .find_map(|line| line.trim().strip_prefix("grandchild="))
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(|| panic!("expected grandchild pid in replay: {seen:?}"));

    drop(client);
    serving.ended();

    if let Some(pid) = rustix::process::Pid::from_raw(grandchild_pid) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

#[test]
fn the_ring_holds_only_its_newest_bytes() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch(
            "ring",
            "printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'; printf 'zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz'; exec cat",
        ),
        32,
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);
    client.text_until("zzzz");
    drop(client);

    let (mut client, hello) = attach_when_free(&serving.socket);
    assert_eq!(hello.ring_len, 32, "the ring keeps its bound and no more");
    let Frame::Replay(replay) = client.next() else {
        panic!("the new client reads the ring first");
    };
    assert_eq!(replay.len(), 32, "the replay holds the bound of the ring");
    assert!(
        replay.starts_with(b"zz"),
        "the replay holds the newest bytes: {replay:?}"
    );
    assert!(
        !replay.contains(&b'a'),
        "the replay dropped the bytes above its bound: {replay:?}"
    );
    close(&mut client, serving);
}

#[test]
fn the_socket_and_its_folder_are_private() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(&home, &launch("private", "exec sleep 60"), 1024);
    let (mut client, _hello) = attach_when_free(&serving.socket);

    let socket = std::fs::metadata(&serving.socket).expect("the socket");
    assert_eq!(
        socket.permissions().mode() & 0o777,
        0o600,
        "the socket is the owner's alone"
    );
    let holders = std::fs::metadata(serving.socket.parent().expect("the folder of the sockets")).expect("the folder");
    assert_eq!(
        holders.permissions().mode() & 0o777,
        0o700,
        "the folder is the owner's alone"
    );
    close(&mut client, serving);
}

#[test]
fn a_stale_socket_is_replaced_and_a_live_one_is_not() {
    let (_folder, home) = temp_home();
    let dead = launch("stale", "read line; printf 'read %s\\n' \"$line\"");
    let paths = Paths::of(&home, &dead.local_id).expect("the socket");
    std::fs::create_dir_all(paths.socket().parent().expect("the folder")).expect("the folder");
    std::fs::set_permissions(
        paths.socket().parent().expect("the folder"),
        std::fs::Permissions::from_mode(0o700),
    )
    .expect("a private folder");
    drop(UnixListener::bind(paths.socket()).expect("a socket that a killed holder left"));
    wait_until_no_listener(paths.socket());

    let serving = Serving::start(&home, &dead, 1024);
    let (mut client, _hello) = attach_when_free(&serving.socket);
    let live = super::serve::serve(&home, &dead, 1024);
    assert!(
        matches!(live, Err(HolderError::AlreadyServing(_))),
        "a socket that answers is not replaced"
    );
    client.send(&Frame::Input(b"alive\n".to_vec()));
    client.text_until("read alive");
    assert_eq!(
        exit_of_the_program(&mut client),
        Some(0),
        "the program of the read ended"
    );
    drop(client);
    serving.ended();
}

#[test]
fn a_client_that_breaks_the_protocol_leaves_the_program_running() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch(
            "broken",
            "while IFS= read -r line; do printf 'read %s\\n' \"$line\"; done",
        ),
        1024,
    );
    let (mut client, hello) = attach_when_free(&serving.socket);
    client.send(&Frame::Input(b"kept\n".to_vec()));
    client.text_until("read kept");
    drop(client);

    let (mut broken, again) = attach_when_free(&serving.socket);
    assert_eq!(again.pid, hello.pid, "the detached client finds the same program");
    broken.stream.write_all(&[0xEE, 0, 0, 0, 0]).expect("bytes of no frame");
    drop(broken);

    let (mut broken, again) = attach_when_free(&serving.socket);
    assert_eq!(
        again.pid, hello.pid,
        "the program outlives a client that broke the protocol"
    );
    broken
        .stream
        .write_all(&[1, 0x00, 0x10, 0x00, 0x01])
        .expect("a frame above the bound");
    drop(broken);

    let (mut client, again) = attach_when_free(&serving.socket);
    assert_eq!(again.pid, hello.pid, "the program outlives a frame above the bound");
    assert!(crate::process::is_alive(hello.pid), "the program still runs");
    client.send(&Frame::Input(b"ends\n".to_vec()));
    client.text_until("read ends");
    close(&mut client, serving);
}

#[test]
fn the_launch_document_is_no_argument_of_the_holder() {
    let program = crate::util::stand_in_program();
    let command = holder_command(Path::new(program), Placement::Inherited, "document");
    let arguments: Vec<_> = command.get_args().collect();
    assert_eq!(
        arguments,
        [PANEL_HOLDER_ARG],
        "the command names the mode and nothing else"
    );
    assert_eq!(command.get_program(), program);
}

#[test]
fn a_start_writes_the_launch_document_to_the_standard_input() {
    let (folder, home) = temp_home();
    let copy = folder.path().join("document.json");
    let stand_in = crate::util::stand_in_program_in(
        folder.path(),
        "holder-stand-in",
        &format!("cat > '{}'\n", copy.display()),
    )
    .expect("a stand-in program");
    let asked = launch("document", "printf 'never'");

    let started = start_with(&stand_in, Placement::Inherited, &home, &asked);
    assert!(
        matches!(started, Err(HolderError::StartExited(Some(0)))),
        "the stand-in ends without answering: {started:?}"
    );
    let document: Launch = serde_json::from_slice(&std::fs::read(&copy).expect("the document of the start"))
        .expect("the launch document of the holder");
    assert_eq!(
        document, asked,
        "the holder reads its whole launch on its standard input"
    );
    assert_eq!(document.env["TEST_MARK"], "the environment of the holder");
}

#[test]
fn a_probe_finds_no_holder_where_no_socket_answers() {
    let (_folder, home) = temp_home();
    assert_eq!(
        super::probe(&home, "nothing").expect("no socket"),
        None,
        "no socket is no holder"
    );

    let paths = Paths::of(&home, "stale").expect("the socket");
    std::fs::create_dir_all(paths.socket().parent().expect("the folder")).expect("the folder");
    drop(UnixListener::bind(paths.socket()).expect("a socket that nobody listens on"));
    wait_until_no_listener(paths.socket());
    assert_eq!(
        super::probe(&home, "stale").expect("a stale socket"),
        None,
        "a socket that nobody listens on is no holder"
    );

    // The name of a socket has one length, so only a deep home passes the bound.
    let deep = HorizonHome::from_root(home.root().join("x".repeat(200)));
    assert!(
        matches!(Paths::of(&deep, "x"), Err(HolderError::PathTooLong(_))),
        "a socket path above the bound is refused, not cut"
    );
}

#[test]
fn the_folder_of_the_sockets_is_made_private() {
    let (_folder, home) = temp_home();
    let paths = Paths::of(&home, "private-folder").expect("the socket");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(paths.socket().parent().expect("the folder"))
        .expect("a folder that is open to other users");
    paths.prepare().expect("a private folder");
    let mode = std::fs::metadata(paths.socket().parent().expect("the folder"))
        .expect("the folder")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700, "a folder that existed is made private");
}

#[test]
fn an_attached_holder_with_nothing_to_do_makes_no_turn() {
    let (_folder, home) = temp_home();
    let turns = Arc::new(AtomicUsize::new(0));
    let serving = Serving::start_counted(&home, &launch("idle", "exec sleep 60"), 1024, Some(Arc::clone(&turns)));
    let (mut client, _hello) = attach_when_free(&serving.socket);

    let before = turns.load(Ordering::Relaxed);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        turns.load(Ordering::Relaxed),
        before,
        "an attached holder with nothing to do makes no turn of its loop"
    );

    close(&mut client, serving);
}

#[test]
fn an_idle_holder_makes_no_turn_on_an_unrelated_child_exit() {
    let (_folder, home) = temp_home();
    let turns = Arc::new(AtomicUsize::new(0));
    let serving = Serving::start_counted(
        &home,
        &launch("idle-sigchld", "exec sleep 60"),
        1024,
        Some(Arc::clone(&turns)),
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);

    let before = turns.load(Ordering::Relaxed);
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .status()
        .expect("unrelated child runs");
    assert!(status.success(), "unrelated child exited cleanly");
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        turns.load(Ordering::Relaxed),
        before,
        "an unrelated SIGCHLD causes zero turns of an idle holder"
    );

    close(&mut client, serving);
}

#[test]
fn a_client_that_reads_nothing_is_detached_and_the_program_still_answers() {
    let (_folder, home) = temp_home();
    // The program writes more than a socket holds, and it reads nothing.
    let serving = Serving::start(&home, &launch("slow-client", "exec yes"), 4096);
    let (silent, hello) = attach_when_free(&serving.socket);
    // This client reads the hello and nothing more, so the holder waits for it.

    wait_until("the holder detaches a client that reads nothing", || {
        matches!(super::probe(&home, "slow-client"), Ok(Some(_)))
    });
    let (mut client, again) = attach_when_free(&serving.socket);
    assert_eq!(
        again.pid, hello.pid,
        "the program outlives the client that reads nothing"
    );

    client.send(&Frame::Close);
    let deadline = Instant::now() + TEST_BOUND;
    while Instant::now() < deadline && frames::read_one(&mut client.stream).is_ok() {}
    serving.ended();
    drop(silent);
}

#[test]
fn the_exit_frame_is_the_last_frame_and_no_output_is_lost_before_it() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch(
            "exit-last",
            "i=0; while [ $i -lt 3000 ]; do printf 'a line of the program\\n'; i=$((i+1)); done; \
             printf 'before the end\\n'; sleep 1; exit 4",
        ),
        1024,
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);

    let mut seen = String::new();
    let status = loop {
        match client.next() {
            Frame::Output(bytes) | Frame::Replay(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            Frame::Exit(code) => break code,
            other => panic!("the holder sent {other:?} before the exit frame"),
        }
    };
    assert_eq!(status, Some(4), "the exit frame carries the status of the program");
    assert!(
        seen.contains("before the end"),
        "every part of the output precedes the exit frame: {seen:?}"
    );
    client
        .stream
        .set_read_timeout(Some(Duration::from_millis(250)))
        .expect("a read bound");
    match frames::read_one(&mut client.stream) {
        Err(frames::FrameError::Io(error)) => assert!(
            matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut),
            "no frame follows the exit frame: {error}"
        ),
        other => panic!("the holder sent {other:?} after the exit frame"),
    }

    drop(client);
    serving.ended();
}

#[test]
fn a_program_that_reads_no_input_still_writes_to_its_client() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(
        &home,
        &launch("no-input", "sleep 2; printf 'after the input\\n'; exec sleep 60"),
        1024,
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);

    // More input than the terminal of a program holds, and this program reads
    // none of it, so a holder that wrote the input in its own loop would wait.
    for _ in 0..4 {
        client.send(&Frame::Input(vec![b'x'; 64 * 1024]));
    }
    let seen = client.text_until("after the input");
    assert!(
        seen.contains("after the input"),
        "the output reaches the client while the input waits: {seen:?}"
    );

    close(&mut client, serving);
}

// The terminal of a panel that attaches to a holder.
#[cfg(test)]
mod attach;
// The end of a holder whose program wrote much.
#[cfg(test)]
mod end;

/// A holder whose panel is on no board of this home is closed, so no agent runs
/// with nobody seeing it.
#[test]
fn a_holder_of_no_panel_of_the_board_is_closed_at_start() {
    let (_folder, home) = temp_home();
    let serving = Serving::start(&home, &launch("unshown-panel", "exec cat"), 1024);
    let shown = std::collections::BTreeSet::from(["another-panel".to_owned()]);
    assert_eq!(
        super::close_unshown(&home, &shown)
            .expect("the holders of the home")
            .ended,
        1,
        "the start ended the program of the panel that no board shows"
    );
    serving.ended();

    let shown = std::collections::BTreeSet::from(["unshown-panel".to_owned()]);
    let serving = Serving::start(&home, &launch("unshown-panel", "exec cat"), 1024);
    assert_eq!(
        super::close_unshown(&home, &shown)
            .expect("the holders of the home")
            .ended,
        0,
        "a holder whose panel is on the board keeps its program"
    );
    let (mut client, _hello) = attach_when_free(&serving.socket);
    close(&mut client, serving);
}

/// A socket that no process listens on is what a killed holder left, and the start
/// removes it.
#[test]
fn a_socket_that_nobody_listens_on_is_removed_at_start() {
    let (_folder, home) = temp_home();
    let asked = launch("stale-socket", "exec cat");
    let socket = Paths::of(&home, &asked.local_id).expect("the socket of the holder");
    socket.prepare().expect("the folder of the sockets");
    let listener = socket.bind().expect("the socket of a holder of a test");
    drop(listener);
    wait_until_no_listener(socket.socket());

    let shown = std::collections::BTreeSet::new();
    assert_eq!(
        super::close_unshown(&home, &shown)
            .expect("the holders of the home")
            .ended,
        0,
        "a socket that nobody listens on ends no program"
    );
    assert!(!socket.socket().exists(), "the start removed the stale socket");
}

/// On macOS/BSD, `setsockopt(SO_RCVTIMEO)` returns `EINVAL` once the peer
/// closes an `AF_UNIX` stream. Connecting with the timeout pre-configured and
/// applying it through `apply_read_timeout` preserves buffered frames even when
/// the holder closes synchronously before the client reads.
#[test]
fn connect_with_read_timeout_reads_buffered_refusal_after_peer_closes() {
    let (_folder, home) = temp_home();
    let paths = Paths::of(&home, "refusal-peer-closed").expect("the socket of the holder");
    paths.prepare().expect("the folder of the sockets");
    let listener = paths.bind().expect("bind listener");
    let (closed_tx, closed_rx) = mpsc::channel();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept client");
        frames::write(&mut stream, &Frame::Refusal).expect("write refusal");
        drop(stream);
        drop(listener);
        closed_tx.send(()).expect("signal peer closed");
    });

    let mut stream =
        super::connect_with_read_timeout(paths.socket(), super::READ_BOUND).expect("connect with read timeout");
    closed_rx
        .recv_timeout(TEST_BOUND)
        .expect("peer closed before client read");
    assert_eq!(
        stream.read_timeout().expect("read_timeout stays readable"),
        Some(super::READ_BOUND)
    );
    super::apply_read_timeout(&stream, super::READ_BOUND).expect("apply_read_timeout succeeds on peer-closed socket");
    assert_eq!(
        frames::read_one(&mut stream).expect("buffered refusal must still be read after peer closes"),
        Frame::Refusal
    );
    server.join().expect("server thread");
}
