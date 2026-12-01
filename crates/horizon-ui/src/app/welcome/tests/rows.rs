//! The rows of the section **Pick up where you left off**, at three widths.

use std::path::{Path, PathBuf};

use egui::Context;
use horizon_core::{PanelKind, PickupFolder, PickupList, PickupRow, PickupState};

use super::tiles_app;
use super::{AppWindow, frame_shapes_at, painted_text_starting_with};
use crate::app::session_pickup::{SHOW_ALL, SessionPickup};

const ROW_HEIGHT: f32 = 44.0;
const ROW_RADIUS: u8 = 10;
const ROW_PAD: f32 = 12.0;
const PRESS_WIDTH: f32 = 74.0;
const TEXT_PRESS_GAP: f32 = 8.0;

const LONG_PATH: &str = "/a/long/path/that/keeps/going/and/going/more/and/more/until/it/ends/and/then/still/more/of/it/because/a/folder/can/be/very/deep/in/a/tree";
const SESSION: &str = "00000000-0000-0000-0000-000000000001";
const PROMPT: &str = "Write the page about the first start and keep every sentence short enough for the \
                      row that shows it, then read the page again";

fn page_detail(size: [f32; 2], state: PickupState) -> (String, egui::Rect, egui::Rect) {
    let (_temp, mut app) = tiles_app();
    app.session_pickup = SessionPickup::with_list(PickupList::new(vec![PickupFolder {
        path: PathBuf::from(LONG_PATH),
        name: "shop".to_string(),
        parent: LONG_PATH.to_string(),
        exists: true,
        rows: vec![PickupRow {
            kind: PanelKind::Claude,
            session_id: SESSION.to_string(),
            title: "Fix the build".to_string(),
            last_active: "2 hours ago".to_string(),
            state,
        }],
    }]));
    let ctx = Context::default();
    let shapes = frame_shapes_at(&ctx, &mut app, size);
    let (shape, text) = painted_text_starting_with(&shapes, "Claude").expect("the detail of the row is drawn");
    assert!(!shape.galley.elided);
    let row = row_rect(&shapes);
    (shape.galley.text().to_owned(), text, row)
}

fn row_rect(shapes: &[egui::epaint::ClippedShape]) -> egui::Rect {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect)
                if rect.corner_radius == egui::CornerRadius::same(ROW_RADIUS)
                    && (rect.rect.height() - ROW_HEIGHT).abs() < 0.6 =>
            {
                if !out.contains(&rect.rect) {
                    out.push(rect.rect);
                }
            }
            egui::Shape::Vec(inner) => {
                for shape in inner {
                    walk(shape, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut out);
    }
    assert_eq!(out.len(), 1, "the page paints the plate of one row: {out:?}");
    out[0]
}

#[test]
fn the_detail_of_a_row_keeps_its_program_and_its_time_at_the_widths_of_a_window() {
    for (size, cut) in [
        ([1600.0, 1000.0], false),
        ([1000.0, 700.0], true),
        ([800.0, 600.0], true),
    ] {
        let (detail, text, row) = page_detail(size, PickupState::Ready);

        assert!(detail.starts_with("Claude · shop in "), "{detail:?}");
        assert!(detail.ends_with("2 hours ago"), "{detail:?}");
        let room = row.max.x - ROW_PAD - PRESS_WIDTH - TEXT_PRESS_GAP;
        assert!(text.max.x <= room + 0.6);
        if cut {
            assert!(detail.contains('…'), "{detail:?}");
            assert!(detail.contains("/a/long/path/"), "{detail:?}");
            assert!(detail.contains("deep/in/a/tree"), "{detail:?}");
        } else {
            assert!(!detail.contains('…'), "{detail:?}");
            assert!(detail.contains(LONG_PATH), "{detail:?}");
        }
    }
}

#[test]
fn the_state_of_a_row_stays_at_the_end_of_its_detail() {
    let (detail, _, _) = page_detail([800.0, 600.0], PickupState::FolderGone);
    assert!(detail.ends_with("folder is gone"), "{detail:?}");
    assert!(detail.contains("2 hours ago · folder is gone"), "{detail:?}");
}

#[test]
fn the_row_of_a_wide_canvas_is_as_wide_as_the_block_of_the_page() {
    let size = [5000.0, 1348.0];
    let (_temp, mut app) = tiles_app();
    app.session_pickup = SessionPickup::with_list(PickupList::new(vec![PickupFolder {
        path: PathBuf::from(LONG_PATH),
        name: "shop".to_string(),
        parent: LONG_PATH.to_string(),
        exists: true,
        rows: vec![PickupRow {
            kind: PanelKind::Claude,
            session_id: SESSION.to_string(),
            title: "Fix the build".to_string(),
            last_active: "2 hours ago".to_string(),
            state: PickupState::Ready,
        }],
    }]));
    let ctx = Context::default();
    let shapes = frame_shapes_at(&ctx, &mut app, size);

    let row = row_rect(&shapes);
    let block = super::block_rect(&shapes);
    assert!((row.width() - block.width()).abs() < 0.6);
}

fn claude_session(home: &Path, folder: &Path, prompt: &str) {
    let project = home.join(".claude/projects/-repo");
    std::fs::create_dir_all(&project).expect("the Claude store");
    let record = serde_json::json!({
        "type": "user",
        "sessionId": SESSION,
        "cwd": folder.display().to_string(),
    });
    let last_prompt = serde_json::json!({"type": "last-prompt", "lastPrompt": prompt});
    std::fs::write(
        project.join(format!("{SESSION}.jsonl")),
        format!("{record}\n{last_prompt}\n"),
    )
    .expect("the transcript");
}

#[test]
fn the_pickup_section_loads_from_stores_and_show_all_opens_the_modal() {
    let store = tempfile::tempdir().expect("temp dir");
    let home = store.path().join("home");
    let folder = home.join("repo");
    std::fs::create_dir_all(&folder).expect("the folder of the session");
    claude_session(&home, &folder, PROMPT);

    let mut window = AppWindow::with_state([1600.0, 1000.0], |app| {
        app.session_pickup = SessionPickup::reading(home.clone());
    });
    window.frames_until("the pickup read the store of the test", |app| {
        !app.session_pickup.first_page().is_empty()
    });
    let shapes = window.frame(Vec::new());
    let starts = PROMPT.chars().take(10).collect::<String>();
    let (shape, _) = painted_text_starting_with(&shapes, &starts).expect("the title of the row is drawn");
    assert_eq!(shape.galley.text(), PROMPT);

    let mut ctx = window.ctx.clone();
    ctx.enable_accesskit();
    assert!(super::press_named(&mut ctx, &mut window.app, SHOW_ALL));
    assert!(window.app.session_pickup.window_open());
}
