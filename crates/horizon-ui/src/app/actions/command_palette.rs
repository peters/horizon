use egui::Context;
use horizon_core::{ConversationTextSize, PanelId, PanelKind, PanelView};

use crate::app::HorizonApp;
use crate::app::shortcuts::shortcut_pressed;
use crate::command_palette::{CommandPalette, PaletteAction};
use crate::command_registry::CommandId;
use crate::search_overlay::SearchOverlay;

use super::support::{
    command_palette_panel_entries, command_palette_preset_entries, command_palette_workspace_entries,
    detached_workspace_ids,
};

impl HorizonApp {
    pub(in crate::app) fn open_command_palette(&mut self) {
        if self.root_viewport_stabilization_blocks_interaction() {
            return;
        }
        self.command_palette = Some(CommandPalette::new());
    }

    fn toggle_command_palette(&mut self) {
        self.command_palette = if self.command_palette.is_some() {
            None
        } else {
            Some(CommandPalette::new())
        };
    }

    pub(in crate::app) fn render_command_palette(&mut self, ctx: &Context) {
        if self.command_palette.is_none() {
            return;
        }

        let mut hidden_workspace_ids = detached_workspace_ids(&self.board, &self.detached_workspaces);
        for workspace in &self.board.workspaces {
            if !self.is_workspace_visible_in_board_mode(workspace.id) {
                hidden_workspace_ids.insert(workspace.id);
            }
        }
        let workspace_entries =
            command_palette_workspace_entries(&self.board, &hidden_workspace_ids, self.board.active_workspace);
        let panel_entries = command_palette_panel_entries(&self.board, &hidden_workspace_ids);
        let preset_entries = command_palette_preset_entries(&self.presets);

        let Some(palette) = self.command_palette.as_mut() else {
            return;
        };
        let action = palette.show(
            ctx,
            &workspace_entries,
            &panel_entries,
            &preset_entries,
            &self.action_commands_cache,
        );
        match action {
            PaletteAction::None => {}
            PaletteAction::Cancelled => {
                self.command_palette = None;
                if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
                    self.consume_navigation_key(
                        ctx,
                        horizon_core::ShortcutBinding::new(
                            horizon_core::ShortcutModifiers::NONE,
                            horizon_core::ShortcutKey::Escape,
                        ),
                    );
                }
            }
            PaletteAction::Execute(cmd) => {
                self.command_palette = None;
                self.execute_command(ctx, &cmd);
            }
        }
    }

    pub(in crate::app) fn execute_command(&mut self, ctx: &Context, cmd: &CommandId) {
        match *cmd {
            CommandId::SwitchWorkspace(workspace_id) => {
                let _ = self.focus_workspace_visible(ctx, workspace_id, true);
            }
            CommandId::FocusPanel(panel_id) => self.reveal_selected_panel(ctx, panel_id),
            CommandId::FocusActiveWorkspace => {
                let _ = self.focus_active_workspace(ctx, false);
            }
            CommandId::FitActiveWorkspace => {
                let _ = self.fit_active_workspace(ctx);
            }
            CommandId::GoToNextAttention => self.go_to_next_attention(ctx),
            CommandId::ToggleSidebar => self.sidebar_visible = !self.sidebar_visible,
            CommandId::ToggleHud => self.hud_visible = !self.hud_visible,
            CommandId::ToggleMinimap => self.minimap_visible = !self.minimap_visible,
            CommandId::ToggleConversationView => self.toggle_focused_panel_conversation_view(ctx),
            CommandId::ConversationTextSizeLarger => {
                self.adjust_focused_panel_conversation_text_size(ctx, ConversationTextSize::larger);
            }
            CommandId::ConversationTextSizeSmaller => {
                self.adjust_focused_panel_conversation_text_size(ctx, ConversationTextSize::smaller);
            }
            CommandId::ConversationTextSizeAuto => {
                self.adjust_focused_panel_conversation_text_size(ctx, |_| ConversationTextSize::AUTO);
            }
            CommandId::ToggleFullscreenWindow => {
                let is_fullscreen = ctx.input(|input| input.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!is_fullscreen));
            }
            CommandId::ToggleFullscreenPanel => {
                self.fullscreen_panel = if self.fullscreen_panel.is_some() {
                    None
                } else {
                    self.board.focused
                };
            }
            CommandId::ZoomReset => {
                let canvas_rect = self.canvas_rect(ctx);
                let _ = self.zoom_reset(canvas_rect, canvas_rect.center());
            }
            CommandId::ZoomIn => {
                let canvas_rect = self.canvas_rect(ctx);
                let _ = self.zoom_canvas_at(canvas_rect, canvas_rect.center(), self.canvas_view.zoom * 1.1);
            }
            CommandId::ZoomOut => {
                let canvas_rect = self.canvas_rect(ctx);
                let _ = self.zoom_canvas_at(canvas_rect, canvas_rect.center(), self.canvas_view.zoom / 1.1);
            }
            CommandId::AlignWorkspacesHorizontally => {
                // The shared action settles the view on the row head; the
                // interactive shortcut re-frames the workspace that was
                // active before the alignment instead.
                let _ = self.tidy_attached_workspaces(ctx, super::tidy::TidyScope::ActiveBoard);
                if self.sync.is_local_board_mode() {
                    self.reframe_active_workspace_after_alignment(ctx);
                }
            }
            CommandId::NewPanel => {
                let workspace_id = self.ensure_workspace_visible(ctx);
                if let Some(preset) = self.presets.first().cloned() {
                    self.add_panel_to_workspace(ctx, workspace_id, preset, None);
                } else {
                    self.create_panel(ctx);
                }
            }
            CommandId::NewIsolatedBrowser => {
                let workspace_id = self
                    .board
                    .active_workspace
                    .unwrap_or_else(|| self.ensure_workspace_visible(ctx));
                let _ = self.open_isolated_browser_in_workspace(ctx, workspace_id);
            }
            CommandId::OpenRemoteHosts => self.toggle_remote_hosts_overlay(ctx),
            CommandId::ToggleSessions => self.toggle_session_manager(),
            CommandId::CreatePanelFromPreset(index) => {
                if let Some(preset) = self.presets.get(index).cloned() {
                    let workspace_id = self
                        .board
                        .active_workspace
                        .unwrap_or_else(|| self.ensure_workspace_visible(ctx));
                    self.add_panel_to_workspace(ctx, workspace_id, preset, None);
                }
            }
            CommandId::ToggleSettings => self.toggle_settings(),
            CommandId::ToggleSearch => {
                // Focus the toolbar search input (or create it with focus
                // if it doesn't exist yet).
                if let Some(overlay) = &mut self.search_overlay {
                    overlay.focus();
                } else {
                    self.search_overlay = Some(SearchOverlay::new());
                }
            }
        }
    }

    pub(in crate::app) fn handle_shortcuts(&mut self, ctx: &Context) {
        if self.root_viewport_stabilization_blocks_interaction() {
            return;
        }
        let shortcut_bindings: &[(_, CommandId)] = &[
            (self.shortcuts.zoom_reset, CommandId::ZoomReset),
            (self.shortcuts.zoom_in, CommandId::ZoomIn),
            (self.shortcuts.zoom_out, CommandId::ZoomOut),
            (self.shortcuts.focus_active_workspace, CommandId::FocusActiveWorkspace),
            (self.shortcuts.fit_active_workspace, CommandId::FitActiveWorkspace),
            (self.shortcuts.next_attention, CommandId::GoToNextAttention),
            (
                self.shortcuts.align_workspaces_horizontally,
                CommandId::AlignWorkspacesHorizontally,
            ),
            (self.shortcuts.toggle_settings, CommandId::ToggleSettings),
            (self.shortcuts.toggle_sidebar, CommandId::ToggleSidebar),
            (self.shortcuts.toggle_hud, CommandId::ToggleHud),
            (self.shortcuts.toggle_minimap, CommandId::ToggleMinimap),
            (self.shortcuts.open_remote_hosts, CommandId::OpenRemoteHosts),
            (self.shortcuts.toggle_sessions, CommandId::ToggleSessions),
            (self.shortcuts.new_terminal, CommandId::NewPanel),
            (self.shortcuts.search, CommandId::ToggleSearch),
        ];

        let (toggle_palette, triggered_command) = ctx.input(|input| {
            let palette = shortcut_pressed(input, self.shortcuts.command_palette);
            let command = shortcut_bindings
                .iter()
                .find(|(binding, _)| shortcut_pressed(input, *binding))
                .map(|(binding, id)| (*binding, id.clone()))
                .or_else(|| {
                    self.template_config
                        .features
                        .conversation_view
                        .then_some(self.shortcuts.toggle_conversation_view)
                        .flatten()
                        .filter(|binding| shortcut_pressed(input, *binding))
                        .map(|binding| (binding, CommandId::ToggleConversationView))
                });
            (palette, command)
        });

        if toggle_palette {
            self.toggle_command_palette();
            self.consume_navigation_key(ctx, self.shortcuts.command_palette);
        }
        if let Some((binding, command_id)) = triggered_command {
            self.execute_command(ctx, &command_id);
            self.consume_navigation_key(ctx, binding);
        }
    }

    pub(in crate::app) fn set_panel_conversation_view(&mut self, ctx: &Context, panel_id: PanelId, view: PanelView) {
        if !self.template_config.features.conversation_view {
            return;
        }
        let Some(kind) = self
            .board
            .panel_mut(panel_id)
            .and_then(|panel| panel.set_view(view).then_some(panel.kind))
        else {
            if view == PanelView::Conversation {
                self.reopen_composer_in_fallback(ctx, panel_id);
            }
            return;
        };
        self.sync_composer_focus_for_view(ctx, panel_id, view);
        if view == PanelView::Terminal {
            self.panel_render_caches.conversation_image_caches.remove(&panel_id);
        }
        self.mark_runtime_dirty();
        self.remember_conversation_view_for_kind(kind, view);
        ctx.request_repaint();
    }

    pub(in crate::app) fn set_panel_conversation_text_size(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        size: ConversationTextSize,
    ) {
        if !self.template_config.features.conversation_view {
            return;
        }
        let changed = self
            .board
            .panel_mut(panel_id)
            .is_some_and(|panel| panel.set_conversation_text_size(size));
        if !changed {
            return;
        }
        self.mark_runtime_dirty();
        ctx.request_repaint();
    }

    fn adjust_focused_panel_conversation_text_size(
        &mut self,
        ctx: &Context,
        transform: impl FnOnce(ConversationTextSize) -> ConversationTextSize,
    ) {
        if !self.template_config.features.conversation_view {
            return;
        }
        let Some(panel_id) = self.board.focused else {
            return;
        };
        let Some(current) = self.board.panel(panel_id).and_then(|panel| {
            (panel.effective_view(true) == PanelView::Conversation && panel.conversation().fallback_reason().is_none())
                .then(|| panel.conversation_text_size())
        }) else {
            return;
        };
        self.set_panel_conversation_text_size(ctx, panel_id, transform(current));
    }

    pub(in crate::app) fn toggle_focused_panel_conversation_view(&mut self, ctx: &Context) {
        if !self.template_config.features.conversation_view {
            return;
        }
        let Some(panel_id) = self.board.focused else {
            return;
        };
        let Some((kind, next_view)) = self
            .board
            .panel_mut(panel_id)
            .and_then(|panel| panel.toggle_view(true).map(|view| (panel.kind, view)))
        else {
            return;
        };
        self.sync_composer_focus_for_view(ctx, panel_id, next_view);
        if next_view == PanelView::Terminal {
            self.panel_render_caches.conversation_image_caches.remove(&panel_id);
        }
        self.mark_runtime_dirty();
        self.remember_conversation_view_for_kind(kind, next_view);
        ctx.request_repaint();
    }

    fn remember_conversation_view_for_kind(&mut self, kind: PanelKind, view: PanelView) {
        if !self.template_config.features.conversation_view || kind.conversation_agent_kind().is_none() {
            return;
        }
        if self.template_config.features.conversation_views.get(&kind).copied() == Some(view) {
            return;
        }
        let _ = self.persist_config_change("features.conversation_views", |config| {
            let _ = config.features.remember_conversation_view(kind, view);
        });
    }
}
