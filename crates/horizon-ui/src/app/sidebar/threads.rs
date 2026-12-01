//! Sidebar view switch (`Workspaces` | `Threads`) and the cached `Threads` view.
//!
//! `ThreadsCache` rebuilds [`ThreadList`] only when attention, watched remote
//! sessions, local session pickup, board/panel metadata, or a row's compact
//! state-duration bucket changes. Idle and pointer-move frames paint the cached
//! list directly and never read files or spawn processes on the UI thread.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::Duration;

use egui::{Color32, Context, CursorIcon, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, pos2};
use horizon_core::{
    AgentSessionKey, Attention, OpenPanelThread, OpenThreadInput, PanelId, PickupRow, SidebarView, THREADS_CAPTION,
    ThreadFact, ThreadGroupKind, ThreadList, ThreadRow, ThreadTarget, ThreadWorkspace, agent_task_title,
    current_unix_millis, open_thread_inputs_from_board, workspace_folders_from_board,
};

use crate::app::HorizonApp;
use crate::app::panel_chrome::panel_kind_icon;
use crate::theme;

use super::caption::Counts;
use super::{SidebarActions, rows, text};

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
    pub(super) not_open_expanded: bool,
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
    pub(super) fn list(&self) -> &ThreadList {
        &self.cache.list
    }

    pub(super) fn visible_count(&self) -> usize {
        self.cache.list.visible_count(self.not_open_expanded)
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
        if view == SidebarView::Threads && !self.session_pickup.already_asked() {
            let _ = self.request_session_pickup(ctx);
        }
        ctx.request_repaint();
    }

    /// Ensures `sidebar_chrome.threads` holds an up-to-date [`ThreadList`] and
    /// schedules a bounded wakeup when the earliest compact state duration ticks.
    pub(super) fn refresh_sidebar_threads(&mut self, ctx: &Context) {
        self.refresh_sidebar_threads_at(ctx, current_unix_millis());
    }

    pub(super) fn refresh_sidebar_threads_at(&mut self, ctx: &Context, now_millis: i64) {
        let key = self.threads_cache_key();
        if !self.sidebar_chrome.threads.cache.is_fresh(key, now_millis) {
            let open_threads = self.collect_open_thread_inputs();
            let next_tick = earliest_duration_tick(&open_threads, now_millis);
            let workspace_folders =
                workspace_folders_from_board(&self.board, self.session_pickup.resolved_workspaces());
            let extra_open: HashSet<AgentSessionKey> = self
                .board
                .panels
                .iter()
                .filter_map(|panel| panel.session_id().map(|id| AgentSessionKey::new(panel.kind, id)))
                .collect();
            let list = ThreadList::build(
                open_threads,
                &workspace_folders,
                self.session_pickup.list(),
                &extra_open,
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
            if !panel.visible
                || panel.transient
                || (!panel.kind.is_agent() && panel.kind != horizon_core::PanelKind::Ssh)
            {
                continue;
            }
            panel.id.hash(&mut hasher);
            panel.workspace_id.hash(&mut hasher);
            panel.kind.hash(&mut hasher);
            panel.title.hash(&mut hasher);
            panel.name_is_custom().hash(&mut hasher);
            panel.terminal_title.hash(&mut hasher);
            panel.session_id().hash(&mut hasher);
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
        inputs
    }

    pub(super) fn render_sidebar_threads_body(&mut self, ui: &mut egui::Ui, actions: &mut SidebarActions) {
        let expanded = self.sidebar_chrome.threads.not_open_expanded;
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
        let groups_len = self.sidebar_chrome.threads.list().groups.len();
        for group_idx in 0..groups_len {
            ui.add_space(if group_idx == 0 { GROUP_FIRST_GAP } else { GROUP_GAP });
            let (kind, visible_len, more_label) = {
                let group = &self.sidebar_chrome.threads.list().groups[group_idx];
                (group.kind, group.visible_count(expanded), group.more_label(expanded))
            };
            render_group_header(ui, kind, visible_len, &mut self.sidebar_chrome.counts);
            ui.add_space(GROUP_ROW_GAP);

            for row_idx in 0..visible_len {
                let row = &self.sidebar_chrome.threads.list().groups[group_idx].rows[row_idx];
                match render_thread_row(ui, row, group_idx, row_idx) {
                    Some(RowPress::FocusPanel(panel_id)) => clicked_panel = Some(panel_id),
                    Some(RowPress::Resume(request)) => actions.resume_thread = Some(request),
                    None => {}
                }
                if row_idx + 1 < visible_len {
                    ui.add_space(ROW_GAP);
                }
            }

            if let Some(more_text) = more_label
                && render_not_open_more(ui, &more_text)
            {
                actions.expand_not_open = true;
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
}

fn render_group_header(ui: &mut egui::Ui, kind: ThreadGroupKind, count: usize, counts: &mut Counts) {
    let row = ui
        .allocate_space(Vec2::new(ui.available_width(), GROUP_HEADER_HEIGHT))
        .1;
    if !ui.is_rect_visible(row) {
        return;
    }
    let painter = ui.painter();
    let dot_center = pos2(row.min.x + GROUP_LEFT_INSET + GROUP_DOT_SIDE * 0.5, row.center().y);
    paint_group_dot(painter, dot_center, kind);

    let name_left = row.min.x + GROUP_LEFT_INSET + GROUP_DOT_SIDE + GROUP_DOT_GAP;
    let max_name_width = (row.max.x - RIGHT_INSET - name_left - 24.0).max(1.0);
    let name_galley = text::spaced(
        ui,
        kind.caption(),
        GROUP_FONT,
        text::SEMIBOLD,
        theme::FG_DIM(),
        GROUP_LETTER_SPACING,
        max_name_width,
    );
    let name_pos = pos2(name_left, row.center().y - name_galley.size().y * 0.5);
    let name_right = name_pos.x + name_galley.size().x;
    painter.galley(name_pos, name_galley, theme::FG_DIM());

    let count_str = counts.text(kind.caption(), count);
    let count_galley = text::mono(ui, count_str, GROUP_FONT, theme::FG_DIM());
    painter.galley(
        pos2(
            name_right + GROUP_COUNT_GAP,
            row.center().y - count_galley.size().y * 0.5,
        ),
        count_galley,
        theme::FG_DIM(),
    );
}

fn paint_group_dot(painter: &egui::Painter, center: Pos2, kind: ThreadGroupKind) {
    let radius = GROUP_DOT_SIDE * 0.5;
    let _ = match kind {
        ThreadGroupKind::NeedsYou => painter.circle_filled(center, radius, theme::PALETTE_YELLOW()),
        ThreadGroupKind::ReadyForReview => painter.circle_filled(center, radius, theme::ACCENT()),
        ThreadGroupKind::Working => painter.circle_filled(center, radius, theme::PALETTE_GREEN()),
        ThreadGroupKind::Idle => painter.circle_stroke(center, radius - 0.6, Stroke::new(1.2_f32, theme::FG_SOFT())),
        ThreadGroupKind::NotOpen => {
            painter.circle_stroke(center, radius - 0.6, Stroke::new(1.2_f32, theme::BORDER_STRONG()))
        }
    };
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
        ThreadTarget::OpenPanel(panel) => render_open_thread_row(ui, card, row, panel, tile_accent, visible),
        ThreadTarget::NotOpenSession(session) => {
            render_not_open_thread_row(ui, card, row, session, tile_accent, group_idx, row_idx, visible)
        }
    }
}

fn render_open_thread_row(
    ui: &mut egui::Ui,
    card: Rect,
    row: &ThreadRow,
    panel: &OpenPanelThread,
    tile_accent: Color32,
    visible: bool,
) -> Option<RowPress> {
    let row_id = ui.make_persistent_id(("sidebar_thread_open", panel.panel_id.0));
    let response = ui.interact(card, row_id, Sense::click());
    response.widget_info(|| {
        let spoken = text::panel_spoken(row.kind, &row.title, panel.attention);
        WidgetInfo::labeled(egui::Role::Button, true, spoken)
    });

    if visible {
        let hovered = response.hovered();
        let key_focused = response.has_focus();
        let painter = ui.painter();
        if panel.is_focused {
            painter.rect_filled(
                card,
                CARD_RADIUS,
                theme::blend(theme::PANEL_BG_ALT(), tile_accent, 0.20),
            );
        } else if hovered {
            painter.rect_filled(card, CARD_RADIUS, theme::alpha(theme::PANEL_BG_ALT(), HOVER_ALPHA));
        }
        if key_focused {
            painter.rect_stroke(card, CARD_RADIUS, Stroke::new(2.0_f32, theme::FG()), StrokeKind::Inside);
        }

        let tile = rows::tile_rect(card);
        paint_solid_tile(ui, tile, &row.tile_initials, tile_accent, panel.is_focused);

        let title_color = if panel.is_focused || panel.attention.shows_badge() {
            theme::FG()
        } else {
            theme::blend(theme::FG(), theme::FG_SOFT(), 0.20)
        };
        let end_galley = (!panel.state_duration.is_empty())
            .then(|| text::mono(ui, &panel.state_duration, MONO_SIZE, theme::FG_DIM()));
        let end_width = end_galley.as_ref().map_or(0.0, |g| g.size().x);
        let (_, second_center) = paint_two_line_body(
            ui,
            card,
            tile,
            row,
            tile_accent,
            panel.is_focused,
            title_color,
            end_width,
        );
        if let Some(galley) = end_galley {
            let pos = pos2(
                card.max.x - RIGHT_INSET - galley.size().x,
                second_center - galley.size().y * 0.5,
            );
            ui.painter().galley(pos, galley, theme::FG_DIM());
        }

        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let tooltip = open_row_tooltip(row, panel);
            response.clone().on_hover_text(tooltip);
        }
    }

    response.clicked().then_some(RowPress::FocusPanel(panel.panel_id))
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
        Sense::hover(),
    );

    if visible {
        let row_hovered = body_resp.hovered() || resume_resp.hovered();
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
        let (_, second_center) = paint_two_line_body(
            ui,
            card,
            tile,
            row,
            tile_accent,
            false,
            title_color,
            resume_galley.size().x,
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
        if resume_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let clean_path = horizon_core::session_pickup::one_line(
                &session.folder_path.to_string_lossy(),
                horizon_core::session_pickup::MAX_TITLE_CHARS,
            );
            resume_resp.clone().on_hover_text(format!("Resume in {clean_path}"));
        } else if body_resp.hovered() {
            let clean_path = horizon_core::session_pickup::one_line(
                &session.folder_path.to_string_lossy(),
                horizon_core::session_pickup::MAX_TITLE_CHARS,
            );
            body_resp.on_hover_text(format!("{}\n{clean_path}", row.title));
        }
    }

    resume_resp.clicked().then(|| {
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
) -> (bool, f32) {
    let text_left = tile.max.x + TEXT_GAP;
    let line_right = card.max.x - RIGHT_INSET;
    let title_width = (line_right - text_left).max(1.0);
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
        ThreadFact::NeedsYouCause(_) => (theme::PALETTE_YELLOW(), text::MEDIUM),
        ThreadFact::PullRequest(_) => (text::secondary(), text::MEDIUM),
        ThreadFact::Branch(_) | ThreadFact::Age(_) => (theme::FG_DIM(), text::REGULAR),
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

fn earliest_duration_tick(open_threads: &[OpenThreadInput], now_millis: i64) -> Option<i64> {
    open_threads
        .iter()
        .filter_map(|input| next_duration_tick(now_millis, input.panel.since_millis))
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
    use horizon_core::agent_work::{HookEvent, TurnLedger};
    use horizon_core::{PanelKind, PickupFolder, PickupList, PickupRow, PickupState, SidebarView};

    use crate::test_egui::DiscardTextures;

    use super::{DAY_MILLIS, HOUR_MILLIS, MINUTE_MILLIS, next_duration_tick};

    #[test]
    fn next_duration_tick_tracks_minute_hour_and_day_boundaries() {
        assert_eq!(next_duration_tick(5_000, 0), None);
        assert_eq!(next_duration_tick(25_000, 10_000), Some(10_000 + MINUTE_MILLIS));
        assert_eq!(
            next_duration_tick(10_000 + MINUTE_MILLIS, 10_000),
            Some(10_000 + 2 * MINUTE_MILLIS)
        );
        assert_eq!(
            next_duration_tick(10_000 + HOUR_MILLIS, 10_000),
            Some(10_000 + 2 * HOUR_MILLIS)
        );
        assert_eq!(
            next_duration_tick(10_000 + DAY_MILLIS, 10_000),
            Some(10_000 + 2 * DAY_MILLIS)
        );
    }

    fn device_panel_options(name: &str) -> horizon_core::PanelOptions {
        horizon_core::PanelOptions {
            name: Some(name.to_string()),
            kind: PanelKind::Device,
            command: Some("127.0.0.1:5900".to_string()),
            ..horizon_core::PanelOptions::default()
        }
    }

    fn live_agent_panel_options(name: &str, kind: PanelKind, pos: [f32; 2]) -> horizon_core::PanelOptions {
        horizon_core::PanelOptions {
            name: Some(name.to_string()),
            kind,
            command: Some("cat".to_string()),
            position: Some(pos),
            ..horizon_core::PanelOptions::default()
        }
    }

    fn hook_event(session_id: &str, hook_event_name: &str, tool_use_id: Option<&str>) -> HookEvent {
        HookEvent {
            session_id: session_id.to_string(),
            prompt_id: Some("p1".to_string()),
            hook_event_name: hook_event_name.to_string(),
            tool_use_id: tool_use_id.map(str::to_owned),
            ..HookEvent::default()
        }
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn find_drawn_center(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        crate::app::test_support::drawn_texts(output)
            .into_iter()
            .find(|item| item.text == label)
            .map(|item| item.rect.center())
            .expect(label)
    }

    fn wait_for_settings_save(app: &crate::app::HorizonApp) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.settings_io.is_busy() {
            let _ = app.settings_io.poll();
            assert!(std::time::Instant::now() < deadline, "settings save timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        while app.settings_io.poll().is_some() {}
    }

    #[test]
    fn view_switch_persists_sidebar_view_in_settings_store_and_restores_on_restart() {
        let (_temp, mut app) = crate::app::test_support::test_app();
        let ws = app.board.create_workspace("horizon");
        app.board
            .create_panel(device_panel_options("device"), ws)
            .expect("panel");

        let ctx = egui::Context::default();
        let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
            let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
            input.events = events;
            ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
        };

        run(&mut app, Vec::new());
        let initial = run(&mut app, Vec::new());
        assert_eq!(app.template_config.features.sidebar_view, SidebarView::Workspaces);
        let initial_texts = crate::app::test_support::drawn_texts(&initial);
        assert!(initial_texts.iter().any(|t| t.text == "WORKSPACES"));

        let threads_btn = find_drawn_center(&initial, "Threads");
        run(&mut app, click_events(threads_btn));
        assert_eq!(app.template_config.features.sidebar_view, SidebarView::Threads);
        wait_for_settings_save(&app);

        let saved = horizon_core::Config::load(Some(&app.config_path)).expect("load persisted config");
        assert_eq!(saved.features.sidebar_view, SidebarView::Threads);
        assert!(
            horizon_core::config_store::ConfigStore::resolve(&app.config_path)
                .path()
                .is_file(),
            "settings.sqlite holds the persisted sidebar_view"
        );

        let (_restart_temp, restart_ctx, mut restarted) = crate::app::test_support::test_app_with_config_and_startup(
            &saved,
            horizon_core::StartupDecision::Ephemeral {
                runtime_state: Box::new(horizon_core::RuntimeState::default()),
            },
        );
        let run_restarted = |restarted: &mut crate::app::HorizonApp| {
            let input = crate::app::test_support::raw_input([1200.0, 800.0], None);
            restart_ctx
                .run_ui(input, |ui| restarted.render_sidebar(ui.ctx()))
                .discard_textures()
        };
        run_restarted(&mut restarted);
        let restarted_out = run_restarted(&mut restarted);
        let restarted_texts = crate::app::test_support::drawn_texts(&restarted_out);
        assert!(
            restarted_texts.iter().any(|t| t.text == "THREADS"),
            "restarted app opens directly in Threads view: {restarted_texts:?}"
        );
    }

    fn seeded_five_group_app() -> (tempfile::TempDir, crate::app::HorizonApp, horizon_core::PanelId) {
        let (temp, mut app) = crate::app::test_support::test_app();
        app.template_config.features.sidebar_view = SidebarView::Threads;
        let hz_dir = temp.path().join("horizon");
        let lc_dir = temp.path().join("localci");
        std::fs::create_dir_all(&hz_dir).expect("hz dir");
        std::fs::create_dir_all(&lc_dir).expect("lc dir");

        let ws_hz = app.board.create_workspace("horizon");
        app.board.workspace_mut(ws_hz).expect("ws").cwd = Some(hz_dir.clone());
        let ws_lc = app.board.create_workspace("localci");
        app.board.workspace_mut(ws_lc).expect("ws").cwd = Some(lc_dir);

        let p_needs = app
            .board
            .create_panel(
                live_agent_panel_options("Claude Code", PanelKind::Claude, [80.0, 80.0]),
                ws_hz,
            )
            .expect("needs panel");
        app.board.panel_mut(p_needs).expect("panel").terminal_title = "Fix panel resize jitter".to_string();
        let needs_local = app.board.panel(p_needs).expect("panel").local_id.clone();

        let p_review = app
            .board
            .create_panel(
                live_agent_panel_options("Codex", PanelKind::Codex, [2400.0, 900.0]),
                ws_lc,
            )
            .expect("review panel");
        app.board.panel_mut(p_review).expect("panel").terminal_title = "Add json plan output".to_string();
        let review_local = app.board.panel(p_review).expect("panel").local_id.clone();

        let p_work = app
            .board
            .create_panel(live_agent_panel_options("Pi", PanelKind::Pi, [80.0, 500.0]), ws_hz)
            .expect("work panel");
        app.board.panel_mut(p_work).expect("panel").terminal_title = "Minimap attention dots".to_string();
        let work_local = app.board.panel(p_work).expect("panel").local_id.clone();

        let p_idle = app
            .board
            .create_panel(
                live_agent_panel_options("Claude Code", PanelKind::Claude, [900.0, 500.0]),
                ws_lc,
            )
            .expect("idle panel");
        app.board.panel_mut(p_idle).expect("panel").terminal_title = "Explore tmux control mode".to_string();
        app.board.focus(p_needs);

        seed_five_group_attention(&mut app, &needs_local, &review_local, &work_local);
        let not_open_rows: Vec<PickupRow> = (0..5)
            .map(|idx| PickupRow {
                kind: PanelKind::Claude,
                session_id: format!("00000000-0000-0000-0000-00000000010{idx}"),
                title: format!("Closed task {idx}"),
                last_active: format!("{} days ago", idx + 2),
                state: PickupState::Ready,
            })
            .collect();
        app.session_pickup =
            crate::app::session_pickup::SessionPickup::with_list(PickupList::new(vec![PickupFolder {
                path: hz_dir,
                name: "horizon".to_string(),
                parent: "~/github".to_string(),
                exists: true,
                rows: not_open_rows,
            }]));
        (temp, app, p_review)
    }

    fn seed_five_group_attention(
        app: &mut crate::app::HorizonApp,
        needs_local: &str,
        review_local: &str,
        work_local: &str,
    ) {
        let now_ms = horizon_core::current_unix_millis();
        let needs_sid = "00000000-0000-0000-0000-000000000011";
        let review_sid = "00000000-0000-0000-0000-000000000012";
        let mut init_needs = TurnLedger::default();
        init_needs.session_id = needs_sid.to_string();
        init_needs.updated_at_millis = now_ms - 600_000;
        let mut blocked_ledger = init_needs.clone();
        blocked_ledger.apply(&hook_event(needs_sid, "UserPromptSubmit", None), now_ms - 300_000);
        blocked_ledger.apply(
            &hook_event(needs_sid, "PermissionRequest", Some("perm-1")),
            now_ms - 180_000,
        );

        let mut init_review = TurnLedger::default();
        init_review.session_id = review_sid.to_string();
        init_review.updated_at_millis = now_ms - 700_000;
        let mut done_ledger = init_review.clone();
        done_ledger.apply(&hook_event(review_sid, "UserPromptSubmit", None), now_ms - 500_000);
        done_ledger.apply(&hook_event(review_sid, "Stop", None), now_ms - 240_000);

        let attn = app.attention.board_mut_for_test();
        let _ = attn.observe_ledger(needs_local, &init_needs, now_ms - 600_000);
        let _ = attn.observe_ledger(needs_local, &blocked_ledger, now_ms - 180_000);
        let _ = attn.observe_ledger(review_local, &init_review, now_ms - 700_000);
        let _ = attn.observe_ledger(review_local, &done_ledger, now_ms - 240_000);
        let _ = attn.observe_working(work_local, true, false, now_ms - 120_000);
    }

    #[test]
    fn threads_view_renders_five_groups_transitions_live_focuses_on_click_and_caches_frames() {
        let (_temp, mut app, p_review) = seeded_five_group_app();
        let ctx = egui::Context::default();
        let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
            let mut input = crate::app::test_support::raw_input([1400.0, 1000.0], None);
            input.events = events;
            ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
        };

        run(&mut app, Vec::new());
        let output = run(&mut app, Vec::new());
        let rebuilds_initial = app.sidebar_chrome.threads.rebuild_count();
        assert_eq!(rebuilds_initial, 1, "initial render builds ThreadList once");

        for step in 0..10_u16 {
            let y = 120.0 + f32::from(step) * 18.0;
            run(&mut app, vec![egui::Event::PointerMoved(egui::pos2(90.0, y))]);
        }
        assert_eq!(
            app.sidebar_chrome.threads.rebuild_count(),
            rebuilds_initial,
            "pointer-move frames must not rebuild ThreadList"
        );

        let texts: Vec<String> = crate::app::test_support::drawn_texts(&output)
            .into_iter()
            .map(|d| d.text)
            .collect();
        for expected in [
            "THREADS",
            "7",
            "NEEDS YOU",
            "Permission",
            "READY FOR REVIEW",
            "WORKING",
            "IDLE",
            "NOT OPEN",
            "Closed task 0",
            "Closed task 2",
            "2 more in the last 14 days",
        ] {
            assert!(texts.iter().any(|t| t == expected), "missing {expected:?} in {texts:?}");
        }
        assert!(!texts.iter().any(|t| t == "Closed task 3"));

        let pan_before = app.canvas_view.pan_offset;
        let review_pos = find_drawn_center(&output, "Add json plan output");
        run(&mut app, click_events(review_pos));
        let after_click = run(&mut app, Vec::new());
        assert_eq!(app.board.focused, Some(p_review));
        assert_ne!(
            app.canvas_view.pan_offset, pan_before,
            "canvas panned to clicked thread"
        );
        let after_texts: Vec<String> = crate::app::test_support::drawn_texts(&after_click)
            .into_iter()
            .map(|d| d.text)
            .collect();
        assert!(
            !after_texts.iter().any(|t| t == "READY FOR REVIEW"),
            "looking at the Done thread moves it out of READY FOR REVIEW into IDLE: {after_texts:?}"
        );

        let more_pos = find_drawn_center(&after_click, "2 more in the last 14 days");
        run(&mut app, click_events(more_pos));
        let expanded_out = run(&mut app, Vec::new());
        let expanded_texts: Vec<String> = crate::app::test_support::drawn_texts(&expanded_out)
            .into_iter()
            .map(|d| d.text)
            .collect();
        assert!(expanded_texts.iter().any(|t| t == "Closed task 4"));

        crate::app::test_support::end_board_programs(&mut app);
    }

    #[test]
    fn clicking_resume_in_threads_view_opens_session_in_its_folders_workspace() {
        let (temp, mut app) = crate::app::test_support::test_app();
        app.template_config.features.sidebar_view = SidebarView::Threads;
        if let Some(preset) = app.presets.iter_mut().find(|preset| preset.kind == PanelKind::Claude) {
            preset.command = Some("true".to_string());
        }
        let repo_dir = temp.path().join("docs-site");
        std::fs::create_dir_all(&repo_dir).expect("docs-site dir");
        let session_id = "00000000-0000-0000-0000-000000000999";
        app.session_pickup =
            crate::app::session_pickup::SessionPickup::with_list(PickupList::new(vec![PickupFolder {
                path: repo_dir.clone(),
                name: "docs-site".to_string(),
                parent: "~/github".to_string(),
                exists: true,
                rows: vec![PickupRow {
                    kind: PanelKind::Claude,
                    session_id: session_id.to_string(),
                    title: "STE pass on install guide".to_string(),
                    last_active: "6 days ago".to_string(),
                    state: PickupState::Ready,
                }],
            }]));

        let ctx = egui::Context::default();
        let run = |app: &mut crate::app::HorizonApp, events: Vec<egui::Event>| {
            let mut input = crate::app::test_support::raw_input([1200.0, 800.0], None);
            input.events = events;
            ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
        };

        run(&mut app, Vec::new());
        let output = run(&mut app, Vec::new());
        let resume_pos = find_drawn_center(&output, "Resume");
        run(&mut app, click_events(resume_pos));

        assert_eq!(app.board.workspaces.len(), 1);
        let created_ws = &app.board.workspaces[0];
        assert_eq!(created_ws.name, "docs-site");
        assert_eq!(created_ws.cwd.as_deref(), Some(repo_dir.as_path()));
        assert_eq!(app.board.panels.len(), 1);
        assert_eq!(app.board.panels[0].kind, PanelKind::Claude);
        assert_eq!(app.board.panels[0].session_id(), Some(session_id));

        crate::app::test_support::end_board_programs(&mut app);
    }
}
