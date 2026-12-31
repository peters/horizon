//! Off-UI-thread panel startup preparation and PTY spawning.
//!
//! Starting a terminal or agent panel reads its saved transcript, validates its
//! working directory, resolves session/work-resume state, and spawns a PTY
//! child process. Running all of that in [`prepare_panel_start`] on the
//! coordination worker keeps the UI thread free to display the new panel on the
//! very next frame and swap in the ready [`Terminal`] (or startup error) once
//! the worker finishes.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alacritty_terminal::event::WindowSize;
use horizon_sync_protocol::{MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS};

use crate::HorizonHome;
use crate::panel_holder;
use crate::runtime_state::AgentSessionBinding;
use crate::ssh::{SshConnection, SshConnectionStatus};
use crate::terminal::{Terminal, TerminalSpawnOptions};

use super::super::{DEFAULT_CELL_HEIGHT, DEFAULT_CELL_WIDTH, Panel, PanelId, PanelKind, PanelOptions, PanelResume};
use super::holder;
use super::terminal::{
    Placeholder, apply_launch_wrapper, default_terminal_title, placeholder_replay_bytes, prepare_transcript_restore,
    working_directory_failure_for,
};
use super::{
    ResolvedTerminalLaunch, kitty_keyboard_for_kind, prepare_terminal_env_and_replay, resolve_terminal_launch,
    scrollback_limit_for_kind,
};

/// Owned inputs copied from [`PanelOptions`] so the coordination worker can
/// prepare and spawn a panel's terminal process without touching UI state.
#[derive(Clone, Debug)]
pub struct StartRequest {
    pub id: PanelId,
    pub local_id: String,
    pub name: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub ssh_connection: Option<SshConnection>,
    pub rows: u16,
    pub cols: u16,
    cell_width: u16,
    cell_height: u16,
    pub kind: PanelKind,
    pub resume: PanelResume,
    pub work_resume: crate::agent_work::ResumePolicy,
    pub session_binding: Option<AgentSessionBinding>,
    pub transcript_root: Option<PathBuf>,
    pub restore_as_disconnected_snapshot: bool,
    pub is_restore: bool,
    pub launch_wrapper: Vec<String>,
    pub machine: Option<String>,
    pub home: HorizonHome,
    pub keep_agents_through_restart: bool,
    /// The panel worked during the drain of a planned restart; see
    /// [`crate::agent_work::WorkLaunch::restart_wake`].
    pub restart_wake: bool,
    /// Shared unattended work-resume budget for panels restored together,
    /// carried across worker threads because `RestoreBudget` is thread-local.
    pub(crate) restore_budget: Option<Arc<AtomicUsize>>,
}

/// Bound a terminal grid that comes from a panel size to the Sync screen limits.
///
/// A synced workspace, or a `MovePanel` from an away device, can give a panel a very large
/// rectangle. Bound the grid before a PTY is created or resized for it.
#[must_use]
pub fn bounded_terminal_grid(rows: u16, cols: u16) -> (u16, u16) {
    let max_rows = u16::try_from(MAX_TERMINAL_ROWS).unwrap_or(u16::MAX);
    let max_cols = u16::try_from(MAX_TERMINAL_COLS).unwrap_or(u16::MAX);
    (rows.clamp(1, max_rows), cols.clamp(2, max_cols))
}

impl StartRequest {
    #[must_use]
    pub(crate) fn from_options(id: PanelId, local_id: String, opts: &PanelOptions) -> Self {
        Self {
            id,
            local_id,
            name: opts.name.clone(),
            command: opts.command.clone(),
            args: opts.args.clone(),
            cwd: opts.cwd.clone(),
            ssh_connection: opts.ssh_connection.clone(),
            rows: opts.rows,
            cols: opts.cols,
            cell_width: DEFAULT_CELL_WIDTH,
            cell_height: DEFAULT_CELL_HEIGHT,
            kind: opts.kind,
            resume: opts.resume.clone(),
            work_resume: opts.work_resume.clone(),
            session_binding: opts.session_binding.clone(),
            transcript_root: opts.transcript_root.clone(),
            restore_as_disconnected_snapshot: opts.restore_as_disconnected_snapshot,
            is_restore: opts.is_restore,
            launch_wrapper: opts.launch_wrapper.clone(),
            machine: opts.machine.clone(),
            home: HorizonHome::resolve(),
            keep_agents_through_restart: false,
            restart_wake: false,
            restore_budget: None,
        }
    }

    /// Set a new panel's initial PTY size and the size of its waiting terminal.
    /// The caller measures the panel after the board applies the workspace layout.
    pub fn size_to_panel(&mut self, panel: &mut Panel, viewport: WindowSize) {
        (self.rows, self.cols) = bounded_terminal_grid(viewport.num_lines, viewport.num_cols);
        self.cell_width = viewport.cell_width;
        self.cell_height = viewport.cell_height;
        panel.resize_immediately(self.rows, self.cols, self.cell_width, self.cell_height);
    }
}

/// Completed off-thread panel start, ready to swap into a waiting [`Panel`].
///
/// If dropped without being attached to a panel (because the panel was closed
/// or the board was replaced while startup was in flight), any spawned live
/// process is terminated off the calling thread so no child process leaks.
pub struct PanelStart {
    pub(in crate::panel) terminal: Option<Terminal>,
    pub(in crate::panel) session_binding: Option<AgentSessionBinding>,
    pub(in crate::panel) ssh_status: Option<SshConnectionStatus>,
    pub(in crate::panel) error: Option<String>,
}

impl PanelStart {
    #[must_use]
    pub(crate) fn cancelled() -> Self {
        Self {
            terminal: None,
            session_binding: None,
            ssh_status: None,
            error: None,
        }
    }

    /// Startup error message if preparation or process spawn failed.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

pub(super) fn spawn_abandoned_terminal_cleanup(mut terminal: Terminal, label: &'static str) {
    if terminal.live_process().is_none() {
        return;
    }
    // End the orphaned child process group (or held program) off the UI thread
    // so neither SIGHUP-ignoring wrappers nor panel holders can outlive a panel
    // closed while startup or restart was in flight.
    let spawn = std::thread::Builder::new()
        .name("panel-start-cleanup".into())
        .spawn(move || {
            terminal.close_holder();
            terminal.end_program(label);
        });
    if let Err(error) = spawn {
        tracing::warn!(%error, "could not spawn abandoned panel cleanup thread");
    }
}

impl Drop for PanelStart {
    fn drop(&mut self) {
        if let Some(terminal) = self.terminal.take() {
            spawn_abandoned_terminal_cleanup(terminal, "abandoned-panel-start");
        }
    }
}

/// Prepares and spawns a panel's terminal process on a worker thread.
///
/// Checks `cancelled` before starting, before spawning the PTY, and again
/// immediately after spawning so a panel closed while queued or in flight
/// leaves no running child process behind.
#[must_use]
pub fn prepare_panel_start(request: StartRequest, cancelled: &AtomicBool) -> PanelStart {
    if cancelled.load(Ordering::Acquire) {
        return PanelStart::cancelled();
    }

    let title = request
        .name
        .clone()
        .unwrap_or_else(|| default_terminal_title(request.id, request.ssh_connection.as_ref()));

    if let Some(failure) = working_directory_failure_for(request.id, request.kind, request.cwd.as_deref()) {
        return unusable_cwd_start(&request, &title, &failure);
    }

    let (transcript, mut replay_bytes, had_persisted_transcript_state) = prepare_transcript_restore(
        request.id,
        request.kind,
        request.transcript_root.clone(),
        &request.local_id,
    );

    let ResolvedTerminalLaunch {
        session_binding,
        program,
        mut launch_args,
    } = resolve_terminal_launch(
        request.id,
        request.kind,
        &request.resume,
        request.name.as_deref(),
        request.command.clone(),
        request.args.clone(),
        request.ssh_connection.clone(),
        request.session_binding.clone(),
        request.cwd.as_ref(),
        transcript.as_ref(),
        request.is_restore,
    );

    let mut env = prepare_terminal_env_and_replay(
        request.kind,
        &request.local_id,
        request.command.is_none(),
        request.ssh_connection.as_ref(),
        request.machine.as_deref(),
        &mut replay_bytes,
    );

    let use_holder = request.keep_agents_through_restart
        && holder::may_hold(
            request.kind,
            request.ssh_connection.is_some(),
            request.machine.is_some(),
        );
    // A restored panel whose program still runs in a holder attaches to it:
    // the program needs no launch, so no work plan speaks of a process that
    // this Horizon starts.
    let (attached, refused) = if use_holder && request.is_restore {
        holder::attached(&request.home, &request.local_id)
    } else {
        (None, None)
    };
    if let Some(link) = attached {
        return attach_restored_holder(request, &title, program, env, session_binding, link, cancelled);
    }

    let work_state = start_work_plan(&request, &program, session_binding.as_ref(), &mut launch_args, &mut env);

    if cancelled.load(Ordering::Acquire) {
        return PanelStart::cancelled();
    }

    if request.restore_as_disconnected_snapshot && request.kind == PanelKind::Ssh && had_persisted_transcript_state {
        return disconnected_ssh_snapshot_start(request.rows, request.cols, &replay_bytes, session_binding);
    }

    let (program, launch_args) = apply_launch_wrapper(&request.launch_wrapper, program, launch_args);
    let attached = start_holder_if_eligible(
        &request,
        use_holder,
        refused,
        &program,
        &launch_args,
        &env,
        &mut replay_bytes,
    );
    let id = request.id;
    let kind = request.kind;
    let rows = request.rows;
    let cols = request.cols;
    let spawn_options = build_spawn_options(request, program, launch_args, replay_bytes, env);
    spawn_prepared_terminal(
        id,
        kind,
        rows,
        cols,
        &title,
        spawn_options,
        attached,
        session_binding,
        work_state,
        cancelled,
    )
}

fn start_work_plan(
    request: &StartRequest,
    program: &str,
    session_binding: Option<&AgentSessionBinding>,
    launch_args: &mut [String],
    env: &mut std::collections::HashMap<String, String>,
) -> (
    Option<Arc<crate::agent_work::WorkOwner>>,
    crate::agent_work::WorkContinuation,
) {
    let plan = crate::agent_work::RestoreBudget::with_shared(request.restore_budget.as_ref(), || {
        crate::agent_work::WorkLaunch {
            panel: &request.local_id,
            kind: request.kind,
            policy: &request.work_resume,
            cwd: request.cwd.as_deref(),
            session_id: session_binding.map(|binding| binding.session_id.as_str()),
            default_command: request.command.is_none(),
        }
        .start_after_restart(
            program,
            request.is_restore,
            request.args.is_empty(),
            request.restart_wake,
            launch_args,
            env,
        )
    });
    (plan.owner, plan.state)
}

fn start_holder_if_eligible(
    request: &StartRequest,
    use_holder: bool,
    refused: Option<String>,
    program: &str,
    launch_args: &[String],
    env: &std::collections::HashMap<String, String>,
    replay_bytes: &mut Vec<u8>,
) -> Option<panel_holder::Linked> {
    let (attached, notice) = match refused {
        Some(notice) => (None, Some(notice)),
        None if use_holder => holder::started_here(
            &request.home,
            &panel_holder::Launch {
                local_id: request.local_id.clone(),
                program: program.to_owned(),
                args: launch_args.to_vec(),
                cwd: request.cwd.clone(),
                env: env.clone(),
                rows: request.rows,
                cols: request.cols,
                cell_width: request.cell_width,
                cell_height: request.cell_height,
            },
        ),
        None => (None, None),
    };
    if let Some(notice) = notice {
        replay_bytes.extend_from_slice(notice.as_bytes());
    }
    attached
}

fn build_spawn_options(
    request: StartRequest,
    program: String,
    args: Vec<String>,
    replay_bytes: Vec<u8>,
    env: std::collections::HashMap<String, String>,
) -> TerminalSpawnOptions {
    TerminalSpawnOptions {
        program,
        args,
        cwd: request.cwd,
        rows: request.rows,
        cols: request.cols,
        cell_width: request.cell_width,
        cell_height: request.cell_height,
        scrollback_limit: scrollback_limit_for_kind(request.kind),
        window_id: request.id.0,
        replay_bytes,
        env,
        kitty_keyboard: kitty_keyboard_for_kind(request.kind),
    }
}

fn attach_restored_holder(
    request: StartRequest,
    title: &str,
    program: String,
    mut env: std::collections::HashMap<String, String>,
    session_binding: Option<AgentSessionBinding>,
    link: panel_holder::Linked,
    cancelled: &AtomicBool,
) -> PanelStart {
    if cancelled.load(Ordering::Acquire) {
        return PanelStart::cancelled();
    }
    let id = request.id;
    let kind = request.kind;
    let rows = request.rows;
    let cols = request.cols;
    holder::restore_launch_env(&request.home, &request.local_id, &mut env);
    let spawn_options = build_spawn_options(request, program, Vec::new(), Vec::new(), env);
    let mut start = spawn_prepared_terminal(
        id,
        kind,
        rows,
        cols,
        title,
        spawn_options,
        Some(link),
        session_binding,
        (None, crate::agent_work::WorkContinuation::default()),
        cancelled,
    );
    if start.error.is_none()
        && let Some(terminal) = start.terminal.as_mut()
    {
        terminal.mark_kept_through_restart();
    }
    start
}

fn disconnected_ssh_snapshot_start(
    rows: u16,
    cols: u16,
    replay_bytes: &[u8],
    session_binding: Option<AgentSessionBinding>,
) -> PanelStart {
    let terminal = Terminal::new_static(
        rows,
        cols,
        scrollback_limit_for_kind(PanelKind::Ssh),
        kitty_keyboard_for_kind(PanelKind::Ssh),
        replay_bytes,
        true,
    );
    PanelStart {
        terminal: Some(terminal),
        session_binding,
        ssh_status: Some(SshConnectionStatus::Disconnected),
        error: None,
    }
}

fn unusable_cwd_start(request: &StartRequest, title: &str, failure: &super::UnusableWorkingDirectory) -> PanelStart {
    let terminal = Terminal::new_static(
        request.rows,
        request.cols,
        scrollback_limit_for_kind(request.kind),
        kitty_keyboard_for_kind(request.kind),
        &placeholder_replay_bytes(title, Placeholder::for_working_directory(failure)),
        true,
    );
    PanelStart {
        terminal: Some(terminal),
        session_binding: request.session_binding.clone(),
        ssh_status: (request.kind == PanelKind::Ssh).then_some(SshConnectionStatus::Disconnected),
        error: Some(format!("{}: {}", failure.path, failure.reason)),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "spawning a prepared terminal carries panel identity, spawn options, optional holder link, work state, and cancellation"
)]
fn spawn_prepared_terminal(
    id: PanelId,
    kind: PanelKind,
    rows: u16,
    cols: u16,
    title: &str,
    spawn_options: TerminalSpawnOptions,
    attached: Option<panel_holder::Linked>,
    session_binding: Option<AgentSessionBinding>,
    work_state: (
        Option<std::sync::Arc<crate::agent_work::WorkOwner>>,
        crate::agent_work::WorkContinuation,
    ),
    cancelled: &AtomicBool,
) -> PanelStart {
    let (work_owner, work_continuation) = work_state;
    let spawned = match attached {
        Some(link) => {
            let pause = holder::repaint_pause(kind, &link.replay);
            Terminal::spawn_attached(spawn_options, link.socket, link.hello, link.replay, pause)
        }
        None => Terminal::spawn(spawn_options),
    };
    match spawned {
        Ok(mut terminal) => {
            terminal.work_owner = work_owner;
            terminal.work_continuation = work_continuation;
            if cancelled.load(Ordering::Acquire) {
                terminal.close_holder();
                terminal.end_program(title);
                return PanelStart::cancelled();
            }
            tracing::info!("started panel '{}' (id={})", title, id.0);
            PanelStart {
                terminal: Some(terminal),
                session_binding,
                ssh_status: (kind == PanelKind::Ssh).then_some(SshConnectionStatus::Connecting),
                error: None,
            }
        }
        Err(error) => {
            let message = error.to_string();
            tracing::error!(panel_id = id.0, error = %message, "failed to start panel process");
            let terminal = Terminal::new_static(
                rows,
                cols,
                scrollback_limit_for_kind(kind),
                kitty_keyboard_for_kind(kind),
                &placeholder_replay_bytes(title, Placeholder::StartFailure(&message)),
                true,
            );
            PanelStart {
                terminal: Some(terminal),
                session_binding,
                ssh_status: (kind == PanelKind::Ssh).then_some(SshConnectionStatus::Disconnected),
                error: Some(message),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use crate::{Board, PanelKind, PanelOptions, prepare_panel_start};

    #[test]
    fn waiting_panel_appears_immediately_and_applies_worker_start() {
        let temp = tempfile::tempdir().expect("tempdir");
        let marker = temp.path().join("core-started.txt");
        let mut board = Board::new();
        let workspace = board.create_workspace("async");

        let panel_id = board
            .create_panel_waiting(
                PanelOptions {
                    name: Some("Core Shell".into()),
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), format!("echo core-ok > '{}'", marker.display())],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        let panel = board.panel(panel_id).expect("panel exists immediately");
        assert!(panel.is_starting());
        assert!(!marker.exists(), "process should not spawn before worker runs");

        let mut pending = board.take_pending_starts();
        assert_eq!(pending.len(), 1);
        let request = pending.remove(0);
        assert_eq!(request.id, panel_id);

        let cancel = AtomicBool::new(false);
        let start = prepare_panel_start(request, &cancel);
        assert!(start.error().is_none());
        assert!(board.apply_panel_start(panel_id, start));
        assert!(!board.panel(panel_id).expect("panel").is_starting());

        let deadline = Instant::now() + Duration::from_secs(5);
        // The shell makes the file before it writes the text, so an empty file is not the end.
        while std::fs::read_to_string(&marker).unwrap_or_default().trim() != "core-ok" {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the text in the marker file"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        board.shutdown_terminal_panels();
    }

    #[test]
    fn failed_worker_start_populates_error_terminal_and_clears_starting_flag() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut board = Board::new();
        let workspace = board.create_workspace("fail");

        let panel_id = board
            .create_panel_waiting(
                PanelOptions {
                    name: Some("Missing Bin".into()),
                    kind: PanelKind::Command,
                    command: Some("/nonexistent/horizon-core-test-bin".into()),
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        let request = board.take_pending_starts().remove(0);
        let cancel = AtomicBool::new(false);
        let start = prepare_panel_start(request, &cancel);
        assert!(start.error().is_some());
        assert!(board.apply_panel_start(panel_id, start));

        let panel = board.panel(panel_id).expect("panel");
        assert!(!panel.is_starting());
        let term = panel.terminal().expect("terminal");
        assert!(term.child_exited());
        assert!(term.last_lines_text(10).contains("Horizon could not start this panel."));
    }

    #[test]
    fn cancelled_request_skips_process_spawn() {
        let temp = tempfile::tempdir().expect("tempdir");
        let marker = temp.path().join("cancelled.txt");
        let mut board = Board::new();
        let workspace = board.create_workspace("cancel");

        let _panel_id = board
            .create_panel_waiting(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), format!("echo nope > '{}'", marker.display())],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        let request = board.take_pending_starts().remove(0);
        let cancel = AtomicBool::new(true);
        let start = prepare_panel_start(request, &cancel);
        assert!(start.error().is_none());
        assert!(start.terminal.is_none());
        assert!(!marker.exists());
    }

    #[test]
    fn waiting_restore_shares_resume_budget_across_pending_starts() {
        use std::sync::Arc;
        use std::sync::atomic::Ordering;

        use crate::{PanelState, RuntimeState, WorkspaceState};

        let temp = tempfile::tempdir().expect("tempdir");
        let make_panel = |local_id: &str| PanelState {
            local_id: local_id.into(),
            name: local_id.into(),
            kind: PanelKind::Command,
            command: Some("/bin/sh".into()),
            args: vec!["-c".into(), "exit".into()],
            cwd: Some(temp.path().display().to_string()),
            ..PanelState::default()
        };
        let state = RuntimeState {
            workspaces: vec![WorkspaceState {
                local_id: "ws-1".into(),
                name: "ws".into(),
                panels: vec![make_panel("p-1"), make_panel("p-2")],
                ..WorkspaceState::default()
            }],
            ..RuntimeState::default()
        };

        let mut board =
            Board::from_runtime_state_waiting_with_resume_limit(&state, None, 2).expect("waiting restore board");
        let pending = board.take_pending_starts();
        assert_eq!(pending.len(), 2);

        let first = pending[0].restore_budget.as_ref().expect("first shared budget");
        let second = pending[1].restore_budget.as_ref().expect("second shared budget");
        assert!(
            Arc::ptr_eq(first, second),
            "all panels in one waiting restore must share one resume budget"
        );
        assert_eq!(first.load(Ordering::Acquire), 2);
    }

    #[test]
    fn starting_input_buffer_is_bounded_and_discarded_on_failure() {
        let mut board = Board::new();
        let workspace = board.create_workspace("buffer");
        let panel_id = board
            .create_panel_waiting(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/nonexistent/horizon-buffer-test-bin".into()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("waiting panel");

        // Write more than the 64 KiB cap while starting.
        let big = vec![b'x'; 70 * 1024];
        board.panel_mut(panel_id).expect("panel").write_input(&big);
        let drained = board
            .panel_mut(panel_id)
            .expect("panel")
            .terminal_mut()
            .expect("waiting terminal")
            .take_pending_start_input();
        assert_eq!(drained.len(), 64 * 1024);

        // Failing start discards any buffered bytes without panicking.
        assert!(board.fail_panel_start(panel_id, "boom"));
        assert!(!board.panel(panel_id).expect("panel").is_starting());
    }
}
