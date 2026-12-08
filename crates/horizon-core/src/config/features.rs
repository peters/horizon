//! The `features` section of the settings: switches for optional behavior.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::panel::{PanelKind, PanelView};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SidebarView {
    #[default]
    Workspaces,
    Threads,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct FeaturesConfig {
    #[serde(alias = "organize_workspaces_on_startup")]
    pub organize_workspaces_on_session_load: bool,
    pub sidebar_accordion: bool,
    pub sidebar_view: SidebarView,
    pub sidebar_workspace_order: crate::SidebarWorkspaceOrder,
    pub keep_agents_through_restart: bool,
    /// Restart an idle agent panel whose agent program was updated on disk.
    pub restart_updated_agents: bool,
    pub when_window_closes: crate::WindowCloseSetting,
    pub notifications: crate::notify::NotificationSetting,
    #[serde(default = "default_true")]
    pub watch_machine_sessions: bool,
    pub conversation_view: bool,
    /// Remembered view for each agent kind that has a conversation reader.
    /// Absent entries default to [`PanelView::Conversation`] when
    /// [`Self::conversation_view`] is enabled.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_conversation_views"
    )]
    pub conversation_views: BTreeMap<PanelKind, PanelView>,
}

impl Default for FeaturesConfig {
    fn default() -> Self {
        Self {
            organize_workspaces_on_session_load: true,
            sidebar_accordion: false,
            sidebar_view: SidebarView::default(),
            sidebar_workspace_order: crate::SidebarWorkspaceOrder::default(),
            keep_agents_through_restart: false,
            restart_updated_agents: false,
            when_window_closes: crate::WindowCloseSetting::default(),
            notifications: crate::notify::NotificationSetting::default(),
            watch_machine_sessions: true,
            conversation_view: false,
            conversation_views: BTreeMap::new(),
        }
    }
}

impl FeaturesConfig {
    /// Remembered view for a new panel of `kind`, or `None` when
    /// `conversation_view` is off, `kind` has no conversation reader, or no
    /// choice has been recorded yet (absent defaults to Conversation).
    #[must_use]
    pub fn initial_panel_view(&self, kind: PanelKind) -> Option<PanelView> {
        if !self.conversation_view || kind.conversation_agent_kind().is_none() {
            return None;
        }
        self.conversation_views.get(&kind).copied()
    }

    /// Record a person's chosen view for `kind` in the per-kind preferences.
    ///
    /// Returns `true` when the stored map changed. Kinds without a
    /// conversation reader and non-agent panels are ignored and never stored.
    pub fn remember_conversation_view(&mut self, kind: PanelKind, view: PanelView) -> bool {
        if kind.conversation_agent_kind().is_none() {
            return false;
        }
        if self.conversation_views.get(&kind).copied() == Some(view) {
            return false;
        }
        self.conversation_views.insert(kind, view);
        true
    }
}

fn deserialize_conversation_views<'de, D>(deserializer: D) -> Result<BTreeMap<PanelKind, PanelView>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = BTreeMap::<PanelKind, PanelView>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter(|(kind, _)| kind.conversation_agent_kind().is_some())
        .collect())
}

const fn default_true() -> bool {
    true
}
