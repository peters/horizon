//! The `features` section of the settings: switches for optional behavior.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SidebarView {
    #[default]
    Workspaces,
    Threads,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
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
        }
    }
}

const fn default_true() -> bool {
    true
}
