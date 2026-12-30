use egui::text::LayoutJob;
use egui::{
    Align, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, TextFormat, Ui, Vec2,
};
use horizon_core::{
    RemoteHost, RemoteHostConnectionHistoryEntry, RemoteHostConnectionSummary, RemoteHostStatus, SshConnectionStatus,
};

use super::controls::{RowMenuChoice, render_row_menu};
use super::desktop::{DesktopAccess, OverlayMode, button_rect, render_button};
use super::layout::{Columns, HEADER_ROW_HEIGHT, ROW_HEIGHT};
use crate::text::single_line_job;
use crate::theme;

const COLUMN_GUTTER: f32 = 18.0;
const HISTORY_PREVIEW_LIMIT: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct HostRowInteraction {
    pub(super) select: bool,
    pub(super) connect: bool,
    pub(super) toggle_expand: bool,
    /// An item picked from the row's context menu.
    pub(super) menu: Option<RowMenuChoice>,
}

pub(super) struct HostRowRenderContext<'a> {
    pub(super) width: f32,
    pub(super) host: &'a RemoteHost,
    pub(super) summary: &'a RemoteHostConnectionSummary,
    pub(super) is_selected: bool,
    pub(super) is_expanded: bool,
    pub(super) columns: &'a Columns,
    pub(super) now_secs: i64,
    pub(super) desktop: DesktopAccess,
    pub(super) mode: OverlayMode,
}

struct HostRowLayout {
    row: Rect,
    chevron: Rect,
    body: Rect,
}

pub(super) fn render_column_headers(ui: &mut Ui, width: f32, columns: &Columns) {
    let rect = ui.allocate_space(Vec2::new(width, HEADER_ROW_HEIGHT)).1;
    let painter = ui.painter_at(rect);
    let y = rect.center().y;
    let x = rect.min.x;
    let font = FontId::monospace(10.0);
    let color = theme::FG_DIM();
    let underline_stroke = Stroke::new(1.0_f32, theme::alpha(theme::ACCENT(), 40));
    let headers = [
        ("Alias", columns.alias),
        ("IPv4", columns.ipv4),
        ("Tags", columns.tags),
        ("Hostname", columns.hostname),
        ("On", columns.status),
        ("Last seen", columns.last_seen),
    ];

    for (label, column_x) in headers {
        let text_rect = painter.text(
            Pos2::new(x + column_x, y),
            egui::Align2::LEFT_CENTER,
            label,
            font.clone(),
            color,
        );
        painter.line_segment(
            [
                Pos2::new(text_rect.min.x, text_rect.max.y + 1.0),
                Pos2::new(text_rect.max.x, text_rect.max.y + 1.0),
            ],
            underline_stroke,
        );
    }
}

pub(super) fn render_host_row(ui: &mut Ui, row: &HostRowRenderContext<'_>) -> HostRowInteraction {
    let layout = host_row_layout(ui, row.width, row.columns);
    let mut interaction = host_row_interaction(ui, &layout, host_row_id(row.host), row);

    paint_row_background(ui, layout.row, interaction, row.is_selected);
    paint_host_row_contents(ui, &layout, row);
    let at_row = row.is_selected || ui.rect_contains_pointer(layout.row);
    let button = row.desktop.button(row.mode, at_row);
    if let Some(choice) = button.and_then(|button| render_button(ui, layout.row, host_row_id(row.host), button)) {
        interaction.select = true;
        interaction.menu = Some(choice);
    }

    interaction
}

pub(super) fn render_host_details(
    ui: &mut Ui,
    width: f32,
    host: &RemoteHost,
    summary: &RemoteHostConnectionSummary,
    now_secs: i64,
) {
    egui::Frame::new()
        .fill(details_fill())
        .stroke(Stroke::new(1.0_f32, details_stroke()))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                render_status_badge(ui, summary.current_status());
                ui.label(
                    RichText::new(host.display_target())
                        .font(FontId::monospace(11.5))
                        .color(theme::FG_SOFT()),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(session_count_text(summary))
                            .font(FontId::monospace(10.5))
                            .color(theme::FG_DIM()),
                    );
                });
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                render_meta_badge(ui, format!("source {}", host.sources.label()), theme::ACCENT());
                render_meta_badge(
                    ui,
                    format!("network {}", host.status.label()),
                    status_color(host.status),
                );
                if let Some(hostname) = host.hostname.as_deref() {
                    render_meta_badge(ui, hostname.to_string(), theme::FG_SOFT());
                }
                if let Some(os) = host.os.as_deref() {
                    render_meta_badge(ui, os.to_string(), theme::FG_DIM());
                }
            });

            ui.add_space(8.0);
            ui.label(
                RichText::new("Connection history")
                    .font(FontId::monospace(10.5))
                    .color(theme::FG_DIM()),
            );
            ui.add_space(4.0);

            if summary.history.is_empty() {
                ui.label(
                    RichText::new("No SSH sessions opened from this board yet.")
                        .font(FontId::monospace(10.5))
                        .color(theme::FG_DIM()),
                );
                return;
            }

            for entry in summary.history.iter().take(HISTORY_PREVIEW_LIMIT) {
                render_history_entry(ui, entry, now_secs);
            }

            let remaining = summary.history.len().saturating_sub(HISTORY_PREVIEW_LIMIT);
            if remaining > 0 {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("+{remaining} older session(s)"))
                        .font(FontId::monospace(10.5))
                        .color(theme::FG_DIM()),
                );
            }
        });
}

pub(super) fn paint_empty(ui: &mut Ui, message: &str) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(message).color(theme::FG_DIM()).size(13.0));
    });
}

fn render_tags(painter: &egui::Painter, pos: Pos2, tags: &[String], font: &FontId, max_x: f32) {
    if tags.is_empty() {
        return;
    }

    render_layout_job(painter, pos, tags_layout_job(tags, font, max_x - pos.x));
}

fn host_row_layout(ui: &mut Ui, width: f32, columns: &Columns) -> HostRowLayout {
    let row = ui.allocate_space(Vec2::new(width, ROW_HEIGHT)).1;
    let chevron = Rect::from_min_max(
        Pos2::new(row.min.x + columns.alias - 4.0, row.min.y),
        Pos2::new(row.min.x + columns.alias + 12.0, row.max.y),
    );

    HostRowLayout {
        body: Rect::from_min_max(Pos2::new(chevron.max.x + 4.0, row.min.y), row.max),
        row,
        chevron,
    }
}

/// Widget ids follow the host, not its position in the filtered list: the
/// context menu persists across frames, and typing in the filter or a catalog
/// refresh would otherwise move another host under an open menu.
pub(super) fn host_row_id(host: &RemoteHost) -> egui::Id {
    egui::Id::unique((
        "remote_host_row",
        host.label.as_str(),
        host.ssh_connection.host.as_str(),
        host.ssh_connection.port,
        host.ssh_connection.user.as_deref(),
    ))
}

fn host_row_spoken(host: &RemoteHost) -> String {
    format!("{} ({}, {})", host.label, host.sources.label(), host.status.label())
}

fn host_row_interaction(
    ui: &mut Ui,
    layout: &HostRowLayout,
    row_id: egui::Id,
    row: &HostRowRenderContext<'_>,
) -> HostRowInteraction {
    // The whole painted row answers a right click, including the gaps around
    // the chevron; it is created first so the chevron and body stay on top
    // for primary clicks.
    let row_response = ui.interact(layout.row, row_id.with("row"), Sense::click());
    let chevron_response = ui.interact(layout.chevron, row_id.with("expand"), Sense::click());
    chevron_response.widget_info(|| {
        let label = if row.is_expanded {
            format!("Collapse {} details", row.host.label)
        } else {
            format!("Expand {} details", row.host.label)
        };
        egui::WidgetInfo::labeled(egui::Role::Button, true, label)
    });
    let body_response = ui.interact(layout.body, row_id.with("click"), Sense::click());
    body_response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, row.is_selected, host_row_spoken(row.host))
    });
    let menu = render_row_menu(
        ui,
        &row_response,
        &[&body_response, &chevron_response],
        row.host.sources.machines_file,
        row.desktop,
    );

    HostRowInteraction {
        // A right click anywhere on the row selects the host its menu is about.
        select: chevron_response.clicked()
            || body_response.clicked()
            || body_response.secondary_clicked()
            || chevron_response.secondary_clicked()
            || row_response.secondary_clicked(),
        connect: !chevron_response.clicked()
            && (body_response.double_clicked() || (body_response.clicked() && row.is_selected)),
        toggle_expand: chevron_response.clicked(),
        menu,
    }
}

fn paint_row_background(ui: &mut Ui, row_rect: Rect, interaction: HostRowInteraction, is_selected: bool) {
    if is_selected {
        ui.painter_at(row_rect)
            .rect_filled(row_rect, CornerRadius::same(4), selected_row_fill());
        return;
    }

    if interaction.select || ui.rect_contains_pointer(row_rect) {
        ui.painter_at(row_rect)
            .rect_filled(row_rect, CornerRadius::same(4), hover_row_fill());
    }
}

fn paint_host_row_contents(ui: &mut Ui, layout: &HostRowLayout, row: &HostRowRenderContext<'_>) {
    let painter = ui.painter_at(layout.row);
    let y = layout.row.center().y;
    let x = layout.row.min.x;
    let mono = FontId::monospace(12.0);
    let mono_sm = FontId::monospace(11.0);

    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(x + 4.0, layout.row.min.y + 5.0),
            Vec2::new(3.0, ROW_HEIGHT - 10.0),
        ),
        CornerRadius::same(2),
        status_color(row.host.status),
    );
    painter.text(
        layout.chevron.center(),
        egui::Align2::CENTER_CENTER,
        if row.is_expanded { "v" } else { ">" },
        mono_sm.clone(),
        if row.summary.total_sessions() > 0 || row.is_expanded {
            theme::FG_SOFT()
        } else {
            theme::FG_DIM()
        },
    );
    painter.text(
        Pos2::new(layout.body.min.x, y),
        egui::Align2::LEFT_CENTER,
        &row.host.label,
        mono.clone(),
        alias_color(row.host.status),
    );

    paint_row_columns(&painter, x, y, &mono_sm, row, button_rect(layout.row).min.x);
}

fn paint_row_columns(
    painter: &egui::Painter,
    x: f32,
    y: f32,
    mono_sm: &FontId,
    row: &HostRowRenderContext<'_>,
    end: f32,
) {
    let ip = row.host.ips.first().map_or("-", String::as_str);
    painter.text(
        Pos2::new(x + row.columns.ipv4, y),
        egui::Align2::LEFT_CENTER,
        ip,
        mono_sm.clone(),
        theme::FG_SOFT(),
    );

    render_tags(
        painter,
        Pos2::new(x + row.columns.tags, y),
        &row.host.tags,
        mono_sm,
        x + row.columns.hostname - COLUMN_GUTTER,
    );

    let hostname = row.host.hostname.as_deref().unwrap_or("-");
    render_truncated_text(
        painter,
        Pos2::new(x + row.columns.hostname, y),
        hostname,
        mono_sm,
        theme::FG_DIM(),
        x + row.columns.status - COLUMN_GUTTER,
    );

    let (network_status_text, network_status_color) = status_text(row.host.status);
    painter.text(
        Pos2::new(x + row.columns.status, y),
        egui::Align2::LEFT_CENTER,
        network_status_text,
        mono_sm.clone(),
        network_status_color,
    );

    let last_seen_display = row
        .host
        .last_seen_secs
        .map_or_else(|| "-".to_string(), |secs| format_relative_time(secs, row.now_secs));
    render_truncated_text(
        painter,
        Pos2::new(x + row.columns.last_seen, y),
        &last_seen_display,
        mono_sm,
        theme::FG_DIM(),
        end - 6.0,
    );
}

fn render_status_badge(ui: &mut Ui, status: Option<SshConnectionStatus>) {
    let (label, color) = match status {
        Some(SshConnectionStatus::Connecting) => ("Connecting", theme::PALETTE_YELLOW()),
        Some(SshConnectionStatus::Reconnecting) => ("Reconnecting", theme::PALETTE_YELLOW()),
        Some(SshConnectionStatus::Connected) => ("Connected", theme::PALETTE_GREEN()),
        Some(SshConnectionStatus::Disconnected) => ("Disconnected", theme::PALETTE_RED()),
        None => ("No live session", theme::FG_DIM()),
    };

    egui::Frame::new()
        .fill(theme::alpha(color, 24))
        .stroke(Stroke::new(1.0_f32, theme::alpha(color, 120)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(label).font(FontId::monospace(10.0)).color(color));
        });
}

fn render_meta_badge(ui: &mut Ui, text: String, color: Color32) {
    egui::Frame::new()
        .fill(theme::alpha(theme::BG_ELEVATED(), 170))
        .stroke(Stroke::new(1.0_f32, theme::alpha(color, 70)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(FontId::monospace(10.0)).color(color));
        });
}

fn render_history_entry(ui: &mut Ui, entry: &RemoteHostConnectionHistoryEntry, now_secs: i64) {
    ui.horizontal(|ui| {
        let status_color = match entry.status {
            SshConnectionStatus::Connecting | SshConnectionStatus::Reconnecting => theme::PALETTE_YELLOW(),
            SshConnectionStatus::Connected => theme::PALETTE_GREEN(),
            SshConnectionStatus::Disconnected => theme::PALETTE_RED(),
        };
        ui.colored_label(status_color, "•");
        ui.label(
            RichText::new(format_relative_millis(entry.launched_at_millis, now_secs))
                .font(FontId::monospace(10.5))
                .color(theme::FG_DIM()),
        );
        ui.label(
            RichText::new(&entry.panel_title)
                .font(FontId::monospace(10.5))
                .color(theme::FG_SOFT()),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(&entry.workspace_name)
                    .font(FontId::monospace(10.0))
                    .color(theme::FG_DIM()),
            );
        });
    });
}

fn render_truncated_text(painter: &egui::Painter, pos: Pos2, text: &str, font: &FontId, color: Color32, max_x: f32) {
    if text.is_empty() {
        return;
    }

    let mut job = single_line_job(max_x - pos.x);
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        },
    );
    render_layout_job(painter, pos, job);
}

fn render_layout_job(painter: &egui::Painter, pos: Pos2, job: LayoutJob) {
    let max_width = job.wrap.max_width.max(0.0);
    if max_width <= 0.0 || job.text.is_empty() {
        return;
    }

    let galley = painter.layout_job(job);
    let text_pos = Pos2::new(pos.x, pos.y - galley.size().y * 0.5);
    painter.galley(text_pos, galley, Color32::TRANSPARENT);
}

fn tags_layout_job(tags: &[String], font: &FontId, max_width: f32) -> LayoutJob {
    let mut job = single_line_job(max_width);

    for (index, tag) in tags.iter().enumerate() {
        if index > 0 {
            job.append(
                ",",
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color: theme::FG_DIM(),
                    ..Default::default()
                },
            );
        }
        job.append(
            tag,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: tag_color(tag),
                ..Default::default()
            },
        );
    }

    job
}

fn format_relative_time(epoch_secs: i64, now_secs: i64) -> String {
    let delta = now_secs.saturating_sub(epoch_secs);

    if delta < 0 {
        "-".to_string()
    } else if delta < 60 {
        "just now".to_string()
    } else if delta < 3600 {
        format!("{} min ago", delta / 60)
    } else if delta < 86400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86400)
    }
}

fn format_relative_millis(epoch_millis: i64, now_secs: i64) -> String {
    if epoch_millis <= 0 {
        return "-".to_string();
    }

    format_relative_time(epoch_millis / 1000, now_secs)
}

fn session_count_text(summary: &RemoteHostConnectionSummary) -> String {
    match (summary.live_sessions(), summary.total_sessions()) {
        (0, 0) => "0 sessions".to_string(),
        (live, total) => format!("{live} live / {total} total"),
    }
}

const DARK_TAG_COLORS: [Color32; 8] = [
    Color32::from_rgb(249, 226, 175),
    Color32::from_rgb(137, 180, 250),
    Color32::from_rgb(166, 227, 161),
    Color32::from_rgb(243, 139, 168),
    Color32::from_rgb(202, 151, 234),
    Color32::from_rgb(102, 212, 214),
    Color32::from_rgb(233, 190, 109),
    Color32::from_rgb(147, 187, 255),
];

const LIGHT_TAG_COLORS: [Color32; 8] = [
    Color32::from_rgb(223, 142, 29),
    Color32::from_rgb(30, 102, 245),
    Color32::from_rgb(64, 160, 43),
    Color32::from_rgb(210, 15, 57),
    Color32::from_rgb(136, 57, 239),
    Color32::from_rgb(4, 165, 229),
    Color32::from_rgb(220, 138, 120),
    Color32::from_rgb(114, 135, 253),
];

fn tag_color(tag: &str) -> Color32 {
    let hash = tag
        .bytes()
        .fold(0_u32, |acc, byte| acc.wrapping_mul(31).wrapping_add(u32::from(byte)));
    let colors = match theme::current_theme() {
        theme::ResolvedTheme::Dark => &DARK_TAG_COLORS,
        theme::ResolvedTheme::Light => &LIGHT_TAG_COLORS,
    };
    colors[(hash as usize) % colors.len()]
}

fn status_color(status: RemoteHostStatus) -> Color32 {
    match status {
        RemoteHostStatus::Online => theme::PALETTE_GREEN(),
        RemoteHostStatus::Offline => theme::PALETTE_RED(),
        RemoteHostStatus::Unknown => theme::FG_DIM(),
    }
}

fn alias_color(status: RemoteHostStatus) -> Color32 {
    match status {
        RemoteHostStatus::Online => theme::PALETTE_GREEN(),
        RemoteHostStatus::Offline => theme::PALETTE_YELLOW(),
        RemoteHostStatus::Unknown => theme::FG_SOFT(),
    }
}

fn status_text(status: RemoteHostStatus) -> (&'static str, Color32) {
    match status {
        RemoteHostStatus::Online => ("yes", theme::PALETTE_GREEN()),
        RemoteHostStatus::Offline => ("no", theme::PALETTE_RED()),
        RemoteHostStatus::Unknown => ("-", theme::FG_DIM()),
    }
}

fn selected_row_fill() -> Color32 {
    match theme::current_theme() {
        theme::ResolvedTheme::Dark => theme::alpha(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28), 200),
        theme::ResolvedTheme::Light => theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.20),
    }
}

fn hover_row_fill() -> Color32 {
    match theme::current_theme() {
        theme::ResolvedTheme::Dark => theme::alpha(theme::PANEL_BG_ALT(), 120),
        theme::ResolvedTheme::Light => theme::blend(theme::PANEL_BG(), theme::ACCENT(), 0.07),
    }
}

fn details_fill() -> Color32 {
    match theme::current_theme() {
        theme::ResolvedTheme::Dark => theme::alpha(theme::PANEL_BG_ALT(), 150),
        theme::ResolvedTheme::Light => theme::blend(theme::BG_ELEVATED(), theme::PANEL_BG_ALT(), 0.55),
    }
}

fn details_stroke() -> Color32 {
    match theme::current_theme() {
        theme::ResolvedTheme::Dark => theme::alpha(theme::BORDER_SUBTLE(), 160),
        theme::ResolvedTheme::Light => theme::BORDER_SUBTLE(),
    }
}

#[cfg(test)]
mod tests {
    use horizon_core::{RemoteHostSources, SshConnection};

    use super::*;

    #[test]
    fn row_ids_follow_the_host_identity_rather_than_the_row_index() {
        let host = |label: &str, port: Option<u16>| RemoteHost {
            label: label.to_string(),
            ssh_connection: SshConnection {
                host: "127.0.0.1".to_string(),
                port,
                ..SshConnection::default()
            },
            sources: RemoteHostSources::default(),
            status: RemoteHostStatus::Unknown,
            last_seen_secs: None,
            os: None,
            hostname: None,
            tags: Vec::new(),
            ips: Vec::new(),
            default_folder: None,
            machine_facts: None,
        };
        assert_eq!(
            host_row_id(&host("live-a", Some(22429))),
            host_row_id(&host("live-a", Some(22429)))
        );
        assert_ne!(
            host_row_id(&host("live-a", Some(22429))),
            host_row_id(&host("live-b", Some(22429)))
        );
        assert_ne!(
            host_row_id(&host("live-a", Some(22429))),
            host_row_id(&host("live-a", Some(22431)))
        );
        assert_eq!(
            host_row_spoken(&host("live-a", Some(22429))),
            "live-a (Manual, Unknown)"
        );
    }

    #[test]
    fn tags_layout_job_uses_single_line_ellipsis_and_preserves_tag_colors() {
        let tags = vec!["tag:cuda".to_string(), "tag:node".to_string()];
        let font = FontId::monospace(11.0);

        let job = tags_layout_job(&tags, &font, 120.0);

        assert_eq!(job.text, "tag:cuda,tag:node");
        assert_eq!(job.sections.len(), 3);
        assert_eq!(job.sections[0].format.color, tag_color("tag:cuda"));
        assert_eq!(job.sections[1].format.color, theme::FG_DIM());
        assert_eq!(job.sections[2].format.color, tag_color("tag:node"));
        assert!(!job.break_on_newline);
        assert!((job.wrap.max_width - 120.0).abs() < f32::EPSILON);
        assert_eq!(job.wrap.max_rows, 1);
        assert!(job.wrap.break_anywhere);
        assert_eq!(job.wrap.overflow_character, Some('\u{2026}'));
    }
}
