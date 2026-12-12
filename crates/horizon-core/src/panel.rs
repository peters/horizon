pub mod conversation;
mod lifecycle;
mod spawn;
mod ssh_state;
pub(crate) mod termination;
mod work_resume;

pub use conversation::{ConversationTextSize, PanelView, ReadingPosition, ReadingTarget};
pub use ssh_state::SshConnectionEnd;

use std::borrow::Cow;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::agent_definition;
use crate::agent_work::ResumePolicy;
use crate::agents::{AGENT_WORKING_SCAN_ROWS, AgentStatus, detect_agent_status_from_bottom_lines};
use crate::browser::BrowserPanelState;
use crate::error::Result;
use crate::runtime_state::{AgentSessionBinding, PanelTemplateRef, RemoteWorkspaceReference};
use crate::ssh::{SshConnection, SshConnectionStatus};
use crate::terminal::Terminal;
use crate::workspace::WorkspaceId;

pub const SYNC_PLACEHOLDER_MESSAGE: &str = "Synced placeholder (live mirror unavailable for this panel type)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPlaceholderState {
    pub kind_label: String,
    pub message: String,
}

impl SyncPlaceholderState {
    #[must_use]
    pub fn new(kind_label: impl Into<String>) -> Self {
        Self {
            kind_label: kind_label.into(),
            message: SYNC_PLACEHOLDER_MESSAGE.into(),
        }
    }
}

pub enum PanelContent {
    Terminal(Terminal),
    Browser(Box<BrowserPanelState>),
    Device(crate::DevicePanelState),
    SyncPlaceholder(SyncPlaceholderState),
}

impl PanelContent {
    #[must_use]
    pub fn device(&self) -> Option<&crate::DevicePanelState> {
        match self {
            Self::Device(device) => Some(device),
            Self::Terminal(_) | Self::Browser(_) | Self::SyncPlaceholder(_) => None,
        }
    }

    #[must_use]
    pub fn terminal(&self) -> Option<&Terminal> {
        match self {
            Self::Terminal(t) => Some(t),
            Self::Browser(_) | Self::Device(_) | Self::SyncPlaceholder(_) => None,
        }
    }

    pub fn terminal_mut(&mut self) -> Option<&mut Terminal> {
        match self {
            Self::Terminal(t) => Some(t),
            Self::Browser(_) | Self::Device(_) | Self::SyncPlaceholder(_) => None,
        }
    }

    #[must_use]
    pub fn browser(&self) -> Option<&BrowserPanelState> {
        match self {
            Self::Browser(b) => Some(b),
            Self::Terminal(_) | Self::Device(_) | Self::SyncPlaceholder(_) => None,
        }
    }

    pub fn browser_mut(&mut self) -> Option<&mut BrowserPanelState> {
        match self {
            Self::Browser(b) => Some(b),
            Self::Terminal(_) | Self::Device(_) | Self::SyncPlaceholder(_) => None,
        }
    }

    #[must_use]
    pub fn sync_placeholder(&self) -> Option<&SyncPlaceholderState> {
        match self {
            Self::SyncPlaceholder(placeholder) => Some(placeholder),
            Self::Terminal(_) | Self::Browser(_) | Self::Device(_) => None,
        }
    }
}

pub(crate) use self::spawn::default_shell;
#[cfg(test)]
use self::spawn::{
    AgentLaunchContext, kitty_keyboard_for_kind, platform_default_shell, resolve_launch_command,
    scrollback_limit_for_kind,
};
pub use self::spawn::{
    NAMED_SECRETS_LATE_LINE, PanelRestart, PanelStart, RestartRequest, StartRequest, bounded_terminal_grid,
    browser_actor, current_unix_millis, prepare_panel_restart, prepare_panel_start, receives_named_secrets,
};
#[cfg(test)]
pub(crate) use self::spawn::{agent_env_for_panel, launch_command_for_test};
use self::spawn::{
    apply_panel_restart, apply_panel_start, begin_panel_restart_presynced, fail_panel_start, spawn_panel,
    spawn_waiting_panel,
};

const DEFAULT_CELL_WIDTH: u16 = 8;
const DEFAULT_CELL_HEIGHT: u16 = 17;

pub const DEFAULT_PANEL_SIZE: [f32; 2] = [520.0, 340.0];
/// Lines of terminal scrollback kept for a shell, SSH, command, or agent panel.
pub const PANEL_SCROLLBACK_LIMIT: usize = 24_000;
const DEFAULT_PANEL_SCROLLBACK_LIMIT: usize = PANEL_SCROLLBACK_LIMIT;
const AGENT_PANEL_SCROLLBACK_LIMIT: usize = PANEL_SCROLLBACK_LIMIT;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PanelId(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelKind {
    #[default]
    Shell,
    Ssh,
    Codex,
    Claude,
    OpenCode,
    Agy,
    KiloCode,
    Pi,
    Grok,
    Command,
    Browser,
    Device,
}

impl PanelKind {
    #[must_use]
    pub fn is_agent(self) -> bool {
        agent_definition(self).is_some()
    }

    #[must_use]
    pub fn supports_session_binding(self) -> bool {
        agent_definition(self).is_some_and(crate::AgentDefinition::supports_session_binding)
    }

    #[must_use]
    pub fn requires_exact_session_validation(self) -> bool {
        agent_definition(self).is_some_and(crate::AgentDefinition::requires_exact_session_validation)
    }

    #[must_use]
    pub fn display_name(self) -> &'static str {
        if let Some(definition) = agent_definition(self) {
            return definition.display_name;
        }

        match self {
            Self::Shell => "Shell",
            Self::Ssh => "SSH",
            Self::Command => "Command",
            Self::Browser => "Browser",
            Self::Device => "Device",
            Self::Codex | Self::Claude | Self::OpenCode | Self::Agy | Self::KiloCode | Self::Pi | Self::Grok => {
                unreachable!()
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
pub enum PanelResume {
    #[default]
    #[serde(rename = "fresh")]
    Fresh,
    #[serde(rename = "last")]
    Last,
    #[serde(rename = "session")]
    Session { session_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelLayout {
    pub position: [f32; 2],
    pub size: [f32; 2],
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0],
            size: DEFAULT_PANEL_SIZE,
        }
    }
}

pub struct PanelOptions {
    pub device_identity: Option<crate::browser::manifest::device::DeviceIdentity>,
    pub device_input: crate::DeviceInput,
    pub name: Option<String>,
    /// Whether `name` was explicitly chosen by the user. `None` preserves
    /// the legacy behavior of treating every supplied name as custom.
    pub name_is_custom: Option<bool>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub ssh_connection: Option<SshConnection>,
    pub rows: u16,
    pub cols: u16,
    pub kind: PanelKind,
    /// Explicit view choice for an agent panel; `None` uses the default for the
    /// panel kind and feature flag.
    pub view: Option<PanelView>,
    /// Explicit Conversation text size for an agent panel; `None` means Auto (100 %).
    pub text_size: Option<conversation::ConversationTextSize>,
    pub resume: PanelResume,
    pub work_resume: ResumePolicy,
    pub position: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    /// Whether the panel participates in layout, rendering, and input.
    pub visible: bool,
    pub local_id: Option<String>,
    pub remote_workspace: Option<RemoteWorkspaceReference>,
    pub session_binding: Option<AgentSessionBinding>,
    pub template: Option<PanelTemplateRef>,
    /// Active `browser` config section, so spawn honors `--config` and
    /// in-memory config edits instead of re-reading the default path.
    pub browser_config: Option<crate::browser::BrowserConfig>,
    /// Stable profile identity shared by explicitly duplicated browser pages.
    pub browser_session_id: Option<String>,
    /// Let the browser host that the settings name decide the backend of this
    /// panel. Only a panel that the person creates from the preset picker sets
    /// it: a page that an agent asks for, a page of a local profile that a panel
    /// duplicates and a saved panel keep the backend that their caller chose.
    pub follows_browser_host: bool,
    /// Run the browser panel at a remote grid with this prepared request
    /// instead of launching a local browser.
    pub remote_session: Option<browserctl_core::RemoteSessionRequest>,
    /// Configured remote target name for a browser panel restored from a
    /// previous run; it comes back stopped because its session ended then.
    pub remote_target: Option<String>,
    /// The browser host and profile that served a browser panel restored from a
    /// previous run. The panel comes back on that host, not on the local browser
    /// and not on the host that the settings of today name.
    pub browser_host: Option<crate::runtime_state::BrowserHostState>,
    pub transcript_root: Option<PathBuf>,
    pub restore_as_disconnected_snapshot: bool,
    /// True when this panel is being restored from persisted state rather
    /// than newly added; continue-style agents only reconnect on restore.
    pub is_restore: bool,
    /// A command line the terminal's program runs under, such as a systemd scope
    /// that holds every process the program starts; empty for none.
    pub launch_wrapper: Vec<String>,
    /// Name of the catalog/registered machine this panel connects to, when placed on one.
    pub machine: Option<String>,
    /// Deterministic `tmux` session name owned by this panel on its remote machine.
    pub machine_session: Option<String>,
}

impl Default for PanelOptions {
    fn default() -> Self {
        Self {
            device_identity: None,
            device_input: crate::DeviceInput::default(),
            name: None,
            name_is_custom: None,
            command: None,
            args: Vec::new(),
            cwd: None,
            ssh_connection: None,
            rows: 24,
            cols: 80,
            kind: PanelKind::default(),
            view: None,
            text_size: None,
            resume: PanelResume::default(),
            work_resume: ResumePolicy::default(),
            position: None,
            size: None,
            visible: true,
            local_id: None,
            remote_workspace: None,
            session_binding: None,
            template: None,
            browser_config: None,
            browser_session_id: None,
            follows_browser_host: false,
            remote_session: None,
            remote_target: None,
            browser_host: None,
            transcript_root: None,
            restore_as_disconnected_snapshot: false,
            is_restore: false,
            launch_wrapper: Vec::new(),
            machine: None,
            machine_session: None,
        }
    }
}

/// Whether a panel of `kind` runs its process on this computer, where its working
/// directory decides where that process starts. A remote panel starts a shell
/// elsewhere, so a local directory that no longer exists must not stop it.
fn panel_runs_a_local_process(kind: PanelKind) -> bool {
    kind != PanelKind::Ssh
}

impl PanelOptions {
    #[cfg(test)]
    #[must_use]
    pub(crate) fn runs_a_local_process(&self) -> bool {
        panel_runs_a_local_process(self.kind)
    }

    /// Whether creating this panel defers preparation and PTY spawning to a
    /// background worker instead of running synchronously on the UI thread.
    #[must_use]
    pub(crate) fn waits_for_its_start(&self) -> bool {
        !matches!(self.kind, PanelKind::Browser | PanelKind::Device) && self.remote_workspace.is_none()
    }
}

/// Why a restored member panel of a legacy cloud does not run its process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudWait {
    /// Cloud workspaces are retired. Remote processes continue independently on the worker.
    Unsupported,
}

pub struct Panel {
    pub id: PanelId,
    pub local_id: String,
    remote_workspace: Option<RemoteWorkspaceReference>,
    pub title: String,
    pub terminal_title: String,
    pub kind: PanelKind,
    pub resume: PanelResume,
    pub work_resume: ResumePolicy,
    pub layout: PanelLayout,
    pub visible: bool,
    /// Horizon neither saves nor restores this panel, such as a setup agent's hidden
    /// panel whose arguments hold its task: a restart must not run it again unseen.
    pub transient: bool,
    pub workspace_id: WorkspaceId,
    pub content: PanelContent,
    /// Preserve browser identity while an inert restore placeholder awaits its remote worker.
    pub(crate) disconnected_browser_profile: Option<crate::runtime_state::BrowserProfileState>,
    pub(crate) disconnected_device_identity: Option<crate::browser::manifest::device::DeviceIdentity>,
    /// What this panel says while its cloud does not run it; `None` for any other panel.
    cloud_wait: Option<CloudWait>,
    pub session_binding: Option<AgentSessionBinding>,
    pub template: Option<PanelTemplateRef>,
    pub launched_at_millis: i64,
    has_custom_name: bool,
    /// Set by `process_output` each frame; read by agent status detection to skip
    /// the expensive `last_lines_text` scan for panels without new content.
    pub(crate) had_recent_output: bool,
    /// Set by `process_output` each frame for browser panels so the UI can gate
    /// fast repaints on whether the active browser was actually drawn.
    pub(crate) had_recent_browser_output: bool,
    /// Working/idle state of the agent TUI, refreshed by
    /// `Board::update_agent_status` from the terminal's working indicator.
    pub(crate) agent_status: AgentStatus,
    last_output_at_millis: Option<i64>,
    /// Original launch command (for persistence).
    pub launch_command: Option<String>,
    /// Original launch args (for persistence).
    pub launch_args: Vec<String>,
    /// Working directory (for persistence).
    pub launch_cwd: Option<PathBuf>,
    /// Structured SSH connection metadata, when this is an SSH panel.
    pub ssh_connection: Option<SshConnection>,
    pub(crate) machine: Option<String>,
    pub(crate) machine_session: Option<String>,
    /// UI-facing SSH connection status for panels that remain visible after exit.
    pub ssh_status: Option<SshConnectionStatus>,
    ssh_reconnect_attempt: u32,
    ssh_connected_at_millis: Option<i64>,
    ssh_exit_recorded: bool,
    ssh_end: Option<SshConnectionEnd>,
    /// True while a background worker is preparing and spawning this panel's terminal.
    starting: bool,
    /// Per-panel conversation source updated asynchronously on a background worker.
    conversation: conversation::ConversationSource,
    /// Explicit view override chosen by the user for this panel, if any.
    pub(super) view_override: Option<PanelView>,
    /// Explicit Conversation view text size chosen for this panel; `None` means Auto.
    pub(super) conversation_text_size: Option<conversation::ConversationTextSize>,
    /// Monotonic latch set to `true` once this panel's effective view is
    /// Conversation during this session (not persisted across restarts).
    pub(super) conversation_view_entered: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelProcessActivity {
    /// New terminal-grid output that may require agent scanning.
    pub terminal: bool,
    /// Browser state/frame activity that requires repainting but must not
    /// trigger terminal-grid scans.
    pub browser: bool,
    /// The terminal answered a program query, so the program may wait for
    /// its next answer even when the panel is not on the screen.
    pub answered_query: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelProcessOutput {
    pub activity: PanelProcessActivity,
    pub cwd_changed: bool,
    pub persisted_state_changed: bool,
}

impl Panel {
    /// Execution identity is independent of the panel's visual workspace.
    #[must_use]
    pub fn remote_workspace(&self) -> Option<&RemoteWorkspaceReference> {
        self.remote_workspace.as_ref()
    }

    /// Convenience accessor for the terminal content (if this panel holds one).
    #[must_use]
    pub fn terminal(&self) -> Option<&Terminal> {
        self.content.terminal()
    }

    /// Mutable accessor for the terminal content.
    pub fn terminal_mut(&mut self) -> Option<&mut Terminal> {
        self.content.terminal_mut()
    }

    #[must_use]
    pub const fn had_recent_output(&self) -> bool {
        self.had_recent_output
    }

    #[must_use]
    pub const fn had_recent_browser_output(&self) -> bool {
        self.had_recent_browser_output
    }

    /// Timestamp of the most recent terminal output or working indicator, in Unix milliseconds.
    #[must_use]
    pub const fn last_output_at_millis(&self) -> Option<i64> {
        self.last_output_at_millis
    }

    #[must_use]
    pub fn had_recent_output_within(&self, window: Duration) -> bool {
        let window_millis = i64::try_from(window.as_millis()).unwrap_or(i64::MAX);
        self.last_output_at_millis
            .is_some_and(|last_output| current_unix_millis().saturating_sub(last_output) <= window_millis)
    }

    #[must_use]
    pub const fn agent_status(&self) -> AgentStatus {
        self.agent_status
    }

    pub fn set_agent_status(&mut self, status: AgentStatus) {
        self.agent_status = status;
        if status == AgentStatus::Working {
            self.last_output_at_millis = Some(current_unix_millis());
        }
    }

    /// Convenience accessor for the browser content (if this panel holds one).
    #[must_use]
    pub fn browser(&self) -> Option<&crate::browser::BrowserPanelState> {
        self.content.browser()
    }

    /// Preserve the selected engine even while a remote browser view is disconnected.
    #[must_use]
    pub fn browser_backend(&self) -> Option<crate::browser::BackendKind> {
        self.browser()
            .map(crate::browser::BrowserPanelState::backend)
            .or_else(|| {
                self.disconnected_browser_profile
                    .as_ref()
                    .and_then(|profile| profile.backend)
            })
    }

    /// Preserve remote identity while the view is a disconnected snapshot.
    #[must_use]
    pub fn browser_remote_target(&self) -> Option<&str> {
        self.browser()
            .and_then(crate::browser::BrowserPanelState::remote_target)
            .or_else(|| self.disconnected_browser_profile.as_ref()?.remote_target.as_deref())
    }

    /// Mutable accessor for the browser content.
    pub fn browser_mut(&mut self) -> Option<&mut crate::browser::BrowserPanelState> {
        self.content.browser_mut()
    }

    /// The read-only device viewer target, when this is a device panel.
    #[must_use]
    pub fn device(&self) -> Option<&crate::DevicePanelState> {
        (self.kind == PanelKind::Device)
            .then(|| self.content.device())
            .flatten()
    }

    /// Read-only synced placeholder state when live mirroring is unavailable for this panel type.
    #[must_use]
    pub fn sync_placeholder(&self) -> Option<&SyncPlaceholderState> {
        self.content.sync_placeholder()
    }

    /// Supplied machine labels survive an inert cloud restore placeholder.
    #[must_use]
    pub fn device_identity(&self) -> Option<&crate::browser::manifest::device::DeviceIdentity> {
        self.device()
            .and_then(|device| device.identity.as_ref())
            .or(self.disconnected_device_identity.as_ref())
    }
}

impl Panel {
    /// Whether a background worker is still preparing and spawning this panel's process.
    #[must_use]
    pub const fn is_starting(&self) -> bool {
        self.starting
    }

    /// Spawn a new panel — terminal, browser, or VNC device viewer.
    ///
    /// # Errors
    ///
    /// Returns an error if the terminal runtime cannot be created.
    pub fn spawn(id: PanelId, workspace_id: WorkspaceId, opts: PanelOptions) -> Result<Self> {
        spawn_panel(id, workspace_id, opts)
    }

    /// Create a panel immediately without touching disk or opening a PTY for
    /// terminal/agent panels; its process is started asynchronously via
    /// [`prepare_panel_start`] and attached with [`Self::apply_start`].
    ///
    /// # Errors
    ///
    /// Returns an error if a non-deferred panel cannot be created or the panel's
    /// saved session is currently being deleted.
    pub fn spawn_waiting(id: PanelId, workspace_id: WorkspaceId, opts: PanelOptions) -> Result<Self> {
        spawn_waiting_panel(id, workspace_id, opts)
    }

    /// Swap a completed background [`PanelStart`] into this waiting panel.
    /// Returns `false` if the panel is no longer waiting.
    pub fn apply_start(&mut self, start: PanelStart) -> bool {
        apply_panel_start(self, start)
    }

    /// Begin an asynchronous restart without reading disk or waiting for the
    /// previous process on the calling thread.
    ///
    /// # Errors
    ///
    /// Returns an error if this panel is a retired remote task or a requested
    /// work-resume continuation is no longer valid.
    pub fn begin_restart_presynced(&mut self) -> Result<Option<RestartRequest>> {
        begin_panel_restart_presynced(self)
    }

    /// Swap a completed background [`PanelRestart`] into this waiting panel.
    /// Returns `false` if the panel is no longer waiting.
    pub fn apply_restart(&mut self, restart: PanelRestart) -> bool {
        apply_panel_restart(self, restart)
    }

    /// Show a startup error placeholder in this panel when the background start
    /// could not produce a [`PanelStart`]. Returns `false` if the panel is no
    /// longer waiting.
    pub fn fail_start(&mut self, error_message: &str) -> bool {
        fail_panel_start(self, error_message)
    }

    /// Wrap existing content without opening a PTY or browser driver.
    #[must_use]
    pub fn from_content(id: PanelId, workspace_id: WorkspaceId, kind: PanelKind, content: PanelContent) -> Self {
        Self {
            id,
            local_id: format!("panel-{}", id.0),
            remote_workspace: None,
            title: kind.display_name().to_string(),
            terminal_title: String::new(),
            kind,
            resume: PanelResume::Fresh,
            work_resume: ResumePolicy::default(),
            layout: PanelLayout::default(),
            visible: true,
            workspace_id,
            content,
            transient: false,
            disconnected_browser_profile: None,
            disconnected_device_identity: None,
            cloud_wait: None,
            session_binding: None,
            template: None,
            launched_at_millis: 0,
            has_custom_name: false,
            had_recent_output: false,
            had_recent_browser_output: false,
            agent_status: AgentStatus::default(),
            last_output_at_millis: None,
            launch_command: None,
            launch_args: Vec::new(),
            launch_cwd: None,
            ssh_connection: None,
            machine: None,
            machine_session: None,
            ssh_status: None,
            ssh_reconnect_attempt: 0,
            ssh_connected_at_millis: None,
            ssh_exit_recorded: false,
            ssh_end: None,
            starting: false,
            conversation: conversation::ConversationSource::new(id, kind),
            view_override: None,
            conversation_text_size: None,
            conversation_view_entered: false,
        }
    }

    /// Build a terminal-backed placeholder for a panel that failed to restore.
    ///
    /// # Errors
    ///
    /// Returns an error if the placeholder terminal runtime cannot be created.
    pub fn restore_failure(
        id: PanelId,
        workspace_id: WorkspaceId,
        opts: PanelOptions,
        error_message: &str,
    ) -> Result<Self> {
        spawn::placeholder_panel(
            id,
            workspace_id,
            opts,
            spawn::Placeholder::RestoreFailure(error_message),
        )
    }

    /// Build a placeholder for a restored member of a legacy cloud that does not run locally.
    ///
    /// # Errors
    ///
    /// Returns an error if the placeholder terminal runtime cannot be created.
    pub fn cloud_placeholder(
        id: PanelId,
        workspace_id: WorkspaceId,
        opts: PanelOptions,
        wait: CloudWait,
    ) -> Result<Self> {
        let mut panel = spawn::placeholder_panel(id, workspace_id, opts, spawn::Placeholder::Cloud(wait))?;
        panel.cloud_wait = Some(wait);
        Ok(panel)
    }

    /// Follow the new directory of this workspace.
    ///
    /// A panel that runs in the directory of its workspace keeps that directory
    /// when the person sets another one. A panel with its own directory keeps
    /// its own directory. A panel that could not start says to set the directory
    /// of its workspace and restart it, which must then start the panel.
    pub(crate) fn follow_workspace_directory(
        &mut self,
        previous: Option<&std::path::Path>,
        directory: &std::path::Path,
    ) {
        if !panel_runs_a_local_process(self.kind) || self.launch_cwd.as_deref() != previous {
            return;
        }
        tracing::info!(
            panel_id = self.id.0,
            from = ?self.launch_cwd,
            to = %directory.display(),
            "panel follows the new directory of its workspace"
        );
        self.launch_cwd = Some(directory.to_path_buf());
    }

    /// The directory this panel cannot start its process in, if any.
    fn working_directory_failure(&self) -> Option<spawn::UnusableWorkingDirectory> {
        if !panel_runs_a_local_process(self.kind) {
            return None;
        }
        let failure = spawn::usable_working_directory(self.launch_cwd.as_deref()).err()?;
        tracing::warn!(
            panel_id = self.id.0,
            directory = %failure.path,
            reason = %failure.reason,
            "panel cannot start in its working directory"
        );
        Some(failure)
    }

    /// Replace the process this panel cannot start with what went wrong.
    fn show_working_directory_failure(&mut self, failure: &spawn::UnusableWorkingDirectory) -> Result<()> {
        let Some((rows, cols)) = self.terminal().map(|terminal| (terminal.rows(), terminal.cols())) else {
            return Ok(());
        };
        let placeholder = spawn::Placeholder::for_working_directory(failure);
        let replacement = spawn::placeholder_terminal(self, rows, cols, placeholder)?;
        if let PanelContent::Terminal(mut old) =
            std::mem::replace(&mut self.content, PanelContent::Terminal(replacement))
        {
            old.request_shutdown();
        }
        Ok(())
    }

    /// What this panel says while its cloud does not run it.
    #[must_use]
    pub fn cloud_wait(&self) -> Option<CloudWait> {
        self.cloud_wait
    }

    /// Drain pending terminal events. Returns `true` if any output was processed.
    #[profiling::function]
    pub fn process_output(&mut self) -> PanelProcessOutput {
        self.process_output_with(true)
    }

    pub(crate) fn attach_output_wake(&self, wake: &crate::terminal::OutputWake) {
        if let Some(terminal) = self.terminal() {
            terminal.attach_output_wake(wake);
        }
    }

    pub(crate) fn process_output_with(&mut self, track_cwd: bool) -> PanelProcessOutput {
        if let Some(browser) = self.content.browser_mut() {
            let browser_output = browser.drain_events();
            // Feed page titles into the same runtime-title channel the
            // terminal xterm-title sequence uses, so the titlebar tracks
            // the page (custom names keep their "name — title" form).
            if browser.title != self.terminal_title {
                self.terminal_title = browser.title.clone();
            }
            self.had_recent_output = false;
            self.had_recent_browser_output = browser_output.had_output;
            return PanelProcessOutput {
                activity: PanelProcessActivity {
                    terminal: false,
                    browser: browser_output.had_output,
                    answered_query: false,
                },
                cwd_changed: false,
                persisted_state_changed: browser_output.url_changed || browser_output.config_changed,
            };
        }

        let should_track_live_cwd = track_cwd && matches!(self.kind, PanelKind::Shell | PanelKind::Command);
        self.had_recent_browser_output = false;
        let Some(terminal) = self.content.terminal_mut() else {
            self.had_recent_output = false;
            return PanelProcessOutput::default();
        };
        let had_output = terminal.process_events();
        let answered_query = terminal.take_answered_query();
        let title_changed = self.terminal_title != terminal.title();
        if title_changed {
            self.terminal_title = terminal.title().to_string();
        }
        let child_exited = terminal.child_exited();
        let current_cwd = if had_output && should_track_live_cwd {
            terminal.current_cwd()
        } else {
            None
        };
        self.had_recent_output = had_output;
        if had_output {
            self.last_output_at_millis = Some(current_unix_millis());
        }
        if self.kind == PanelKind::Ssh {
            self.track_ssh_connection(child_exited, had_output);
        }

        let cwd_changed = self.update_tracked_cwd(current_cwd);
        PanelProcessOutput {
            activity: PanelProcessActivity {
                terminal: had_output,
                browser: false,
                answered_query,
            },
            cwd_changed,
            persisted_state_changed: cwd_changed,
        }
    }

    /// The agent session this panel is currently bound to, if any — either
    /// the captured session binding or an explicit `resume: session` setting.
    /// Kinds without exact session binding (`Shell`, `KiloCode`, …)
    /// never report one, even when a `resume: session` is configured.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        if !self.kind.supports_session_binding() {
            return None;
        }
        self.session_binding
            .as_ref()
            .map(|binding| binding.session_id.as_str())
            .or(match &self.resume {
                PanelResume::Session { session_id } => Some(session_id.as_str()),
                PanelResume::Fresh | PanelResume::Last => None,
            })
    }

    #[must_use]
    pub fn display_title(&self) -> Cow<'_, str> {
        if self.kind == PanelKind::Ssh {
            let base_title = if self.has_custom_name {
                self.ssh_connection
                    .as_ref()
                    .map(SshConnection::display_label)
                    .filter(|host_label| !self.title.contains(host_label))
                    .map_or_else(
                        || self.title.clone(),
                        |host_label| format!("{} ({host_label})", self.title),
                    )
            } else {
                self.title.clone()
            };

            if self.terminal_title.is_empty() || self.terminal_title == self.title || self.terminal_title == base_title
            {
                return Cow::Owned(base_title);
            }

            return Cow::Owned(format!("{base_title} — {}", self.terminal_title));
        }

        if self.has_custom_name {
            if self.terminal_title.is_empty() || self.terminal_title == self.title {
                Cow::Borrowed(&self.title)
            } else {
                Cow::Owned(format!("{} — {}", self.title, self.terminal_title))
            }
        } else if self.terminal_title.is_empty() {
            Cow::Borrowed(&self.title)
        } else {
            Cow::Borrowed(&self.terminal_title)
        }
    }

    #[must_use]
    pub fn name_is_custom(&self) -> bool {
        self.has_custom_name
    }

    #[must_use]
    pub fn child_exited(&self) -> bool {
        self.content.terminal().is_some_and(Terminal::child_exited)
    }

    #[must_use]
    pub fn rename(&mut self, name: &str) -> bool {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return false;
        }

        trimmed.clone_into(&mut self.title);
        self.has_custom_name = true;
        true
    }

    pub fn write_input(&mut self, bytes: &[u8]) {
        if let Some(terminal) = self.content.terminal_mut() {
            terminal.write_input(bytes);
        }
    }

    pub fn request_shutdown(&mut self) {
        match &mut self.content {
            PanelContent::Terminal(terminal) => terminal.request_shutdown(),
            PanelContent::Device(_) | PanelContent::SyncPlaceholder(_) => {}
            PanelContent::Browser(browser) => browser.request_shutdown(),
        }
    }

    /// Take this panel's browser teardown-completion signal, if the browser
    /// shutdown was requested and not yet joined.
    #[must_use]
    pub(crate) fn browser_shutdown_signal(&mut self) -> Option<crate::browser::BrowserShutdownSignal> {
        if let Some(browser) = self.content.browser_mut() {
            browser.take_shutdown_signal()
        } else {
            None
        }
    }

    #[must_use]
    pub fn wait_for_shutdown(&mut self, timeout: Duration) -> bool {
        match &mut self.content {
            PanelContent::Terminal(terminal) => terminal.wait_for_shutdown(timeout),
            PanelContent::Device(_) | PanelContent::SyncPlaceholder(_) => true,
            PanelContent::Browser(browser) => browser.shutdown_with_timeout(timeout),
        }
    }

    #[must_use]
    pub fn shutdown_with_timeout(&mut self, timeout: Duration) -> bool {
        match &mut self.content {
            PanelContent::Terminal(terminal) => terminal.shutdown_with_timeout(timeout),
            PanelContent::Device(_) | PanelContent::SyncPlaceholder(_) => true,
            PanelContent::Browser(browser) => browser.shutdown_with_timeout(timeout),
        }
    }

    pub fn move_to(&mut self, position: [f32; 2]) {
        self.layout.position = position;
    }

    pub fn resize_layout(&mut self, size: [f32; 2]) {
        self.layout.size = size;
    }

    pub fn set_session_binding(&mut self, session_binding: Option<AgentSessionBinding>) {
        self.session_binding = session_binding;
    }

    pub fn scroll_scrollback_by(&mut self, delta: i32) {
        if let Some(terminal) = self.content.terminal_mut() {
            terminal.scroll_scrollback_by(delta);
        }
    }

    pub fn set_scrollback(&mut self, scrollback: usize) {
        if let Some(terminal) = self.content.terminal_mut() {
            terminal.set_scrollback(scrollback);
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16, cell_width: u16, cell_height: u16) {
        if let Some(terminal) = self.content.terminal_mut() {
            terminal.resize(rows, cols, cell_width, cell_height);
        }
    }

    pub fn resize_immediately(&mut self, rows: u16, cols: u16, cell_width: u16, cell_height: u16) {
        if let Some(terminal) = self.content.terminal_mut() {
            terminal.resize_immediately(rows, cols, cell_width, cell_height);
        }
    }

    pub fn set_focused(&mut self, focused: bool) {
        if let Some(terminal) = self.content.terminal_mut() {
            terminal.set_focused(focused);
        }
    }

    /// Check whether this panel's agent TUI is rendering its working
    /// indicator (animated spinner plus a working status line pinned near the
    /// bottom of the screen, as Pi, Codex, Claude Code & co. do while busy).
    #[must_use]
    pub fn detect_agent_status(&self) -> AgentStatus {
        if !self.kind.is_agent() {
            return AgentStatus::Idle;
        }
        let Some(terminal) = self.content.terminal() else {
            return AgentStatus::Idle;
        };
        let bottom = terminal.bottom_lines_text(AGENT_WORKING_SCAN_ROWS);
        detect_agent_status_from_bottom_lines(&bottom)
    }

    fn should_track_live_cwd(&self) -> bool {
        matches!(self.kind, PanelKind::Shell | PanelKind::Command)
    }

    fn update_tracked_cwd(&mut self, current_cwd: Option<PathBuf>) -> bool {
        if !self.should_track_live_cwd() {
            return false;
        }

        let Some(current_cwd) = current_cwd else {
            return false;
        };
        if self.launch_cwd.as_ref() == Some(&current_cwd) {
            return false;
        }

        self.launch_cwd = Some(current_cwd);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        AGENT_PANEL_SCROLLBACK_LIMIT, AgentLaunchContext, AgentSessionBinding, AgentStatus,
        DEFAULT_PANEL_SCROLLBACK_LIMIT, Panel, PanelContent, PanelId, PanelKind, PanelLayout, PanelResume, WorkspaceId,
        kitty_keyboard_for_kind, platform_default_shell, resolve_launch_command, scrollback_limit_for_kind,
    };
    use crate::agent_auto_mode::program_words_for_test;
    use crate::ssh::SshConnection;

    fn test_panel(title: &str, terminal_title: &str, has_custom_name: bool) -> Panel {
        Panel {
            id: PanelId(1),
            local_id: "panel-1".to_string(),
            remote_workspace: None,
            title: title.to_string(),
            terminal_title: terminal_title.to_string(),
            kind: PanelKind::Device,
            resume: PanelResume::Fresh,
            work_resume: crate::agent_work::ResumePolicy::default(),
            layout: PanelLayout::default(),
            visible: true,
            workspace_id: WorkspaceId(1),
            content: PanelContent::Device(crate::DevicePanelState::new(
                crate::DeviceViewTarget::parse("127.0.0.1:5900").expect("loopback target"),
            )),
            transient: false,
            disconnected_browser_profile: None,
            disconnected_device_identity: None,
            cloud_wait: None,
            session_binding: None,
            template: None,
            launched_at_millis: 0,
            has_custom_name,
            had_recent_output: false,
            had_recent_browser_output: false,
            agent_status: AgentStatus::default(),
            last_output_at_millis: None,
            launch_command: None,
            launch_args: Vec::new(),
            launch_cwd: None,
            ssh_connection: None,
            machine: None,
            machine_session: None,
            ssh_status: None,
            ssh_reconnect_attempt: 0,
            ssh_connected_at_millis: None,
            ssh_exit_recorded: false,
            ssh_end: None,
            starting: false,
            conversation: super::conversation::ConversationSource::new(PanelId(1), PanelKind::Device),
            view_override: None,
            conversation_text_size: None,
            conversation_view_entered: false,
        }
    }

    #[test]
    fn session_id_prefers_captured_binding_over_explicit_resume() {
        let mut panel = test_panel("Pi", "", false);
        panel.kind = PanelKind::Pi;
        panel.resume = PanelResume::Session {
            session_id: "resume-1".to_string(),
        };
        panel.session_binding = Some(AgentSessionBinding::new(
            PanelKind::Pi,
            "bound-2".to_string(),
            None,
            None,
            None,
        ));

        assert_eq!(panel.session_id(), Some("bound-2"));
    }

    #[test]
    fn session_id_falls_back_to_explicit_resume() {
        let mut panel = test_panel("Pi", "", false);
        panel.kind = PanelKind::Pi;
        panel.resume = PanelResume::Session {
            session_id: "resume-1".to_string(),
        };

        assert_eq!(panel.session_id(), Some("resume-1"));
    }

    #[test]
    fn session_id_is_none_without_binding_or_resume() {
        let panel = test_panel("Shell", "", false);

        assert_eq!(panel.session_id(), None);
    }

    #[test]
    fn session_id_is_none_for_kinds_without_exact_binding() {
        for kind in [PanelKind::Shell, PanelKind::KiloCode] {
            let mut panel = test_panel("Agent", "", false);
            panel.kind = kind;
            panel.resume = PanelResume::Session {
                session_id: "resume-1".to_string(),
            };

            assert_eq!(panel.session_id(), None, "kind {kind:?} must not report a session id");
        }
    }

    #[test]
    fn session_id_is_none_without_binding_or_resume_on_binding_kind() {
        let mut panel = test_panel("Pi", "", false);
        panel.kind = PanelKind::Pi;

        assert_eq!(panel.session_id(), None);
    }

    #[test]
    fn display_title_uses_runtime_title_for_unnamed_panels() {
        let panel = test_panel("Terminal 1", "Build running", false);

        assert_eq!(panel.display_title(), "Build running");
    }

    #[test]
    fn display_title_appends_runtime_title_for_custom_named_panels() {
        let panel = test_panel("Backend", "Build running", true);

        assert_eq!(panel.display_title(), "Backend — Build running");
    }

    #[test]
    fn display_title_omits_duplicate_runtime_title_for_custom_named_panels() {
        let panel = test_panel("Backend", "Backend", true);

        assert_eq!(panel.display_title(), "Backend");
    }

    #[test]
    fn process_output_copies_pinned_horizon_title_into_the_titlebar() {
        use std::collections::HashMap;
        use std::time::Duration;

        use alacritty_terminal::event::Event;

        use crate::terminal::{Terminal, TerminalSpawnOptions};

        let (program, args) = (
            std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string()),
            vec!["-c".to_string(), "exit".to_string()],
        );
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program,
            args,
            cwd: None,
            rows: 24,
            cols: 80,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 256,
            window_id: 42,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: true,
        })
        .expect("terminal should spawn");
        assert!(
            terminal.shutdown_with_timeout(Duration::from_secs(2)),
            "test terminal should shut down before title injection"
        );
        let _ = terminal.process_events();
        terminal.handle_event(Event::Title(
            "HORIZON_TITLE:set:PR comments: Docker lifecycle".to_string(),
        ));
        terminal.handle_event(Event::Title(": horizon".to_string()));
        terminal.handle_event(Event::ResetTitle);

        let mut panel = Panel::from_content(
            PanelId(1),
            WorkspaceId(1),
            PanelKind::Codex,
            PanelContent::Terminal(terminal),
        );
        assert!(panel.rename("Codex"));

        let output = panel.process_output();
        assert_eq!(panel.display_title(), "Codex — PR comments: Docker lifecycle");
        assert!(
            !output.activity.terminal,
            "title copy after the PTY has exited must not count as grid output"
        );
    }

    #[test]
    fn display_title_keeps_ssh_host_visible_for_custom_named_panels() {
        let mut panel = test_panel("Prod API", "Connected", true);
        panel.kind = PanelKind::Ssh;
        panel.ssh_connection = Some(SshConnection {
            host: "prod-api".to_string(),
            user: Some("deploy".to_string()),
            ..SshConnection::default()
        });

        assert_eq!(panel.display_title(), "Prod API (deploy@prod-api) — Connected");
    }

    #[test]
    fn shell_panels_track_latest_live_cwd() {
        let mut panel = test_panel("Shell", "", false);
        panel.kind = PanelKind::Shell;
        panel.launch_cwd = Some(PathBuf::from("/workspace"));

        assert!(panel.update_tracked_cwd(Some(PathBuf::from("/workspace/subdir"))));
        assert_eq!(panel.launch_cwd, Some(PathBuf::from("/workspace/subdir")));
    }

    #[test]
    fn agent_panels_keep_original_launch_cwd() {
        let mut panel = test_panel("Pi", "", false);
        panel.kind = PanelKind::Pi;
        panel.launch_cwd = Some(PathBuf::from("/workspace"));

        assert!(!panel.update_tracked_cwd(Some(PathBuf::from("/workspace/subdir"))));
        assert_eq!(panel.launch_cwd, Some(PathBuf::from("/workspace")));
    }

    #[test]
    fn pi_kind_is_agent_with_display_name() {
        assert!(PanelKind::Pi.is_agent());
        assert!(PanelKind::Pi.supports_session_binding());
        assert_eq!(PanelKind::Pi.display_name(), "Pi");
    }

    #[test]
    fn codex_without_exact_binding_starts_fresh() {
        let (_program, args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::Codex,
            AgentLaunchContext {
                resume: &PanelResume::Last,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        // Codex is launched via login shell without resume when no exact session is bound.
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert!(args[1].contains("codex"));
        assert!(!args[1].contains("resume"));
    }

    #[test]
    fn claude_session_resume_uses_resume_flag() {
        let binding = AgentSessionBinding::new(PanelKind::Claude, "session-42".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::Claude,
            AgentLaunchContext {
                resume: &PanelResume::Session {
                    session_id: "session-42".to_string(),
                },
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: false,
            },
        );

        // Claude is launched via login shell: shell -lc "claude --resume session-42"
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert!(args[1].contains("claude"));
        assert!(args[1].contains("--resume session-42"));
    }

    #[test]
    fn claude_fresh_without_binding_uses_ephemeral_session_id() {
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--dangerously-skip-permissions".to_string()],
            None,
            PanelKind::Claude,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert!(args[1].contains("claude"));
        assert!(args[1].contains("--dangerously-skip-permissions"));
        assert!(
            args[1].contains("--session-id"),
            "fresh Claude panels must get an ephemeral --session-id"
        );
        assert!(!args[1].contains("--resume"));
    }

    #[test]
    fn restored_claude_fresh_binding_uses_resume_flag() {
        let binding = AgentSessionBinding::new(PanelKind::Claude, "session-42".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--dangerously-skip-permissions".to_string()],
            None,
            PanelKind::Claude,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: false,
            },
        );

        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert!(args[1].contains("claude"));
        assert!(args[1].contains("--resume session-42"));
        assert!(!args[1].contains("--session-id session-42"));
    }

    #[test]
    fn codex_global_flags_come_before_exact_resume_subcommand() {
        let binding = AgentSessionBinding::new(PanelKind::Codex, "thread-7".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--no-alt-screen".to_string()],
            None,
            PanelKind::Codex,
            AgentLaunchContext {
                resume: &PanelResume::Last,
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: false,
            },
        );

        let cmd = &args[1];
        let flag_pos = cmd.find("--no-alt-screen").expect("flag present");
        let resume_pos = cmd.find("resume thread-7").expect("resume present");
        assert!(
            flag_pos < resume_pos,
            "global flags must precede resume subcommand: {cmd}"
        );
    }

    #[test]
    fn a_restart_of_an_agent_panel_starts_it_in_its_automatic_mode() {
        // `Panel::restart` resolves its launch with these inputs: the saved
        // arguments of the panel, its binding and `is_restore`.
        let binding = AgentSessionBinding::new(PanelKind::Codex, "thread-7".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--no-alt-screen".to_string()],
            None,
            PanelKind::Codex,
            AgentLaunchContext {
                resume: &PanelResume::Last,
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: true,
            },
        );
        // Codex restores the settings of a saved conversation itself. The
        // mode could make it exit, so a launch that resumes does not get it.
        let codex = &args[1];
        assert!(codex.starts_with("codex "), "{codex}");
        assert!(codex.ends_with(" --no-alt-screen resume thread-7"), "{codex}");
        assert!(!codex.contains("--approve-for-me"), "{codex}");

        let (_program, args) = resolve_launch_command(
            None,
            vec!["--no-alt-screen".to_string()],
            None,
            PanelKind::Codex,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: None,
                should_resume_binding: false,
                is_restore: true,
            },
        );
        let codex = &args[1];
        assert!(
            codex.starts_with(&format!("{} ", program_words_for_test(PanelKind::Codex))),
            "{codex}"
        );
        assert!(codex.ends_with(" --no-alt-screen"), "{codex}");

        let binding = AgentSessionBinding::new(PanelKind::Claude, "session-42".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::Claude,
            AgentLaunchContext {
                resume: &PanelResume::Last,
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: true,
            },
        );
        assert!(
            args[1].ends_with(" --resume session-42 --permission-mode auto"),
            "{}",
            args[1]
        );

        let (_program, args) = resolve_launch_command(
            None,
            vec!["--continue".to_string()],
            None,
            PanelKind::Agy,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: None,
                should_resume_binding: false,
                is_restore: true,
            },
        );
        assert_eq!(args[1], "agy --mode auto --continue");
    }

    #[test]
    fn opencode_session_resume_uses_session_flag() {
        let binding = AgentSessionBinding::new(PanelKind::OpenCode, "session-42".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--agent".to_string(), "build".to_string()],
            None,
            PanelKind::OpenCode,
            AgentLaunchContext {
                resume: &PanelResume::Session {
                    session_id: "session-42".to_string(),
                },
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: false,
            },
        );

        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert!(args[1].contains("opencode"));
        assert!(args[1].contains("--agent"));
        assert!(args[1].contains("build"));
        assert!(args[1].contains("--session session-42"));
    }

    #[test]
    fn opencode_fresh_without_binding_starts_without_session_flag() {
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--agent".to_string(), "build".to_string()],
            None,
            PanelKind::OpenCode,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert!(args[1].contains("opencode"));
        assert!(args[1].contains("--agent"));
        assert!(args[1].contains("build"));
        assert!(!args[1].contains("--session"));
    }

    #[test]
    fn pi_fresh_without_binding_starts_without_session_flag() {
        let (_program, args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::Pi,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        assert_eq!(args, vec!["-ic".to_string(), "pi".to_string()]);
    }

    #[test]
    fn pi_session_resume_uses_session_flag_before_custom_args() {
        let binding = AgentSessionBinding::new(PanelKind::Pi, "session-42".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--model".to_string(), "fast".to_string()],
            None,
            PanelKind::Pi,
            AgentLaunchContext {
                resume: &PanelResume::Session {
                    session_id: "session-42".to_string(),
                },
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: false,
            },
        );

        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert_eq!(args[1], "pi --session session-42 --model fast");
    }

    #[test]
    fn grok_fresh_without_binding_starts_without_resume_flag() {
        let (_program, args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::Grok,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        assert_eq!(
            args,
            vec![
                "-ic".to_string(),
                format!("{} --no-leader", program_words_for_test(PanelKind::Grok))
            ]
        );
    }

    #[test]
    fn grok_session_resume_uses_resume_flag_before_custom_args() {
        let binding = AgentSessionBinding::new(PanelKind::Grok, "session-42".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            vec!["-m".to_string(), "grok-build".to_string()],
            None,
            PanelKind::Grok,
            AgentLaunchContext {
                resume: &PanelResume::Session {
                    session_id: "session-42".to_string(),
                },
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: false,
            },
        );

        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert_eq!(
            args[1],
            format!(
                "{} --no-leader --resume session-42 -m grok-build",
                program_words_for_test(PanelKind::Grok)
            )
        );
    }

    #[test]
    fn agy_fresh_without_binding_starts_without_resume_flag() {
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--model".to_string(), "gemini-2.5-pro".to_string()],
            None,
            PanelKind::Agy,
            AgentLaunchContext {
                resume: &PanelResume::Fresh,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        assert_eq!(
            args,
            vec!["-ic".to_string(), "agy --mode auto --model gemini-2.5-pro".to_string()]
        );
    }

    #[test]
    fn agy_session_resume_uses_resume_flag_before_custom_args() {
        let binding = AgentSessionBinding::new(PanelKind::Agy, "conv-42".to_string(), None, None, None);
        let (_program, args) = resolve_launch_command(
            None,
            vec!["--mode".to_string(), "auto".to_string()],
            None,
            PanelKind::Agy,
            AgentLaunchContext {
                resume: &PanelResume::Session {
                    session_id: "conv-42".to_string(),
                },
                session_binding: Some(&binding),
                should_resume_binding: true,
                is_restore: false,
            },
        );

        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "-ic");
        assert_eq!(args[1], "agy --resume conv-42 --mode auto");
    }

    #[test]
    fn kilocode_last_resume_uses_continue_flag_only_on_restore() {
        let (_program, restored_args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::KiloCode,
            AgentLaunchContext {
                resume: &PanelResume::Last,
                session_binding: None,
                should_resume_binding: false,
                is_restore: true,
            },
        );

        assert_eq!(restored_args.len(), 2);
        assert_eq!(restored_args[0], "-ic");
        assert!(restored_args[1].contains("kilo"));
        assert!(restored_args[1].contains("--continue"));

        let (_program, added_args) = resolve_launch_command(
            None,
            Vec::new(),
            None,
            PanelKind::KiloCode,
            AgentLaunchContext {
                resume: &PanelResume::Last,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        assert!(
            !added_args[1].contains("--continue"),
            "newly added KiloCode panels must start a fresh conversation: {}",
            added_args[1]
        );
    }

    #[test]
    fn explicit_command_wins_over_kind_defaults() {
        let (_program, args) = resolve_launch_command(
            Some("python".to_string()),
            vec!["-m".to_string(), "http.server".to_string()],
            None,
            PanelKind::Codex,
            AgentLaunchContext {
                resume: &PanelResume::Last,
                session_binding: None,
                should_resume_binding: false,
                is_restore: false,
            },
        );

        // Explicit command is still wrapped in login shell for agent kinds
        assert_eq!(args[0], "-ic");
        assert!(args[1].contains("python"));
        assert!(args[1].contains("-m"));
        assert!(args[1].contains("http.server"));
    }

    #[test]
    fn agent_panels_get_deeper_scrollback() {
        assert_eq!(
            scrollback_limit_for_kind(PanelKind::Shell),
            DEFAULT_PANEL_SCROLLBACK_LIMIT
        );
        assert_eq!(
            scrollback_limit_for_kind(PanelKind::Ssh),
            DEFAULT_PANEL_SCROLLBACK_LIMIT
        );
        assert_eq!(
            scrollback_limit_for_kind(PanelKind::Codex),
            AGENT_PANEL_SCROLLBACK_LIMIT
        );
        assert_eq!(
            scrollback_limit_for_kind(PanelKind::Claude),
            AGENT_PANEL_SCROLLBACK_LIMIT
        );
        assert_eq!(
            scrollback_limit_for_kind(PanelKind::OpenCode),
            AGENT_PANEL_SCROLLBACK_LIMIT
        );
        assert_eq!(scrollback_limit_for_kind(PanelKind::Agy), AGENT_PANEL_SCROLLBACK_LIMIT);
        assert_eq!(
            scrollback_limit_for_kind(PanelKind::KiloCode),
            AGENT_PANEL_SCROLLBACK_LIMIT
        );
        assert_eq!(scrollback_limit_for_kind(PanelKind::Pi), AGENT_PANEL_SCROLLBACK_LIMIT);
        assert_eq!(scrollback_limit_for_kind(PanelKind::Grok), AGENT_PANEL_SCROLLBACK_LIMIT);
    }

    #[test]
    fn all_interactive_panels_enable_kitty_keyboard_protocol() {
        assert!(kitty_keyboard_for_kind(PanelKind::Codex));
        assert!(kitty_keyboard_for_kind(PanelKind::Claude));
        assert!(kitty_keyboard_for_kind(PanelKind::OpenCode));
        assert!(kitty_keyboard_for_kind(PanelKind::Agy));
        assert!(kitty_keyboard_for_kind(PanelKind::KiloCode));
        assert!(kitty_keyboard_for_kind(PanelKind::Pi));
        assert!(kitty_keyboard_for_kind(PanelKind::Grok));
        assert!(kitty_keyboard_for_kind(PanelKind::Shell));
        assert!(kitty_keyboard_for_kind(PanelKind::Ssh));
    }

    #[test]
    fn platform_default_shell_matches_target() {
        let expected = if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/bash"
        };

        assert_eq!(platform_default_shell(), expected);
    }
}

#[cfg(all(test, unix))]
mod launch_wrapper_tests {
    use super::*;

    #[test]
    fn a_launch_wrapper_runs_the_resolved_program_inside_it() {
        let temp = tempfile::tempdir().expect("temporary folder");
        let marker = temp.path().join("wrapped");
        let ran = temp.path().join("program-ran");
        let panel = Panel::spawn(
            PanelId(1),
            WorkspaceId(1),
            PanelOptions {
                kind: PanelKind::Command,
                command: Some("touch".to_owned()),
                args: vec![ran.display().to_string()],
                // The wrapper leaves a mark, then runs the program with its arguments.
                launch_wrapper: vec![
                    "sh".to_owned(),
                    "-c".to_owned(),
                    "touch \"$0\"; exec \"$@\"".to_owned(),
                    marker.display().to_string(),
                ],
                ..PanelOptions::default()
            },
        )
        .expect("panel starts");
        let started = std::time::Instant::now();
        while !(marker.exists() && ran.exists()) && started.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        drop(panel);
        assert!(marker.exists(), "the wrapper ran");
        assert!(ran.exists(), "and ran the program with its arguments");
    }
}
