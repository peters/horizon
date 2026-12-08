use egui::text::{CCursor, CCursorRange};
use egui::{Color32, Event, Id, RawInput};

use super::super::chrome::ROW_HEIGHT;
use super::super::modal::{PickerEmptyState, PickerModalConfig, PickerModalState};
use crate::test_egui::DiscardTextures;

const CONFIG: PickerModalConfig<'static> = PickerModalConfig {
    id_source: "picker_caret_test",
    heading: "Select directory",
    hint_text: "",
    status_text: None,
    empty_state: PickerEmptyState {
        message: "",
        color: Color32::WHITE,
    },
    footer_action_label: None,
};

fn frame(ctx: &egui::Context, modal: &mut PickerModalState, events: Vec<Event>) {
    let input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))),
        events,
        ..RawInput::default()
    };
    let _ = ctx
        .run_ui(input, |ui| {
            modal.show(ui.ctx(), &CONFIG, &[] as &[()], |_, _, _, (), _| false);
        })
        .discard_textures();
}

#[test]
fn keyboard_selection_scrolls_to_results_beyond_the_original_row_limit() {
    let ctx = egui::Context::default();
    let mut modal = PickerModalState::new("");
    let results: Vec<_> = (0..100).collect();
    let mut rendered = Vec::new();
    for step in 0..46 {
        let events = if step > 0 {
            vec![Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: step > 1,
                modifiers: egui::Modifiers::NONE,
            }]
        } else {
            Vec::new()
        };
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))),
            events,
            ..RawInput::default()
        };
        rendered.clear();
        let _ = ctx
            .run_ui(input, |ui| {
                modal.show(ui.ctx(), &CONFIG, &results, |ui, width, index, _, _| {
                    ui.allocate_space(egui::vec2(width, ROW_HEIGHT));
                    rendered.push(index);
                    false
                });
            })
            .discard_textures();
    }
    assert_eq!(modal.selected_index(), 45);
    assert!(rendered.contains(&45));
    assert!(rendered.len() < results.len(), "only visible results are rendered");
}

#[test]
fn seeded_and_completed_queries_continue_typing_at_their_end() {
    let ctx = egui::Context::default();
    let id = Id::unique((CONFIG.id_source, "query"));
    // An earlier picker session left the shared edit's caret mid-text.
    let mut stale = egui::TextEdit::load_state(&ctx, id).unwrap_or_default();
    stale.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(2))));
    stale.store(&ctx, id);

    let mut modal = PickerModalState::new("~/src/");
    frame(&ctx, &mut modal, Vec::new());
    frame(&ctx, &mut modal, vec![Event::Text("repo".into())]);
    assert_eq!(modal.query(), "~/src/repo");

    modal.set_query("~/src/repository/");
    frame(&ctx, &mut modal, Vec::new());
    frame(&ctx, &mut modal, vec![Event::Text("crates".into())]);
    assert_eq!(modal.query(), "~/src/repository/crates");
}

#[test]
fn a_late_first_frame_still_focuses_the_query() {
    let ctx = egui::Context::default();
    let mut modal = PickerModalState::new("");
    std::thread::sleep(std::time::Duration::from_millis(150));
    frame(&ctx, &mut modal, Vec::new());
    frame(&ctx, &mut modal, vec![Event::Text("~/src".into())]);
    assert_eq!(modal.query(), "~/src");
}
