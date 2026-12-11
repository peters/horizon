//! Docked find bar UI for the Conversation view (pure chrome, fixed sizes).

use std::sync::Arc;

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, Id, Layout, Margin, Painter, Pos2, Rect,
    Role, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use horizon_core::{FIND_QUERY_MAX_CHARS, FindCounts};

use crate::theme;

use super::find::FindScope;

/// Bar height when the conversation view is at least [`FIND_BAR_NARROW_THRESHOLD`] pt wide.
pub const FIND_BAR_HEIGHT_WIDE: f32 = 48.0;
/// Bar height when the conversation view is narrower than [`FIND_BAR_NARROW_THRESHOLD`] pt.
pub const FIND_BAR_HEIGHT_NARROW: f32 = 84.0;
/// View width threshold below which the find bar wraps into two rows.
pub const FIND_BAR_NARROW_THRESHOLD: f32 = 520.0;
/// Search well height in logical points (Menu search field recipe).
pub const FIND_WELL_HEIGHT: f32 = 32.0;
/// Square button size for Previous, Next, and Close.
pub const FIND_BUTTON_SIZE: f32 = 28.0;
/// Maximum combined width of the well and the Previous/Next buttons.
pub const FIND_WELL_AND_NAV_MAX_WIDTH: f32 = 460.0;

const BAR_PAD_Y: f32 = 8.0;
const ROW_GAP: f32 = 8.0;
const WELL_RADIUS: u8 = 8;
const WELL_NAV_GAP: f32 = 6.0;
const NAV_BTN_GAP: f32 = 4.0;
const NAV_CHIPS_GAP: f32 = 12.0;
const CHIP_GAP: f32 = 6.0;
const CHIP_HEIGHT: f32 = 28.0;
const CHIP_RADIUS: u8 = 8;
const CHIP_PAD_X: f32 = 10.0;
const BUTTON_RADIUS: u8 = 7;
const CASE_BTN_HEIGHT: f32 = 22.0;
const CASE_BTN_WIDTH: f32 = 26.0;
const CASE_BTN_RADIUS: u8 = 5;
const OLDER_HISTORY_TEXT_FULL: &str = "Older messages are not searched";
const OLDER_HISTORY_TEXT_SHORT: &str = "Older not searched";

/// Which form of the older-history notice fits after the scope chips.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OlderHistoryNotice {
    #[default]
    None,
    Short,
    Full,
}

/// Choose full, short, or no older-history notice from the remaining horizontal
/// room after the scope chips and the measured widths of both forms.
#[must_use]
pub fn choose_older_history_notice(available_width: f32, full_width: f32, short_width: f32) -> OlderHistoryNotice {
    if full_width <= available_width + 0.5 {
        OlderHistoryNotice::Full
    } else if short_width <= available_width + 0.5 {
        OlderHistoryNotice::Short
    } else {
        OlderHistoryNotice::None
    }
}

/// Stable widget IDs for every interactive control in one panel's find bar.
#[derive(Clone, Copy, Debug)]
pub struct FindBarIds {
    pub field: Id,
    pub case_toggle: Id,
    pub prev: Id,
    pub next: Id,
    pub scope_all: Id,
    pub scope_person: Id,
    pub scope_agent: Id,
    pub scope_code: Id,
    pub close: Id,
}

impl FindBarIds {
    /// Build deterministic per-panel widget IDs for the find bar.
    #[must_use]
    pub fn for_panel(panel_id: u64) -> Self {
        Self {
            field: Id::unique(("conv_find_field", panel_id)),
            case_toggle: Id::unique(("conv_find_case", panel_id)),
            prev: Id::unique(("conv_find_prev", panel_id)),
            next: Id::unique(("conv_find_next", panel_id)),
            scope_all: Id::unique(("conv_find_scope_all", panel_id)),
            scope_person: Id::unique(("conv_find_scope_person", panel_id)),
            scope_agent: Id::unique(("conv_find_scope_agent", panel_id)),
            scope_code: Id::unique(("conv_find_scope_code", panel_id)),
            close: Id::unique(("conv_find_close", panel_id)),
        }
    }

    /// All nine interactive widget IDs of the bar.
    #[must_use]
    pub const fn all(self) -> [Id; 9] {
        [
            self.field,
            self.case_toggle,
            self.prev,
            self.next,
            self.scope_all,
            self.scope_person,
            self.scope_agent,
            self.scope_code,
            self.close,
        ]
    }

    /// Widget ID for a specific scope chip.
    #[must_use]
    pub const fn scope_id(self, scope: FindScope) -> Id {
        match scope {
            FindScope::All => self.scope_all,
            FindScope::Person => self.scope_person,
            FindScope::Agent => self.scope_agent,
            FindScope::Code => self.scope_code,
        }
    }

    /// Whether any widget of this bar currently holds keyboard focus.
    #[must_use]
    pub fn any_has_focus(self, ctx: &egui::Context) -> bool {
        ctx.memory(|mem| mem.focused().is_some_and(|id| self.all().contains(&id)))
    }

    /// Whether any widget of this bar held keyboard focus on the previous frame.
    #[must_use]
    pub fn any_had_focus_last_frame(self, ctx: &egui::Context) -> bool {
        ctx.memory(|mem| self.all().iter().any(|&id| mem.had_focus_last_frame(id)))
    }
}

/// Whether the find bar uses the two-row narrow layout for a given conversation
/// view width.
#[must_use]
pub fn is_find_bar_narrow(view_width: f32) -> bool {
    view_width < FIND_BAR_NARROW_THRESHOLD
}

/// Height of the find bar for a given conversation view width.
#[must_use]
pub fn find_bar_height(view_width: f32) -> f32 {
    if is_find_bar_narrow(view_width) {
        FIND_BAR_HEIGHT_NARROW
    } else {
        FIND_BAR_HEIGHT_WIDE
    }
}

/// Display counter state inside the search well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindCounterText {
    /// Query is empty or worker counts have not arrived yet.
    Empty,
    /// `current` (1-based) of `total` matches.
    Position { current: u32, total: u32 },
    /// Worker confirmed zero matches in the active scope.
    NoMatches,
}

/// Inputs for rendering the docked find bar for one frame.
pub struct FindBarInput<'a> {
    pub ids: FindBarIds,
    pub interactive: bool,
    pub narrow: bool,
    pub content_left_x: f32,
    pub content_right_x: f32,
    pub focus_field: bool,
    pub select_all: bool,
    pub counter: FindCounterText,
    pub counts: Option<&'a FindCounts>,
    pub older_history_unsearched: bool,
}

/// Actions and geometry reported by [`show_find_bar`].
#[derive(Clone, Copy, Debug)]
pub struct FindBarOutput {
    pub query_changed: bool,
    pub case_toggled: bool,
    pub scope_changed: Option<FindScope>,
    pub prev_clicked: bool,
    pub next_clicked: bool,
    pub close_clicked: bool,
    #[cfg(test)]
    pub bar_rect: Rect,
    #[cfg(test)]
    pub well_rect: Rect,
    #[cfg(test)]
    pub close_rect: Rect,
    #[cfg(test)]
    pub chips_drawn_count: usize,
    pub older_history_notice: OlderHistoryNotice,
}

impl FindBarOutput {
    fn new(bar_rect: Rect) -> Self {
        #[cfg(not(test))]
        let _ = bar_rect;
        Self {
            query_changed: false,
            case_toggled: false,
            scope_changed: None,
            prev_clicked: false,
            next_clicked: false,
            close_clicked: false,
            #[cfg(test)]
            bar_rect,
            #[cfg(test)]
            well_rect: Rect::NOTHING,
            #[cfg(test)]
            close_rect: Rect::NOTHING,
            #[cfg(test)]
            chips_drawn_count: 0,
            older_history_notice: OlderHistoryNotice::None,
        }
    }
}

fn layout_older_history_galleys(painter: &Painter) -> (Arc<Galley>, Arc<Galley>) {
    (
        painter.layout_no_wrap(
            OLDER_HISTORY_TEXT_FULL.to_owned(),
            FontId::proportional(11.5),
            theme::FG_DIM(),
        ),
        painter.layout_no_wrap(
            OLDER_HISTORY_TEXT_SHORT.to_owned(),
            FontId::proportional(11.5),
            theme::FG_DIM(),
        ),
    )
}

/// Render the docked find bar inside `rect`.
pub fn show_find_bar(
    ui: &mut Ui,
    rect: Rect,
    query: &mut String,
    match_case: &mut bool,
    scope: FindScope,
    input: &FindBarInput<'_>,
) -> FindBarOutput {
    let mut out = FindBarOutput::new(rect);

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, theme::PANEL_BG_ALT());
    let border_stroke = Stroke::new(1.0, theme::BORDER_SUBTLE());
    painter.line_segment(
        [pos2(rect.min.x, rect.min.y + 0.5), pos2(rect.max.x, rect.min.y + 0.5)],
        border_stroke,
    );
    painter.line_segment(
        [pos2(rect.min.x, rect.max.y - 0.5), pos2(rect.max.x, rect.max.y - 0.5)],
        border_stroke,
    );

    let narrow = input.narrow;
    let row1_top = rect.min.y + BAR_PAD_Y;
    let row1_center_y = row1_top + FIND_WELL_HEIGHT * 0.5;
    let left_x = input.content_left_x;
    let right_x = input.content_right_x;

    let close_rect = Rect::from_min_size(
        pos2(
            (right_x - FIND_BUTTON_SIZE).max(left_x),
            row1_center_y - FIND_BUTTON_SIZE * 0.5,
        ),
        vec2(FIND_BUTTON_SIZE, FIND_BUTTON_SIZE),
    );
    #[cfg(test)]
    {
        out.close_rect = close_rect;
    }

    let older_galleys = input
        .older_history_unsearched
        .then(|| layout_older_history_galleys(ui.painter()));

    let nav_pair_w = WELL_NAV_GAP + FIND_BUTTON_SIZE + NAV_BTN_GAP + FIND_BUTTON_SIZE;
    let available_row1 = (close_rect.min.x - 8.0 - left_x).max(80.0);
    let well_and_nav_w = if narrow {
        available_row1
    } else {
        // Leave room for the measured chips and optional older-history notice
        // when wide, while never exceeding FIND_WELL_AND_NAV_MAX_WIDTH (460 pt).
        let chips_total_w: f32 = FindScope::ALL
            .iter()
            .enumerate()
            .map(|(idx, &candidate)| {
                let count = input.counts.map(|c| candidate.total_count(c));
                let w = measure_scope_chip_width(ui.painter(), candidate, count);
                if idx > 0 { w + CHIP_GAP } else { w }
            })
            .sum();
        let older_w = older_galleys
            .as_ref()
            .map_or(0.0, |(full, _)| CHIP_GAP + 6.0 + full.size().x);
        let reserve_right = NAV_CHIPS_GAP + chips_total_w + older_w;
        let preferred = (available_row1 - reserve_right).max(260.0);
        available_row1.min(preferred).min(FIND_WELL_AND_NAV_MAX_WIDTH)
    };
    let well_w = (well_and_nav_w - nav_pair_w).max(60.0);
    let well_rect = Rect::from_min_size(pos2(left_x, row1_top), vec2(well_w, FIND_WELL_HEIGHT));
    #[cfg(test)]
    {
        out.well_rect = well_rect;
    }

    let prev_rect = Rect::from_min_size(
        pos2(well_rect.max.x + WELL_NAV_GAP, row1_center_y - FIND_BUTTON_SIZE * 0.5),
        vec2(FIND_BUTTON_SIZE, FIND_BUTTON_SIZE),
    );
    let next_rect = Rect::from_min_size(
        pos2(prev_rect.max.x + NAV_BTN_GAP, row1_center_y - FIND_BUTTON_SIZE * 0.5),
        vec2(FIND_BUTTON_SIZE, FIND_BUTTON_SIZE),
    );

    show_search_well(ui, well_rect, query, match_case, input, &mut out);
    if show_nav_button(ui, prev_rect, input.ids.prev, "Previous match", true, input.interactive) {
        out.prev_clicked = true;
    }
    if show_nav_button(ui, next_rect, input.ids.next, "Next match", false, input.interactive) {
        out.next_clicked = true;
    }

    let (chips_start_x, chips_top_y, chips_max_x) = if narrow {
        (left_x, row1_top + FIND_WELL_HEIGHT + ROW_GAP, right_x)
    } else {
        (
            next_rect.max.x + NAV_CHIPS_GAP,
            row1_center_y - CHIP_HEIGHT * 0.5,
            close_rect.min.x - 8.0,
        )
    };
    show_scope_chips_and_history_note(
        ui,
        rect,
        chips_start_x,
        chips_top_y,
        chips_max_x,
        scope,
        older_galleys,
        input,
        &mut out,
    );

    if show_close_button(ui, close_rect, input.ids.close, input.interactive) {
        out.close_clicked = true;
    }

    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "chip row placement takes bar rect, row bounds, active scope, notice galley, input, and output"
)]
fn show_scope_chips_and_history_note(
    ui: &mut Ui,
    bar_rect: Rect,
    start_x: f32,
    top_y: f32,
    max_x: f32,
    scope: FindScope,
    older_galleys: Option<(Arc<Galley>, Arc<Galley>)>,
    input: &FindBarInput<'_>,
    out: &mut FindBarOutput,
) {
    let mut chip_cursor = start_x;
    for candidate in FindScope::ALL {
        let count = input.counts.map(|c| candidate.total_count(c));
        let chip_w = measure_scope_chip_width(ui.painter(), candidate, count);
        if chip_cursor + chip_w > max_x + 0.5 {
            break;
        }
        let chip_rect = Rect::from_min_size(pos2(chip_cursor, top_y), vec2(chip_w, CHIP_HEIGHT));
        if show_scope_chip(
            ui,
            chip_rect,
            input.ids.scope_id(candidate),
            candidate,
            count,
            candidate == scope,
            input.interactive,
        ) && candidate != scope
        {
            out.scope_changed = Some(candidate);
        }
        #[cfg(test)]
        {
            out.chips_drawn_count += 1;
        }
        chip_cursor = chip_rect.max.x + CHIP_GAP;
    }

    if let Some((full_galley, short_galley)) = older_galleys {
        let text_x = chip_cursor + 6.0;
        let available_w = (max_x - text_x).max(0.0);
        let choice = choose_older_history_notice(available_w, full_galley.size().x, short_galley.size().x);
        out.older_history_notice = choice;
        let chosen = match choice {
            OlderHistoryNotice::Full => Some(full_galley),
            OlderHistoryNotice::Short => Some(short_galley),
            OlderHistoryNotice::None => None,
        };
        if let Some(galley) = chosen {
            let text_y = top_y + (CHIP_HEIGHT - galley.size().y) * 0.5;
            ui.painter_at(bar_rect)
                .galley(pos2(text_x, text_y), galley, Color32::TRANSPARENT);
        }
    }
}

fn paint_well_backdrop(ui: &Ui, well_rect: Rect, field_focused: bool, well_hovered: bool, has_query: bool) {
    let painter = ui.painter_at(well_rect);
    painter.rect_filled(well_rect, CornerRadius::same(WELL_RADIUS), theme::BG());
    let outline_color = if field_focused {
        theme::alpha(theme::ACCENT(), 200)
    } else if well_hovered {
        theme::alpha(theme::ACCENT(), 160)
    } else {
        theme::alpha(theme::BORDER_STRONG(), 200)
    };
    painter.rect_stroke(
        well_rect,
        CornerRadius::same(WELL_RADIUS),
        Stroke::new(1.0, outline_color),
        StrokeKind::Inside,
    );
    let top_line_alpha = if field_focused { 28 } else { 16 };
    painter.line_segment(
        [
            pos2(well_rect.min.x + 12.0, well_rect.min.y + 1.0),
            pos2(well_rect.max.x - 12.0, well_rect.min.y + 1.0),
        ],
        Stroke::new(1.0, theme::alpha(theme::FG(), top_line_alpha)),
    );
    let mark_color = if field_focused || has_query {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    paint_well_search_mark(&painter, pos2(well_rect.min.x + 15.0, well_rect.center().y), mark_color);
}

fn paint_well_counter(ui: &Ui, well_rect: Rect, counter_right: f32, counter: &FindCounterText) -> f32 {
    let painter = ui.painter_at(well_rect);
    match counter {
        FindCounterText::Empty => 0.0,
        FindCounterText::Position { current, total } => {
            let text = format!("{current} of {total}");
            let galley = ui
                .painter()
                .layout_no_wrap(text, FontId::monospace(11.5), theme::FG_SOFT());
            let w = galley.size().x;
            let pos = pos2(counter_right - w, well_rect.center().y - galley.size().y * 0.5);
            painter.galley(pos, galley, Color32::TRANSPARENT);
            w + 8.0
        }
        FindCounterText::NoMatches => {
            let galley =
                ui.painter()
                    .layout_no_wrap("No matches".to_owned(), FontId::monospace(11.5), theme::PALETTE_RED());
            let w = galley.size().x;
            let pos = pos2(counter_right - w, well_rect.center().y - galley.size().y * 0.5);
            painter.galley(pos, galley, Color32::TRANSPARENT);
            w + 8.0
        }
    }
}

fn show_search_well(
    ui: &mut Ui,
    well_rect: Rect,
    query: &mut String,
    match_case: &mut bool,
    input: &FindBarInput<'_>,
    out: &mut FindBarOutput,
) {
    let field_focused = ui.memory(|mem| mem.has_focus(input.ids.field));
    let well_hovered = input.interactive && ui.rect_contains_pointer(well_rect);
    paint_well_backdrop(ui, well_rect, field_focused, well_hovered, !query.is_empty());

    let case_rect = Rect::from_min_size(
        pos2(
            well_rect.max.x - 5.0 - CASE_BTN_WIDTH,
            well_rect.center().y - CASE_BTN_HEIGHT * 0.5,
        ),
        vec2(CASE_BTN_WIDTH, CASE_BTN_HEIGHT),
    );
    if show_case_toggle(ui, case_rect, input.ids.case_toggle, *match_case, input.interactive) {
        *match_case = !*match_case;
        out.case_toggled = true;
    }

    let counter_right = case_rect.min.x - 8.0;
    let counter_width = paint_well_counter(ui, well_rect, counter_right, &input.counter);

    // TextEdit inside well: starts 28 from left, stops before counter.
    let text_min_x = well_rect.min.x + 28.0;
    let text_max_x = (counter_right - counter_width).max(text_min_x + 24.0);
    let text_rect = Rect::from_min_max(pos2(text_min_x, well_rect.min.y), pos2(text_max_x, well_rect.max.y));

    // Clicking padding/mark inside well (outside the Aa toggle) focuses the field.
    if input.interactive {
        let click_in_well = ui.input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| well_rect.contains(pos) && !case_rect.contains(pos))
        });
        if click_in_well {
            ui.memory_mut(|mem| mem.request_focus(input.ids.field));
        }
    }

    let before = query.clone();
    let mut edit_output = None;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.visuals_mut().weak_text_color = Some(theme::FG_DIM());
            let edit = TextEdit::singleline(query)
                .id(input.ids.field)
                .frame(Frame::NONE.inner_margin(Margin::symmetric(0, 6)))
                .font(FontId::proportional(13.0))
                .text_color(theme::FG())
                .hint_text(egui::RichText::new("Find in conversation").size(12.0))
                .char_limit(FIND_QUERY_MAX_CHARS)
                .desired_width(text_rect.width())
                .interactive(input.interactive);
            let output = edit.show(ui);
            output
                .response
                .widget_info(|| WidgetInfo::labeled(Role::TextInput, input.interactive, "Find in conversation"));
            edit_output = Some(output);
        },
    );

    // Strip any line breaks from pasted text and re-enforce the character cap.
    if query.contains(['\n', '\r']) {
        query.retain(|ch| ch != '\n' && ch != '\r');
        if query.chars().count() > FIND_QUERY_MAX_CHARS {
            let cut = query
                .char_indices()
                .nth(FIND_QUERY_MAX_CHARS)
                .map_or(query.len(), |(idx, _)| idx);
            query.truncate(cut);
        }
    }
    if *query != before {
        out.query_changed = true;
    }

    if input.focus_field && input.interactive {
        ui.memory_mut(|mem| mem.request_focus(input.ids.field));
        if input.select_all
            && let Some(mut output) = edit_output
        {
            let char_len = query.chars().count();
            output.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(char_len),
            )));
            output.state.store(ui.ctx(), input.ids.field);
        }
    }
}

fn show_case_toggle(ui: &mut Ui, rect: Rect, id: Id, active: bool, interactive: bool) -> bool {
    let response = ui.interact(rect, id, if interactive { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::labeled(Role::Button, interactive, "Match case"));
    let hovered = interactive && response.hovered();
    let focused = interactive && response.has_focus();
    let fill = if active {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.35)
    } else if hovered {
        theme::blend(theme::BG_ELEVATED(), theme::FG(), 0.08)
    } else {
        theme::BG_ELEVATED()
    };
    let text_color = if active || hovered {
        theme::FG()
    } else {
        theme::FG_DIM()
    };

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(CASE_BTN_RADIUS), fill);
    if focused {
        painter.rect_stroke(
            rect,
            CornerRadius::same(CASE_BTN_RADIUS),
            Stroke::new(2.0, theme::FG()),
            StrokeKind::Inside,
        );
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        "Aa",
        FontId::proportional(10.0),
        text_color,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    interactive && response.clicked()
}

fn show_nav_button(ui: &mut Ui, rect: Rect, id: Id, label: &str, up: bool, interactive: bool) -> bool {
    let response = ui.interact(rect, id, if interactive { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::labeled(Role::Button, interactive, label));
    let hovered = interactive && response.hovered();
    let focused = interactive && response.has_focus();
    let fill = if hovered {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.16)
    } else {
        theme::PANEL_BG_ALT()
    };
    let stroke = if focused {
        Stroke::new(2.0, theme::FG())
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(BUTTON_RADIUS), fill);
    painter.rect_stroke(rect, CornerRadius::same(BUTTON_RADIUS), stroke, StrokeKind::Inside);

    let icon_color = if hovered || focused {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    paint_arrow_glyph(&painter, rect.center(), up, icon_color);
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    interactive && response.clicked()
}

fn measure_scope_chip_width(painter: &Painter, scope: FindScope, count: Option<u32>) -> f32 {
    let label_galley = painter.layout_no_wrap(scope.label().to_owned(), FontId::proportional(12.5), theme::FG());
    let mut w = CHIP_PAD_X * 2.0 + label_galley.size().x;
    if let Some(n) = count {
        let count_galley = painter.layout_no_wrap(n.to_string(), FontId::proportional(10.5), theme::FG_DIM());
        w += 6.0 + count_galley.size().x;
    }
    w.ceil()
}

fn show_scope_chip(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    scope: FindScope,
    count: Option<u32>,
    selected: bool,
    interactive: bool,
) -> bool {
    let response = ui.interact(rect, id, if interactive { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::labeled(Role::Button, interactive, scope.label()));
    let hovered = interactive && response.hovered();
    let focused = interactive && response.has_focus();

    let fill = if selected {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.22)
    } else if hovered {
        theme::blend(theme::PANEL_BG_ALT(), theme::FG(), 0.06)
    } else {
        theme::PANEL_BG_ALT()
    };
    let outline = if focused {
        Stroke::new(2.0, theme::FG())
    } else if selected {
        Stroke::new(1.0, theme::ACCENT())
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE())
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(CHIP_RADIUS), fill);
    painter.rect_stroke(rect, CornerRadius::same(CHIP_RADIUS), outline, StrokeKind::Inside);

    let label_color = if selected || hovered {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    let label_galley = ui
        .painter()
        .layout_no_wrap(scope.label().to_owned(), FontId::proportional(12.5), label_color);
    let label_x = rect.min.x + CHIP_PAD_X;
    let label_y = rect.center().y - label_galley.size().y * 0.5;
    let after_label_x = label_x + label_galley.size().x;
    painter.galley(pos2(label_x, label_y), label_galley, Color32::TRANSPARENT);

    if let Some(n) = count {
        let count_galley = ui
            .painter()
            .layout_no_wrap(n.to_string(), FontId::proportional(10.5), theme::FG_DIM());
        let count_y = rect.center().y - count_galley.size().y * 0.5;
        painter.galley(pos2(after_label_x + 6.0, count_y), count_galley, Color32::TRANSPARENT);
    }

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    interactive && response.clicked()
}

fn show_close_button(ui: &mut Ui, rect: Rect, id: Id, interactive: bool) -> bool {
    let response = ui.interact(rect, id, if interactive { Sense::click() } else { Sense::hover() });
    response.widget_info(|| WidgetInfo::labeled(Role::Button, interactive, "Close find bar"));
    let hovered = interactive && response.hovered();
    let focused = interactive && response.has_focus();
    let painter = ui.painter_at(rect);
    if hovered {
        painter.rect_filled(
            rect,
            CornerRadius::same(BUTTON_RADIUS),
            theme::alpha(theme::PANEL_BG_ALT(), 160),
        );
    }
    if focused {
        painter.rect_stroke(
            rect,
            CornerRadius::same(BUTTON_RADIUS),
            Stroke::new(2.0, theme::FG()),
            StrokeKind::Inside,
        );
    }
    let icon_color = if hovered || focused {
        theme::FG()
    } else {
        theme::FG_SOFT()
    };
    let r = 4.2_f32;
    let c = rect.center();
    let stroke = Stroke::new(1.5, icon_color);
    painter.line_segment([pos2(c.x - r, c.y - r), pos2(c.x + r, c.y + r)], stroke);
    painter.line_segment([pos2(c.x + r, c.y - r), pos2(c.x - r, c.y + r)], stroke);
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    interactive && response.clicked()
}

fn paint_well_search_mark(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.4, color);
    let lens_center = pos2(center.x - 1.2, center.y - 1.2);
    let radius = 4.0;
    painter.circle_stroke(lens_center, radius, stroke);
    let handle_start = lens_center + vec2(radius * 0.72, radius * 0.72);
    let handle_end = handle_start + vec2(3.0, 3.0);
    painter.line_segment([handle_start, handle_end], stroke);
}

fn paint_arrow_glyph(painter: &Painter, center: Pos2, up: bool, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.line_segment([pos2(center.x, center.y - 4.5), pos2(center.x, center.y + 4.5)], stroke);
    let head = if up {
        vec![
            pos2(center.x - 3.5, center.y - 1.0),
            pos2(center.x, center.y - 4.5),
            pos2(center.x + 3.5, center.y - 1.0),
        ]
    } else {
        vec![
            pos2(center.x - 3.5, center.y + 1.0),
            pos2(center.x, center.y + 4.5),
            pos2(center.x + 3.5, center.y + 1.0),
        ]
    };
    painter.add(egui::Shape::line(head, stroke));
}
