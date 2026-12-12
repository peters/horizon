use egui::{Color32, CornerRadius, FontId, Rect, Stroke, StrokeKind, pos2};
use horizon_core::{Attention, PanelKind, SshConnectionStatus, agent_definition};

use crate::theme;

mod badges;
mod context;
pub(super) mod details;
pub(super) mod head;
pub(super) mod mirror;
mod status;
pub(super) mod text_size;
mod titlebar;
pub(super) mod tool;
pub(super) mod view_toggle;

pub(super) use context::{ContextChip, ContextReadout, context_readouts, unix_now_ms};
pub(super) use details::{
    COPIED_FEEDBACK_SECS, DetailsCollectInput, collect_panel_details, paint_details_drawer, prepare_details_drawer,
    show_details_tool,
};
#[cfg(test)]
pub(super) use head::StaticLabelWidths;
#[cfg(target_os = "linux")]
pub(super) use head::{CastButtonSlot, cast_slot_to_screen};
pub(super) use head::{
    HeadLabelWidths, HeadLayout, HeadLayoutInput, PANEL_CORNER_RADIUS, PanelHead, panel_shows_view_tabs,
};
#[cfg(test)]
pub(super) use head::{ROW1_HEIGHT, ROW2_HEIGHT};
pub(super) use mirror::{
    LINKED_MAX_TEXT_WIDTH, MirrorHeadInput, MirrorHeadLayout, MirrorItemSlot, ORIGIN_MAX_TEXT_WIDTH,
    UPLOAD_MAX_TEXT_WIDTH,
};
pub(super) use text_size::{OpenTextSizeMenu, TextSizeLabelWidthCache, TextSizeToolInput, show_text_size_tool};
pub(super) use titlebar::{TITLE_FONT_SIZE, panel_title_content_rect, show_inline_rename_editor};
// The Cast tool is the only user outside this module, and it exists on Linux only.
#[cfg(target_os = "linux")]
pub(super) use tool::head_tool_hover_fill;
pub(super) use tool::{
    HeadToolStyle, TOOL_FONT_SIZE, TOOL_PAD_X, TOOL_PASSIVE_PAD_X, head_tool_word_color, paint_device_glyph,
    paint_fit_glyph, paint_head_tool, paint_head_tool_galley, paint_head_tool_truncated, paint_link_glyph,
    paint_upload_glyph, show_find_tool,
};
#[cfg(test)]
pub(super) use view_toggle::segment_tooltip;
pub(super) use view_toggle::{ViewToggleGalleyCache, ViewToggleRects, layout_view_toggle, show_view_toggle};

use super::util::short_session_id;
use badges::{HISTORY_FONT_SIZE, format_history_text};
use context::CONTEXT_FONT_SIZE;
use head::SESSION_ID_GAP;
use status::ssh_status_label;

#[derive(Clone, Copy)]
pub(super) struct PanelChrome<'a> {
    pub kind: PanelKind,
    pub attention: Attention,
    pub panel_rect: Rect,
    pub head: PanelHead,
    pub title: Option<&'a str>,
    pub history_size: usize,
    pub scrollback_limit: usize,
    pub focused: bool,
    pub close_hovered: bool,
    pub workspace_accent: Option<Color32>,
    pub ssh_status: Option<SshConnectionStatus>,
    pub ssh_status_attempt: Option<u32>,
    /// Current agent session id; when `Some` a plain monospace short id is
    /// painted after the title.
    pub session_id: Option<&'a str>,
    /// Context readout of an agent panel; painted after the session id when both fit.
    pub context: Option<ContextChip<'a>>,
    /// Right edge of the row-2 view tabs (or `0.0` when there is no row 2).
    pub row2_tabs_right: f32,
    /// Full width of the row-2 Text size tool when Conversation view is active.
    pub text_size_full_width: Option<f32>,
    /// Whether the row-2 Find tool is shown for this panel.
    pub show_find: bool,
    /// Mirrored panel head items (`None` for local panels).
    pub mirror: Option<MirrorHeadInput>,
}

pub(super) fn panel_chrome_accent(kind: PanelKind, workspace_accent: Option<Color32>) -> Color32 {
    if kind == PanelKind::Ssh {
        // Workspace accent 7 is peach (#FAB387 dark, #DB6F28 light).
        return theme::workspace_accent(7);
    }
    workspace_accent.unwrap_or_else(theme::ACCENT)
}

fn panel_border_stroke(accent: Color32, focused: bool) -> Stroke {
    Stroke::new(
        if focused { 1.5_f32 } else { 1.0_f32 },
        theme::panel_border(accent, focused),
    )
}

fn head_corner_radius() -> CornerRadius {
    CornerRadius {
        nw: PANEL_CORNER_RADIUS,
        ne: PANEL_CORNER_RADIUS,
        sw: 0,
        se: 0,
    }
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

/// Computes the panel head layout and paints the frame, head fill, optional
/// hairline, and row-1/tool contents. Returns the computed [`HeadLayout`] so
/// the caller can wire interactive sub-rects (Needs you chip, rename, sync chips).
#[profiling::function]
pub(super) fn paint_panel_chrome(
    ui: &mut egui::Ui,
    chrome: &PanelChrome<'_>,
    label_widths: &mut HeadLabelWidths,
) -> HeadLayout {
    let painter = ui.painter_at(chrome.panel_rect);
    let accent = panel_chrome_accent(chrome.kind, chrome.workspace_accent);
    let boost = chrome.head.boost;
    let static_widths = label_widths.measure(&painter, boost);

    let history_text =
        (chrome.scrollback_limit > 0).then(|| format_history_text(chrome.history_size, chrome.scrollback_limit));
    let history_width = history_text.as_deref().map(|text| {
        painter
            .layout_no_wrap(
                text.to_owned(),
                FontId::monospace(HISTORY_FONT_SIZE * boost),
                theme::FG_DIM(),
            )
            .size()
            .x
            .ceil()
    });
    let session_id_width = chrome.session_id.map(|id| {
        let short = short_session_id(id);
        painter
            .layout_no_wrap(short.to_owned(), FontId::monospace(10.5 * boost), theme::FG_DIM())
            .size()
            .x
            .ceil()
    });
    let ssh_label_width = chrome.ssh_status.map(|ssh| {
        let label = ssh_status_label(ssh, chrome.ssh_status_attempt);
        painter
            .layout_no_wrap(label.into_owned(), FontId::proportional(12.5 * boost), theme::FG_SOFT())
            .size()
            .x
            .ceil()
    });

    let context_width = chrome.context.map(|chip| {
        painter
            .layout_no_wrap(
                chip.text.to_owned(),
                FontId::monospace(CONTEXT_FONT_SIZE * boost),
                theme::FG_DIM(),
            )
            .size()
            .x
            .ceil()
    });

    let (layout, context_fits) = layout_with_context(
        chrome.head,
        HeadLayoutInput {
            has_workspace_accent: chrome.workspace_accent.is_some(),
            attention: chrome.attention,
            ssh_label_width,
            session_id_width,
            history_width,
            text_size_full_width: chrome.text_size_full_width,
            show_find: chrome.show_find,
            show_cast: cfg!(target_os = "linux"),
            row2_tabs_right: chrome.row2_tabs_right,
            mirror: chrome.mirror,
            static_widths,
        },
        context_width,
    );
    let context = chrome
        .context
        .filter(|_| context_fits)
        .map(|chip| (chip, session_id_width.map_or(0.0, |id| id + SESSION_ID_GAP * boost)));

    // 1. Body fill (flat PANEL_BG, radius 10).
    painter.rect_filled(
        chrome.panel_rect,
        CornerRadius::same(PANEL_CORNER_RADIUS),
        theme::PANEL_BG(),
    );

    // 2. Head fill (flat PANEL_BG_ALT, rounded top corners, square bottom corners).
    painter.rect_filled(chrome.head.head_rect, head_corner_radius(), theme::PANEL_BG_ALT());

    // 3. Outer panel border (1 px BORDER_SUBTLE unfocused, 1.5 px blended accent focused).
    painter.rect_stroke(
        chrome.panel_rect,
        CornerRadius::same(PANEL_CORNER_RADIUS),
        panel_border_stroke(accent, chrome.focused),
        StrokeKind::Inside,
    );

    // 4. Pixel-snapped hairline at the top of row 2 (only when row 2 exists).
    if let Some((x1, x2, raw_y)) = chrome.head.hairline_span() {
        let ppp = painter.ctx().pixels_per_point().max(1.0);
        let y = (raw_y * ppp).round() / ppp;
        painter.rect_filled(
            Rect::from_min_max(pos2(x1, y), pos2(x2, y + 1.0)),
            0.0,
            theme::BORDER_SUBTLE(),
        );
    }

    // 5. Row-1 contents (accent dot, title, session id, status, tools, close).
    titlebar::paint_titlebar_contents(ui, &painter, chrome, &layout, history_text.as_deref(), context, accent);

    layout
}

/// Lays out the head with the context readout after the session id, or after the title when the panel shows no
/// session id. When the readout does not fit, the head is the same as in a panel without a readout, so the
/// session id stays alone. Returns the layout and whether the readout fits.
fn layout_with_context(head: PanelHead, input: HeadLayoutInput, context_width: Option<f32>) -> (HeadLayout, bool) {
    if let Some(context) = context_width {
        // The readout takes the place after the title together with the session id, or alone when the panel
        // shows no session id, as a mirrored panel does.
        let slot = input
            .session_id_width
            .map_or(context, |id| id + SESSION_ID_GAP * head.boost + context);
        let layout = HeadLayout::compute(
            head,
            HeadLayoutInput {
                session_id_width: Some(slot),
                ..input
            },
        );
        if layout.session_id_fits {
            return (layout, true);
        }
    }
    (HeadLayout::compute(head, input), false)
}

#[cfg(test)]
mod tests {
    use egui::Color32;
    use horizon_core::PanelKind;

    use super::titlebar::panel_title_color;
    use super::{
        HeadLayout, HeadLayoutInput, PANEL_CORNER_RADIUS, PanelHead, SESSION_ID_GAP, StaticLabelWidths,
        head_corner_radius, layout_with_context, panel_border_stroke, panel_chrome_accent,
    };

    fn layout_for(width: f32, session_id_width: Option<f32>, context_width: Option<f32>) -> (HeadLayout, bool) {
        use egui::{Pos2, Rect, Vec2};

        let panel = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(width, 400.0));
        layout_with_context(
            PanelHead::for_rect(panel, true),
            HeadLayoutInput {
                has_workspace_accent: true,
                attention: horizon_core::Attention::Done,
                ssh_label_width: None,
                session_id_width,
                history_width: Some(50.0),
                text_size_full_width: None,
                show_find: false,
                show_cast: cfg!(target_os = "linux"),
                row2_tabs_right: 0.0,
                mirror: None,
                static_widths: StaticLabelWidths::approx_default(),
            },
            context_width,
        )
    }

    #[test]
    fn context_readout_follows_the_session_id_and_yields_to_it_in_a_narrow_head() {
        let id = Some(54.0);
        let (plain, plain_fits) = layout_for(600.0, id, None);
        assert!(plain.session_id_fits && !plain_fits);
        let (wide, wide_fits) = layout_for(600.0, id, Some(60.0));
        assert!(wide.session_id_fits && wide_fits);
        assert!((plain.title_max_right - wide.title_max_right - (SESSION_ID_GAP + 60.0)).abs() <= f32::EPSILON);

        // Too narrow for both: the head is the same as without a readout.
        let narrow_width = (150_u16..600)
            .map(f32::from)
            .find(|width| layout_for(*width, id, None).0.session_id_fits)
            .expect("a width where the session id fits");
        let (narrow, narrow_fits) = layout_for(narrow_width, id, Some(60.0));
        assert!(narrow.session_id_fits && !narrow_fits);
        assert!((narrow.title_max_right - layout_for(narrow_width, id, None).0.title_max_right).abs() <= f32::EPSILON);
    }

    #[test]
    fn context_readout_stands_after_the_title_in_a_head_with_no_session_id() {
        let (bare, bare_fits) = layout_for(600.0, None, None);
        assert!(!bare.session_id_fits && !bare_fits);
        let (with_readout, fits) = layout_for(600.0, None, Some(60.0));
        assert!(fits);
        assert!((bare.title_max_right - with_readout.title_max_right - (SESSION_ID_GAP + 60.0)).abs() <= f32::EPSILON);

        // Too narrow for the readout: the head is the same as without it.
        let (narrow, narrow_fits) = layout_for(150.0, None, Some(60.0));
        assert!(!narrow_fits);
        assert!((narrow.title_max_right - layout_for(150.0, None, None).0.title_max_right).abs() <= f32::EPSILON);
    }

    #[test]
    fn focused_panel_border_is_stronger_than_unfocused() {
        let accent = Color32::from_rgb(137, 180, 250);
        let focused = panel_border_stroke(accent, true);
        let unfocused = panel_border_stroke(accent, false);

        assert!((focused.width - 1.5).abs() <= f32::EPSILON);
        assert!((unfocused.width - 1.0).abs() <= f32::EPSILON);
        assert_ne!(focused.color, unfocused.color);
        assert_ne!(panel_title_color(true), panel_title_color(false));
    }

    #[test]
    fn head_fill_rounds_only_top_corners() {
        let r = head_corner_radius();
        assert_eq!(r.nw, PANEL_CORNER_RADIUS);
        assert_eq!(r.ne, PANEL_CORNER_RADIUS);
        assert_eq!(r.sw, 0);
        assert_eq!(r.se, 0);
    }

    #[test]
    fn ssh_keeps_peach_accent() {
        let ssh = panel_chrome_accent(PanelKind::Ssh, Some(Color32::from_rgb(10, 20, 30)));
        assert_eq!(ssh, crate::theme::workspace_accent(7));
    }

    // Cast controls only exist on Linux, so paint_panel_chrome only reserves a Cast slot on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn ssh_cast_slot_matches_painted_layout_without_overlapping_status() {
        use egui::{Context, Pos2, RawInput, Rect, Vec2};
        use horizon_core::{Attention, SshConnectionStatus};

        use super::{HeadLabelWidths, PanelChrome, PanelHead, cast_slot_to_screen, paint_panel_chrome};
        use crate::test_egui::DiscardTextures;

        let ctx = Context::default();
        let mut label_widths = HeadLabelWidths::default();
        let statuses = [
            (SshConnectionStatus::Reconnecting, Some(12)),
            (SshConnectionStatus::Disconnected, None),
        ];
        let accents = [None, Some(crate::theme::workspace_accent(7))];
        let widths = [320.0_f32, 420.0, 600.0];

        for (ssh_status, ssh_status_attempt) in statuses {
            for workspace_accent in accents {
                for width in widths {
                    let panel_rect = Rect::from_min_size(Pos2::new(24.0, 32.0), Vec2::new(width, 300.0));
                    let head = PanelHead::for_rect(panel_rect, false);
                    let mut painted_layout = None;
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                        ..RawInput::default()
                    };
                    let _ = ctx
                        .run_ui(input, |ui| {
                            let chrome = PanelChrome {
                                kind: PanelKind::Ssh,
                                attention: Attention::Idle,
                                panel_rect,
                                head,
                                title: Some("ssh-host"),
                                history_size: 250,
                                scrollback_limit: 1000,
                                focused: true,
                                close_hovered: false,
                                workspace_accent,
                                ssh_status: Some(ssh_status),
                                ssh_status_attempt,
                                session_id: None,
                                context: None,
                                row2_tabs_right: 0.0,
                                text_size_full_width: None,
                                show_find: false,
                                mirror: None,
                            };
                            painted_layout = Some(paint_panel_chrome(ui, &chrome, &mut label_widths));
                        })
                        .discard_textures();

                    let layout = painted_layout.expect("painted head layout");
                    let cast_rect = layout.cast_rect.expect("cast rect reserved on Linux");
                    let ssh_rect = layout.ssh_rect.expect("ssh status rect");
                    let slot = cast_slot_to_screen(&layout, panel_rect, panel_rect, 1.0).expect("screen cast slot");
                    assert_eq!(slot.rect, cast_rect);
                    assert_eq!(slot.show_word, layout.cast_show_word);
                    assert!(
                        !slot.rect.intersect(ssh_rect).is_positive(),
                        "cast {:?} overlaps ssh {:?} (status={ssh_status:?}, accent={workspace_accent:?}, w={width})",
                        slot.rect,
                        ssh_rect
                    );
                    assert!(
                        !slot.rect.intersect(head.close_rect).is_positive(),
                        "cast {:?} overlaps close {:?} (status={ssh_status:?}, accent={workspace_accent:?}, w={width})",
                        slot.rect,
                        head.close_rect
                    );
                    if let Some(history_rect) = layout.history_rect {
                        assert!(
                            !slot.rect.intersect(history_rect).is_positive(),
                            "cast {:?} overlaps history {:?} (status={ssh_status:?}, accent={workspace_accent:?}, w={width})",
                            slot.rect,
                            history_rect
                        );
                    }
                }
            }
        }
    }
}
