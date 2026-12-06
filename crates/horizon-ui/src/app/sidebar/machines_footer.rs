//! Pinned bottom **`MACHINES`** footer of the sidebar: height reservation with
//! a 40 % cap, cached header totals (`MACHINES · N` and hourly/today cost),
//! fold chevron, idle-machine detection, and internal scroll area.

use std::collections::BTreeSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, pos2};
use horizon_core::machine_watch::{MachineWatchLink, MachineWatchState, WatchedAgentState};
use horizon_core::machines_file::{
    MachineCostInput, MachinesCostSummary, format_idle_millis, local_midnight_millis, local_utc_offset_seconds,
    summarize_machines_cost,
};
use horizon_core::sync::SyncMachineSummary;

use crate::theme;

use super::super::HorizonApp;
use super::machines::{MachineSidebarRow, ROW_HEIGHT, remote_machine_watch_state, render_sidebar_machine_row};
use super::{SidebarActions, caption, fold, machine_sessions, text};

pub(super) const RULE_HEIGHT: f32 = 1.0;
pub(super) const HEADER_HEIGHT_SINGLE_LINE: f32 = 28.0;
pub(super) const HEADER_HEIGHT_TWO_LINE: f32 = 42.0;
pub(super) const BODY_TOP_GAP: f32 = 2.0;
pub(super) const BODY_BOTTOM_PAD: f32 = 6.0;
pub(super) const MACHINE_ROW_GAP: f32 = 2.0;
pub(super) const MAX_HEIGHT_FRACTION: f32 = 0.40;

const HEADER_LEFT_INSET: f32 = 12.0;
const HEADER_RIGHT_INSET: f32 = 6.0;
const HEADER_CAPTION_SIZE: f32 = 10.0;
const HEADER_CAPTION_SPACING: f32 = 1.0;
const HEADER_COST_SIZE: f32 = 10.0;
const HEADER_COUNT_GAP: f32 = 5.0;
const HEADER_LINE_HEIGHT: f32 = 20.0;
const HEADER_TOP_PAD: f32 = 4.0;
const COST_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const SHOW_MACHINES: &str = "Show machines";
const HIDE_MACHINES: &str = "Hide machines";

/// Cached header text for the pinned `MACHINES` footer, rebuilt only when the
/// machine set changes or on the 30 s uptime tick.
#[derive(Default)]
pub(in crate::app) struct MachinesFooterState {
    cached_count: usize,
    count_label: String,
    cost_label: Option<String>,
    cost_has_today: bool,
    cost_fingerprint: u64,
    cost_computed_at: Option<Instant>,
    utc_offset_seconds: i32,
}

impl MachinesFooterState {
    fn refresh(&mut self, rows: &[MachineSidebarRow], now_millis: i64, now_instant: Instant) {
        if self.cached_count != rows.len() || self.count_label.is_empty() {
            self.cached_count = rows.len();
            self.count_label = format!("\u{00b7} {}", rows.len());
        }
        let fingerprint = pricing_fingerprint(rows);
        let expired = self
            .cost_computed_at
            .is_none_or(|computed| now_instant.saturating_duration_since(computed) >= COST_REFRESH_INTERVAL);
        if expired || self.cost_fingerprint != fingerprint {
            self.utc_offset_seconds = local_utc_offset_seconds(now_millis);
            let midnight = local_midnight_millis(now_millis, self.utc_offset_seconds);
            let inputs: Vec<MachineCostInput<'_>> = rows
                .iter()
                .map(|row| MachineCostInput {
                    price_per_hour: row.price_per_hour.as_deref(),
                    started_at_millis: row.started_at_millis,
                })
                .collect();
            let summary = summarize_machines_cost(&inputs, now_millis, midnight);
            self.cost_has_today = summary.as_ref().is_some_and(MachinesCostSummary::has_today_cost);
            self.cost_label = summary.map(|s| s.format_label());
            self.cost_fingerprint = fingerprint;
            self.cost_computed_at = Some(now_instant);
        }
    }

    fn header_height(&self) -> f32 {
        if self.cost_has_today {
            HEADER_HEIGHT_TWO_LINE
        } else {
            HEADER_HEIGHT_SINGLE_LINE
        }
    }
}

/// Computed vertical budget for the pinned `MACHINES` footer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FooterLayout {
    pub(super) reserved_height: f32,
    pub(super) header_height: f32,
    pub(super) body_height: f32,
    pub(super) scrolls: bool,
}

/// Prepared snapshot for rendering the pinned `MACHINES` footer after the
/// workspace/threads scroll area.
pub(super) struct PreparedMachinesFooter {
    rows: Vec<MachineSidebarRow>,
    watch_snapshot: Arc<horizon_core::machine_watch::MachineWatchSnapshot>,
    remote_machines: Vec<SyncMachineSummary>,
    open_by_machine: Vec<BTreeSet<String>>,
    layout: FooterLayout,
    folded: bool,
}

impl PreparedMachinesFooter {
    pub(super) const fn reserved_height(&self) -> f32 {
        self.layout.reserved_height
    }
}

/// Input for deciding whether a machine row shows an idle marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MachineIdleInput<'a> {
    pub(super) is_rented: bool,
    pub(super) is_connected: bool,
    pub(super) is_remote_synced: bool,
    pub(super) watch_state: Option<&'a MachineWatchState>,
    pub(super) latest_activity_millis: Option<i64>,
    pub(super) started_at_millis: Option<i64>,
}

/// Compute the idle badge text (for example `"Idle 3 h"`) for a rented,
/// connected machine with no session in `Working` or `NeedsYou`.
///
/// Synced remote machines return `None` until M1 publishes machine start and
/// activity timestamps over Sync.
#[must_use]
pub(super) fn machine_idle_label(input: MachineIdleInput<'_>, now_millis: i64) -> Option<String> {
    if !input.is_rented || !input.is_connected {
        return None;
    }
    if input.is_remote_synced && input.latest_activity_millis.is_none() && input.started_at_millis.is_none() {
        return None;
    }
    let has_active_session = input.watch_state.is_some_and(|state| {
        state.sessions.iter().any(|session| {
            session
                .agent
                .as_ref()
                .is_some_and(|agent| matches!(agent.state, WatchedAgentState::Working | WatchedAgentState::NeedsYou))
        })
    });
    if has_active_session {
        return None;
    }
    match input.latest_activity_millis.or(input.started_at_millis) {
        Some(since_millis) => {
            let elapsed_ms = now_millis.saturating_sub(since_millis).max(0);
            Some(format_idle_millis(elapsed_ms))
        }
        None => Some("Idle".to_owned()),
    }
}

/// Vertical height of the watched `tmux` session or status sub-rows beneath one
/// machine row.
#[must_use]
pub(super) fn session_rows_height(watch_state: Option<&MachineWatchState>) -> f32 {
    let Some(state) = watch_state else {
        return 0.0;
    };
    match state.link {
        MachineWatchLink::Connected => {
            if state.sessions.is_empty() {
                machine_sessions::STATUS_ROW_HEIGHT
            } else {
                f32::from(u16::try_from(state.sessions.len()).unwrap_or(u16::MAX))
                    * machine_sessions::SESSION_ROW_HEIGHT
            }
        }
        other => {
            if other.status_label().is_some() {
                machine_sessions::STATUS_ROW_HEIGHT
            } else {
                0.0
            }
        }
    }
}

/// Reserve the vertical height of the pinned `MACHINES` footer, capped at 40 %
/// of `sidebar_height` (and never exceeding `available_height`).
#[must_use]
pub(super) fn footer_layout(
    sidebar_height: f32,
    available_height: f32,
    content_height: f32,
    header_height: f32,
    folded: bool,
) -> FooterLayout {
    let available = available_height.max(0.0);
    let min_header = RULE_HEIGHT + header_height;
    if folded {
        let reserved = min_header.min(available);
        return FooterLayout {
            reserved_height: reserved,
            header_height,
            body_height: 0.0,
            scrolls: false,
        };
    }
    let unclamped = min_header + BODY_TOP_GAP + content_height + BODY_BOTTOM_PAD;
    let cap = (sidebar_height * MAX_HEIGHT_FRACTION).max(min_header);
    let reserved = unclamped.min(cap).min(available);
    let body_height = (reserved - min_header - BODY_TOP_GAP).max(0.0);
    let scrolls = unclamped > reserved + 0.5;
    FooterLayout {
        reserved_height: reserved,
        header_height,
        body_height,
        scrolls,
    }
}

fn pricing_fingerprint(rows: &[MachineSidebarRow]) -> u64 {
    let mut hasher = DefaultHasher::new();
    rows.len().hash(&mut hasher);
    for row in rows {
        row.name.hash(&mut hasher);
        row.remote_node.hash(&mut hasher);
        row.price_per_hour.hash(&mut hasher);
        row.started_at_millis.hash(&mut hasher);
    }
    hasher.finish()
}

impl HorizonApp {
    /// Collect machine rows, refresh cached header totals, and compute the
    /// reserved height before the sidebar's main scroll area renders.
    pub(super) fn prepare_sidebar_machines_footer(
        &mut self,
        sidebar_height: f32,
        available_height: f32,
    ) -> Option<PreparedMachinesFooter> {
        let now_millis = horizon_core::machines_file::current_unix_millis();
        let rows = self.sidebar_machine_rows_at(now_millis);
        if rows.is_empty() {
            return None;
        }
        self.sidebar_chrome.machines.refresh(&rows, now_millis, Instant::now());

        let watch_snapshot = Arc::clone(&self.machine_watch.snapshot);
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        let remote_machines = self.sync.remote_machines(&local_nid);
        let open_by_machine: Vec<BTreeSet<String>> = rows
            .iter()
            .map(|row| {
                if row.remote_node.is_some() {
                    BTreeSet::new()
                } else {
                    self.open_machine_sessions_for(&row.name)
                }
            })
            .collect();

        let folded = !self.sidebar_chrome.folds.is_machines_open();
        let content_height = if folded {
            0.0
        } else {
            let mut total = 0.0_f32;
            for row in &rows {
                total += ROW_HEIGHT + MACHINE_ROW_GAP;
                if row.remote_node.is_none() {
                    total += self.machine_forwards.machine_rows_height(&row.name);
                }
                let synthetic_watch = row.remote_node.as_deref().and_then(|node_id| {
                    remote_machines
                        .iter()
                        .find(|m| m.node_id == node_id && m.name == row.name)
                        .and_then(remote_machine_watch_state)
                });
                let watch_state = if row.remote_node.is_some() {
                    synthetic_watch.as_ref()
                } else {
                    watch_snapshot.machine(&row.name)
                };
                total += session_rows_height(watch_state);
            }
            total
        };

        let header_height = self.sidebar_chrome.machines.header_height();
        let layout = footer_layout(sidebar_height, available_height, content_height, header_height, folded);
        Some(PreparedMachinesFooter {
            rows,
            watch_snapshot,
            remote_machines,
            open_by_machine,
            layout,
            folded,
        })
    }

    /// Render the pinned **`MACHINES`** footer below the sidebar scroll area.
    pub(super) fn render_pinned_machines_footer(
        &mut self,
        ui: &mut egui::Ui,
        prepared: &PreparedMachinesFooter,
        actions: &mut SidebarActions,
    ) {
        ui.spacing_mut().item_spacing.y = 0.0;

        // 1 px BORDER_SUBTLE top rule spanning the full sidebar width.
        let rule_rect = ui.allocate_space(Vec2::new(ui.available_width(), RULE_HEIGHT)).1;
        ui.painter().line_segment(
            [
                pos2(rule_rect.min.x, rule_rect.min.y + 0.5),
                pos2(rule_rect.max.x, rule_rect.min.y + 0.5),
            ],
            Stroke::new(1.0_f32, theme::BORDER_SUBTLE()),
        );

        let toggled = render_footer_header(
            ui,
            prepared.layout.header_height,
            &self.sidebar_chrome.machines.count_label,
            self.sidebar_chrome.machines.cost_label.as_deref(),
            self.sidebar_chrome.machines.cost_has_today,
            prepared.folded,
        );
        if toggled {
            actions.toggle_machines_fold = true;
        }

        if !prepared.folded && prepared.layout.body_height > 0.0 {
            ui.add_space(BODY_TOP_GAP);
            egui::ScrollArea::vertical()
                .id_salt("sidebar_machines_footer_scroll")
                .max_height(prepared.layout.body_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (row, open_sessions) in prepared.rows.iter().zip(&prepared.open_by_machine) {
                        let synthetic_watch = row.remote_node.as_deref().and_then(|node_id| {
                            prepared
                                .remote_machines
                                .iter()
                                .find(|m| m.node_id == node_id && m.name == row.name)
                                .and_then(remote_machine_watch_state)
                        });
                        let watch_state = if row.remote_node.is_some() {
                            synthetic_watch.as_ref()
                        } else {
                            prepared.watch_snapshot.machine(&row.name)
                        };
                        render_sidebar_machine_row(
                            ui,
                            row,
                            watch_state,
                            open_sessions,
                            &mut self.machine_forwards,
                            actions,
                        );
                    }
                    ui.add_space(BODY_BOTTOM_PAD);
                });
        }

        if prepared
            .rows
            .iter()
            .any(|row| row.has_live_uptime || row.idle_label.is_some() || row.started_at_millis.is_some())
        {
            ui.ctx().request_repaint_after(COST_REFRESH_INTERVAL);
        }
        if self.machine_forwards.has_open_prompt() && ui.ctx().egui_wants_keyboard_input() {
            self.terminal_keyboard_events.clear();
        }
    }
}

fn render_footer_header(
    ui: &mut egui::Ui,
    header_height: f32,
    count_label: &str,
    cost_label: Option<&str>,
    two_line: bool,
    folded: bool,
) -> bool {
    let row = ui.allocate_space(Vec2::new(ui.available_width(), header_height)).1;
    let line1_cy = row.min.y + HEADER_TOP_PAD + HEADER_LINE_HEIGHT / 2.0;

    let chevron_rect = Rect::from_min_size(
        pos2(row.max.x - HEADER_RIGHT_INSET - fold::SIDE, line1_cy - fold::SIDE / 2.0),
        Vec2::splat(fold::SIDE),
    );
    let response = ui.interact(row, Id::unique("sidebar_machines_fold"), Sense::click());
    let hovered = response.hovered();
    let focused = response.has_focus();
    let mark = if folded { fold::Mark::Folded } else { fold::Mark::Open };
    let words = if folded { SHOW_MACHINES } else { HIDE_MACHINES };
    let chevron_color = if hovered || focused {
        theme::FG()
    } else {
        theme::FG_DIM()
    };

    let painter = ui.painter();
    if focused {
        painter.rect_stroke(
            chevron_rect,
            5,
            Stroke::new(1.0_f32, theme::ACCENT()),
            StrokeKind::Inside,
        );
    }

    let left = row.min.x + HEADER_LEFT_INSET;
    let right_before_chevron = chevron_rect.min.x - 4.0;
    let name = text::spaced(
        ui,
        caption::MACHINES,
        HEADER_CAPTION_SIZE,
        text::SEMIBOLD,
        theme::FG_DIM(),
        HEADER_CAPTION_SPACING,
        (right_before_chevron - left).max(1.0),
    );
    let name_width = name.size().x;
    painter.galley(pos2(left, line1_cy - name.size().y / 2.0), name, theme::FG_DIM());

    let count_galley = text::mono(ui, count_label, HEADER_CAPTION_SIZE, theme::FG_DIM());
    let count_left = left + name_width + HEADER_COUNT_GAP;
    let title_right = count_left + count_galley.size().x;
    painter.galley(
        pos2(count_left, line1_cy - count_galley.size().y / 2.0),
        count_galley,
        theme::FG_DIM(),
    );

    if let Some(cost) = cost_label {
        if two_line {
            let line2_cy = row.min.y + HEADER_TOP_PAD + HEADER_LINE_HEIGHT + 7.0;
            let cost_right = row.max.x - HEADER_LEFT_INSET;
            let cost_galley = text::mono_line(ui, cost, HEADER_COST_SIZE, theme::FG(), (cost_right - left).max(1.0));
            painter.galley(
                pos2(cost_right - cost_galley.size().x, line2_cy - cost_galley.size().y / 2.0),
                cost_galley,
                theme::FG(),
            );
        } else {
            let max_cost_width = (right_before_chevron - title_right - 6.0).max(1.0);
            let cost_galley = text::mono_line(ui, cost, HEADER_COST_SIZE, theme::FG(), max_cost_width);
            painter.galley(
                pos2(
                    right_before_chevron - cost_galley.size().x,
                    line1_cy - cost_galley.size().y / 2.0,
                ),
                cost_galley,
                theme::FG(),
            );
        }
    }

    fold::paint(ui, chevron_rect.center(), mark, chevron_color);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, words));
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let response = response.on_hover_text(words);
    response.clicked()
}

#[cfg(test)]
mod tests {
    use horizon_core::PanelKind;
    use horizon_core::machine_watch::{
        MachineWatchLink, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
    };

    use super::{
        BODY_BOTTOM_PAD, BODY_TOP_GAP, HEADER_HEIGHT_SINGLE_LINE, MACHINE_ROW_GAP, MAX_HEIGHT_FRACTION,
        MachineIdleInput, RULE_HEIGHT, footer_layout, machine_idle_label, session_rows_height,
    };
    use crate::app::sidebar::machine_sessions;
    use crate::app::sidebar::machines::ROW_HEIGHT;

    fn watched_session(name: &str, state: Option<WatchedAgentState>) -> WatchedSession {
        WatchedSession {
            name: name.to_owned(),
            agent: state.map(|agent_state| WatchedAgent {
                kind: PanelKind::Claude,
                state: agent_state,
                label: String::new(),
            }),
            folder: None,
            command: None,
        }
    }

    #[test]
    fn idle_rule_marks_rented_connected_all_idle_machines() {
        const HOUR_MS: i64 = 3_600_000;
        let now = 1_765_000_000_000_i64;
        let idle_watch = MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: vec![
                watched_session("shell", None),
                watched_session("agent-1", Some(WatchedAgentState::Idle)),
                watched_session("agent-2", Some(WatchedAgentState::Done)),
            ],
        };

        // Rented, connected, all sessions idle/done -> idle with duration since latest activity.
        let idle = machine_idle_label(
            MachineIdleInput {
                is_rented: true,
                is_connected: true,
                is_remote_synced: false,
                watch_state: Some(&idle_watch),
                latest_activity_millis: Some(now - 3 * HOUR_MS),
                started_at_millis: Some(now - 5 * HOUR_MS),
            },
            now,
        );
        assert_eq!(idle.as_deref(), Some("Idle 3 h"));

        // Falls back to started_at_millis when no agent activity has been observed yet.
        let idle_from_start = machine_idle_label(
            MachineIdleInput {
                is_rented: true,
                is_connected: true,
                is_remote_synced: false,
                watch_state: Some(&idle_watch),
                latest_activity_millis: None,
                started_at_millis: Some(now - 45 * 60_000),
            },
            now,
        );
        assert_eq!(idle_from_start.as_deref(), Some("Idle 45 m"));

        // Without real activity or start time, show plain "Idle" with no duration.
        let idle_unknown = machine_idle_label(
            MachineIdleInput {
                is_rented: true,
                is_connected: true,
                is_remote_synced: false,
                watch_state: Some(&idle_watch),
                latest_activity_millis: None,
                started_at_millis: None,
            },
            now,
        );
        assert_eq!(idle_unknown.as_deref(), Some("Idle"));
    }

    #[test]
    fn idle_rule_skips_active_unpriced_disconnected_and_remote_machines() {
        const HOUR_MS: i64 = 3_600_000;
        let now = 1_765_000_000_000_i64;
        let idle_watch = MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: vec![watched_session("agent-1", Some(WatchedAgentState::Idle))],
        };
        let working_watch = MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: vec![
                watched_session("agent-1", Some(WatchedAgentState::Idle)),
                watched_session("agent-2", Some(WatchedAgentState::Working)),
            ],
        };
        let waiting_watch = MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: vec![watched_session("agent-1", Some(WatchedAgentState::NeedsYou))],
        };

        for input in [
            MachineIdleInput {
                is_rented: true,
                is_connected: true,
                is_remote_synced: false,
                watch_state: Some(&working_watch),
                latest_activity_millis: Some(now - 3 * HOUR_MS),
                started_at_millis: Some(now - 5 * HOUR_MS),
            },
            MachineIdleInput {
                is_rented: true,
                is_connected: true,
                is_remote_synced: false,
                watch_state: Some(&waiting_watch),
                latest_activity_millis: Some(now - 3 * HOUR_MS),
                started_at_millis: Some(now - 5 * HOUR_MS),
            },
            MachineIdleInput {
                is_rented: false,
                is_connected: true,
                is_remote_synced: false,
                watch_state: Some(&idle_watch),
                latest_activity_millis: Some(now - 3 * HOUR_MS),
                started_at_millis: Some(now - 5 * HOUR_MS),
            },
            MachineIdleInput {
                is_rented: true,
                is_connected: false,
                is_remote_synced: false,
                watch_state: None,
                latest_activity_millis: Some(now - 3 * HOUR_MS),
                started_at_millis: Some(now - 5 * HOUR_MS),
            },
            MachineIdleInput {
                is_rented: true,
                is_connected: true,
                is_remote_synced: true,
                watch_state: Some(&idle_watch),
                latest_activity_millis: None,
                started_at_millis: None,
            },
        ] {
            assert_eq!(machine_idle_label(input, now), None, "{input:?}");
        }

        // Synced remote machine with timestamps reports idle duration.
        let remote_with_ts = MachineIdleInput {
            is_rented: true,
            is_connected: true,
            is_remote_synced: true,
            watch_state: Some(&idle_watch),
            latest_activity_millis: Some(now - 3 * HOUR_MS),
            started_at_millis: Some(now - 5 * HOUR_MS),
        };
        assert_eq!(machine_idle_label(remote_with_ts, now).as_deref(), Some("Idle 3 h"));
    }

    #[test]
    fn footer_height_reserves_exact_rows_and_caps_at_forty_percent() {
        let sidebar_height = 1000.0;
        let available_height = 900.0;

        // 3 machines with no sub-rows fit well below the 40 % cap (400 px).
        let three_machines = 3.0 * (ROW_HEIGHT + MACHINE_ROW_GAP);
        let small = footer_layout(
            sidebar_height,
            available_height,
            three_machines,
            HEADER_HEIGHT_SINGLE_LINE,
            false,
        );
        let expected_three = RULE_HEIGHT + HEADER_HEIGHT_SINGLE_LINE + BODY_TOP_GAP + three_machines + BODY_BOTTOM_PAD;
        assert!((small.reserved_height - expected_three).abs() < 0.01);
        assert!(!small.scrolls);

        // 12 machines exceed 40 % of 1000 px -> capped at 400 px and scrolls inside itself.
        let twelve_machines = 12.0 * (ROW_HEIGHT + MACHINE_ROW_GAP);
        let capped = footer_layout(
            sidebar_height,
            available_height,
            twelve_machines,
            HEADER_HEIGHT_SINGLE_LINE,
            false,
        );
        let expected_cap = sidebar_height * MAX_HEIGHT_FRACTION;
        assert!((capped.reserved_height - expected_cap).abs() < 0.01);
        assert!(capped.scrolls);
        assert!(
            (capped.body_height - (expected_cap - RULE_HEIGHT - HEADER_HEIGHT_SINGLE_LINE - BODY_TOP_GAP)).abs() < 0.01
        );

        // Folded footer reserves only rule + header.
        let folded = footer_layout(
            sidebar_height,
            available_height,
            twelve_machines,
            HEADER_HEIGHT_SINGLE_LINE,
            true,
        );
        assert!((folded.reserved_height - (RULE_HEIGHT + HEADER_HEIGHT_SINGLE_LINE)).abs() < 0.01);
        assert!(folded.body_height.abs() < f32::EPSILON);
        assert!(!folded.scrolls);

        // Session sub-row height helper matches session and status row constants.
        let two_sessions = MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: vec![watched_session("a", None), watched_session("b", None)],
        };
        assert!((session_rows_height(Some(&two_sessions)) - 2.0 * machine_sessions::SESSION_ROW_HEIGHT).abs() < 0.01);

        let empty_connected = MachineWatchState {
            machine: "gpu-box".to_owned(),
            link: MachineWatchLink::Connected,
            sessions: Vec::new(),
        };
        assert!((session_rows_height(Some(&empty_connected)) - machine_sessions::STATUS_ROW_HEIGHT).abs() < 0.01);
    }
}
