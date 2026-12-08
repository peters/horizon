use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;

use egui::{Event, Key, Modifiers, RawInput};
use horizon_core::dir_search::{Checkout, CheckoutSearchEvent, RemoteName};
use horizon_core::recent_folders::{FolderCandidate, RecentFolder, RecentFolderSnapshot};
use horizon_core::repo_clone::GhStatus;
use horizon_core::{PanelKind, PanelResume, PresetConfig, WorkspaceId};
use tempfile::TempDir;

use super::super::github::GitHubCacheSnapshot;
use super::super::local::{DirPicker, DirPickerAction, DirPickerPurpose, seed_query};
use crate::test_egui::DiscardTextures;

fn run_picker_frame(ctx: &egui::Context, picker: &mut DirPicker, events: Vec<Event>) -> DirPickerAction {
    let input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
        events,
        ..RawInput::default()
    };
    let mut action = DirPickerAction::None;
    let _ = ctx
        .run_ui(input, |ui| {
            action = picker.show(ui.ctx());
        })
        .discard_textures();
    action
}

fn key_press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn workspace_picker_with_fixture(recents: Vec<RecentFolderSnapshot>, folders: Vec<FolderCandidate>) -> DirPicker {
    workspace_picker_with_checkouts(recents, Vec::new(), folders)
}

fn workspace_picker_with_checkouts(
    recents: Vec<RecentFolderSnapshot>,
    checkouts: Vec<Checkout>,
    folders: Vec<FolderCandidate>,
) -> DirPicker {
    let (_tx, rx) = mpsc::channel();
    let mut picker = DirPicker::new_workspace(
        DirPickerPurpose::WorkspaceFolder,
        rx,
        Vec::new(),
        checkouts,
        None,
        GitHubCacheSnapshot::default(),
        None,
    );
    picker.recents_rx = None;
    picker.candidate_rx = None;
    picker.recents_loaded = true;
    picker.initial_results_loaded = true;
    picker.recents = recents;
    picker.folder_candidates = folders;
    picker.github.inject_for_test(
        Some(GhStatus::Ready),
        Some(Ok(Vec::new())),
        PathBuf::from("/tmp/github"),
    );
    picker.rebuild_sections();
    picker
}

fn sample_checkout(path: &str, name: &str, remote: Option<(&str, &str)>, branch: Option<&str>) -> Checkout {
    Checkout {
        path: PathBuf::from(path),
        name: name.to_string(),
        remote: remote.map(|(owner, repo)| RemoteName {
            host: "github.com".to_string(),
            owner: owner.to_string(),
            repo: repo.to_string(),
        }),
        branch: branch.map(str::to_string),
    }
}

#[test]
fn seed_query_appends_trailing_separator() {
    assert_eq!(seed_query(Some(std::path::Path::new("/repo"))), "/repo/");
}

#[test]
fn seed_query_is_empty_without_workspace_directory() {
    assert!(seed_query(None).is_empty());
}

#[test]
fn home_workspace_picker_accepts_a_typed_path_without_a_local_lookup() {
    let temp = TempDir::new().unwrap();
    let remote_only = temp.path().join("home project");
    let mut picker = DirPicker::new(DirPickerPurpose::HomeWorkspace { node_id: "home".into() });
    picker.modal.set_query(remote_only.to_str().unwrap());
    assert!(picker.search_rx.is_none());
    assert!(picker.results.is_empty());
    assert_eq!(picker.heading(), "New workspace on home");
    let DirPickerAction::Selected(Some(path), purpose) = picker.confirm_selection() else {
        panic!("expected a folder on the home");
    };
    assert_eq!(path, remote_only);
    assert!(matches!(*purpose, DirPickerPurpose::HomeWorkspace { node_id } if node_id == "home"));
}

#[test]
fn confirm_selection_prefers_typed_directory_over_selected_child() {
    let temp_dir = TempDir::new().expect("temporary directory");
    let current_dir = temp_dir.path().join("current");
    let child_dir = current_dir.join("child");
    fs::create_dir_all(&child_dir).expect("child directory");

    let mut picker = DirPicker::with_seed(
        DirPickerPurpose::AddPanel {
            workspace_id: WorkspaceId(1),
            preset: shell_preset(),
            canvas_pos: None,
        },
        Some(&current_dir),
    );
    picker.search_rx = None;
    picker.results = vec![child_dir];
    picker.initial_results_loaded = true;
    assert_eq!(picker.heading(), "Select terminal directory");

    let DirPickerAction::Selected(Some(path), _) = picker.confirm_selection() else {
        panic!("expected typed directory selection");
    };

    assert_eq!(path, current_dir);
}

#[test]
fn workspace_picker_enter_on_empty_field_opens_first_recent_folder() {
    let ctx = egui::Context::default();
    let first = PathBuf::from("/work/parking-web");
    let second = PathBuf::from("/work/billing-service");
    let mut picker = workspace_picker_with_fixture(
        vec![
            RecentFolderSnapshot {
                entry: RecentFolder {
                    path: first.clone(),
                    name: "parking-web".to_string(),
                    last_used_secs: 200,
                },
                branch: Some("main".to_string()),
            },
            RecentFolderSnapshot {
                entry: RecentFolder {
                    path: second,
                    name: "billing-service".to_string(),
                    last_used_secs: 100,
                },
                branch: None,
            },
        ],
        Vec::new(),
    );
    assert_eq!(picker.heading(), "New workspace");

    let _ = run_picker_frame(&ctx, &mut picker, Vec::new());
    let action = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected first recent folder on Enter");
    };
    assert_eq!(path, first);
}

#[test]
fn workspace_picker_ctrl_enter_opens_empty_workspace() {
    let ctx = egui::Context::default();
    let mut picker = workspace_picker_with_fixture(
        vec![RecentFolderSnapshot {
            entry: RecentFolder {
                path: PathBuf::from("/work/parking-web"),
                name: "parking-web".to_string(),
                last_used_secs: 200,
            },
            branch: Some("main".to_string()),
        }],
        Vec::new(),
    );

    let _ = run_picker_frame(&ctx, &mut picker, Vec::new());
    let action = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::Enter, Modifiers::CTRL)]);
    let DirPickerAction::Selected(None, _) = action else {
        panic!("expected empty workspace on Ctrl+Enter");
    };
}

#[test]
fn workspace_picker_navigates_across_recent_and_folders_sections() {
    let ctx = egui::Context::default();
    let recent_path = PathBuf::from("/work/parking-web");
    let folder_path = PathBuf::from("/work/docs");
    let mut picker = workspace_picker_with_fixture(
        vec![RecentFolderSnapshot {
            entry: RecentFolder {
                path: recent_path,
                name: "parking-web".to_string(),
                last_used_secs: 200,
            },
            branch: None,
        }],
        vec![FolderCandidate {
            path: folder_path.clone(),
            is_project: false,
        }],
    );

    let _ = run_picker_frame(&ctx, &mut picker, Vec::new());
    assert_eq!(picker.modal.selected_index(), 0);
    let _ = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(picker.modal.selected_index(), 1);
    let action = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected folder row after moving down across sections");
    };
    assert_eq!(path, folder_path);
}

#[test]
fn workspace_picker_footer_empty_workspace_button_click_returns_none() {
    let ctx = egui::Context::default();
    let mut picker = workspace_picker_with_fixture(
        vec![RecentFolderSnapshot {
            entry: RecentFolder {
                path: PathBuf::from("/work/parking-web"),
                name: "parking-web".to_string(),
                last_used_secs: 200,
            },
            branch: None,
        }],
        Vec::new(),
    );

    // Two frames settle layout; then find the "Empty workspace" button rect.
    let _ = run_picker_frame(&ctx, &mut picker, Vec::new());
    let output = ctx.run_ui(
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
            ..RawInput::default()
        },
        |ui| {
            let _ = picker.show(ui.ctx());
        },
    );
    let button_center = find_text_center(&output.shapes, "Empty workspace");
    let texts = collect_texts(&output.shapes);
    let _ = output.discard_textures();
    let pos = button_center.unwrap_or_else(|| panic!("Empty workspace button must be rendered; saw: {texts:?}"));

    let action = run_picker_frame(
        &ctx,
        &mut picker,
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(matches!(action, DirPickerAction::Selected(None, _)));
}

#[test]
fn workspace_picker_shows_on_this_computer_and_navigates_across_three_sections() {
    let ctx = egui::Context::default();
    let recent_path = PathBuf::from("/work/park-recent");
    let checkout_path = PathBuf::from("/work/clients/pw-site");
    let folder_path = PathBuf::from("/work/docs/park-notes");
    let mut picker = workspace_picker_with_checkouts(
        vec![RecentFolderSnapshot {
            entry: RecentFolder {
                path: recent_path,
                name: "park-recent".to_string(),
                last_used_secs: 200,
            },
            branch: Some("main".to_string()),
        }],
        vec![sample_checkout(
            "/work/clients/pw-site",
            "pw-site",
            Some(("acme", "parking-web")),
            Some("main"),
        )],
        vec![FolderCandidate {
            path: folder_path,
            is_project: false,
        }],
    );
    picker.set_query_for_test("park");

    // First frame settles layout; second frame paints the sections.
    let _ = run_picker_frame(&ctx, &mut picker, Vec::new());
    let output = ctx.run_ui(
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
            ..RawInput::default()
        },
        |ui| {
            let _ = picker.show(ui.ctx());
        },
    );
    let texts = collect_texts(&output.shapes);
    let _ = output.discard_textures();
    assert!(texts.iter().any(|t| t == "RECENT"), "expected RECENT; saw {texts:?}");
    assert!(
        texts.iter().any(|t| t == "ON THIS COMPUTER"),
        "expected ON THIS COMPUTER; saw {texts:?}"
    );
    assert!(texts.iter().any(|t| t == "FOLDERS"), "expected FOLDERS; saw {texts:?}");
    assert!(texts.iter().any(|t| t == "pw-site"), "expected pw-site; saw {texts:?}");
    assert!(
        texts.iter().any(|t| t == "acme/parking-web · main"),
        "expected remote/branch meta; saw {texts:?}"
    );

    // Arrow down crosses RECENT -> ON THIS COMPUTER -> FOLDERS, then up back to ON THIS COMPUTER.
    assert_eq!(picker.modal.selected_index(), 0);
    let _ = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(picker.modal.selected_index(), 1);
    let _ = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(picker.modal.selected_index(), 2);
    let _ = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::ArrowUp, Modifiers::NONE)]);
    assert_eq!(picker.modal.selected_index(), 1);

    let action = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected checkout path on Enter");
    };
    assert_eq!(path, checkout_path);
}

#[test]
fn workspace_picker_matches_owner_repo_query_and_opens_checkout_on_enter() {
    let ctx = egui::Context::default();
    let checkout_path = PathBuf::from("/work/clients/pw-site");
    let mut picker = workspace_picker_with_checkouts(
        Vec::new(),
        vec![sample_checkout(
            "/work/clients/pw-site",
            "pw-site",
            Some(("acme", "parking-web")),
            Some("main"),
        )],
        Vec::new(),
    );
    picker.set_query_for_test("acme/park");

    let _ = run_picker_frame(&ctx, &mut picker, Vec::new());
    let action = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected checkout path on owner/repo Enter");
    };
    assert_eq!(path, checkout_path);
}

#[test]
fn workspace_picker_batch_arrival_keeps_selection_on_current_row() {
    let ctx = egui::Context::default();
    let folder_path = PathBuf::from("/work/docs/park-notes");
    let mut picker = workspace_picker_with_checkouts(
        Vec::new(),
        vec![sample_checkout(
            "/work/code/park-zeta",
            "park-zeta",
            Some(("acme", "park-zeta")),
            Some("main"),
        )],
        vec![FolderCandidate {
            path: folder_path.clone(),
            is_project: false,
        }],
    );
    picker.set_query_for_test("park");

    // Move selection to the FOLDERS row (index 1: after park-zeta).
    let _ = run_picker_frame(&ctx, &mut picker, Vec::new());
    let _ = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(picker.modal.selected_index(), 1);

    // A later batch arrives with a higher-ranked checkout that inserts above the selected row.
    picker.apply_checkout_event(CheckoutSearchEvent::Batch(vec![sample_checkout(
        "/work/code/park",
        "park",
        Some(("acme", "park")),
        Some("main"),
    )]));
    picker.rebuild_sections_preserving_selection(true);

    // Selection tracks the same row (now at index 2) instead of jumping to index 1.
    assert_eq!(picker.modal.selected_index(), 2);
    let action = run_picker_frame(&ctx, &mut picker, vec![key_press(Key::Enter, Modifiers::NONE)]);
    let DirPickerAction::Selected(Some(path), _) = action else {
        panic!("expected originally selected folder row on Enter");
    };
    assert_eq!(path, folder_path);
}

fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn visit(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::epaint::Shape::Vec(children) => {
                for child in children {
                    visit(child, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut out);
    }
    out
}

fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
    fn visit(shape: &egui::epaint::Shape, needle: &str) -> Option<egui::Pos2> {
        match shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == needle => {
                Some(shape.visual_bounding_rect().center())
            }
            egui::epaint::Shape::Vec(children) => children.iter().find_map(|child| visit(child, needle)),
            _ => None,
        }
    }
    shapes.iter().find_map(|clipped| visit(&clipped.shape, needle))
}

fn shell_preset() -> PresetConfig {
    PresetConfig {
        name: "Shell".to_string(),
        alias: Some("sh".to_string()),
        kind: PanelKind::Shell,
        command: None,
        args: Vec::new(),
        resume: PanelResume::Fresh,
        ssh_connection: None,
    }
}
