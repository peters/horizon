use horizon_core::{AppShortcuts, PanelId, WorkspaceId};

/// Every dispatchable action in Horizon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandId {
    // Navigation
    SwitchWorkspace(WorkspaceId),
    FocusPanel(PanelId),
    FocusActiveWorkspace,
    FitActiveWorkspace,
    GoToNextAttention,

    // View
    ToggleSidebar,
    ToggleHud,
    ToggleMinimap,
    ToggleConversationView,
    ConversationTextSizeLarger,
    ConversationTextSizeSmaller,
    ConversationTextSizeAuto,
    ToggleFullscreenWindow,
    ToggleFullscreenPanel,
    ZoomReset,
    ZoomIn,
    ZoomOut,
    AlignWorkspacesHorizontally,

    // Workspace / panel
    NewPanel,
    NewIsolatedBrowser,
    OpenRemoteHosts,
    ToggleSessions,
    CreatePanelFromPreset(usize),

    // Settings
    ToggleSettings,

    // Search
    ToggleSearch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Workspace,
    Panel,
    Preset,
    Action,
}

impl Category {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workspace => "WORKSPACES",
            Self::Panel => "PANELS",
            Self::Preset => "PRESETS",
            Self::Action => "ACTIONS",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CommandEntry {
    pub id: CommandId,
    pub label: String,
    pub shortcut: Option<String>,
    /// Extra terms matched during filtering but not displayed.
    pub keywords: Vec<String>,
}

fn command_entry(id: CommandId, label: &str, shortcut: Option<String>, keywords: &[&str]) -> CommandEntry {
    CommandEntry {
        id,
        label: label.into(),
        shortcut,
        keywords: keywords.iter().map(|keyword| (*keyword).into()).collect(),
    }
}

/// Build the static list of action commands (not workspace/panel -- those are
/// dynamic and assembled at query time by the palette).
pub fn action_commands(
    shortcuts: &AppShortcuts,
    primary_label: &str,
    conversation_view_enabled: bool,
) -> Vec<CommandEntry> {
    let mut commands = workspace_commands(shortcuts, primary_label);
    commands.extend(view_commands(shortcuts, primary_label, conversation_view_enabled));
    commands.extend(global_commands(shortcuts, primary_label));
    commands
}

fn workspace_commands(shortcuts: &AppShortcuts, primary_label: &str) -> Vec<CommandEntry> {
    vec![
        command_entry(
            CommandId::NewPanel,
            "New Panel",
            Some(shortcuts.new_terminal.display_label(primary_label)),
            &["create", "terminal", "add"],
        ),
        command_entry(
            CommandId::NewIsolatedBrowser,
            "New Isolated Browser",
            None,
            &["browser", "isolated", "incognito", "private", "clean", "cookies", "web"],
        ),
        command_entry(
            CommandId::FocusActiveWorkspace,
            "Focus Active Workspace",
            Some(shortcuts.focus_active_workspace.display_label(primary_label)),
            &["workspace", "focus", "pan", "center"],
        ),
        command_entry(
            CommandId::FitActiveWorkspace,
            "Fit Active Workspace",
            Some(shortcuts.fit_active_workspace.display_label(primary_label)),
            &["workspace", "fit", "zoom", "frame"],
        ),
        command_entry(
            CommandId::OpenRemoteHosts,
            "Remote Hosts",
            Some(shortcuts.open_remote_hosts.display_label(primary_label)),
            &["ssh", "tailscale", "remote", "hosts", "nodes"],
        ),
        command_entry(
            CommandId::ToggleSessions,
            "Sessions",
            Some(shortcuts.toggle_sessions.display_label(primary_label)),
            &["session", "switch", "resume", "restore"],
        ),
        command_entry(
            CommandId::GoToNextAttention,
            "Next Agent That Needs You",
            Some(shortcuts.next_attention.display_label(primary_label)),
            &["agent", "attention", "needs", "done", "unread", "jump"],
        ),
        command_entry(
            CommandId::AlignWorkspacesHorizontally,
            "Tidy Workspaces",
            Some(shortcuts.align_workspaces_horizontally.display_label(primary_label)),
            &[
                "align",
                "arrange",
                "grid",
                "horizontal",
                "layout",
                "row",
                "sidebar",
                "order",
                "organize",
                "sort",
            ],
        ),
    ]
}

fn view_commands(shortcuts: &AppShortcuts, primary_label: &str, conversation_view_enabled: bool) -> Vec<CommandEntry> {
    let mut commands = vec![
        command_entry(
            CommandId::ToggleSidebar,
            "Toggle Sidebar",
            Some(shortcuts.toggle_sidebar.display_label(primary_label)),
            &["sidebar", "hide", "show"],
        ),
        command_entry(
            CommandId::ToggleHud,
            "Toggle HUD",
            Some(shortcuts.toggle_hud.display_label(primary_label)),
            &["heads", "up", "display", "info"],
        ),
        command_entry(
            CommandId::ToggleMinimap,
            "Toggle Minimap",
            Some(shortcuts.toggle_minimap.display_label(primary_label)),
            &["overview", "map"],
        ),
    ];
    if conversation_view_enabled {
        commands.push(command_entry(
            CommandId::ToggleConversationView,
            "Toggle conversation view",
            shortcuts
                .toggle_conversation_view
                .map(|binding| binding.display_label(primary_label)),
            &["conversation", "terminal", "view", "toggle", "agent"],
        ));
        commands.extend([
            command_entry(
                CommandId::ConversationTextSizeLarger,
                "Conversation: Larger Text",
                None,
                &["conversation", "text", "size", "larger", "bigger", "font"],
            ),
            command_entry(
                CommandId::ConversationTextSizeSmaller,
                "Conversation: Smaller Text",
                None,
                &["conversation", "text", "size", "smaller", "font"],
            ),
            command_entry(
                CommandId::ConversationTextSizeAuto,
                "Conversation: Automatic Text Size",
                None,
                &[
                    "conversation",
                    "text",
                    "size",
                    "auto",
                    "automatic",
                    "reset",
                    "default",
                    "font",
                ],
            ),
        ]);
    }
    commands.extend([
        command_entry(
            CommandId::ToggleFullscreenWindow,
            "Toggle Fullscreen (Window)",
            Some(shortcuts.fullscreen_window.display_label(primary_label)),
            &["maximize", "window", "fullscreen"],
        ),
        command_entry(
            CommandId::ToggleFullscreenPanel,
            "Toggle Fullscreen (Panel)",
            Some(shortcuts.fullscreen_panel.display_label(primary_label)),
            &["maximize", "panel", "fullscreen", "focus"],
        ),
        command_entry(
            CommandId::ZoomReset,
            "Reset Zoom",
            Some(shortcuts.zoom_reset.display_label(primary_label)),
            &["zoom", "reset", "100", "percent"],
        ),
        command_entry(
            CommandId::ZoomIn,
            "Zoom In",
            Some(shortcuts.zoom_in.display_label(primary_label)),
            &["zoom", "bigger", "enlarge"],
        ),
        command_entry(
            CommandId::ZoomOut,
            "Zoom Out",
            Some(shortcuts.zoom_out.display_label(primary_label)),
            &["zoom", "smaller", "shrink"],
        ),
    ]);
    commands
}

fn global_commands(shortcuts: &AppShortcuts, primary_label: &str) -> Vec<CommandEntry> {
    vec![
        command_entry(
            CommandId::ToggleSettings,
            "Settings",
            Some(shortcuts.toggle_settings.display_label(primary_label)),
            &["settings", "config", "preferences"],
        ),
        command_entry(
            CommandId::ToggleSearch,
            "Search Terminals",
            Some(shortcuts.search.display_label(primary_label)),
            &["find", "search", "grep", "text"],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use horizon_core::{AppShortcuts, ShortcutBinding, ShortcutKey, ShortcutModifiers};

    use super::{CommandId, action_commands};

    #[test]
    fn action_commands_have_unique_labels() {
        for enabled in [false, true] {
            let entries = action_commands(&AppShortcuts::default(), "Ctrl", enabled);
            let labels: Vec<&str> = entries.iter().map(|e| e.label.as_str()).collect();
            let mut deduped = labels.clone();
            deduped.sort_unstable();
            deduped.dedup();
            assert_eq!(labels.len(), deduped.len(), "duplicate labels found");
        }
    }

    #[test]
    fn action_commands_gate_toggle_conversation_view_and_allow_unbound_shortcut() {
        let off_entries = action_commands(&AppShortcuts::default(), "Ctrl", false);
        assert!(
            !off_entries
                .iter()
                .any(|entry| entry.id == CommandId::ToggleConversationView),
            "Toggle conversation view must stay out of the palette when the flag is off"
        );
        for entry in &off_entries {
            if entry.id == CommandId::NewIsolatedBrowser {
                assert_eq!(entry.shortcut, None);
                continue;
            }
            assert!(entry.shortcut.is_some(), "entry '{}' has no shortcut", entry.label);
        }

        let on_entries = action_commands(&AppShortcuts::default(), "Ctrl", true);
        let toggle = on_entries
            .iter()
            .find(|entry| entry.id == CommandId::ToggleConversationView)
            .expect("Toggle conversation view command when flag is on");
        assert_eq!(toggle.label, "Toggle conversation view");
        assert_eq!(toggle.shortcut, None);

        let bound_shortcuts = AppShortcuts {
            toggle_conversation_view: Some(ShortcutBinding::new(
                ShortcutModifiers::PRIMARY_SHIFT,
                ShortcutKey::Letter('T'),
            )),
            ..AppShortcuts::default()
        };
        let bound_off = action_commands(&bound_shortcuts, "Ctrl", false);
        assert!(
            !bound_off
                .iter()
                .any(|entry| entry.id == CommandId::ToggleConversationView),
            "bound Toggle conversation view must still stay out of the palette when the flag is off"
        );
        let bound_on = action_commands(&bound_shortcuts, "Cmd", true);
        let bound_toggle = bound_on
            .iter()
            .find(|entry| entry.id == CommandId::ToggleConversationView)
            .expect("Toggle conversation view command when bound and flag is on");
        assert_eq!(bound_toggle.shortcut.as_deref(), Some("Cmd+Shift+T"));
    }

    #[test]
    fn action_commands_include_workspace_alignment() {
        let entries = action_commands(&AppShortcuts::default(), "Ctrl", false);
        let entry = entries
            .iter()
            .find(|entry| entry.id == CommandId::AlignWorkspacesHorizontally)
            .expect("workspace alignment command");

        assert_eq!(entry.label, "Tidy Workspaces");
        assert_eq!(entry.shortcut.as_deref(), Some("Ctrl+Shift+A"));
    }

    #[test]
    fn action_commands_include_workspace_focus_and_fit() {
        let entries = action_commands(&AppShortcuts::default(), "Ctrl", false);

        let focus = entries
            .iter()
            .find(|entry| entry.id == CommandId::FocusActiveWorkspace)
            .expect("workspace focus command");
        let fit = entries
            .iter()
            .find(|entry| entry.id == CommandId::FitActiveWorkspace)
            .expect("workspace fit command");

        assert_eq!(focus.shortcut.as_deref(), Some("Ctrl+Shift+W"));
        assert_eq!(fit.shortcut.as_deref(), Some("Ctrl+Shift+9"));
    }

    #[test]
    fn action_commands_reflect_custom_shortcuts() {
        let shortcuts = AppShortcuts {
            toggle_sidebar: ShortcutBinding::new(ShortcutModifiers::ALT, ShortcutKey::Letter('S')),
            ..AppShortcuts::default()
        };

        let entries = action_commands(&shortcuts, "Cmd", false);
        let entry = entries
            .iter()
            .find(|entry| entry.id == CommandId::ToggleSidebar)
            .expect("toggle sidebar command");

        assert_eq!(entry.shortcut.as_deref(), Some("Alt+S"));
    }
}
