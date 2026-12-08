use std::path::PathBuf;

use egui::text::{CCursor, CCursorRange};
use egui::{Color32, Event, Id, RawInput};
use horizon_core::recent_folders::PickerRow;

use super::super::chrome::{ROW_HEIGHT, SECTION_HEADER_HEIGHT, sectioned_scroll_offset, snap_sectioned_scroll_height};
use super::super::github::{WorkspaceRow, WorkspaceSection};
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

#[test]
fn sectioned_scroll_height_snaps_to_whole_rows_without_clipping() {
    let folder_row = |name: &str| PickerRow::Folder {
        path: PathBuf::from(format!("/work/{name}")),
        name: name.to_string(),
        display_path: format!("~/{name}"),
        is_project: false,
    };
    let sections = vec![
        WorkspaceSection {
            label: Some("RECENT"),
            status_line: None,
            rows: vec![
                WorkspaceRow::Local(folder_row("a")),
                WorkspaceRow::Local(folder_row("b")),
                WorkspaceRow::Local(folder_row("c")),
            ],
        },
        WorkspaceSection {
            label: Some("FOLDERS"),
            status_line: None,
            rows: vec![
                WorkspaceRow::Local(folder_row("d")),
                WorkspaceRow::Local(folder_row("e")),
                WorkspaceRow::Local(folder_row("f")),
            ],
        },
    ];
    let spacing = 4.0;
    // Height of RECENT header + 3 rows + FOLDERS header + 2 rows:
    let five_rows_bottom = SECTION_HEADER_HEIGHT
        + 3.0 * (spacing + ROW_HEIGHT)
        + (spacing + SECTION_HEADER_HEIGHT)
        + 2.0 * (spacing + ROW_HEIGHT);
    // Available height cuts halfway into the 6th row ("f"):
    let mid_sixth_row = five_rows_bottom + spacing + ROW_HEIGHT * 0.5;
    let snapped = snap_sectioned_scroll_height(&sections, mid_sixth_row, spacing);
    assert!(
        (snapped - five_rows_bottom).abs() < f32::EPSILON,
        "expected snapped height {five_rows_bottom}, got {snapped}"
    );
}

fn sample_folder_row(name: &str) -> WorkspaceRow {
    WorkspaceRow::Local(PickerRow::Folder {
        path: PathBuf::from(format!("/work/{name}")),
        name: name.to_string(),
        display_path: format!("~/{name}"),
        is_project: false,
    })
}

#[test]
fn sectioned_scroll_offset_stays_zero_when_all_rows_fit() {
    let sections = vec![
        WorkspaceSection {
            label: Some("RECENT"),
            status_line: None,
            rows: vec![sample_folder_row("a"), sample_folder_row("b"), sample_folder_row("c")],
        },
        WorkspaceSection {
            label: Some("FOLDERS"),
            status_line: None,
            rows: vec![sample_folder_row("d"), sample_folder_row("e")],
        },
    ];
    let spacing = 4.0;
    let total_height = SECTION_HEADER_HEIGHT
        + 3.0 * (spacing + ROW_HEIGHT)
        + (spacing + SECTION_HEADER_HEIGHT)
        + 2.0 * (spacing + ROW_HEIGHT);

    for index in 0..5 {
        let offset = sectioned_scroll_offset(&sections, index, spacing, 0.0, total_height);
        assert!(
            offset.abs() < f32::EPSILON,
            "row {index} fits in view, expected offset 0.0, got {offset}"
        );
    }
}

#[test]
fn sectioned_scroll_offset_scrolls_minimally_for_above_below_in_view_and_zero() {
    let sections = vec![
        WorkspaceSection {
            label: Some("RECENT"),
            status_line: None,
            rows: vec![sample_folder_row("a"), sample_folder_row("b"), sample_folder_row("c")],
        },
        WorkspaceSection {
            label: Some("FOLDERS"),
            status_line: None,
            rows: vec![
                sample_folder_row("d"),
                sample_folder_row("e"),
                sample_folder_row("f"),
                sample_folder_row("g"),
            ],
        },
    ];
    let spacing = 4.0;
    // Viewport fits RECENT header + 3 rows + FOLDERS header + 2 rows (indices 0..=4).
    let folders_header_top = SECTION_HEADER_HEIGHT + 3.0 * (spacing + ROW_HEIGHT) + spacing;
    let row3_top = folders_header_top + SECTION_HEADER_HEIGHT + spacing;
    let row4_top = row3_top + ROW_HEIGHT + spacing;
    let viewport = row4_top + ROW_HEIGHT;
    let row5_bottom = viewport + spacing + ROW_HEIGHT;
    let row6_bottom = row5_bottom + spacing + ROW_HEIGHT;

    // In view from offset 0: offset stays 0.
    for index in 0..=4 {
        let offset = sectioned_scroll_offset(&sections, index, spacing, 0.0, viewport);
        assert!(offset.abs() < f32::EPSILON, "row {index} in view, got {offset}");
    }

    // Row ends below view: scrolls only enough to show row 5 at the bottom.
    let offset_at_5 = sectioned_scroll_offset(&sections, 5, spacing, 0.0, viewport);
    let expected_at_5 = row5_bottom - viewport;
    assert!(
        (offset_at_5 - expected_at_5).abs() < f32::EPSILON,
        "expected {expected_at_5}, got {offset_at_5}"
    );

    // Row 4 is still fully in view at offset_at_5: offset stays unchanged.
    let kept = sectioned_scroll_offset(&sections, 4, spacing, offset_at_5, viewport);
    assert!(
        (kept - offset_at_5).abs() < f32::EPSILON,
        "expected unchanged {offset_at_5}, got {kept}"
    );

    // Scroll down to row 6, then jump above view.
    let offset_at_6 = sectioned_scroll_offset(&sections, 6, spacing, offset_at_5, viewport);
    let expected_at_6 = row6_bottom - viewport;
    assert!(
        (offset_at_6 - expected_at_6).abs() < f32::EPSILON,
        "expected {expected_at_6}, got {offset_at_6}"
    );

    // Non-first row starting above view scrolls to its own top.
    let row1_top = SECTION_HEADER_HEIGHT + spacing + ROW_HEIGHT + spacing;
    let back_to_row1 = sectioned_scroll_offset(&sections, 1, spacing, offset_at_6, viewport);
    assert!(
        (back_to_row1 - row1_top).abs() < f32::EPSILON,
        "expected {row1_top}, got {back_to_row1}"
    );

    // First row of FOLDERS starting above view scrolls to the FOLDERS header top.
    let far_down = row3_top + 40.0;
    let back_to_folders_first = sectioned_scroll_offset(&sections, 3, spacing, far_down, viewport);
    assert!(
        (back_to_folders_first - folders_header_top).abs() < f32::EPSILON,
        "expected {folders_header_top}, got {back_to_folders_first}"
    );

    // Index 0 always returns 0, even from a small or large scroll offset.
    assert!(sectioned_scroll_offset(&sections, 0, spacing, 10.0, viewport).abs() < f32::EPSILON);
    assert!(sectioned_scroll_offset(&sections, 0, spacing, offset_at_6, viewport).abs() < f32::EPSILON);
}
