use std::path::PathBuf;

use crate::agent_work::ResumePolicy;
use crate::runtime_state::{AgentSessionBinding, PanelTemplateRef, RemoteWorkspaceReference};
use crate::ssh::SshConnection;

use super::{PanelKind, PanelResume, PanelView, conversation};

pub struct PanelOptions {
    pub device_identity: Option<crate::browser::manifest::device::DeviceIdentity>,
    pub device_input: crate::DeviceInput,
    /// Only a new desktop request can carry an operator-provisioned alias.
    pub device_managed_target: Option<crate::ManagedTargetId>,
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
    /// Opt a new local browser panel out of the shared default persistent
    /// profile (`"default"`) into an ephemeral per-panel profile that is
    /// deleted when the panel closes.
    pub browser_isolated: bool,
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
            device_managed_target: None,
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
            browser_isolated: false,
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

impl PanelOptions {
    #[cfg(test)]
    #[must_use]
    pub(crate) fn runs_a_local_process(&self) -> bool {
        super::panel_runs_a_local_process(self.kind)
    }

    /// Whether creating this panel defers preparation and PTY spawning to a
    /// background worker instead of running synchronously on the UI thread.
    #[must_use]
    pub(crate) fn waits_for_its_start(&self) -> bool {
        !matches!(self.kind, PanelKind::Browser | PanelKind::Device) && self.remote_workspace.is_none()
    }
}
