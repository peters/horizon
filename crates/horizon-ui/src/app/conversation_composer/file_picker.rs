//! Lightweight in-app file picker modal opened by the conversation composer `+` button.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use egui::Context;
use horizon_core::PanelId;
use horizon_core::browser::file_chooser::{DirectoryEntry, DirectoryListing, FilePickerState, read_directory};

use crate::dir_picker::{PickerEmptyState, PickerModalAction, PickerModalConfig, PickerModalState};
use crate::theme;

use super::HorizonApp;

pub(in crate::app) struct ComposerFilePicker {
    panel_id: PanelId,
    modal: PickerModalState,
    files: FilePickerState,
    listing: Option<DirectoryListing>,
    loading: Option<Receiver<Result<DirectoryListing, String>>>,
    error: Option<String>,
}

impl ComposerFilePicker {
    pub(super) fn open(panel_id: PanelId, start_dir: PathBuf, ctx: &Context) -> Self {
        let query = directory_query(&start_dir);
        let mut picker = Self {
            panel_id,
            modal: PickerModalState::new(query),
            files: FilePickerState::new(start_dir, true, "*/*"),
            listing: None,
            loading: None,
            error: None,
        };
        picker.load(ctx);
        picker
    }

    fn load(&mut self, ctx: &Context) {
        self.listing = None;
        self.error = None;
        let repaint_ctx = ctx.clone();
        self.loading = Some(read_directory(self.files.directory.clone(), move || {
            repaint_ctx.request_repaint();
        }));
    }

    fn update(&mut self, ctx: &Context) -> String {
        let (directory, filter) = self.files.query_location(self.modal.query());
        if directory != self.files.directory {
            self.files.directory = directory;
            self.load(ctx);
        }
        if let Some(result) = self.loading.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.loading = None;
            match result {
                Ok(listing) => self.listing = Some(listing),
                Err(err) => self.error = Some(err),
            }
        }
        filter
    }
}

fn directory_query(dir: &Path) -> String {
    let mut text = dir.to_string_lossy().into_owned();
    if !text.ends_with(std::path::MAIN_SEPARATOR) {
        text.push(std::path::MAIN_SEPARATOR);
    }
    text
}

impl HorizonApp {
    pub(in crate::app) fn composer_file_picker_open(&self) -> bool {
        self.composer_file_picker.is_some()
    }

    pub(in crate::app) fn render_composer_file_picker(&mut self, ctx: &Context) {
        let Some(mut picker) = self.composer_file_picker.take() else {
            return;
        };
        if self.board.panel(picker.panel_id).is_none() {
            return;
        }
        let filter = picker.update(ctx);
        let results: Vec<&DirectoryEntry> = picker
            .listing
            .as_ref()
            .map(|listing| picker.files.visible_entries(listing, &filter))
            .unwrap_or_default();
        picker.modal.clamp_selected(results.len());
        let empty = if picker.loading.is_some() {
            "Loading files…"
        } else {
            "No matching files."
        };
        let mut keep_open = true;
        let mut chosen_file: Option<(PathBuf, Option<usize>)> = None;

        let action = picker.modal.show(
            ctx,
            &PickerModalConfig {
                id_source: "conversation_composer_file_picker",
                heading: "Attach file",
                hint_text: "Search files or enter a path…",
                status_text: Some(picker.error.as_deref().unwrap_or("Select a file to attach")),
                empty_state: PickerEmptyState {
                    message: empty,
                    color: theme::FG_DIM(),
                },
                footer_action_label: None,
            },
            &results,
            |ui, _row_width, _index, entry, selected| {
                let name = entry
                    .path
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or("file");
                let label = if entry.directory {
                    format!("{name}/")
                } else {
                    name.to_owned()
                };
                ui.selectable_label(selected, label).clicked()
            },
        );

        match action {
            PickerModalAction::Cancelled => keep_open = false,
            PickerModalAction::Submit | PickerModalAction::CompleteSelection => {
                let index = picker.modal.selected_index();
                if let Some(entry) = results.get(index) {
                    if entry.directory {
                        picker.modal.set_query(directory_query(&entry.path));
                    } else {
                        let size = usize::try_from(entry.size).ok();
                        chosen_file = Some((entry.path.clone(), size));
                        keep_open = false;
                    }
                }
            }
            PickerModalAction::ClickedRow(index) => {
                if let Some(entry) = results.get(index) {
                    if entry.directory {
                        picker.modal.set_query(directory_query(&entry.path));
                    } else {
                        let size = usize::try_from(entry.size).ok();
                        chosen_file = Some((entry.path.clone(), size));
                        keep_open = false;
                    }
                }
            }
            PickerModalAction::FooterAction | PickerModalAction::None => {}
        }

        if let Some((path, size)) = chosen_file {
            let panel_id = picker.panel_id;
            let composer = self.panel_render_caches.attachment_editor(panel_id);
            if let Some(byte_size) = size {
                let _ = self
                    .composer_attachments
                    .stage_direct(panel_id, composer, &path, byte_size);
            } else {
                self.check_draft_file(ctx, panel_id, path);
            }
            ctx.request_repaint();
        }
        if keep_open {
            self.composer_file_picker = Some(picker);
        }
    }
}
