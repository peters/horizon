//! Where the caret is in the rows that the field shows.

use egui::text::CCursor;
use egui::{Event, FontId, Id, Key, TextEdit, Ui};

use super::focus_height::{ComposerFrameLayout, draft_layout_job};
use crate::theme;

/// The caret of the field. Without an editor state yet, the caret is in the
/// only row that exists.
#[derive(Clone, Copy)]
pub(super) struct CaretRows {
    pub(super) on_first: bool,
    pub(super) on_last: bool,
    pub(super) char_idx: Option<usize>,
}

/// Read the caret, and its row when an arrow key of this frame needs it.
///
/// A row is a row on the screen: a long line that wraps has more than one. Only
/// at the outer rows can Up and Down leave the draft.
pub(super) fn caret_rows(ui: &Ui, id: Id, text: &str, field: &ComposerFrameLayout) -> CaretRows {
    let caret = TextEdit::load_state(ui.ctx(), id).and_then(|editor| editor.cursor.char_range());
    let mut rows = CaretRows {
        on_first: true,
        on_last: true,
        char_idx: None,
    };
    let Some(caret) = caret.map(|range| range.primary) else {
        return rows;
    };
    let index = usize::from(caret.index).min(text.chars().count());
    rows.char_idx = Some(index);
    if pressed_vertical_arrow(ui) {
        let job = draft_layout_job(
            text,
            &FontId::proportional(field.field_text.size),
            field.field_text.line_height,
            theme::FG(),
            field.wrap_width,
        );
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let row = galley
            .layout_from_cursor(CCursor {
                index: index.into(),
                ..caret
            })
            .row;
        rows.on_first = row == 0;
        rows.on_last = row + 1 >= galley.rows.len();
    }
    rows
}

fn pressed_vertical_arrow(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                Event::Key {
                    key: Key::ArrowUp | Key::ArrowDown,
                    pressed: true,
                    ..
                }
            )
        })
    })
}
