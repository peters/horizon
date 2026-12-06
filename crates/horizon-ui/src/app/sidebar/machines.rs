//! Live **`MACHINES`** section of the sidebar, showing entries registered in
//! `<horizon_home>/machines.json` from `self.remote_hosts_catalog`.
//!
//! Hidden whenever zero registered machines exist so the sidebar stays uncluttered
//! by default. Each row exposes a clean sub-row seam ([`render_machine_sub_rows`])
//! and anchor geometry ([`dot_center`]) so session sub-rows can hang directly
//! beneath each machine row.

use std::collections::BTreeSet;

use egui::{Button, Color32, CursorIcon, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, WidgetInfo, pos2};
use horizon_core::browser::manifest::machine::MachinePanelPreset;
use horizon_core::machine_watch::{
    MachineWatchLink, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
};
use horizon_core::machines_file::parse_hourly_rate;
use horizon_core::sync::{SyncAttention, SyncMachineSummary};
use horizon_core::{Config, MachineFacts, PanelId, PanelKind, RemoteHost, SshConnectionStatus};

use crate::theme;

use super::super::HorizonApp;
use super::super::machine_forwards::{MachineForwardAction, MachinePortForwardsController};
use super::machine_sessions::{MachineSessionAction, render_machine_session_rows};
use super::machines_footer::{MachineIdleInput, machine_idle_label};
use super::{SidebarActions, rows, text};

/// Height of one machine row in the sidebar.
pub(super) const ROW_HEIGHT: f32 = 40.0;
const PADDING: f32 = 10.0;
const BOX_SIDE: f32 = 24.0;
const BOX_RADIUS: u8 = 7;
const DOT_RADIUS: f32 = 4.0;
const CARD_RADIUS: u8 = 10;
const HOVER_ALPHA: u8 = 128;
const NAME_SIZE: f32 = 12.5;
const LINE_SIZE: f32 = 10.5;
const MIN_NAME_WIDTH: f32 = 48.0;

/// Live connection state summarized across all open SSH panels for one machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum MachineState {
    #[default]
    Closed,
    Connecting,
    Reconnecting,
    Connected,
    Disconnected,
}

impl MachineState {
    /// Accessible and hover text describing this connection state.
    #[must_use]
    pub(in crate::app) const fn spoken(self) -> &'static str {
        match self {
            Self::Closed => "no terminal open",
            Self::Connecting => "connecting",
            Self::Reconnecting => "reconnecting",
            Self::Connected => "connected",
            Self::Disconnected => "disconnected",
        }
    }

    /// Filled status dot color, or `None` for the muted outline dot of `Closed`.
    fn fill_color(self) -> Option<Color32> {
        match self {
            Self::Closed => None,
            Self::Connected => Some(theme::PALETTE_GREEN()),
            Self::Connecting | Self::Reconnecting => Some(theme::PALETTE_YELLOW()),
            Self::Disconnected => Some(theme::PALETTE_RED()),
        }
    }
}

/// Snapshot of one registered machine row for the current sidebar frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct MachineSidebarRow {
    pub(in crate::app) name: String,
    pub(in crate::app) second_line: String,
    pub(in crate::app) price: Option<String>,
    /// Raw hourly rate string used to aggregate footer cost totals.
    pub(in crate::app) price_per_hour: Option<String>,
    /// Machine start timestamp used for live uptime and today's cost totals
    /// (`None` for synced remote machines until M1 publishes timestamps).
    pub(in crate::app) started_at_millis: Option<i64>,
    /// Idle marker shown in `PALETTE_YELLOW` in place of `price` for rented,
    /// connected machines with no active agent session.
    pub(in crate::app) idle_label: Option<String>,
    pub(in crate::app) tooltip_details: Option<String>,
    pub(in crate::app) has_live_uptime: bool,
    pub(in crate::app) state: MachineState,
    pub(in crate::app) panel: Option<PanelId>,
    /// Owning sync node ID when this machine comes from a remote home workstation (`SYNC-08`/`SYNC-27`).
    pub(in crate::app) remote_node: Option<String>,
}

/// Indicator box at the left of a machine card (`24x24`, `10` px inset).
pub(super) fn indicator_rect(card: Rect) -> Rect {
    Rect::from_min_size(
        pos2(card.min.x + PADDING, card.center().y - BOX_SIDE / 2.0),
        Vec2::splat(BOX_SIDE),
    )
}

/// Anchor center of a machine row's indicator, aligned with nested session guides.
pub(super) fn dot_center(card: Rect) -> Pos2 {
    indicator_rect(card).center()
}

/// What a left-click on a machine row triggers: focus its open panel, open a
/// new `tmux` Shell panel in the active workspace, or dispatch `OpenMachinePanel`
/// through the owning home sync node for remote machines.
pub(super) fn machine_click(row: &MachineSidebarRow, actions: &mut SidebarActions) {
    if let Some(node_id) = &row.remote_node {
        actions.open_remote_machine = Some((node_id.clone(), row.name.clone(), None, MachinePanelPreset::Shell));
        return;
    }
    match row.panel {
        Some(panel_id) => {
            actions.focus_panel = Some(panel_id);
            actions.pan_to_panel = Some(panel_id);
        }
        None => {
            actions.open_machine_tmux = Some((row.name.clone(), MachinePanelPreset::Shell));
        }
    }
}

impl HorizonApp {
    /// Collects sidebar rows for local registered machines and synced home workstation machines.
    #[cfg(test)]
    pub(super) fn sidebar_machine_rows(&self) -> Vec<MachineSidebarRow> {
        self.sidebar_machine_rows_at(horizon_core::machines_file::current_unix_millis())
    }

    pub(super) fn sidebar_machine_rows_at(&self, now_millis: i64) -> Vec<MachineSidebarRow> {
        let mut rows: Vec<MachineSidebarRow> = self
            .remote_hosts_catalog
            .hosts
            .iter()
            .filter(|host| host.sources.machines_file)
            .map(|host| self.build_machine_sidebar_row(host, now_millis))
            .collect();
        let (local_nid, _, _) = self.template_config.sync.effective_identity();
        for remote in self.sync.remote_machines(&local_nid) {
            rows.push(self.build_remote_machine_sidebar_row(&remote, now_millis));
        }
        rows
    }

    fn build_remote_machine_sidebar_row(&self, machine: &SyncMachineSummary, now_millis: i64) -> MachineSidebarRow {
        let dev_name = self.sync.remote_node_display_name(&machine.node_id);
        let mut spec_parts = Vec::new();
        if !machine.size.is_empty() {
            spec_parts.push(machine.size.as_str());
        }
        if !machine.place.is_empty() {
            spec_parts.push(machine.place.as_str());
        }
        if spec_parts.is_empty() && !machine.provider.is_empty() {
            spec_parts.push(machine.provider.as_str());
        }
        let second_line = if spec_parts.is_empty() {
            format!("On {dev_name}")
        } else {
            spec_parts.join(" \u{00b7} ")
        };
        let price_per_hour = (!machine.price_per_hour.is_empty()).then(|| machine.price_per_hour.clone());
        let started_at_millis = (machine.started_at_ms > 0)
            .then(|| i64::try_from(machine.started_at_ms).ok())
            .flatten();
        let latest_activity_millis = (machine.last_activity_ms > 0)
            .then(|| i64::try_from(machine.last_activity_ms).ok())
            .flatten();
        let facts = MachineFacts {
            provider: (!machine.provider.is_empty()).then(|| machine.provider.clone()),
            size: (!machine.size.is_empty()).then(|| machine.size.clone()),
            place: (!machine.place.is_empty()).then(|| machine.place.clone()),
            price_per_hour: price_per_hour.clone(),
            task: None,
            started_at_millis,
        };
        let price = facts.status_badge(now_millis);
        let mut tip_lines = vec![format!("On {dev_name}")];
        if !spec_parts.is_empty() {
            tip_lines.push(spec_parts.join(" \u{00b7} "));
        }
        if !machine.folder.is_empty() {
            tip_lines.push(machine.folder.clone());
        }
        if let Some(p) = &price_per_hour {
            tip_lines.push(p.clone());
        }
        let state = parse_remote_machine_state(&machine.status);
        let is_rented = price_per_hour.as_deref().and_then(parse_hourly_rate).is_some();
        let remote_watch = remote_machine_watch_state(machine);
        let idle_label = machine_idle_label(
            MachineIdleInput {
                is_rented,
                is_connected: state == MachineState::Connected,
                is_remote_synced: true,
                watch_state: remote_watch.as_ref(),
                latest_activity_millis,
                started_at_millis,
            },
            now_millis,
        );
        MachineSidebarRow {
            name: machine.name.clone(),
            second_line,
            price,
            price_per_hour,
            started_at_millis,
            idle_label,
            tooltip_details: Some(tip_lines.join("\n")),
            has_live_uptime: started_at_millis.is_some(),
            state,
            panel: None,
            remote_node: Some(machine.node_id.clone()),
        }
    }

    fn build_machine_sidebar_row(&self, host: &RemoteHost, now_millis: i64) -> MachineSidebarRow {
        let (state, panel) = self.machine_connection_state(&host.label);
        let fallback_host = host.ssh_connection.display_label();
        let facts = host.machine_facts.as_ref();
        let second_line = facts.map_or_else(|| fallback_host.clone(), |info| info.second_line(&fallback_host));
        let price = facts.and_then(|info| info.status_badge(now_millis));
        let price_per_hour = facts.and_then(|info| info.price_per_hour.clone());
        let started_at_millis = facts.and_then(|info| info.started_at_millis);
        let has_live_uptime = started_at_millis.is_some();
        let watch_state = self.machine_watch.snapshot.machine(&host.label);
        let is_rented = price_per_hour.as_deref().and_then(parse_hourly_rate).is_some();
        let is_connected = state == MachineState::Connected || watch_state.is_some_and(|w| w.link.is_connected());
        let idle_label = machine_idle_label(
            MachineIdleInput {
                is_rented,
                is_connected,
                is_remote_synced: false,
                watch_state,
                latest_activity_millis: self.machine_watch.latest_agent_activity_millis(&host.label),
                started_at_millis,
            },
            now_millis,
        );
        let tooltip_details = facts.and_then(|info| machine_tooltip_details(info, &fallback_host, price.as_deref()));

        MachineSidebarRow {
            name: host.label.clone(),
            second_line,
            price,
            price_per_hour,
            started_at_millis,
            idle_label,
            tooltip_details,
            has_live_uptime,
            state,
            panel,
            remote_node: None,
        }
    }

    pub(in crate::app) fn machine_connection_state(&self, machine_name: &str) -> (MachineState, Option<PanelId>) {
        let mut saw_connected = false;
        let mut saw_connecting = false;
        let mut saw_reconnecting = false;
        let mut saw_disconnected = false;
        let mut preferred_panel = None;
        let mut connected_panel = None;
        let mut first_panel = None;

        for panel in &self.board.panels {
            if panel.kind != PanelKind::Ssh
                || !panel
                    .machine()
                    .is_some_and(|machine| machine.eq_ignore_ascii_case(machine_name))
            {
                continue;
            }
            if first_panel.is_none() {
                first_panel = Some(panel.id);
            }
            if self.board.focused == Some(panel.id) {
                preferred_panel = Some(panel.id);
            }
            match panel.ssh_status() {
                Some(SshConnectionStatus::Connected) => {
                    saw_connected = true;
                    if connected_panel.is_none() {
                        connected_panel = Some(panel.id);
                    }
                }
                Some(SshConnectionStatus::Connecting) => saw_connecting = true,
                Some(SshConnectionStatus::Reconnecting) => saw_reconnecting = true,
                Some(SshConnectionStatus::Disconnected) | None => saw_disconnected = true,
            }
        }

        let state = if saw_connected {
            MachineState::Connected
        } else if saw_connecting {
            MachineState::Connecting
        } else if saw_reconnecting {
            MachineState::Reconnecting
        } else if saw_disconnected {
            MachineState::Disconnected
        } else {
            MachineState::Closed
        };
        let panel = preferred_panel.or(connected_panel).or(first_panel);
        (state, panel)
    }
}

fn parse_remote_machine_state(status: &str) -> MachineState {
    match status.trim().to_ascii_lowercase().as_str() {
        "connected" => MachineState::Connected,
        "connecting" => MachineState::Connecting,
        "reconnecting" => MachineState::Reconnecting,
        "disconnected" => MachineState::Disconnected,
        _ => MachineState::Closed,
    }
}

pub(super) fn remote_machine_watch_state(machine: &SyncMachineSummary) -> Option<MachineWatchState> {
    if machine.sessions.is_empty() {
        return None;
    }
    let sessions = machine
        .sessions
        .iter()
        .map(|s| {
            let kind = Config::from_sync_panel_kind(s.agent_kind);
            let agent = (s.agent_kind != 0 && kind.is_agent()).then(|| WatchedAgent {
                kind,
                state: match SyncAttention::try_from(s.attention).unwrap_or(SyncAttention::Idle) {
                    SyncAttention::NeedsYou => WatchedAgentState::NeedsYou,
                    SyncAttention::Done => WatchedAgentState::Done,
                    SyncAttention::Working => WatchedAgentState::Working,
                    _ => WatchedAgentState::Idle,
                },
                label: String::new(),
            });
            WatchedSession {
                name: s.session.clone(),
                agent,
                folder: None,
                command: None,
            }
        })
        .collect();
    Some(MachineWatchState {
        machine: machine.name.clone(),
        link: MachineWatchLink::Connected,
        sessions,
    })
}

fn machine_tooltip_details(facts: &MachineFacts, fallback_host: &str, badge: Option<&str>) -> Option<String> {
    if facts.task.is_none() && facts.started_at_millis.is_none() {
        return None;
    }
    let mut lines = Vec::new();
    if let Some(task) = facts.task.as_deref() {
        lines.push(format!("Task: {task}"));
    }
    let spec = facts.spec_line(fallback_host);
    if !spec.is_empty() {
        lines.push(spec);
    }
    if let Some(badge) = badge {
        match facts.price_label() {
            Some(rate) if facts.started_at_millis.is_some() && badge != rate => {
                lines.push(format!("{badge} ({rate})"));
            }
            _ => lines.push(badge.to_owned()),
        }
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Renders one machine row, its context menu, and its nested forward and `tmux` sub-rows.
pub(super) fn render_sidebar_machine_row(
    ui: &mut egui::Ui,
    row: &MachineSidebarRow,
    watch_state: Option<&MachineWatchState>,
    open_sessions: &BTreeSet<String>,
    forwards: &mut MachinePortForwardsController,
    actions: &mut SidebarActions,
) {
    let row_rect = ui.allocate_space(Vec2::new(ui.available_width(), ROW_HEIGHT)).1;
    let card = rows::card(row_rect);
    let hovered = ui.rect_contains_pointer(row_rect);
    if hovered {
        ui.painter()
            .rect_filled(card, CARD_RADIUS, theme::alpha(theme::PANEL_BG_ALT(), HOVER_ALPHA));
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let (name_elided, line_elided) = paint_machine_row(ui, card, row);
    let response = ui.interact(
        row_rect,
        ui.make_persistent_id(("sidebar_machine", row.remote_node.as_deref(), row.name.as_str())),
        Sense::click(),
    );
    let spoken = format!("{}, {}", row.name, row.state.spoken());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &spoken));
    let tooltip = if let Some(details) = row.tooltip_details.as_deref() {
        format!("{}\n{details}\n{}", row.name, row.state.spoken())
    } else if name_elided || line_elided {
        format!("{}\n{}\n{}", row.name, row.second_line, row.state.spoken())
    } else {
        spoken
    };
    let response = response.on_hover_text(tooltip);

    if response.clicked() {
        machine_click(row, actions);
    }
    show_machine_context_menu(&response, row, actions);
    render_machine_sub_rows(ui, card, row, watch_state, open_sessions, forwards, actions);
    ui.add_space(2.0);
}

/// Renders active port-forward sub-rows and watched remote `tmux` session sub-rows
/// directly beneath a machine row.
fn render_machine_sub_rows(
    ui: &mut egui::Ui,
    card: Rect,
    row: &MachineSidebarRow,
    watch_state: Option<&MachineWatchState>,
    open_sessions: &BTreeSet<String>,
    forwards: &mut MachinePortForwardsController,
    actions: &mut SidebarActions,
) {
    let guide_x = dot_center(card).x;
    let has_session_tree = watch_state.is_some_and(|s| s.link.is_connected() && !s.sessions.is_empty());
    if row.remote_node.is_none()
        && let Some(fwd_action) = forwards.render_machine_rows(ui, &row.name, (guide_x, card.max.x, has_session_tree))
    {
        actions.machine_forward = Some(fwd_action);
    }
    if let Some(MachineSessionAction::Attach { machine, session }) =
        render_machine_session_rows(ui, &row.name, guide_x, watch_state, open_sessions)
    {
        if let Some(node_id) = &row.remote_node {
            actions.open_remote_machine = Some((node_id.clone(), machine, Some(session), MachinePanelPreset::Shell));
        } else {
            actions.attach_machine_session = Some((machine, session));
        }
    }
}

fn paint_machine_row(ui: &egui::Ui, card: Rect, row: &MachineSidebarRow) -> (bool, bool) {
    let box_rect = indicator_rect(card);
    paint_machine_indicator(ui.painter(), box_rect, row.state);

    let text_left = box_rect.max.x + PADDING;
    let text_right = card.max.x - PADDING;
    let max_width = (text_right - text_left).max(1.0);

    let badge_max = (max_width - MIN_NAME_WIDTH).max(1.0);
    let badge = match row.idle_label.as_deref() {
        Some(idle) => Some((
            text::mono_line(ui, idle, LINE_SIZE, theme::PALETTE_YELLOW(), badge_max),
            theme::PALETTE_YELLOW(),
        )),
        None => row.price.as_deref().map(|price| {
            (
                text::mono_line(ui, price, LINE_SIZE, theme::FG_SOFT(), badge_max),
                theme::FG_SOFT(),
            )
        }),
    };
    let badge_width = badge.as_ref().map_or(0.0, |(galley, _)| galley.size().x + 6.0);
    let name_width = (text_right - text_left - badge_width).max(1.0);

    let name = text::line(ui, &row.name, NAME_SIZE, text::SEMIBOLD, theme::FG(), name_width);
    let second = (!row.second_line.is_empty()).then(|| {
        text::line(
            ui,
            &row.second_line,
            LINE_SIZE,
            text::REGULAR,
            text::secondary(),
            max_width,
        )
    });

    let name_height = name.size().y;
    let second_height = second.as_ref().map_or(0.0, |galley| galley.size().y);
    let gap = if second_height > 0.0 { 2.0 } else { 0.0 };
    let top = card.center().y - (name_height + gap + second_height) / 2.0;

    let name_elided = name.elided;
    let line_elided = second.as_ref().is_some_and(|galley| galley.elided);
    let painter = ui.painter();
    painter.galley(pos2(text_left, top), name, theme::FG());
    if let Some((badge_galley, badge_color)) = badge {
        painter.galley(
            pos2(
                text_right - badge_galley.size().x,
                top + (name_height - badge_galley.size().y) / 2.0,
            ),
            badge_galley,
            badge_color,
        );
    }
    if let Some(second) = second {
        painter.galley(pos2(text_left, top + name_height + gap), second, text::secondary());
    }
    (name_elided, line_elided)
}

fn paint_machine_indicator(painter: &egui::Painter, rect: Rect, state: MachineState) {
    painter.rect_filled(rect, BOX_RADIUS, theme::alpha(theme::PANEL_BG_ALT(), 120));
    painter.rect_stroke(
        rect,
        BOX_RADIUS,
        Stroke::new(1.0_f32, theme::BORDER_SUBTLE()),
        StrokeKind::Inside,
    );
    let center = rect.center();
    if let Some(fill) = state.fill_color() {
        painter.circle_filled(center, DOT_RADIUS, fill);
    } else {
        painter.circle_stroke(center, DOT_RADIUS, Stroke::new(1.5_f32, theme::FG_DIM()));
    }
}

fn show_machine_context_menu(response: &egui::Response, row: &MachineSidebarRow, actions: &mut SidebarActions) {
    let popup = egui::Popup::context_menu(response)
        .kind(egui::PopupKind::Tooltip)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let popup_layer = egui::LayerId::new(egui::Order::Tooltip, popup.get_id());
    let shown = popup.show(|ui| {
        let _timing = crate::desktop_profile::menu("machine");
        ui.set_min_width(185.0);
        for (label, preset) in [
            ("Open tmux Shell", MachinePanelPreset::Shell),
            ("Open Claude Code in tmux", MachinePanelPreset::Claude),
            ("Open Codex in tmux", MachinePanelPreset::Codex),
        ] {
            if ui
                .add(Button::new(egui::RichText::new(label).size(12.0).color(theme::FG_SOFT())).frame(false))
                .clicked()
            {
                if let Some(node_id) = &row.remote_node {
                    actions.open_remote_machine = Some((node_id.clone(), row.name.clone(), None, preset));
                } else {
                    actions.open_machine_tmux = Some((row.name.clone(), preset));
                }
                ui.close();
            }
        }
        if row.remote_node.is_some() {
            return;
        }
        if ui
            .add(
                Button::new(
                    egui::RichText::new("Place active workspace here")
                        .size(12.0)
                        .color(theme::FG_SOFT()),
                )
                .frame(false),
            )
            .clicked()
        {
            actions.place_active_workspace_on_machine = Some(row.name.clone());
            ui.close();
        }
        let fwd_lbl = egui::RichText::new("Forward port to Browser\u{2026}")
            .size(12.0)
            .color(theme::FG_SOFT());
        if ui.add(Button::new(fwd_lbl).frame(false)).clicked() {
            actions.machine_forward = Some(MachineForwardAction::OpenPrompt(row.name.clone()));
            ui.close();
        }
        ui.separator();
        if ui
            .add(
                Button::new(
                    egui::RichText::new("Remove machine")
                        .size(12.0)
                        .color(theme::PALETTE_RED()),
                )
                .frame(false),
            )
            .clicked()
        {
            actions.remove_machine = Some(row.name.clone());
            ui.close();
        }
    });
    if shown.is_some() {
        response
            .ctx
            .memory_mut(|memory| memory.areas_mut().set_sublayer(response.layer_id, popup_layer));
    }
}

#[cfg(test)]
mod tests {
    use egui::epaint::Shape;
    use horizon_core::browser::manifest::machine::MachinePanelPreset;
    use horizon_core::{
        MachineFacts, PanelKind, PanelOptions, RegisteredMachine, RemoteHost, RemoteHostCatalog, RemoteHostSources,
        RemoteHostStatus, SshConnection, WorkspacePlace,
    };

    use super::{MachineSidebarRow, MachineState, machine_click};
    use crate::app::sidebar::SidebarActions;
    use crate::app::test_support::{raw_input, test_app};
    use crate::test_egui::DiscardTextures;
    use crate::theme;

    fn registered_host(name: &str, size: Option<&str>, place: Option<&str>, price: Option<&str>) -> RemoteHost {
        RemoteHost {
            label: name.to_owned(),
            ssh_connection: SshConnection {
                host: "127.0.0.1".to_owned(),
                port: Some(1),
                user: Some("root".to_owned()),
                ..SshConnection::default()
            },
            sources: RemoteHostSources {
                machines_file: true,
                ssh_config: false,
                tailscale: false,
            },
            status: RemoteHostStatus::Unknown,
            last_seen_secs: None,
            os: None,
            hostname: None,
            tags: Vec::new(),
            ips: Vec::new(),
            default_folder: Some("/workspace".to_owned()),
            machine_facts: Some(MachineFacts {
                provider: Some("RunPod".to_owned()),
                size: size.map(str::to_owned),
                place: place.map(str::to_owned),
                price_per_hour: price.map(str::to_owned),
                task: None,
                started_at_millis: None,
            }),
        }
    }

    fn rendered_texts(ctx: &egui::Context, app: &mut crate::app::HorizonApp) -> Vec<String> {
        let mut output = None;
        for _ in 0..2 {
            let input = raw_input([1400.0, 900.0], None);
            output = Some(ctx.run_ui(input, |ui| app.render_sidebar(ui.ctx())).discard_textures());
        }
        output
            .expect("rendered frame")
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn hides_machines_section_when_no_registered_machines_exist() {
        let (_temp, mut app) = test_app();
        let _ = app.board.create_workspace("Work");
        // SSH-config host alone must NOT show the MACHINES sidebar section.
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![RemoteHost {
                label: "ssh-only".to_owned(),
                ssh_connection: SshConnection {
                    host: "10.0.0.5".to_owned(),
                    ..SshConnection::default()
                },
                sources: RemoteHostSources {
                    machines_file: false,
                    ssh_config: true,
                    tailscale: false,
                },
                status: RemoteHostStatus::Unknown,
                last_seen_secs: None,
                os: None,
                hostname: None,
                tags: Vec::new(),
                ips: Vec::new(),
                default_folder: None,
                machine_facts: None,
            }],
            refreshed_at: None,
        };
        let ctx = egui::Context::default();
        let texts = rendered_texts(&ctx, &mut app);
        assert!(!texts.iter().any(|t| t == "MACHINES"), "unexpected MACHINES: {texts:?}");
    }

    #[test]
    fn renders_registered_machine_name_facts_and_price_in_sidebar() {
        let (_temp, mut app) = test_app();
        let _ = app.board.create_workspace("Work");
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![registered_host(
                "gpu-box",
                Some("NVIDIA A40"),
                Some("EU-SE-1"),
                Some("$0.59/h"),
            )],
            refreshed_at: None,
        };
        let ctx = egui::Context::default();
        let texts = rendered_texts(&ctx, &mut app);
        assert!(texts.iter().any(|t| t == "MACHINES"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "gpu-box"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "NVIDIA A40 \u{00b7} EU-SE-1"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "$0.59/h"), "{texts:?}");
    }

    #[test]
    fn renders_live_uptime_accrued_cost_and_task_line_in_sidebar() {
        let (_temp, mut app) = test_app();
        let _ = app.board.create_workspace("Work");
        let now_millis = 1_750_000_000_000_i64;
        let started_24m_ago = now_millis - 24 * 60_000;
        let mut host = registered_host("gpu-box", Some("NVIDIA A40"), Some("EU-SE-1"), Some("$0.59/h"));
        let facts = host.machine_facts.as_mut().expect("facts");
        facts.task = Some("Build release".to_owned());
        facts.started_at_millis = Some(started_24m_ago);
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![host],
            refreshed_at: None,
        };

        let rows = app.sidebar_machine_rows_at(now_millis);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].second_line, "Build release \u{00b7} NVIDIA A40");
        assert_eq!(rows[0].price.as_deref(), Some("24m \u{00b7} $0.24"));
        assert!(rows[0].has_live_uptime);
        let details = rows[0].tooltip_details.as_deref().expect("tooltip details");
        assert!(details.contains("Task: Build release"), "{details}");
        assert!(details.contains("NVIDIA A40 \u{00b7} EU-SE-1"), "{details}");
        assert!(details.contains("24m \u{00b7} $0.24 ($0.59/h)"), "{details}");

        let ctx = egui::Context::default();
        let texts = rendered_texts(&ctx, &mut app);
        assert!(
            texts.iter().any(|t| t == "Build release \u{00b7} NVIDIA A40"),
            "{texts:?}"
        );
    }

    #[test]
    fn renders_watched_tmux_session_sub_rows_beneath_registered_machine_row() {
        use horizon_core::machine_watch::{
            MachineWatchLink, MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
        };

        let (_temp, mut app) = test_app();
        let _ = app.board.create_workspace("Work");
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![registered_host(
                "gpu-box",
                Some("NVIDIA A40"),
                Some("EU-SE-1"),
                Some("$0.59/h"),
            )],
            refreshed_at: None,
        };
        app.machine_watch.snapshot = std::sync::Arc::new(MachineWatchSnapshot {
            version: 1,
            machines: vec![MachineWatchState {
                machine: "gpu-box".to_owned(),
                link: MachineWatchLink::Connected,
                sessions: vec![
                    WatchedSession {
                        name: "build".to_owned(),
                        agent: None,
                        folder: Some("horizon".to_owned()),
                        command: Some("cargo".to_owned()),
                    },
                    WatchedSession {
                        name: "codex-1".to_owned(),
                        agent: Some(WatchedAgent {
                            kind: PanelKind::Codex,
                            state: WatchedAgentState::NeedsYou,
                            label: "app".to_owned(),
                        }),
                        folder: Some("app".to_owned()),
                        command: Some("codex".to_owned()),
                    },
                ],
            }],
            needs_you: 1,
            done: 0,
        });
        let ctx = egui::Context::default();
        let texts = rendered_texts(&ctx, &mut app);
        assert!(texts.iter().any(|t| t == "gpu-box"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "build"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "codex-1"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Needs you"), "{texts:?}");
    }

    #[test]
    fn left_click_opens_shell_when_closed_or_focuses_open_panel() {
        let closed = MachineSidebarRow {
            name: "build-1".into(),
            second_line: "cx22 \u{00b7} fsn1".into(),
            price: None,
            price_per_hour: None,
            started_at_millis: None,
            idle_label: None,
            tooltip_details: None,
            has_live_uptime: false,
            state: MachineState::Closed,
            panel: None,
            remote_node: None,
        };
        let mut actions = SidebarActions::default();
        machine_click(&closed, &mut actions);
        assert_eq!(
            actions.open_machine_tmux,
            Some(("build-1".into(), MachinePanelPreset::Shell))
        );
        assert!(actions.focus_panel.is_none());

        let open = MachineSidebarRow {
            panel: Some(horizon_core::PanelId(7)),
            state: MachineState::Connected,
            ..closed
        };
        let mut actions = SidebarActions::default();
        machine_click(&open, &mut actions);
        assert_eq!(actions.focus_panel, Some(horizon_core::PanelId(7)));
        assert_eq!(actions.pan_to_panel, Some(horizon_core::PanelId(7)));
        assert!(actions.open_machine_tmux.is_none());
    }

    #[test]
    fn status_colors_and_actions_place_and_remove_machine_off_ui_thread() {
        assert_eq!(MachineState::Closed.fill_color(), None);
        assert_eq!(MachineState::Connected.fill_color(), Some(theme::PALETTE_GREEN()));
        assert_eq!(MachineState::Connecting.fill_color(), Some(theme::PALETTE_YELLOW()));
        assert_eq!(MachineState::Reconnecting.fill_color(), Some(theme::PALETTE_YELLOW()));
        assert_eq!(MachineState::Disconnected.fill_color(), Some(theme::PALETTE_RED()));

        let (_temp, mut app) = test_app();
        let ctx = egui::Context::default();
        let ws = app.board.create_workspace("Work");
        app.board.active_workspace = Some(ws);
        let machines_path = app.session_store.home().machines_path();
        horizon_core::machines_file::upsert_registered_machine(
            &machines_path,
            RegisteredMachine {
                name: "gpu-box".into(),
                host: "127.0.0.1".into(),
                user: Some("root".into()),
                port: Some(1),
                identity_file: None,
                known_hosts_file: None,
                folder: None,
                provider: Some("RunPod".into()),
                size: Some("NVIDIA A40".into()),
                place: Some("EU-SE-1".into()),
                price_per_hour: Some("$0.59/h".into()),
                task: None,
                started_at_millis: None,
            },
        )
        .expect("seed machines.json");
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![registered_host(
                "gpu-box",
                Some("NVIDIA A40"),
                Some("EU-SE-1"),
                Some("$0.59/h"),
            )],
            refreshed_at: None,
        };

        // An SSH panel tied to gpu-box changes the row state from Closed.
        let mut ssh_opts = PanelOptions {
            name: Some("gpu-box".into()),
            kind: PanelKind::Ssh,
            ssh_connection: Some(SshConnection {
                host: "127.0.0.1".into(),
                port: Some(1),
                extra_args: vec!["-o".into(), "BatchMode=yes".into()],
                ..SshConnection::default()
            }),
            machine: Some("gpu-box".into()),
            ..PanelOptions::default()
        };
        ssh_opts.machine_session = Some("hz-12345678-1".into());
        let panel_id = app.board.create_panel(ssh_opts, ws).expect("ssh panel");
        let rows = app.sidebar_machine_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].panel, Some(panel_id));
        assert_ne!(rows[0].state, MachineState::Closed);

        // Place active workspace action updates workspace place.
        app.apply_sidebar_actions(
            &ctx,
            &SidebarActions {
                place_active_workspace_on_machine: Some("gpu-box".into()),
                ..SidebarActions::default()
            },
        );
        assert_eq!(
            app.board.workspace(ws).map(|w| w.place.clone()),
            Some(WorkspacePlace::Machine("gpu-box".into()))
        );

        // Remove machine action updates machines.json and catalog off the UI thread.
        app.apply_sidebar_actions(
            &ctx,
            &SidebarActions {
                remove_machine: Some("gpu-box".into()),
                ..SidebarActions::default()
            },
        );
        app.settle_browser_host_io();
        assert!(app.sidebar_machine_rows().is_empty());
        assert!(
            horizon_core::machines_file::load_registered_machines(&machines_path)
                .expect("reload")
                .is_empty()
        );
        app.board.shutdown_terminal_panels();
    }

    #[test]
    fn renders_synced_remote_home_machines_and_sessions_without_local_machines_json() {
        use horizon_core::sync::{
            SyncAttention, SyncBoardSummary, SyncMachineSessionSummary, SyncMachineSummary, SyncNodeSummary,
            SyncPanelKind,
        };

        let (_temp, mut app) = test_app();
        let _ = app.board.create_workspace("Work");
        app.sync.set_cached_summary_for_test(SyncBoardSummary {
            store_id: "store-1".into(),
            board_rev: 1,
            nodes: vec![SyncNodeSummary {
                node_id: "home-box".into(),
                display_name: "Studio".into(),
                color_idx: 0,
                online: true,
                last_seen_ms: 1,
                pending_restart: None,
            }],
            workspaces: Vec::new(),
            panels: Vec::new(),
            machines: vec![SyncMachineSummary {
                node_id: "home-box".into(),
                name: "remote-gpu".into(),
                provider: "RunPod".into(),
                size: "NVIDIA L40S".into(),
                place: "EU-RO-1".into(),
                price_per_hour: "$0.79/h".into(),
                folder: "/workspace".into(),
                status: "connected".into(),
                sessions: vec![SyncMachineSessionSummary {
                    session: "train_run".into(),
                    attention: SyncAttention::NeedsYou as i32,
                    agent_kind: SyncPanelKind::Claude as i32,
                }],
                started_at_ms: 0,
                last_activity_ms: 0,
            }],
            agent_models: Vec::new(),
        });

        let rows = app.sidebar_machine_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "remote-gpu");
        assert_eq!(rows[0].remote_node.as_deref(), Some("home-box"));
        assert_eq!(rows[0].state, MachineState::Connected);

        let mut actions = SidebarActions::default();
        machine_click(&rows[0], &mut actions);
        assert_eq!(
            actions.open_remote_machine,
            Some(("home-box".into(), "remote-gpu".into(), None, MachinePanelPreset::Shell))
        );
        assert!(actions.open_machine_tmux.is_none());

        let ctx = egui::Context::default();
        let texts = rendered_texts(&ctx, &mut app);
        assert!(texts.iter().any(|t| t == "MACHINES"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "remote-gpu"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "train_run"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Needs you"), "{texts:?}");
    }

    #[test]
    fn pins_machines_footer_in_workspaces_and_threads_views_and_folds_to_header() {
        use horizon_core::SidebarView;
        use horizon_core::machine_watch::{
            MachineWatchLink, MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
        };

        let (_temp, mut app) = test_app();
        for index in 0..30 {
            let _ = app.board.create_workspace(&format!("Workspace {index}"));
        }
        let now_millis = horizon_core::machines_file::current_unix_millis();
        let mut gpu = registered_host("gpu-box", Some("NVIDIA A40"), Some("EU-SE-1"), Some("$0.69/h"));
        gpu.machine_facts.as_mut().expect("facts").started_at_millis = Some(now_millis - 3_600_000);
        let mut cpu = registered_host("cpu-box", Some("cx22"), Some("fsn1"), Some("0.09"));
        cpu.machine_facts.as_mut().expect("facts").started_at_millis = Some(now_millis - 3_600_000);
        let free = registered_host("home-nas", Some("x86"), Some("lan"), None);
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![gpu, cpu, free],
            refreshed_at: None,
        };
        app.machine_watch.snapshot = std::sync::Arc::new(MachineWatchSnapshot {
            version: 1,
            machines: vec![MachineWatchState {
                machine: "gpu-box".to_owned(),
                link: MachineWatchLink::Connected,
                sessions: vec![WatchedSession {
                    name: "agent-1".to_owned(),
                    agent: Some(WatchedAgent {
                        kind: PanelKind::Claude,
                        state: WatchedAgentState::Idle,
                        label: "app".to_owned(),
                    }),
                    folder: None,
                    command: None,
                }],
            }],
            needs_you: 0,
            done: 0,
        });
        app.machine_watch.set_agent_state_for_test(
            "gpu-box",
            "agent-1",
            WatchedAgentState::Idle,
            now_millis - 3 * 3_600_000,
        );

        let ctx = egui::Context::default();
        // Workspaces view shows pinned footer even with 30 workspaces.
        app.template_config.features.sidebar_view = SidebarView::Workspaces;
        let ws_texts = rendered_texts(&ctx, &mut app);
        assert!(ws_texts.iter().any(|t| t == "MACHINES"), "{ws_texts:?}");
        assert!(ws_texts.iter().any(|t| t == "\u{00b7} 3"), "{ws_texts:?}");
        assert!(
            ws_texts
                .iter()
                .any(|t| t.starts_with("$0.78/h \u{00b7} $") && t.ends_with(" today")),
            "{ws_texts:?}"
        );
        assert!(ws_texts.iter().any(|t| t == "gpu-box"), "{ws_texts:?}");
        assert!(ws_texts.iter().any(|t| t == "Idle 3 h"), "{ws_texts:?}");

        // Threads view also shows the pinned Machines footer.
        app.template_config.features.sidebar_view = SidebarView::Threads;
        let threads_texts = rendered_texts(&ctx, &mut app);
        assert!(threads_texts.iter().any(|t| t == "MACHINES"), "{threads_texts:?}");
        assert!(threads_texts.iter().any(|t| t == "\u{00b7} 3"), "{threads_texts:?}");
        assert!(threads_texts.iter().any(|t| t == "gpu-box"), "{threads_texts:?}");

        // Folding hides machine rows while keeping the header and cost summary.
        app.sidebar_chrome.folds.toggle_machines();
        let folded_texts = rendered_texts(&ctx, &mut app);
        assert!(folded_texts.iter().any(|t| t == "MACHINES"), "{folded_texts:?}");
        assert!(folded_texts.iter().any(|t| t == "\u{00b7} 3"), "{folded_texts:?}");
        assert!(
            folded_texts
                .iter()
                .any(|t| t.starts_with("$0.78/h \u{00b7} $") && t.ends_with(" today")),
            "{folded_texts:?}"
        );
        assert!(!folded_texts.iter().any(|t| t == "gpu-box"), "{folded_texts:?}");
    }

    #[test]
    fn idle_label_ignores_first_observation_until_real_transition_and_falls_back_to_start_or_plain_idle() {
        use std::sync::Arc;

        use horizon_core::machine_watch::{
            MachineWatchLink, MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
        };

        const HOUR_MS: i64 = 3_600_000;
        let (_temp, mut app) = test_app();
        let now_millis = 1_765_000_000_000_i64;

        let mut with_start = registered_host("gpu-box", Some("NVIDIA A40"), Some("EU-SE-1"), Some("$0.69/h"));
        with_start.machine_facts.as_mut().expect("facts").started_at_millis = Some(now_millis - 5 * HOUR_MS);
        let no_start = registered_host("cpu-box", Some("cx22"), Some("fsn1"), Some("$0.09/h"));
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![with_start, no_start],
            refreshed_at: None,
        };

        let make_snapshot = |version: u64, gpu_state: WatchedAgentState| {
            Arc::new(MachineWatchSnapshot {
                version,
                machines: vec![
                    MachineWatchState {
                        machine: "gpu-box".to_owned(),
                        link: MachineWatchLink::Connected,
                        sessions: vec![WatchedSession {
                            name: "agent-1".to_owned(),
                            agent: Some(WatchedAgent {
                                kind: PanelKind::Claude,
                                state: gpu_state,
                                label: "app".to_owned(),
                            }),
                            folder: None,
                            command: None,
                        }],
                    },
                    MachineWatchState {
                        machine: "cpu-box".to_owned(),
                        link: MachineWatchLink::Connected,
                        sessions: vec![WatchedSession {
                            name: "agent-2".to_owned(),
                            agent: Some(WatchedAgent {
                                kind: PanelKind::Claude,
                                state: WatchedAgentState::Idle,
                                label: "app".to_owned(),
                            }),
                            folder: None,
                            command: None,
                        }],
                    },
                ],
                needs_you: 0,
                done: 0,
            })
        };

        // 1. Restart case: first observation sees both sessions Idle at `now_millis`.
        //    gpu-box falls back to started_at_millis (5 h ago -> "Idle 5 h"),
        //    cpu-box has no start time -> plain "Idle".
        let first_snap = make_snapshot(1, WatchedAgentState::Idle);
        app.observe_machine_watch_snapshot_at(first_snap, now_millis);

        let rows = app.sidebar_machine_rows_at(now_millis);
        assert_eq!(rows[0].idle_label.as_deref(), Some("Idle 5 h"));
        assert_eq!(rows[1].idle_label.as_deref(), Some("Idle"));

        // 2. Repeated poll still Idle does not turn first observation into a real transition.
        let still_idle = make_snapshot(2, WatchedAgentState::Idle);
        app.observe_machine_watch_snapshot_at(still_idle, now_millis + 5 * 60_000);

        let rows_later = app.sidebar_machine_rows_at(now_millis + 5 * 60_000);
        assert_eq!(rows_later[0].idle_label.as_deref(), Some("Idle 5 h"));
        assert_eq!(rows_later[1].idle_label.as_deref(), Some("Idle"));

        // 3. Real transition Working -> Idle uses the transition time.
        let working_at = now_millis + 10 * 60_000;
        let working_snap = make_snapshot(3, WatchedAgentState::Working);
        app.observe_machine_watch_snapshot_at(working_snap, working_at);
        assert_eq!(app.sidebar_machine_rows_at(working_at)[0].idle_label, None);

        let idle_again_at = now_millis + 20 * 60_000;
        let idle_again_snap = make_snapshot(4, WatchedAgentState::Idle);
        app.observe_machine_watch_snapshot_at(idle_again_snap, idle_again_at);

        let check_at = idle_again_at + 2 * HOUR_MS;
        let rows_after_transition = app.sidebar_machine_rows_at(check_at);
        assert_eq!(rows_after_transition[0].idle_label.as_deref(), Some("Idle 2 h"));
    }

    #[test]
    fn idle_label_preserves_activity_when_working_session_disappears_or_turns_idle() {
        use std::sync::Arc;

        use horizon_core::machine_watch::{
            MachineWatchLink, MachineWatchSnapshot, MachineWatchState, WatchedAgent, WatchedAgentState, WatchedSession,
        };

        const HOUR_MS: i64 = 3_600_000;
        const MINUTE_MS: i64 = 60_000;
        let (_temp, mut app) = test_app();
        let now_millis = 1_765_000_000_000_i64;

        let mut gpu = registered_host("gpu-box", Some("NVIDIA A40"), Some("EU-SE-1"), Some("$0.69/h"));
        gpu.machine_facts.as_mut().expect("facts").started_at_millis = Some(now_millis - 5 * HOUR_MS);
        let mut build = registered_host("build-box", Some("cx22"), Some("fsn1"), Some("$0.09/h"));
        build.machine_facts.as_mut().expect("facts").started_at_millis = Some(now_millis - 5 * HOUR_MS);
        let mut idle_only = registered_host("idle-box", Some("cx22"), Some("fsn1"), Some("$0.09/h"));
        idle_only.machine_facts.as_mut().expect("facts").started_at_millis = Some(now_millis - 5 * HOUR_MS);
        app.remote_hosts_catalog = RemoteHostCatalog {
            hosts: vec![gpu, build, idle_only],
            refreshed_at: None,
        };

        let session = |name: &str, state: WatchedAgentState| WatchedSession {
            name: name.to_owned(),
            agent: Some(WatchedAgent {
                kind: PanelKind::Claude,
                state,
                label: "app".to_owned(),
            }),
            folder: None,
            command: None,
        };
        let machine = |name: &str, sessions: Vec<WatchedSession>| MachineWatchState {
            machine: name.to_owned(),
            link: MachineWatchLink::Connected,
            sessions,
        };

        // 1. First observation: gpu-box is Working, build-box is Working, idle-box is Idle.
        let snap1 = Arc::new(MachineWatchSnapshot {
            version: 1,
            machines: vec![
                machine("gpu-box", vec![session("agent-1", WatchedAgentState::Working)]),
                machine("build-box", vec![session("agent-2", WatchedAgentState::Working)]),
                machine("idle-box", vec![session("agent-3", WatchedAgentState::Idle)]),
            ],
            needs_you: 0,
            done: 0,
        });
        app.observe_machine_watch_snapshot_at(snap1, now_millis);
        let rows1 = app.sidebar_machine_rows_at(now_millis);
        assert_eq!(rows1[0].idle_label, None);
        assert_eq!(rows1[1].idle_label, None);
        assert_eq!(rows1[2].idle_label.as_deref(), Some("Idle 5 h"));

        // 2. gpu-box Working session disappears -> "Idle <1m" (does NOT fall back to 5 h);
        //    build-box transitions Working -> Idle -> "Idle <1m";
        //    idle-box first-observed Idle session disappears -> does NOT count, stays "Idle 5 h".
        let change_at = now_millis + 2 * MINUTE_MS;
        let snap2 = Arc::new(MachineWatchSnapshot {
            version: 2,
            machines: vec![
                machine("gpu-box", Vec::new()),
                machine("build-box", vec![session("agent-2", WatchedAgentState::Idle)]),
                machine("idle-box", Vec::new()),
            ],
            needs_you: 0,
            done: 0,
        });
        app.observe_machine_watch_snapshot_at(snap2, change_at);

        let rows_just_after = app.sidebar_machine_rows_at(change_at + 15_000);
        assert_eq!(rows_just_after[0].idle_label.as_deref(), Some("Idle <1m"));
        assert_eq!(rows_just_after[1].idle_label.as_deref(), Some("Idle <1m"));
        assert_eq!(rows_just_after[2].idle_label.as_deref(), Some("Idle 5 h"));

        // 3. Idle duration grows over time for both gpu-box and build-box.
        let rows_later = app.sidebar_machine_rows_at(change_at + 15 * MINUTE_MS);
        assert_eq!(rows_later[0].idle_label.as_deref(), Some("Idle 15 m"));
        assert_eq!(rows_later[1].idle_label.as_deref(), Some("Idle 15 m"));
        assert_eq!(rows_later[2].idle_label.as_deref(), Some("Idle 5 h"));
    }
}
