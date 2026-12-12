use std::collections::HashMap;
use std::path::PathBuf;

use crate::agents::AgentStatus;
use crate::error::Result;
use crate::panel::PanelContent;
use crate::runtime_state::{AgentSessionBinding, PanelTemplateRef, RemoteWorkspaceReference, new_local_id};
use crate::ssh::{SshConnection, SshConnectionStatus};
use crate::terminal::{Terminal, TerminalSpawnOptions};
use crate::transcript::PanelTranscript;
use crate::workspace::WorkspaceId;

use super::super::{
    CloudWait, ConversationTextSize, DEFAULT_CELL_HEIGHT, DEFAULT_CELL_WIDTH, DEFAULT_PANEL_SIZE, Panel, PanelId,
    PanelKind, PanelLayout, PanelOptions, PanelResume, PanelView,
};
use super::{
    ResolvedTerminalLaunch, current_unix_millis, default_shell, kitty_keyboard_for_kind,
    prepare_terminal_env_and_replay, resolve_terminal_launch, scrollback_limit_for_kind,
};

struct TerminalPanelBuildArgs {
    id: PanelId,
    local_id: String,
    remote_workspace: Option<RemoteWorkspaceReference>,
    title: String,
    kind: PanelKind,
    view_override: Option<PanelView>,
    conversation_text_size: Option<ConversationTextSize>,
    resume: PanelResume,
    work_resume: crate::agent_work::ResumePolicy,
    position: Option<[f32; 2]>,
    size: Option<[f32; 2]>,
    workspace_id: WorkspaceId,
    session_binding: Option<AgentSessionBinding>,
    template: Option<PanelTemplateRef>,
    has_custom_name: bool,
    launch_command: Option<String>,
    launch_args: Vec<String>,
    launch_cwd: Option<PathBuf>,
    ssh_connection: Option<SshConnection>,
    machine: Option<String>,
    machine_session: Option<String>,
}

/// What a placeholder panel says instead of running its process.
#[derive(Clone, Copy, Debug)]
pub(in crate::panel) enum Placeholder<'a> {
    /// The process could not start; the text is the error.
    RestoreFailure(&'a str),
    /// A newly started panel's process failed to spawn; the text is the error.
    StartFailure(&'a str),
    /// The panel cannot start its process in its working directory.
    WorkingDirectory { path: &'a str, reason: &'a str },
    /// The cloud of the panel does not run it now.
    Cloud(CloudWait),
}

impl<'a> Placeholder<'a> {
    /// What a panel says instead of running in `failure`'s directory.
    pub(in crate::panel) fn for_working_directory(failure: &'a super::UnusableWorkingDirectory) -> Self {
        Self::WorkingDirectory {
            path: &failure.path,
            reason: &failure.reason,
        }
    }
}

pub(in crate::panel) fn placeholder_panel(
    id: PanelId,
    workspace_id: WorkspaceId,
    opts: PanelOptions,
    placeholder: Placeholder<'_>,
) -> Result<Panel> {
    let local_id = opts.local_id.clone().unwrap_or_else(new_local_id);
    let visible = opts.visible;
    let device_identity = (opts.kind == PanelKind::Device)
        .then(|| opts.device_identity.clone())
        .flatten();
    let browser_profile = (opts.kind == PanelKind::Browser).then(|| crate::runtime_state::BrowserProfileState {
        session_id: opts.browser_session_id.clone(),
        root: opts
            .browser_config
            .as_ref()
            .and_then(|config| config.profile_root.clone()),
        backend: opts.browser_config.as_ref().map(|config| config.backend),
        hidden: !visible,
        remote_target: opts.remote_target.clone(),
        host: opts.browser_host.clone(),
        route: opts.browser_config.as_ref().and_then(crate::browser::route::of_config),
    });
    if opts.remote_workspace.is_some() {
        RemoteWorkspaceReference::validate_client_panel(
            &local_id,
            opts.kind,
            &opts.resume,
            opts.session_binding.as_ref(),
        )?;
    }
    let remote_replay = opts.remote_workspace.as_ref().map(|_| {
        let (_, mut replay, _) = prepare_transcript_restore(id, opts.kind, opts.transcript_root.clone(), &local_id);
        replay.extend_from_slice(b"\r\nRemote development has been removed.\r\nThis saved transcript is retained without starting its task locally.\r\nLocal Restart is disabled for this retired remote view.\r\n");
        replay
    });
    let PanelOptions {
        name,
        name_is_custom,
        command,
        args,
        cwd,
        ssh_connection,
        rows,
        cols,
        kind,
        view,
        text_size,
        resume,
        work_resume,
        position,
        size,
        session_binding,
        template,
        remote_workspace,
        machine,
        machine_session,
        ..
    } = opts;

    let saved_ssh_connection = ssh_connection.clone();
    let has_custom_name = name_is_custom.unwrap_or_else(|| name.is_some());
    let title = name.unwrap_or_else(|| default_terminal_title(id, saved_ssh_connection.as_ref()));
    let terminal = if let Some(replay) = remote_replay {
        spawn_remote_snapshot_terminal(id, rows, cols, replay)?
    } else {
        spawn_restore_failure_snapshot_terminal(id, kind, rows, cols, placeholder_replay_bytes(&title, placeholder))?
    };
    let ssh_status = if kind == PanelKind::Ssh {
        Some(SshConnectionStatus::Disconnected)
    } else {
        None
    };

    let mut panel = build_terminal_panel(
        TerminalPanelBuildArgs {
            id,
            local_id,
            remote_workspace,
            title,
            kind,
            view_override: view.filter(|_| kind.conversation_agent_kind().is_some()),
            conversation_text_size: text_size
                .filter(|size| !size.is_auto() && kind.conversation_agent_kind().is_some()),
            resume,
            work_resume,
            position,
            size,
            workspace_id,
            session_binding,
            template,
            has_custom_name,
            launch_command: command,
            launch_args: args,
            launch_cwd: cwd,
            ssh_connection: saved_ssh_connection,
            machine,
            machine_session,
        },
        terminal,
        ssh_status,
    );
    panel.visible = visible;
    panel.disconnected_browser_profile = browser_profile;
    panel.disconnected_device_identity = device_identity;
    Ok(panel)
}

/// The directory this panel cannot start its process in, if any.
///
/// A panel whose directory was renamed or deleted must not keep Horizon's own
/// directory: its agent would work in another repository without a warning.
pub(super) fn working_directory_failure_for(
    id: PanelId,
    kind: PanelKind,
    cwd: Option<&std::path::Path>,
) -> Option<super::UnusableWorkingDirectory> {
    if !super::super::panel_runs_a_local_process(kind) {
        return None;
    }
    let failure = super::usable_working_directory(cwd).err()?;
    tracing::warn!(
        panel_id = id.0,
        directory = %failure.path,
        reason = %failure.reason,
        "panel cannot start in its working directory"
    );
    Some(failure)
}

fn working_directory_failure(id: PanelId, opts: &PanelOptions) -> Option<super::UnusableWorkingDirectory> {
    working_directory_failure_for(id, opts.kind, opts.cwd.as_deref())
}

/// Text shown inside a panel while its background preparation and PTY spawn run.
const STARTING_PANEL_TEXT: &[u8] = b"Starting panel...\r\n";

/// Creates a terminal panel immediately on the UI thread without touching disk
/// or opening a PTY. Its process is prepared and spawned on the coordination
/// worker and swapped in via [`apply_panel_start`].
pub(super) fn waiting_terminal_panel(
    id: PanelId,
    workspace_id: WorkspaceId,
    local_id: String,
    opts: PanelOptions,
) -> Panel {
    let PanelOptions {
        name,
        name_is_custom,
        command,
        args,
        cwd,
        ssh_connection,
        rows,
        cols,
        kind,
        view,
        text_size,
        resume,
        work_resume,
        position,
        size,
        session_binding,
        template,
        machine,
        machine_session,
        ..
    } = opts;
    let has_custom_name = name_is_custom.unwrap_or_else(|| name.is_some());
    let title = name.unwrap_or_else(|| default_terminal_title(id, ssh_connection.as_ref()));
    let ssh_status = (kind == PanelKind::Ssh).then_some(SshConnectionStatus::Connecting);
    let terminal = Terminal::new_starting(
        rows,
        cols,
        scrollback_limit_for_kind(kind),
        kitty_keyboard_for_kind(kind),
        STARTING_PANEL_TEXT,
    );
    let mut panel = build_terminal_panel(
        TerminalPanelBuildArgs {
            id,
            local_id,
            remote_workspace: None,
            title,
            kind,
            view_override: view.filter(|_| kind.conversation_agent_kind().is_some()),
            conversation_text_size: text_size
                .filter(|size| !size.is_auto() && kind.conversation_agent_kind().is_some()),
            resume,
            work_resume,
            position,
            size,
            workspace_id,
            session_binding,
            template,
            has_custom_name,
            launch_command: command,
            launch_args: args,
            launch_cwd: cwd,
            ssh_connection,
            machine,
            machine_session,
        },
        terminal,
        ssh_status,
    );
    panel.starting = true;
    panel
}

/// Swaps a completed background [`super::PanelStart`] into a waiting panel.
/// Returns `false` if the panel is no longer waiting (for example, because it
/// was already restarted), leaving `start` to drop and terminate any orphaned
/// child process off the UI thread.
pub(in crate::panel) fn apply_panel_start(panel: &mut Panel, mut start: super::PanelStart) -> bool {
    if !panel.starting {
        return false;
    }
    panel.starting = false;
    let Some(mut new_terminal) = start.terminal.take() else {
        return false;
    };
    let buffered_input = if let Some(existing) = panel.terminal_mut() {
        let (rows, cols, cell_width, cell_height) = existing.dimensions_and_cell_size();
        new_terminal.resize_immediately(rows, cols, cell_width, cell_height);
        existing.take_pending_start_input()
    } else {
        Vec::new()
    };
    if start.error.is_none() && !buffered_input.is_empty() {
        new_terminal.write_input(&buffered_input);
    }
    let kept_through_restart = new_terminal.kept_through_restart();
    panel.content = PanelContent::Terminal(new_terminal);
    panel
        .conversation
        .reading
        .terminal_replaced(panel.conversation.next_request_seq(), kept_through_restart);
    panel.conversation.reset_generation_tracking();
    if start.session_binding.is_some() {
        panel.session_binding = start.session_binding.take();
    }
    panel.ssh_status = start.ssh_status;
    panel.launched_at_millis = current_unix_millis();
    true
}

/// Replaces a waiting panel's screen with a startup error placeholder when the
/// worker could not return a [`super::PanelStart`] (for example on panic).
/// Returns `false` if the panel is no longer waiting.
pub(in crate::panel) fn fail_panel_start(panel: &mut Panel, error_message: &str) -> bool {
    if !panel.starting {
        return false;
    }
    panel.starting = false;
    let (rows, cols) = panel.terminal().map_or((24, 80), |terminal| {
        let (rows, cols, _, _) = terminal.dimensions_and_cell_size();
        (rows, cols)
    });
    let terminal = Terminal::new_static(
        rows,
        cols,
        scrollback_limit_for_kind(panel.kind),
        kitty_keyboard_for_kind(panel.kind),
        &placeholder_replay_bytes(&panel.title, Placeholder::StartFailure(error_message)),
        true,
    );
    panel.content = PanelContent::Terminal(terminal);
    if panel.kind == PanelKind::Ssh {
        panel.ssh_status = Some(SshConnectionStatus::Disconnected);
    }
    true
}

pub(super) fn spawn_terminal(
    id: PanelId,
    workspace_id: WorkspaceId,
    local_id: String,
    opts: PanelOptions,
) -> Result<Panel> {
    if let Some(failure) = working_directory_failure(id, &opts) {
        return placeholder_panel(id, workspace_id, opts, Placeholder::for_working_directory(&failure));
    }
    let (transcript, mut replay_bytes, had_persisted_transcript_state) =
        prepare_transcript_restore(id, opts.kind, opts.transcript_root.clone(), &local_id);
    let resolved_launch = resolve_spawn_launch(id, &opts, transcript.as_ref());
    let PanelOptions {
        name,
        name_is_custom,
        command,
        args,
        cwd,
        ssh_connection,
        rows,
        cols,
        kind,
        view,
        text_size,
        resume,
        work_resume,
        position,
        size,
        template,
        restore_as_disconnected_snapshot,
        is_restore,
        launch_wrapper,
        machine,
        machine_session,
        ..
    } = opts;

    let saved_command = command.clone();
    let saved_args = args.clone();
    let saved_cwd = cwd.clone();
    let saved_ssh_connection = ssh_connection.clone();
    let ResolvedTerminalLaunch {
        session_binding,
        program,
        mut launch_args,
    } = resolved_launch;
    let has_custom_name = name_is_custom.unwrap_or_else(|| name.is_some());
    let title = name.unwrap_or_else(|| default_terminal_title(id, saved_ssh_connection.as_ref()));
    let initial_ssh_status = (kind == PanelKind::Ssh).then_some(SshConnectionStatus::Connecting);
    let mut env = prepare_terminal_env_and_replay(
        kind,
        &local_id,
        saved_command.is_none(),
        saved_ssh_connection.as_ref(),
        machine.as_deref(),
        &mut replay_bytes,
    );
    let work_plan = crate::agent_work::WorkLaunch {
        panel: &local_id,
        kind,
        policy: &work_resume,
        cwd: saved_cwd.as_deref(),
        session_id: session_binding.as_ref().map(|binding| binding.session_id.as_str()),
        default_command: saved_command.is_none(),
    }
    .start(&program, is_restore, saved_args.is_empty(), &mut launch_args, &mut env);
    let panel_args = TerminalPanelBuildArgs {
        id,
        local_id,
        remote_workspace: None,
        title,
        kind,
        view_override: view.filter(|_| kind.conversation_agent_kind().is_some()),
        conversation_text_size: text_size.filter(|size| !size.is_auto() && kind.conversation_agent_kind().is_some()),
        resume,
        work_resume,
        position,
        size,
        workspace_id,
        session_binding,
        template,
        has_custom_name,
        launch_command: saved_command,
        launch_args: saved_args,
        launch_cwd: saved_cwd,
        ssh_connection: saved_ssh_connection,
        machine,
        machine_session,
    };
    if restore_as_disconnected_snapshot && panel_args.kind == PanelKind::Ssh && had_persisted_transcript_state {
        return spawn_disconnected_ssh_snapshot_panel(panel_args, rows, cols, replay_bytes);
    }
    // The wrapper runs the resolved program, so the program starts inside it.
    let (program, launch_args) = apply_launch_wrapper(&launch_wrapper, program, launch_args);
    let mut terminal = spawn_live_terminal(id, kind, program, launch_args, cwd, rows, cols, replay_bytes, env)?;
    terminal.work_owner = work_plan.owner;
    terminal.work_continuation = work_plan.state;
    tracing::info!("created panel '{}' (id={})", panel_args.title, panel_args.id.0);
    Ok(build_terminal_panel(panel_args, terminal, initial_ssh_status))
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper mirrors TerminalSpawnOptions fields to keep spawn_terminal concise"
)]
fn spawn_live_terminal(
    id: PanelId,
    kind: PanelKind,
    program: String,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
    replay_bytes: Vec<u8>,
    env: HashMap<String, String>,
) -> Result<Terminal> {
    Terminal::spawn(TerminalSpawnOptions {
        program,
        args,
        cwd,
        rows,
        cols,
        cell_width: DEFAULT_CELL_WIDTH,
        cell_height: DEFAULT_CELL_HEIGHT,
        scrollback_limit: scrollback_limit_for_kind(kind),
        window_id: id.0,
        replay_bytes,
        env,
        kitty_keyboard: kitty_keyboard_for_kind(kind),
    })
}

pub(super) fn apply_launch_wrapper(
    launch_wrapper: &[String],
    program: String,
    launch_args: Vec<String>,
) -> (String, Vec<String>) {
    match launch_wrapper.split_first() {
        Some((wrapper, wrapper_args)) => {
            let mut args = wrapper_args.to_vec();
            args.push(program);
            args.extend(launch_args);
            (wrapper.clone(), args)
        }
        None => (program, launch_args),
    }
}

fn resolve_spawn_launch(
    id: PanelId,
    opts: &PanelOptions,
    transcript: Option<&PanelTranscript>,
) -> ResolvedTerminalLaunch {
    resolve_terminal_launch(
        id,
        opts.kind,
        &opts.resume,
        opts.name.as_deref(),
        opts.command.clone(),
        opts.args.clone(),
        opts.ssh_connection.clone(),
        opts.session_binding.clone(),
        opts.cwd.as_ref(),
        transcript,
        opts.is_restore,
    )
}

fn spawn_remote_snapshot_terminal(id: PanelId, rows: u16, cols: u16, replay_bytes: Vec<u8>) -> Result<Terminal> {
    let (program, args) = ("/bin/sh", vec!["-c".into(), "exit".into()]);
    Terminal::spawn_snapshot(TerminalSpawnOptions {
        program: program.into(),
        args,
        cwd: None,
        rows,
        cols,
        cell_width: DEFAULT_CELL_WIDTH,
        cell_height: DEFAULT_CELL_HEIGHT,
        scrollback_limit: scrollback_limit_for_kind(PanelKind::Ssh),
        window_id: id.0,
        replay_bytes,
        env: HashMap::new(),
        kitty_keyboard: false,
    })
}

fn spawn_restore_failure_snapshot_terminal(
    id: PanelId,
    kind: PanelKind,
    rows: u16,
    cols: u16,
    replay_bytes: Vec<u8>,
) -> Result<Terminal> {
    let (program, args) = disconnected_snapshot_launch_command();
    let mut terminal = Terminal::spawn_snapshot(TerminalSpawnOptions {
        program,
        args,
        cwd: None,
        rows,
        cols,
        cell_width: DEFAULT_CELL_WIDTH,
        cell_height: DEFAULT_CELL_HEIGHT,
        scrollback_limit: scrollback_limit_for_kind(kind),
        window_id: id.0,
        replay_bytes,
        env: HashMap::new(),
        kitty_keyboard: kitty_keyboard_for_kind(kind),
    })?;
    // Its shell exits at once; the PTY goes with it and the replayed screen stays.
    terminal.release_when_exited();
    Ok(terminal)
}

/// The terminal of a placeholder for `panel` that says `placeholder`.
pub(in crate::panel) fn placeholder_terminal(
    panel: &Panel,
    rows: u16,
    cols: u16,
    placeholder: Placeholder<'_>,
) -> Result<Terminal> {
    spawn_restore_failure_snapshot_terminal(
        panel.id,
        panel.kind,
        rows,
        cols,
        placeholder_replay_bytes(&panel.title, placeholder),
    )
}

pub(super) fn placeholder_replay_bytes(title: &str, placeholder: Placeholder<'_>) -> Vec<u8> {
    match placeholder {
        Placeholder::RestoreFailure(error_message) => format!(
            concat!(
                "Horizon could not restore this panel.\r\n\r\n",
                "Panel: {title}\r\n",
                "Error: {error_message}\r\n\r\n",
                "Fix the command or binary, then restart the panel.\r\n"
            ),
            title = title,
            error_message = error_message
        ),
        Placeholder::StartFailure(error_message) => format!(
            concat!(
                "Horizon could not start this panel.\r\n\r\n",
                "Panel: {title}\r\n",
                "Error: {error_message}\r\n\r\n",
                "Fix the command or binary, then restart the panel.\r\n"
            ),
            title = title,
            error_message = error_message
        ),
        Placeholder::WorkingDirectory { path, reason } => format!(
            concat!(
                "Horizon could not start this panel.\r\n\r\n",
                "Panel: {title}\r\n",
                "Directory: {path}\r\n",
                "Reason: {reason}\r\n\r\n",
                "Set the directory of this workspace, then restart the panel.\r\n"
            ),
            title = title,
            path = path,
            reason = reason
        ),
        Placeholder::Cloud(CloudWait::Unsupported) => format!(
            concat!(
                "Cloud workspaces are retired in Horizon.\r\n\r\n",
                "Panel: {title}\r\n",
                "Remote processes continue independently on the worker.\r\n\r\n",
                "You can close this panel.\r\n"
            ),
            title = title
        ),
    }
    .into_bytes()
}

fn spawn_disconnected_snapshot_terminal(id: PanelId, rows: u16, cols: u16, replay_bytes: Vec<u8>) -> Result<Terminal> {
    let (program, args) = disconnected_snapshot_launch_command();
    Terminal::spawn_snapshot(TerminalSpawnOptions {
        program,
        args,
        cwd: None,
        rows,
        cols,
        cell_width: DEFAULT_CELL_WIDTH,
        cell_height: DEFAULT_CELL_HEIGHT,
        scrollback_limit: scrollback_limit_for_kind(PanelKind::Ssh),
        window_id: id.0,
        replay_bytes,
        env: HashMap::new(),
        kitty_keyboard: kitty_keyboard_for_kind(PanelKind::Ssh),
    })
}

pub(super) fn disconnected_snapshot_launch_command() -> (String, Vec<String>) {
    (default_shell(), vec!["-c".to_string(), "exit".to_string()])
}

fn spawn_disconnected_ssh_snapshot_panel(
    panel_args: TerminalPanelBuildArgs,
    rows: u16,
    cols: u16,
    replay_bytes: Vec<u8>,
) -> Result<Panel> {
    let terminal = spawn_disconnected_snapshot_terminal(panel_args.id, rows, cols, replay_bytes)?;
    tracing::info!(
        "restored disconnected ssh snapshot '{}' (id={})",
        panel_args.title,
        panel_args.id.0
    );
    Ok(build_terminal_panel(
        panel_args,
        terminal,
        Some(SshConnectionStatus::Disconnected),
    ))
}

fn build_terminal_panel(
    panel_args: TerminalPanelBuildArgs,
    terminal: Terminal,
    ssh_status: Option<SshConnectionStatus>,
) -> Panel {
    let TerminalPanelBuildArgs {
        id,
        local_id,
        remote_workspace,
        title,
        kind,
        view_override,
        conversation_text_size,
        resume,
        work_resume,
        position,
        size,
        workspace_id,
        session_binding,
        template,
        has_custom_name,
        launch_command,
        launch_args,
        launch_cwd,
        ssh_connection,
        machine,
        machine_session,
    } = panel_args;
    Panel {
        id,
        local_id,
        remote_workspace,
        title,
        kind,
        resume,
        work_resume,
        layout: PanelLayout {
            position: position.unwrap_or_default(),
            size: size.unwrap_or(DEFAULT_PANEL_SIZE),
        },
        visible: true,
        workspace_id,
        content: PanelContent::Terminal(terminal),
        transient: false,
        disconnected_browser_profile: None,
        disconnected_device_identity: None,
        cloud_wait: None,
        session_binding,
        template,
        launched_at_millis: current_unix_millis(),
        has_custom_name,
        had_recent_output: false,
        had_recent_browser_output: false,
        agent_status: AgentStatus::default(),
        last_output_at_millis: None,
        terminal_title: String::new(),
        launch_command,
        launch_args,
        launch_cwd,
        ssh_connection,
        machine,
        machine_session,
        ssh_status,
        ssh_reconnect_attempt: 0,
        ssh_connected_at_millis: None,
        ssh_exit_recorded: false,
        ssh_end: None,
        starting: false,
        conversation: super::super::conversation::ConversationSource::new(id, kind),
        view_override,
        conversation_text_size,
        conversation_view_entered: false,
    }
}

pub(super) fn default_terminal_title(id: PanelId, ssh_connection: Option<&SshConnection>) -> String {
    ssh_connection.map_or_else(
        || format!("Terminal {}", id.0),
        |connection| format!("SSH: {}", connection.display_label()),
    )
}

pub(super) fn prepare_transcript_restore(
    id: PanelId,
    kind: PanelKind,
    transcript_root: Option<PathBuf>,
    local_id: &str,
) -> (Option<PanelTranscript>, Vec<u8>, bool) {
    let mut transcript = PanelTranscript::for_panel(kind, transcript_root, local_id);
    let had_persisted_state = transcript.as_ref().is_some_and(PanelTranscript::has_persisted_state);
    let replay_bytes = if let Some(active_transcript) = transcript.as_ref() {
        match active_transcript.prepare_replay_bytes() {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(
                    panel_id = id.0,
                    kind = ?kind,
                    "failed to prepare persisted transcript: {error}"
                );
                transcript = None;
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    (transcript, replay_bytes, had_persisted_state)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{apply_panel_start, waiting_terminal_panel};
    use crate::panel::conversation::ConversationWorker;
    use crate::panel::spawn::PanelStart;
    use crate::panel::{PanelId, PanelKind, PanelOptions};
    use crate::terminal::Terminal;
    use crate::workspace::WorkspaceId;

    #[test]
    fn apply_panel_start_resets_conversation_generation_tracking_on_same_size_swap() {
        let opts = PanelOptions {
            kind: PanelKind::Claude,
            rows: 30,
            cols: 120,
            ..PanelOptions::default()
        };
        let mut panel = waiting_terminal_panel(PanelId(1), WorkspaceId(1), "p-1".to_string(), opts);
        let worker = ConversationWorker::new();
        let now = Instant::now();

        // Populate last_submitted_generation on the placeholder terminal (generation 0).
        panel.update_conversation_at(&worker, true, true, now);
        assert_eq!(panel.terminal().expect("placeholder terminal").content_generation(), 0);

        // Swap in a fresh terminal already sized to the exact same 30x120 grid
        // (so resize_immediately does not bump its generation from 0).
        let live_terminal = Terminal::new_static(30, 120, 100, false, "❯ hello\r\n● hi\r\n".as_bytes(), false);
        assert_eq!(live_terminal.content_generation(), 0);
        let applied = apply_panel_start(
            &mut panel,
            PanelStart {
                terminal: Some(live_terminal),
                session_binding: None,
                ssh_status: None,
                error: None,
            },
        );
        assert!(applied);
        assert!(
            !panel
                .conversation()
                .is_settled(panel.terminal().expect("live terminal")),
            "terminal swap must clear stale generation tracking so live content is not skipped"
        );
    }
}
