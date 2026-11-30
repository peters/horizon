//! Workspace rows in the calm sidebar: a workspace-colored tile, the name with
//! factual status beneath it, a left-edge active bar, and a hover/expanded fold
//! chevron for collapsible panel rows.

use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, WidgetInfo, pos2, vec2};
use horizon_core::Attention;

use crate::theme;

use super::fold::Mark;
use super::text::{self, BOLD, SEMIBOLD};
use super::{SidebarWorkspaceInsert, WorkspaceSidebarEntry};

/// Height of a workspace row.
pub(super) const ROW_HEIGHT: f32 = 46.0;
/// Horizontal inset of a row's card inside the sidebar.
pub(super) const ROW_INSET: f32 = 8.0;
/// Left edge and side of the workspace tile inside a row's card.
pub(super) const TILE_INSET: f32 = 8.0;
pub(super) const TILE_SIDE: f32 = 30.0;
const CARD_RADIUS: u8 = 10;
const TEXT_GAP: f32 = 10.0;
const NAME_SIZE: f32 = 13.0;
const LINE_SIZE: f32 = 11.5;
const WORD_SIZE: f32 = 10.5;
const WORD_DOT_SIDE: f32 = 6.0;
const WORD_DOT_GAP: f32 = 5.0;
const WORD_INSET: f32 = 8.0;
const WORD_GAP: f32 = 8.0;
const MIN_FACTS_WIDTH: f32 = 36.0;
const MIN_NAME_WIDTH: f32 = 48.0;
const BADGE_GAP: f32 = 6.0;
const FOLD_SHIFT: f32 = 22.0;
const BAR_SIDE: f32 = 3.0;
const BAR_INSET: f32 = 10.0;
const BAR_RADIUS: u8 = 3;
const HOVER_ALPHA: u8 = 128;

/// Color of the workspace row's attention word and dot.
pub(super) fn attention_color(attention: Attention) -> Color32 {
    match attention {
        Attention::NeedsYou => theme::PALETTE_YELLOW(),
        Attention::Done | Attention::Working | Attention::Background => theme::ACCENT(),
        Attention::Idle => theme::FG_SOFT(),
    }
}

/// The card of a row: the row without horizontal sidebar inset.
pub(super) fn card(row: Rect) -> Rect {
    row.shrink2(vec2(ROW_INSET, 0.0))
}

/// Interactive/tooltip geometry produced by [`paint`].
pub(super) struct Parts {
    pub(super) fold: Option<Rect>,
    pub(super) text: Rect,
    pub(super) name_elided: bool,
    pub(super) line_elided: bool,
}

/// The tile of a row: [`TILE_SIDE`] square centered vertically inside `card`.
pub(super) fn tile_rect(card: Rect) -> Rect {
    Rect::from_min_size(
        pos2(card.min.x + TILE_INSET, card.center().y - TILE_SIDE / 2.0),
        vec2(TILE_SIDE, TILE_SIDE),
    )
}

/// Right edge for row text, leaving room for the fold chevron whenever shown.
pub(super) fn text_right(card: Rect, mark: Mark) -> f32 {
    card.max.x - WORD_INSET - if mark.shows() { FOLD_SHIFT } else { 0.0 }
}

/// Card fill: accent blend while dragged, subtle workspace tint when active,
/// half-strength muted fill on hover, or transparent at rest.
pub(super) fn card_fill(workspace_color: Color32, is_active: bool, hovered: bool, dragging: bool) -> Option<Color32> {
    if dragging {
        Some(theme::blend(theme::PANEL_BG_ALT(), workspace_color, 0.22))
    } else if is_active {
        Some(theme::alpha(workspace_color, 23))
    } else if hovered {
        Some(theme::alpha(theme::PANEL_BG_ALT(), HOVER_ALPHA))
    } else {
        None
    }
}

/// Left-edge bar marking the active workspace row.
pub(super) fn active_bar(row: Rect) -> Rect {
    Rect::from_min_max(
        pos2(row.min.x, row.min.y + BAR_INSET),
        pos2(row.min.x + BAR_SIDE, row.max.y - BAR_INSET),
    )
}

/// Paints a calm workspace row and returns its interactive/tooltip parts.
pub(super) fn paint(
    ui: &egui::Ui,
    row: Rect,
    workspace: &WorkspaceSidebarEntry,
    mark: Mark,
    hovered: bool,
    dragging: bool,
) -> Parts {
    let card = card(row);
    let painter = ui.painter();
    if let Some(fill) = card_fill(
        workspace.color,
        workspace.is_active,
        hovered && !workspace.is_active,
        dragging,
    ) {
        painter.rect_filled(card, CARD_RADIUS, fill);
    }
    if workspace.is_active && !dragging {
        paint_active_bar(painter, row, workspace.color);
    }

    let tile = tile_rect(card);
    paint_workspace_tile(ui, tile, &workspace.name, workspace.color, workspace.is_active);
    let text_left = tile.max.x + TEXT_GAP;

    let fold = mark.shows().then(|| super::fold::rect(row));
    let right = text_right(card, mark);
    let name_right = paint_detached_badge(ui, card, workspace, text_left, right);
    let text = paint_text(ui, card, workspace, text_left, name_right, right);

    Parts {
        fold,
        text: text.box_rect,
        name_elided: text.name_elided,
        line_elided: text.line_elided,
    }
}

fn paint_active_bar(painter: &egui::Painter, row: Rect, color: Color32) {
    let bar = active_bar(row);
    let radius = CornerRadius {
        nw: 0,
        ne: BAR_RADIUS,
        sw: 0,
        se: BAR_RADIUS,
    };
    painter.rect_filled(bar, radius, theme::alpha(color, 220));
}

pub(in crate::app) fn paint_workspace_tile(ui: &egui::Ui, tile: Rect, name: &str, accent: Color32, is_active: bool) {
    let painter = ui.painter();
    let fill = theme::blend(theme::PANEL_BG_ALT(), accent, if is_active { 0.42 } else { 0.26 });
    painter.rect_filled(tile, 9, fill);
    let letters_color = theme::ensure_terminal_text_contrast(theme::blend(accent, theme::FG(), 0.35), fill);
    let letters = text::line(ui, &text::initials(name), 12.0, BOLD, letters_color, tile.width());
    painter.galley(tile.center() - letters.size() / 2.0, letters, letters_color);
}

struct TextLayout {
    box_rect: Rect,
    name_elided: bool,
    line_elided: bool,
}

fn paint_text(
    ui: &egui::Ui,
    card: Rect,
    workspace: &WorkspaceSidebarEntry,
    text_left: f32,
    name_right: f32,
    line_right: f32,
) -> TextLayout {
    let attention = workspace.row.attention;
    let name_width = (name_right - text_left).max(1.0);
    let line_width = (line_right - text_left).max(1.0);
    let name_color = if workspace.is_active || attention.shows_badge() {
        theme::FG()
    } else {
        theme::blend(theme::FG(), theme::FG_SOFT(), 0.35)
    };
    let name = text::line(ui, &workspace.name, NAME_SIZE, SEMIBOLD, name_color, name_width);

    let state_word = attention.workspace_word().map(|word| {
        let color = attention_color(attention);
        let word_room = (line_width - WORD_DOT_SIDE - WORD_DOT_GAP).max(1.0);
        (
            word,
            color,
            text::line(ui, word, WORD_SIZE, text::REGULAR, color, word_room),
        )
    });
    let word_width = state_word.as_ref().map_or(0.0, |(_, _, galley)| {
        WORD_DOT_SIDE + WORD_DOT_GAP + galley.size().x + WORD_GAP
    });
    let facts = workspace.row.facts();
    let facts_width = line_width - word_width;
    let line = (!facts.is_empty() && facts_width >= MIN_FACTS_WIDTH)
        .then(|| text::line(ui, &facts, LINE_SIZE, text::REGULAR, text::secondary(), facts_width));

    let name_height = name.size().y;
    let second_height = line
        .as_ref()
        .map_or(0.0, |galley| galley.size().y)
        .max(state_word.as_ref().map_or(0.0, |(_, _, galley)| galley.size().y));
    let gap = if second_height > 0.0 { 2.0 } else { 0.0 };
    let top = card.center().y - (name_height + gap + second_height) / 2.0;

    let name_elided = name.elided;
    ui.painter().galley(pos2(text_left, top), name, name_color);

    let second_center = top + name_height + gap + second_height / 2.0;
    if let Some((word, color, galley)) = state_word {
        paint_state_word(ui, workspace.id.0, word, color, galley, text_left, second_center);
    }
    let line_elided = line.as_ref().is_some_and(|galley| galley.elided);
    if let Some(galley) = line {
        let line_top = second_center - galley.size().y / 2.0;
        ui.painter()
            .galley(pos2(text_left + word_width, line_top), galley, text::secondary());
    }

    TextLayout {
        box_rect: Rect::from_min_size(
            pos2(text_left, top),
            vec2(line_width, name_height + gap + second_height),
        ),
        name_elided,
        line_elided,
    }
}

fn paint_state_word(
    ui: &egui::Ui,
    workspace_id: u64,
    word: &'static str,
    color: Color32,
    galley: std::sync::Arc<egui::Galley>,
    left: f32,
    center_y: f32,
) {
    let word_left = left + WORD_DOT_SIDE + WORD_DOT_GAP;
    let right = word_left + galley.size().x;
    let half = galley.size().y / 2.0;
    ui.painter()
        .circle_filled(pos2(left + WORD_DOT_SIDE / 2.0, center_y), WORD_DOT_SIDE / 2.0, color);
    ui.painter().galley(pos2(word_left, center_y - half), galley, color);
    let response = ui.interact(
        Rect::from_min_max(pos2(left, center_y - half), pos2(right, center_y + half)),
        ui.make_persistent_id(("sidebar_ws_attention_word", workspace_id)),
        Sense::hover(),
    );
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, word));
}

fn paint_detached_badge(
    ui: &egui::Ui,
    card: Rect,
    workspace: &WorkspaceSidebarEntry,
    text_left: f32,
    text_right: f32,
) -> f32 {
    let Some(badge) = workspace
        .detached
        .then(|| text::line(ui, "NEW WINDOW", 8.5, SEMIBOLD, theme::FG_DIM(), 80.0))
    else {
        return text_right;
    };
    let width = badge.size().x;
    if text_right - width - BADGE_GAP - text_left < MIN_NAME_WIDTH {
        return text_right;
    }
    let right = text_right - width;
    ui.painter()
        .galley(pos2(right, card.min.y + 8.0), badge, theme::FG_DIM());
    right - BADGE_GAP
}

pub(super) fn paint_workspace_drop_indicator(
    ui: &egui::Ui,
    workspace_rect: Rect,
    insert: SidebarWorkspaceInsert,
    workspace_color: Color32,
) {
    let y = match insert {
        SidebarWorkspaceInsert::Before => workspace_rect.min.y + 1.0,
        SidebarWorkspaceInsert::After => workspace_rect.max.y - 1.0,
    };
    let left = workspace_rect.min.x + 12.0;
    let right = workspace_rect.max.x - 12.0;
    ui.painter().line_segment(
        [Pos2::new(left, y), Pos2::new(right, y)],
        Stroke::new(2.0_f32, theme::alpha(workspace_color, 220)),
    );
}

#[cfg(test)]
mod tests {
    use egui::pos2;
    use horizon_core::{Attention, Waiting};

    use super::{ROW_HEIGHT, active_bar, attention_color, card, card_fill, paint, text_right, tile_rect};
    use crate::app::sidebar::WorkspaceSidebarEntry;
    use crate::app::sidebar::fold::Mark;
    use crate::app::sidebar::list::WorkspaceRow;
    use crate::test_egui::DiscardTextures;
    use crate::theme;

    fn sample_entry(active: bool, attention: Attention, panels: usize) -> WorkspaceSidebarEntry {
        WorkspaceSidebarEntry {
            id: horizon_core::WorkspaceId(3),
            local_id: "local-3".to_owned(),
            name: "Checkout redesign".to_owned(),
            place: horizon_core::WorkspacePlace::Local,
            color: theme::ACCENT(),
            is_active: active,
            detached: false,
            capabilities: crate::app::workspace::WorkspaceLayoutCapabilities {
                can_arrange: true,
                can_detach: false,
                can_remove_empty: false,
            },
            panels: Vec::new(),
            row: WorkspaceRow {
                attention,
                waiting: Waiting::default(),
                panel_count: panels,
                machine: None,
            },
        }
    }

    #[test]
    fn calm_row_geometry_and_fold_clearance_match_design() {
        let row = egui::Rect::from_min_size(pos2(0.0, 100.0), egui::vec2(210.0, ROW_HEIGHT));
        let card = card(row);
        assert!((card.min.x - 8.0).abs() < f32::EPSILON);
        assert!((card.max.x - 202.0).abs() < f32::EPSILON);
        assert!((row.height() - 46.0).abs() < f32::EPSILON);

        let tile = tile_rect(card);
        assert!((tile.min.x - 16.0).abs() < f32::EPSILON);
        assert!((tile.width() - 30.0).abs() < f32::EPSILON);
        assert!((text_right(card, Mark::Hidden) - 194.0).abs() < f32::EPSILON);
        assert!((text_right(card, Mark::Open) - 172.0).abs() < f32::EPSILON);

        let bar = active_bar(row);
        assert!((bar.min.x - 0.0).abs() < f32::EPSILON);
        assert!((bar.width() - 3.0).abs() < f32::EPSILON);
        assert!((bar.min.y - 110.0).abs() < f32::EPSILON);
        assert!((bar.max.y - 136.0).abs() < f32::EPSILON);
    }

    #[test]
    fn attention_word_colors_distinguish_needs_you_warning_from_accent() {
        assert_eq!(attention_color(Attention::NeedsYou), theme::PALETTE_YELLOW());
        assert_eq!(attention_color(Attention::Done), theme::ACCENT());
        assert_eq!(attention_color(Attention::Working), theme::ACCENT());
        assert_eq!(attention_color(Attention::Background), theme::ACCENT());
    }

    #[test]
    fn active_hover_and_drag_fills_match_calm_palette() {
        let accent = egui::Color32::from_rgb(137, 180, 250);
        assert_eq!(card_fill(accent, true, false, false), Some(theme::alpha(accent, 23)));
        assert_eq!(
            card_fill(accent, false, true, false),
            Some(theme::alpha(theme::PANEL_BG_ALT(), 128))
        );
        assert_eq!(card_fill(accent, false, false, false), None);
        assert_eq!(
            card_fill(accent, false, false, true),
            Some(theme::blend(theme::PANEL_BG_ALT(), accent, 0.22))
        );
    }

    #[test]
    fn painted_row_reserves_fold_control_and_shows_second_line() {
        let ctx = egui::Context::default();
        let mut parts = None;
        let _ = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(210.0, 400.0))),
                    ..egui::RawInput::default()
                },
                |ui| {
                    let row = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(210.0, ROW_HEIGHT));
                    let entry = sample_entry(true, Attention::NeedsYou, 2);
                    parts = Some(paint(ui, row, &entry, Mark::Open, false, false));
                },
            )
            .discard_textures();
        let parts = parts.expect("painted parts");
        assert!(parts.fold.is_some());
        assert!(parts.text.height() > 22.0, "second line present: {:?}", parts.text);
    }
}
