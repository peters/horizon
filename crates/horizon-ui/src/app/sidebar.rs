mod activity_order;
mod caption;
mod fold;
mod list;
mod machine_sessions;
mod machines;
mod machines_footer;
mod menus;
mod new_workspace;
mod panel_rows;
pub(in crate::app) mod place;
mod rich_menu;
mod rows;
mod state_marks;
mod text;
mod threads;
mod toolbar;

pub(in crate::app) use list::ListCache;
pub(in crate::app) use panel_rows::format_brief_tooltip;

/// Per-run state owned by the sidebar chrome (collapsible workspace folds,
/// cached caption count strings, activity sort cache, and the cached `Threads` view).
#[derive(Default)]
pub(in crate::app) struct SidebarChrome {
    pub(super) folds: fold::Folds,
    pub(super) counts: caption::Counts,
    pub(super) order: activity_order::WorkspaceOrderState,
    pub(super) threads: threads::ThreadsState,
    pub(super) machines: machines_footer::MachinesFooterState,
}

use std::collections::HashMap;

use egui::{Color32, Context, CornerRadius, CursorIcon, Id, Order, Pos2, Rect, Sense, Stroke, Vec2};
use horizon_core::agent_work::AgentBrief;
use horizon_core::browser::manifest::machine::MachinePanelPreset;
use horizon_core::{
    Attention, PanelId, PanelKind, SidebarView, SidebarWorkspaceOrder, WorkspaceDockSide, WorkspaceId, WorkspaceLayout,
    WorkspacePlace,
};

use crate::theme;

use self::list::WorkspaceRow;
use super::util;
use super::workspace::WorkspaceLayoutCapabilities;
use super::{HorizonApp, SIDEBAR_WIDTH, TOOLBAR_HEIGHT};

struct WorkspaceSidebarEntry {
    id: WorkspaceId,
    local_id: String,
    name: String,
    place: WorkspacePlace,
    color: Color32,
    is_active: bool,
    detached: bool,
    capabilities: WorkspaceLayoutCapabilities,
    panels: Vec<SidebarPanelEntry>,
    /// Factual workspace status (agent activity and panel count).
    row: WorkspaceRow,
}

#[derive(Clone)]
struct SidebarPanelEntry {
    id: PanelId,
    /// The panel's whole title.
    title: String,
    /// What the row says: an agent's task, or the title. Empty while the row
    /// does not show.
    label: String,
    kind: PanelKind,
    is_focused: bool,
    attention: Attention,
    brief: Option<AgentBrief>,
}

#[derive(Default)]
struct SidebarActions {
    select_view: Option<SidebarView>,
    select_workspace_order: Option<SidebarWorkspaceOrder>,
    toggle_older_fold: bool,
    create_workspace: bool,
    fit_active_workspace: bool,
    toggle_fold: Option<String>,
    toggle_machines_fold: bool,
    select_workspace: Option<WorkspaceId>,
    workspace_drop: Option<SidebarWorkspaceDropAction>,
    focus_panel: Option<PanelId>,
    pan_to_panel: Option<PanelId>,
    pan_to_workspace: Option<WorkspaceId>,
    detach_workspace: Option<WorkspaceId>,
    reattach_workspace: Option<WorkspaceId>,
    close_panel: Option<PanelId>,
    close_panel_on_home: Option<PanelId>,
    toggle_sync_fit: Option<PanelId>,
    close_all_in_workspace: Option<WorkspaceId>,
    close_workspace_on_home: Option<WorkspaceId>,
    remove_empty_workspace: Option<WorkspaceId>,
    clear_layout: Option<WorkspaceId>,
    arrange_layout: Option<(WorkspaceId, WorkspaceLayout)>,
    set_workspace_place: Option<(WorkspaceId, WorkspacePlace)>,
    open_machine_tmux: Option<(String, MachinePanelPreset)>,
    open_remote_machine: Option<(String, String, Option<String>, MachinePanelPreset)>,
    place_active_workspace_on_machine: Option<String>,
    remove_machine: Option<String>,
    attach_machine_session: Option<(String, String)>,
    machine_forward: Option<super::machine_forwards::MachineForwardAction>,
    resume_thread: Option<threads::ResumeThreadRequest>,
    expand_not_open: bool,
}

#[derive(Clone, Copy)]
enum SidebarWorkspaceInsert {
    Before,
    After,
}

#[derive(Clone, Copy)]
struct SidebarWorkspaceDropAction {
    dragged_workspace_id: WorkspaceId,
    target_workspace_id: WorkspaceId,
    insert: SidebarWorkspaceInsert,
}

#[derive(Default)]
struct SidebarWorkspaceDragState {
    active_this_frame: bool,
    drop_requested: bool,
    drop_action: Option<SidebarWorkspaceDropAction>,
}

impl HorizonApp {
    fn has_attached_workspace(&self) -> bool {
        self.board.workspaces.iter().any(|workspace| {
            !self.workspace_is_detached(workspace.id) && self.is_workspace_visible_in_board_mode(workspace.id)
        })
    }

    fn active_workspace_local_id(&self) -> Option<&str> {
        let active_id = self
            .board
            .active_workspace
            .filter(|id| self.is_workspace_visible_in_board_mode(*id))?;
        self.board
            .workspace(active_id)
            .map(|workspace| workspace.local_id.as_str())
    }

    fn workspace_is_open(&self, local_id: &str, has_panels: bool, active_local_id: Option<&str>) -> bool {
        has_panels
            && self.sidebar_chrome.folds.is_open(
                local_id,
                active_local_id,
                self.template_config.features.sidebar_accordion,
            )
    }

    fn sync_sidebar_folds(&mut self) -> bool {
        let workspaces = &self.board.workspaces;
        self.sidebar_chrome
            .folds
            .retain_existing(|local_id| workspaces.iter().any(|workspace| workspace.local_id == local_id));
        let active_id = self
            .board
            .active_workspace
            .filter(|id| self.is_workspace_visible_in_board_mode(*id));
        let active_local_id = active_id.and_then(|id| {
            self.board
                .workspaces
                .iter()
                .find(|workspace| workspace.id == id)
                .map(|workspace| workspace.local_id.as_str())
        });
        let accordion = self.template_config.features.sidebar_accordion;
        self.sidebar_chrome.folds.sync(active_local_id, accordion)
    }

    pub(in crate::app) fn render_sidebar(&mut self, ctx: &Context) {
        if !self.sidebar_visible {
            return;
        }

        let viewport = util::viewport_local_rect(ctx);
        let sidebar_origin = Pos2::new(viewport.min.x, viewport.min.y + TOOLBAR_HEIGHT);
        let sidebar_width = SIDEBAR_WIDTH;
        let sidebar_size = Vec2::new(sidebar_width, viewport.height() - TOOLBAR_HEIGHT);
        let view = self.template_config.features.sidebar_view;
        let workspace_data = if view == SidebarView::Workspaces {
            self.sidebar_chrome.threads.note_workspaces_view();
            self.refresh_sidebar_rows(std::time::Instant::now());
            self.refresh_workspace_order_at(ctx, horizon_core::current_unix_millis());
            let _ = self.sync_sidebar_folds();
            self.sidebar_workspace_data()
        } else {
            self.refresh_sidebar_threads(ctx);
            Vec::new()
        };
        let mut actions = SidebarActions::default();

        egui::Area::new(Id::unique("sidebar"))
            .fixed_pos(sidebar_origin)
            .constrain(false)
            .order(Order::Tooltip)
            .show(ctx, |ui| {
                Self::paint_sidebar_frame(ui, sidebar_origin, sidebar_size, sidebar_width);
                self.render_sidebar_contents(ui, sidebar_size.y, view, &workspace_data, &mut actions);
            });

        self.apply_sidebar_actions(ctx, &actions);
    }

    fn sidebar_workspace_data(&self) -> Vec<WorkspaceSidebarEntry> {
        let active_local_id = self.active_workspace_local_id();
        // One pass over the panels: rows read their panel from here, never by a
        // lookup on the board.
        let panels_by_id = self
            .board
            .panels
            .iter()
            .map(|panel| (panel.id, panel))
            .collect::<HashMap<_, _>>();

        self.board
            .workspaces
            .iter()
            .filter(|workspace| self.is_workspace_visible_in_board_mode(workspace.id))
            .map(|workspace| {
                let is_active = self.board.active_workspace == Some(workspace.id);
                let has_panels = workspace
                    .panels
                    .iter()
                    .any(|panel_id| panels_by_id.contains_key(panel_id));
                let shows_panels = self.workspace_is_open(&workspace.local_id, has_panels, active_local_id);
                let panels = workspace
                    .panels
                    .iter()
                    .filter_map(|panel_id| panels_by_id.get(panel_id))
                    .map(|panel| self.sidebar_panel_entry(panel, shows_panels))
                    .collect::<Vec<_>>();

                WorkspaceSidebarEntry {
                    id: workspace.id,
                    local_id: workspace.local_id.clone(),
                    name: workspace.name.clone(),
                    place: workspace.place.clone(),
                    color: theme::workspace_accent(workspace.color_idx),
                    is_active,
                    detached: self.workspace_is_detached(workspace.id),
                    capabilities: self.workspace_layout_capabilities(workspace),
                    panels,
                    row: self.sidebar_row(workspace.id),
                }
            })
            .collect()
    }

    /// The sidebar entry of `panel`, with its row label when the row `shows`.
    fn sidebar_panel_entry(&self, panel: &horizon_core::Panel, shows: bool) -> SidebarPanelEntry {
        let (title, label, brief) = if shows {
            let title = panel.display_title().into_owned();
            let label = self.sidebar_panel_label(panel, &title);
            let brief = self.panel_brief(panel).cloned();
            (title, label, brief)
        } else {
            (String::new(), String::new(), None)
        };
        SidebarPanelEntry {
            id: panel.id,
            title,
            label,
            kind: panel.kind,
            is_focused: self.board.focused == Some(panel.id),
            attention: self.panel_attention_of(panel),
            brief,
        }
    }

    fn paint_sidebar_frame(ui: &mut egui::Ui, sidebar_origin: Pos2, sidebar_size: Vec2, sidebar_width: f32) {
        ui.set_min_size(sidebar_size);
        ui.set_max_size(sidebar_size);
        ui.painter().rect_filled(
            Rect::from_min_size(sidebar_origin, sidebar_size),
            CornerRadius::ZERO,
            theme::BG_ELEVATED(),
        );
        ui.painter().line_segment(
            [
                Pos2::new(sidebar_origin.x + sidebar_width, sidebar_origin.y),
                Pos2::new(sidebar_origin.x + sidebar_width, sidebar_origin.y + sidebar_size.y),
            ],
            Stroke::new(1.0_f32, theme::BORDER_SUBTLE()),
        );
    }

    fn render_sidebar_contents(
        &mut self,
        ui: &mut egui::Ui,
        sidebar_height: f32,
        view: SidebarView,
        workspace_data: &[WorkspaceSidebarEntry],
        actions: &mut SidebarActions,
    ) {
        if let Some(next_view) = threads::render_view_switch(ui, view) {
            actions.select_view = Some(next_view);
        }
        let (caption_label, caption_count) = match view {
            SidebarView::Workspaces => (caption::WORKSPACES, workspace_data.len()),
            SidebarView::Threads => (threads::caption_name(), self.sidebar_chrome.threads.visible_count()),
        };
        self.render_sidebar_header(ui, caption_label, caption_count, actions);
        let workspace_order = self.template_config.features.sidebar_workspace_order;
        if view == SidebarView::Workspaces {
            if let Some(next_order) = activity_order::render_order_control(ui, workspace_order) {
                actions.select_workspace_order = Some(next_order);
            }
            ui.add_space(2.0);
        }
        if let Some(notice) = self.attention.active_notice(std::time::Instant::now()) {
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.label(egui::RichText::new(notice).size(11.5).color(text::secondary()));
            });
            ui.add_space(4.0);
        }
        if view == SidebarView::Threads
            && !self.session_pickup.window_open()
            && let Some(notice) = self.session_pickup.notice().map(str::to_owned)
        {
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.add(egui::Label::new(egui::RichText::new(notice).size(11.0).color(theme::PALETTE_RED())).wrap());
            });
            ui.add_space(4.0);
        }

        ui.spacing_mut().item_spacing.y = 0.0;
        let available = ui.available_height();
        let pinned_machines = self.prepare_sidebar_machines_footer(sidebar_height, available);
        let scroll_height = match &pinned_machines {
            Some(footer) => (available - footer.reserved_height()).max(0.0),
            None => (available - 8.0).max(0.0),
        };
        let mut drag_state = SidebarWorkspaceDragState::default();
        egui::ScrollArea::vertical()
            .id_salt(("sidebar_scroll", view == SidebarView::Threads))
            .max_height(scroll_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                // Rows and headers set their own gaps.
                ui.spacing_mut().item_spacing.y = 0.0;

                match view {
                    SidebarView::Workspaces => {
                        if workspace_order == SidebarWorkspaceOrder::ByLastActivity {
                            self.render_sidebar_workspaces_by_activity(ui, workspace_data, actions, &mut drag_state);
                        } else {
                            for workspace in workspace_data {
                                self.render_sidebar_workspace(ui, workspace, true, actions, &mut drag_state);
                            }
                        }
                    }
                    SidebarView::Threads => {
                        self.render_sidebar_threads_body(ui, actions);
                    }
                }
            });

        if view == SidebarView::Workspaces {
            if drag_state.drop_requested {
                actions.workspace_drop = drag_state.drop_action;
                self.sidebar_drag_workspace = None;
            } else if !drag_state.active_this_frame && !ui.ctx().input(|input| input.pointer.primary_down()) {
                self.sidebar_drag_workspace = None;
            }
        }

        if let Some(footer) = &pinned_machines {
            self.render_pinned_machines_footer(ui, footer, actions);
        } else {
            ui.add_space(8.0);
        }
    }

    fn render_sidebar_header(
        &mut self,
        ui: &mut egui::Ui,
        caption_label: &'static str,
        item_count: usize,
        actions: &mut SidebarActions,
    ) {
        let has_attached = self.has_attached_workspace();
        let fit_shortcut = self
            .shortcuts
            .fit_active_workspace
            .display_label(util::primary_shortcut_label());
        let fit_hover = format!("{} ({fit_shortcut})", caption::FIT_HOVER);
        let controls = [
            caption::Control::new(caption::Glyph::Fit, caption::FIT_HOVER, &fit_hover, has_attached),
            caption::Control::new(caption::Glyph::Plus, caption::NEW_HOVER, caption::NEW_HOVER, true),
        ];
        let count = self.sidebar_chrome.counts.text(caption_label, item_count);
        ui.add_space(8.0);
        let pressed = caption::render(ui, caption_label, Some(count), &controls);
        ui.add_space(caption::ROW_GAP);
        match pressed {
            Some(caption::Press::Plus) => actions.create_workspace = true,
            Some(caption::Press::Fit) => actions.fit_active_workspace = true,
            None => {}
        }
    }

    fn render_sidebar_workspaces_by_activity(
        &mut self,
        ui: &mut egui::Ui,
        workspace_data: &[WorkspaceSidebarEntry],
        actions: &mut SidebarActions,
        drag_state: &mut SidebarWorkspaceDragState,
    ) {
        let by_id: HashMap<WorkspaceId, usize> = workspace_data
            .iter()
            .enumerate()
            .map(|(idx, entry)| (entry.id, idx))
            .collect();
        let older_expanded = self.sidebar_chrome.order.older_expanded;
        let groups_len = self.sidebar_chrome.order.groups().len();
        for group_idx in 0..groups_len {
            ui.add_space(if group_idx == 0 {
                activity_order::GROUP_FIRST_GAP
            } else {
                activity_order::GROUP_GAP
            });
            let (group, count) = {
                let bucket = &self.sidebar_chrome.order.groups()[group_idx];
                (bucket.group, bucket.workspaces.len())
            };
            if activity_order::render_group_header(ui, group, count, older_expanded, &mut self.sidebar_chrome.counts) {
                actions.toggle_older_fold = true;
            }
            if group.is_folded_by_default() && !older_expanded {
                continue;
            }
            ui.add_space(activity_order::GROUP_ROW_GAP);
            for ws_idx in 0..count {
                let ws_id = self.sidebar_chrome.order.groups()[group_idx].workspaces[ws_idx];
                if let Some(&data_idx) = by_id.get(&ws_id) {
                    self.render_sidebar_workspace(ui, &workspace_data[data_idx], false, actions, drag_state);
                }
            }
        }
    }

    fn render_sidebar_workspace(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &WorkspaceSidebarEntry,
        allow_drag: bool,
        actions: &mut SidebarActions,
        drag_state: &mut SidebarWorkspaceDragState,
    ) {
        let accordion = self.template_config.features.sidebar_accordion;
        ui.add_space(2.0);

        let row_rect = ui.allocate_space(Vec2::new(ui.available_width(), rows::ROW_HEIGHT)).1;
        let row_visible = ui.is_rect_visible(row_rect);
        let hovered = row_visible && ui.rect_contains_pointer(row_rect);
        let foldable = !workspace.panels.is_empty();
        let open = self.workspace_is_open(&workspace.local_id, foldable, self.active_workspace_local_id());
        let row_id = ui.make_persistent_id(("sidebar_ws_click", workspace.id.0));
        let fold_focused = foldable && ui.memory(|memory| memory.has_focus(fold::id(&workspace.local_id)));
        let row_focused = ui.memory(|memory| memory.has_focus(row_id));
        let highlighted = hovered || fold_focused || row_focused;
        let mark = fold::Mark::of(open, fold::reveal_folded(workspace.is_active, highlighted), foldable);
        let activity_age = self.sidebar_chrome.order.age_label(workspace.id);
        let parts = if row_visible {
            rows::paint(
                ui,
                row_rect,
                workspace,
                activity_age,
                mark,
                hovered,
                allow_drag && self.sidebar_drag_workspace == Some(workspace.id),
            )
        } else {
            rows::Parts {
                fold: mark.shows().then(|| fold::rect(row_rect)),
                text: Rect::NOTHING,
                name_elided: false,
                line_elided: false,
            }
        };

        let fold_rect = foldable.then(|| parts.fold.unwrap_or_else(|| fold::rect(row_rect)));
        let close_rect = workspace
            .capabilities
            .can_remove_empty
            .then(|| panel_rows::close_rect(row_rect));
        let click_right = fold_rect.or(close_rect).map_or(row_rect.max.x, |rect| rect.min.x);
        let click_rect = Rect::from_min_max(row_rect.min, Pos2::new(click_right, row_rect.max.y));
        let row_sense = if allow_drag {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let row_response = ui.interact(click_rect, row_id, row_sense);
        row_response.widget_info(|| {
            let panels = (!workspace.panels.is_empty()).then_some(workspace.panels.len());
            let spoken = text::workspace_spoken(&workspace.name, workspace.row.attention, panels, workspace.detached);
            egui::WidgetInfo::labeled(egui::Role::Button, true, spoken)
        });
        // Full-text tooltip when the row elides text or carries waiting counts.
        let waiting_shown = workspace.row.waiting != horizon_core::Waiting::default();
        if row_visible && (parts.name_elided || parts.line_elided || waiting_shown) {
            let hover_response = ui.interact(
                parts.text,
                ui.make_persistent_id(("sidebar_ws_text", workspace.id.0)),
                Sense::hover(),
            );
            if hover_response.hovered() {
                let facts = workspace.row.tooltip_facts();
                let tooltip = match (parts.name_elided, !facts.is_empty()) {
                    (true, true) => format!("{}\n{facts}", workspace.name),
                    (true, false) => workspace.name.clone(),
                    (false, _) => facts,
                };
                hover_response.on_hover_text(tooltip);
            }
        }
        // Register the fold control after the workspace row (left-to-right Tab
        // and screen-reader order) for every foldable workspace even while its
        // glyph is hidden at rest, so keyboard users can focus and toggle it.
        if let Some(rect) = fold_rect
            && fold::render(ui, rect, &workspace.local_id, mark)
        {
            actions.toggle_fold = Some(workspace.local_id.clone());
        }
        if let Some(rect) = close_rect
            && rows::close_button(ui, rect, workspace.id)
        {
            actions.remove_empty_workspace = Some(workspace.id);
        }
        let row_clicked = row_response.clicked();
        let drag_hovered = hovered && ui.rect_contains_pointer(click_rect);
        if allow_drag {
            self.handle_sidebar_workspace_drag(ui, workspace, row_rect, &row_response, drag_state, drag_hovered);
        } else if drag_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if row_clicked {
            actions.select_workspace = Some(workspace.id);
            // With the accordion the panel rows are collapsed, so selecting a
            // workspace reveals its selected panel instead of panning to the
            // whole workspace. Single-panel workspaces behave the same in
            // both modes; flat multi-panel rows keep panning to bounds.
            match self.workspace_row_reveal(accordion, workspace.id, &workspace.panels) {
                Some(panel_id) => {
                    actions.focus_panel = Some(panel_id);
                    actions.pan_to_panel = Some(panel_id);
                }
                None => actions.pan_to_workspace = Some(workspace.id),
            }
        }
        self.show_workspace_context_menu(&row_response, workspace, actions);

        if open {
            ui.add_space(2.0);
            let count = workspace.panels.len();
            for (index, panel) in workspace.panels.iter().enumerate() {
                self.render_sidebar_panel(ui, workspace, panel, index + 1 == count, actions);
            }
        }
        ui.add_space(2.0);
    }

    /// The panel a workspace-row click reveals. Accordion rows (where panel
    /// rows are collapsed) and single-panel workspaces reveal a panel;
    /// flat multi-panel rows return `None` so the click keeps its original
    /// pan-to-workspace-bounds behavior.
    fn workspace_row_reveal(
        &self,
        accordion: bool,
        workspace_id: WorkspaceId,
        panels: &[SidebarPanelEntry],
    ) -> Option<PanelId> {
        if !accordion && panels.len() > 1 {
            return None;
        }
        self.workspace_reveal_panel(workspace_id, panels)
    }

    /// The panel a workspace-row click reveals: the focused panel when it
    /// belongs to the workspace, otherwise the workspace's first panel.
    fn workspace_reveal_panel(&self, workspace_id: WorkspaceId, panels: &[SidebarPanelEntry]) -> Option<PanelId> {
        self.board
            .focused
            .filter(|panel_id| self.board.panel_workspace_id(*panel_id) == Some(workspace_id))
            .or_else(|| panels.first().map(|panel| panel.id))
    }

    fn handle_sidebar_workspace_drag(
        &mut self,
        ui: &egui::Ui,
        workspace: &WorkspaceSidebarEntry,
        row_rect: Rect,
        row_response: &egui::Response,
        drag_state: &mut SidebarWorkspaceDragState,
        click_target_hovered: bool,
    ) {
        if row_response.drag_started() || row_response.dragged() {
            self.sidebar_drag_workspace = Some(workspace.id);
            drag_state.active_this_frame = true;
        }
        if self.sidebar_drag_workspace == Some(workspace.id) && row_response.drag_stopped() {
            drag_state.active_this_frame = true;
            drag_state.drop_requested = true;
        }

        if let Some(dragged_workspace_id) = self.sidebar_drag_workspace.filter(|id| *id != workspace.id)
            && list::accepts_drop(workspace)
            && let Some(pointer_pos) = ui.ctx().pointer_interact_pos()
            && row_rect.expand2(Vec2::new(0.0, 4.0)).contains(pointer_pos)
        {
            let insert = if pointer_pos.y <= row_rect.center().y {
                SidebarWorkspaceInsert::Before
            } else {
                SidebarWorkspaceInsert::After
            };
            drag_state.drop_action = Some(SidebarWorkspaceDropAction {
                dragged_workspace_id,
                target_workspace_id: workspace.id,
                insert,
            });
            rows::paint_workspace_drop_indicator(ui, row_rect, insert, workspace.color);
        }

        if self.sidebar_drag_workspace == Some(workspace.id) && row_response.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if click_target_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
    }

    fn render_sidebar_panel(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &WorkspaceSidebarEntry,
        panel: &SidebarPanelEntry,
        last: bool,
        actions: &mut SidebarActions,
    ) {
        let row_rect = ui
            .allocate_space(Vec2::new(ui.available_width(), panel_rows::PANEL_ROW_HEIGHT))
            .1;
        let row_visible = ui.is_rect_visible(row_rect);
        let label = &panel.label;
        let hovered = row_visible && ui.rect_contains_pointer(row_rect);
        let close_rect = panel_rows::close_rect(row_rect);
        // The close button always takes clicks and tells a screen reader its name,
        // but shows only on the hovered or focused row, or while the row or the
        // button has keyboard focus.
        let close = ui.interact(
            close_rect,
            ui.make_persistent_id(("sidebar_panel_close", panel.id.0)),
            Sense::click(),
        );
        let close = if close.hovered() {
            close.on_hover_text("Close panel")
        } else {
            close
        };
        close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close panel"));
        let row_id = sidebar_panel_row_id(panel.id);
        let row_focused = ui.memory(|memory| memory.has_focus(row_id));
        let close_shows = hovered || panel.is_focused || row_focused || close.hovered() || close.has_focus();
        // A pointer press closes only a button that the person could see before the
        // press began: a tap on the hidden button of another row focuses that row
        // instead. The decision is kept from pointer-down until the release. When
        // press and release arrive in the same frame, egui clears `press_origin()`
        // on release, so fall back to the press event's position.
        let shown_id = ui.make_persistent_id(("sidebar_panel_close_shown", panel.id.0));
        let armed_id = ui.make_persistent_id(("sidebar_panel_close_armed", panel.id.0));
        let shown_before = ui.ctx().data(|data| data.get_temp::<bool>(shown_id)).unwrap_or(false);
        let visible_before_press = shown_before || panel.is_focused || row_focused;
        let (pressed, press_origin) = ui.input(|input| {
            let origin = input.pointer.press_origin().or_else(|| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton { pos, pressed: true, .. } => Some(*pos),
                    _ => None,
                })
            });
            (input.pointer.any_pressed(), origin)
        });
        if pressed && press_origin.is_some_and(|origin| close_rect.contains(origin)) {
            ui.ctx()
                .data_mut(|data| data.insert_temp(armed_id, visible_before_press));
        }
        ui.ctx().data_mut(|data| data.insert_temp(shown_id, close_shows));
        let armed = ui.ctx().data(|data| data.get_temp::<bool>(armed_id)).unwrap_or(false);
        let by_pointer = ui.input(|input| input.pointer.any_click());
        let close_clicked = close.clicked() && (armed || close.has_focus() || !by_pointer);
        let blind_tap = close.clicked() && !close_clicked;
        let title_elided = if row_visible {
            panel_rows::paint_panel_row(
                ui,
                row_rect,
                workspace,
                panel,
                label,
                panel_rows::PanelRowState {
                    hovered,
                    close: close_shows.then(|| close.hovered() || close.has_focus()),
                    last,
                },
            )
        } else {
            false
        };

        let row_click_rect = Rect::from_min_max(row_rect.min, Pos2::new(close_rect.min.x, row_rect.max.y));
        let row_response = ui.interact(row_click_rect, row_id, Sense::click());
        row_response.widget_info(|| {
            let spoken = text::panel_spoken(panel.kind, label, panel.attention);
            egui::WidgetInfo::labeled(egui::Role::Button, true, spoken)
        });
        let row_response = if row_response.hovered() {
            if let Some(tooltip) = panel_rows::panel_row_tooltip(panel, title_elided || *label != panel.title) {
                row_response.on_hover_text(tooltip)
            } else {
                row_response
            }
        } else {
            row_response
        };
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if close_clicked {
            actions.close_panel = Some(panel.id);
        } else if row_response.clicked() || blind_tap {
            self.note_panel_attention_look(panel.id);
            actions.focus_panel = Some(panel.id);
            actions.pan_to_panel = Some(panel.id);
        }

        self.show_sidebar_panel_context_menu(&row_response, workspace, panel.id, panel.kind, actions);
        ui.add_space(1.0);
    }

    /// What the row of `panel` says: an agent's task, or `display_title`.
    pub(in crate::app) fn sidebar_panel_label(&self, panel: &horizon_core::Panel, display_title: &str) -> String {
        let own_name = (!text::name_labels_agent(
            panel.kind,
            &panel.title,
            panel.name_is_custom(),
            &self.template_config.presets,
        ))
        .then_some(panel.title.as_str());
        text::panel_label(panel.kind, own_name, display_title, &panel.terminal_title)
    }

    fn apply_sidebar_actions(&mut self, ctx: &Context, actions: &SidebarActions) {
        if let Some(view) = actions.select_view {
            self.set_sidebar_view(ctx, view);
        }
        if let Some(order) = actions.select_workspace_order {
            self.set_sidebar_workspace_order(ctx, order);
        }
        if actions.toggle_older_fold {
            self.sidebar_chrome.order.toggle_older();
            ctx.request_repaint();
        }
        if actions.expand_not_open {
            self.sidebar_chrome.threads.not_open_expanded = true;
            ctx.request_repaint();
        }
        if let Some(ref req) = actions.resume_thread
            && req.row.state == horizon_core::PickupState::Ready
        {
            self.session_pickup.clear_notice();
            let _ = self.open_agent_session(ctx, &req.folder_path, &req.row);
        }
        if actions.create_workspace {
            self.create_new_workspace(ctx, None);
        }
        if actions.fit_active_workspace {
            let _ = self.fit_active_workspace(ctx);
        }
        if let Some(local_id) = actions.toggle_fold.as_deref() {
            let accordion = self.template_config.features.sidebar_accordion;
            let active_local_id = self.active_workspace_local_id().map(str::to_owned);
            self.sidebar_chrome
                .folds
                .toggle(local_id, active_local_id.as_deref(), accordion);
            ctx.request_repaint();
        }
        if actions.toggle_machines_fold {
            self.sidebar_chrome.folds.toggle_machines();
            ctx.request_repaint();
        }
        let workspace_drop_target = actions
            .workspace_drop
            .map(|drop| self.apply_sidebar_workspace_drop(drop));
        if let Some(panel_id) = actions.focus_panel {
            self.board.focus(panel_id);
        }

        let pan_to_panel_workspace = actions
            .pan_to_panel
            .and_then(|panel_id| self.board.panel(panel_id).map(|panel| panel.workspace_id));
        let pan_workspace_id = workspace_drop_target
            .or(pan_to_panel_workspace)
            .or(actions.pan_to_workspace);
        if let Some(workspace_id) = pan_workspace_id {
            if actions.pan_to_panel.is_none() {
                self.board.focus_workspace(workspace_id);
            }
            if self.focus_workspace_window(ctx, workspace_id) {
                if let Some(panel_id) = actions.focus_panel {
                    self.board.focus(panel_id);
                }
            } else if let Some(panel_id) = actions.pan_to_panel {
                // Attached canvas: reveal the clicked panel (zooming out when
                // needed) instead of panning to the whole workspace bounds.
                self.reveal_panel_visible(ctx, panel_id);
            } else if let Some((pos, size)) = self.workspace_focus_frame(workspace_id) {
                self.pan_to_canvas_pos_aligned(ctx, pos, size, true);
            }
        }

        self.apply_sidebar_board_mutations(ctx, actions);
        self.apply_sidebar_machine_actions(ctx, actions);
        self.finish_sidebar_fold_updates(ctx, actions.select_workspace.is_some());
    }

    fn apply_sidebar_board_mutations(&mut self, ctx: &Context, actions: &SidebarActions) {
        if let Some(workspace_id) = actions.detach_workspace {
            self.detach_workspace(workspace_id);
        }
        if let Some(workspace_id) = actions.reattach_workspace {
            self.reattach_workspace(ctx, workspace_id);
        }
        if let Some(panel_id) = actions.toggle_sync_fit {
            let _ = self.toggle_sync_panel_fit(ctx, panel_id);
        }
        if let Some(panel_id) = actions.close_panel_on_home {
            let _ = self.try_remote_close_panel_on_home(panel_id);
        }
        if let Some(panel_id) = actions.close_panel
            && !self.close_mirror_panel_on_home_instead(panel_id)
        {
            self.attention.cancel_restart(panel_id);
            self.close_panel(panel_id);
            self.panel_screen_rects.remove(&panel_id);
            self.terminal_body_screen_rects.remove(&panel_id);
            if self.renaming_panel == Some(panel_id) {
                self.clear_panel_rename();
            }
            let _ = self.sync.reap_closed(&mut self.board);
        }
        if let Some(workspace_id) = actions.close_workspace_on_home {
            let _ = self.try_remote_close_workspace_on_home(workspace_id);
        }
        if let Some(workspace_id) = actions.close_all_in_workspace {
            self.request_close_workspace_panels(workspace_id);
        }
        if let Some(workspace_id) = actions.remove_empty_workspace {
            self.close_empty_workspace(ctx, workspace_id);
        }
        if let Some(workspace_id) = actions.clear_layout
            && self.workspace_can_arrange_panels(workspace_id)
            && !self.try_remote_arrange_workspace(workspace_id, None)
            && self.board.clear_workspace_layout(workspace_id)
        {
            self.mark_runtime_dirty();
        }
        if let Some((workspace_id, layout)) = actions.arrange_layout
            && self.workspace_can_arrange_panels(workspace_id)
            && !self.try_remote_arrange_workspace(workspace_id, Some(layout))
        {
            self.board.arrange_workspace(workspace_id, layout);
            self.mark_runtime_dirty();
        }
        if let Some((workspace_id, ref place)) = actions.set_workspace_place
            && self.board.set_workspace_place(workspace_id, place.clone())
        {
            self.mark_runtime_dirty();
        }
    }

    fn apply_sidebar_machine_actions(&mut self, ctx: &Context, actions: &SidebarActions) {
        if let Some((ref node_id, ref machine_name, ref session, preset)) = actions.open_remote_machine {
            let _ = self.open_remote_machine_panel(node_id, machine_name, session.as_deref(), preset);
        }
        if let Some((ref machine_name, preset)) = actions.open_machine_tmux {
            if let Some(host) = self.remote_hosts_catalog.find(machine_name).cloned() {
                let workspace_id = self.resolve_active_local_workspace(ctx, None);
                if let Err(error) = self.open_machine_tmux_panel(ctx, &host, preset, None, workspace_id, false) {
                    tracing::error!(%error, machine = %machine_name, ?preset, "failed to open machine tmux panel from sidebar");
                }
            } else {
                tracing::warn!(machine = %machine_name, "machine not found in remote host catalog");
            }
        }
        if let Some(ref machine_name) = actions.place_active_workspace_on_machine {
            self.place_active_workspace_on_machine(ctx, machine_name.clone());
        }
        if let Some(ref machine_name) = actions.remove_machine {
            self.machine_forwards.stop_machine(machine_name);
            self.remove_registered_machine_async(ctx, machine_name.clone());
        }
        if let Some((ref machine, ref session)) = actions.attach_machine_session {
            self.open_watched_machine_session(machine, session, ctx);
        }
        if let Some(ref action) = actions.machine_forward {
            self.apply_machine_forward_action(ctx, action);
        }
    }

    fn apply_sidebar_workspace_drop(&mut self, drop: SidebarWorkspaceDropAction) -> WorkspaceId {
        let workspace_collision_ids = self.workspace_collision_scope(None);
        let moved = if sidebar_workspace_drop_should_dock(self.workspace_is_detached(drop.target_workspace_id)) {
            self.board.move_workspace_beside_in_scope(
                drop.dragged_workspace_id,
                drop.target_workspace_id,
                sidebar_workspace_insert_dock_side(drop.insert),
                &workspace_collision_ids,
            )
        } else {
            false
        };
        let reordered = match drop.insert {
            SidebarWorkspaceInsert::Before => self
                .board
                .move_workspace_before(drop.dragged_workspace_id, drop.target_workspace_id),
            SidebarWorkspaceInsert::After => self
                .board
                .move_workspace_after(drop.dragged_workspace_id, drop.target_workspace_id),
        };
        if moved || reordered {
            self.mark_runtime_dirty();
        }
        drop.dragged_workspace_id
    }

    fn finish_sidebar_fold_updates(&mut self, ctx: &Context, selected_workspace_row: bool) {
        if selected_workspace_row {
            let accordion = self.template_config.features.sidebar_accordion;
            let active_local_id = self.active_workspace_local_id().map(str::to_owned);
            self.sidebar_chrome
                .folds
                .expand_active(active_local_id.as_deref(), accordion);
            ctx.request_repaint();
        }
        if self.sync_sidebar_folds() {
            ctx.request_repaint();
        }
    }
}

/// The widget id of a panel row: global, so that the close button can read the
/// row's keyboard focus before the row is registered.
fn sidebar_panel_row_id(panel: PanelId) -> Id {
    Id::unique(("sidebar_panel_click", panel.0))
}

fn sidebar_workspace_insert_dock_side(insert: SidebarWorkspaceInsert) -> WorkspaceDockSide {
    match insert {
        SidebarWorkspaceInsert::Before => WorkspaceDockSide::Left,
        SidebarWorkspaceInsert::After => WorkspaceDockSide::Right,
    }
}

fn sidebar_workspace_drop_should_dock(target_detached: bool) -> bool {
    !target_detached
}

#[cfg(test)]
mod tests;
