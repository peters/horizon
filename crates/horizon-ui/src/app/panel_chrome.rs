use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2};
use horizon_core::{AgentStatus, PanelId, PanelKind, SshConnectionStatus, agent_definition};

use crate::theme;

mod badges;
mod titlebar;
pub(super) mod view_toggle;

pub(super) use titlebar::{panel_title_content_rect, show_inline_rename_editor, view_toggle_bounds};
pub(super) use view_toggle::{
    ViewToggleChrome, ViewToggleGalleyCache, layout_view_toggle, paint_view_toggle, segment_tooltip,
};

#[derive(Clone, Copy)]
pub(super) struct PanelChrome<'a> {
    pub panel_id: PanelId,
    pub kind: PanelKind,
    pub agent_status: AgentStatus,
    pub panel_rect: Rect,
    pub titlebar_rect: Rect,
    pub close_rect: Rect,
    pub title: Option<&'a str>,
    pub history_size: usize,
    pub scrollback_limit: usize,
    pub focused: bool,
    pub close_hovered: bool,
    pub workspace_accent: Option<Color32>,
    pub ssh_status: Option<SshConnectionStatus>,
    pub ssh_status_attempt: Option<u32>,
    /// Current agent session id; when `Some` a short-id badge is painted in
    /// the titlebar so the panel can be matched against rebind/resume lists.
    pub session_id: Option<&'a str>,
    /// Reserved width for the Conversation | Terminal toggle, including its
    /// right gap, or `0.0` when the toggle is not shown.
    pub view_toggle_width: f32,
}

impl PanelChrome<'_> {
    /// Leftmost titlebar control: badges and the title stop left of this.
    fn controls_anchor(&self) -> Rect {
        if cfg!(target_os = "linux") {
            // Reserve the casting control beside the close button.
            self.close_rect.translate(egui::vec2(-26.0, 0.0))
        } else {
            self.close_rect
        }
    }
}

fn panel_accent(workspace_accent: Option<Color32>, focused: bool) -> Color32 {
    workspace_accent.unwrap_or(if focused {
        theme::ACCENT()
    } else {
        theme::BORDER_STRONG()
    })
}

fn panel_chrome_accent(kind: PanelKind, workspace_accent: Option<Color32>, focused: bool) -> Color32 {
    if kind == PanelKind::Ssh {
        return theme::alpha(Color32::from_rgb(250, 179, 135), if focused { 220 } else { 170 });
    }
    panel_accent(workspace_accent, focused)
}

fn panel_fill(accent: Color32, focused: bool) -> Color32 {
    theme::blend(theme::PANEL_BG(), accent, if focused { 0.06 } else { 0.0 })
}

fn panel_border_stroke(accent: Color32, focused: bool) -> Stroke {
    Stroke::new(
        if focused { 1.8_f32 } else { 1.2_f32 },
        theme::panel_border(accent, focused),
    )
}

fn panel_titlebar_fill(accent: Color32, focused: bool) -> Color32 {
    theme::blend(theme::PANEL_BG_ALT(), accent, if focused { 0.28 } else { 0.10 })
}

fn focus_ring_stroke(accent: Color32, focused: bool) -> Option<Stroke> {
    focused.then(|| Stroke::new(3.0_f32, theme::alpha(theme::blend(theme::ACCENT(), accent, 0.35), 56)))
}

fn title_focus_indicator_rect(titlebar_rect: Rect) -> Rect {
    Rect::from_min_size(
        Pos2::new(titlebar_rect.min.x + 12.0, titlebar_rect.max.y - 4.0),
        Vec2::new(44.0, 2.5),
    )
}

pub(super) fn panel_kind_icon(kind: PanelKind, workspace_color: Color32, focused: bool) -> (&'static str, Color32) {
    if let Some(definition) = agent_definition(kind) {
        let [r, g, b] = definition.accent_rgb;
        return (
            definition.icon_label,
            panel_kind_label_color(Color32::from_rgb(r, g, b), focused),
        );
    }

    match kind {
        PanelKind::Shell | PanelKind::Command => (">_", panel_kind_label_color(workspace_color, focused)),
        PanelKind::Ssh => ("SSH", panel_kind_label_color(theme::PALETTE_YELLOW(), focused)),
        PanelKind::Browser => ("WEB", panel_kind_label_color(theme::PALETTE_CYAN(), focused)),
        PanelKind::Device => ("VNC", panel_kind_label_color(theme::PALETTE_CYAN(), focused)),
        PanelKind::Codex
        | PanelKind::Claude
        | PanelKind::OpenCode
        | PanelKind::Agy
        | PanelKind::KiloCode
        | PanelKind::Pi
        | PanelKind::Grok => {
            unreachable!()
        }
    }
}

fn panel_kind_label_color(base: Color32, focused: bool) -> Color32 {
    let adjusted = match theme::current_theme() {
        theme::ResolvedTheme::Dark => base,
        theme::ResolvedTheme::Light => theme::ensure_terminal_text_contrast(base, theme::PANEL_BG_ALT()),
    };
    let alpha = match theme::current_theme() {
        theme::ResolvedTheme::Dark => {
            if focused {
                220
            } else {
                120
            }
        }
        theme::ResolvedTheme::Light => {
            if focused {
                255
            } else {
                228
            }
        }
    };

    theme::alpha(adjusted, alpha)
}

#[profiling::function]
pub(super) fn paint_panel_chrome(ui: &mut egui::Ui, chrome: PanelChrome<'_>) {
    let painter = ui.painter_at(chrome.panel_rect);
    let accent = panel_chrome_accent(chrome.kind, chrome.workspace_accent, chrome.focused);

    if let Some(stroke) = focus_ring_stroke(accent, chrome.focused) {
        painter.rect_stroke(
            chrome.panel_rect.expand(2.0),
            CornerRadius::same(18),
            stroke,
            StrokeKind::Outside,
        );
    }

    painter.rect_filled(
        chrome.panel_rect,
        CornerRadius::same(16),
        panel_fill(accent, chrome.focused),
    );
    painter.rect_stroke(
        chrome.panel_rect,
        CornerRadius::same(16),
        panel_border_stroke(accent, chrome.focused),
        StrokeKind::Outside,
    );
    painter.rect_filled(
        chrome.titlebar_rect,
        CornerRadius::same(16),
        panel_titlebar_fill(accent, chrome.focused),
    );
    if chrome.focused {
        painter.rect_filled(
            title_focus_indicator_rect(chrome.titlebar_rect),
            CornerRadius::same(2),
            theme::alpha(accent, 220),
        );
    }

    titlebar::paint_titlebar_contents(ui, &painter, chrome, accent);
}

#[cfg(test)]
mod tests {
    use egui::{Color32, Pos2, Rect};

    use super::titlebar::panel_title_color;
    use super::{
        AgentStatus, PanelChrome, focus_ring_stroke, panel_border_stroke, panel_fill, panel_titlebar_fill,
        title_focus_indicator_rect,
    };

    /// The boundary math is exact constant arithmetic, so an epsilon of one
    /// ULP keeps `assert_eq!`-level strictness without tripping `float_cmp`.
    pub(super) fn approx_eq(a: f32, b: f32) -> bool {
        (a - b).abs() <= f32::EPSILON
    }

    pub(super) fn test_chrome(agent_status: AgentStatus) -> PanelChrome<'static> {
        let panel_rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(600.0, 400.0));
        let titlebar_rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(600.0, 54.0));
        let close_rect = Rect::from_center_size(Pos2::new(582.0, 37.0), egui::Vec2::splat(16.0));
        PanelChrome {
            panel_id: horizon_core::PanelId(1),
            kind: horizon_core::PanelKind::Pi,
            agent_status,
            panel_rect,
            titlebar_rect,
            close_rect,
            title: Some("Smoke"),
            history_size: 100,
            scrollback_limit: 24_000,
            focused: true,
            close_hovered: false,
            workspace_accent: Some(Color32::from_rgb(137, 180, 250)),
            ssh_status: None,
            ssh_status_attempt: None,
            session_id: None,
            view_toggle_width: 0.0,
        }
    }

    #[test]
    fn focused_panel_style_is_more_prominent() {
        let accent = Color32::from_rgb(137, 180, 250);

        assert!(focus_ring_stroke(accent, true).is_some());
        assert_eq!(focus_ring_stroke(accent, false), None);
        assert!(panel_border_stroke(accent, true).width > panel_border_stroke(accent, false).width);
        assert_ne!(panel_fill(accent, true), panel_fill(accent, false));
        assert_ne!(panel_titlebar_fill(accent, true), panel_titlebar_fill(accent, false));
        assert_ne!(panel_title_color(true), panel_title_color(false));
    }

    #[test]
    fn title_focus_indicator_stays_inside_titlebar() {
        let titlebar_rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(210.0, 54.0));
        let indicator = title_focus_indicator_rect(titlebar_rect);

        assert!(titlebar_rect.contains(indicator.min));
        assert!(titlebar_rect.contains(indicator.max - indicator.size() * 0.01));
        assert!(indicator.width() > 0.0);
        assert!(indicator.height() > 0.0);
    }
}
