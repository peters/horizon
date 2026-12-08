use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

use egui::{Context, CornerRadius, Pos2, Sense, Vec2};
use horizon_core::dir_search::{self, Checkout, CheckoutSearch, CheckoutSearchEvent, CheckoutSearchResult};
use horizon_core::recent_folders::{
    FolderCandidate, PickerRow, PickerSection, RecentFolderSnapshot, build_workspace_picker_sections, current_unix_secs,
};
use horizon_core::{PresetConfig, WorkspaceId, lexical_folder_identity};

use super::chrome::WORKSPACE_PICKER_WIDTH;
use super::rows::{render_picker_row, render_section_header, render_workspace_footer};
use super::{PickerEmptyState, PickerModalAction, PickerModalConfig, PickerModalState, split_path_display};
use crate::theme;

const DEBOUNCE_MS: u64 = 60;
const ROW_HEIGHT: f32 = 34.0;

pub enum DirPickerPurpose {
    WorkspaceFolder,
    HomeWorkspace {
        node_id: String,
    },
    NewWorkspace {
        canvas_pos: [f32; 2],
        preset: PresetConfig,
    },
    AddPanel {
        workspace_id: WorkspaceId,
        preset: PresetConfig,
        canvas_pos: Option<[f32; 2]>,
    },
}

pub struct DirPicker {
    pub(super) modal: PickerModalState,
    pub(super) results: Vec<PathBuf>,
    selected_purpose: Option<DirPickerPurpose>,
    pub(super) search_rx: Option<mpsc::Receiver<Vec<PathBuf>>>,
    last_query_sent: String,
    last_query_time: Instant,
    pub(super) initial_results_loaded: bool,
    workspace_mode: bool,
    pub(super) recents: Vec<RecentFolderSnapshot>,
    pub(super) recents_rx: Option<mpsc::Receiver<Vec<RecentFolderSnapshot>>>,
    pub(super) recents_loaded: bool,
    pub(super) checkouts: Vec<Checkout>,
    pub(super) checkout_search: Option<CheckoutSearch>,
    pub(super) completed_checkout_search: Option<CheckoutSearchResult>,
    pub(super) folder_candidates: Vec<FolderCandidate>,
    pub(super) candidate_rx: Option<mpsc::Receiver<Vec<FolderCandidate>>>,
    open_directories: Vec<PathBuf>,
    sections: Vec<PickerSection>,
    last_section_query: String,
    repaint_ctx: Option<Context>,
}

pub enum DirPickerAction {
    None,
    Selected(Option<PathBuf>, Box<DirPickerPurpose>),
    Cancelled,
}

impl DirPicker {
    pub fn new(purpose: DirPickerPurpose) -> Self {
        Self::with_seed(purpose, None)
    }

    pub fn new_workspace(
        purpose: DirPickerPurpose,
        recents_rx: mpsc::Receiver<Vec<RecentFolderSnapshot>>,
        open_directories: Vec<PathBuf>,
        cached_checkouts: Vec<Checkout>,
        checkout_search: Option<CheckoutSearch>,
        repaint_ctx: Option<Context>,
    ) -> Self {
        let candidate_rx = Some(spawn_folder_candidates(String::new(), repaint_ctx.clone()));
        Self {
            modal: PickerModalState::new(String::new()),
            results: Vec::new(),
            selected_purpose: Some(purpose),
            search_rx: None,
            last_query_sent: String::new(),
            last_query_time: Instant::now(),
            initial_results_loaded: false,
            workspace_mode: true,
            recents: Vec::new(),
            recents_rx: Some(recents_rx),
            recents_loaded: false,
            checkouts: cached_checkouts,
            checkout_search,
            completed_checkout_search: None,
            folder_candidates: Vec::new(),
            candidate_rx,
            open_directories,
            sections: Vec::new(),
            last_section_query: String::new(),
            repaint_ctx,
        }
    }

    pub fn take_completed_checkout_search(&mut self) -> Option<CheckoutSearchResult> {
        self.completed_checkout_search.take()
    }

    pub fn with_seed(purpose: DirPickerPurpose, path: Option<&Path>) -> Self {
        let workspace_mode = matches!(
            purpose,
            DirPickerPurpose::WorkspaceFolder | DirPickerPurpose::NewWorkspace { .. }
        );
        let (query, search_rx, candidate_rx) = if matches!(purpose, DirPickerPurpose::HomeWorkspace { .. }) {
            (String::new(), None, None)
        } else if workspace_mode {
            let query = seed_query(path);
            let rx = spawn_folder_candidates(query.clone(), None);
            (query, None, Some(rx))
        } else {
            let query = seed_query(path);
            let rx = dir_search::spawn_lookup(query.clone());
            (query, Some(rx), None)
        };
        Self {
            modal: PickerModalState::new(query.clone()),
            results: Vec::new(),
            selected_purpose: Some(purpose),
            search_rx,
            last_query_sent: query.clone(),
            last_query_time: Instant::now(),
            initial_results_loaded: false,
            workspace_mode,
            recents: Vec::new(),
            recents_rx: None,
            recents_loaded: !workspace_mode,
            checkouts: Vec::new(),
            checkout_search: None,
            completed_checkout_search: None,
            folder_candidates: Vec::new(),
            candidate_rx,
            open_directories: Vec::new(),
            sections: Vec::new(),
            last_section_query: query,
            repaint_ctx: None,
        }
    }

    pub fn show(&mut self, ctx: &Context) -> DirPickerAction {
        if self.workspace_mode {
            return self.show_workspace_picker(ctx);
        }

        let home = self.is_home_workspace();
        let (hint, message, footer) = if home {
            (
                "Enter an absolute path on the home",
                "Leave the path empty to use the home's default folder.",
                "Create workspace",
            )
        } else {
            self.update_search();
            let message = if self.initial_results_loaded {
                "No directories found"
            } else {
                "Searching..."
            };
            ("Type a path or search...", message, "Skip (use default)")
        };
        let action = self.modal.show(
            ctx,
            &PickerModalConfig {
                id_source: "dir_picker",
                heading: self.heading(),
                hint_text: hint,
                status_text: None,
                empty_state: PickerEmptyState {
                    message,
                    color: theme::FG_DIM(),
                },
                footer_action_label: Some(footer),
            },
            &self.results,
            |ui, width, index, path, is_selected| render_result_row(ui, width, index, path.as_path(), is_selected),
        );

        match action {
            PickerModalAction::None => DirPickerAction::None,
            PickerModalAction::Cancelled => DirPickerAction::Cancelled,
            PickerModalAction::Submit => self.confirm_selection(),
            PickerModalAction::FooterAction if home => self.confirm_selection(),
            PickerModalAction::CompleteSelection => {
                self.complete_selection();
                DirPickerAction::None
            }
            PickerModalAction::ClickedRow(index) => self.select(Some(self.results[index].clone())),
            PickerModalAction::FooterAction => self.select(None),
        }
    }

    fn show_workspace_picker(&mut self, ctx: &Context) -> DirPickerAction {
        self.update_workspace_search(ctx);
        let message = if self.initial_results_loaded || self.recents_loaded {
            "No folders found"
        } else {
            "Searching..."
        };
        let has_results = self.section_row_count() > 0;
        let action = self.modal.show_sections(
            ctx,
            &PickerModalConfig {
                id_source: "dir_picker",
                heading: self.heading(),
                hint_text: "Search folders, or type a path",
                status_text: None,
                empty_state: PickerEmptyState {
                    message,
                    color: theme::FG_DIM(),
                },
                footer_action_label: Some("Empty workspace"),
            },
            &self.sections,
            WORKSPACE_PICKER_WIDTH,
            true,
            render_section_header,
            render_picker_row,
            |ui| {
                if render_workspace_footer(ui, has_results) {
                    PickerModalAction::FooterAction
                } else {
                    PickerModalAction::None
                }
            },
            36.0,
        );

        match action {
            PickerModalAction::None => DirPickerAction::None,
            PickerModalAction::Cancelled => DirPickerAction::Cancelled,
            PickerModalAction::Submit => self.confirm_selection(),
            PickerModalAction::CompleteSelection => {
                self.complete_selection();
                DirPickerAction::None
            }
            PickerModalAction::ClickedRow(index) => {
                let path = self.section_row(index).map(|row| row.path().to_path_buf());
                match path {
                    Some(selected) => self.select(Some(selected)),
                    None => DirPickerAction::None,
                }
            }
            PickerModalAction::FooterAction => self.select(None),
        }
    }

    #[cfg(test)]
    pub(crate) const fn purpose(&self) -> Option<&DirPickerPurpose> {
        self.selected_purpose.as_ref()
    }

    #[cfg(test)]
    pub(super) fn set_query_for_test(&mut self, query: &str) {
        self.modal.set_query(query);
        self.last_section_query = query.to_string();
        self.last_query_sent = query.to_string();
        self.rebuild_sections();
    }

    fn is_home_workspace(&self) -> bool {
        matches!(self.selected_purpose, Some(DirPickerPurpose::HomeWorkspace { .. }))
    }

    pub(super) fn heading(&self) -> &'static str {
        match &self.selected_purpose {
            Some(DirPickerPurpose::HomeWorkspace { .. }) => "New workspace on home",
            Some(DirPickerPurpose::WorkspaceFolder | DirPickerPurpose::NewWorkspace { .. }) => "New workspace",
            Some(DirPickerPurpose::AddPanel { .. }) | None => "Select terminal directory",
        }
    }

    fn update_search(&mut self) {
        if let Some(rx) = &self.search_rx {
            match rx.try_recv() {
                Ok(results) => {
                    self.results = results;
                    self.modal.clamp_selected(self.results.len());
                    self.search_rx = None;
                    self.initial_results_loaded = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.search_rx = None;
                }
            }
        }

        if self.modal.query() != self.last_query_sent
            && self.last_query_time.elapsed().as_millis() >= u128::from(DEBOUNCE_MS)
        {
            self.last_query_sent.clear();
            self.last_query_sent.push_str(self.modal.query());
            self.last_query_time = Instant::now();
            self.search_rx = Some(dir_search::spawn_lookup(self.modal.query().to_string()));
        }
    }

    fn update_workspace_search(&mut self, ctx: &Context) {
        let mut needs_rebuild = false;

        if let Some(rx) = &self.recents_rx {
            match rx.try_recv() {
                Ok(recents) => {
                    self.recents = recents;
                    self.recents_rx = None;
                    self.recents_loaded = true;
                    needs_rebuild = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.recents_rx = None;
                    self.recents_loaded = true;
                }
            }
        }

        if let Some(rx) = &self.candidate_rx {
            match rx.try_recv() {
                Ok(candidates) => {
                    self.folder_candidates = candidates;
                    self.candidate_rx = None;
                    self.initial_results_loaded = true;
                    needs_rebuild = true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.candidate_rx = None;
                }
            }
        }

        while let Some(search) = &self.checkout_search {
            match search.try_recv() {
                Ok(event) => {
                    self.apply_checkout_event(event);
                    needs_rebuild = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.checkout_search = None;
                    break;
                }
            }
        }

        let query_changed = self.modal.query() != self.last_section_query;
        if query_changed {
            self.last_section_query.clear();
            self.last_section_query.push_str(self.modal.query());
            needs_rebuild = true;
        }

        if self.modal.query() != self.last_query_sent
            && self.last_query_time.elapsed().as_millis() >= u128::from(DEBOUNCE_MS)
        {
            self.last_query_sent.clear();
            self.last_query_sent.push_str(self.modal.query());
            self.last_query_time = Instant::now();
            let repaint = self.repaint_ctx.clone().unwrap_or_else(|| ctx.clone());
            self.candidate_rx = Some(spawn_folder_candidates(self.modal.query().to_string(), Some(repaint)));
        }

        if needs_rebuild {
            self.rebuild_sections_preserving_selection(!query_changed);
        }
    }

    pub(super) fn apply_checkout_event(&mut self, event: CheckoutSearchEvent) {
        match event {
            CheckoutSearchEvent::Batch(batch) => {
                for incoming in batch {
                    let id = lexical_folder_identity(&incoming.path);
                    if !self
                        .checkouts
                        .iter()
                        .any(|existing| lexical_folder_identity(&existing.path) == id)
                    {
                        self.checkouts.push(incoming);
                    }
                }
            }
            CheckoutSearchEvent::Done(result) => {
                self.checkouts.clone_from(&result.checkouts);
                self.completed_checkout_search = Some(result);
                self.checkout_search = None;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn rebuild_sections(&mut self) {
        self.rebuild_sections_preserving_selection(false);
    }

    pub(super) fn rebuild_sections_preserving_selection(&mut self, preserve_selected: bool) {
        let selected_id = preserve_selected
            .then(|| self.section_row(self.modal.selected_index()))
            .flatten()
            .map(|row| lexical_folder_identity(row.path()));
        self.sections = build_workspace_picker_sections(
            self.modal.query(),
            &self.recents,
            &self.checkouts,
            &self.folder_candidates,
            &self.open_directories,
            current_unix_secs(),
        );
        if let Some(target_id) = selected_id
            && let Some(new_index) = self.find_section_row_index(&target_id)
        {
            self.modal.set_selected_index(new_index);
            return;
        }
        if preserve_selected {
            self.modal.clamp_selected(self.section_row_count());
        } else {
            self.modal.reset_selected();
        }
    }

    fn find_section_row_index(&self, target_id: &Path) -> Option<usize> {
        let mut flat_index = 0;
        for section in &self.sections {
            for row in &section.rows {
                if lexical_folder_identity(row.path()) == target_id {
                    return Some(flat_index);
                }
                flat_index += 1;
            }
        }
        None
    }

    fn section_row_count(&self) -> usize {
        self.sections.iter().map(|section| section.rows.len()).sum()
    }

    fn section_row(&self, flat_index: usize) -> Option<&PickerRow> {
        let mut remaining = flat_index;
        for section in &self.sections {
            if remaining < section.rows.len() {
                return section.rows.get(remaining);
            }
            remaining -= section.rows.len();
        }
        None
    }

    fn complete_selection(&mut self) {
        let selected_path = if self.workspace_mode {
            self.section_row(self.modal.selected_index())
                .map(|row| row.path().to_path_buf())
        } else {
            self.results.get(self.modal.selected_index()).cloned()
        };
        let Some(path) = selected_path else {
            return;
        };

        self.modal.set_query(format!("{}/", dir_search::abbreviate_home(&path)));
        self.last_query_time = Instant::now();
    }

    pub(super) fn confirm_selection(&mut self) -> DirPickerAction {
        if self.is_home_workspace() {
            let query = self.modal.query().trim();
            return self.select((!query.is_empty()).then(|| PathBuf::from(query)));
        }
        let is_path_mode = !self.workspace_mode
            || self.sections.first().is_some_and(|section| section.label.is_none())
            || self.sections.is_empty();
        if is_path_mode
            && let Some(typed) = dir_search::resolve_query_path(self.modal.query()).filter(|path| path.is_dir())
        {
            return self.select(Some(typed));
        }

        if self.workspace_mode {
            if let Some(row) = self.section_row(self.modal.selected_index()) {
                let path = row.path().to_path_buf();
                return self.select(Some(path));
            }
        } else if let Some(path) = self.results.get(self.modal.selected_index()).cloned() {
            return self.select(Some(path));
        }

        if self.modal.query().is_empty() {
            return self.select(None);
        }

        DirPickerAction::None
    }

    fn take_purpose(&mut self) -> Option<DirPickerPurpose> {
        self.selected_purpose.take()
    }

    fn select(&mut self, path: Option<PathBuf>) -> DirPickerAction {
        match self.take_purpose() {
            Some(purpose) => DirPickerAction::Selected(path, Box::new(purpose)),
            None => DirPickerAction::Cancelled,
        }
    }
}

fn spawn_folder_candidates(query: String, repaint_ctx: Option<Context>) -> mpsc::Receiver<Vec<FolderCandidate>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let candidates = dir_search::lookup(&query)
            .into_iter()
            .map(|path| {
                let is_project = has_project_marker(&path);
                FolderCandidate { path, is_project }
            })
            .collect();
        let _ = tx.send(candidates);
        if let Some(ctx) = repaint_ctx {
            ctx.request_repaint();
        }
    });
    rx
}

fn has_project_marker(path: &Path) -> bool {
    path.join(".git").exists() || path.join("Cargo.toml").exists() || path.join("package.json").exists()
}

fn render_result_row(ui: &mut egui::Ui, width: f32, index: usize, path: &Path, is_selected: bool) -> bool {
    let display = dir_search::abbreviate_home(path);
    let is_project = has_project_marker(path);

    let row_rect = ui.allocate_space(Vec2::new(width, ROW_HEIGHT)).1;
    let mut clicked = false;

    if is_selected {
        ui.painter_at(row_rect).rect_filled(
            row_rect,
            CornerRadius::same(8),
            theme::alpha(theme::blend(theme::PANEL_BG_ALT(), theme::ACCENT(), 0.28), 200),
        );
    } else {
        let hover = ui
            .interact(row_rect, ui.make_persistent_id(("dir_hover", index)), Sense::hover())
            .hovered();
        if hover {
            ui.painter_at(row_rect).rect_filled(
                row_rect,
                CornerRadius::same(8),
                theme::alpha(theme::PANEL_BG_ALT(), 160),
            );
        }
    }

    let click = ui.interact(row_rect, ui.make_persistent_id(("dir_click", index)), Sense::click());
    if click.clicked() {
        clicked = true;
    }

    let text_y = row_rect.center().y;
    if is_project {
        ui.painter_at(row_rect)
            .circle_filled(Pos2::new(row_rect.min.x + 14.0, text_y), 3.0, theme::ACCENT());
    }

    let (dir_part, name_part) = split_path_display(&display);
    let text_x = row_rect.min.x + 26.0;

    if dir_part.is_empty() {
        ui.painter_at(row_rect).text(
            Pos2::new(text_x, text_y),
            egui::Align2::LEFT_CENTER,
            &display,
            egui::FontId::monospace(12.5),
            if is_selected { theme::FG() } else { theme::FG_SOFT() },
        );
    } else {
        let dir_end = ui.painter_at(row_rect).text(
            Pos2::new(text_x, text_y),
            egui::Align2::LEFT_CENTER,
            &dir_part,
            egui::FontId::monospace(12.5),
            theme::FG_DIM(),
        );
        ui.painter_at(row_rect).text(
            Pos2::new(dir_end.max.x, text_y),
            egui::Align2::LEFT_CENTER,
            &name_part,
            egui::FontId::monospace(12.5),
            if is_selected { theme::FG() } else { theme::FG_SOFT() },
        );
    }

    clicked
}

pub(super) fn seed_query(path: Option<&Path>) -> String {
    let Some(path) = path else {
        return String::new();
    };

    let mut query = dir_search::abbreviate_home(path);
    if !query.ends_with('/') {
        query.push('/');
    }
    query
}
