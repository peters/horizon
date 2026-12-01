//! The rows of the session pickup window.
//!
//! A row shows the title of a session, its program, its folder when shown
//! standalone, the time of its last activity and, when it has one, the reason
//! that it does not open. The press `Open` stands on the right of every row.
//! The whole row is a keyboard control as well: Tab reaches it and Enter opens
//! it.

use egui::epaint::text::VariationCoords;
use egui::{
    Button, Color32, CornerRadius, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, TextFormat, Ui,
    Vec2, text::LayoutJob,
};

use horizon_core::{PickupFolder, PickupRow};

use crate::theme;

/// The height of one row, in whole points.
pub(in crate::app) const ROW_HEIGHT: f32 = 44.0;
/// The space between two rows.
pub(in crate::app) const ROW_GAP: f32 = 4.0;
/// The space on both sides inside a row.
const ROW_PAD: f32 = 12.0;
/// The corner radius of a row.
const ROW_RADIUS: u8 = 10;
/// The width of the outline of a row.
const ROW_OUTLINE: f32 = 1.0;
/// The width of the ring that says where the keyboard is.
const FOCUS_RING: f32 = 2.0;
/// The font size of the title of a row.
const TITLE_FONT: f32 = 13.5;
/// The line height of that title.
const TITLE_LINE_HEIGHT: f32 = 17.0;
/// The font size of the line under the title.
const DETAIL_FONT: f32 = 11.5;
/// The line height of that line.
const DETAIL_LINE_HEIGHT: f32 = 15.0;
/// The width of the press of a row.
const OPEN_WIDTH: f32 = 74.0;
/// The height of that press.
const OPEN_HEIGHT: f32 = 26.0;
/// The font size of that press.
const OPEN_FONT: f32 = 12.0;
/// Inter font weights matching the sidebar typography.
const WEIGHT_REGULAR: f32 = 400.0;
const WEIGHT_SEMIBOLD: f32 = 620.0;
/// The text of the press of a row that opens at once.
pub(in crate::app) const OPEN: &str = "Open";
/// The text of the press of a row that another program has open now.
pub(in crate::app) const OPEN_ANYWAY: &str = "Open anyway";
/// The text of the press of a folder that opens more than one row.
pub(in crate::app) const OPEN_ALL: &str = "Open all";
/// The words between the parts of the line under the title.
const SEPARATOR: &str = " · ";

/// What a row says on its two lines.
#[must_use]
pub(in crate::app) fn row_lines(row: &PickupRow, folder: Option<&PickupFolder>) -> (String, String) {
    let (program, folder, tail) = detail_parts(row, folder);
    let mut parts = vec![program];
    if !folder.is_empty() {
        parts.push(folder);
    }
    parts.push(tail);
    (row.title.clone(), parts.join(SEPARATOR))
}

/// The three parts of the line under the title of a row: the program, the
/// folder of the session and the time with the state.
fn detail_parts(row: &PickupRow, folder: Option<&PickupFolder>) -> (String, String, String) {
    let mut tail = row.last_active.clone();
    if let Some(says) = row.state.says() {
        tail = format!("{tail}{SEPARATOR}{says}");
    }
    let folder = folder.map(folder_text).unwrap_or_default();
    (row.kind.display_name().to_string(), folder, tail)
}

/// The folder of a row, as its name and the path that holds it.
#[must_use]
pub(in crate::app) fn folder_text(folder: &PickupFolder) -> String {
    if folder.parent.is_empty() {
        folder.name.clone()
    } else {
        format!("{} in {}", folder.name, folder.parent)
    }
}

/// The words of the press of a row.
#[must_use]
pub(in crate::app) fn open_label(confirming: bool) -> &'static str {
    if confirming { OPEN_ANYWAY } else { OPEN }
}

/// What a press of the person on the pickup asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum PickupPress {
    /// Open the modal window of the full list.
    ShowAll,
    /// Open one row of one folder.
    Open { folder: usize, row: usize },
    /// Open the rows of one folder.
    OpenAll { folder: usize },
}

/// Paints one row inside `rect` and answers the press of the person.
pub(in crate::app) fn paint_row(
    ui: &mut Ui,
    rect: Rect,
    folder_index: usize,
    row_index: usize,
    row: &PickupRow,
    folder: Option<&PickupFolder>,
    confirming: bool,
) -> Option<PickupPress> {
    let id = ui.make_persistent_id(("pickup_row", folder_index, row.kind, &row.session_id));
    let whole = ui.interact(rect, id, Sense::click());
    let navigate = whole.has_focus() && press_enter(ui);
    if whole.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    whole.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, spoken(row)));
    paint_row_frame(ui, rect, whole.hovered(), whole.has_focus());

    let (title, detail) = row_lines(row, folder);
    let (_, folder_text, tail) = detail_parts(row, folder);
    let button_width = if confirming { OPEN_WIDTH + 34.0 } else { OPEN_WIDTH };
    let text_width = (rect.width() - 2.0 * ROW_PAD - button_width - 8.0).max(1.0);
    let painter = ui.painter();
    let title_top = rect.min.y + (ROW_HEIGHT - TITLE_LINE_HEIGHT - DETAIL_LINE_HEIGHT) * 0.5;
    let title = painter.layout_job(one_line_job(
        &title,
        TITLE_FONT,
        theme::FG(),
        WEIGHT_SEMIBOLD,
        text_width,
    ));
    painter.galley(Pos2::new(rect.min.x + ROW_PAD, title_top), title, theme::FG());
    let detail = painter.layout_job(detail_job(painter, &detail, &folder_text, &tail, text_width));
    painter.galley(
        Pos2::new(rect.min.x + ROW_PAD, title_top + TITLE_LINE_HEIGHT),
        detail,
        theme::FG_SOFT(),
    );

    let button_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - ROW_PAD - button_width, rect.center().y - OPEN_HEIGHT * 0.5),
        Vec2::new(button_width, OPEN_HEIGHT - 2.0),
    );
    let enabled = row.state.opens();
    let open = ui
        .put(
            button_rect,
            Button::new(
                egui::RichText::new(open_label(confirming))
                    .size(OPEN_FONT)
                    .color(if enabled { theme::FG() } else { theme::FG_DIM() }),
            )
            .fill(theme::alpha(theme::ACCENT(), if enabled { 26 } else { 8 }))
            .stroke(Stroke::new(
                1.0_f32,
                theme::alpha(theme::ACCENT(), if enabled { 120 } else { 40 }),
            ))
            .corner_radius(8.0),
        )
        .on_hover_text(open_hint(row, confirming));
    if !enabled {
        let open = open.clone();
        open.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                false,
                format!("{OPEN} is not possible: {}", row.state.says().unwrap_or_default()),
            )
        });
    }
    if (open.clicked() || whole.clicked() || navigate) && enabled {
        return Some(PickupPress::Open {
            folder: folder_index,
            row: row_index,
        });
    }
    None
}

/// The tooltip of the press of a row.
fn open_hint(row: &PickupRow, confirming: bool) -> String {
    if !row.state.opens() {
        return format!(
            "This session does not open: {}.",
            row.state.says().unwrap_or("the state of the session is unknown")
        );
    }
    if confirming {
        return "This program may open this session in two places at once. Press again to open it here.".to_string();
    }
    format!("Open this session of {} in its folder.", row.kind.display_name())
}

/// What a screen reader hears for one row.
#[must_use]
pub(in crate::app) fn spoken(row: &PickupRow) -> String {
    let mut parts = vec![
        row.title.clone(),
        row.kind.display_name().to_string(),
        row.last_active.clone(),
    ];
    if let Some(says) = row.state.says() {
        parts.push(says.to_string());
    }
    parts.push(OPEN.to_string());
    parts.join(". ")
}

/// Paints the header of one folder group and answers the press of `Open all`.
pub(in crate::app) fn paint_folder_header(
    ui: &mut Ui,
    rect: Rect,
    folder: &PickupFolder,
    index: usize,
    allow_open_all: bool,
) -> Option<PickupPress> {
    let painter = ui.painter();
    let name = painter.layout_job(one_line_job(
        &folder.name,
        13.0,
        theme::FG(),
        WEIGHT_SEMIBOLD,
        (rect.width() - ROW_PAD * 2.0).max(1.0),
    ));
    painter.galley(Pos2::new(rect.min.x + ROW_PAD, rect.min.y + 4.0), name, theme::FG());
    let parent = painter.layout_job(one_line_job(
        &folder.parent,
        DETAIL_FONT,
        theme::FG_SOFT(),
        WEIGHT_REGULAR,
        (rect.width() - ROW_PAD * 2.0).max(1.0),
    ));
    painter.galley(
        Pos2::new(rect.min.x + ROW_PAD, rect.min.y + 4.0 + TITLE_LINE_HEIGHT),
        parent,
        theme::FG_SOFT(),
    );
    if !allow_open_all {
        return None;
    }
    let count = folder.open_all_count();
    if count == 0 {
        return None;
    }
    let button_rect = Rect::from_min_size(
        Pos2::new(rect.max.x - ROW_PAD - OPEN_WIDTH - 20.0, rect.min.y + 8.0),
        Vec2::new(OPEN_WIDTH + 20.0, OPEN_HEIGHT),
    );
    let open_all = ui
        .put(
            button_rect,
            Button::new(
                egui::RichText::new(format!("{OPEN_ALL} ({count})"))
                    .size(OPEN_FONT)
                    .color(theme::FG()),
            )
            .fill(theme::alpha(theme::ACCENT(), 26))
            .stroke(Stroke::new(1.0_f32, theme::alpha(theme::ACCENT(), 120)))
            .corner_radius(8.0),
        )
        .on_hover_text(format!("Open {count} sessions of this folder at one press."));
    if open_all.clicked() {
        return Some(PickupPress::OpenAll { folder: index });
    }
    None
}

/// The height of the header of one folder group, in whole points.
pub(in crate::app) const fn folder_header_height() -> f32 {
    38.0
}

/// The space between a folder header and its first row.
pub(in crate::app) const HEADER_GAP: f32 = 4.0;
/// The space between two folder groups.
pub(in crate::app) const FOLDER_GAP: f32 = 10.0;

/// The vertical height of one folder group with `row_count` visible rows when
/// `item_spacing.y` is zero.
#[must_use]
pub(in crate::app) fn group_height(row_count: usize) -> f32 {
    let rows = u16::try_from(row_count).map_or(f32::MAX, f32::from);
    let gaps = u16::try_from(row_count.saturating_sub(1)).map_or(f32::MAX, f32::from);
    folder_header_height() + HEADER_GAP + rows * ROW_HEIGHT + gaps * ROW_GAP
}

/// Paints the background of a row and its focus ring.
fn paint_row_frame(ui: &Ui, rect: Rect, hovered: bool, focused: bool) {
    let painter = ui.painter();
    let radius = CornerRadius::same(ROW_RADIUS);
    let fill = if hovered {
        theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.10)
    } else {
        theme::PANEL_BG_ALT()
    };
    painter.rect_filled(rect, radius, fill);
    let outline = if hovered || focused {
        theme::ACCENT()
    } else {
        theme::BORDER_SUBTLE()
    };
    painter.rect_stroke(rect, radius, Stroke::new(ROW_OUTLINE, outline), StrokeKind::Inside);
    if focused {
        painter.rect_stroke(
            rect.expand(1.0),
            CornerRadius::same(ROW_RADIUS + 1),
            Stroke::new(FOCUS_RING, theme::FG()),
            StrokeKind::Outside,
        );
    }
}

/// A press of Enter on the widget that holds the keyboard.
fn press_enter(ui: &mut Ui) -> bool {
    ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
}

/// The line under the title of a row: the program at its start, the time and
/// the state at its end, and the folder between them cut in its middle when the
/// row cannot hold it whole.
fn detail_job(painter: &Painter, detail: &str, folder: &str, tail: &str, max_width: f32) -> LayoutJob {
    let width_of = |text: &str| {
        painter
            .layout_no_wrap(text.to_owned(), FontId::proportional(DETAIL_FONT), theme::FG_SOFT())
            .size()
            .x
    };
    let text = if folder.is_empty() || width_of(detail) <= max_width {
        detail.to_owned()
    } else {
        let contains = format!("{folder}{SEPARATOR}{tail}");
        let head = detail.strip_suffix(contains.as_str()).unwrap_or(detail);
        let end = format!("{SEPARATOR}{tail}");
        let room = max_width - width_of(head) - width_of(&end);
        format!("{head}{}{end}", cut_in_the_middle(folder, room, width_of))
    };
    one_line_job(&text, DETAIL_FONT, theme::FG_SOFT(), WEIGHT_REGULAR, max_width)
}

/// `text` with as much of its start and of its end as fit in `room` points, and
/// an ellipsis between them.
fn cut_in_the_middle(text: &str, room: f32, width_of: impl Fn(&str) -> f32) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 2 {
        return text.to_owned();
    }
    let join = |keep: usize| {
        let front = keep.div_ceil(2);
        let back = keep - front;
        let mut cut: String = chars[..front].iter().collect();
        cut.push('…');
        cut.extend(chars[chars.len() - back..].iter());
        cut
    };
    let mut low = 2usize;
    let mut high = chars.len();
    let mut best = join(2);
    while low <= high {
        let mid = low + (high - low) / 2;
        let candidate = join(mid);
        if width_of(&candidate) <= room {
            best = candidate;
            low = mid + 1;
        } else if mid == 2 {
            break;
        } else {
            high = mid - 1;
        }
    }
    best
}

/// One line of `text` at `size` and `weight`, cut to `max_width` with an ellipsis.
fn one_line_job(text: &str, size: f32, color: Color32, weight: f32, max_width: f32) -> LayoutJob {
    let mut format = TextFormat {
        font_id: FontId::proportional(size),
        color,
        ..Default::default()
    };
    if (weight - WEIGHT_REGULAR).abs() > f32::EPSILON {
        format.coords = VariationCoords::new([(b"wght", weight)]);
    }
    let mut job = LayoutJob::single_section(text.to_owned(), format);
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

pub(super) struct FilteredFolder {
    pub(super) folder_index: usize,
    pub(super) row_indices: Vec<usize>,
}

#[must_use]
pub(super) fn filtered_body_height(filtered: &[FilteredFolder]) -> f32 {
    let groups: f32 = filtered.iter().map(|group| group_height(group.row_indices.len())).sum();
    let gaps = u16::try_from(filtered.len().saturating_sub(1)).map_or(0.0, f32::from) * FOLDER_GAP;
    groups + gaps + 2.0
}

#[must_use]
pub(super) fn filter_groups(folders: &[PickupFolder], query: &str) -> Vec<FilteredFolder> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|token| !token.is_empty())
        .collect();
    folders
        .iter()
        .enumerate()
        .filter_map(|(folder_index, folder)| {
            let row_indices: Vec<usize> = folder
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row_matches_tokens(folder, row, &tokens))
                .map(|(row_index, _)| row_index)
                .collect();
            (!row_indices.is_empty()).then_some(FilteredFolder {
                folder_index,
                row_indices,
            })
        })
        .collect()
}

fn row_matches_tokens(folder: &PickupFolder, row: &PickupRow, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let title = row.title.to_lowercase();
    let folder_name = folder.name.to_lowercase();
    let parent = folder.parent.to_lowercase();
    let program = row.kind.display_name().to_lowercase();
    tokens.iter().all(|token| {
        title.contains(token) || folder_name.contains(token) || parent.contains(token) || program.contains(token)
    })
}

/// The rows that `Open all` of `folder` opens.
#[must_use]
pub(in crate::app) fn open_all_rows(folder: &PickupFolder) -> Vec<PickupRow> {
    let count = folder.open_all_count();
    folder
        .rows
        .iter()
        .filter(|row| row.state.opens() && !row.state.asks_first())
        .take(count)
        .cloned()
        .collect()
}

/// The name of the workspace of `folder`: the name of the folder itself.
#[must_use]
pub(in crate::app) fn folder_name(folder: &std::path::Path) -> String {
    folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| folder.display().to_string())
}

/// The line under the title of the window.
#[must_use]
pub(in crate::app) fn summary_line(is_empty: bool, folders: &[PickupFolder]) -> String {
    if is_empty {
        return "Newest first".to_string();
    }
    let rows = folders.iter().map(|folder| folder.rows.len()).sum::<usize>();
    let folder_count = folders.len();
    let sessions = if rows == 1 { "session" } else { "sessions" };
    let places = if folder_count == 1 { "folder" } else { "folders" };
    format!("{rows} {sessions} in {folder_count} {places} · Newest first")
}
