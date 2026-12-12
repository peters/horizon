//! The `features` section of the settings: switches for optional behavior.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::panel::{PanelKind, PanelView};

/// How an agent panel sizes its PTY when `features.conversation_view` is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationPtyWidthMode {
    /// PTY follows the panel size in both views.
    FollowPanel,
    /// Keep the PTY at least the conversation minimum width and height once
    /// the panel enters Conversation view, including after switching to
    /// Terminal view (no PTY resize on view switch).
    #[default]
    Fixed,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct FeaturesConfig {
    /// Open the main window maximized. Session and detached window geometry stay independent.
    pub start_maximized: bool,
    #[serde(alias = "organize_workspaces_on_startup")]
    pub organize_workspaces_on_session_load: bool,
    pub sidebar_accordion: bool,
    pub sidebar_workspace_order: crate::SidebarWorkspaceOrder,
    pub keep_agents_through_restart: bool,
    /// Restart an idle agent panel whose agent program was updated on disk.
    pub restart_updated_agents: bool,
    pub when_window_closes: crate::WindowCloseSetting,
    pub notifications: crate::notify::NotificationSetting,
    #[serde(default = "default_true")]
    pub watch_machine_sessions: bool,
    #[serde(default = "default_true")]
    pub conversation_view: bool,
    /// Show the session why strip above the conversation in agent panels when
    /// [`Self::conversation_view`] is enabled.
    #[serde(default = "default_true")]
    pub conversation_why_strip: bool,
    /// Automatically save non-picture files that an agent sends to `Downloads/Horizon`
    /// while a mirrored Conversation panel is open.
    #[serde(default = "default_true")]
    pub conversation_auto_save_files: bool,
    /// Increase text size on a zoomed-out canvas so content stays readable.
    #[serde(default = "default_true")]
    pub zoom_text_boost: bool,
    /// PTY sizing policy for agent panels when [`Self::conversation_view`] is enabled.
    #[serde(default)]
    pub conversation_pty_width: ConversationPtyWidthMode,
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
            start_maximized: true,
            organize_workspaces_on_session_load: true,
            sidebar_accordion: false,
            sidebar_workspace_order: crate::SidebarWorkspaceOrder::default(),
            keep_agents_through_restart: false,
            restart_updated_agents: false,
            when_window_closes: crate::WindowCloseSetting::default(),
            notifications: crate::notify::NotificationSetting::default(),
            watch_machine_sessions: true,
            conversation_view: true,
            conversation_why_strip: true,
            conversation_auto_save_files: true,
            zoom_text_boost: true,
            conversation_pty_width: ConversationPtyWidthMode::default(),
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

#[cfg(test)]
mod tests {
    use super::{ConversationPtyWidthMode, FeaturesConfig};

    #[test]
    fn start_maximized_defaults_on_and_round_trips_independently_of_tidy() {
        let defaults = FeaturesConfig::default();
        assert!(defaults.start_maximized && defaults.organize_workspaces_on_session_load);
        let older: FeaturesConfig =
            serde_yaml::from_str("organize_workspaces_on_startup: false\n").expect("old settings");
        assert!(older.start_maximized);
        assert!(!older.organize_workspaces_on_session_load);

        let windowed: FeaturesConfig = serde_yaml::from_str("start_maximized: false\n").expect("windowed");
        assert!(windowed.organize_workspaces_on_session_load);
        let stored = serde_json::to_string(&windowed).expect("encode settings");
        let restored: FeaturesConfig = serde_json::from_str(&stored).expect("read settings");
        assert!(!restored.start_maximized);
        assert_eq!(restored, windowed);
    }

    #[test]
    fn conversation_pty_width_defaults_to_fixed_and_round_trips() {
        assert_eq!(ConversationPtyWidthMode::default(), ConversationPtyWidthMode::Fixed);
        assert_eq!(
            FeaturesConfig::default().conversation_pty_width,
            ConversationPtyWidthMode::Fixed
        );

        let missing_key: FeaturesConfig = serde_yaml::from_str("conversation_view: true\n").expect("parse features");
        assert_eq!(missing_key.conversation_pty_width, ConversationPtyWidthMode::Fixed);

        for (yaml_val, expected) in [
            ("follow_panel", ConversationPtyWidthMode::FollowPanel),
            ("fixed", ConversationPtyWidthMode::Fixed),
        ] {
            let parsed: FeaturesConfig = serde_yaml::from_str(&format!(
                "conversation_view: true\nconversation_pty_width: {yaml_val}\n"
            ))
            .expect("parse pty width mode");
            assert_eq!(parsed.conversation_pty_width, expected);
            let encoded = serde_yaml::to_string(&parsed).expect("serialize features");
            let reparsed: FeaturesConfig = serde_yaml::from_str(&encoded).expect("reparse features");
            assert_eq!(reparsed.conversation_pty_width, expected);
        }

        let rejected = serde_yaml::from_str::<FeaturesConfig>(
            "conversation_view: true\nconversation_pty_width: fixed_resize_on_terminal\n",
        );
        assert!(rejected.is_err(), "rejected option B mode must not deserialize");
    }

    #[test]
    fn conversation_why_strip_defaults_to_true_and_round_trips_false() {
        assert!(FeaturesConfig::default().conversation_why_strip);

        let absent: FeaturesConfig = serde_yaml::from_str("conversation_view: true\n").expect("parse absent flag");
        assert!(absent.conversation_why_strip);

        let disabled: FeaturesConfig = serde_yaml::from_str("conversation_view: true\nconversation_why_strip: false\n")
            .expect("parse disabled flag");
        assert!(!disabled.conversation_why_strip);

        let encoded = serde_yaml::to_string(&disabled).expect("serialize features");
        let reparsed: FeaturesConfig = serde_yaml::from_str(&encoded).expect("reparse features");
        assert!(!reparsed.conversation_why_strip);
    }

    #[test]
    fn conversation_auto_save_files_defaults_to_true_and_round_trips_false() {
        assert!(FeaturesConfig::default().conversation_auto_save_files);

        let absent: FeaturesConfig = serde_yaml::from_str("conversation_view: true\n").expect("parse absent flag");
        assert!(absent.conversation_auto_save_files);

        let disabled: FeaturesConfig =
            serde_yaml::from_str("conversation_view: true\nconversation_auto_save_files: false\n")
                .expect("parse disabled flag");
        assert!(!disabled.conversation_auto_save_files);

        let encoded = serde_yaml::to_string(&disabled).expect("serialize features");
        let reparsed: FeaturesConfig = serde_yaml::from_str(&encoded).expect("reparse features");
        assert!(!reparsed.conversation_auto_save_files);
    }

    #[test]
    fn zoom_text_boost_defaults_to_true_and_round_trips_false() {
        assert!(FeaturesConfig::default().zoom_text_boost);

        let absent: FeaturesConfig = serde_yaml::from_str("conversation_view: true\n").expect("parse absent flag");
        assert!(absent.zoom_text_boost);

        let disabled: FeaturesConfig = serde_yaml::from_str("zoom_text_boost: false\n").expect("parse disabled flag");
        assert!(!disabled.zoom_text_boost);

        let encoded = serde_yaml::to_string(&disabled).expect("serialize features");
        let reparsed: FeaturesConfig = serde_yaml::from_str(&encoded).expect("reparse features");
        assert!(!reparsed.zoom_text_boost);
    }
}
