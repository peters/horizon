//! The decision of a holder, proven against a holder that serves on a thread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant};

use crate::agent_work::{WORK_KIND_ENV, WORK_OWNER_ENV, WorkStore};
use crate::panel_holder::{self, HolderError, Launch};
use crate::ssh::SshConnection;
use crate::terminal::Terminal;
use crate::{
    Board, HorizonHome, Panel, PanelId, PanelKind, PanelOptions, PanelResume, WorkspaceId, prepare_panel_restart,
    prepare_panel_start,
};

use super::super::start::StartRequest;
use super::super::terminal::{apply_panel_start, waiting_terminal_panel};
use super::{CLEAR_BOUND, repaint_pause, restore_launch_env, started_within};

/// The marker that the stand-in program of these tests prints.
const MARKER: &str = "held marker";

/// The longest time that a test waits for one condition of a panel.
const TEST_BOUND: Duration = Duration::from_secs(30);

/// A home in a folder of a short path, because the path of a socket is bounded.
fn temp_home() -> (tempfile::TempDir, HorizonHome) {
    let folder = tempfile::Builder::new()
        .prefix("hz-hold")
        .tempdir_in("/tmp")
        .expect("a folder for a home");
    let home = HorizonHome::from_root(folder.path().to_path_buf());
    (folder, home)
}

/// Only Pi with a full ring lost rows that it can draw again. The other agents keep
/// the attach without a wait.
#[test]
fn only_pi_with_a_full_ring_waits_for_a_repaint() {
    let full = vec![b' '; horizon_pty_tap::frames::MAX_REPLAY_BYTES];

    assert_eq!(repaint_pause(PanelKind::Pi, &full), panel_holder::REPAINT_PAUSE);
    assert_eq!(repaint_pause(PanelKind::Pi, &full[1..]), Duration::ZERO);
    for kind in [PanelKind::Claude, PanelKind::Codex, PanelKind::Agy] {
        assert_eq!(repaint_pause(kind, &full), Duration::ZERO, "{kind:?}");
    }
}

/// The options of the panel of a test: a stand-in program that prints a marker.
fn panel_options(kind: PanelKind, local_id: &str, is_restore: bool) -> PanelOptions {
    PanelOptions {
        kind,
        local_id: Some(local_id.to_owned()),
        is_restore,
        command: Some("/bin/sh".to_owned()),
        args: vec!["-c".to_owned(), format!("printf '{MARKER}\\n'; exec cat")],
        cwd: Some(PathBuf::from("/tmp")),
        resume: PanelResume::Fresh,
        cols: 400,
        ..PanelOptions::default()
    }
}

/// The launch of the stand-in program of a test, for a holder that it serves.
fn stand_in(local_id: &str) -> Launch {
    Launch {
        local_id: local_id.to_owned(),
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), format!("printf '{MARKER}\\n'; exec cat")],
        cwd: Some(PathBuf::from("/tmp")),
        env: HashMap::new(),
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 17,
    }
}

/// Starts a panel through the async start pipeline and attaches the result.
fn start_panel(home: &HorizonHome, opts: PanelOptions, local_id: &str, keep: bool) -> Panel {
    let id = PanelId(1);
    let mut request = StartRequest::from_options(id, local_id.to_owned(), &opts);
    request.home = home.clone();
    request.keep_agents_through_restart = keep;
    let cancel = AtomicBool::new(false);
    let start = prepare_panel_start(request, &cancel);
    assert!(start.error().is_none(), "panel start error: {:?}", start.error());
    let mut panel = waiting_terminal_panel(id, WorkspaceId(1), local_id.to_owned(), opts);
    assert!(apply_panel_start(&mut panel, start));
    panel
}

/// Creates a board with one held agent panel started via the async start path.
fn board_with_a_held_panel(home: &HorizonHome, local_id: &str, keep: bool) -> (Board, PanelId) {
    let mut board = Board::new();
    let workspace = board.create_workspace("held");
    let id = board
        .create_panel_waiting(panel_options(PanelKind::Codex, local_id, false), workspace)
        .expect("waiting panel");
    let mut request = board.take_pending_starts().remove(0);
    request.home = home.clone();
    request.keep_agents_through_restart = keep;
    let cancel = AtomicBool::new(false);
    let start = prepare_panel_start(request, &cancel);
    assert!(start.error().is_none(), "panel start error: {:?}", start.error());
    assert!(board.apply_panel_start(id, start));
    (board, id)
}

/// Waits until the grid of `panel` holds `wanted`, and answers its text.
fn wait_for_text(panel: &mut Panel, wanted: &str) -> String {
    let deadline = Instant::now() + TEST_BOUND;
    loop {
        let text = match panel.terminal_mut() {
            Some(terminal) => {
                terminal.process_events();
                terminal.try_last_lines_text(40).unwrap_or_default()
            }
            None => String::new(),
        };
        if text.contains(wanted) {
            return text;
        }
        assert!(Instant::now() < deadline, "waited for {wanted:?}, read {text:?}");
        thread::sleep(Duration::from_millis(5));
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

/// The pid of the program that the terminal of `panel` shows.
fn pid_of(panel: &Panel) -> u32 {
    panel
        .terminal()
        .and_then(Terminal::child_pid)
        .expect("the pid of the program of a panel")
}

/// Whether process `pid` is still running (and not a zombie on Linux).
#[cfg(target_os = "linux")]
fn runs(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next());
    state.is_some_and(|state| state != "Z")
}

#[cfg(not(target_os = "linux"))]
fn runs(pid: u32) -> bool {
    i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .is_some_and(|pid| rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH))
}

#[test]
fn a_panel_of_a_computer_that_keeps_no_agents_starts_no_holder() {
    let (_folder, home) = temp_home();
    let mut panel = start_panel(
        &home,
        panel_options(PanelKind::Codex, "off-panel", false),
        "off-panel",
        false,
    );

    assert!(
        matches!(panel_holder::probe(&home, "off-panel"), Ok(None)),
        "no holder socket is created when keep_agents_through_restart is off"
    );
    let _ = wait_for_text(&mut panel, MARKER);
    if let Some(terminal) = panel.terminal_mut() {
        terminal.end_program("off-panel");
    }
}

#[test]
fn non_local_agent_and_shell_panels_start_no_holder() {
    let (_folder, home) = temp_home();

    for (kind, local_id, ssh, machine) in [
        (PanelKind::Shell, "shell-panel", None, None),
        (PanelKind::Command, "cmd-panel", None, None),
        (
            PanelKind::Codex,
            "ssh-agent-panel",
            Some(SshConnection {
                host: "example.com".to_owned(),
                user: Some("user".to_owned()),
                ..SshConnection::default()
            }),
            None,
        ),
        (PanelKind::Codex, "machine-agent-panel", None, Some("box-1".to_owned())),
    ] {
        let mut opts = panel_options(kind, local_id, false);
        opts.ssh_connection = ssh;
        opts.machine = machine;
        let mut panel = start_panel(&home, opts, local_id, true);
        assert!(
            matches!(panel_holder::probe(&home, local_id), Ok(None)),
            "{local_id} must not start a holder"
        );
        if let Some(terminal) = panel.terminal_mut() {
            terminal.end_program(local_id);
        }
    }
}

#[test]
fn a_local_agent_panel_starts_a_holder_and_reattaches_with_the_same_pid() {
    let (_folder, home) = temp_home();
    let mut first = start_panel(
        &home,
        panel_options(PanelKind::Codex, "kept-reattach", false),
        "kept-reattach",
        true,
    );
    let first_pid = pid_of(&first);
    let _ = wait_for_text(&mut first, MARKER);
    assert!(
        matches!(panel_holder::probe(&home, "kept-reattach"), Err(HolderError::Busy)),
        "the first panel holds the link to the holder"
    );

    // Dropping the panel detaches cleanly without closing the holder.
    drop(first);
    wait_until(
        "the holder to accept a new client after detach",
        || matches!(panel_holder::probe(&home, "kept-reattach"), Ok(Some(hello)) if hello.pid == first_pid),
    );
    assert!(runs(first_pid), "the held program stays alive after detach");

    // Restoring the panel reattaches to the same holder and keeps the same PID.
    let mut restored = start_panel(
        &home,
        panel_options(PanelKind::Codex, "kept-reattach", true),
        "kept-reattach",
        true,
    );
    assert_eq!(
        pid_of(&restored),
        first_pid,
        "restored panel reattaches to the same held program"
    );
    let _ = wait_for_text(&mut restored, MARKER);

    if let Some(terminal) = restored.terminal_mut() {
        terminal.close_holder();
    }
    wait_until("the holder to exit after explicit close", || {
        matches!(panel_holder::probe(&home, "kept-reattach"), Ok(None))
    });
}

/// The program of a holder prints the launch owner that it got from the Horizon before. So its clears keep the rows in
/// view only when the Horizon that attaches finds that owner again.
#[test]
fn a_reattached_claude_code_panel_keeps_the_rows_of_each_clear() {
    let (_folder, home) = temp_home();
    let mut kept = stand_in("kept-clear");
    kept.env = HashMap::from([(WORK_OWNER_ENV.to_owned(), "first-launch".to_owned())]);
    kept.args[1] = format!(
        "clear() {{ printf '\\033]2;HORIZON_CLEAR:%s\\007\\033[H\\033[J' \"${WORK_OWNER_ENV}\"; }}; \
         echo one; clear; echo two; read line; clear; echo three; exec cat"
    );
    panel_holder::serve_on_a_thread(&home, &kept).expect("the holder of a program from before");
    WorkStore::new(home.root())
        .register_owner("kept-clear", PanelKind::Claude, "first-launch", None, home.root())
        .expect("the launch of the program");

    let options = panel_options(PanelKind::Claude, "kept-clear", true);
    let mut restored = start_panel(&home, options, "kept-clear", true);
    let rows = |panel: &Panel| {
        let (mut rows, _) = panel.terminal().expect("a terminal").full_text_lines(100);
        rows.retain(|row| !row.is_empty());
        rows
    };

    let _ = wait_for_text(&mut restored, "two");
    assert_eq!(rows(&restored), ["one", "Conversation cleared", "two"], "saved output");

    if let Some(terminal) = restored.terminal() {
        terminal.sync_handle().write_input(b"go\n");
    }
    let _ = wait_for_text(&mut restored, "three");
    assert_eq!(
        rows(&restored)[2..],
        ["two", "go", "Conversation cleared", "three"],
        "live output"
    );

    if let Some(terminal) = restored.terminal_mut() {
        terminal.close_holder();
    }
}

#[test]
fn only_a_reattached_claude_code_panel_gets_the_launch_of_its_program() {
    let (_folder, home) = temp_home();
    let store = WorkStore::new(home.root());
    for (panel, kind) in [("claude", PanelKind::Claude), ("codex", PanelKind::Codex)] {
        store
            .register_owner(panel, kind, "0f-owner", None, home.root())
            .expect("a launch");
    }
    let launch_of = |panel| {
        let mut env = HashMap::new();
        restore_launch_env(&home, panel, &mut env);
        env
    };

    let owner = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    assert_eq!(
        launch_of("claude"),
        HashMap::from([owner(WORK_KIND_ENV, "claude"), owner(WORK_OWNER_ENV, "0f-owner")])
    );
    assert_eq!(launch_of("codex"), HashMap::new());
    assert_eq!(launch_of("no-record"), HashMap::new());
}

#[test]
fn closing_a_panel_ends_its_holder_and_program() {
    let (_folder, home) = temp_home();
    let (mut board, id) = board_with_a_held_panel(&home, "closed-panel", true);
    let pid = pid_of(board.panel(id).expect("panel"));

    board.close_panel(id);
    wait_until("the holder of the closed panel to go", || {
        matches!(panel_holder::probe(&home, "closed-panel"), Ok(None))
    });
    wait_until("the program of the closed panel to end", || !runs(pid));
}

#[test]
fn closing_a_workspace_ends_the_holders_of_its_panels() {
    let (_folder, home) = temp_home();
    let (mut board, id) = board_with_a_held_panel(&home, "closed-workspace", true);
    let workspace = board.panel(id).expect("panel").workspace_id;
    let pid = pid_of(board.panel(id).expect("panel"));

    board.close_panels_in_workspace(workspace);
    wait_until("the holder of the closed workspace to go", || {
        matches!(panel_holder::probe(&home, "closed-workspace"), Ok(None))
    });
    wait_until("the program of the closed workspace to end", || !runs(pid));
}

#[test]
fn a_restart_of_the_panel_starts_a_new_holder_with_another_program() {
    let (_folder, home) = temp_home();
    let (mut board, id) = board_with_a_held_panel(&home, "restarted-panel", true);
    let before = pid_of(board.panel(id).expect("panel"));

    let mut request = board
        .begin_panel_restart_presynced(id)
        .expect("begin restart")
        .expect("restart request");
    request.home = home.clone();
    request.keep_agents_through_restart = true;
    let cancel = AtomicBool::new(false);
    let restart = prepare_panel_restart(request, &cancel);
    assert!(restart.error().is_none(), "restart error: {:?}", restart.error());
    assert!(board.apply_panel_restart(id, restart));

    let after = pid_of(board.panel(id).expect("panel"));
    assert_ne!(after, before, "a new program serves the restarted panel");
    assert!(
        matches!(panel_holder::probe(&home, "restarted-panel"), Err(HolderError::Busy)),
        "a holder serves the restarted panel"
    );
    wait_until("the old held program to exit", || !runs(before));

    board.close_panel(id);
    wait_until("the replacement holder to go", || {
        matches!(panel_holder::probe(&home, "restarted-panel"), Ok(None))
    });
}

#[test]
fn dropping_an_unattached_panel_start_closes_its_holder() {
    let (_folder, home) = temp_home();
    let opts = panel_options(PanelKind::Codex, "abandoned-start", false);
    let mut request = StartRequest::from_options(PanelId(1), "abandoned-start".to_owned(), &opts);
    request.home = home.clone();
    request.keep_agents_through_restart = true;
    let cancel = AtomicBool::new(false);
    let start = prepare_panel_start(request, &cancel);
    assert!(
        matches!(panel_holder::probe(&home, "abandoned-start"), Err(HolderError::Busy)),
        "holder is live before PanelStart is dropped"
    );

    drop(start);
    wait_until("the abandoned holder to exit", || {
        matches!(panel_holder::probe(&home, "abandoned-start"), Ok(None))
    });
}

/// The end of Horizon detaches from the program of a holder and signals nothing:
/// that program is a child of its holder, and no panel of this process owns it.
#[test]
fn the_end_of_horizon_lets_the_program_of_a_holder_run() {
    let (_folder, home) = temp_home();
    let (mut board, id) = board_with_a_held_panel(&home, "kept-panel", true);
    let pid = pid_of(board.panel(id).expect("panel"));

    let progress = board.begin_async_shutdown();
    assert!(
        progress.wait_for_completion(Duration::from_secs(2)),
        "the end of Horizon completes without waiting on a held program"
    );
    // Longer than the hangup and termination grace windows so any accidental
    // signal from shutdown would have landed.
    thread::sleep(Duration::from_millis(500));

    assert!(
        runs(pid),
        "the program of a holder outlives the end of Horizon (pid {pid})"
    );
    wait_until(
        "the holder to accept a new client after shutdown",
        || matches!(panel_holder::probe(&home, "kept-panel"), Ok(Some(hello)) if hello.pid == pid),
    );

    // Clean up the holder so the test leaves no background process.
    let ends = panel_holder::close_unshown(&home, &std::collections::BTreeSet::new()).expect("close_unshown");
    assert_eq!((ends.ended, ends.alive), (1, 0));
}

/// The wait of a start for the holder of the program before has a deadline, and
/// the bound is a value of the call: a bound of the test ends the wait there.
#[test]
fn a_start_waits_for_the_holder_before_it_only_to_the_bound_of_its_caller() {
    let (_folder, home) = temp_home();
    panel_holder::serve_on_a_thread(&home, &stand_in("waited-panel")).expect("the holder of a test");
    let client = panel_holder::linked(&home, "waited-panel")
        .expect("the link of the holder")
        .expect("a holder answers");
    wait_until("the holder to serve another client", || {
        matches!(panel_holder::probe(&home, "waited-panel"), Err(HolderError::Busy))
    });

    // A holder answers for the panel, so the wait of the start runs to its bound.
    let bound = Duration::from_millis(300);
    let started = Instant::now();
    let (link, notice) = started_within(&home, &stand_in("waited-panel"), bound);
    let waited = started.elapsed();
    drop(client);

    assert!(
        link.is_none(),
        "no link answers while the holder of the program before stands"
    );
    assert!(
        notice
            .as_deref()
            .is_some_and(|line| line.contains("serves another client")),
        "the line of the start says why no holder serves the panel: {notice:?}"
    );
    assert!(
        waited >= bound,
        "the start waits for the holder before it until its bound: {waited:?}"
    );
    assert!(
        waited < CLEAR_BOUND,
        "the bound of the caller ends the wait, and not the five seconds of a start: {waited:?}"
    );

    let _ = panel_holder::close_unshown(&home, &std::collections::BTreeSet::new());
}
