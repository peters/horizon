//! Details toggle tool in the panel head and the overlay details drawer
//! rendered directly below the head without resizing the panel body.

use std::path::Path;
use std::sync::Arc;

use egui::{Color32, CursorIcon, FontId, Galley, Painter, Pos2, Rect, Role, Sense, Stroke, Ui, WidgetInfo, pos2};
use horizon_core::{PanelId, PanelKind};

use crate::text::single_line_job;
use crate::theme;
use crate::typeface::{self, Weight};

use super::super::util::format_compact_count;
use super::context::CONTEXT_DETAILS_TOOLTIP;
use super::head::PanelHead;
use super::tool::{HeadToolStyle, TOOL_PAD_X, head_tool_hover_fill, paint_head_tool, paint_more_glyph};
use super::warning::warning_color;

const DRAWER_PAD_Y: f32 = 10.0;
const PAIR_GAP_X: f32 = 28.0;
const LINE_GAP_Y: f32 = 8.0;
const LABEL_VALUE_GAP_Y: f32 = 1.0;
const LABEL_FONT_SIZE: f32 = 11.5;
const VALUE_FONT_SIZE: f32 = 12.5;

/// Duration (in seconds) that the Session label shows `"Copied"` after clicking.
pub(in crate::app) const COPIED_FEEDBACK_SECS: f64 = 1.5;

/// Outcome of rendering the head's Details tool button.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct DetailsToolOutcome {
    pub toggled: bool,
    pub has_focus: bool,
}

/// Renders the `Details` button in the panel head and wires accessibility.
pub(in crate::app) fn show_details_tool(
    ui: &mut Ui,
    panel_id: PanelId,
    rect: Rect,
    show_word: bool,
    is_open: bool,
    boost: f32,
    interactive: bool,
) -> DetailsToolOutcome {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("panel_details_toggle", panel_id.0)),
        if interactive { Sense::click() } else { Sense::hover() },
    );
    response.widget_info(|| WidgetInfo::selected(Role::Button, interactive, is_open, "Details"));
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_expanded(is_open));

    let hovered = interactive && response.hovered();
    let focused = interactive && response.has_focus();
    let color = if is_open {
        theme::ACCENT()
    } else if hovered || focused {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    let bg_fill = hovered.then(head_tool_hover_fill);

    paint_head_tool(
        &ui.painter_at(rect),
        rect,
        HeadToolStyle {
            scale: boost,
            pad_x: TOOL_PAD_X,
            show_word,
            bg_fill,
            focused,
            glyph_color: color,
            word_color: color,
        },
        Some("Details"),
        paint_more_glyph,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    DetailsToolOutcome {
        toggled: interactive && response.clicked(),
        has_focus: focused,
    }
}

/// Background fill of the Details drawer in the active theme.
#[must_use]
pub(in crate::app) fn drawer_fill() -> Color32 {
    let factor = match theme::current_theme() {
        theme::ResolvedTheme::Dark => 0.10,
        theme::ResolvedTheme::Light => 0.08,
    };
    theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), factor)
}

/// Muted label color inside the Details drawer (>= 4.5:1 on [`drawer_fill`] in both themes).
#[must_use]
pub(in crate::app) fn drawer_label_color() -> Color32 {
    match theme::current_theme() {
        theme::ResolvedTheme::Dark => theme::blend(theme::FG_SOFT(), theme::FG_DIM(), 0.30),
        theme::ResolvedTheme::Light => theme::FG_SOFT(),
    }
}

/// Primary value color inside the Details drawer.
#[must_use]
pub(in crate::app) fn drawer_value_color() -> Color32 {
    theme::FG()
}

/// Inputs used to assemble the real key/value pairs for an open Details drawer.
pub(in crate::app) struct DetailsCollectInput<'a> {
    pub title: &'a str,
    pub kind: PanelKind,
    pub cwd: Option<&'a Path>,
    pub home_dir: Option<&'a Path>,
    pub is_mirror: bool,
    pub mirror_device_name: Option<&'a str>,
    pub ssh_host: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub copied_active: bool,
    pub history_size: usize,
    pub scrollback_limit: usize,
    /// The context size and prompt cache state of an agent panel, already formatted.
    pub context: Option<&'a str>,
    /// The cumulative session tokens of a local agent panel.
    pub tokens: Option<DetailsPair>,
    /// What is known about the compactions of an agent, with the notes that explain a warning.
    pub agent_context: Vec<DetailsPair>,
    /// The helpers (subagents) of an agent session, when any have been observed.
    pub helpers: Option<DetailsPair>,
}

/// Single label/value pair displayed in the Details drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct DetailsPair {
    pub label: &'static str,
    pub value: String,
    pub monospace: bool,
    pub copy_value: Option<String>,
    pub tooltip: Option<String>,
    /// Whether the pair tells the person that something is wrong; it is drawn in the caution color.
    pub warns: bool,
    /// Whether the pair is a sentence on its own row below the pairs: a heading and a text that wraps.
    pub note: bool,
    /// Whether the pair spans the full drawer width with wrapping value lines and a normal label.
    pub multiline: bool,
}

impl DetailsPair {
    /// A pair with a proportional value and nothing to copy.
    #[must_use]
    pub(in crate::app) fn plain(label: &'static str, value: String) -> Self {
        Self {
            label,
            value,
            monospace: false,
            copy_value: None,
            tooltip: None,
            warns: false,
            note: false,
            multiline: false,
        }
    }
}

/// Formats a filesystem path with `~` when it lies inside `home_dir`.
#[must_use]
pub(in crate::app) fn abbreviate_home_path(path: &Path, home_dir: Option<&Path>) -> String {
    if let Some(home) = home_dir {
        if path == home {
            return "~".to_owned();
        }
        if let Ok(rel) = path.strip_prefix(home) {
            return format!("~/{}", rel.display());
        }
    }
    path.display().to_string()
}

/// Collects only the pairs that Horizon actually knows for a panel.
#[must_use]
pub(in crate::app) fn collect_panel_details(input: &DetailsCollectInput<'_>) -> Vec<DetailsPair> {
    let mut pairs = Vec::with_capacity(7);

    let title = input.title.trim();
    if !title.is_empty() {
        pairs.push(DetailsPair {
            tooltip: Some(title.to_owned()),
            ..DetailsPair::plain("Panel", title.to_owned())
        });
    }

    pairs.push(DetailsPair::plain("Kind", input.kind.display_name().to_owned()));

    if let Some(cwd) = input.cwd {
        let home = (!input.is_mirror).then_some(input.home_dir).flatten();
        let formatted = abbreviate_home_path(cwd, home);
        if !formatted.is_empty() {
            pairs.push(DetailsPair::plain("Folder", formatted));
        }
    }

    let machine = if input.is_mirror {
        input.mirror_device_name.map(str::trim).filter(|s| !s.is_empty())
    } else if input.kind == PanelKind::Ssh {
        input.ssh_host.map(str::trim).filter(|s| !s.is_empty())
    } else {
        Some("This device")
    };
    if let Some(machine) = machine {
        pairs.push(DetailsPair::plain("Machine", machine.to_owned()));
    }

    if let Some(session_id) = input.session_id.map(str::trim).filter(|s| !s.is_empty()) {
        pairs.push(DetailsPair {
            monospace: true,
            copy_value: Some(session_id.to_owned()),
            tooltip: Some("Copy session id".to_owned()),
            ..DetailsPair::plain(
                if input.copied_active { "Copied" } else { "Session" },
                session_id.to_owned(),
            )
        });
    }

    if let Some(context) = input.context {
        pairs.push(DetailsPair {
            tooltip: Some(CONTEXT_DETAILS_TOOLTIP.to_owned()),
            ..DetailsPair::plain("Context", context.to_owned())
        });
    }

    if let Some(tokens) = &input.tokens {
        pairs.push(tokens.clone());
    }

    let (notes, agent_pairs): (Vec<_>, Vec<_>) = input.agent_context.iter().cloned().partition(|pair| pair.note);
    pairs.extend(agent_pairs);

    let mut multiline_helpers = None;
    if let Some(helpers) = &input.helpers {
        if helpers.multiline {
            multiline_helpers = Some(helpers.clone());
        } else {
            pairs.push(helpers.clone());
        }
    }

    if input.scrollback_limit > 0 {
        pairs.push(DetailsPair::plain(
            "Terminal history",
            format!(
                "{} of {} lines",
                format_compact_count(input.history_size),
                format_compact_count(input.scrollback_limit)
            ),
        ));
    }

    if let Some(helpers) = multiline_helpers {
        pairs.push(helpers);
    }

    pairs.extend(notes);
    pairs
}

struct PlacedPair {
    pair: DetailsPair,
    label_galley: Arc<Galley>,
    value_galley: Arc<Galley>,
    label_pos: Pos2,
    value_pos: Pos2,
    rect: Rect,
}

/// Pre-laid-out Details drawer ready to be painted over the panel body.
pub(in crate::app) struct PreparedDetailsDrawer {
    pub rect: Rect,
    pairs: Vec<PlacedPair>,
}

/// Outcome of painting and interacting with an open Details drawer.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::app) struct DetailsDrawerOutcome {
    pub interacted: bool,
    pub copied_session_id: bool,
}

struct DrawerTypography {
    label_font: FontId,
    value_font: FontId,
    mono_font: FontId,
    label_color: Color32,
    value_color: Color32,
    warn_color: Color32,
}

fn layout_details_pair(
    painter: &Painter,
    pair: &DetailsPair,
    content_width: f32,
    style: &DrawerTypography,
) -> (Arc<Galley>, Arc<Galley>) {
    let mut label_job = single_line_job(content_width);
    let effective_label_color = if pair.label == "Copied" {
        theme::ACCENT()
    } else {
        style.label_color
    };
    let label_format = if pair.note {
        typeface::format(&style.value_font, style.warn_color, Weight::Semibold)
    } else {
        typeface::format(&style.label_font, effective_label_color, Weight::Regular)
    };
    label_job.append(pair.label, 0.0, label_format);
    let label_galley = painter.layout_job(label_job);

    let mut value_job = if pair.note || pair.multiline {
        egui::text::LayoutJob {
            wrap: egui::text::TextWrapping::wrap_at_width(content_width),
            ..Default::default()
        }
    } else {
        single_line_job(content_width)
    };
    let value_format = if pair.note {
        typeface::format(&style.value_font, theme::FG_SOFT(), Weight::Regular)
    } else if pair.warns {
        typeface::format(&style.value_font, style.warn_color, Weight::Medium)
    } else if pair.monospace {
        egui::TextFormat::simple(style.mono_font.clone(), style.value_color)
    } else {
        typeface::format(&style.value_font, style.value_color, Weight::Medium)
    };
    value_job.append(&pair.value, 0.0, value_format);
    (label_galley, painter.layout_job(value_job))
}

/// Lays out the Details drawer strip directly under `head` inside `panel_rect`.
/// Must only be called when the drawer is open.
#[must_use]
pub(in crate::app) fn prepare_details_drawer(
    painter: &Painter,
    panel_rect: Rect,
    head: PanelHead,
    focused: bool,
    pairs: Vec<DetailsPair>,
) -> PreparedDetailsDrawer {
    let boost = head.boost;
    let border_inset = if focused { 1.5 } else { 1.0 };
    let content_left = panel_rect.min.x + head.pad_x;
    let content_right = panel_rect.max.x - head.pad_x;
    let content_width = (content_right - content_left).max(1.0);
    let drawer_top = head.head_rect.max.y;

    let style = DrawerTypography {
        label_font: FontId::proportional(LABEL_FONT_SIZE * boost),
        value_font: FontId::proportional(VALUE_FONT_SIZE * boost),
        mono_font: FontId::monospace(VALUE_FONT_SIZE * boost),
        label_color: drawer_label_color(),
        value_color: drawer_value_color(),
        warn_color: warning_color(drawer_fill()),
    };
    let pad_y = DRAWER_PAD_Y * boost;
    let pair_gap_x = PAIR_GAP_X * boost;
    let line_gap_y = LINE_GAP_Y * boost;
    let label_value_gap_y = LABEL_VALUE_GAP_Y * boost;

    let mut x = 0.0_f32;
    let mut y = 0.0_f32;
    let mut row_height = 0.0_f32;
    let mut placed = Vec::with_capacity(pairs.len());

    for pair in pairs {
        let (label_galley, value_galley) = layout_details_pair(painter, &pair, content_width, &style);
        let pair_w = label_galley.size().x.max(value_galley.size().x).min(content_width);
        let pair_h = label_galley.size().y + label_value_gap_y + value_galley.size().y;

        // A note or multiline section starts its own row, and nothing stands after it on that row.
        let pair_w = if pair.note || pair.multiline {
            content_width
        } else {
            pair_w
        };
        if x > 0.0 && x + pair_w > content_width {
            y += row_height + line_gap_y;
            x = 0.0;
            row_height = 0.0;
        }

        let label_pos = pos2(content_left + x, drawer_top + pad_y + y);
        let value_pos = pos2(label_pos.x, label_pos.y + label_galley.size().y + label_value_gap_y);
        let rect = Rect::from_min_size(label_pos, egui::vec2(pair_w, pair_h));

        x += pair_w + pair_gap_x;
        row_height = row_height.max(pair_h);

        placed.push(PlacedPair {
            pair,
            label_galley,
            value_galley,
            label_pos,
            value_pos,
            rect,
        });
    }

    let content_height = if placed.is_empty() { 0.0 } else { y + row_height };
    let desired_bottom = drawer_top + pad_y * 2.0 + content_height + 1.0;
    let clamped_bottom = desired_bottom.min(panel_rect.max.y - border_inset).max(drawer_top);
    let rect = Rect::from_min_max(
        pos2(panel_rect.min.x + border_inset, drawer_top),
        pos2(panel_rect.max.x - border_inset, clamped_bottom),
    );

    PreparedDetailsDrawer { rect, pairs: placed }
}

/// Paints the prepared Details drawer over the panel body, swallows pointer
/// input inside its rectangle, and handles the clickable Session copy value.
pub(in crate::app) fn paint_details_drawer(
    ui: &mut Ui,
    panel_id: PanelId,
    prepared: &PreparedDetailsDrawer,
    interactive: bool,
) -> DetailsDrawerOutcome {
    let mut outcome = DetailsDrawerOutcome::default();
    let drawer_rect = prepared.rect;
    if drawer_rect.height() <= 0.0 || drawer_rect.width() <= 0.0 {
        return outcome;
    }

    let bg_response = ui.interact(
        drawer_rect,
        ui.make_persistent_id(("panel_details_drawer_bg", panel_id.0)),
        if interactive {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    if interactive && (bg_response.clicked() || bg_response.drag_started()) {
        outcome.interacted = true;
    }

    let painter = ui.painter_at(drawer_rect);
    painter.rect_filled(drawer_rect, 0.0, drawer_fill());

    // Pixel-snapped 1 px bottom border.
    let ppp = painter.ctx().pixels_per_point().max(1.0);
    let border_y = ((drawer_rect.max.y - 1.0) * ppp).round() / ppp;
    painter.rect_filled(
        Rect::from_min_max(
            pos2(drawer_rect.min.x, border_y),
            pos2(drawer_rect.max.x, border_y + 1.0),
        ),
        0.0,
        theme::BORDER_SUBTLE(),
    );

    for (index, item) in prepared.pairs.iter().enumerate() {
        painter.galley(item.label_pos, Arc::clone(&item.label_galley), Color32::TRANSPARENT);
        painter.galley(item.value_pos, Arc::clone(&item.value_galley), Color32::TRANSPARENT);

        let visible_rect = item.rect.intersect(drawer_rect);
        if !visible_rect.is_positive() {
            continue;
        }

        if let Some(copy_text) = &item.pair.copy_value {
            let value_rect = Rect::from_min_size(item.value_pos, item.value_galley.size()).intersect(drawer_rect);
            let hit_rect = if value_rect.is_positive() {
                value_rect
            } else {
                visible_rect
            };
            let resp = ui.interact(
                hit_rect,
                ui.make_persistent_id(("panel_details_copy_session", panel_id.0)),
                if interactive { Sense::click() } else { Sense::hover() },
            );
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, interactive, "Copy session id"));
            if interactive && resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                let underline_y = hit_rect.max.y;
                painter.line_segment(
                    [pos2(hit_rect.min.x, underline_y), pos2(hit_rect.max.x, underline_y)],
                    Stroke::new(1.0, theme::FG_SOFT()),
                );
            }
            if let Some(tip) = &item.pair.tooltip {
                resp.clone().on_hover_text(tip.as_str());
            }
            if interactive && resp.clicked() {
                ui.ctx().copy_text(copy_text.clone());
                outcome.copied_session_id = true;
                outcome.interacted = true;
            }
        } else {
            let resp = ui.interact(
                visible_rect,
                ui.make_persistent_id(("panel_details_pair", panel_id.0, index)),
                Sense::hover(),
            );
            let spoken = format!("{}: {}", item.pair.label, item.pair.value);
            resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, spoken.as_str()));
            if let Some(tip) = &item.pair.tooltip {
                resp.on_hover_text(tip.as_str());
            }
        }
    }

    outcome
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use horizon_core::PanelKind;

    use egui::{Rect, Ui, pos2};

    use crate::test_egui::{DiscardTextures as _, with_theme};
    use crate::theme::{self, ResolvedTheme};

    use super::{
        DetailsCollectInput, DetailsPair, PanelHead, abbreviate_home_path, collect_panel_details, drawer_fill,
        drawer_label_color, drawer_value_color, prepare_details_drawer,
    };

    #[test]
    fn drawer_label_and_value_meet_wcag_aa_contrast_in_both_themes() {
        for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
            let _guard = with_theme(resolved);
            let bg = drawer_fill();
            let label_ratio = theme::contrast_ratio(drawer_label_color(), bg);
            let value_ratio = theme::contrast_ratio(drawer_value_color(), bg);
            assert!(
                label_ratio >= 4.5,
                "drawer label contrast in {resolved:?} must be >= 4.5:1, got {label_ratio:.2}"
            );
            assert!(
                value_ratio >= 4.5,
                "drawer value contrast in {resolved:?} must be >= 4.5:1, got {value_ratio:.2}"
            );
        }
    }

    #[test]
    fn abbreviate_home_path_replaces_home_prefix_with_tilde() {
        let home = Path::new("/tmp/demo-home");
        assert_eq!(abbreviate_home_path(Path::new("/tmp/demo-home"), Some(home)), "~");
        assert_eq!(
            abbreviate_home_path(Path::new("/tmp/demo-home/projects/demo"), Some(home)),
            "~/projects/demo"
        );
        assert_eq!(
            abbreviate_home_path(Path::new("/tmp/demo-home-other/x"), Some(home)),
            "/tmp/demo-home-other/x"
        );
        assert_eq!(abbreviate_home_path(Path::new("/var/log"), Some(home)), "/var/log");
    }

    #[test]
    fn collect_panel_details_gives_an_agent_panel_its_session_and_context() {
        let home = Path::new("/tmp/demo-home");
        let folder = Path::new("/tmp/demo-home/projects/demo");

        let agent = collect_panel_details(&DetailsCollectInput {
            title: "Review PR",
            kind: PanelKind::Claude,
            cwd: Some(folder),
            home_dir: Some(home),
            is_mirror: false,
            mirror_device_name: None,
            ssh_host: None,
            session_id: Some("sess-abcdef-123456"),
            copied_active: false,
            history_size: 0,
            scrollback_limit: 24_000,
            context: Some("231k tokens, prompt cache ended 12 min ago"),
            tokens: None,
            agent_context: Vec::new(),
            helpers: None,
        });
        let agent_kv: Vec<(&str, &str)> = agent.iter().map(|p| (p.label, p.value.as_str())).collect();
        assert_eq!(
            agent_kv,
            vec![
                ("Panel", "Review PR"),
                ("Kind", "Claude"),
                ("Folder", "~/projects/demo"),
                ("Machine", "This device"),
                ("Session", "sess-abcdef-123456"),
                ("Context", "231k tokens, prompt cache ended 12 min ago"),
                ("Terminal history", "0 of 24k lines"),
            ]
        );
        assert!(
            agent[5]
                .tooltip
                .as_deref()
                .is_some_and(|tip| tip.contains("prompt cache"))
        );
        assert!(agent[4].monospace);
        assert_eq!(agent[4].copy_value.as_deref(), Some("sess-abcdef-123456"));
    }

    #[test]
    fn collect_panel_details_emits_only_real_pairs_per_panel_kind() {
        let home = Path::new("/tmp/demo-home");
        let folder = Path::new("/tmp/demo-home/projects/demo");

        // Shell panel
        let shell = collect_panel_details(&DetailsCollectInput {
            title: "Shell",
            kind: PanelKind::Shell,
            cwd: Some(folder),
            home_dir: Some(home),
            is_mirror: false,
            mirror_device_name: None,
            ssh_host: None,
            session_id: None,
            copied_active: false,
            history_size: 420,
            scrollback_limit: 24_000,
            context: None,
            tokens: None,
            agent_context: Vec::new(),
            helpers: None,
        });
        let shell_kv: Vec<(&str, &str)> = shell.iter().map(|p| (p.label, p.value.as_str())).collect();
        assert_eq!(
            shell_kv,
            vec![
                ("Panel", "Shell"),
                ("Kind", "Shell"),
                ("Folder", "~/projects/demo"),
                ("Machine", "This device"),
                ("Terminal history", "420 of 24k lines"),
            ]
        );

        // SSH panel without folder or session id
        let ssh = collect_panel_details(&DetailsCollectInput {
            title: "prod-box",
            kind: PanelKind::Ssh,
            cwd: None,
            home_dir: Some(home),
            is_mirror: false,
            mirror_device_name: None,
            ssh_host: Some("deploy@prod.example"),
            session_id: None,
            copied_active: false,
            history_size: 1200,
            scrollback_limit: 24_000,
            context: None,
            tokens: None,
            agent_context: Vec::new(),
            helpers: None,
        });
        let ssh_kv: Vec<(&str, &str)> = ssh.iter().map(|p| (p.label, p.value.as_str())).collect();
        assert_eq!(
            ssh_kv,
            vec![
                ("Panel", "prod-box"),
                ("Kind", "SSH"),
                ("Machine", "deploy@prod.example"),
                ("Terminal history", "1.2k of 24k lines"),
            ]
        );

        // Mirrored browser panel without scrollback
        let mirror_browser = collect_panel_details(&DetailsCollectInput {
            title: "Docs",
            kind: PanelKind::Browser,
            cwd: None,
            home_dir: Some(home),
            is_mirror: true,
            mirror_device_name: Some("Studio"),
            ssh_host: None,
            session_id: None,
            copied_active: false,
            history_size: 0,
            scrollback_limit: 0,
            context: None,
            tokens: None,
            agent_context: Vec::new(),
            helpers: None,
        });
        let mb_kv: Vec<(&str, &str)> = mirror_browser.iter().map(|p| (p.label, p.value.as_str())).collect();
        assert_eq!(
            mb_kv,
            vec![("Panel", "Docs"), ("Kind", "Browser"), ("Machine", "Studio")]
        );
    }

    #[test]
    fn agent_context_pairs_follow_the_context_and_their_notes_stand_last() {
        let note = DetailsPair {
            warns: true,
            note: true,
            ..DetailsPair::plain("This session compacts often", "Why".to_owned())
        };
        let pairs = collect_panel_details(&DetailsCollectInput {
            title: "Import order",
            kind: PanelKind::Claude,
            cwd: None,
            home_dir: None,
            is_mirror: false,
            mirror_device_name: None,
            ssh_host: None,
            session_id: None,
            copied_active: false,
            history_size: 0,
            scrollback_limit: 24_000,
            context: Some("142k tokens"),
            tokens: Some(DetailsPair::plain("Tokens", "41.2M (1.9M new)".to_owned())),
            agent_context: vec![note, DetailsPair::plain("Compacts", "every 10 requests".to_owned())],
            helpers: None,
        });
        let labels: Vec<&str> = pairs.iter().map(|pair| pair.label).collect();
        assert_eq!(
            labels,
            [
                "Panel",
                "Kind",
                "Machine",
                "Context",
                "Tokens",
                "Compacts",
                "Terminal history",
                "This session compacts often"
            ]
        );
    }

    #[test]
    fn a_note_wraps_on_its_own_row_inside_the_drawer() {
        let ctx = egui::Context::default();
        let draw = |ui: &mut Ui| {
            let painter = ui.painter();
            let panel = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(340.0, 400.0));
            let head = PanelHead::for_rect(panel, true);
            let note = DetailsPair {
                warns: true,
                note: true,
                ..DetailsPair::plain("A note", "a text that needs more than one row ".repeat(4))
            };
            let prepared = prepare_details_drawer(
                painter,
                panel,
                head,
                false,
                vec![DetailsPair::plain("Kind", "Claude".to_owned()), note],
            );
            let [pair, note] = prepared.pairs.as_slice() else {
                panic!("two pairs");
            };
            assert!(note.label_pos.y >= pair.rect.max.y, "the note starts its own row");
            assert!((note.label_pos.x - pair.label_pos.x).abs() <= f32::EPSILON);
            assert!(note.value_galley.rows.len() > 1 && note.rect.max.x <= panel.max.x);
            assert!(prepared.rect.max.y >= note.rect.max.y);
        };
        let _ = ctx.run_ui(egui::RawInput::default(), draw).discard_textures();
    }
}
