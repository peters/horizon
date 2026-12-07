//! Workspace rows in the calm sidebar: a workspace-colored tile, the name with
//! factual status beneath it, a left-edge active bar, and a hover/expanded fold
//! chevron for collapsible panel rows.

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, pos2, vec2};
use horizon_core::{Attention, WorkspaceId};

use crate::theme;

use super::fold::Mark;
use super::state_marks;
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
const AGE_SIZE: f32 = 10.0;
const AGE_GAP: f32 = 6.0;
const COUNT_SIZE: f32 = 10.5;
const COUNT_MARK_GAP: f32 = 3.0;
const COUNT_ITEM_GAP: f32 = 7.0;
const WORD_INSET: f32 = 8.0;
const WORD_GAP: f32 = 8.0;
const MIN_FACTS_WIDTH: f32 = 36.0;
const MIN_NAME_WIDTH: f32 = 48.0;
const BADGE_GAP: f32 = 6.0;
const CONTROL_SPACE: f32 = 22.0;
const BAR_SIDE: f32 = 3.0;
const BAR_INSET: f32 = 10.0;
const BAR_RADIUS: u8 = 3;
const HOVER_ALPHA: u8 = 128;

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

/// Right edge for row text, leaving room for the fold or close button.
fn text_right(card: Rect, has_control: bool) -> f32 {
    card.max.x - WORD_INSET - if has_control { CONTROL_SPACE } else { 0.0 }
}

pub(super) fn close_button(ui: &egui::Ui, rect: Rect, id: WorkspaceId) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("sidebar_ws_close", id.0)),
        egui::Sense::click(),
    );
    if ui.is_rect_visible(rect) {
        super::panel_rows::paint_close(ui, rect, response.hovered() || response.has_focus());
    }
    let label = "Close empty workspace";
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
        .clicked()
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
    activity_age: &str,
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
    let right = text_right(card, mark.shows() || workspace.capabilities.can_remove_empty);
    let name_right = paint_detached_badge(ui, card, workspace, text_left, right);
    let text = paint_text(ui, card, workspace, activity_age, text_left, name_right, right);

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

struct CountItem {
    attention: Attention,
    color: Color32,
    galley: std::sync::Arc<egui::Galley>,
    width: f32,
}

fn workspace_count_entries(row: &super::list::WorkspaceRow) -> [Option<(Attention, usize)>; 3] {
    let working = row.active_working_count();
    [
        (row.waiting.needs_you > 0).then_some((Attention::NeedsYou, row.waiting.needs_you)),
        (working > 0).then_some((row.working_mark_state(), working)),
        (row.waiting.done > 0).then_some((Attention::Done, row.waiting.done)),
    ]
}

fn layout_count_items(ui: &egui::Ui, row: &super::list::WorkspaceRow) -> ([Option<CountItem>; 3], f32, f32) {
    let entries = workspace_count_entries(row);
    let mut items: [Option<CountItem>; 3] = [None, None, None];
    let mut total_width = 0.0_f32;
    let mut max_height = 0.0_f32;
    let mut count_present = 0_usize;
    let mut buf = [0_u8; 20];

    for (slot, entry) in items.iter_mut().zip(entries) {
        let Some((attention, count)) = entry else {
            continue;
        };
        let color = state_marks::style(attention).word_color;
        let digits = state_marks::format_count(count, &mut buf);
        let galley = text::line(ui, digits, COUNT_SIZE, text::MEDIUM, color, 40.0);
        let width = state_marks::WORKSPACE_MARK_BOX + COUNT_MARK_GAP + galley.size().x;
        max_height = max_height.max(galley.size().y.max(state_marks::WORKSPACE_MARK_BOX));
        if count_present > 0 {
            total_width += COUNT_ITEM_GAP;
        }
        total_width += width;
        count_present += 1;
        *slot = Some(CountItem {
            attention,
            color,
            galley,
            width,
        });
    }

    (items, total_width, max_height)
}

fn paint_text(
    ui: &egui::Ui,
    card: Rect,
    workspace: &WorkspaceSidebarEntry,
    activity_age: &str,
    text_left: f32,
    name_right: f32,
    line_right: f32,
) -> TextLayout {
    let attention = workspace.row.attention;
    let age_galley = (!activity_age.is_empty()).then(|| text::mono(ui, activity_age, AGE_SIZE, theme::FG_DIM()));
    let (age_galley, effective_name_right) = match age_galley {
        Some(galley) if name_right - galley.size().x - AGE_GAP - text_left >= MIN_NAME_WIDTH => {
            let right = name_right - galley.size().x - AGE_GAP;
            (Some(galley), right)
        }
        _ => (None, name_right),
    };
    let name_width = (effective_name_right - text_left).max(1.0);
    let line_width = (line_right - text_left).max(1.0);
    let name_color = if workspace.is_active || attention.shows_badge() {
        theme::FG()
    } else {
        theme::blend(theme::FG(), theme::FG_SOFT(), 0.35)
    };
    let name = text::line(ui, &workspace.name, NAME_SIZE, SEMIBOLD, name_color, name_width);

    let (count_items, counts_width, counts_height) = layout_count_items(ui, &workspace.row);
    let counts_reserve = if counts_width > 0.0 {
        counts_width + WORD_GAP
    } else {
        0.0
    };
    let facts = workspace.row.facts();
    let facts_width = line_width - counts_reserve;
    let line = (!facts.is_empty() && facts_width >= MIN_FACTS_WIDTH)
        .then(|| text::line(ui, &facts, LINE_SIZE, text::REGULAR, text::secondary(), facts_width));

    let name_height = name.size().y;
    let second_height = line.as_ref().map_or(0.0, |galley| galley.size().y).max(counts_height);
    let gap = if second_height > 0.0 { 2.0 } else { 0.0 };
    let top = card.center().y - (name_height + gap + second_height) / 2.0;

    let name_elided = name.elided;
    ui.painter().galley(pos2(text_left, top), name, name_color);
    if let Some(age) = age_galley {
        let age_x = name_right - age.size().x;
        let age_y = top + (name_height - age.size().y) * 0.5;
        ui.painter().galley(pos2(age_x, age_y), age, theme::FG_DIM());
    }

    let second_center = top + name_height + gap + second_height / 2.0;
    let mut x = text_left;
    for item in count_items.into_iter().flatten() {
        if x + item.width > line_right + 1.0 && x > text_left {
            break;
        }
        let mark_center = pos2(x + state_marks::WORKSPACE_MARK_BOX * 0.5, second_center);
        state_marks::paint_mark(ui, mark_center, state_marks::WORKSPACE_MARK_BOX, item.attention);
        let text_x = x + state_marks::WORKSPACE_MARK_BOX + COUNT_MARK_GAP;
        let text_y = second_center - item.galley.size().y / 2.0;
        ui.painter().galley(pos2(text_x, text_y), item.galley, item.color);
        x += item.width + COUNT_ITEM_GAP;
    }

    let line_elided = if !facts.is_empty() && line.is_none() {
        true
    } else {
        line.as_ref().is_some_and(|galley| galley.elided)
    };
    if let Some(galley) = line {
        let line_top = second_center - galley.size().y / 2.0;
        ui.painter()
            .galley(pos2(text_left + counts_reserve, line_top), galley, text::secondary());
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

    use super::{ROW_HEIGHT, active_bar, card, card_fill, paint, text_right, tile_rect, workspace_count_entries};
    use crate::app::sidebar::WorkspaceSidebarEntry;
    use crate::app::sidebar::fold::Mark;
    use crate::app::sidebar::list::WorkspaceRow;
    use crate::test_egui::DiscardTextures;
    use crate::theme;

    fn sample_entry(active: bool, row: WorkspaceRow) -> WorkspaceSidebarEntry {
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
            row,
        }
    }

    fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, f32)>) {
        match shape {
            egui::Shape::Text(text) => out.push((text.galley.job.text.clone(), text.pos.x)),
            egui::Shape::Vec(shapes) => {
                for item in shapes {
                    collect_texts(item, out);
                }
            }
            _ => {}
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
        assert!((text_right(card, false) - 194.0).abs() < f32::EPSILON);
        assert!((text_right(card, true) - 172.0).abs() < f32::EPSILON);

        let bar = active_bar(row);
        assert!((bar.min.x - 0.0).abs() < f32::EPSILON);
        assert!((bar.width() - 3.0).abs() < f32::EPSILON);
        assert!((bar.min.y - 110.0).abs() < f32::EPSILON);
        assert!((bar.max.y - 136.0).abs() < f32::EPSILON);
    }

    #[test]
    fn workspace_count_line_orders_needs_you_working_done_and_omits_zeros() {
        let mixed = WorkspaceRow {
            attention: Attention::NeedsYou,
            waiting: Waiting { needs_you: 1, done: 3 },
            working: 2,
            background: 0,
            panel_count: 6,
            machine: None,
            ..WorkspaceRow::default()
        };
        assert_eq!(
            workspace_count_entries(&mixed),
            [
                Some((Attention::NeedsYou, 1)),
                Some((Attention::Working, 2)),
                Some((Attention::Done, 3)),
            ]
        );

        let background_only = WorkspaceRow {
            attention: Attention::Background,
            waiting: Waiting::default(),
            working: 0,
            background: 2,
            panel_count: 2,
            machine: None,
            ..WorkspaceRow::default()
        };
        assert_eq!(
            workspace_count_entries(&background_only),
            [None, Some((Attention::Background, 2)), None]
        );

        let idle = WorkspaceRow {
            attention: Attention::Idle,
            waiting: Waiting::default(),
            working: 0,
            background: 0,
            panel_count: 3,
            machine: None,
            ..WorkspaceRow::default()
        };
        assert_eq!(workspace_count_entries(&idle), [None, None, None]);
    }

    #[test]
    fn painted_workspace_row_renders_state_counts_in_order_and_facts_when_room() {
        theme::set_theme(theme::ResolvedTheme::Dark);
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);

        let entry = sample_entry(
            false,
            WorkspaceRow {
                attention: Attention::NeedsYou,
                waiting: Waiting { needs_you: 1, done: 4 },
                working: 2,
                background: 0,
                panel_count: 7,
                machine: None,
                ..WorkspaceRow::default()
            },
        );
        let output = ctx
            .run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0))),
                    ..egui::RawInput::default()
                },
                |ui| {
                    let row = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, ROW_HEIGHT));
                    let _ = paint(ui, row, &entry, "3m", Mark::Open, false, false);
                },
            )
            .discard_textures();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        let x_of = |needle: &str| texts.iter().find(|(t, _)| t == needle).map(|(_, x)| *x);
        let x_needs = x_of("1").expect("needs_you count");
        let x_working = x_of("2").expect("working count");
        let x_done = x_of("4").expect("done count");
        let x_facts = x_of("7 panels").expect("facts text");
        assert!(x_needs < x_working && x_working < x_done && x_done < x_facts);
        let x_age = x_of("3m").expect("relative age text");
        assert!(x_age > x_of("Checkout redesign").expect("workspace name"));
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
                    let entry = sample_entry(
                        true,
                        WorkspaceRow {
                            attention: Attention::NeedsYou,
                            waiting: Waiting { needs_you: 1, done: 0 },
                            working: 0,
                            background: 0,
                            panel_count: 2,
                            machine: None,
                            ..WorkspaceRow::default()
                        },
                    );
                    parts = Some(paint(ui, row, &entry, "", Mark::Open, false, false));
                },
            )
            .discard_textures();
        let parts = parts.expect("painted parts");
        assert!(parts.fold.is_some());
        assert!(parts.text.height() > 22.0, "second line present: {:?}", parts.text);
    }
}
