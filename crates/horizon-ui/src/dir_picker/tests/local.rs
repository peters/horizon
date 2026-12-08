use std::fs;

use horizon_core::{PanelKind, PanelResume, PresetConfig, WorkspaceId};
use tempfile::TempDir;

use super::super::local::{DirPicker, DirPickerAction, DirPickerPurpose, seed_query};
use super::super::modal::PickerModalState;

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

    let mut picker = DirPicker {
        modal: PickerModalState::new(format!("{}/", current_dir.display())),
        results: vec![child_dir],
        selected_purpose: Some(DirPickerPurpose::AddPanel {
            workspace_id: WorkspaceId(1),
            preset: shell_preset(),
            canvas_pos: None,
        }),
        search_rx: None,
        last_query_sent: String::new(),
        last_query_time: std::time::Instant::now(),
        initial_results_loaded: true,
    };

    let DirPickerAction::Selected(Some(path), _) = picker.confirm_selection() else {
        panic!("expected typed directory selection");
    };

    assert_eq!(path, current_dir);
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
