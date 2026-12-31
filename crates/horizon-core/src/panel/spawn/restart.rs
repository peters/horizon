//! Off-UI-thread panel restart preparation, teardown, and PTY spawning.
//!
//! Restarting a terminal or agent panel checks its working directory, validates
//! continuation/session state, shuts down the previous process (which can wait
//! up to 2 s for a continuation handoff), and spawns the replacement PTY.
//! [`begin_panel_restart_presynced`] swaps in a waiting terminal on the UI
//! thread in < 1 ms and moves the old [`Terminal`] into [`RestartRequest`].
//! [`prepare_panel_restart`] performs preflight, teardown, and spawning on the
//! coordination worker, and [`apply_panel_restart`] attaches the replacement
//! terminal and flushes any buffered keystrokes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::HorizonHome;
use crate::agent_work::{TitleState, title_shows_working_spinner, title_state};
use crate::error::{Error, Result};
use crate::panel_holder;
use crate::runtime_state::{AgentSessionBinding, claude_session_transcript_exists};
use crate::ssh::{SshConnection, SshConnectionStatus};
use crate::terminal::{Terminal, TerminalSpawnOptions};

use super::super::work_resume::{RestartWorkContext, shutdown_for_restart};
use super::super::{DEFAULT_CELL_HEIGHT, DEFAULT_CELL_WIDTH, Panel, PanelContent, PanelId, PanelKind, PanelResume};
use super::holder;
use super::start::spawn_abandoned_terminal_cleanup;
use super::terminal::{Placeholder, placeholder_replay_bytes, working_directory_failure_for};
use super::{
    AgentLaunchContext, current_unix_millis, kitty_keyboard_for_kind, prepare_terminal_env_and_replay,
    resolve_launch_command, scrollback_limit_for_kind,
};

/// Text shown inside a panel while its background restart teardown and PTY
/// spawn run.
const RESTARTING_PANEL_TEXT: &[u8] = b"Restarting panel...\r\n";

/// Owned inputs copied or moved from a [`Panel`] so the coordination worker can
/// run preflight checks, shut down the previous terminal, and spawn the
/// replacement process without touching UI state.
pub struct RestartRequest {
    pub id: PanelId,
    pub local_id: String,
    pub title: String,
    pub kind: PanelKind,
    pub resume: PanelResume,
    pub work_resume: crate::agent_work::ResumePolicy,
    pub session_binding: Option<AgentSessionBinding>,
    pub launch_command: Option<String>,
    pub launch_args: Vec<String>,
    pub launch_cwd: Option<PathBuf>,
    pub ssh_connection: Option<SshConnection>,
    pub machine: Option<String>,
    pub rows: u16,
    pub cols: u16,
    pub home: HorizonHome,
    pub keep_agents_through_restart: bool,
    /// A menu restart may notify the resumed conversation. This never authorizes a turn.
    pub notify_on_resume: bool,
    pub work_brief: Option<String>,
    pub(crate) old_terminal: Option<Terminal>,
}

impl RestartRequest {
    fn work_context(&self) -> RestartWorkContext<'_> {
        RestartWorkContext {
            local_id: &self.local_id,
            kind: self.kind,
            work_resume: &self.work_resume,
            launch_cwd: self.launch_cwd.as_deref(),
            session_binding: self.session_binding.as_ref(),
            default_command: self.launch_command.is_none(),
            launch_args_empty: self.launch_args.is_empty(),
        }
    }
}

impl Drop for RestartRequest {
    fn drop(&mut self) {
        if let Some(terminal) = self.old_terminal.take() {
            spawn_abandoned_terminal_cleanup(terminal, "abandoned-panel-restart-request");
        }
    }
}

/// Completed off-thread panel restart, ready to swap into a waiting [`Panel`].
///
/// If dropped without being attached to a panel (because the panel was closed
/// or the board was replaced while restart was in flight), any live process is
/// terminated off the calling thread so no child process leaks.
pub struct PanelRestart {
    pub(in crate::panel) terminal: Option<Terminal>,
    pub(in crate::panel) ssh_status: Option<SshConnectionStatus>,
    pub(in crate::panel) reset_ssh_tracking: bool,
    pub(in crate::panel) flush_buffered_input: bool,
    pub(in crate::panel) error: Option<String>,
}

impl PanelRestart {
    #[must_use]
    pub(crate) fn cancelled() -> Self {
        Self {
            terminal: None,
            ssh_status: None,
            reset_ssh_tracking: false,
            flush_buffered_input: false,
            error: None,
        }
    }

    /// Restart error message if preflight, teardown, or process spawn failed.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl Drop for PanelRestart {
    fn drop(&mut self) {
        if let Some(terminal) = self.terminal.take() {
            spawn_abandoned_terminal_cleanup(terminal, "abandoned-panel-restart");
        }
    }
}

/// The terminal title that names the session `panel` resumes, so the panel
/// keeps its name until the new program sets a title. A title that claims a
/// running turn or an open question ends with the old program.
fn resumed_session_title(panel: &Panel) -> Option<&str> {
    let resumes = panel.session_binding.is_some() || matches!(panel.resume, PanelResume::Session { .. });
    let title = panel.terminal()?.title();
    let claims_a_turn =
        title_state(panel.kind, title) != TitleState::Plain || title_shows_working_spinner(panel.kind, title);
    (panel.kind.is_agent() && resumes && !claims_a_turn).then_some(title)
}

/// Begins an asynchronous panel restart on the UI thread without touching disk
/// or waiting for the existing process to exit.
///
/// Browser panels relaunch asynchronously in-place and return `Ok(None)`.
/// Non-terminal panels return `Ok(None)`. Terminal panels swap in a waiting
/// terminal that buffers typed input and return `Ok(Some(RestartRequest))`
/// carrying the previous [`Terminal`] for off-thread shutdown and respawn.
pub(in crate::panel) fn begin_panel_restart_presynced(panel: &mut Panel) -> Result<Option<RestartRequest>> {
    if panel.remote_workspace.is_some() {
        return Err(Error::State(
            "Remote development has been removed. Restart cannot run this retired task locally.".into(),
        ));
    }
    if let PanelContent::Browser(browser) = &mut panel.content {
        browser.relaunch();
        return Ok(None);
    }
    if !matches!(panel.content, PanelContent::Terminal(_)) {
        return Ok(None);
    }

    let work_brief = panel.requested_work_brief()?;
    let Some((rows, cols, cell_width, cell_height)) = panel.terminal().map(Terminal::dimensions_and_cell_size) else {
        return Ok(None);
    };

    let mut waiting = Terminal::new_starting(
        rows,
        cols,
        scrollback_limit_for_kind(panel.kind),
        kitty_keyboard_for_kind(panel.kind),
        RESTARTING_PANEL_TEXT,
    );
    waiting.resize_immediately(rows, cols, cell_width, cell_height);
    if let Some(title) = resumed_session_title(panel) {
        waiting.keep_title(title);
    }

    let PanelContent::Terminal(mut old_terminal) =
        std::mem::replace(&mut panel.content, PanelContent::Terminal(waiting))
    else {
        return Ok(None);
    };
    let prior_input = old_terminal.take_pending_start_input();
    if !prior_input.is_empty()
        && let Some(terminal) = panel.terminal_mut()
    {
        terminal.write_input(&prior_input);
    }
    panel.starting = true;

    Ok(Some(RestartRequest {
        id: panel.id,
        local_id: panel.local_id.clone(),
        title: panel.title.clone(),
        kind: panel.kind,
        resume: panel.resume.clone(),
        work_resume: panel.work_resume.clone(),
        session_binding: panel.session_binding.clone(),
        launch_command: panel.launch_command.clone(),
        launch_args: panel.launch_args.clone(),
        launch_cwd: panel.launch_cwd.clone(),
        ssh_connection: panel.ssh_connection.clone(),
        machine: panel.machine.clone(),
        rows,
        cols,
        home: HorizonHome::resolve(),
        keep_agents_through_restart: false,
        notify_on_resume: false,
        work_brief,
        old_terminal: Some(old_terminal),
    }))
}

struct PreparedRestartLaunch {
    program: String,
    launch_args: Vec<String>,
    env: std::collections::HashMap<String, String>,
    replay_bytes: Vec<u8>,
    owned: Option<String>,
    notify_on_resume: bool,
}

/// Runs preflight checks, shuts down the previous terminal process, and spawns
/// the replacement process on a worker thread.
///
/// Checks `cancelled` before starting, before teardown, after teardown, before
/// spawning the PTY, and immediately after spawning so a panel closed or board
/// replaced while restart is in flight leaves neither the old nor the new
/// process running.
#[must_use]
pub fn prepare_panel_restart(mut request: RestartRequest, cancelled: &AtomicBool) -> PanelRestart {
    if cancelled.load(Ordering::Acquire) {
        end_old_terminal(&mut request);
        return PanelRestart::cancelled();
    }

    if let Some(failure) = working_directory_failure_for(request.id, request.kind, request.launch_cwd.as_deref()) {
        end_old_terminal(&mut request);
        if cancelled.load(Ordering::Acquire) {
            return PanelRestart::cancelled();
        }
        return working_directory_failure_restart(&request, &failure);
    }

    let mut prepared = match preflight_restart_launch(&request) {
        Ok(prepared) => prepared,
        Err(message) => return fail_keeping_old(&mut request, cancelled, message),
    };

    if cancelled.load(Ordering::Acquire) {
        end_old_terminal(&mut request);
        return PanelRestart::cancelled();
    }

    // Shut down the previous terminal before resolving continuation ownership
    // or spawning the replacement so the intended session resumes at most once.
    // Capture `hanging_child` before `shutdown_for_restart` because closing the
    // PTY master marks `shutdown_complete` even if the child ignores SIGHUP.
    let old_hanging_child = request.old_terminal.as_ref().and_then(Terminal::hanging_child);
    if let Some(old_terminal) = request.old_terminal.as_mut() {
        // A held program only ends on `Frame::Close`; dropping its socket would
        // leave the old holder running when the replacement tries to bind.
        old_terminal.close_holder();
    }
    if let Some(old_terminal) = request.old_terminal.as_mut()
        && let Err(error) = shutdown_for_restart(old_terminal, request.work_brief.is_some())
    {
        if cancelled.load(Ordering::Acquire) {
            drop(request.old_terminal.take());
            if let Some(child) = old_hanging_child {
                let _ = super::super::termination::end_now(&child, &request.title);
            }
            return PanelRestart::cancelled();
        }
        return fail_keeping_old(&mut request, cancelled, error.to_string());
    }

    // Drop the previous terminal and ensure any SIGHUP-ignoring process group
    // is terminated on the worker before proceeding or cancelling.
    drop(request.old_terminal.take());
    if let Some(child) = old_hanging_child {
        let _ = super::super::termination::end_now(&child, &request.title);
    }

    if cancelled.load(Ordering::Acquire) {
        return PanelRestart::cancelled();
    }

    let work = match request.work_context().prepare(
        prepared.owned.as_deref(),
        &mut prepared.launch_args,
        &mut prepared.env,
        request.work_brief.as_deref(),
        prepared.notify_on_resume,
    ) {
        Ok(work) => work,
        Err(error) => return spawn_failure_restart(&request, error.to_string()),
    };

    if cancelled.load(Ordering::Acquire) {
        return PanelRestart::cancelled();
    }

    spawn_restarted_terminal(&request, prepared, work, cancelled)
}

fn preflight_restart_launch(request: &RestartRequest) -> std::result::Result<PreparedRestartLaunch, String> {
    let should_resume = request.kind.supports_session_binding()
        && request.session_binding.as_ref().is_some_and(|binding| {
            request.kind != PanelKind::Claude || claude_session_transcript_exists(&binding.session_id)
        });
    let (program, launch_args) = resolve_launch_command(
        request.launch_command.clone(),
        request.launch_args.clone(),
        request.ssh_connection.clone(),
        request.kind,
        AgentLaunchContext {
            resume: &request.resume,
            session_binding: request.session_binding.as_ref(),
            should_resume_binding: should_resume,
            is_restore: true,
        },
    );

    if request.kind.is_agent() {
        tracing::info!(
            panel_id = request.id.0,
            kind = ?request.kind,
            resume = ?request.resume,
            session_id = request.session_binding.as_ref().map(|b| b.session_id.as_str()),
            should_resume,
            cwd = request.launch_cwd.as_ref().map(|p| p.display().to_string()).as_deref(),
            cmd = %format!("{program} {}", launch_args.join(" ")),
            "restarting agent panel"
        );
    }

    if request.work_brief.is_some() && !should_resume {
        return Err("The saved conversation is no longer available.".into());
    }

    let mut replay_bytes = Vec::new();
    let env = prepare_terminal_env_and_replay(
        request.kind,
        &request.local_id,
        request.launch_command.is_none(),
        request.ssh_connection.as_ref(),
        request.machine.as_deref(),
        &mut replay_bytes,
    );

    let owned_pid = request.old_terminal.as_ref().and_then(Terminal::owned_process_id);
    let owned = request
        .work_context()
        .preflight(&program, &launch_args, &env, request.work_brief.as_deref(), owned_pid)
        .map_err(|error| error.to_string())?;

    Ok(PreparedRestartLaunch {
        program,
        launch_args,
        env,
        replay_bytes,
        owned,
        // A preassigned ID without a transcript starts a fresh conversation.
        notify_on_resume: request.notify_on_resume
            && should_resume
            && request
                .session_binding
                .as_ref()
                .is_some_and(|binding| binding.kind == request.kind)
            && request.work_brief.is_none()
            && request.ssh_connection.is_none()
            && request.machine.is_none(),
    })
}

fn spawn_restarted_terminal(
    request: &RestartRequest,
    mut prepared: PreparedRestartLaunch,
    work: super::super::work_resume::RestartWork,
    cancelled: &AtomicBool,
) -> PanelRestart {
    let (attached, notice) = if request.keep_agents_through_restart
        && holder::may_hold(
            request.kind,
            request.ssh_connection.is_some(),
            request.machine.is_some(),
        ) {
        holder::started_here(
            &request.home,
            &panel_holder::Launch {
                local_id: request.local_id.clone(),
                program: prepared.program.clone(),
                args: prepared.launch_args.clone(),
                cwd: request.launch_cwd.clone(),
                env: prepared.env.clone(),
                rows: request.rows,
                cols: request.cols,
                cell_width: DEFAULT_CELL_WIDTH,
                cell_height: DEFAULT_CELL_HEIGHT,
            },
        )
    } else {
        (None, None)
    };
    if let Some(notice) = notice {
        prepared.replay_bytes.extend_from_slice(notice.as_bytes());
    }

    let spawn_options = TerminalSpawnOptions {
        program: prepared.program,
        args: prepared.launch_args,
        cwd: request.launch_cwd.clone(),
        rows: request.rows,
        cols: request.cols,
        cell_width: DEFAULT_CELL_WIDTH,
        cell_height: DEFAULT_CELL_HEIGHT,
        scrollback_limit: scrollback_limit_for_kind(request.kind),
        window_id: request.id.0,
        replay_bytes: prepared.replay_bytes,
        env: prepared.env,
        kitty_keyboard: kitty_keyboard_for_kind(request.kind),
    };

    let spawned = match attached {
        Some(link) => {
            let pause = holder::repaint_pause(request.kind, &link.replay);
            Terminal::spawn_attached(spawn_options, link.socket, link.hello, link.replay, pause)
        }
        None => Terminal::spawn(spawn_options),
    };
    match spawned {
        Ok(mut terminal) => {
            terminal.work_owner = work.owner;
            terminal.work_continuation = work.state;
            if cancelled.load(Ordering::Acquire) {
                terminal.close_holder();
                terminal.end_program(&request.title);
                return PanelRestart::cancelled();
            }
            tracing::info!("restarted panel '{}' (id={})", request.title, request.id.0);
            PanelRestart {
                terminal: Some(terminal),
                ssh_status: (request.kind == PanelKind::Ssh).then_some(SshConnectionStatus::Connecting),
                reset_ssh_tracking: true,
                flush_buffered_input: true,
                error: None,
            }
        }
        Err(error) => {
            let message = error.to_string();
            tracing::error!(panel_id = request.id.0, error = %message, "failed to restart panel process");
            spawn_failure_restart(request, message)
        }
    }
}

/// Swaps a completed background [`PanelRestart`] into a waiting panel.
/// Returns `false` if the panel is no longer waiting, leaving `restart` to
/// drop and terminate any orphaned child process off the UI thread.
pub(in crate::panel) fn apply_panel_restart(panel: &mut Panel, mut restart: PanelRestart) -> bool {
    if !panel.starting {
        return false;
    }
    panel.starting = false;
    let Some(mut new_terminal) = restart.terminal.take() else {
        return false;
    };
    let buffered_input = if let Some(existing) = panel.terminal_mut() {
        let (rows, cols, cell_width, cell_height) = existing.dimensions_and_cell_size();
        new_terminal.resize_immediately(rows, cols, cell_width, cell_height);
        new_terminal.keep_title(existing.title());
        existing.take_pending_start_input()
    } else {
        Vec::new()
    };
    if restart.flush_buffered_input && !buffered_input.is_empty() {
        new_terminal.write_input(&buffered_input);
    }
    panel.content = PanelContent::Terminal(new_terminal);
    panel.conversation.reset_generation_tracking();
    if restart.reset_ssh_tracking {
        panel.launched_at_millis = current_unix_millis();
        panel.reset_ssh_tracking();
        panel.ssh_status = restart.ssh_status;
    } else if let Some(ssh_status) = restart.ssh_status {
        panel.ssh_status = Some(ssh_status);
    }
    true
}

fn end_old_terminal(request: &mut RestartRequest) {
    if let Some(mut old) = request.old_terminal.take() {
        old.close_holder();
        if old.live_process().is_some() {
            old.end_program(&request.title);
        }
    }
}

fn fail_keeping_old(request: &mut RestartRequest, cancelled: &AtomicBool, message: String) -> PanelRestart {
    if cancelled.load(Ordering::Acquire) {
        end_old_terminal(request);
        return PanelRestart::cancelled();
    }
    let old = request.old_terminal.take();
    let flush_buffered_input = old.as_ref().is_some_and(|terminal| terminal.live_process().is_some());
    PanelRestart {
        terminal: old,
        ssh_status: None,
        reset_ssh_tracking: false,
        flush_buffered_input,
        error: Some(message),
    }
}

fn working_directory_failure_restart(
    request: &RestartRequest,
    failure: &super::UnusableWorkingDirectory,
) -> PanelRestart {
    let terminal = Terminal::new_static(
        request.rows,
        request.cols,
        scrollback_limit_for_kind(request.kind),
        kitty_keyboard_for_kind(request.kind),
        &placeholder_replay_bytes(&request.title, Placeholder::for_working_directory(failure)),
        true,
    );
    PanelRestart {
        terminal: Some(terminal),
        ssh_status: (request.kind == PanelKind::Ssh).then_some(SshConnectionStatus::Disconnected),
        reset_ssh_tracking: false,
        flush_buffered_input: false,
        error: None,
    }
}

fn spawn_failure_restart(request: &RestartRequest, message: String) -> PanelRestart {
    let terminal = Terminal::new_static(
        request.rows,
        request.cols,
        scrollback_limit_for_kind(request.kind),
        kitty_keyboard_for_kind(request.kind),
        &placeholder_replay_bytes(&request.title, Placeholder::StartFailure(&message)),
        true,
    );
    PanelRestart {
        terminal: Some(terminal),
        ssh_status: (request.kind == PanelKind::Ssh).then_some(SshConnectionStatus::Disconnected),
        reset_ssh_tracking: false,
        flush_buffered_input: false,
        error: Some(message),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use crate::{Board, PanelId, PanelKind, PanelOptions, PanelResume, prepare_panel_restart};

    #[test]
    fn async_restart_replaces_process_and_flushes_buffered_input() {
        let temp = tempfile::tempdir().expect("tempdir");
        let output_file = temp.path().join("restarted-input.txt");
        let mut board = Board::new();
        let workspace = board.create_workspace("restart");

        let panel_id = board
            .create_panel(
                PanelOptions {
                    name: Some("Restart Shell".into()),
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!(
                            "IFS= read -r line && printf '%s\\n' \"$line\" > '{}'",
                            output_file.display()
                        ),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        let original_local_id = board.panel(panel_id).expect("panel").local_id.clone();

        let request = board
            .begin_panel_restart_presynced(panel_id)
            .expect("begin restart")
            .expect("terminal restart request");
        assert!(board.panel(panel_id).expect("panel").is_starting());

        // Keystrokes typed while restarting are buffered in the waiting terminal.
        board
            .panel_mut(panel_id)
            .expect("panel")
            .write_input(b"typed-during-restart\n");

        let cancel = AtomicBool::new(false);
        let restart = prepare_panel_restart(request, &cancel);
        assert!(restart.error().is_none());
        assert!(board.apply_panel_restart(panel_id, restart));

        let panel = board.panel(panel_id).expect("panel");
        assert!(!panel.is_starting());
        assert_eq!(panel.local_id, original_local_id);

        let deadline = Instant::now() + Duration::from_secs(5);
        while !output_file.is_file() {
            assert!(
                Instant::now() < deadline,
                "restarted process did not receive buffered input"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            std::fs::read_to_string(&output_file).expect("output").trim(),
            "typed-during-restart"
        );

        board.shutdown_terminal_panels();
    }

    /// A panel whose program sets the title `old` in its first run and `new`
    /// in the next one. The launch puts the flags of the agent before the
    /// arguments, so the program is a script that ignores them.
    fn agent_with_titles(dir: &Path, old: &str, new: &str, resume: PanelResume) -> (Board, PanelId) {
        use std::os::unix::fs::PermissionsExt as _;

        let program = dir.join("agent.sh");
        let script = format!(
            "#!/bin/sh\nif [ -f '{0}' ]; then t='{new}'; else touch '{0}'; t='{old}'; fi\n\
             [ -z \"$t\" ] || printf '\\033]0;%s\\007' \"$t\"\nprintf ready\nexec sleep 60\n",
            dir.join("started").display()
        );
        std::fs::write(&program, script).expect("agent script");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).expect("executable script");
        let mut board = Board::new();
        let workspace = board.create_workspace("restart");
        let id = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some(program.to_string_lossy().into_owned()),
                    cwd: Some(dir.to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        let panel = board.panel_mut(id).expect("panel");
        if resume == PanelResume::Fresh {
            panel.session_binding = None;
        }
        panel.resume = resume;
        (board, id)
    }

    fn title(board: &Board, id: PanelId) -> String {
        let terminal = board.panel(id).and_then(|panel| panel.terminal());
        terminal.expect("terminal").title().to_owned()
    }

    fn wait_until_ready(board: &mut Board, id: PanelId, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            board.process_output();
            let terminal = board.panel(id).and_then(|panel| panel.terminal()).expect("terminal");
            let screen = terminal.last_lines_text(5);
            if screen.contains("ready") && terminal.title() == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{expected:?} never came: {:?}, {screen:?}",
                terminal.title()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_restarted_agent_keeps_the_name_of_its_session_until_the_program_sets_one() {
        // (title of the old program, title of the new one, shown at first, shown at last)
        let cases = [
            ("Fix the sync", "", "Fix the sync", "Fix the sync"),
            ("Fix the sync", "Write the docs", "Fix the sync", "Write the docs"),
            ("\u{280b} Fix the sync", "", "", ""),
        ];
        for (old, new, waiting, started) in cases {
            for same_session in [true, false] {
                let temp = tempfile::tempdir().expect("tempdir");
                let resume = if same_session {
                    PanelResume::Session {
                        session_id: "session".into(),
                    }
                } else {
                    PanelResume::Fresh
                };
                let (mut board, id) = agent_with_titles(temp.path(), old, new, resume);
                wait_until_ready(&mut board, id, old);

                let request = board
                    .begin_panel_restart_presynced(id)
                    .expect("begin restart")
                    .expect("restart request");
                let kept = |name: &'static str| if same_session { name } else { "" };
                assert_eq!(title(&board, id), kept(waiting), "waiting: {old} {same_session}");
                let restart = prepare_panel_restart(request, &AtomicBool::new(false));
                assert!(restart.error().is_none(), "{:?}", restart.error());
                assert!(board.apply_panel_restart(id, restart));
                wait_until_ready(&mut board, id, if new.is_empty() { kept(started) } else { started });
                board.shutdown_terminal_panels();
            }
        }
    }

    #[test]
    fn cancelled_restart_ends_old_process_without_spawning_replacement() {
        let temp = tempfile::tempdir().expect("tempdir");
        let marker = temp.path().join("second-run.txt");
        let mut board = Board::new();
        let workspace = board.create_workspace("cancel-restart");

        let panel_id = board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Command,
                    command: Some("/bin/sh".into()),
                    args: vec![
                        "-c".into(),
                        format!(
                            "if [ -f '{0}.first' ]; then echo second > '{0}'; else touch '{0}.first'; sleep 60; fi",
                            marker.display()
                        ),
                    ],
                    cwd: Some(temp.path().to_path_buf()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");

        let first_flag = temp.path().join("second-run.txt.first");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !first_flag.is_file() {
            assert!(Instant::now() < deadline, "first run did not start");
            std::thread::sleep(Duration::from_millis(10));
        }

        let request = board
            .begin_panel_restart_presynced(panel_id)
            .expect("begin restart")
            .expect("terminal restart request");
        let cancel = AtomicBool::new(true);
        let restart = prepare_panel_restart(request, &cancel);
        assert!(restart.error().is_none());
        assert!(restart.terminal.is_none());
        std::thread::sleep(Duration::from_millis(50));
        assert!(!marker.exists(), "cancelled restart must not spawn replacement process");
    }
}
