use std::ops::Deref;

use horizon_core::{AppShortcuts, ShortcutBinding};

use crate::terminal_widget::SSH_RECONNECT_SHORTCUT;

const MAX_GLOBAL_SHORTCUT_COUNT: usize = 20;

/// Stack-allocated slice of active global shortcuts so per-frame callers avoid
/// heap allocations while skipping unbound or feature-gated actions.
pub(crate) struct GlobalShortcutBindings {
    items: [ShortcutBinding; MAX_GLOBAL_SHORTCUT_COUNT],
    len: usize,
}

impl GlobalShortcutBindings {
    pub(crate) fn as_slice(&self) -> &[ShortcutBinding] {
        &self.items[..self.len]
    }
}

impl Deref for GlobalShortcutBindings {
    type Target = [ShortcutBinding];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

pub(crate) fn global_shortcut_bindings(
    shortcuts: &AppShortcuts,
    conversation_view_enabled: bool,
) -> GlobalShortcutBindings {
    let mut items = [
        shortcuts.command_palette,
        shortcuts.new_terminal,
        shortcuts.focus_active_workspace,
        shortcuts.fit_active_workspace,
        shortcuts.open_remote_hosts,
        shortcuts.toggle_sessions,
        shortcuts.toggle_sidebar,
        shortcuts.toggle_hud,
        shortcuts.toggle_minimap,
        shortcuts.align_workspaces_horizontally,
        shortcuts.toggle_settings,
        shortcuts.zoom_reset,
        shortcuts.zoom_in,
        shortcuts.zoom_out,
        shortcuts.fullscreen_panel,
        shortcuts.exit_fullscreen_panel,
        shortcuts.fullscreen_window,
        shortcuts.search,
        shortcuts.next_attention,
        shortcuts.command_palette,
    ];
    let mut len = MAX_GLOBAL_SHORTCUT_COUNT - 1;
    if conversation_view_enabled && let Some(binding) = shortcuts.toggle_conversation_view {
        items[len] = binding;
        len += 1;
    }
    GlobalShortcutBindings { items, len }
}

pub(crate) fn ssh_reconnect_shortcut_conflicts(shortcuts: &AppShortcuts, conversation_view_enabled: bool) -> bool {
    global_shortcut_bindings(shortcuts, conversation_view_enabled)
        .iter()
        .any(|binding| binding.overlaps(SSH_RECONNECT_SHORTCUT))
}

pub(crate) fn copy_selection_shortcut_label(primary_label: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("{primary_label}+C")
    } else {
        format!("{primary_label}+Shift+C")
    }
}

pub(crate) fn paste_shortcut_label(primary_label: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("{primary_label}+V")
    } else {
        format!("{primary_label}+Shift+V")
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{ShortcutBinding, ShortcutKey, ShortcutModifiers};

    use super::{
        copy_selection_shortcut_label, global_shortcut_bindings, paste_shortcut_label, ssh_reconnect_shortcut_conflicts,
    };
    use crate::terminal_widget::SSH_RECONNECT_SHORTCUT;

    #[test]
    fn default_global_shortcuts_leave_local_ssh_reconnect_available() {
        assert!(!ssh_reconnect_shortcut_conflicts(
            &horizon_core::AppShortcuts::default(),
            false
        ));
        assert!(!ssh_reconnect_shortcut_conflicts(
            &horizon_core::AppShortcuts::default(),
            true
        ));
    }

    #[test]
    fn matching_global_shortcut_disables_local_ssh_reconnect() {
        let shortcuts = horizon_core::AppShortcuts {
            open_remote_hosts: SSH_RECONNECT_SHORTCUT,
            ..horizon_core::AppShortcuts::default()
        };

        assert!(ssh_reconnect_shortcut_conflicts(&shortcuts, false));
    }

    #[test]
    fn overlapping_mac_command_shortcut_disables_local_ssh_reconnect() {
        let shortcuts = horizon_core::AppShortcuts {
            open_remote_hosts: ShortcutBinding::new(
                ShortcutModifiers::MAC_CMD.plus(ShortcutModifiers::SHIFT),
                ShortcutKey::Letter('R'),
            ),
            ..horizon_core::AppShortcuts::default()
        };

        assert!(ssh_reconnect_shortcut_conflicts(&shortcuts, false));
    }

    #[test]
    fn global_shortcut_bindings_include_command_palette_and_search_bindings() {
        let shortcuts = horizon_core::AppShortcuts {
            command_palette: ShortcutBinding::new(ShortcutModifiers::PRIMARY_SHIFT, ShortcutKey::Letter('P')),
            search: ShortcutBinding::new(ShortcutModifiers::PRIMARY_SHIFT, ShortcutKey::Letter('G')),
            ..horizon_core::AppShortcuts::default()
        };

        let bindings = global_shortcut_bindings(&shortcuts, false);
        assert!(bindings.contains(&shortcuts.command_palette));
        assert!(bindings.contains(&shortcuts.search));
    }

    #[test]
    fn toggle_conversation_view_enters_global_bindings_only_when_bound_and_enabled() {
        let custom = ShortcutBinding::new(ShortcutModifiers::PRIMARY_SHIFT, ShortcutKey::Letter('T'));
        let unbound = horizon_core::AppShortcuts::default();
        assert!(!global_shortcut_bindings(&unbound, false).contains(&custom));
        assert!(!global_shortcut_bindings(&unbound, true).contains(&custom));

        let bound = horizon_core::AppShortcuts {
            toggle_conversation_view: Some(custom),
            ..horizon_core::AppShortcuts::default()
        };
        assert!(!global_shortcut_bindings(&bound, false).contains(&custom));
        assert!(global_shortcut_bindings(&bound, true).contains(&custom));

        let bound_to_ssh_reconnect = horizon_core::AppShortcuts {
            toggle_conversation_view: Some(SSH_RECONNECT_SHORTCUT),
            ..horizon_core::AppShortcuts::default()
        };
        assert!(!ssh_reconnect_shortcut_conflicts(&bound_to_ssh_reconnect, false));
        assert!(ssh_reconnect_shortcut_conflicts(&bound_to_ssh_reconnect, true));
    }

    #[test]
    fn copy_and_paste_shortcut_labels_match_platform_conventions() {
        let primary_label = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
        let copy = copy_selection_shortcut_label(primary_label);
        let paste = paste_shortcut_label(primary_label);

        if cfg!(target_os = "macos") {
            assert_eq!(copy, "Cmd+C");
            assert_eq!(paste, "Cmd+V");
        } else {
            assert_eq!(copy, "Ctrl+Shift+C");
            assert_eq!(paste, "Ctrl+Shift+V");
        }
    }
}
