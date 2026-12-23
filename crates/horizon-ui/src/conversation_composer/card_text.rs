//! Size of the text on an open card. The card belongs to the conversation, so
//! its text grows with the text size of the conversation and of the draft
//! field. The base sizes are the sizes on a panel with the default text.

use std::sync::Arc;

use egui::text::{LayoutJob, TextWrapping};
use egui::{FontId, Galley, TextStyle, Ui};

use super::FieldText;

/// Body text size at which the card has its base sizes.
const BASE_BODY_SIZE: f32 = 15.0;
/// Panel height that the card needs for each 1.0 of its scale.
const HEIGHT_PER_SCALE: f32 = 360.0;
/// Width inside the composer that the card needs for each 1.0 of its scale.
const WIDTH_PER_SCALE: f32 = 300.0;

/// The scale travels in the style of the card `Ui`, so each part of the card
/// reads the same value and a new part cannot miss it.
fn scale_style() -> TextStyle {
    TextStyle::Name("conversation_card_scale".into())
}

/// Panel height that a card needs for each line of its title.
const HEIGHT_PER_TITLE_ROW: f32 = 150.0;
const MOST_TITLE_ROWS: u8 = 4;

/// The most lines that a card title may use. The title is what the person
/// answers, so it is cut only when it would take the room of the choices.
/// Like the scale, the limit reads the panel and not the card.
pub(super) fn most_title_rows(panel_height: f32) -> usize {
    (1..=MOST_TITLE_ROWS)
        .rev()
        .find(|rows| panel_height >= f32::from(*rows) * HEIGHT_PER_TITLE_ROW)
        .unwrap_or(1)
        .into()
}

/// Lay out `job` in the width of `ui` on at most `most_rows` lines. A longer
/// title ends with an ellipsis and shows its full text on hover.
pub(super) fn title_galley(ui: &Ui, mut job: LayoutJob, most_rows: usize) -> Arc<Galley> {
    job.wrap = TextWrapping {
        max_width: ui.available_width(),
        max_rows: most_rows,
        ..TextWrapping::default()
    };
    ui.painter().layout_job(job)
}

/// Give the parts of the card in `ui` the scale of `field_text`. Smaller
/// conversation text does not make the card smaller: its base sizes are
/// already the smallest readable sizes.
///
/// A short or a narrow panel limits the scale, so the choices of the card
/// stay readable in it. The limit reads the panel and the width of the
/// composer, not the card, so it cannot change with the height that the card
/// gets.
pub(super) fn set_card_scale(ui: &mut Ui, field_text: FieldText, panel_height: f32, width: f32) {
    let tall = (panel_height / HEIGHT_PER_SCALE).max(1.0);
    let wide = (width / WIDTH_PER_SCALE).max(1.0);
    let scale = (field_text.size / BASE_BODY_SIZE).max(1.0).min(tall).min(wide);
    ui.style_mut()
        .text_styles
        .insert(scale_style(), FontId::proportional(scale));
}

/// The scale of the card in `ui`, 1.0 outside a card.
pub(super) fn card_scale(ui: &Ui) -> f32 {
    ui.style().text_styles.get(&scale_style()).map_or(1.0, |font| font.size)
}

/// `base` points of text, or of a box that holds text, at the card scale.
pub(super) fn card_size(ui: &Ui, base: f32) -> f32 {
    base * card_scale(ui)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_egui::DiscardTextures as _;

    fn scale(body_size: f32, panel_height: f32, width: f32) -> f32 {
        let mut scale = 0.0;
        let _ = egui::Context::default()
            .run_ui(egui::RawInput::default(), |ui| {
                set_card_scale(ui, FieldText::for_body_size(body_size, 1.0), panel_height, width);
                scale = ui.scope(|ui| card_scale(ui)).inner;
            })
            .discard_textures();
        scale
    }

    #[test]
    fn card_scale_follows_the_body_text_and_gives_way_in_a_short_or_narrow_panel() {
        for (body_size, panel_height, width, expected) in [
            (12.0, 900.0, 1200.0, 1.0),
            (15.0, 900.0, 1200.0, 1.0),
            (18.0, 900.0, 1200.0, 1.2),
            (30.0, 900.0, 1200.0, 2.0),
            (30.0, f32::INFINITY, 1200.0, 2.0),
            (30.0, 540.0, 1200.0, 1.5),
            (30.0, 138.0, 1200.0, 1.0),
            (30.0, 0.0, 1200.0, 1.0),
            (30.0, f32::NAN, 1200.0, 1.0),
            (30.0, 900.0, f32::NAN, 1.0),
            (30.0, 900.0, f32::INFINITY, 2.0),
            (30.0, 900.0, 450.0, 1.5),
            (30.0, 900.0, 245.0, 1.0),
            (30.0, 900.0, 0.0, 1.0),
            (30.0, 540.0, 390.0, 1.3),
        ] {
            let got = scale(body_size, panel_height, width);
            assert!(
                (got - expected).abs() < 0.001,
                "body {body_size}, panel {panel_height}, width {width}: {got}, expected {expected}"
            );
        }
    }

    #[test]
    fn a_title_has_one_line_in_a_short_panel_and_at_most_four() {
        for (panel_height, rows) in [
            (f32::NAN, 1),
            (0.0, 1),
            (138.0, 1),
            (299.0, 1),
            (300.0, 2),
            (560.0, 3),
            (600.0, 4),
            (4000.0, 4),
        ] {
            assert_eq!(most_title_rows(panel_height), rows, "panel height {panel_height}");
        }
    }
}
