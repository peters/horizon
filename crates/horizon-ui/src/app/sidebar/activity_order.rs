//! Cached activity-based workspace ordering, the sidebar header order toggle,
//! and collapsible activity group headers for the Workspaces view.
//!
//! `WorkspaceOrderCache` re-sorts only when the sort order, attention state,
//! pickup state, or board/panel activity timestamps change, and refreshes
//! relative-time strings at most once per minute. Idle and pointer-move frames
//! read cached group buckets and pre-formatted age labels with zero sorting or
//! string formatting.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

use egui::{
    Color32, Context, CursorIcon, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, pos2,
};
use horizon_core::{
    Attention, SidebarWorkspaceOrder, WorkspaceActivityBucket, WorkspaceActivityGroup, WorkspaceActivityInput,
    WorkspaceId, folder_activity_by_workspace, format_workspace_relative_time, group_workspaces_by_activity,
    panel_last_activity_millis, workspace_folders_from_board,
};

use crate::app::HorizonApp;
use crate::theme;

use super::caption::Counts;
use super::{state_marks, text};

const ORDER_ROW_HEIGHT: f32 = 22.0;
const ORDER_LEFT_INSET: f32 = 16.0;
const ORDER_RIGHT_INSET: f32 = 12.0;
const ORDER_LABEL_SIZE: f32 = 10.5;
const ORDER_VALUE_SIZE: f32 = 11.0;
const ORDER_PILL_PAD_X: f32 = 7.0;
const ORDER_PILL_HEIGHT: f32 = 19.0;
const ORDER_PILL_RADIUS: u8 = 6;
const ORDER_HOVER_ALPHA: u8 = 128;

pub(super) const GROUP_FIRST_GAP: f32 = 2.0;
pub(super) const GROUP_GAP: f32 = 10.0;
const GROUP_HEADER_HEIGHT: f32 = 20.0;
pub(super) const GROUP_ROW_GAP: f32 = 2.0;
const GROUP_LEFT_INSET: f32 = 16.0;
const GROUP_MARK_GAP: f32 = 6.0;
const GROUP_COUNT_GAP: f32 = 8.0;
const GROUP_FONT: f32 = 10.0;
const GROUP_LETTER_SPACING: f32 = 1.1;
const GROUP_RIGHT_INSET: f32 = 8.0;
const CHEVRON_SIDE: f32 = 18.0;
const CHEVRON_HALF: f32 = 2.5;

const MINUTE_MILLIS: i64 = 60_000;
const MIN_WAKE_MS: u64 = 1_000;
const MAX_WAKE_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WorkspaceOrderCacheKey {
    order: SidebarWorkspaceOrder,
    attention_version: u64,
    sync_attention_version: u64,
    machine_watch_version: u64,
    pickup_version: u64,
    board_fingerprint: u64,
}

#[derive(Default)]
struct WorkspaceOrderCache {
    key: Option<WorkspaceOrderCacheKey>,
    minute_bucket: i64,
    groups: Vec<WorkspaceActivityBucket>,
    age_labels: HashMap<WorkspaceId, String>,
    has_timestamped_activity: bool,
    rebuilds: u64,
}

impl WorkspaceOrderCache {
    fn is_fresh(&self, key: WorkspaceOrderCacheKey, minute_bucket: i64) -> bool {
        self.key == Some(key) && self.minute_bucket == minute_bucket
    }
}

/// Cached activity sort order and UI-local `Older` fold state owned by
/// [`super::SidebarChrome`].
#[derive(Default)]
pub(in crate::app) struct WorkspaceOrderState {
    cache: WorkspaceOrderCache,
    /// `Older` (8+ days inactive) starts folded by default.
    pub(super) older_expanded: bool,
}

impl WorkspaceOrderState {
    pub(super) fn groups(&self) -> &[WorkspaceActivityBucket] {
        &self.cache.groups
    }

    pub(super) fn age_label(&self, workspace_id: WorkspaceId) -> &str {
        self.cache.age_labels.get(&workspace_id).map_or("", String::as_str)
    }

    pub(super) const fn toggle_older(&mut self) {
        self.older_expanded = !self.older_expanded;
    }

    #[cfg(test)]
    pub(in crate::app) const fn rebuild_count(&self) -> u64 {
        self.cache.rebuilds
    }
}

impl HorizonApp {
    /// Updates the sidebar workspace sort order and persists the choice off the
    /// UI thread in `settings.sqlite`.
    pub(in crate::app) fn set_sidebar_workspace_order(&mut self, ctx: &Context, order: SidebarWorkspaceOrder) {
        if self.template_config.features.sidebar_workspace_order == order {
            return;
        }
        if !self.persist_config_change("features.sidebar_workspace_order", |config| {
            config.features.sidebar_workspace_order = order;
        }) {
            self.template_config.features.sidebar_workspace_order = order;
        }
        ctx.request_repaint();
    }

    /// Rebuilds the cached workspace activity groups and relative-time labels
    /// only when the stable cache key or the current minute bucket changes.
    pub(in crate::app) fn refresh_workspace_order_at(&mut self, ctx: &Context, now_millis: i64) {
        let key = self.workspace_order_cache_key();
        let minute_bucket = now_millis.div_euclid(MINUTE_MILLIS);
        if !self.sidebar_chrome.order.cache.is_fresh(key, minute_bucket) {
            let folder_activity = if key.order == SidebarWorkspaceOrder::ByLastActivity {
                let workspace_folders =
                    workspace_folders_from_board(&self.board, self.session_pickup.resolved_workspaces());
                folder_activity_by_workspace(
                    self.session_pickup.list(),
                    self.attention.external_claude_sessions(),
                    &workspace_folders,
                )
            } else {
                HashMap::new()
            };

            let mut inputs = Vec::new();
            let mut age_labels = HashMap::new();
            let mut has_timestamped_activity = false;

            for (board_index, workspace) in self.board.workspaces.iter().enumerate() {
                if !self.is_workspace_visible_in_board_mode(workspace.id) {
                    continue;
                }
                let row = self.sidebar_row(workspace.id);
                let folder_ts = folder_activity.get(&workspace.id).copied().unwrap_or(0);
                // The row cache refreshes about once a second, but the cache key reads the panels
                // of the board. Read the same panels here, or a rebuild can store a time that is
                // older than its key and stay wrong until the next minute.
                let live_panel_ts = workspace
                    .panels
                    .iter()
                    .filter_map(|panel_id| self.board.panel(*panel_id))
                    .map(|panel| panel_last_activity_millis(panel, 0))
                    .max()
                    .unwrap_or(0);
                let last_activity_millis = row.last_activity_millis.max(folder_ts).max(live_panel_ts);
                if last_activity_millis > 0 {
                    has_timestamped_activity = true;
                    let label = format_workspace_relative_time(now_millis, last_activity_millis);
                    if !label.is_empty() {
                        age_labels.insert(workspace.id, label);
                    }
                }
                if key.order == SidebarWorkspaceOrder::ByLastActivity {
                    inputs.push(WorkspaceActivityInput {
                        workspace_id: workspace.id,
                        board_index,
                        needs_you_count: row.waiting.needs_you,
                        oldest_needs_you_since_millis: row.oldest_needs_you_since_millis,
                        last_activity_millis,
                    });
                }
            }

            let groups = if key.order == SidebarWorkspaceOrder::ByLastActivity {
                group_workspaces_by_activity(&inputs, now_millis)
            } else {
                Vec::new()
            };

            let cache = &mut self.sidebar_chrome.order.cache;
            cache.key = Some(key);
            cache.minute_bucket = minute_bucket;
            cache.groups = groups;
            cache.age_labels = age_labels;
            cache.has_timestamped_activity = has_timestamped_activity;
            cache.rebuilds = cache.rebuilds.wrapping_add(1);
        }

        if self.sidebar_chrome.order.cache.has_timestamped_activity {
            let next_minute = minute_bucket.saturating_add(1).saturating_mul(MINUTE_MILLIS);
            let remaining = next_minute.saturating_sub(now_millis).max(0);
            let clamped = u64::try_from(remaining)
                .unwrap_or(MAX_WAKE_MS)
                .clamp(MIN_WAKE_MS, MAX_WAKE_MS);
            ctx.request_repaint_after(Duration::from_millis(clamped));
        }
    }

    fn workspace_order_cache_key(&self) -> WorkspaceOrderCacheKey {
        let mut hasher = DefaultHasher::new();
        for workspace in &self.board.workspaces {
            if !self.is_workspace_visible_in_board_mode(workspace.id) {
                continue;
            }
            workspace.id.hash(&mut hasher);
            workspace.local_id.hash(&mut hasher);
            workspace.cwd.hash(&mut hasher);
            workspace.panels.len().hash(&mut hasher);
            for panel_id in &workspace.panels {
                panel_id.hash(&mut hasher);
                if let Some(panel) = self.board.panel(*panel_id) {
                    panel.child_exited().hash(&mut hasher);
                    panel.launched_at_millis.hash(&mut hasher);
                    panel.last_output_at_millis().hash(&mut hasher);
                }
            }
        }
        WorkspaceOrderCacheKey {
            order: self.template_config.features.sidebar_workspace_order,
            attention_version: self.attention.version(),
            sync_attention_version: self.sync.remote_attention_version(),
            machine_watch_version: self.machine_watch_version(),
            pickup_version: self.session_pickup.version(),
            board_fingerprint: hasher.finish(),
        }
    }
}

/// Label displayed for `order` in the sidebar header toggle.
pub(super) const fn order_label(order: SidebarWorkspaceOrder) -> &'static str {
    match order {
        SidebarWorkspaceOrder::ByLastActivity => "By last activity",
        SidebarWorkspaceOrder::Manual => "Manual",
    }
}

/// Renders the compact sort-order control beneath the `WORKSPACES` caption.
/// Clicking toggles between `By last activity` and `Manual`.
pub(super) fn render_order_control(ui: &mut egui::Ui, current: SidebarWorkspaceOrder) -> Option<SidebarWorkspaceOrder> {
    let row = ui.allocate_space(Vec2::new(ui.available_width(), ORDER_ROW_HEIGHT)).1;
    let next = match current {
        SidebarWorkspaceOrder::ByLastActivity => SidebarWorkspaceOrder::Manual,
        SidebarWorkspaceOrder::Manual => SidebarWorkspaceOrder::ByLastActivity,
    };
    let value_text = order_label(current);
    let value_galley = text::line(ui, value_text, ORDER_VALUE_SIZE, text::MEDIUM, theme::FG_SOFT(), 140.0);
    let pill_width =
        (value_galley.size().x + ORDER_PILL_PAD_X * 2.0).min(row.width() - ORDER_LEFT_INSET - ORDER_RIGHT_INSET);
    let pill_rect = Rect::from_min_size(
        pos2(
            row.max.x - ORDER_RIGHT_INSET - pill_width,
            row.center().y - ORDER_PILL_HEIGHT * 0.5,
        ),
        Vec2::new(pill_width, ORDER_PILL_HEIGHT),
    );

    let response = ui.interact(
        pill_rect,
        ui.make_persistent_id("sidebar_workspace_order_toggle"),
        Sense::click(),
    );
    let spoken = format!("Sort workspaces: {value_text}");
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, spoken.clone()));

    let hovered = response.hovered();
    let focused = response.has_focus();
    let painter = ui.painter();

    let left_limit = (pill_rect.min.x - ORDER_LEFT_INSET - 6.0).max(1.0);
    let label_galley = text::line(
        ui,
        "Order",
        ORDER_LABEL_SIZE,
        text::REGULAR,
        theme::FG_DIM(),
        left_limit,
    );
    painter.galley(
        pos2(
            row.min.x + ORDER_LEFT_INSET,
            row.center().y - label_galley.size().y * 0.5,
        ),
        label_galley,
        theme::FG_DIM(),
    );

    if hovered || focused {
        painter.rect_filled(
            pill_rect,
            ORDER_PILL_RADIUS,
            theme::alpha(theme::PANEL_BG_ALT(), ORDER_HOVER_ALPHA),
        );
        let stroke_color = if focused {
            theme::ACCENT()
        } else {
            theme::BORDER_SUBTLE()
        };
        painter.rect_stroke(
            pill_rect,
            ORDER_PILL_RADIUS,
            Stroke::new(1.0_f32, stroke_color),
            StrokeKind::Inside,
        );
    }

    let value_color = if hovered || focused {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    let value_galley = if hovered || focused {
        text::line(ui, value_text, ORDER_VALUE_SIZE, text::MEDIUM, value_color, 140.0)
    } else {
        value_galley
    };
    painter.galley(
        pos2(
            pill_rect.center().x - value_galley.size().x * 0.5,
            pill_rect.center().y - value_galley.size().y * 0.5,
        ),
        value_galley,
        value_color,
    );

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hover_tip = format!("Switch to {}", order_label(next));
    let response = response.on_hover_text(hover_tip);
    response.clicked().then_some(next)
}

/// Renders one activity group header row; returns `true` when `OLDER` was
/// clicked to toggle its fold state.
pub(super) fn render_group_header(
    ui: &mut egui::Ui,
    group: WorkspaceActivityGroup,
    count: usize,
    older_expanded: bool,
    counts: &mut Counts,
) -> bool {
    let row = ui
        .allocate_space(Vec2::new(ui.available_width(), GROUP_HEADER_HEIGHT))
        .1;
    let collapsible = group.is_folded_by_default();
    let response = collapsible.then(|| {
        let resp = ui.interact(
            row,
            ui.make_persistent_id("sidebar_workspaces_older_header"),
            Sense::click(),
        );
        let words = if older_expanded {
            "Hide older workspaces"
        } else {
            "Show older workspaces"
        };
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, words));
        resp
    });

    if ui.is_rect_visible(row) {
        let hovered = response.as_ref().is_some_and(Response::hovered);
        let focused = response.as_ref().is_some_and(Response::has_focus);
        let label_color = if hovered || focused {
            theme::FG_SOFT()
        } else {
            theme::FG_DIM()
        };
        let painter = ui.painter();
        if focused {
            painter.rect_stroke(
                row.shrink2(Vec2::new(8.0, 0.0)),
                5,
                Stroke::new(1.0_f32, theme::ACCENT()),
                StrokeKind::Inside,
            );
        }

        let mut name_left = row.min.x + GROUP_LEFT_INSET;
        if group == WorkspaceActivityGroup::NeedsYou {
            let mark_center = pos2(name_left + state_marks::WORKSPACE_MARK_BOX * 0.5, row.center().y);
            state_marks::paint_mark(ui, mark_center, state_marks::WORKSPACE_MARK_BOX, Attention::NeedsYou);
            name_left += state_marks::WORKSPACE_MARK_BOX + GROUP_MARK_GAP;
        }

        let right_pad = if collapsible { CHEVRON_SIDE + 24.0 } else { 24.0 };
        let max_name_width = (row.max.x - GROUP_RIGHT_INSET - name_left - right_pad).max(1.0);
        let name_galley = text::spaced(
            ui,
            group.caption(),
            GROUP_FONT,
            text::SEMIBOLD,
            label_color,
            GROUP_LETTER_SPACING,
            max_name_width,
        );
        let name_pos = pos2(name_left, row.center().y - name_galley.size().y * 0.5);
        let name_right = name_pos.x + name_galley.size().x;
        painter.galley(name_pos, name_galley, label_color);

        let count_str = counts.text(group.caption(), count);
        let count_galley = text::mono(ui, count_str, GROUP_FONT, label_color);
        painter.galley(
            pos2(
                name_right + GROUP_COUNT_GAP,
                row.center().y - count_galley.size().y * 0.5,
            ),
            count_galley,
            label_color,
        );

        if collapsible {
            let chevron_color = if hovered || focused {
                theme::FG()
            } else {
                theme::FG_DIM()
            };
            let chevron_center = pos2(row.max.x - 14.0 - CHEVRON_SIDE * 0.5, row.center().y);
            paint_chevron(painter, chevron_center, older_expanded, chevron_color);
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
    }

    response.is_some_and(|resp| resp.clicked())
}

fn paint_chevron(painter: &Painter, center: Pos2, open: bool, color: Color32) {
    let stroke = Stroke::new(1.5_f32, color);
    if open {
        painter.line_segment(
            [
                pos2(center.x - CHEVRON_HALF, center.y - 1.2),
                pos2(center.x, center.y + 1.8),
            ],
            stroke,
        );
        painter.line_segment(
            [
                pos2(center.x, center.y + 1.8),
                pos2(center.x + CHEVRON_HALF, center.y - 1.2),
            ],
            stroke,
        );
    } else {
        painter.line_segment(
            [
                pos2(center.x - 1.5, center.y - CHEVRON_HALF),
                pos2(center.x + 1.5, center.y),
            ],
            stroke,
        );
        painter.line_segment(
            [
                pos2(center.x + 1.5, center.y),
                pos2(center.x - 1.5, center.y + CHEVRON_HALF),
            ],
            stroke,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use egui::epaint::Shape;
    use horizon_core::{
        Config, PanelKind, PanelOptions, RuntimeState, SidebarWorkspaceOrder, StartupDecision, WorkspaceActivityGroup,
        config_store::ConfigStore, current_unix_millis,
    };

    use crate::app::HorizonApp;
    use crate::app::test_support::{raw_input, test_app, test_app_with_config_and_startup};
    use crate::test_egui::DiscardTextures;

    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;

    fn run_sidebar(ctx: &egui::Context, app: &mut HorizonApp, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut input = raw_input([1200.0, 900.0], None);
        input.events = events;
        ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures()
    }

    fn drawn_texts(output: &egui::FullOutput) -> Vec<(String, f32)> {
        let mut out = Vec::new();
        for clipped in &output.shapes {
            if let Shape::Text(text) = &clipped.shape {
                out.push((text.galley.job.text.clone(), text.pos.y));
            }
        }
        out
    }

    fn click_label(ctx: &egui::Context, app: &mut HorizonApp, output: &egui::FullOutput, needle: &str) {
        let pos = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.job.text == needle => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            })
            .unwrap_or_else(|| panic!("label `{needle}` not found in painted output"));
        let events = vec![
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
        ];
        run_sidebar(ctx, app, events);
    }

    fn wait_for_settings_save(app: &HorizonApp) {
        let store_path = ConfigStore::resolve(&app.config_path).path().to_path_buf();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if store_path.is_file() {
                std::thread::sleep(Duration::from_millis(50));
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn add_panel_at(app: &mut HorizonApp, ws: horizon_core::WorkspaceId, name: &str, launched_at_millis: i64) {
        let opts = PanelOptions {
            name: Some(name.to_owned()),
            kind: PanelKind::Device,
            command: Some("127.0.0.1:5900".to_owned()),
            ..PanelOptions::default()
        };
        let panel_id = app.board.create_panel(opts, ws).expect("panel");
        let panel = app.board.panel_mut(panel_id).expect("panel");
        panel.kind = PanelKind::Shell;
        panel.launched_at_millis = launched_at_millis;
    }

    #[test]
    fn workspaces_render_in_activity_groups_with_older_folded_by_default_and_toggleable() {
        let (_temp, mut app) = test_app();
        app.template_config.features.sidebar_accordion = true;
        let now = current_unix_millis();

        let ws_older = app.board.create_workspace("legacy-sync");
        add_panel_at(&mut app, ws_older, "old-panel", now - 9 * DAY);

        let ws_week = app.board.create_workspace("infra-tools");
        add_panel_at(&mut app, ws_week, "week-panel", now - 3 * DAY);

        let ws_today = app.board.create_workspace("auth-service");
        add_panel_at(&mut app, ws_today, "today-panel", now - 2 * HOUR);

        let ws_active = app.board.create_workspace("web-app");
        add_panel_at(&mut app, ws_active, "active-panel", now - 5 * MINUTE);

        app.board.active_workspace = Some(ws_active);

        let ctx = egui::Context::default();
        run_sidebar(&ctx, &mut app, Vec::new());
        let output = run_sidebar(&ctx, &mut app, Vec::new());
        let texts = drawn_texts(&output);
        let y_of = |needle: &str| texts.iter().find(|(t, _)| t == needle).map(|(_, y)| *y);

        assert!(y_of("By last activity").is_some(), "texts: {texts:?}");
        let y_active_hdr = y_of("ACTIVE NOW").expect("ACTIVE NOW header");
        let y_active_ws = y_of("web-app").expect("web-app row");
        let y_today_hdr = y_of("EARLIER TODAY").expect("EARLIER TODAY header");
        let y_today_ws = y_of("auth-service").expect("auth-service row");
        let y_week_hdr = y_of("THIS WEEK").expect("THIS WEEK header");
        let y_week_ws = y_of("infra-tools").expect("infra-tools row");
        let y_older_hdr = y_of("OLDER").expect("OLDER header");
        assert!(
            y_active_hdr < y_active_ws
                && y_active_ws < y_today_hdr
                && y_today_hdr < y_today_ws
                && y_today_ws < y_week_hdr
                && y_week_hdr < y_week_ws
                && y_week_ws < y_older_hdr,
            "unexpected group vertical order: {texts:?}"
        );
        assert!(
            y_of("legacy-sync").is_none(),
            "Older workspace must be hidden while folded by default"
        );
        assert!(y_of("5m").is_some() && y_of("2h").is_some() && y_of("3d").is_some());

        // Click OLDER header to expand it.
        click_label(&ctx, &mut app, &output, "OLDER");
        let expanded = run_sidebar(&ctx, &mut app, Vec::new());
        let expanded_texts = drawn_texts(&expanded);
        assert!(
            expanded_texts.iter().any(|(t, _)| t == "legacy-sync"),
            "Older workspace must show after clicking OLDER header: {expanded_texts:?}"
        );

        // Click OLDER header again to fold it back.
        click_label(&ctx, &mut app, &expanded, "OLDER");
        let folded_again = run_sidebar(&ctx, &mut app, Vec::new());
        assert!(
            !drawn_texts(&folded_again).iter().any(|(t, _)| t == "legacy-sync"),
            "Older workspace must hide again after second click"
        );
    }

    #[test]
    fn order_toggle_switches_to_manual_preserves_board_order_and_persists_in_settings_store() {
        let (_temp, mut app) = test_app();
        app.template_config.features.sidebar_accordion = true;
        let now = current_unix_millis();

        // Board order: First (old), Second (newest).
        let ws_first = app.board.create_workspace("First");
        add_panel_at(&mut app, ws_first, "p1", now - 3 * HOUR);
        let ws_second = app.board.create_workspace("Second");
        add_panel_at(&mut app, ws_second, "p2", now - 2 * MINUTE);
        app.board.active_workspace = Some(ws_second);

        let ctx = egui::Context::default();
        run_sidebar(&ctx, &mut app, Vec::new());
        let by_activity = run_sidebar(&ctx, &mut app, Vec::new());
        let texts = drawn_texts(&by_activity);
        let y = |needle: &str| texts.iter().find(|(t, _)| t == needle).map(|(_, y)| *y).expect(needle);
        assert!(y("Second") < y("First"), "By last activity puts newest first");

        // Toggle to Manual.
        click_label(&ctx, &mut app, &by_activity, "By last activity");
        assert_eq!(
            app.template_config.features.sidebar_workspace_order,
            SidebarWorkspaceOrder::Manual
        );
        wait_for_settings_save(&app);

        let manual = run_sidebar(&ctx, &mut app, Vec::new());
        let manual_texts = drawn_texts(&manual);
        let ym = |needle: &str| {
            manual_texts
                .iter()
                .find(|(t, _)| t == needle)
                .map(|(_, y)| *y)
                .expect(needle)
        };
        assert!(ym("First") < ym("Second"), "Manual keeps exact board order");
        assert!(!manual_texts.iter().any(|(t, _)| t == "ACTIVE NOW"));
        assert!(manual_texts.iter().any(|(t, _)| t == "Manual"));

        // Verify persistence in settings.sqlite and restore on restart.
        let saved = Config::load(Some(&app.config_path)).expect("load persisted config");
        assert_eq!(saved.features.sidebar_workspace_order, SidebarWorkspaceOrder::Manual);
        assert!(ConfigStore::resolve(&app.config_path).path().is_file());

        let startup = StartupDecision::Ephemeral {
            runtime_state: Box::new(RuntimeState::default()),
        };
        let (_rt, r_ctx, mut restarted) = test_app_with_config_and_startup(&saved, startup);
        run_sidebar(&r_ctx, &mut restarted, Vec::new());
        let restarted_texts = drawn_texts(&run_sidebar(&r_ctx, &mut restarted, Vec::new()));
        assert!(
            restarted_texts.iter().any(|(t, _)| t == "Manual"),
            "restarted app should restore Manual order: {restarted_texts:?}"
        );
    }

    #[test]
    fn workspace_order_cache_avoids_resorting_within_same_minute_and_updates_on_change() {
        let (_temp, mut app) = test_app();
        let base_now = 1_800_000_000_000_i64; // Exact minute boundary.
        let ws_a = app.board.create_workspace("Alpha");
        let ws_b = app.board.create_workspace("Beta");
        add_panel_at(&mut app, ws_a, "pa", base_now - 3 * HOUR);
        add_panel_at(&mut app, ws_b, "pb", base_now - 5 * MINUTE);

        let ctx = egui::Context::default();
        app.refresh_sidebar_rows(Instant::now());
        app.refresh_workspace_order_at(&ctx, base_now);
        assert_eq!(app.sidebar_chrome.order.rebuild_count(), 1);
        assert_eq!(app.sidebar_chrome.order.groups().len(), 2);
        assert_eq!(
            app.sidebar_chrome.order.groups()[0].group,
            WorkspaceActivityGroup::ActiveNow
        );
        assert_eq!(app.sidebar_chrome.order.age_label(ws_b), "5m");

        // Repeated calls within the same minute must not rebuild or re-sort.
        app.refresh_workspace_order_at(&ctx, base_now + 10_000);
        app.refresh_workspace_order_at(&ctx, base_now + 59_000);
        assert_eq!(app.sidebar_chrome.order.rebuild_count(), 1);

        // Advancing into the next minute refreshes the relative-time text once.
        app.refresh_workspace_order_at(&ctx, base_now + MINUTE);
        assert_eq!(app.sidebar_chrome.order.rebuild_count(), 2);
        assert_eq!(app.sidebar_chrome.order.age_label(ws_b), "6m");

        // Changing a panel's activity timestamp invalidates the cache immediately.
        let panel_a = app.board.workspace(ws_a).expect("ws_a").panels[0];
        app.board.panel_mut(panel_a).expect("pa").launched_at_millis = base_now + MINUTE - 1_000;
        app.sidebar_list = super::super::ListCache::default();
        app.refresh_sidebar_rows(Instant::now());
        app.refresh_workspace_order_at(&ctx, base_now + MINUTE + 500);
        assert_eq!(app.sidebar_chrome.order.rebuild_count(), 3);
        assert_eq!(app.sidebar_chrome.order.groups().len(), 1);
        assert_eq!(app.sidebar_chrome.order.groups()[0].workspaces, vec![ws_a, ws_b]);

        // Beta gets a fresh label even with a stale row cache. Both fresh rows keep board order.
        let panel_b = app.board.workspace(ws_b).expect("ws_b").panels[0];
        app.board.panel_mut(panel_b).expect("pb").launched_at_millis = base_now + MINUTE + 500;
        app.refresh_workspace_order_at(&ctx, base_now + MINUTE + 600);
        assert_eq!(app.sidebar_chrome.order.rebuild_count(), 4);
        assert_eq!(app.sidebar_chrome.order.groups()[0].workspaces, vec![ws_a, ws_b]);
        assert_eq!(app.sidebar_chrome.order.age_label(ws_b), "<1m");

        app.refresh_workspace_order_at(&ctx, base_now + 2 * MINUTE);
        assert_eq!(app.sidebar_chrome.order.age_label(ws_a), "1m");
        assert_eq!(app.sidebar_chrome.order.age_label(ws_b), "<1m");
        assert_eq!(app.sidebar_chrome.order.groups()[0].workspaces, vec![ws_b, ws_a]);
    }
}
