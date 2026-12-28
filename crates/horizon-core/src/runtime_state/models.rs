use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use crate::board::WorkspaceLayout;
use crate::config::{Config, TerminalConfig, WindowConfig, WorkspaceConfig};
use crate::error::{Error, Result};
use crate::panel::{ConversationTextSize, PanelKind, PanelOptions, PanelResume, PanelView};
use crate::place::{WorkspacePlace, extract_managed_tmux_session};
use crate::ssh::SshConnection;

use super::{DEFAULT_COLS, DEFAULT_ROWS, new_local_id, normalize_cwd};

pub(super) fn valid_local_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// An inert legacy client reference retained to prevent local command replay.
/// Historical client panels were SSH transport views of a separately owned
/// aggregate. They must never become local agent sessions after removal.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "RemoteReferenceFields")]
pub struct RemoteWorkspaceReference {
    owner_session_id: String,
    workspace_local_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteReferenceFields {
    owner_session_id: String,
    workspace_local_id: String,
}

impl RemoteWorkspaceReference {
    /// Create an inert reference with canonical identities.
    /// # Errors
    /// Rejects malformed, nil or noncanonical owner UUIDs and invalid workspace ids.
    pub fn new(owner_session_id: String, workspace_local_id: String) -> Result<Self> {
        let valid_owner =
            Uuid::parse_str(&owner_session_id).is_ok_and(|id| !id.is_nil() && id.to_string() == owner_session_id);
        if !valid_owner || !valid_local_id(&workspace_local_id) {
            return Err(Error::State("invalid remote workspace reference".into()));
        }
        Ok(Self {
            owner_session_id,
            workspace_local_id,
        })
    }

    /// Claimed owner only. Callers must compare the actual resolved client session
    /// before using that session for the store's exact-owner lookup.
    #[must_use]
    pub fn owner_session_id(&self) -> &str {
        &self.owner_session_id
    }

    #[must_use]
    pub fn workspace_local_id(&self) -> &str {
        &self.workspace_local_id
    }

    pub(crate) fn validate_client_panel(
        local_id: &str,
        kind: PanelKind,
        resume: &PanelResume,
        binding: Option<&AgentSessionBinding>,
    ) -> Result<()> {
        if !valid_local_id(local_id) || kind != PanelKind::Ssh || *resume != PanelResume::Fresh || binding.is_some() {
            return Err(Error::State(
                "remote client panels require a stable SSH view without local agent bindings".into(),
            ));
        }
        Ok(())
    }
}

impl TryFrom<RemoteReferenceFields> for RemoteWorkspaceReference {
    type Error = Error;

    fn try_from(fields: RemoteReferenceFields) -> Result<Self> {
        Self::new(fields.owner_session_id, fields.workspace_local_id)
    }
}

fn deserialize_remote_reference<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<RemoteWorkspaceReference>, D::Error>
where
    D: Deserializer<'de>,
{
    RemoteWorkspaceReference::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct DetachedWorkspaceState {
    pub workspace_local_id: String,
    pub window: WindowConfig,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceState {
    pub local_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_remote_reference"
    )]
    pub remote_workspace: Option<RemoteWorkspaceReference>,
    pub name: String,
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "WorkspacePlace::is_local")]
    pub place: WorkspacePlace,
    pub position: Option<[f32; 2]>,
    pub template: Option<WorkspaceTemplateRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_workspace_layout"
    )]
    pub layout: Option<WorkspaceLayout>,
    pub panels: Vec<PanelState>,
}

fn deserialize_workspace_layout<'de, D>(deserializer: D) -> std::result::Result<Option<WorkspaceLayout>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    let Some(value) = raw else {
        return Ok(None);
    };

    let normalized = value.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "rows" => Ok(Some(WorkspaceLayout::Rows)),
        "columns" | "cols" => Ok(Some(WorkspaceLayout::Columns)),
        "grid" => Ok(Some(WorkspaceLayout::default())),
        "stack" | "cascade" => Ok(None),
        _ => Err(serde::de::Error::unknown_variant(
            &value,
            &["Rows", "Columns", "Grid", "Stack", "Cascade"],
        )),
    }
}

impl WorkspaceState {
    fn layout_from_config(workspace: &WorkspaceConfig) -> Option<WorkspaceLayout> {
        if workspace.terminals.iter().any(|panel| panel.position.is_some()) {
            None
        } else {
            Some(WorkspaceLayout::default())
        }
    }

    #[must_use]
    pub fn from_config(workspace_index: usize, workspace: &WorkspaceConfig, resolved_position: [f32; 2]) -> Self {
        let workspace_cwd = normalize_cwd(workspace.cwd.as_deref());
        let layout = Self::layout_from_config(workspace);
        let panels = workspace
            .terminals
            .iter()
            .enumerate()
            .map(|(panel_index, panel)| {
                PanelState::from_config(
                    workspace_index,
                    &workspace.name,
                    panel_index,
                    workspace,
                    resolved_position,
                    panel,
                )
            })
            .collect();

        Self {
            local_id: new_local_id(),
            remote_workspace: None,
            name: workspace.name.clone(),
            cwd: workspace_cwd,
            place: WorkspacePlace::default(),
            position: Some(resolved_position),
            template: Some(WorkspaceTemplateRef {
                workspace_index,
                workspace_name: workspace.name.clone(),
            }),
            layout,
            panels,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct PanelState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_identity: Option<crate::browser::manifest::device::DeviceIdentity>,
    pub local_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_remote_reference"
    )]
    pub remote_workspace: Option<RemoteWorkspaceReference>,
    pub name: String,
    /// Whether `name` was explicitly chosen rather than generated. Missing
    /// values retain the legacy restore behavior for older runtime snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_is_custom: Option<bool>,
    pub kind: PanelKind,
    /// Explicit view choice for an agent panel; omitted when unset so older
    /// runtime snapshots migrate cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<PanelView>,
    /// Explicit Conversation text size percent for an agent panel; omitted at Auto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_size: Option<u16>,
    /// Reading position of the Conversation view; omitted at the live tail.
    /// It holds fingerprints and no text of the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading_position: Option<crate::panel::ReadingPosition>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_connection: Option<SshConnection>,
    pub rows: u16,
    pub cols: u16,
    pub resume: PanelResume,
    /// Permission to continue unfinished work, independent of conversation restore.
    pub work_resume: crate::agent_work::ResumePolicy,
    pub position: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    pub session_binding: Option<AgentSessionBinding>,
    pub template: Option<PanelTemplateRef>,
    /// Profile root used when this Browser panel was launched. The outer
    /// option distinguishes a legacy snapshot from a panel launched with the
    /// default root, represented by `Some(BrowserProfileState { root: None })`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<BrowserProfileState>,
    /// Current URL of browser panels, restored as the navigation target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_url: Option<String>,
}

impl PanelState {
    /// The persisted session id, whether it came from a captured binding or
    /// an explicit `resume: session` setting.
    #[must_use]
    pub fn stored_session_id(&self) -> Option<&str> {
        self.session_binding
            .as_ref()
            .map(|binding| binding.session_id.as_str())
            .or(match &self.resume {
                PanelResume::Session { session_id } => Some(session_id.as_str()),
                PanelResume::Fresh | PanelResume::Last => None,
            })
    }

    pub(super) fn ensure_session_binding(&mut self, session_id: &str) -> bool {
        let mut changed = false;
        self.session_binding.get_or_insert_with(|| {
            changed = true;
            AgentSessionBinding::new(
                self.kind,
                session_id.to_string(),
                self.cwd.clone(),
                Some(self.name.clone()),
                None,
            )
        });
        changed
    }

    pub(super) fn replace_session_binding(&mut self, binding: AgentSessionBinding) -> bool {
        let resume_changed = if matches!(self.resume, PanelResume::Session { .. }) {
            let resume = PanelResume::Session {
                session_id: binding.session_id.clone(),
            };
            let changed = self.resume != resume;
            self.resume = resume;
            changed
        } else {
            false
        };
        let changed = resume_changed || self.session_binding.as_ref() != Some(&binding);
        self.session_binding = Some(binding);
        changed
    }

    #[must_use]
    pub fn from_config(
        workspace_index: usize,
        workspace_name: &str,
        panel_index: usize,
        workspace: &WorkspaceConfig,
        workspace_position: [f32; 2],
        panel: &TerminalConfig,
    ) -> Self {
        let position = panel
            .position
            .map(|relative| [workspace_position[0] + relative[0], workspace_position[1] + relative[1]]);
        let cwd = normalize_cwd(panel.cwd.as_deref()).or_else(|| normalize_cwd(workspace.cwd.as_deref()));
        let command = panel.command.clone();
        let args = panel.args.clone();
        let ssh_connection = panel.ssh_connection.clone();

        Self {
            local_id: new_local_id(),
            remote_workspace: None,
            name: panel.name.clone(),
            name_is_custom: Some(!panel.name.is_empty()),
            kind: panel.kind,
            view: None,
            text_size: None,
            reading_position: None,
            command: command.clone(),
            args: args.clone(),
            cwd: cwd.clone(),
            ssh_connection: ssh_connection.clone(),
            rows: panel.rows,
            cols: panel.cols,
            resume: panel.resume.clone(),
            work_resume: crate::agent_work::ResumePolicy::default(),
            position,
            size: panel.size,
            session_binding: None,
            template: Some(PanelTemplateRef {
                workspace_index,
                workspace_name: workspace_name.to_string(),
                panel_index,
                kind: panel.kind,
                command,
                args,
                cwd,
                ssh_connection,
            }),
            device_identity: None,
            browser_profile: None,
            browser_url: None,
        }
    }

    pub(crate) fn browser_config_for_restore(
        &self,
        fallback: &crate::browser::BrowserConfig,
    ) -> crate::browser::BrowserConfig {
        let mut config = fallback.clone();
        if let Some(profile) = &self.browser_profile {
            config.profile_root.clone_from(&profile.root);
            if let Some(backend) = profile.backend {
                config.backend = backend;
            }
            if let Some(route) = &profile.route {
                config.egress = Some(route.egress.clone());
                config.egress_route = Some(route.name.clone());
            }
        }
        config
    }

    #[must_use]
    pub fn to_panel_options(&self, browser_config: &crate::browser::BrowserConfig) -> PanelOptions {
        let command = if self.kind == PanelKind::Browser {
            self.browser_url.clone().or_else(|| self.command.clone())
        } else {
            self.command.clone()
        };
        PanelOptions {
            device_identity: self.device_identity.clone(),
            device_managed_target: None,
            // Not saved: a cloud desktop viewer restores as a cloud placeholder, which has
            // no viewer, and the cloud sets the input again when it attaches the viewer.
            device_input: crate::DeviceInput::default(),
            name: if self.name.is_empty() {
                None
            } else {
                Some(self.name.clone())
            },
            name_is_custom: self.name_is_custom,
            command,
            args: self.args.clone(),
            cwd: self.cwd.as_deref().map(Config::expand_tilde),
            ssh_connection: self.ssh_connection.clone(),
            rows: self.rows,
            cols: self.cols,
            kind: self.kind,
            view: self.view,
            text_size: self
                .text_size
                .map(ConversationTextSize::from_percent)
                .filter(|size| !size.is_auto()),
            resume: self.resume.clone(),
            work_resume: self.work_resume.clone(),
            position: self.position,
            size: self.size,
            visible: self.browser_profile.as_ref().is_none_or(|profile| !profile.hidden),
            local_id: Some(self.local_id.clone()),
            remote_workspace: self.remote_workspace.clone(),
            session_binding: self.session_binding.clone(),
            template: self.template.clone(),
            browser_session_id: self
                .browser_profile
                .as_ref()
                .and_then(|profile| profile.session_id.clone()),
            browser_isolated: false,
            browser_config: (self.kind == PanelKind::Browser).then(|| self.browser_config_for_restore(browser_config)),
            // A saved panel comes back on the backend that it saved, not on the
            // browser host that the settings of today name.
            follows_browser_host: false,
            remote_session: None,
            remote_target: self
                .browser_profile
                .as_ref()
                .and_then(|profile| profile.remote_target.clone()),
            browser_host: self.browser_profile.as_ref().and_then(|profile| profile.host.clone()),
            transcript_root: None,
            restore_as_disconnected_snapshot: false,
            is_restore: true,
            launch_wrapper: Vec::new(),
            machine: None,
            machine_session: extract_managed_tmux_session(
                self.ssh_connection
                    .as_ref()
                    .and_then(|conn| conn.remote_command.as_deref()),
            ),
        }
    }
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            local_id: String::new(),
            remote_workspace: None,
            name: String::new(),
            name_is_custom: None,
            kind: PanelKind::default(),
            view: None,
            text_size: None,
            reading_position: None,
            command: None,
            args: Vec::new(),
            cwd: None,
            ssh_connection: None,
            rows: DEFAULT_ROWS,
            cols: DEFAULT_COLS,
            resume: PanelResume::default(),
            work_resume: crate::agent_work::ResumePolicy::default(),
            position: None,
            size: None,
            session_binding: None,
            template: None,
            device_identity: None,
            browser_profile: None,
            browser_url: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct BrowserProfileState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<crate::browser::BackendKind>,
    /// Hidden browser panels stay live and controllable but do not render.
    #[serde(default)]
    pub hidden: bool,
    /// Configured remote target the panel ran at. A restored remote panel
    /// comes back stopped: its session ended with the previous run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_target: Option<String>,
    /// The browser host of another machine that served this panel, with the
    /// profile it used. A restart restores the panel on that host and profile;
    /// a live page cannot move between machines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<BrowserHostState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The network route the panel ran behind, with the proxy it started
    /// with. A restored panel starts behind the same proxy; it never falls
    /// back to the direct network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<crate::browser::route::PanelRoute>,
}

/// The browser host that served a panel, and the profile of that host.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct BrowserHostState {
    pub ssh_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct WorkspaceTemplateRef {
    pub workspace_index: usize,
    pub workspace_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PanelTemplateRef {
    pub workspace_index: usize,
    pub workspace_name: String,
    pub panel_index: usize,
    pub kind: PanelKind,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_connection: Option<SshConnection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AgentSessionBinding {
    pub kind: PanelKind,
    pub session_id: String,
    pub cwd: Option<String>,
    pub label: Option<String>,
    pub updated_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgentSessionKey {
    kind: PanelKind,
    session_id: String,
}

impl AgentSessionKey {
    #[must_use]
    pub fn new(kind: PanelKind, session_id: impl Into<String>) -> Self {
        Self {
            kind,
            session_id: session_id.into(),
        }
    }
}

impl AgentSessionBinding {
    #[must_use]
    pub fn same_saved_session_scope(previous: &[Self], current: &[Self]) -> bool {
        if previous.len() != current.len() {
            return false;
        }
        let mut counts = HashMap::with_capacity(previous.len());
        for binding in previous {
            *counts
                .entry((binding.kind, &binding.session_id, &binding.cwd))
                .or_insert(0_usize) += 1;
        }
        current.iter().all(|binding| {
            let Some(count) = counts.get_mut(&(binding.kind, &binding.session_id, &binding.cwd)) else {
                return false;
            };
            if *count == 0 {
                return false;
            }
            *count -= 1;
            true
        })
    }

    #[must_use]
    pub fn new(
        kind: PanelKind,
        session_id: String,
        cwd: Option<String>,
        label: Option<String>,
        updated_at: Option<i64>,
    ) -> Self {
        Self {
            kind,
            session_id,
            cwd,
            label,
            updated_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_comparison_ignores_order_and_metadata_but_preserves_duplicate_counts() {
        let previous: Vec<_> = (0..1000)
            .map(|index| {
                AgentSessionBinding::new(
                    PanelKind::Grok,
                    format!("session-{}", index / 2),
                    Some("/sample".into()),
                    None,
                    None,
                )
            })
            .collect();
        let mut current = previous.clone();
        current.reverse();
        for binding in &mut current {
            binding.label = Some("new metadata".into());
            binding.updated_at = Some(123);
        }
        assert!(AgentSessionBinding::same_saved_session_scope(&previous, &current));
        current[0].cwd = None;
        assert!(!AgentSessionBinding::same_saved_session_scope(&previous, &current));
        current = previous.clone();
        current[0] = current[2].clone();
        assert!(!AgentSessionBinding::same_saved_session_scope(&previous, &current));
        assert!(!AgentSessionBinding::same_saved_session_scope(
            &previous,
            &previous[1..]
        ));
        assert!(AgentSessionBinding::same_saved_session_scope(&[], &[]));
    }
}
