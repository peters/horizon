//! Sidebar view switch (`Workspaces` | `Threads`) and the cached `Threads` view.
//!
//! `ThreadsCache` rebuilds [`ThreadList`] only when attention, watched remote
//! sessions, local session pickup, board/panel metadata, or a row's compact
//! state-duration bucket changes. Idle and pointer-move frames paint the cached
//! list directly and never read files or spawn processes on the UI thread.

mod marks_ui;

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;

use egui::{Color32, Context, CursorIcon, Rect, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, pos2};
use horizon_core::{
    AgentSessionKey, Attention, OpenPanelThread, OpenThreadInput, PanelId, PickupRow, SidebarView, THREADS_CAPTION,
    ThreadFact, ThreadList, ThreadRow, ThreadTarget, ThreadWorkspace, agent_task_title, current_unix_millis,
    open_thread_inputs_from_board, workspace_folders_from_board,
};

use crate::app::HorizonApp;
use crate::app::panel_chrome::panel_kind_icon;
use crate::theme;

use self::marks_ui::{HOVER_ACTIONS_RESERVE, ThreadMarkAction};
use super::{SidebarActions, rows, state_marks, text};

const SWITCH_TOP_GAP: f32 = 10.0;
const SWITCH_HEIGHT: f32 = 28.0;
const SWITCH_GAP: f32 = 4.0;
const SWITCH_RADIUS: u8 = 8;
const SWITCH_FONT: f32 = 12.0;

const GROUP_FIRST_GAP: f32 = 2.0;
const GROUP_GAP: f32 = 10.0;
const GROUP_HEADER_HEIGHT: f32 = 20.0;
const GROUP_ROW_GAP: f32 = 4.0;
const GROUP_LEFT_INSET: f32 = 16.0;
const GROUP_DOT_SIDE: f32 = 6.0;
const GROUP_DOT_GAP: f32 = 6.0;
const GROUP_COUNT_GAP: f32 = 8.0;
const GROUP_FONT: f32 = 10.0;
const GROUP_LETTER_SPACING: f32 = 1.1;

const CARD_RADIUS: u8 = 10;
const TILE_RADIUS: f32 = 9.0;
const TEXT_GAP: f32 = 10.0;
const RIGHT_INSET: f32 = 8.0;
const TITLE_SIZE: f32 = 13.0;
const FACT_SIZE: f32 = 11.0;
const MONO_SIZE: f32 = 10.0;
const SLOT_GAP: f32 = 6.0;
const MIN_FACT_WIDTH: f32 = 18.0;
const ROW_GAP: f32 = 2.0;
const HOVER_ALPHA: u8 = 128;
const RESUME_LABEL: &str = "Resume";
const EMPTY_THREADS_TEXT: &str = "No agent threads yet.";

const MINUTE_MILLIS: i64 = 60_000;
const HOUR_MILLIS: i64 = 60 * MINUTE_MILLIS;
const DAY_MILLIS: i64 = 24 * HOUR_MILLIS;
const MIN_DURATION_WAKE_MS: u64 = 250;
const MAX_DURATION_WAKE_MS: u64 = 60_000;

/// Deferred request to open a `Not open` session in its folder's workspace.
#[derive(Clone, Debug)]
pub(super) struct ResumeThreadRequest {
    pub(super) folder_path: PathBuf,
    pub(super) row: PickupRow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThreadsCacheKey {
    attention_version: u64,
    machine_watch_version: u64,
    pickup_version: u64,
    board_fingerprint: u64,
}

/// Cached `Threads` list and UI-local expansion state owned by [`super::SidebarChrome`].
#[derive(Default)]
pub(in crate::app) struct ThreadsState {
    cache: ThreadsCache,
    observed_open_sessions: Option<HashSet<AgentSessionKey>>,
    was_threads_view: bool,
    pub(super) not_open_expanded: bool,
    pub(super) resolved_expanded: bool,
}

#[derive(Default)]
struct ThreadsCache {
    key: Option<ThreadsCacheKey>,
    built_at_millis: i64,
    next_duration_tick_millis: Option<i64>,
    list: ThreadList,
    rebuilds: u64,
}

impl ThreadsState {
    pub(super) fn note_workspaces_view(&mut self) {
        self.was_threads_view = false;
    }

    pub(in crate::app) fn list(&self) -> &ThreadList {
        &self.cache.list
    }

    pub(super) fn visible_count(&self) -> usize {
        self.cache
            .list
            .displayed_count(self.not_open_expanded, self.resolved_expanded)
    }

    #[cfg(test)]
    pub(super) fn rebuild_count(&self) -> u64 {
        self.cache.rebuilds
    }
}

impl ThreadsCache {
    fn is_fresh(&self, key: ThreadsCacheKey, now_millis: i64) -> bool {
        self.key == Some(key)
            && now_millis >= self.built_at_millis
            && self.next_duration_tick_millis.is_none_or(|tick| now_millis < tick)
    }
}

/// Renders the top two-button `Workspaces` | `Threads` segmented control.
pub(super) fn render_view_switch(ui: &mut egui::Ui, current: SidebarView) -> Option<SidebarView> {
    ui.add_space(SWITCH_TOP_GAP);
    let row = ui.allocate_space(Vec2::new(ui.available_width(), SWITCH_HEIGHT)).1;
    let inner = rows::card(row);
    let button_width = ((inner.width() - SWITCH_GAP) * 0.5).max(1.0);
    let left_rect = Rect::from_min_size(inner.min, Vec2::new(button_width, SWITCH_HEIGHT));
    let right_rect = Rect::from_min_size(
        pos2(left_rect.max.x + SWITCH_GAP, inner.min.y),
        Vec2::new(button_width, SWITCH_HEIGHT),
    );

    let mut chosen = None;
    if render_switch_button(ui, left_rect, "Workspaces", current == SidebarView::Workspaces) {
        chosen = Some(SidebarView::Workspaces);
    }
    if render_switch_button(ui, right_rect, "Threads", current == SidebarView::Threads) {
        chosen = Some(SidebarView::Threads);
    }
    chosen.filter(|view| *view != current)
}

fn render_switch_button(ui: &mut egui::Ui, rect: Rect, label: &'static str, selected: bool) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("sidebar_view_switch", label)),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let hovered = response.hovered();
    let focused = response.has_focus();
    let painter = ui.painter();

    if selected {
        let fill = theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.20);
        painter.rect_filled(rect, SWITCH_RADIUS, fill);
        let stroke = if focused {
            Stroke::new(2.0_f32, theme::FG())
        } else {
            Stroke::new(1.0_f32, theme::blend(theme::BORDER_SUBTLE(), theme::ACCENT(), 0.50))
        };
        painter.rect_stroke(rect, SWITCH_RADIUS, stroke, StrokeKind::Inside);
    } else {
        if hovered {
            painter.rect_filled(rect, SWITCH_RADIUS, theme::alpha(theme::PANEL_BG_ALT(), HOVER_ALPHA));
        }
        if focused {
            painter.rect_stroke(
                rect,
                SWITCH_RADIUS,
                Stroke::new(2.0_f32, theme::FG()),
                StrokeKind::Inside,
            );
        }
    }

    let label_color = if selected {
        theme::FG()
    } else if hovered {
        theme::FG_SOFT()
    } else {
        theme::FG_DIM()
    };
    let weight = if selected { text::SEMIBOLD } else { text::MEDIUM };
    let galley = text::line(
        ui,
        label,
        SWITCH_FONT,
        weight,
        label_color,
        (rect.width() - 8.0).max(1.0),
    );
    painter.galley(rect.center() - galley.size() * 0.5, galley, label_color);

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response.clicked()
}

impl HorizonApp {
    /// Switches the active sidebar view, starting a background session-pickup
    /// read when entering `Threads` and persisting the choice off the UI thread.
    pub(in crate::app) fn set_sidebar_view(&mut self, ctx: &Context, view: SidebarView) {
        if self.template_config.features.sidebar_view == view {
            return;
        }
        if !self.persist_config_change("features.sidebar_view", |config| {
            config.features.sidebar_view = view;
        }) {
            self.template_config.features.sidebar_view = view;
        }
        self.session_pickup.clear_notice();
        if view == SidebarView::Threads {
            self.sidebar_chrome.threads.was_threads_view = true;
            self.sidebar_chrome.threads.observed_open_sessions = Some(self.open_panel_session_keys());
            let _ = self.request_session_pickup(ctx);
        }
        ctx.request_repaint();
    }

    /// Ensures `sidebar_chrome.threads` holds an up-to-date [`ThreadList`] and
    /// schedules a bounded wakeup when the earliest compact state duration ticks.
    pub(super) fn refresh_sidebar_threads(&mut self, ctx: &Context) {
        self.refresh_sidebar_threads_at(ctx, current_unix_millis());
    }

    pub(in crate::app) fn refresh_sidebar_threads_at(&mut self, ctx: &Context, now_millis: i64) {
        let entered_threads = !std::mem::replace(&mut self.sidebar_chrome.threads.was_threads_view, true);
        let key = self.threads_cache_key();
        if !self.sidebar_chrome.threads.cache.is_fresh(key, now_millis) || entered_threads {
            let extra_open = self.open_panel_session_keys();
            let mut live_keys = extra_open.clone();
            for ext in self.attention.external_claude_sessions() {
                live_keys.insert(AgentSessionKey::new(horizon_core::PanelKind::Claude, &ext.session_id));
            }
            let open_changed = self.sidebar_chrome.threads.observed_open_sessions.as_ref() != Some(&live_keys);
            let had_previous = self.sidebar_chrome.threads.observed_open_sessions.is_some();
            if open_changed {
                self.sidebar_chrome.threads.observed_open_sessions = Some(live_keys);
            }
            if (open_changed && had_previous)
                || (entered_threads && (had_previous || !self.session_pickup.already_asked()))
            {
                let _ = self.request_session_pickup(ctx);
            }
            let open_threads = self.collect_open_thread_inputs();
            let externals = self.attention.external_claude_sessions();
            let next_tick = earliest_duration_tick(&open_threads, externals, now_millis);
            let workspace_folders =
                workspace_folders_from_board(&self.board, self.session_pickup.resolved_workspaces());
            let list = ThreadList::build_with_external(
                open_threads,
                externals,
                &workspace_folders,
                self.session_pickup.list(),
                &extra_open,
                &self.board.thread_marks,
                now_millis,
            );
            let cache = &mut self.sidebar_chrome.threads.cache;
            cache.key = Some(key);
            cache.built_at_millis = now_millis;
            cache.next_duration_tick_millis = next_tick;
            cache.list = list;
            cache.rebuilds = cache.rebuilds.wrapping_add(1);
        }

        if let Some(tick) = self.sidebar_chrome.threads.cache.next_duration_tick_millis {
            let remaining = tick.saturating_sub(now_millis).max(0);
            let clamped = u64::try_from(remaining)
                .unwrap_or(MAX_DURATION_WAKE_MS)
                .clamp(MIN_DURATION_WAKE_MS, MAX_DURATION_WAKE_MS);
            ctx.request_repaint_after(Duration::from_millis(clamped));
        }
    }

    fn threads_cache_key(&self) -> ThreadsCacheKey {
        let mut hasher = DefaultHasher::new();
        self.board.focused.hash(&mut hasher);
        self.board.thread_marks.hash(&mut hasher);
        self.sync.remote_attention_version().hash(&mut hasher);
        self.template_config.presets.len().hash(&mut hasher);
        for preset in &self.template_config.presets {
            preset.kind.hash(&mut hasher);
            preset.name.hash(&mut hasher);
        }
        for workspace in &self.board.workspaces {
            workspace.id.hash(&mut hasher);
            workspace.name.hash(&mut hasher);
            workspace.color_idx.hash(&mut hasher);
            workspace.cwd.hash(&mut hasher);
        }
        for panel in &self.board.panels {
            panel.id.hash(&mut hasher);
            panel.local_id.hash(&mut hasher);
            panel.kind.hash(&mut hasher);
            panel.session_id().hash(&mut hasher);
            let is_sync_mirror = self.sync.is_mirror_panel(panel.id);
            if !panel.visible
                || (panel.transient && !is_sync_mirror)
                || (!panel.kind.is_agent() && panel.kind != horizon_core::PanelKind::Ssh)
            {
                continue;
            }
            panel.workspace_id.hash(&mut hasher);
            panel.launch_cwd.hash(&mut hasher);
            panel.title.hash(&mut hasher);
            panel.name_is_custom().hash(&mut hasher);
            panel.terminal_title.hash(&mut hasher);
            panel.child_exited().hash(&mut hasher);
            panel.launched_at_millis.hash(&mut hasher);
            panel.last_output_at_millis().hash(&mut hasher);
        }
        ThreadsCacheKey {
            attention_version: self.attention.version(),
            machine_watch_version: self.machine_watch_version(),
            pickup_version: self.session_pickup.version(),
            board_fingerprint: hasher.finish(),
        }
    }

    fn collect_open_thread_inputs(&self) -> Vec<OpenThreadInput> {
        let mut inputs =
            open_thread_inputs_from_board(&self.board, self.attention.board(), &self.template_config.presets);
        for input in &mut inputs {
            if let Some(facts) = self
                .attention
                .git_facts(&input.panel.local_id)
                .filter(|facts| facts.branch.is_some() || facts.pull_request.is_some())
            {
                input.branch.clone_from(&facts.branch);
                input.pull_request.clone_from(&facts.pull_request);
            }
        }
        for panel in &self.board.panels {
            if !panel.visible || panel.transient || panel.kind != horizon_core::PanelKind::Ssh {
                continue;
            }
            let Some(remote_agent) = self.watched_ssh_panel_agent(panel) else {
                continue;
            };
            if !remote_agent.kind.is_agent() {
                continue;
            }
            let Some(workspace) = self
                .board
                .workspace(panel.workspace_id)
                .map(ThreadWorkspace::from_workspace)
            else {
                continue;
            };
            let attention = if panel.child_exited() {
                Attention::Idle
            } else {
                remote_agent.attention
            };
            let since_millis = if remote_agent.since_millis > 0 {
                remote_agent.since_millis
            } else {
                panel.last_output_at_millis().unwrap_or(panel.launched_at_millis)
            };
            let fallback_display = if remote_agent.label.is_empty() {
                panel.display_title()
            } else {
                std::borrow::Cow::Borrowed(remote_agent.label.as_str())
            };
            let title = agent_task_title(
                remote_agent.kind,
                &panel.title,
                panel.name_is_custom(),
                &fallback_display,
                &panel.terminal_title,
                &self.template_config.presets,
            );
            inputs.push(OpenThreadInput {
                kind: remote_agent.kind,
                workspace,
                title,
                needs_you_cause: None,
                branch: None,
                pull_request: None,
                panel: OpenPanelThread {
                    panel_id: panel.id,
                    local_id: panel.local_id.clone(),
                    session_id: None,
                    attention,
                    is_focused: self.board.focused == Some(panel.id),
                    since_millis,
                    state_duration: String::new(),
                    last_activity_millis: panel
                        .last_output_at_millis()
                        .unwrap_or(0)
                        .max(since_millis)
                        .max(panel.launched_at_millis),
                },
            });
        }
        self.collect_synced_mirror_thread_inputs(&mut inputs);
        inputs
    }

    pub(super) fn render_sidebar_threads_body(&mut self, ui: &mut egui::Ui, actions: &mut SidebarActions) {
        let not_open_expanded = self.sidebar_chrome.threads.not_open_expanded;
        let resolved_expanded = self.sidebar_chrome.threads.resolved_expanded;
        let groups_empty = self.sidebar_chrome.threads.list().groups.is_empty();
        if groups_empty {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(GROUP_LEFT_INSET);
                ui.label(
                    egui::RichText::new(EMPTY_THREADS_TEXT)
                        .size(11.5)
                        .color(theme::FG_DIM()),
                );
            });
            return;
        }

        let mut clicked_panel: Option<PanelId> = None;
        let mut mark_action: Option<ThreadMarkAction> = None;
        let mut toggle_resolved = false;
        let groups_len = self.sidebar_chrome.threads.list().groups.len();
        for group_idx in 0..groups_len {
            ui.add_space(if group_idx == 0 { GROUP_FIRST_GAP } else { GROUP_GAP });
            let (kind, header_count, displayed_len, more_label) = {
                let group = &self.sidebar_chrome.threads.list().groups[group_idx];
                (
                    group.kind,
                    group.header_count(not_open_expanded),
                    group.displayed_rows(not_open_expanded, resolved_expanded).len(),
                    group.more_label(not_open_expanded),
                )
            };
            if marks_ui::render_group_header(
                ui,
                kind,
                header_count,
                resolved_expanded,
                &mut self.sidebar_chrome.counts,
            ) {
                toggle_resolved = true;
            }
            if displayed_len > 0 {
                ui.add_space(GROUP_ROW_GAP);
            }

            for row_idx in 0..displayed_len {
                let row = &self.sidebar_chrome.threads.list().groups[group_idx].rows[row_idx];
                match render_thread_row(ui, row, group_idx, row_idx) {
                    Some(RowPress::FocusPanel(panel_id)) => clicked_panel = Some(panel_id),
                    Some(RowPress::Resume(request)) => actions.resume_thread = Some(request),
                    Some(RowPress::Mark(change)) => mark_action = Some(change),
                    None => {}
                }
                if row_idx + 1 < displayed_len {
                    ui.add_space(ROW_GAP);
                }
            }

            if let Some(more_text) = more_label
                && render_not_open_more(ui, &more_text)
            {
                actions.expand_not_open = true;
            }
        }

        if toggle_resolved {
            self.sidebar_chrome.threads.resolved_expanded = !resolved_expanded;
            ui.ctx().request_repaint();
        }
        if let Some(change) = mark_action {
            let row = &self.sidebar_chrome.threads.list().groups[change.group_idx].rows[change.row_idx];
            if self.board.thread_marks.set_for_row(row, change.next_mark) {
                self.sidebar_chrome.threads.cache.key = None;
                self.mark_runtime_dirty();
                ui.ctx().request_repaint();
            }
        }
        if let Some(panel_id) = clicked_panel {
            self.note_panel_attention_look(panel_id);
            actions.focus_panel = Some(panel_id);
            actions.pan_to_panel = Some(panel_id);
        }
    }
}

pub(super) fn caption_name() -> &'static str {
    THREADS_CAPTION
}

enum RowPress {
    FocusPanel(PanelId),
    Resume(ResumeThreadRequest),
    Mark(ThreadMarkAction),
}

fn render_thread_row(ui: &mut egui::Ui, row: &ThreadRow, group_idx: usize, row_idx: usize) -> Option<RowPress> {
    let row_rect = ui.allocate_space(Vec2::new(ui.available_width(), rows::ROW_HEIGHT)).1;
    let visible = ui.is_rect_visible(row_rect);
    let card = rows::card(row_rect);
    let tile_accent = row
        .workspace
        .as_ref()
        .map_or_else(theme::BORDER_STRONG, |ws| theme::workspace_accent(ws.color_idx));

    match &row.target {
        ThreadTarget::OpenPanel(panel) => {
            render_open_thread_row(ui, card, row, panel, tile_accent, group_idx, row_idx, visible)
        }
        ThreadTarget::ExternalSession(ext) => {
            marks_ui::render_external_thread_row(ui, card, row, ext, tile_accent, group_idx, row_idx, visible)
                .map(RowPress::Mark)
        }
        ThreadTarget::NotOpenSession(session) => {
            render_not_open_thread_row(ui, card, row, session, tile_accent, group_idx, row_idx, visible)
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Open row rendering passes pre-resolved card geometry, row model, and persistent indices without per-row allocations"
)]
fn render_open_thread_row(
    ui: &mut egui::Ui,
    card: Rect,
    row: &ThreadRow,
    panel: &OpenPanelThread,
    tile_accent: Color32,
    group_idx: usize,
    row_idx: usize,
    visible: bool,
) -> Option<RowPress> {
    let row_id = ui.make_persistent_id(("sidebar_thread_open", panel.panel_id.0));
    let response = ui.interact(card, row_id, Sense::click());
    response.widget_info(|| {
        let spoken = text::panel_spoken(row.kind, &row.title, panel.attention);
        WidgetInfo::labeled(egui::Role::Button, true, spoken)
    });
    let mut mark_press = marks_ui::show_thread_context_menu(&response, row, group_idx, row_idx);
    let mut over_controls = false;

    if visible {
        let pointer_in_card = ui.rect_contains_pointer(card);
        let hovered = response.hovered() || pointer_in_card;
        let key_focused = response.has_focus();
        let painter = ui.painter();
        if panel.is_focused {
            painter.rect_filled(
                card,
                CARD_RADIUS,
                theme::blend(theme::PANEL_BG_ALT(), tile_accent, 0.20),
            );
        } else if panel.attention == Attention::NeedsYou {
            painter.rect_filled(card, CARD_RADIUS, state_marks::needs_you_card_fill(hovered));
        } else if hovered {
            painter.rect_filled(card, CARD_RADIUS, theme::alpha(theme::PANEL_BG_ALT(), HOVER_ALPHA));
        }
        if key_focused {
            painter.rect_stroke(card, CARD_RADIUS, Stroke::new(2.0_f32, theme::FG()), StrokeKind::Inside);
        }

        let tile = rows::tile_rect(card);
        paint_solid_tile(ui, tile, &row.tile_initials, tile_accent, panel.is_focused);
        marks_ui::paint_marked_tile_attention(ui, tile, row);

        let title_color = if panel.is_focused || panel.attention.shows_badge() {
            theme::FG()
        } else {
            theme::blend(theme::FG(), theme::FG_SOFT(), 0.20)
        };
        let end_galley = (!panel.state_duration.is_empty())
            .then(|| text::mono(ui, &panel.state_duration, MONO_SIZE, theme::FG_DIM()));
        let end_width = end_galley.as_ref().map_or(0.0, |g| g.size().x);
        let title_reserve = if pointer_in_card { HOVER_ACTIONS_RESERVE } else { 0.0 };
        let (_, second_center) = paint_two_line_body(
            ui,
            card,
            tile,
            row,
            tile_accent,
            panel.is_focused,
            title_color,
            end_width,
            title_reserve,
        );
        if let Some(galley) = end_galley {
            let pos = pos2(
                card.max.x - RIGHT_INSET - galley.size().x,
                second_center - galley.size().y * 0.5,
            );
            ui.painter().galley(pos, galley, theme::FG_DIM());
        }
        if pointer_in_card {
            let (hover_action, over_btns) = marks_ui::render_hover_mark_buttons(ui, card, row, group_idx, row_idx);
            over_controls = over_btns;
            mark_press = mark_press.or(hover_action);
        }
        if response.hovered() && !over_controls {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let tooltip = open_row_tooltip(row, panel);
            response.clone().on_hover_text(tooltip);
        }
    }

    if let Some(change) = mark_press {
        return Some(RowPress::Mark(change));
    }
    (response.clicked() && !over_controls).then_some(RowPress::FocusPanel(panel.panel_id))
}

#[expect(
    clippy::too_many_arguments,
    reason = "Not-open row rendering passes pre-resolved card geometry, row model, and persistent indices without per-row allocations"
)]
fn render_not_open_thread_row(
    ui: &mut egui::Ui,
    card: Rect,
    row: &ThreadRow,
    session: &horizon_core::NotOpenThread,
    tile_accent: Color32,
    group_idx: usize,
    row_idx: usize,
    visible: bool,
) -> Option<RowPress> {
    let resume_width = 44.0_f32;
    let resume_rect = Rect::from_min_max(
        pos2(card.max.x - RIGHT_INSET - resume_width, card.center().y),
        pos2(card.max.x - RIGHT_INSET + 2.0, card.max.y - 4.0),
    );
    let resume_id = ui.make_persistent_id(("sidebar_thread_resume", group_idx, row_idx, &session.row.session_id));
    let resume_resp = ui.interact(resume_rect, resume_id, Sense::click());
    resume_resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, format!("{RESUME_LABEL} {}", row.title)));

    let body_rect = Rect::from_min_max(card.min, pos2(resume_rect.min.x, card.max.y));
    let body_resp = ui.interact(
        body_rect,
        ui.make_persistent_id(("sidebar_thread_closed_hover", group_idx, row_idx)),
        Sense::click(),
    );
    let mut mark_press = marks_ui::show_thread_context_menu(&body_resp, row, group_idx, row_idx)
        .or_else(|| marks_ui::show_thread_context_menu(&resume_resp, row, group_idx, row_idx));
    let mut over_controls = false;

    if visible {
        let pointer_in_card = ui.rect_contains_pointer(card);
        let row_hovered = body_resp.hovered() || resume_resp.hovered() || pointer_in_card;
        if row_hovered {
            ui.painter()
                .rect_filled(card, CARD_RADIUS, theme::alpha(theme::PANEL_BG_ALT(), HOVER_ALPHA));
        }
        let tile = rows::tile_rect(card);
        paint_dashed_tile(ui, tile, &row.tile_initials, tile_accent, row.workspace.is_some());

        let title_color = theme::blend(theme::FG(), theme::FG_SOFT(), 0.30);
        let resume_color = if resume_resp.hovered() {
            theme::blend(theme::ACCENT(), theme::FG(), 0.28)
        } else {
            theme::ACCENT()
        };
        let resume_galley = text::mono(ui, RESUME_LABEL, MONO_SIZE, resume_color);
        let title_reserve = if pointer_in_card { HOVER_ACTIONS_RESERVE } else { 0.0 };
        let (_, second_center) = paint_two_line_body(
            ui,
            card,
            tile,
            row,
            tile_accent,
            false,
            title_color,
            resume_galley.size().x,
            title_reserve,
        );
        let resume_pos = pos2(
            card.max.x - RIGHT_INSET - resume_galley.size().x,
            second_center - resume_galley.size().y * 0.5,
        );
        ui.painter().galley(resume_pos, resume_galley, resume_color);
        if resume_resp.has_focus() {
            ui.painter()
                .rect_stroke(resume_rect, 6, Stroke::new(1.5_f32, theme::FG()), StrokeKind::Inside);
        }
        if pointer_in_card {
            let (hover_action, over_btns) = marks_ui::render_hover_mark_buttons(ui, card, row, group_idx, row_idx);
            over_controls = over_btns;
            mark_press = mark_press.or(hover_action);
        }
        if resume_resp.hovered() && !over_controls {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let clean_path = horizon_core::session_pickup::one_line(
                &session.folder_path.to_string_lossy(),
                horizon_core::session_pickup::MAX_TITLE_CHARS,
            );
            resume_resp.clone().on_hover_text(format!("Resume in {clean_path}"));
        } else if body_resp.hovered() && !over_controls {
            let clean_path = horizon_core::session_pickup::one_line(
                &session.folder_path.to_string_lossy(),
                horizon_core::session_pickup::MAX_TITLE_CHARS,
            );
            body_resp.on_hover_text(format!("{}\n{clean_path}", row.title));
        }
    }

    if let Some(change) = mark_press {
        return Some(RowPress::Mark(change));
    }
    (resume_resp.clicked() && !over_controls).then(|| {
        RowPress::Resume(ResumeThreadRequest {
            folder_path: session.folder_path.clone(),
            row: session.row.clone(),
        })
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Shared two-line layout paints title, agent kind code, and optional fact inside the reserved card width"
)]
fn paint_two_line_body(
    ui: &egui::Ui,
    card: Rect,
    tile: Rect,
    row: &ThreadRow,
    tile_accent: Color32,
    is_focused: bool,
    title_color: Color32,
    end_slot_width: f32,
    title_right_reserve: f32,
) -> (bool, f32) {
    let text_left = tile.max.x + TEXT_GAP;
    let line_right = card.max.x - RIGHT_INSET;
    let title_width = (line_right - title_right_reserve - text_left).max(1.0);
    let title_galley = text::line(ui, &row.title, TITLE_SIZE, text::SEMIBOLD, title_color, title_width);

    let (_, kind_color) = panel_kind_icon(row.kind, tile_accent, is_focused);
    let kind_galley = text::mono(ui, row.kind_label, MONO_SIZE, kind_color);

    let right_reserved = if end_slot_width > 0.0 {
        end_slot_width + SLOT_GAP
    } else {
        0.0
    };
    let fact_left = text_left + kind_galley.size().x + SLOT_GAP;
    let fact_max_width = line_right - right_reserved - fact_left;
    let fact_galley = row.fact.as_ref().and_then(|fact| {
        if fact_max_width < MIN_FACT_WIDTH {
            return None;
        }
        let (color, weight) = fact_style(fact);
        Some((
            color,
            text::line(ui, fact.text(), FACT_SIZE, weight, color, fact_max_width),
        ))
    });

    let title_height = title_galley.size().y;
    let second_height = kind_galley
        .size()
        .y
        .max(fact_galley.as_ref().map_or(0.0, |(_, g)| g.size().y));
    let gap = 2.0_f32;
    let top = card.center().y - (title_height + gap + second_height) * 0.5;
    let second_center = top + title_height + gap + second_height * 0.5;

    let elided = title_galley.elided;
    let painter = ui.painter();
    painter.galley(pos2(text_left, top), title_galley, title_color);
    painter.galley(
        pos2(text_left, second_center - kind_galley.size().y * 0.5),
        kind_galley,
        kind_color,
    );
    if let Some((fact_color, galley)) = fact_galley {
        painter.galley(
            pos2(fact_left, second_center - galley.size().y * 0.5),
            galley,
            fact_color,
        );
    }
    (elided, second_center)
}

fn fact_style(fact: &ThreadFact) -> (Color32, f32) {
    match fact {
        ThreadFact::NeedsYouCause(_) | ThreadFact::ExternalNeedsYou(_) => {
            (state_marks::style(Attention::NeedsYou).word_color, text::MEDIUM)
        }
        ThreadFact::PullRequest(_) => (text::secondary(), text::MEDIUM),
        ThreadFact::Branch(_) | ThreadFact::External(_) | ThreadFact::Age(_) => (theme::FG_DIM(), text::REGULAR),
    }
}

fn paint_solid_tile(ui: &egui::Ui, tile: Rect, initials: &str, accent: Color32, emphasized: bool) {
    let painter = ui.painter();
    let fill = theme::blend(theme::PANEL_BG_ALT(), accent, if emphasized { 0.42 } else { 0.26 });
    painter.rect_filled(tile, 9, fill);
    let letters_color = theme::ensure_terminal_text_contrast(theme::blend(accent, theme::FG(), 0.35), fill);
    let letters = text::line(ui, initials, 12.0, text::BOLD, letters_color, tile.width());
    painter.galley(tile.center() - letters.size() * 0.5, letters, letters_color);
}

fn paint_dashed_tile(ui: &egui::Ui, tile: Rect, initials: &str, accent: Color32, matched_workspace: bool) {
    let painter = ui.painter();
    let outline_color = if matched_workspace {
        theme::alpha(accent, 190)
    } else {
        theme::BORDER_STRONG()
    };
    paint_dashed_rounded_square(painter, tile, TILE_RADIUS, Stroke::new(1.2_f32, outline_color));
    let letters_color =
        theme::ensure_terminal_text_contrast(theme::blend(accent, theme::FG(), 0.35), theme::BG_ELEVATED());
    let letters = text::line(ui, initials, 12.0, text::BOLD, letters_color, tile.width());
    painter.galley(tile.center() - letters.size() * 0.5, letters, letters_color);
}

/// Paints an allocation-free dashed rounded square (4 side dashes + 4 corner arc dashes).
fn paint_dashed_rounded_square(painter: &egui::Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let inset = stroke.width * 0.5;
    let inner = rect.shrink(inset);
    let corner_r = (radius - inset).clamp(1.0, inner.width().min(inner.height()) * 0.5);
    let straight_trim = 3.0_f32;
    let h_left = inner.min.x + corner_r + straight_trim;
    let h_right = inner.max.x - corner_r - straight_trim;
    if h_right > h_left {
        painter.line_segment([pos2(h_left, inner.min.y), pos2(h_right, inner.min.y)], stroke);
        painter.line_segment([pos2(h_left, inner.max.y), pos2(h_right, inner.max.y)], stroke);
    }
    let v_top = inner.min.y + corner_r + straight_trim;
    let v_bottom = inner.max.y - corner_r - straight_trim;
    if v_bottom > v_top {
        painter.line_segment([pos2(inner.min.x, v_top), pos2(inner.min.x, v_bottom)], stroke);
        painter.line_segment([pos2(inner.max.x, v_top), pos2(inner.max.x, v_bottom)], stroke);
    }

    let corners = [
        (
            pos2(inner.max.x - corner_r, inner.min.y + corner_r),
            -std::f32::consts::FRAC_PI_2,
        ),
        (pos2(inner.max.x - corner_r, inner.max.y - corner_r), 0.0_f32),
        (
            pos2(inner.min.x + corner_r, inner.max.y - corner_r),
            std::f32::consts::FRAC_PI_2,
        ),
        (
            pos2(inner.min.x + corner_r, inner.min.y + corner_r),
            std::f32::consts::PI,
        ),
    ];
    let step = std::f32::consts::FRAC_PI_2;
    let angles = [0.22 * step, 0.50 * step, 0.78 * step];
    for (center, base) in corners {
        let p0 = pos2(
            center.x + corner_r * (base + angles[0]).cos(),
            center.y + corner_r * (base + angles[0]).sin(),
        );
        let p1 = pos2(
            center.x + corner_r * (base + angles[1]).cos(),
            center.y + corner_r * (base + angles[1]).sin(),
        );
        let p2 = pos2(
            center.x + corner_r * (base + angles[2]).cos(),
            center.y + corner_r * (base + angles[2]).sin(),
        );
        painter.line_segment([p0, p1], stroke);
        painter.line_segment([p1, p2], stroke);
    }
}

fn render_not_open_more(ui: &mut egui::Ui, label: &str) -> bool {
    ui.add_space(4.0);
    let left_offset = rows::ROW_INSET + rows::TILE_INSET + rows::TILE_SIDE + TEXT_GAP;
    let right_offset = rows::ROW_INSET + RIGHT_INSET;
    let row = ui.allocate_space(Vec2::new(ui.available_width(), 28.0)).1;
    let hit_rect = Rect::from_min_max(
        pos2(row.min.x + left_offset, row.min.y),
        pos2(row.max.x - right_offset, row.max.y),
    );
    let response = ui.interact(
        hit_rect,
        ui.make_persistent_id("sidebar_threads_not_open_more"),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, label));
    if ui.is_rect_visible(row) {
        let color = if response.hovered() {
            theme::FG_SOFT()
        } else {
            theme::FG_DIM()
        };
        let mut job = egui::text::LayoutJob::single_section(
            label.to_owned(),
            egui::TextFormat {
                font_id: egui::FontId::proportional(FACT_SIZE),
                color,
                ..Default::default()
            },
        );
        job.wrap.max_width = hit_rect.width().max(1.0);
        job.wrap.max_rows = 2;
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(
            pos2(hit_rect.min.x, hit_rect.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
        if response.has_focus() {
            ui.painter()
                .rect_stroke(hit_rect, 6, Stroke::new(1.5_f32, theme::FG()), StrokeKind::Inside);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
    response.clicked()
}

fn open_row_tooltip(row: &ThreadRow, panel: &OpenPanelThread) -> String {
    let mut lines = vec![row.title.clone()];
    if let Some(ws) = &row.workspace {
        lines.push(format!("Workspace: {}", ws.name));
    }
    if panel.attention.word().is_some() {
        lines.push(panel.attention.sentence().to_owned());
    }
    lines.join("\n")
}

fn earliest_duration_tick(
    open_threads: &[OpenThreadInput],
    externals: &[horizon_core::thread_list::ExternalClaudeSession],
    now_millis: i64,
) -> Option<i64> {
    open_threads
        .iter()
        .map(|input| input.panel.since_millis)
        .chain(
            externals
                .iter()
                .map(horizon_core::thread_list::ExternalClaudeSession::since_millis),
        )
        .filter_map(|since| next_duration_tick(now_millis, since))
        .min()
}

fn next_duration_tick(now_millis: i64, since_millis: i64) -> Option<i64> {
    if since_millis <= 0 {
        return None;
    }
    let elapsed = now_millis.saturating_sub(since_millis).max(0);
    let step = if elapsed < MINUTE_MILLIS {
        MINUTE_MILLIS
    } else if elapsed < HOUR_MILLIS {
        ((elapsed / MINUTE_MILLIS) + 1) * MINUTE_MILLIS
    } else if elapsed < DAY_MILLIS {
        ((elapsed / HOUR_MILLIS) + 1) * HOUR_MILLIS
    } else {
        ((elapsed / DAY_MILLIS) + 1) * DAY_MILLIS
    };
    Some(since_millis.saturating_add(step))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use horizon_core::agent_work::{HookEvent, TurnLedger};
    use horizon_core::{
        Config, PanelId, PanelKind, PanelOptions, PanelResume, PickupFolder, PickupList, PickupRow, PickupState,
        RuntimeState, SidebarView, StartupDecision, ThreadGroupKind, WorkspaceId, config_store::ConfigStore,
    };

    use crate::app::HorizonApp;
    use crate::app::session_pickup::SessionPickup;
    use crate::app::test_support::{
        drawn_texts, end_board_programs, raw_input, test_app, test_app_with_config_and_startup,
    };
    use crate::test_egui::DiscardTextures;

    use super::{DAY_MILLIS, HOUR_MILLIS, MINUTE_MILLIS, next_duration_tick};

    #[test]
    fn next_duration_tick_tracks_minute_hour_and_day_boundaries() {
        assert_eq!(next_duration_tick(5_000, 0), None);
        for (now, expected) in [
            (25_000, 10_000 + MINUTE_MILLIS),
            (10_000 + MINUTE_MILLIS, 10_000 + 2 * MINUTE_MILLIS),
            (10_000 + HOUR_MILLIS, 10_000 + 2 * HOUR_MILLIS),
            (10_000 + DAY_MILLIS, 10_000 + 2 * DAY_MILLIS),
        ] {
            assert_eq!(next_duration_tick(now, 10_000), Some(expected));
        }
    }

    fn live_agent_options(name: &str, kind: PanelKind, pos: [f32; 2]) -> PanelOptions {
        PanelOptions {
            name: Some(name.into()),
            kind,
            command: Some("cat".into()),
            position: Some(pos),
            ..PanelOptions::default()
        }
    }

    fn ready_claude_row(session_id: &str, title: &str, last_active: &str) -> PickupRow {
        PickupRow {
            kind: PanelKind::Claude,
            session_id: session_id.into(),
            title: title.into(),
            last_active: last_active.into(),
            state: PickupState::Ready,
        }
    }

    fn ready_folder(path: PathBuf, name: &str, rows: Vec<PickupRow>) -> PickupFolder {
        PickupFolder {
            path,
            name: name.into(),
            parent: "~/github".into(),
            exists: true,
            rows,
        }
    }

    fn hook_event(session_id: &str, hook_event_name: &str, tool_use_id: Option<&str>) -> HookEvent {
        HookEvent {
            session_id: session_id.into(),
            prompt_id: Some("p1".into()),
            hook_event_name: hook_event_name.into(),
            tool_use_id: tool_use_id.map(str::to_owned),
            ..HookEvent::default()
        }
    }

    fn drawn_strings(output: &egui::FullOutput) -> Vec<String> {
        drawn_texts(output).into_iter().map(|item| item.text).collect()
    }

    fn run_sidebar(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut input = raw_input([1400.0, 1000.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    }

    fn click_label(ctx: &egui::Context, app: &mut HorizonApp, output: &egui::FullOutput, label: &str) {
        let pos = drawn_texts(output)
            .into_iter()
            .find(|item| item.text == label)
            .map(|item| item.rect.center())
            .expect(label);
        let btn = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run_sidebar(ctx, app, vec![egui::Event::PointerMoved(pos), btn(true), btn(false)]);
    }

    fn wait_for_settings_save(app: &HorizonApp) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.settings_io.is_busy() {
            let _ = app.settings_io.poll();
            assert!(std::time::Instant::now() < deadline, "settings save timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        while app.settings_io.poll().is_some() {}
    }

    fn write_claude_transcript(home: &Path, folder: &Path, session_id: &str, prompt: &str) {
        let dir = home.join(".claude").join("projects").join("-repo");
        std::fs::create_dir_all(&dir).expect("claude project dir");
        let rec = serde_json::json!({"type": "user", "sessionId": session_id, "cwd": folder.display().to_string()});
        let last = serde_json::json!({"type": "last-prompt", "lastPrompt": prompt});
        std::fs::write(dir.join(format!("{session_id}.jsonl")), format!("{rec}\n{last}\n")).expect("transcript");
    }

    fn wait_for_pickup(ctx: &egui::Context, app: &mut HorizonApp, step: &str, check: impl Fn(&HorizonApp) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let _ = app.poll_session_pickup(ctx);
            if app.template_config.features.sidebar_view == SidebarView::Threads {
                app.refresh_sidebar_threads(ctx);
            }
            if check(app) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "pickup timeout at {step}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn view_switch_persists_sidebar_view_in_settings_store_and_restores_on_restart() {
        let (_temp, mut app) = test_app();
        let ws = app.board.create_workspace("horizon");
        let dev = PanelOptions {
            name: Some("device".into()),
            kind: PanelKind::Device,
            command: Some("127.0.0.1:5900".into()),
            ..PanelOptions::default()
        };
        app.board.create_panel(dev, ws).expect("panel");

        let ctx = egui::Context::default();
        run_sidebar(&ctx, &mut app, Vec::new());
        let initial = run_sidebar(&ctx, &mut app, Vec::new());
        assert_eq!(app.template_config.features.sidebar_view, SidebarView::Workspaces);
        assert!(drawn_strings(&initial).iter().any(|t| t == "WORKSPACES"));

        click_label(&ctx, &mut app, &initial, "Threads");
        assert_eq!(app.template_config.features.sidebar_view, SidebarView::Threads);
        wait_for_settings_save(&app);

        let saved = Config::load(Some(&app.config_path)).expect("load persisted config");
        assert_eq!(saved.features.sidebar_view, SidebarView::Threads);
        assert!(ConfigStore::resolve(&app.config_path).path().is_file());

        let startup = StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        };
        let (_rt, r_ctx, mut restarted) = test_app_with_config_and_startup(&saved, startup);
        run_sidebar(&r_ctx, &mut restarted, Vec::new());
        let restarted_texts = drawn_strings(&run_sidebar(&r_ctx, &mut restarted, Vec::new()));
        assert!(restarted_texts.iter().any(|t| t == "THREADS"), "{restarted_texts:?}");
    }

    fn add_agent(
        app: &mut HorizonApp,
        ws: WorkspaceId,
        kind: PanelKind,
        pos: [f32; 2],
        title: &str,
    ) -> (PanelId, String) {
        let opts = live_agent_options(kind.display_name(), kind, pos);
        let id = app.board.create_panel(opts, ws).expect("panel");
        let panel = app.board.panel_mut(id).expect("panel");
        panel.terminal_title = title.into();
        (id, panel.local_id.clone())
    }

    fn seeded_five_group_app() -> (tempfile::TempDir, HorizonApp, PanelId) {
        let (temp, mut app) = test_app();
        app.template_config.features.sidebar_view = SidebarView::Threads;
        let (hz_dir, lc_dir) = (temp.path().join("horizon"), temp.path().join("localci"));
        std::fs::create_dir_all(&hz_dir).expect("hz dir");
        std::fs::create_dir_all(&lc_dir).expect("lc dir");

        let ws_hz = app.board.create_workspace("horizon");
        app.board.workspace_mut(ws_hz).expect("ws").cwd = Some(hz_dir.clone());
        let ws_lc = app.board.create_workspace("localci");
        app.board.workspace_mut(ws_lc).expect("ws").cwd = Some(lc_dir);

        let [(p_needs, needs), (p_review, review), (_, work), _] = [
            (ws_hz, PanelKind::Claude, [80.0, 80.0], "Fix panel resize jitter"),
            (ws_lc, PanelKind::Codex, [2400.0, 900.0], "Add json plan output"),
            (ws_hz, PanelKind::Pi, [80.0, 500.0], "Minimap attention dots"),
            (ws_lc, PanelKind::Claude, [900.0, 500.0], "Explore tmux control mode"),
        ]
        .map(|(ws, kind, pos, title)| add_agent(&mut app, ws, kind, pos, title));
        app.board.focus(p_needs);

        seed_five_group_attention(&mut app, &needs, &review, &work);
        let rows = (0..5)
            .map(|i| {
                ready_claude_row(
                    &format!("00000000-0000-0000-0000-00000000010{i}"),
                    &format!("Closed task {i}"),
                    &format!("{} days ago", i + 2),
                )
            })
            .collect();
        app.session_pickup = SessionPickup::with_list(PickupList::new(vec![ready_folder(hz_dir, "horizon", rows)]));
        (temp, app, p_review)
    }

    fn seed_five_group_attention(app: &mut HorizonApp, needs: &str, review: &str, work: &str) {
        let now = horizon_core::current_unix_millis();
        let (n_sid, r_sid) = (
            "00000000-0000-0000-0000-000000000011",
            "00000000-0000-0000-0000-000000000012",
        );
        let mut init_n = TurnLedger::default();
        init_n.session_id = n_sid.into();
        init_n.updated_at_millis = now - 600_000;
        let mut blocked = init_n.clone();
        blocked.apply(&hook_event(n_sid, "UserPromptSubmit", None), now - 300_000);
        blocked.apply(&hook_event(n_sid, "PermissionRequest", Some("perm-1")), now - 180_000);

        let mut init_r = TurnLedger::default();
        init_r.session_id = r_sid.into();
        init_r.updated_at_millis = now - 700_000;
        let mut done = init_r.clone();
        done.apply(&hook_event(r_sid, "UserPromptSubmit", None), now - 500_000);
        done.apply(&hook_event(r_sid, "Stop", None), now - 240_000);

        let attn = app.attention.board_mut_for_test();
        let _ = attn.observe_ledger(needs, &init_n, now - 600_000);
        let _ = attn.observe_ledger(needs, &blocked, now - 180_000);
        let _ = attn.observe_ledger(review, &init_r, now - 700_000);
        let _ = attn.observe_ledger(review, &done, now - 240_000);
        let _ = attn.observe_working(work, true, false, now - 120_000);
    }

    #[test]
    fn threads_view_renders_five_groups_transitions_live_focuses_on_click_and_caches_frames() {
        let (_temp, mut app, p_review) = seeded_five_group_app();
        let ctx = egui::Context::default();
        run_sidebar(&ctx, &mut app, Vec::new());
        let output = run_sidebar(&ctx, &mut app, Vec::new());
        assert_eq!(app.sidebar_chrome.threads.rebuild_count(), 1);
        for step in 0..10_u16 {
            let mv = egui::Event::PointerMoved(egui::pos2(90.0, 120.0 + f32::from(step) * 18.0));
            run_sidebar(&ctx, &mut app, vec![mv]);
        }
        assert_eq!(app.sidebar_chrome.threads.rebuild_count(), 1);

        let texts = drawn_strings(&output);
        let req = "THREADS|7|NEEDS YOU|Permission|READY FOR REVIEW|WORKING|IDLE|NOT OPEN|Closed task 0|Closed task 2|2 more in the last 14 days";
        for exp in req.split('|') {
            assert!(texts.iter().any(|t| t == exp), "missing {exp:?} in {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "Closed task 3"));

        let pan_before = app.canvas_view.pan_offset;
        click_label(&ctx, &mut app, &output, "Add json plan output");
        let after_click = run_sidebar(&ctx, &mut app, Vec::new());
        assert_eq!(app.board.focused, Some(p_review));
        assert_ne!(app.canvas_view.pan_offset, pan_before);
        assert!(!drawn_strings(&after_click).iter().any(|t| t == "READY FOR REVIEW"));

        click_label(&ctx, &mut app, &after_click, "2 more in the last 14 days");
        let expanded_texts = drawn_strings(&run_sidebar(&ctx, &mut app, Vec::new()));
        assert!(expanded_texts.iter().any(|t| t == "Closed task 4"));
        end_board_programs(&mut app);
    }

    #[test]
    fn clicking_resume_in_threads_view_opens_session_in_its_folders_workspace() {
        let (temp, mut app) = test_app();
        app.template_config.features.sidebar_view = SidebarView::Threads;
        if let Some(preset) = app.presets.iter_mut().find(|p| p.kind == PanelKind::Claude) {
            preset.command = Some("true".into());
        }
        let repo_dir = temp.path().join("docs-site");
        std::fs::create_dir_all(&repo_dir).expect("docs-site dir");
        let sid = "00000000-0000-0000-0000-000000000999";
        let rows = vec![ready_claude_row(sid, "STE pass on install guide", "6 days ago")];
        app.session_pickup =
            SessionPickup::with_list(PickupList::new(vec![ready_folder(repo_dir.clone(), "docs-site", rows)]));

        let ctx = egui::Context::default();
        run_sidebar(&ctx, &mut app, Vec::new());
        let output = run_sidebar(&ctx, &mut app, Vec::new());
        click_label(&ctx, &mut app, &output, "Resume");

        assert_eq!(app.board.workspaces.len(), 1);
        assert_eq!(app.board.workspaces[0].cwd.as_deref(), Some(repo_dir.as_path()));
        assert_eq!(app.board.panels.len(), 1);
        assert_eq!(app.board.panels[0].session_id(), Some(sid));
        end_board_programs(&mut app);
    }

    fn has_not_open_title(app: &HorizonApp, title: &str) -> bool {
        app.sidebar_chrome
            .threads
            .list()
            .group(ThreadGroupKind::NotOpen)
            .is_some_and(|g| g.rows.iter().any(|r| r.title == title))
    }

    #[test]
    fn switching_after_welcome_and_closing_bound_panel_refresh_not_open_threads() {
        let (temp, mut app) = test_app();
        for presets in [&mut app.template_config.presets, &mut app.presets] {
            if let Some(claude) = presets.iter_mut().find(|p| p.kind == PanelKind::Claude) {
                claude.command = Some("sh".into());
                claude.args = vec!["-c".into(), "sleep 30".into()];
            }
        }
        let (home, repo) = (temp.path().join("home"), temp.path().join("horizon"));
        std::fs::create_dir_all(&repo).expect("repo dir");
        let (s1, s2, s3) = (
            "00000000-0000-4000-8000-000000000701",
            "00000000-0000-4000-8000-000000000702",
            "00000000-0000-4000-8000-000000000703",
        );
        write_claude_transcript(&home, &repo, s1, "Startup session");

        let ctx = egui::Context::default();
        wait_for_pickup(&ctx, &mut app, "welcome", |a| {
            a.session_pickup.list().row(PanelKind::Claude, s1).is_some()
        });

        write_claude_transcript(&home, &repo, s2, "Created after startup");
        write_claude_transcript(&home, &repo, s3, "Open then closed");
        let ws = app.board.create_workspace("horizon");
        app.board.workspace_mut(ws).expect("ws").cwd = Some(repo);
        let mut opts = live_agent_options("Claude Code", PanelKind::Claude, [60.0, 60.0]);
        opts.command = Some("sh".into());
        opts.args = vec!["-c".into(), "sleep 30".into()];
        opts.resume = PanelResume::Session { session_id: s3.into() };
        let open_panel = app.board.create_panel(opts, ws).expect("open bound panel");

        app.set_sidebar_view(&ctx, SidebarView::Threads);
        wait_for_pickup(&ctx, &mut app, "switch", |a| {
            a.sidebar_chrome.threads.list().not_open_count == 2
        });
        assert!(has_not_open_title(&app, "Created after startup") && !has_not_open_title(&app, "Open then closed"));

        app.close_panel(open_panel);
        wait_for_pickup(&ctx, &mut app, "close", |a| {
            a.sidebar_chrome.threads.list().not_open_count == 3
        });
        assert!(has_not_open_title(&app, "Open then closed"));
        end_board_programs(&mut app);
    }

    fn set_git_head_branch(repo: &Path, branch: &str) {
        std::fs::create_dir_all(repo.join(".git/objects")).expect("git objects");
        std::fs::create_dir_all(repo.join(".git/refs/heads")).expect("git refs");
        std::fs::write(repo.join(".git/HEAD"), format!("ref: refs/heads/{branch}\n")).expect("git HEAD");
    }

    #[test]
    fn worker_populates_branch_and_pr_on_thread_rows_and_tracks_branch_switches() {
        let (temp, mut app) = test_app();
        app.template_config.features.sidebar_view = SidebarView::Threads;
        let (pr_repo, work_repo) = (temp.path().join("horizon"), temp.path().join("localci"));
        set_git_head_branch(&pr_repo, "feat/json-plan");
        set_git_head_branch(&work_repo, "fix/runner-timeout");

        let sid = "00000000-0000-4000-8000-000000000801";
        let claude_dir = temp.path().join(".claude/projects/-horizon");
        std::fs::create_dir_all(&claude_dir).expect("claude dir");
        std::fs::write(
            claude_dir.join(format!("{sid}.jsonl")),
            concat!(
                "{\"type\":\"user\",\"sessionId\":\"00000000-0000-4000-8000-000000000801\",\"gitBranch\":\"feat/json-plan\"}\n",
                "{\"type\":\"pr-link\",\"prNumber\":142,\"prUrl\":\"https://github.com/peters/horizon/pull/142\"}\n",
            ),
        )
        .expect("transcript");

        let ws_hz = app.board.create_workspace("horizon");
        app.board.workspace_mut(ws_hz).expect("ws").cwd = Some(pr_repo.clone());
        let ws_lc = app.board.create_workspace("localci");
        app.board.workspace_mut(ws_lc).expect("ws").cwd = Some(work_repo);

        let mut pr_opts = live_agent_options("Claude Code", PanelKind::Claude, [80.0, 80.0]);
        pr_opts.cwd = Some(pr_repo.clone());
        pr_opts.resume = PanelResume::Session { session_id: sid.into() };
        pr_opts.command = Some("sh".into());
        pr_opts.args = vec!["-c".into(), "sleep 30".into()];
        let p_review = app.board.create_panel(pr_opts, ws_hz).expect("review panel");
        let review_local = app.board.panel(p_review).expect("panel").local_id.clone();

        let (p_work, work_local) = add_agent(
            &mut app,
            ws_lc,
            PanelKind::Codex,
            [500.0, 80.0],
            "Matrix runner timeout",
        );
        app.board.focus(p_work);

        let now = horizon_core::current_unix_millis();
        let mut init = TurnLedger::default();
        init.session_id = sid.into();
        init.updated_at_millis = now - 300_000;
        let attn = app.attention.board_mut_for_test();
        let _ = attn.observe_ledger(&review_local, &init, now - 300_000);
        init.apply(&hook_event(sid, "UserPromptSubmit", None), now - 200_000);
        init.apply(&hook_event(sid, "Stop", None), now - 60_000);
        let _ = attn.observe_ledger(&review_local, &init, now - 60_000);
        let _ = attn.observe_working(&work_local, true, false, now - 30_000);

        let ctx = egui::Context::default();
        let wait_facts = |app: &mut HorizonApp, step: &str, check: &dyn Fn(&HorizonApp) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !check(app) {
                app.refresh_attention(&ctx);
                app.refresh_sidebar_threads(&ctx);
                assert!(std::time::Instant::now() < deadline, "git facts timeout at {step}");
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        };

        wait_facts(&mut app, "initial", &|a| {
            a.attention
                .git_facts(&review_local)
                .and_then(|f| f.pull_request.as_deref())
                == Some("PR #142")
                && a.attention.git_facts(&work_local).and_then(|f| f.branch.as_deref()) == Some("fix/runner-timeout")
        });
        run_sidebar(&ctx, &mut app, Vec::new());
        let texts = drawn_strings(&run_sidebar(&ctx, &mut app, Vec::new()));
        assert!(
            texts.iter().any(|t| t == "PR #142") && texts.iter().any(|t| t == "fix/runner-timeout"),
            "{texts:?}"
        );

        set_git_head_branch(&pr_repo, "main");
        wait_facts(&mut app, "checkout main", &|a| {
            a.attention.git_facts(&review_local).and_then(|f| f.branch.as_deref()) == Some("main")
        });
        let after_texts = drawn_strings(&run_sidebar(&ctx, &mut app, Vec::new()));
        assert!(
            !after_texts.iter().any(|t| t == "PR #142") && after_texts.iter().any(|t| t == "main"),
            "{after_texts:?}"
        );
        end_board_programs(&mut app);
    }

    #[test]
    fn hover_pin_and_resolve_controls_toggle_groups_collapse_resolved_and_persist_across_restart() {
        let (_temp, mut app) = test_app();
        app.template_config.features.sidebar_view = SidebarView::Threads;
        let ws = app.board.create_workspace("horizon");
        let sid_pin = "00000000-0000-4000-8000-000000000901";
        let sid_res = "00000000-0000-4000-8000-000000000902";

        let mk_panel = |app: &mut HorizonApp, sid: &str, title: &str, x: f32| {
            let mut opts = live_agent_options("Claude Code", PanelKind::Claude, [x, 80.0]);
            opts.resume = PanelResume::Session { session_id: sid.into() };
            let id = app.board.create_panel(opts, ws).expect("panel");
            app.board.panel_mut(id).expect("panel").terminal_title = format!("✳ {title}");
            id
        };
        let p_pin = mk_panel(&mut app, sid_pin, "Pin me top", 80.0);
        let _p_res = mk_panel(&mut app, sid_res, "Resolve me bottom", 520.0);
        app.board.focus(p_pin);

        let ctx = egui::Context::default();
        run_sidebar(&ctx, &mut app, Vec::new());
        let initial = run_sidebar(&ctx, &mut app, Vec::new());

        let click_row_action =
            |ctx: &egui::Context, app: &mut HorizonApp, out: &egui::FullOutput, title: &str, pin: bool| {
                let title_rect = drawn_texts(out)
                    .into_iter()
                    .find(|t| t.text == title)
                    .map(|t| t.rect)
                    .expect(title);
                // Card right edge is 202.0 (`SIDEBAR_WIDTH` 210 - `ROW_INSET` 8); resolve center ~185.5, pin ~166.5.
                let x = if pin { 166.5 } else { 185.5 };
                let pos = egui::pos2(x, title_rect.center().y - 1.0);
                let btn = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                run_sidebar(ctx, app, vec![egui::Event::PointerMoved(pos), btn(true), btn(false)]);
            };

        // Click hover Pin button on "Pin me top" and Resolve button on "Resolve me bottom".
        click_row_action(&ctx, &mut app, &initial, "Pin me top", true);
        let after_pin = run_sidebar(&ctx, &mut app, Vec::new());
        click_row_action(&ctx, &mut app, &after_pin, "Resolve me bottom", false);
        assert!(app.runtime_is_dirty());

        let collapsed_out = run_sidebar(&ctx, &mut app, Vec::new());
        let collapsed_texts = drawn_strings(&collapsed_out);
        assert!(collapsed_texts.iter().any(|t| t == "PINNED"), "{collapsed_texts:?}");
        assert!(collapsed_texts.iter().any(|t| t == "Pin me top"), "{collapsed_texts:?}");
        assert!(collapsed_texts.iter().any(|t| t == "RESOLVED"), "{collapsed_texts:?}");
        assert!(
            !collapsed_texts.iter().any(|t| t == "Resolve me bottom"),
            "{collapsed_texts:?}"
        );

        // Clicking RESOLVED header expands it to show "Resolve me bottom".
        click_label(&ctx, &mut app, &collapsed_out, "RESOLVED");
        let expanded_texts = drawn_strings(&run_sidebar(&ctx, &mut app, Vec::new()));
        assert!(
            expanded_texts.iter().any(|t| t == "Resolve me bottom"),
            "{expanded_texts:?}"
        );

        // Round-trip RuntimeState through YAML and restore into a fresh app: marks persist and RESOLVED starts closed.
        let saved = RuntimeState::from_board(&app.board, app.window_config.clone(), app.canvas_view);
        let yaml = saved.to_yaml().expect("yaml");
        let restored_state = RuntimeState::from_yaml(&yaml).expect("from yaml");
        end_board_programs(&mut app);

        let (_temp2, mut restarted) = test_app();
        restarted.template_config.features.sidebar_view = SidebarView::Threads;
        restarted.board = horizon_core::Board::from_runtime_state(&restored_state).expect("restore");
        let ctx2 = egui::Context::default();
        for panel in &mut restarted.board.panels {
            if panel.session_id() == Some(sid_pin) {
                panel.terminal_title = "✳ Pin me top".into();
            } else if panel.session_id() == Some(sid_res) {
                panel.terminal_title = "✳ Resolve me bottom".into();
            }
        }
        run_sidebar(&ctx2, &mut restarted, Vec::new());
        let restarted_out = run_sidebar(&ctx2, &mut restarted, Vec::new());
        let restarted_texts = drawn_strings(&restarted_out);
        assert!(restarted_texts.iter().any(|t| t == "PINNED"), "{restarted_texts:?}");
        assert!(restarted_texts.iter().any(|t| t == "RESOLVED"), "{restarted_texts:?}");
        assert!(
            !restarted_texts.iter().any(|t| t == "Resolve me bottom"),
            "{restarted_texts:?}"
        );
        click_label(&ctx2, &mut restarted, &restarted_out, "RESOLVED");
        let restarted_expanded = drawn_strings(&run_sidebar(&ctx2, &mut restarted, Vec::new()));
        assert!(
            restarted_expanded.iter().any(|t| t == "Resolve me bottom"),
            "{restarted_expanded:?}"
        );
        end_board_programs(&mut restarted);
    }

    #[test]
    fn external_claude_sessions_render_live_groups_and_never_spawn_duplicate_panel_on_click() {
        let (_temp, mut app) = test_app();
        app.template_config.features.sidebar_view = SidebarView::Threads;
        let ws = app.board.create_workspace("horizon");
        app.board.workspace_mut(ws).expect("ws").cwd = Some(PathBuf::from("/work/horizon"));

        let sid_ext = "00000000-0000-4000-8000-000000000991";
        let now = horizon_core::current_unix_millis();
        app.attention
            .set_external_claude_sessions_for_test(vec![horizon_core::thread_list::ExternalClaudeSession {
                session_id: sid_ext.into(),
                pid: 4242,
                cwd: Some(PathBuf::from("/work/horizon")),
                name: Some("Audit sync framing".into()),
                status: Some("working".into()),
                branch: Some("feat/sync".into()),
                started_at_millis: Some(now - 120_000),
                updated_at_millis: Some(now - 60_000),
                status_updated_at_millis: Some(now - 120_000),
            }]);

        let ctx = egui::Context::default();
        run_sidebar(&ctx, &mut app, Vec::new());
        let out = run_sidebar(&ctx, &mut app, Vec::new());
        let texts = drawn_strings(&out);
        assert!(texts.iter().any(|t| t == "WORKING"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Audit sync framing"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Outside \u{00B7} feat/sync"), "{texts:?}");
        assert_eq!(app.board.panels.len(), 0);

        // Clicking the external thread row must NOT spawn a panel or attach a duplicate terminal.
        click_label(&ctx, &mut app, &out, "Audit sync framing");
        assert_eq!(app.board.panels.len(), 0);

        // Once the external process exits, the live row disappears immediately.
        app.attention.set_external_claude_sessions_for_test(Vec::new());
        let after_exit = drawn_strings(&run_sidebar(&ctx, &mut app, Vec::new()));
        assert!(!after_exit.iter().any(|t| t == "Audit sync framing"), "{after_exit:?}");
    }
}
