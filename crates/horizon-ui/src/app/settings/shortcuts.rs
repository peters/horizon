use egui::{Align, Color32, Layout, RichText, Ui, Vec2};
use horizon_core::{Config, ShortcutBinding, ShortcutsConfig};

use super::widgets::{self, CardScope};
use crate::app::shortcut_inventory::{
    copy_selection_shortcut_label, paste_shortcut_label, ssh_reconnect_shortcut_conflicts,
};
use crate::app::util;
use crate::terminal_widget::SSH_RECONNECT_SHORTCUT;
use crate::theme;

const KEY_CHIP_WIDTH: f32 = 152.0;
const ROW_GAP: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditableShortcut {
    CommandPalette,
    NewTerminal,
    FocusWorkspace,
    FitWorkspace,
    NextAttention,
    RemoteHosts,
    Sessions,
    ToggleSidebar,
    ToggleHud,
    ToggleMinimap,
    ToggleConversationView,
    AlignWorkspaces,
    ToggleSettings,
    ResetZoom,
    ZoomIn,
    ZoomOut,
    FullscreenPanel,
    ExitFullscreen,
    FullscreenWindow,
    SearchTerminals,
}

impl EditableShortcut {
    const GLOBAL: [Self; 10] = [
        Self::CommandPalette,
        Self::NewTerminal,
        Self::NextAttention,
        Self::SearchTerminals,
        Self::RemoteHosts,
        Self::Sessions,
        Self::FocusWorkspace,
        Self::FitWorkspace,
        Self::AlignWorkspaces,
        Self::ToggleSettings,
    ];

    const VIEW: [Self; 10] = [
        Self::ToggleSidebar,
        Self::ToggleHud,
        Self::ToggleMinimap,
        Self::ToggleConversationView,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ResetZoom,
        Self::FullscreenPanel,
        Self::ExitFullscreen,
        Self::FullscreenWindow,
    ];

    #[cfg(test)]
    const ALL: [Self; 20] = [
        Self::CommandPalette,
        Self::NewTerminal,
        Self::NextAttention,
        Self::SearchTerminals,
        Self::RemoteHosts,
        Self::Sessions,
        Self::FocusWorkspace,
        Self::FitWorkspace,
        Self::AlignWorkspaces,
        Self::ToggleSettings,
        Self::ToggleSidebar,
        Self::ToggleHud,
        Self::ToggleMinimap,
        Self::ToggleConversationView,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ResetZoom,
        Self::FullscreenPanel,
        Self::ExitFullscreen,
        Self::FullscreenWindow,
    ];

    fn id_key(self) -> &'static str {
        match self {
            Self::CommandPalette => "command_palette",
            Self::NewTerminal => "new_terminal",
            Self::FocusWorkspace => "focus_active_workspace",
            Self::FitWorkspace => "fit_active_workspace",
            Self::NextAttention => "next_attention",
            Self::RemoteHosts => "open_remote_hosts",
            Self::Sessions => "toggle_sessions",
            Self::ToggleSidebar => "toggle_sidebar",
            Self::ToggleHud => "toggle_hud",
            Self::ToggleMinimap => "toggle_minimap",
            Self::ToggleConversationView => "toggle_conversation_view",
            Self::AlignWorkspaces => "align_workspaces_horizontally",
            Self::ToggleSettings => "toggle_settings",
            Self::ResetZoom => "zoom_reset",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::FullscreenPanel => "fullscreen_panel",
            Self::ExitFullscreen => "exit_fullscreen_panel",
            Self::FullscreenWindow => "fullscreen_window",
            Self::SearchTerminals => "search",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::CommandPalette => "Command Palette",
            Self::NewTerminal => "New Terminal",
            Self::FocusWorkspace => "Focus Workspace",
            Self::FitWorkspace => "Fit Workspace",
            Self::NextAttention => "Next Agent That Needs You",
            Self::RemoteHosts => "Remote Hosts",
            Self::Sessions => "Sessions",
            Self::ToggleSidebar => "Toggle Sidebar",
            Self::ToggleHud => "Toggle HUD",
            Self::ToggleMinimap => "Toggle Minimap",
            Self::ToggleConversationView => "Toggle Conversation View",
            Self::AlignWorkspaces => "Tidy Workspaces",
            Self::ToggleSettings => "Toggle Settings",
            Self::ResetZoom => "Reset Zoom",
            Self::ZoomIn => "Zoom In",
            Self::ZoomOut => "Zoom Out",
            Self::FullscreenPanel => "Fullscreen Panel",
            Self::ExitFullscreen => "Exit Fullscreen",
            Self::FullscreenWindow => "Fullscreen Window",
            Self::SearchTerminals => "Search Terminals",
        }
    }

    fn value(self, shortcuts: &ShortcutsConfig) -> &str {
        match self {
            Self::CommandPalette => &shortcuts.command_palette,
            Self::NewTerminal => &shortcuts.new_terminal,
            Self::FocusWorkspace => &shortcuts.focus_active_workspace,
            Self::FitWorkspace => &shortcuts.fit_active_workspace,
            Self::NextAttention => &shortcuts.next_attention,
            Self::RemoteHosts => &shortcuts.open_remote_hosts,
            Self::Sessions => &shortcuts.toggle_sessions,
            Self::ToggleSidebar => &shortcuts.toggle_sidebar,
            Self::ToggleHud => &shortcuts.toggle_hud,
            Self::ToggleMinimap => &shortcuts.toggle_minimap,
            Self::ToggleConversationView => &shortcuts.toggle_conversation_view,
            Self::AlignWorkspaces => &shortcuts.align_workspaces_horizontally,
            Self::ToggleSettings => &shortcuts.toggle_settings,
            Self::ResetZoom => &shortcuts.zoom_reset,
            Self::ZoomIn => &shortcuts.zoom_in,
            Self::ZoomOut => &shortcuts.zoom_out,
            Self::FullscreenPanel => &shortcuts.fullscreen_panel,
            Self::ExitFullscreen => &shortcuts.exit_fullscreen_panel,
            Self::FullscreenWindow => &shortcuts.fullscreen_window,
            Self::SearchTerminals => &shortcuts.search,
        }
    }

    fn allows_empty(self) -> bool {
        matches!(self, Self::ToggleConversationView)
    }

    fn is_visible(self, conversation_view_enabled: bool) -> bool {
        !matches!(self, Self::ToggleConversationView) || conversation_view_enabled
    }

    fn validate(self, value: &str) -> horizon_core::Result<()> {
        if self.allows_empty() {
            ShortcutBinding::parse_optional(value).map(|_| ())
        } else {
            ShortcutBinding::parse(value).map(|_| ())
        }
    }

    fn value_mut(self, shortcuts: &mut ShortcutsConfig) -> &mut String {
        match self {
            Self::CommandPalette => &mut shortcuts.command_palette,
            Self::NewTerminal => &mut shortcuts.new_terminal,
            Self::FocusWorkspace => &mut shortcuts.focus_active_workspace,
            Self::FitWorkspace => &mut shortcuts.fit_active_workspace,
            Self::NextAttention => &mut shortcuts.next_attention,
            Self::RemoteHosts => &mut shortcuts.open_remote_hosts,
            Self::Sessions => &mut shortcuts.toggle_sessions,
            Self::ToggleSidebar => &mut shortcuts.toggle_sidebar,
            Self::ToggleHud => &mut shortcuts.toggle_hud,
            Self::ToggleMinimap => &mut shortcuts.toggle_minimap,
            Self::ToggleConversationView => &mut shortcuts.toggle_conversation_view,
            Self::AlignWorkspaces => &mut shortcuts.align_workspaces_horizontally,
            Self::ToggleSettings => &mut shortcuts.toggle_settings,
            Self::ResetZoom => &mut shortcuts.zoom_reset,
            Self::ZoomIn => &mut shortcuts.zoom_in,
            Self::ZoomOut => &mut shortcuts.zoom_out,
            Self::FullscreenPanel => &mut shortcuts.fullscreen_panel,
            Self::ExitFullscreen => &mut shortcuts.exit_fullscreen_panel,
            Self::FullscreenWindow => &mut shortcuts.fullscreen_window,
            Self::SearchTerminals => &mut shortcuts.search,
        }
    }
}

/// Render the Shortcuts settings section as responsive cards: Global, View, and Built in.
/// Returns `true` when any binding changed.
pub(super) fn render(ui: &mut Ui, config: &mut Config) -> bool {
    let mut changed = false;

    // Cross-field validation for duplicates/overlaps. Skip if any individual
    // binding failed to parse (those errors are shown under their own rows).
    let all_parse = EditableShortcut::GLOBAL
        .iter()
        .chain(EditableShortcut::VIEW.iter())
        .all(|shortcut| shortcut.validate(shortcut.value(&config.shortcuts)).is_ok());
    if all_parse && let Err(horizon_core::Error::Config(msg)) = config.shortcuts.resolve() {
        ui.add(egui::Label::new(RichText::new(msg).color(theme::PALETTE_RED()).size(12.0)).wrap());
        ui.add_space(10.0);
    }

    let conversation_view_enabled = config.features.conversation_view;
    widgets::cards_grid(ui, 3, |ui, index| match index {
        0 => {
            widgets::card(ui, "GLOBAL", None, |ui, scope| {
                for shortcut in EditableShortcut::GLOBAL {
                    changed |= editable_shortcut_row(ui, scope, shortcut, &mut config.shortcuts);
                }
            });
        }
        1 => {
            widgets::card(ui, "VIEW", None, |ui, scope| {
                for shortcut in EditableShortcut::VIEW {
                    if !shortcut.is_visible(conversation_view_enabled) {
                        continue;
                    }
                    changed |= editable_shortcut_row(ui, scope, shortcut, &mut config.shortcuts);
                }
            });
        }
        _ => {
            render_built_in_card(ui, config);
        }
    });

    changed
}

fn editable_shortcut_row(
    ui: &mut Ui,
    scope: &mut CardScope,
    shortcut: EditableShortcut,
    shortcuts: &mut ShortcutsConfig,
) -> bool {
    let value = shortcut.value_mut(shortcuts);
    let validation = shortcut.validate(value);
    let is_valid = validation.is_ok();
    let hint = shortcut.allows_empty().then_some("Not set");
    let mut row_changed = false;

    scope.compact_row(ui, |ui| {
        let inner_width = ui.available_width().max(1.0);
        let chip_width = KEY_CHIP_WIDTH.min((inner_width * 0.48).max(96.0));
        let label_width = (inner_width - chip_width - ROW_GAP).max(1.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(Vec2::new(label_width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                ui.set_width(label_width);
                ui.add(egui::Label::new(RichText::new(shortcut.label()).size(13.0).color(theme::FG()).strong()).wrap());
            });
            ui.add_space(ROW_GAP);
            let id = ui.scope_id().with(("shortcut_chip", shortcut.id_key()));
            row_changed = widgets::key_chip_input(ui, id, value, is_valid, hint, chip_width).changed();
        });

        if let Err(horizon_core::Error::Config(msg)) = &validation {
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(msg.as_str()).color(theme::PALETTE_RED()).size(12.0)).wrap());
        }
    });

    row_changed
}

fn render_built_in_card(ui: &mut Ui, config: &Config) {
    let primary_label = util::primary_shortcut_label();
    let (reconnect_note, reconnect_note_color) = reconnect_shortcut_note(config);
    let copy_label = copy_selection_shortcut_label(primary_label);
    let paste_label = paste_shortcut_label(primary_label);
    let reconnect_label = SSH_RECONNECT_SHORTCUT.display_label(primary_label);

    let mut tag = |ui: &mut Ui| {
        widgets::status_tag(ui, "Not editable", theme::FG_SOFT());
    };
    widgets::card(ui, "BUILT IN", Some(&mut tag), |ui, scope| {
        static_shortcut_row(ui, scope, "Copy Selection", &copy_label, None, theme::FG_SOFT());
        static_shortcut_row(ui, scope, "Paste", &paste_label, None, theme::FG_SOFT());
        static_shortcut_row(
            ui,
            scope,
            "Reconnect SSH Panel",
            &reconnect_label,
            Some(reconnect_note),
            reconnect_note_color,
        );
        scope.note_row(ui, contextual_shortcuts_hint());
    });
}

fn static_shortcut_row(
    ui: &mut Ui,
    scope: &mut CardScope,
    label: &str,
    value: &str,
    note: Option<&str>,
    note_color: Color32,
) {
    scope.compact_row(ui, |ui| {
        let inner_width = ui.available_width().max(1.0);
        ui.horizontal(|ui| {
            ui.set_min_width(inner_width);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(value).color(theme::FG_SOFT()).size(12.0).monospace());
                ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                    ui.add(egui::Label::new(RichText::new(label).size(13.0).color(theme::FG()).strong()).wrap());
                    if let Some(note) = note {
                        ui.add_space(2.0);
                        ui.add(egui::Label::new(RichText::new(note).color(note_color).size(12.0)).wrap());
                    }
                });
            });
        });
    });
}

fn reconnect_shortcut_note(config: &Config) -> (&'static str, Color32) {
    match config.shortcuts.resolve() {
        Ok(shortcuts) if ssh_reconnect_shortcut_conflicts(&shortcuts, config.features.conversation_view) => (
            "Disabled while another global shortcut uses the same binding.",
            theme::PALETTE_RED(),
        ),
        Ok(_) => ("Available when a disconnected SSH panel is focused.", theme::FG_SOFT()),
        Err(_) => (
            "Fix shortcut validation errors to confirm whether this shortcut is available.",
            theme::PALETTE_RED(),
        ),
    }
}

fn contextual_shortcuts_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "These shortcuts use macOS clipboard conventions and are shown here for reference; they are not editable."
    } else {
        "These shortcuts are shown here for reference; they are not editable. Plain Ctrl+C still reaches the terminal, so copy uses Ctrl+Shift+C."
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::ShortcutsConfig;

    use super::EditableShortcut;

    #[test]
    fn editable_shortcuts_include_search_terminals() {
        assert!(EditableShortcut::ALL.contains(&EditableShortcut::SearchTerminals));
    }

    #[test]
    fn editable_shortcut_rows_update_the_expected_config_field() {
        let mut shortcuts = ShortcutsConfig::default();
        *EditableShortcut::SearchTerminals.value_mut(&mut shortcuts) = "Alt+F".to_string();

        assert_eq!(shortcuts.search, "Alt+F");
    }
}
