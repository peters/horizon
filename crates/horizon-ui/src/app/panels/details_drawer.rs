use egui::{Context, Pos2, Rect};
use horizon_core::{PanelId, PanelKind};

use super::super::HorizonApp;
use super::super::panel_chrome::details::PreparedDetailsDrawer;
use super::super::panel_chrome::{
    COPIED_FEEDBACK_SECS, DetailsCollectInput, HeadLayout, HelpersReadout, PanelHead, agent_context_details,
    collect_panel_details, paint_details_drawer, prepare_details_drawer, session_tokens_details_pair,
    show_details_tool, unix_now_ms,
};
use super::{PanelSnapshot, PanelUiOutcome};

#[derive(Default)]
pub(in crate::app) struct DetailsDrawerState {
    pub(in crate::app) panel: Option<PanelId>,
    pub(in crate::app) copied_until: Option<f64>,
}

impl DetailsDrawerState {
    pub(in crate::app) fn clear(&mut self) {
        self.panel = None;
        self.copied_until = None;
    }

    pub(in crate::app) fn is_open(&self, panel_id: PanelId) -> bool {
        self.panel == Some(panel_id)
    }
}

#[derive(Default)]
pub(super) struct DetailsDrawerOutcome {
    toggle: bool,
    close: bool,
    copied_session_id: bool,
}

pub(super) struct DetailsDrawerContext<'a> {
    pub(super) panel_id: PanelId,
    pub(super) snapshot: &'a PanelSnapshot,
    pub(super) panel_rect: Rect,
    pub(super) head: PanelHead,
    pub(super) head_layout: &'a HeadLayout,
    pub(super) interactive: bool,
}

impl HorizonApp {
    pub(in crate::app) fn clear_details_drawer(&mut self) {
        self.details_drawer.clear();
    }

    pub(in crate::app) fn clear_details_drawer_if_open(&mut self, panel_id: PanelId) {
        if self.details_drawer.is_open(panel_id) {
            self.details_drawer.clear();
        }
    }

    pub(super) fn render_details_tool_and_prepare_drawer(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &DetailsDrawerContext<'_>,
        outcome: &mut PanelUiOutcome,
    ) -> (Option<PreparedDetailsDrawer>, bool) {
        let mut details_open = self.details_drawer.is_open(ctx.panel_id);
        if details_open
            && ctx.snapshot.is_focused
            && ctx.interactive
            && !ctx.snapshot.is_renaming
            && ui
                .ctx()
                .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            outcome.details.close = true;
            details_open = false;
            self.terminal_keyboard_events.retain(|entry| {
                !matches!(
                    entry.event,
                    egui::Event::Key {
                        key: egui::Key::Escape,
                        ..
                    }
                )
            });
        }
        if let Some(details_rect) = ctx.head_layout.details_rect {
            let details_tool = show_details_tool(
                ui,
                ctx.panel_id,
                details_rect,
                ctx.head_layout.details_show_word,
                details_open,
                ctx.head.boost,
                ctx.interactive,
            );
            if details_tool.toggled {
                outcome.details.toggle = true;
                if !details_open {
                    outcome.request_focus();
                }
            }
            if details_tool.has_focus {
                self.terminal_keyboard_events.retain(|entry| {
                    !matches!(
                        entry.event,
                        egui::Event::Key {
                            key: egui::Key::Enter | egui::Key::Space,
                            ..
                        }
                    )
                });
            }
        }

        let prepared_drawer = details_open
            .then(|| self.prepare_open_details_drawer(ui, ctx))
            .flatten();
        let pointer_in_drawer = prepared_drawer
            .as_ref()
            .is_some_and(|drawer| pointer_targets_drawer(ui, drawer.rect));
        (prepared_drawer, pointer_in_drawer)
    }

    pub(super) fn paint_prepared_details_drawer(
        ui: &mut egui::Ui,
        panel_id: PanelId,
        prepared_drawer: Option<PreparedDetailsDrawer>,
        interactive: bool,
        outcome: &mut PanelUiOutcome,
    ) {
        if let Some(prepared) = prepared_drawer {
            let drawer_outcome = paint_details_drawer(ui, panel_id, &prepared, interactive);
            if drawer_outcome.interacted {
                outcome.request_focus();
            }
            if drawer_outcome.copied_session_id {
                outcome.details.copied_session_id = true;
            }
        }
    }

    pub(super) fn apply_details_drawer_outcome(
        &mut self,
        ctx: &Context,
        panel_id: PanelId,
        outcome: &DetailsDrawerOutcome,
    ) {
        if outcome.close && self.details_drawer.is_open(panel_id) {
            self.details_drawer.clear();
            ctx.request_repaint();
        }
        if outcome.toggle {
            if self.details_drawer.is_open(panel_id) {
                self.details_drawer.clear();
            } else {
                self.details_drawer.panel = Some(panel_id);
                self.details_drawer.copied_until = None;
            }
            ctx.request_repaint();
        }
        if outcome.copied_session_id {
            let now = ctx.input(|input| input.time);
            self.details_drawer.copied_until = Some(now + COPIED_FEEDBACK_SECS);
            ctx.request_repaint();
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(COPIED_FEEDBACK_SECS));
        } else if self
            .details_drawer
            .copied_until
            .is_some_and(|until| ctx.input(|input| input.time) >= until)
        {
            self.details_drawer.copied_until = None;
        }
    }

    fn prepare_open_details_drawer(
        &self,
        ui: &egui::Ui,
        ctx: &DetailsDrawerContext<'_>,
    ) -> Option<PreparedDetailsDrawer> {
        let panel = self.board.panel(ctx.panel_id)?;
        let now = ui.ctx().input(|input| input.time);
        let copied_active = self.details_drawer.copied_until.is_some_and(|until| {
            if now < until {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64((until - now).max(0.05)));
                true
            } else {
                false
            }
        });
        let is_mirror = self.sync.is_mirror_panel(ctx.panel_id);
        let mirror_device_name = self.sync.mirror_origin_device_name(ctx.panel_id);
        let ssh_host = panel
            .ssh_connection
            .as_ref()
            .filter(|conn| conn.is_valid())
            .map(horizon_core::SshConnection::display_label);
        let cwd = (panel.kind != PanelKind::Ssh)
            .then_some(panel.launch_cwd.as_deref())
            .flatten();
        let home_dir = horizon_core::user_home_dir();
        let title = panel.display_title();
        let mirrored_context = || {
            self.sync
                .remote_state(ctx.panel_id)
                .and_then(|remote| remote.context.as_ref())
        };
        let now_ms = unix_now_ms();
        let context = self
            .attention
            .context_readout(&panel.local_id)
            .or_else(mirrored_context)
            .map(|readout| readout.details_value(now_ms));
        let helpers_readout = self.attention.helpers_readout(&panel.local_id);
        let helpers = helpers_readout.map(|readout| readout.details_pair(now_ms));
        let git_facts = self.attention.git_facts(&panel.local_id);
        let tokens = (!is_mirror)
            .then(|| {
                session_tokens_details_pair(
                    panel.kind,
                    git_facts,
                    helpers_readout.and_then(HelpersReadout::total_tokens_text),
                )
            })
            .flatten();
        let pairs = collect_panel_details(&DetailsCollectInput {
            title: title.as_ref(),
            kind: panel.kind,
            cwd,
            home_dir: home_dir.as_deref(),
            is_mirror,
            mirror_device_name,
            ssh_host: ssh_host.as_deref(),
            session_id: panel.session_id(),
            copied_active,
            history_size: ctx.snapshot.history_size,
            scrollback_limit: ctx.snapshot.scrollback_limit,
            context: context.as_deref(),
            tokens,
            agent_context: git_facts.map(agent_context_details).unwrap_or_default(),
            helpers,
        });
        Some(prepare_details_drawer(
            ui.painter(),
            ctx.panel_rect,
            ctx.head,
            ctx.snapshot.is_focused,
            pairs,
        ))
    }
}

fn pointer_targets_drawer(ui: &egui::Ui, drawer_rect: Rect) -> bool {
    let panel_layer = ui.layer_id();
    let ctx = ui.ctx();
    let from_global = ctx.layer_transform_from_global(panel_layer);
    let to_local = |pos: Pos2| from_global.map_or(pos, |transform| transform * pos);
    let (pointer_pos, pointer_active, press_origin) = ctx.input(|input| {
        (
            input.pointer.interact_pos().or_else(|| input.pointer.hover_pos()),
            input.pointer.any_down() || input.pointer.any_released(),
            input.pointer.press_origin(),
        )
    });
    let in_drawer_at =
        |global: Pos2| ctx.layer_id_at(global) == Some(panel_layer) && drawer_rect.contains(to_local(global));
    let currently_in_drawer = pointer_pos.is_some_and(in_drawer_at);
    let drag_from_drawer = pointer_active && press_origin.is_some_and(in_drawer_at);
    let drag_from_outside =
        pointer_active && press_origin.is_some_and(|origin| !drawer_rect.contains(to_local(origin)));
    (currently_in_drawer && !drag_from_outside) || drag_from_drawer
}
